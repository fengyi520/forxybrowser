//! Read-only CDP Network-domain packet capture (抓包面板).
//!
//! A long-lived per-profile worker attaches to **every** page target of the
//! profile browser (all windows + tabs, including ones opened later) via
//! `Target.setAutoAttach` and enables the Network domain in **read-only**
//! mode on each page session: traffic flow is never paused or rewritten, so
//! Fetch-domain interception rules and capture coexist. The events
//! `Network.requestWillBeSent` / `Network.responseReceived` /
//! `Network.loadingFinished` / `Network.loadingFailed` are folded into
//! `PacketRecord` entries held in a bounded in-memory ring buffer; when
//! `persist` is enabled each finished request is also appended as one JSON
//! line to `<data_root>/packets/<profile_id>.jsonl`.
//!
//! Consumers: the in-app 抓包面板 (Tauri commands in `lib.rs`), the local
//! REST API (`/profiles/:id/packets...` in `api.rs`), and therefore the MCP
//! server (which talks to the REST API). Workers are re-spawned on profile
//! launch and stopped on exit, mirroring `fetch_intercept`; capture config
//! lives in backend memory for the process lifetime (default: capture ON,
//! in-memory only).

use std::collections::{HashMap, HashSet};
use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};

use anyhow::{anyhow, Result};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use tokio::sync::{broadcast, watch};

use crate::cdp_conn::{CdpConn, CdpHandle, ConnStats, EventStream, Recv, Timeout};
use crate::packet_store::{
    FrameOutcome, FrameStore, JsonlSink, MemoryBudget, PacketStore, QueryOutcome, DEFAULT_FRAME_CAP,
};
use crate::process::Tracker;

/// Re-exported so every existing `crate::packet_capture::PacketQuery` /
/// `PacketRecord` / `PacketSummary` / `WsFrame` path keeps working after the P0
/// move — the REST layer (`api.rs`), `test_case` and `packet_replay` all reach
/// them through this module.
pub use crate::packet_store::{PacketQuery, PacketRecord, PacketSummary, WsFrame};
/// 帧的查询条件同样 re-export：REST(`api.rs`) 与 Tauri 命令都从这里取，
/// 两个入口的字段名不可能漂移（同 `PacketQuery`）。
pub use crate::packet_store::FrameQuery;

/// In-memory ring-buffer default: **2000 条**。抓包数据的主存储现在在磁盘
/// （`persist` 默认开），内存只留最近这一窗口给实时列表/搜索用 —— 旧默认
/// 是 0（不限制），跑一晚上能把 RSS 吃满。
///
/// 口径不变（见 `budget_for`）：`> 0` = 内存最多这么多条，`== 0` = 不限制。
const DEFAULT_BUFFER_SIZE: usize = 2000;
/// 每个响应体存多少：**0 = 不截断，全量保留**。
///
/// 用户明确要求「抓到的内容一条都不许砍」。全量 body 只写进 JSONL，
/// 内存里那一份仍受 `DEFAULT_BUFFER_SIZE` 条数 + `MemoryBudget::max_total_bytes`
/// （64 MiB）双重约束，所以放大上限不会重演内存涨爆。
const DEFAULT_MAX_BODY_BYTES: usize = 0;
/// 单条 CDP 命令的上限。采集 worker 不能被一条不回的 `getResponseBody` 挂住
/// （窗口在调用中途关闭就是这种情况）。
const CAPTURE_CALL_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(10);

// ======================= config / record model =======================

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct PacketCaptureConfig {
    /// Master switch for this profile's capture worker (default on).
    #[serde(default = "default_true")]
    pub enabled: bool,
    /// Fetch response bodies via Network.getResponseBody (default on).
    #[serde(default = "default_true")]
    pub body_capture: bool,
    /// Store at most this many chars of each body (0 = unlimited).
    #[serde(default = "default_max_body")]
    pub max_body_bytes: usize,
    /// Also append finished requests to <data_root>/packets/<profile>.jsonl.
    /// 默认开：抓包的主存储是磁盘，内存只是最近 2000 条的窗口。
    #[serde(default = "default_true")]
    pub persist: bool,
    /// URL globs (same wildcard semantics as net-rules); empty = capture all.
    #[serde(default)]
    pub filter_urls: Vec<String>,
    /// CDP resource types to keep (e.g. "Document","XHR","Fetch"); empty = all.
    #[serde(default)]
    pub capture_types: Vec<String>,
    /// Skip data:/blob: URLs (they bloat the buffer and are rarely useful).
    #[serde(default = "default_true")]
    pub skip_data: bool,
    /// Mask sensitive request/response header values (Cookie, Authorization,
    /// Set-Cookie, ...) before storing / persisting / exporting.
    #[serde(default = "default_true")]
    pub redact_sensitive: bool,
    /// In-memory ring-buffer cap per profile; 0 = 不限制（保留本轮全部抓包）。
    #[serde(default = "default_buffer")]
    pub buffer_size: usize,
}

impl Default for PacketCaptureConfig {
    fn default() -> Self {
        Self {
            enabled: true,
            body_capture: true,
            max_body_bytes: DEFAULT_MAX_BODY_BYTES,
            persist: true,
            filter_urls: Vec::new(),
            capture_types: Vec::new(),
            skip_data: true,
            redact_sensitive: true,
            buffer_size: DEFAULT_BUFFER_SIZE,
        }
    }
}

fn default_true() -> bool {
    true
}
fn default_max_body() -> usize {
    DEFAULT_MAX_BODY_BYTES
}
fn default_buffer() -> usize {
    DEFAULT_BUFFER_SIZE
}

/// Partial config update accepted by POST .../packets/capture and the
/// `packet_configure` Tauri command; omitted fields keep their current value.
#[derive(Clone, Debug, Default, Deserialize)]
#[serde(default)]
pub struct PacketCapturePatch {
    pub enabled: Option<bool>,
    pub body_capture: Option<bool>,
    pub max_body_bytes: Option<usize>,
    pub persist: Option<bool>,
    pub filter_urls: Option<Vec<String>>,
    pub capture_types: Option<Vec<String>>,
    pub skip_data: Option<bool>,
    pub redact_sensitive: Option<bool>,
    pub buffer_size: Option<usize>,
}

// PacketRecord / PacketSummary / PacketQuery 已迁到 `packet_store`（P0 数据面），
// 在本模块顶部 re-export —— 外部既有的 `crate::packet_capture::PacketRecord`
// 等引用路径保持不变。

// ======================= state =======================

struct WorkerHandle {
    cancel: watch::Sender<bool>,
    task: tokio::task::JoinHandle<()>,
    /// P5：worker 建立独占 CDP 连接后把 `Arc<ConnStats>` 挂进来，`status_json`
    /// 据此给出 `stats.cdp` 快照。`None` = worker 还没建连接（或已停止）。
    cdp_stats: Arc<Mutex<Option<Arc<ConnStats>>>>,
    /// 这条采集连接上 `Network.enable` 已经回包的 target（targetId）。每条连接一份 ——
    /// 换了连接就得重新开，旧连接的就位记录不作数。
    ready: Arc<Mutex<std::collections::HashSet<String>>>,
}

/// 等采集 worker 在某个 target 上把 Network 域开好。
///
/// 给「先开空白页 → 等采集就位 → 再跳转」用（[`crate::cdp_min::open_tab`] 和同步窗口
/// 的镜像标签页）。带地址创建的标签页，主文档请求在创建那一刻就发出去了，而采集
/// worker 十几到几十毫秒后才 attach 得上，后开的 `Network.enable` 也不会补报进行中的
/// 请求 —— 那一条永远抓不到（真机时间线实测 2026-12-05）。空白页没有请求可漏。
///
/// 返回 `None` = 这个 profile 没在抓包（没有 worker），没什么可等的；`Some(false)` =
/// 等满了 `timeout` 还没就位。两种情况调用方都照常往下走，只是头几毫秒的请求可能抓不到。
pub async fn wait_target_ready(
    profile_id: &str,
    target_id: &str,
    timeout: std::time::Duration,
) -> Option<bool> {
    let deadline = std::time::Instant::now() + timeout;
    loop {
        let ready = {
            let st = STATE.lock().unwrap_or_else(|p| p.into_inner());
            st.captures
                .get(profile_id)
                .and_then(|c| c.worker.as_ref())
                .map(|w| Arc::clone(&w.ready))
        };
        let ready = ready?;
        if ready.lock().unwrap_or_else(|p| p.into_inner()).contains(target_id) {
            return Some(true);
        }
        if std::time::Instant::now() >= deadline {
            return Some(false);
        }
        tokio::time::sleep(std::time::Duration::from_millis(10)).await;
    }
}

/// 当前缓冲里的数据来自哪里。装载历史后 UI 需要区分"实时抓的"和"从盘上捞回来的"。
#[derive(Clone, Debug, Default, Serialize)]
#[serde(tag = "kind", rename_all = "lowercase")]
pub enum PacketSource {
    /// 进程内抓包。
    #[default]
    Live,
    /// 从该 profile 的 JSONL 尾部装载。
    Persisted {
        loaded: usize,
        path: String,
    },
}

#[derive(Default)]
struct ProfileCapture {
    config: PacketCaptureConfig,
    /// 主存储 + 索引（P0）。记录不再以裸 `VecDeque` 保存：插入、逐出与索引
    /// 更新必须经由 `PacketStore` 的方法一起发生，索引才不会漂移。
    store: PacketStore,
    /// 数据来源（实时 / 历史装载），只影响展示，不参与查询。
    source: PacketSource,
    /// WebSocket / SSE frames, interleaved in arrival order. Frames vastly
    /// outnumber requests (a chatty socket sends hundreds per page), hence the
    /// larger default cap. P0：与记录同构的 seq 主存储 + `by_ws_id` 索引。
    frames: FrameStore,
    worker: Option<WorkerHandle>,
}

#[derive(Default)]
struct State {
    captures: HashMap<String, ProfileCapture>,
}

static STATE: std::sync::LazyLock<Mutex<State>> = std::sync::LazyLock::new(|| Mutex::new(State::default()));

fn with_capture<R>(profile_id: &str, f: impl FnOnce(&mut ProfileCapture) -> R) -> R {
    let mut st = STATE.lock().unwrap_or_else(|p| p.into_inner());
    let cap = st.captures.entry(profile_id.to_string()).or_default();
    f(cap)
}

fn capture_config(profile_id: &str) -> PacketCaptureConfig {
    with_capture(profile_id, |c| c.config.clone())
}

/// 「缓冲上限」→ store 预算。`0` 是 UI 上的「不限制」，必须原样传递：旧实现
/// 在 `buffer_size == 0` 时一条都不裁剪，预算若在这里兜一层 64 MiB，就等于
/// 用户选了不限制却仍在丢记录。
fn budget_for(cap_size: usize) -> MemoryBudget {
    if cap_size == 0 {
        MemoryBudget::UNLIMITED
    } else {
        MemoryBudget {
            max_records: cap_size,
            ..MemoryBudget::default()
        }
    }
}
fn status_json(profile_id: &str) -> Value {
    let st = STATE.lock().unwrap_or_else(|p| p.into_inner());
    let cap = st.captures.get(profile_id);
    // P5：stats 段在两种分支下都给出 —— profile 状态没了（比如已删除）不代表
    // 计数器历史也没了。
    let (bus_dropped, sink_errors) = stats_of(profile_id);
    let cdp = cap
        .and_then(|c| c.worker.as_ref())
        .and_then(|w| w.cdp_stats.lock().unwrap_or_else(|p| p.into_inner()).clone())
        .map(|s| s.snapshot());
    match cap {
        None => json!({
            "profile_id": profile_id,
            "config": PacketCaptureConfig::default(),
            "worker_alive": false,
            "count": 0,
            "source": PacketSource::Live,
            "stats": {
                "store": { "inserted": 0, "evicted": 0, "bytes": 0 },
                "frames": { "inserted": 0, "evicted": 0 },
                "bus_dropped": bus_dropped,
                "sink_errors": sink_errors,
                "cdp": null,
            },
        }),
        Some(cap) => json!({
            "profile_id": profile_id,
            "config": cap.config,
            "worker_alive": cap.worker.is_some(),
            "count": cap.store.len(),
            "evicted": cap.store.evicted(),
            "source": cap.source,
            "stats": {
                "store": {
                    "inserted": cap.store.inserted(),
                    "evicted": cap.store.evicted(),
                    "bytes": cap.store.bytes(),
                },
                "frames": {
                    "inserted": cap.frames.inserted(),
                    "evicted": cap.frames.evicted(),
                },
                "bus_dropped": bus_dropped,
                "sink_errors": sink_errors,
                "cdp": cdp,
            },
        }),
    }
}

/// JSONL path for a profile: `<data_root>/packets/<profile_id>.jsonl`.
fn packets_jsonl(profile_id: &str) -> Option<PathBuf> {
    let dir = crate::store::data_root().ok()?.join("packets");
    let _ = std::fs::create_dir_all(&dir);
    Some(dir.join(format!("{profile_id}.jsonl")))
}

fn frames_jsonl(profile_id: &str) -> Option<PathBuf> {
    let dir = crate::store::data_root().ok()?.join("packets");
    let _ = std::fs::create_dir_all(&dir);
    Some(dir.join(format!("{profile_id}.frames.jsonl")))
}

// ======================= 长驻 JSONL sink（P0 / S3） =======================

/// 长驻 sink 的注册表：一个 profile 一个 `JsonlSink`。
///
/// 旧实现每写一条记录就 `OpenOptions::new().append(true).open()` 一次：抓包高频时
/// 这是"每条一次建句柄 + 一次 write syscall"，而且序列化是在状态锁内做的。
/// `JsonlSink` 本体（`BufWriter` + flush 时机）在 `packet_store`，这里只管句柄的
/// 生命周期：什么时候开、什么时候 flush、什么时候必须先关（删文件前）。
#[derive(Clone, Copy)]
enum SinkKind {
    Packets,
    Frames,
}

#[derive(Default)]
struct ProfileSink {
    packets: Option<JsonlSink>,
    frames: Option<JsonlSink>,
}

/// 落盘句柄独立于 `STATE`：写入不再需要抢抓包状态锁，磁盘 IO 也不会拖住采集循环。
static SINKS: std::sync::LazyLock<Mutex<HashMap<String, ProfileSink>>> =
    std::sync::LazyLock::new(|| Mutex::new(HashMap::new()));

fn sink_append(profile_id: &str, kind: SinkKind, line: &str) {
    let path = match kind {
        SinkKind::Packets => packets_jsonl(profile_id),
        SinkKind::Frames => frames_jsonl(profile_id),
    };
    let Some(path) = path else { return };
    let mut sinks = SINKS.lock().unwrap_or_else(|p| p.into_inner());
    let entry = sinks.entry(profile_id.to_string()).or_default();
    let slot = match kind {
        SinkKind::Packets => &mut entry.packets,
        SinkKind::Frames => &mut entry.frames,
    };
    if slot.as_ref().map_or(false, |s| s.size_bytes() >= crate::packet_store::MAX_JSONL_BYTES) {
        // 到体积上限就轮转：flush → 摘掉句柄 → `x.jsonl` → `x.jsonl.1`，下一段
        // 由下面的 `open` 重开新文件。顺序不能反 —— Windows 上文件还被句柄
        // 打开时 `rename` 必然失败，轮转就会永远卡在同一个文件上。
        if let Some(mut old) = slot.take() {
            old.flush();
            let rotated = rotate_jsonl(&path);
            if !rotated {
                // 改名失败（另一个进程正读着这个文件是最常见的原因）。把体积
                // 计数归零再放回去：否则之后每写一行都会去撞一次注定失败的
                // rename，把采集 worker 拖死。代价是再长 256 MiB 才会重试。
                old.reset_size();
                *slot = Some(old);
            }
        }
    }
    if slot.is_none() {
        // P5：打不开句柄也要记账 —— 旧实现静默返回，丢行没人知道。下次
        // append 仍会尝试重开（保留既有恢复行为）。
        *slot = JsonlSink::open(&path);
        if slot.is_none() {
            count_sink_error(profile_id);
        }
    }
    if let Some(s) = slot.as_mut() {
        if !s.append_line(line) {
            *slot = None;
            count_sink_error(profile_id);
        }
    }
}

/// 把主 JSONL 改名成 `<name>.1`（旧的 `.1` 直接覆盖）。返回是否成功。
///
/// **调用前必须已经 drop 掉 `JsonlSink`**：Windows 上被打开的句柄会锁住文件，
/// `rename` / `remove_file` 都会失败（共享冲突），轮转就变成静默死循环。
fn rotate_jsonl(path: &std::path::Path) -> bool {
    let mut name = path.as_os_str().to_os_string();
    name.push(".1");
    let rotated = PathBuf::from(name);
    let _ = std::fs::remove_file(&rotated);
    std::fs::rename(path, &rotated).is_ok()
}

/// 删主 JSONL 与它的轮转副本 `<name>.1`。
fn remove_jsonl(path: &std::path::Path) {
    if path.exists() {
        let _ = std::fs::remove_file(path);
    }
    let mut name = path.as_os_str().to_os_string();
    name.push(".1");
    let rotated = PathBuf::from(name);
    if rotated.exists() {
        let _ = std::fs::remove_file(&rotated);
    }
}

/// flush 该 profile 的 sink（不关句柄）。worker 定时调用，保证低频 profile 的行
/// 不会一直卡在 `BufWriter` 里；也供「读回历史」之前调用。
pub fn sink_flush(profile_id: &str) {
    let mut sinks = SINKS.lock().unwrap_or_else(|p| p.into_inner());
    if let Some(s) = sinks.get_mut(profile_id) {
        if let Some(p) = s.packets.as_mut() {
            p.flush();
        }
        if let Some(f) = s.frames.as_mut() {
            f.flush();
        }
    }
}

/// flush 并丢弃该 profile 的 sink。**删 JSONL 之前必须调用**：Windows 上文件还被
/// 句柄打开时 `remove_file` 会失败（共享冲突）—— 旧实现没有长驻句柄，所以没这个问题。
fn sink_close(profile_id: &str) {
    let mut sinks = SINKS.lock().unwrap_or_else(|p| p.into_inner());
    if let Some(mut s) = sinks.remove(profile_id) {
        if let Some(mut p) = s.packets.take() {
            p.flush();
        }
        if let Some(mut f) = s.frames.take() {
            f.flush();
        }
    }
}

/// Max payload kept per frame: one large binary frame must not blow up the
/// buffer, and frames are far more numerous than requests.
fn cap_frame_payload(payload: &str) -> (String, bool) {
    crate::packet_store::cap_frame_bytes(payload)
}

/// 帧上限：有缓冲上限时按比例给（帧远多于请求），不限制时用默认天花板。
fn frames_cap(buffer_size: usize) -> usize {
    if buffer_size > 0 {
        (buffer_size * 4).max(DEFAULT_FRAME_CAP)
    } else {
        DEFAULT_FRAME_CAP
    }
}

fn push_frame(profile_id: &str, mut frame: WsFrame) {
    let (payload, truncated) = cap_frame_payload(&frame.payload);
    frame.len = frame.payload.len();
    frame.payload = payload;
    frame.truncated = truncated;
    if frame.id.is_empty() {
        frame.id = uuid::Uuid::new_v4().simple().to_string();
    }
    if frame.ts.is_empty() {
        frame.ts = chrono::Utc::now().to_rfc3339_opts(chrono::SecondsFormat::Millis, true);
    }
    // P0：序列化与配置读取挪到锁外（与 push_record 同款）。
    // 帧和握手记录走同一套 URL / 类型过滤：以前只过滤握手、不过滤帧，开了
    // 「只抓这些类型 / URL」之后别的连接的帧照样往缓冲里挤。
    let frame_kind = frame.kind.clone();
    let (persist, cap_size, skip) = with_capture(profile_id, |c| {
        let r#type = if frame_kind == "sse" { "EventSource" } else { "WebSocket" };
        (
            c.config.persist,
            c.config.buffer_size,
            should_skip(&c.config, &frame.url, r#type),
        )
    });
    if skip {
        return;
    }
    let persist_line = if persist {
        serde_json::to_string(&frame).ok()
    } else {
        None
    };
    // P3：WS text 分片（opcode 0 = continuation）不落新帧 —— 追加到同连接同方向
    // 的最后一条 text 帧，读到的就是完整消息而不是碎帧。落盘行**保持原样**：
    // persist 是事件日志，重组只是读时语义；归档装载回来的分片也不再拼（记录
    // 在案）。宿主找不到（首帧之前就有分片 / 已被逐出）或 binary 消息 → 退回
    // 旧行为：独立成帧。
    if frame.opcode == Some(0) && !frame.payload.is_empty() {
        let absorbed = {
            let mut st = STATE.lock().unwrap_or_else(|p| p.into_inner());
            st.captures
                .get_mut(profile_id)
                .map(|cap| cap.frames.append_continuation(&frame.ws_id, &frame.direction, &frame.payload))
                .unwrap_or(false)
        };
        if absorbed {
            if let Some(line) = persist_line {
                sink_append(profile_id, SinkKind::Frames, &line);
            }
            return;
        }
    }
    {
        let mut st = STATE.lock().unwrap_or_else(|p| p.into_inner());
        let cap = st.captures.entry(profile_id.to_string()).or_default();
        let want = frames_cap(cap_size);
        if cap.frames.cap() != want {
            cap.frames.set_cap(want);
        }
        cap.frames.insert(frame);
    }
    if let Some(line) = persist_line {
        sink_append(profile_id, SinkKind::Frames, &line);
    }
}

/// Captured frames in arrival order (oldest first, like a socket log).
///
/// P1-γ：`FrameQuery::before_seq` 是"加载更早"的游标 —— 返回体带
/// `has_more` / `next_cursor` / `stale`（语义与抓包列表完全一致，前端可以共用
/// 一套翻页逻辑）。`total` 是**游标窗口内**忽略 limit 的命中数：不带游标时就是
/// 历史语义（全集总数）。
pub fn list_frames(profile_id: &str, q: &FrameQuery) -> Value {
    let (rows, total, has_more, next_cursor, stale) = {
        let st = STATE.lock().unwrap_or_else(|p| p.into_inner());
        match st.captures.get(profile_id) {
            Some(c) => {
                let FrameOutcome {
                    rows,
                    total,
                    has_more,
                    next_cursor,
                    stale,
                    ..
                } = c.frames.query(q, |f| {
                    if q.direction.as_deref().map(|d| f.direction != d).unwrap_or(false) {
                        return false;
                    }
                    if let Some(u) = q.url.as_deref() {
                        if !url_match(u, &f.url) {
                            return false;
                        }
                    }
                    true
                });
                (
                    rows.into_iter().cloned().collect::<Vec<WsFrame>>(),
                    total,
                    has_more,
                    next_cursor,
                    stale,
                )
            }
            None => (Vec::new(), 0, false, None, false),
        }
    };
    json!({
        "profile_id": profile_id,
        "count": rows.len(),
        "total": total,
        "frames": rows,
        "has_more": has_more,
        "next_cursor": next_cursor,
        "stale": stale,
    })
}

// ======================= 历史装载（P0 / S5） =======================

/// 默认装载条数 / 上限。一次装太多会把内存缓冲填满并逐出正在抓的记录。
const DEFAULT_TAIL_LOAD: usize = 2_000;
const MAX_TAIL_LOAD: usize = 50_000;
/// 尾部回读的块大小。
const TAIL_CHUNK: u64 = 64 * 1024;

/// 从文件**尾部**回读最多 `limit` 行，返回正序（旧→新）的行。
///
/// 不把整个文件读进内存：一个跑了几天的 profile，JSONL 可能上百 MB。做法是从末尾
/// 按 64 KB 块往回读、拼成"尾部字节"，数够 `limit` 个换行就停；块边界上的半行会被
/// 丢掉（所以实际可能多读不到一块）。
fn read_tail_lines(path: &std::path::Path, limit: usize) -> Result<Vec<String>> {
    use std::io::{Read, Seek, SeekFrom};
    let mut f = std::fs::File::open(path)?;
    let len = f.metadata()?.len();
    if len == 0 || limit == 0 {
        return Ok(Vec::new());
    }
    let mut tail: Vec<u8> = Vec::new();
    let mut pos = len;
    while pos > 0 {
        let start = pos.saturating_sub(TAIL_CHUNK);
        f.seek(SeekFrom::Start(start))?;
        let mut chunk = vec![0u8; (pos - start) as usize];
        f.read_exact(&mut chunk)?;
        chunk.extend_from_slice(&tail);
        tail = chunk;
        pos = start;
        // tail 现在覆盖 [pos, len)。pos == 0 时最后一段也是完整行。
        let newlines = tail.iter().filter(|b| **b == b'\n').count();
        if newlines >= limit {
            break;
        }
    }
    let text = String::from_utf8_lossy(&tail);
    let mut lines: Vec<&str> = text.split('\n').collect();
    if pos > 0 {
        // 起点落在行中间：首段是半行，丢掉。
        lines.remove(0);
    }
    // 文件末尾一般带换行，会切出一个空段；若写入中断在半行上，这段是残留也丢掉。
    if lines.last().map(|l| l.trim().is_empty()).unwrap_or(false) {
        lines.pop();
    }
    let picked: Vec<String> = lines
        .iter()
        .rev()
        .take(limit)
        .map(|l| l.to_string())
        .collect();
    Ok(picked.into_iter().rev().collect())
}

/// 把 profile 落盘的 JSONL 尾部装载进内存缓冲：历史数据从此和实时抓包**同一份
/// 存储**（同一套索引、同一套查询），所以搜索/过滤/get 一视同仁。
///
/// 装载是按 `seq` 顺序插到队尾的 —— 如果内存缓冲已满，被逐出的会是**先入的**
/// 那些（也就是当前正抓的），所以返回里带上 `evicted`，调用方可以提示用户。
pub fn load_persisted(profile_id: &str, limit: Option<usize>) -> Result<Value> {
    let want = match limit {
        Some(n) if n > 0 => n.min(MAX_TAIL_LOAD),
        _ => DEFAULT_TAIL_LOAD,
    };
    // 长驻 sink 里可能还压着最近几行没落盘，先刷出去再读。
    sink_flush(profile_id);
    let path = packets_jsonl(profile_id).ok_or_else(|| anyhow!("没有可用的数据目录"))?;
    if !path.exists() {
        return Err(anyhow!("{profile_id} 没有落盘的抓包文件"));
    }
    let lines = read_tail_lines(&path, want)?;
    let parsed: Vec<PacketRecord> = lines
        .iter()
        .filter_map(|l| serde_json::from_str::<PacketRecord>(l).ok())
        .collect();
    let scanned = parsed.len();

    let frames_path = frames_jsonl(profile_id).filter(|p| p.exists());
    let frame_lines = match frames_path.as_deref() {
        Some(p) => read_tail_lines(p, want)?,
        None => Vec::new(),
    };
    let parsed_frames: Vec<WsFrame> = frame_lines
        .iter()
        .filter_map(|l| serde_json::from_str::<WsFrame>(l).ok())
        .collect();

    let (inserted, frames_inserted, in_store, evicted) = {
        let mut st = STATE.lock().unwrap_or_else(|p| p.into_inner());
        let c = st.captures.entry(profile_id.to_string()).or_default();
        let mut inserted = 0usize;
        let mut evicted = 0usize;
        for rec in parsed {
            // 已经在内存里的（同一次会话刚抓过又装载）跳过，避免出现重复行。
            if c.store.get(&rec.id).is_some() {
                continue;
            }
            evicted += c.store.insert(rec);
            inserted += 1;
        }
        let mut frames_inserted = 0usize;
        for f in parsed_frames {
            if c.frames.by_ws(&f.ws_id).any(|x| x.id == f.id) {
                continue;
            }
            evicted += c.frames.insert(f);
            frames_inserted += 1;
        }
        c.source = PacketSource::Persisted {
            loaded: inserted,
            path: path.to_string_lossy().to_string(),
        };
        (inserted, frames_inserted, c.store.len(), evicted)
    };

    Ok(json!({
        "ok": true,
        "profile_id": profile_id,
        "requested": want,
        "scanned_lines": scanned,
        "loaded": inserted,
        "frames_loaded": frames_inserted,
        "in_store": in_store,
        "evicted": evicted,
        "path": path.to_string_lossy(),
    }))
}

pub fn clear_frames(profile_id: &str) -> Value {
    let removed = {
        let mut st = STATE.lock().unwrap_or_else(|p| p.into_inner());
        st.captures
            .get_mut(profile_id)
            .map(|c| {
                let n = c.frames.len();
                c.frames.clear();
                n
            })
            .unwrap_or(0)
    };
    // 先关 sink（Windows 上被打开的文件删不掉），再删文件。
    sink_close(profile_id);
    if let Some(path) = frames_jsonl(profile_id) {
        remove_jsonl(&path);
    }
    json!({ "ok": true, "profile_id": profile_id, "removed": removed })
}

// ======================= HAR import & session archives =======================

/// Import a HAR document into the profile's in-memory buffer. Rows get
/// `imp_`-prefixed ids and `type: "Imported"` so they are distinguishable from
/// live captures; bodies come straight from content.text (a HAR we exported is
/// already masked).
pub fn import_har(profile_id: &str, har: &Value) -> Result<Value> {
    let entries = har
        .pointer("/log/entries")
        .and_then(|v| v.as_array())
        .cloned()
        .unwrap_or_default();
    if entries.is_empty() {
        return Err(anyhow!("HAR 里没有 log.entries"));
    }
    let cap = {
        let st = STATE.lock().unwrap_or_else(|p| p.into_inner());
        st.captures
            .get(profile_id)
            .map(|c| if c.config.buffer_size > 0 { c.config.buffer_size } else { 2000 })
            .unwrap_or(2000)
    };
    let mut imported = 0usize;
    {
        let mut st = STATE.lock().unwrap_or_else(|p| p.into_inner());
        let c = st.captures.entry(profile_id.to_string()).or_default();
        // P0：按 HAR 原顺序插入即可 —— seq 递增，而列表按 seq 降序遍历，于是
        // 导入批次既保持 HAR 内部时序，又统一以「最新在前」呈现。
        // 裁剪也不再手工 pop_back：store 的预算逐出删的是最小 seq（最旧）。
        let want = budget_for(cap);
        if c.store.budget().max_records != want.max_records {
            c.store.set_budget(want);
        }
        for e in entries.iter() {
            let Some(mut rec) = har_entry_to_record(e) else {
                continue;
            };
            rec.profile_id = profile_id.to_string();
            c.store.insert(rec);
            imported += 1;
        }
    }
    Ok(json!({ "ok": true, "profile_id": profile_id, "imported": imported }))
}

fn har_entry_to_record(e: &Value) -> Option<PacketRecord> {
    let url = e.pointer("/request/url").and_then(|v| v.as_str())?.to_string();
    let headers_to_value = |pointer: &str| -> Value {
        e.pointer(pointer)
            .and_then(|v| v.as_array())
            .map(|arr| {
                let mut m = serde_json::Map::new();
                for h in arr {
                    if let (Some(n), Some(v)) = (
                        h.get("name").and_then(|x| x.as_str()),
                        h.get("value").and_then(|x| x.as_str()),
                    ) {
                        m.insert(n.to_string(), json!(v));
                    }
                }
                Value::Object(m)
            })
            .unwrap_or(json!({}))
    };
    // 导入的 HAR 只带得动"公共缓存命中"这一个缓存信号（X-Forxy-Cache: HIT）；
    // 磁盘/内存缓存 Chromium 不写进 HAR，所以来源最多只能归因到 public-cache。
    let cached_public = e
        .pointer("/response/headers")
        .and_then(|h| h.as_object())
        .map(|h| {
            h.iter().any(|(k, v)| {
                k.eq_ignore_ascii_case("x-forxy-cache")
                    && v.as_str().map(|s| s.eq_ignore_ascii_case("HIT")).unwrap_or(false)
            })
        })
        .unwrap_or(false);
    Some(PacketRecord {
        // Assigned by the store on insert; placeholder here.
        seq: 0,
        id: format!("imp_{}", uuid::Uuid::new_v4().simple()),
        profile_id: String::new(),
        target_id: None,
        target_title: None,
        ts: e
            .get("startedDateTime")
            .and_then(|v| v.as_str())
            .unwrap_or("")
            .to_string(),
        url,
        method: e.pointer("/request/method").and_then(|v| v.as_str()).unwrap_or("GET").to_string(),
        r#type: "Imported".to_string(),
        request_headers: headers_to_value("/request/headers"),
        post_data: e
            .pointer("/request/postData/text")
            .and_then(|v| v.as_str())
            .map(str::to_string),
        status: e.pointer("/response/status").and_then(|v| v.as_u64()).map(|s| s as u16),
        mime_type: e
            .pointer("/response/content/mimeType")
            .and_then(|v| v.as_str())
            .map(str::to_string),
        response_headers: headers_to_value("/response/headers"),
        body_text: e
            .pointer("/response/content/text")
            .and_then(|v| v.as_str())
            .map(str::to_string),
        response_body_b64: None,
        body_truncated: false,
        error: None,
        error_kind: None,
        encoded_data_length: e.pointer("/response/_transferSize").and_then(|v| v.as_i64()),
        cached: cached_public,
        duration_ms: e.get("time").and_then(|v| v.as_i64()).filter(|t| *t >= 0),
        ttfb_ms: None,
        timings: None,
        protocol: Some("imported".into()),
        remote_ip: None,
        remote_port: None,
        ws_id: None,
        redirect_of: None,
        // HAR 里没有 initiator 的概念（它只记"谁发的 URL"，不记调用栈）。
        initiator: None,
        cache_source: if cached_public { Some("public-cache".into()) } else { None },
        pending: false,
        body_missing: None,
    })
}

pub fn archive_path(name: &str) -> Result<PathBuf> {
    let safe: String = name
        .trim()
        .chars()
        .map(|c| if c.is_alphanumeric() || matches!(c, '-' | '_' | '.') { c } else { '_' })
        .collect();
    if safe.is_empty() {
        return Err(anyhow!("归档名不能为空"));
    }
    let dir = crate::store::data_root()?.join("packet-archives");
    let _ = std::fs::create_dir_all(&dir);
    Ok(dir.join(format!("{safe}.json")))
}

/// Snapshot the profile's current capture (records + frames) into a named,
/// vault-sealed archive file.
pub fn archive_save(profile_id: &str, name: &str) -> Result<Value> {
    let (records, frames): (Vec<PacketRecord>, Vec<WsFrame>) = {
        let st = STATE.lock().unwrap_or_else(|p| p.into_inner());
        st.captures
            .get(profile_id)
            .map(|c| (c.store.iter().cloned().collect(), c.frames.iter().cloned().collect()))
            .unwrap_or_default()
    };
    if records.is_empty() && frames.is_empty() {
        return Err(anyhow!("当前没有可归档的抓包数据"));
    }
    let doc = json!({
        "saved_at": chrono::Utc::now().to_rfc3339(),
        "profile_id": profile_id,
        "record_count": records.len(),
        "frame_count": frames.len(),
        "records": records,
        "frames": frames,
    });
    crate::vault::write_text(&archive_path(name)?, &serde_json::to_string(&doc)?)?;
    Ok(json!({
        "ok": true,
        "name": name,
        "records": records.len(),
        "frames": frames.len(),
    }))
}

/// Saved archives, newest first.
pub fn archive_list() -> Result<Value> {
    let dir = crate::store::data_root()?.join("packet-archives");
    let mut items: Vec<Value> = Vec::new();
    if let Ok(rd) = std::fs::read_dir(&dir) {
        for e in rd.flatten() {
            let p = e.path();
            if p.extension().and_then(|s| s.to_str()) != Some("json") {
                continue;
            }
            let name = p.file_stem().and_then(|s| s.to_str()).unwrap_or("").to_string();
            if name.is_empty() {
                continue;
            }
            let meta = e.metadata().ok();
            items.push(json!({
                "name": name,
                "size_bytes": meta.as_ref().map(|m| m.len()).unwrap_or(0),
                "modified": meta
                    .and_then(|m| m.modified().ok())
                    .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
                    .map(|d| d.as_secs()),
            }));
        }
    }
    items.sort_by(|a, b| {
        b["modified"]
            .as_u64()
            .unwrap_or(0)
            .cmp(&a["modified"].as_u64().unwrap_or(0))
    });
    Ok(json!({ "count": items.len(), "archives": items }))
}

/// Load an archive back into the profile's buffer, replacing what is there.
pub fn archive_load(profile_id: &str, name: &str) -> Result<Value> {
    let p = archive_path(name)?;
    let body = crate::vault::read_text(&p).or_else(|_| std::fs::read_to_string(&p))?;
    let doc: Value = serde_json::from_str(&body)?;
    let records: Vec<PacketRecord> = doc
        .get("records")
        .cloned()
        .and_then(|v| serde_json::from_value(v).ok())
        .unwrap_or_default();
    let frames: Vec<WsFrame> = doc
        .get("frames")
        .cloned()
        .and_then(|v| serde_json::from_value(v).ok())
        .unwrap_or_default();
    {
        let mut st = STATE.lock().unwrap_or_else(|p| p.into_inner());
        let c = st.captures.entry(profile_id.to_string()).or_default();
        c.store.replace_all(records);
        c.frames.replace_all(frames);
    }
    Ok(json!({
        "ok": true,
        "profile_id": profile_id,
        "records": doc["record_count"],
        "frames": doc["frame_count"],
    }))
}

pub fn archive_delete(name: &str) -> Result<Value> {
    let p = archive_path(name)?;
    let removed = p.exists() && std::fs::remove_file(&p).is_ok();
    Ok(json!({ "ok": true, "removed": removed }))
}

fn to_summary(r: &PacketRecord) -> PacketSummary {
    let body_bytes = r
        .body_text
        .as_ref()
        .map(|b| b.len())
        .or_else(|| r.response_body_b64.as_ref().map(|b| b.len()))
        .unwrap_or(0);
    PacketSummary {
        id: r.id.clone(),
        ts: r.ts.clone(),
        url: r.url.clone(),
        method: r.method.clone(),
        r#type: r.r#type.clone(),
        status: r.status,
        mime_type: r.mime_type.clone(),
        error: r.error.clone(),
        error_kind: r.error_kind.clone(),
        target_id: r.target_id.clone(),
        target_title: r.target_title.clone(),
        has_body: body_bytes > 0,
        body_bytes,
        duration_ms: r.duration_ms,
        protocol: r.protocol.clone(),
        ws_id: r.ws_id.clone(),
        pending: r.pending,
    }
}

/// Fan-out capacity per profile: a slow consumer that falls more than this
/// many packets behind gets a `Lagged` error instead of stalling the capture
/// worker.
const BUS_CAPACITY: usize = 1024;

/// Live capture bus: one broadcast channel per profile. Senders are cheap to
/// keep around (one per profile, created on first use) and disappear with the
/// process; a profile with no listeners simply drops the send.
static PACKET_BUS: std::sync::LazyLock<Mutex<HashMap<String, broadcast::Sender<PacketSummary>>>> =
    std::sync::LazyLock::new(|| Mutex::new(HashMap::new()));

fn bus_sender(profile_id: &str) -> broadcast::Sender<PacketSummary> {
    let mut bus = PACKET_BUS.lock().unwrap_or_else(|p| p.into_inner());
    bus.entry(profile_id.to_string())
        .or_insert_with(|| broadcast::channel(BUS_CAPACITY).0)
        .clone()
}

// ======================= P5 可观测性计数器 =======================

/// P5：采集面的 per-profile 计数器。与 STATE 分离 —— 它们在锁外、worker /
/// websocket 泵路径上被更新，所以用 `AtomicU64`；丢了多少从此是可查的数，
/// 不再是"偶发卡一下就过去了"。
#[derive(Default)]
struct CaptureCounters {
    /// REST websocket 消费者落后于总线时被丢弃的条数（接收端 `Lagged(n)` 汇报）。
    /// 注意：没有消费者的 profile 永远是 0 —— 没人收就不存在"丢"。
    bus_dropped: AtomicU64,
    /// JSONL sink 打不开 / 写失败的次数。失败后沿用既有的"下次 append 重开句柄"
    /// 行为，但每次失败都记账，不再无声。
    sink_errors: AtomicU64,
}

static PACKET_STATS: std::sync::LazyLock<Mutex<HashMap<String, CaptureCounters>>> =
    std::sync::LazyLock::new(|| Mutex::new(HashMap::new()));

/// 锁内访问计数器（不把引用带出锁）。
fn stats_entry<T>(profile_id: &str, f: impl FnOnce(&CaptureCounters) -> T) -> T {
    let mut map = PACKET_STATS.lock().unwrap_or_else(|p| p.into_inner());
    f(map.entry(profile_id.to_string()).or_default())
}

/// websocket 泵消费落后：记一笔丢弃。
pub fn count_bus_dropped(profile_id: &str, n: u64) {
    stats_entry(profile_id, |c| c.bus_dropped.fetch_add(n, Ordering::Relaxed));
}

/// sink 打不开 / 写失败：记一笔。
fn count_sink_error(profile_id: &str) {
    stats_entry(profile_id, |c| c.sink_errors.fetch_add(1, Ordering::Relaxed));
}

fn stats_of(profile_id: &str) -> (u64, u64) {
    stats_entry(profile_id, |c| {
        (
            c.bus_dropped.load(Ordering::Relaxed),
            c.sink_errors.load(Ordering::Relaxed),
        )
    })
}

/// Subscribe to live packets for a profile. Used by the REST websocket
/// (`GET /ws/packets`); the receiver yields `PacketSummary` values in capture
/// order and a `Lagged(n)` error when the consumer falls behind.
pub fn subscribe(profile_id: &str) -> broadcast::Receiver<PacketSummary> {
    bus_sender(profile_id).subscribe()
}

/// 记录入库。同 id 的记录已经存在（请求发出时先落的那条「进行中」）就原地
/// 更新，否则新插一条。进行中的记录只在内存里；收尾之后才追加到 JSONL。
fn store_record(profile_id: &str, rec: PacketRecord) {
    // P0：序列化与配置读取都挪到锁外。配置只需读一次 —— `configure()` 走
    // `refresh_worker()`，worker 重启后必然重新读到新配置，不会陈旧。
    let (persist, cap_size) = with_capture(profile_id, |c| (c.config.persist, c.config.buffer_size));
    let summary = to_summary(&rec);
    let persist_line = if persist && !rec.pending {
        serde_json::to_string(&rec).ok()
    } else {
        None
    };
    {
        let mut st = STATE.lock().unwrap_or_else(|p| p.into_inner());
        let cap = st.captures.entry(profile_id.to_string()).or_default();
        // `buffer_size` 是唯一口径：>0 → 逐出到该条数；0（不限制）→ 一条不逐。
        let want = budget_for(cap_size);
        if cap.store.budget().max_records != want.max_records {
            cap.store.set_budget(want);
        }
        if cap.store.get(&rec.id).is_some() {
            cap.store.replace(rec);
        } else {
            cap.store.insert(rec);
        }
    }
    if let Some(line) = persist_line {
        sink_append(profile_id, SinkKind::Packets, &line);
    }
    // Fan out to live consumers (GET /ws/packets). Deliberately outside the
    // state lock: `send` only takes the bus lock, so a slow websocket client
    // can never stall the capture worker. No receivers is not an error.
    let _ = bus_sender(profile_id).send(summary);
}

fn push_record(profile_id: &str, rec: PacketRecord) {
    store_record(profile_id, rec);
}

// ======================= public config / query API =======================

pub fn status(profile_id: &str) -> Value {
    status_json(profile_id)
}

/// Profile ids that have packet-capture data, most recent first: in-memory
/// buffers plus persisted JSONL files under `<data_root>/packets/`. This
/// deliberately includes temporary / API-created profiles (hidden by
/// `profile::list_all`) and profiles already deleted on close — their JSONL
/// survives — so the packet console can still show their captures.
pub fn capture_targets() -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    // Persisted JSONL first, newest file first — the target the user most
    // likely just finished capturing.
    let mut files: Vec<(std::time::SystemTime, String)> = crate::store::data_root()
        .ok()
        .and_then(|root| std::fs::read_dir(root.join("packets")).ok())
        .into_iter()
        .flatten()
        .flatten()
        .filter_map(|e| {
            let p = e.path();
            if p.extension().and_then(|s| s.to_str()) != Some("jsonl") {
                return None;
            }
            let stem = p.file_stem()?.to_str()?.to_string();
            if stem.is_empty() {
                return None;
            }
            // "<id>.frames.jsonl" holds socket frames for the same profile —
            // it is not a capture target of its own.
            if stem.ends_with(".frames") {
                return None;
            }
            let mtime = e.metadata().ok()?.modified().ok()?;
            Some((mtime, stem))
        })
        .collect();
    files.sort_by(|a, b| b.0.cmp(&a.0));
    out.extend(files.into_iter().map(|(_, stem)| stem));
    // Then live in-memory buffers (capture in progress, persist off).
    if let Ok(st) = STATE.lock() {
        out.extend(st.captures.keys().cloned());
    }
    // Dedup, keeping the first (most recent) occurrence.
    let mut seen = HashSet::new();
    out.retain(|id| seen.insert(id.clone()));
    out
}

/// Apply a partial config patch and restart the worker so new settings take
/// effect (worst case a few ms of re-attach). Returns the fresh status.
pub fn configure(profile_id: &str, patch: &PacketCapturePatch) -> Result<Value> {
    // 0 is a valid value: it means "no cap, keep the whole session", which is
    // also the default. The UI's 缓冲上限 selector offers it as 不限制.
    with_capture(profile_id, |c| {
        let cfg = &mut c.config;
        if let Some(v) = patch.enabled {
            cfg.enabled = v;
        }
        if let Some(v) = patch.body_capture {
            cfg.body_capture = v;
        }
        if let Some(v) = patch.max_body_bytes {
            cfg.max_body_bytes = v;
        }
        if let Some(v) = patch.persist {
            cfg.persist = v;
        }
        if let Some(v) = patch.filter_urls.clone() {
            cfg.filter_urls = v;
        }
        if let Some(v) = patch.capture_types.clone() {
            cfg.capture_types = v;
        }
        if let Some(v) = patch.skip_data {
            cfg.skip_data = v;
        }
        if let Some(v) = patch.redact_sensitive {
            cfg.redact_sensitive = v;
        }
        if let Some(v) = patch.buffer_size {
            cfg.buffer_size = v;
        }
    });
    // Restart picks up the new snapshot; a no-op when disabled.
    refresh_worker(profile_id);
    Ok(status_json(profile_id))
}

// `PacketQuery` 已迁到 `packet_store`（在本模块顶部 re-export）。字段语义与
// `record_matches` 一一对应：查询条件的**最终判定**始终在下面那个谓词里，
// `PacketStore` 的索引只负责把候选集缩小。

fn header_hit(h: &Value, needle: &str) -> bool {
    h.as_object()
        .map(|m| {
            m.iter().any(|(k, v)| {
                k.to_lowercase().contains(needle)
                    || v.as_str()
                        .map(|s| s.to_lowercase().contains(needle))
                        .unwrap_or(false)
            })
        })
        .unwrap_or(false)
}

/// Full-text match against everything a request carries.
fn text_hit(r: &PacketRecord, needle: &str) -> bool {
    if r.url.to_lowercase().contains(needle) {
        return true;
    }
    if header_hit(&r.request_headers, needle) || header_hit(&r.response_headers, needle) {
        return true;
    }
    if let Some(p) = &r.post_data {
        if p.to_lowercase().contains(needle) {
            return true;
        }
    }
    if let Some(b) = &r.body_text {
        if b.to_lowercase().contains(needle) {
            return true;
        }
    }
    false
}

fn record_body_len(r: &PacketRecord) -> usize {
    r.body_text
        .as_ref()
        .map(|b| b.len())
        .or_else(|| r.response_body_b64.as_ref().map(|b| b.len()))
        .unwrap_or(0)
}

fn host_of(url: &str) -> String {
    url::Url::parse(url)
        .ok()
        .and_then(|u| u.host_str().map(str::to_string))
        .unwrap_or_default()
}

/// 失败原因分类（`PacketRecord::error_kind`）。
///
/// Chromium 的 `loadingFailed.errorText` 给的是 `net::ERR_*` 裸字符串，
/// 一眼看去分不清"域名解析不了"和"连接被拒"—— 而这两者的处置完全相反
/// （前者查 DNS/hosts/proxy，后者查目标站是否在拦）。
///
/// 分类取值（前端按这个给可读说明）：
/// - `dns` —— 域名解析失败
/// - `tls` —— TLS/证书握手问题
/// - `timeout` —— 超时
/// - `blocked` —— 被本地规则/扩展/浏览器拦截（不是网络问题）
/// - `refused` —— 目标主动拒绝连接
/// - `reset` —— 连接被重置
/// - `connection` —— 其它连接层失败（不可达等）
/// - `protocol` —— 协议层错误（HTTP 解析失败等）
/// - `unknown` —— 认不出来
pub fn error_kind(raw: &str) -> &'static str {
    let s = raw.to_ascii_lowercase();
    // 顺序有讲究：先判"被拦截"（最容易被误当成网络问题），再判 TLS，
    // 最后才是笼统的 connection。
    if s.contains("blockedbyclient")
        || s.contains("blocked_by_client")
        || s.contains("blockedbyresponse")
        || s.contains("blockedbyadmin")
        || s.contains("blockedbyextension")
        || s.contains("blockedbyother")
        || s.contains("blockedbyparent")
        || s.contains("insufficientresources")
        || s.contains("blocked")
        || s.contains("csp")
    {
        return "blocked";
    }
    if s.contains("timeout") || s.contains("timedout") || s.contains("timed_out") {
        return "timeout";
    }
    if s.contains("certificate")
        || s.contains("ssl")
        || s.contains("tls")
        || s.contains("bad_cert")
        || s.contains("cert_")
    {
        return "tls";
    }
    if s.contains("name_not_resolved")
        || s.contains("name_resolution")
        || s.contains("dns")
        || s.contains("host_not_found")
        || s.contains("nodata")
    {
        return "dns";
    }
    if s.contains("connection_refused") || s.contains("refused") {
        return "refused";
    }
    if s.contains("connection_reset") || s.contains("reset") || s.contains("aborted") {
        return "reset";
    }
    if s.contains("http2") || s.contains("http_2") || s.contains("spdy") || s.contains("protocol") {
        return "protocol";
    }
    if s.contains("connection")
        || s.contains("unreachable")
        || s.contains("network_changed")
        || s.contains("internet_disconnected")
        || s.contains("socket")
        || s.contains("proxy")
    {
        return "connection";
    }
    "unknown"
}

/// 失败原因的中文可读说明（前端直接用，避免各处各写一份）。
pub fn error_kind_label(kind: &str) -> &'static str {
    match kind {
        "dns" => "域名解析失败（检查 DNS / hosts / 代理）",
        "tls" => "TLS 握手或证书问题",
        "timeout" => "请求超时",
        "blocked" => "被本地规则或扩展拦截（不是网络故障）",
        "refused" => "目标拒绝连接",
        "reset" => "连接被重置",
        "connection" => "连接层失败（不可达 / 代理异常）",
        "protocol" => "协议层错误",
        _ => "未知失败原因",
    }
}

/// Status filter grammar: "404" exact, "4xx" class, "error" (>=400 or failed),
/// ">=500", "<300".
pub(crate) fn status_matches(status: Option<u16>, failed: bool, s: &str) -> bool {
    if s.eq_ignore_ascii_case("error") {
        return failed || status.map(|c| c >= 400).unwrap_or(false);
    }
    if s.len() == 3 && s.get(1..).is_some_and(|suffix| suffix.eq_ignore_ascii_case("xx")) {
        return s[..1]
            .parse::<u16>()
            .ok()
            .zip(status)
            .map(|(class, st)| st / 100 == class)
            .unwrap_or(false);
    }
    if let Some(rest) = s.strip_prefix(">=") {
        return rest
            .parse::<u16>()
            .ok()
            .zip(status)
            .map(|(n, st)| st >= n)
            .unwrap_or(false);
    }
    if let Some(rest) = s.strip_prefix('<') {
        return rest
            .parse::<u16>()
            .ok()
            .zip(status)
            .map(|(n, st)| st < n)
            .unwrap_or(false);
    }
    match s.parse::<u16>() {
        Ok(n) => status == Some(n),
        // Unparseable status filter: ignore it rather than hide everything.
        Err(_) => true,
    }
}

/// 状态码条件的写法是否合法（断点规则保存前校验用）。列表筛选遇到不认识的写法
/// 是「当没写」；但断点规则写错不该悄悄变成「每个响应都停」。
pub(crate) fn status_spec_valid(s: &str) -> bool {
    let s = s.trim();
    if s.eq_ignore_ascii_case("error") {
        return true;
    }
    if s.len() == 3 && s.get(1..).is_some_and(|suffix| suffix.eq_ignore_ascii_case("xx")) {
        return s[..1].parse::<u16>().is_ok();
    }
    if let Some(rest) = s.strip_prefix(">=") {
        return rest.parse::<u16>().is_ok();
    }
    if let Some(rest) = s.strip_prefix('<') {
        return rest.parse::<u16>().is_ok();
    }
    s.parse::<u16>().is_ok()
}

/// Does one record satisfy a structured query? The console's search box and the
/// REST query parameters both land here, so the two cannot drift apart.
pub fn record_matches(r: &PacketRecord, q: &PacketQuery) -> bool {
    if let Some(u) = q.url.as_deref().filter(|u| !u.is_empty()) {
        if !url_match(u, &r.url) {
            return false;
        }
    }
    if let Some(s) = q.status.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
        if !status_matches(r.status, r.error.is_some(), s) {
            return false;
        }
    }
    if let Some(m) = q.method.as_deref().filter(|m| !m.is_empty()) {
        if !r.method.eq_ignore_ascii_case(m.trim()) {
            return false;
        }
    }
    if let Some(t) = q.kind.as_deref().filter(|t| !t.is_empty()) {
        if !r.r#type.eq_ignore_ascii_case(t.trim()) {
            return false;
        }
    }
    if let Some(d) = q.domain.as_deref().map(|d| d.trim().to_lowercase()).filter(|d| !d.is_empty()) {
        if !host_of(&r.url).to_lowercase().contains(d.as_str()) {
            return false;
        }
    }
    if let Some(m) = q.mime.as_deref().map(|m| m.trim().to_lowercase()).filter(|m| !m.is_empty()) {
        match &r.mime_type {
            Some(t) if t.to_lowercase().contains(m.as_str()) => {}
            _ => return false,
        }
    }
    if let Some(min) = q.min_size {
        if record_body_len(r) < min {
            return false;
        }
    }
    if let Some(slow) = q.slower_than {
        if r.duration_ms.unwrap_or(-1) < slow {
            return false;
        }
    }
    // Directed searches are literal substrings, including spaces in phrases.
    for (filter, request, response) in [
        (&q.body, true, true),
        (&q.request_body, true, false),
        (&q.response_body, false, true),
    ] {
        if let Some(needle) = filter.as_deref().filter(|s| !s.is_empty()).map(str::to_lowercase) {
            let request_hit = request && r.post_data.as_deref()
                .is_some_and(|body| body.to_lowercase().contains(&needle));
            let response_hit = response && r.body_text.as_deref()
                .is_some_and(|body| body.to_lowercase().contains(&needle));
            if !request_hit && !response_hit {
                return false;
            }
        }
    }
    if let Some(needle) = q.header.as_deref().filter(|s| !s.is_empty()).map(str::to_lowercase) {
        if !header_hit(&r.request_headers, &needle) && !header_hit(&r.response_headers, &needle) {
            return false;
        }
    }
    // Full-text: every whitespace-separated term must match (AND).
    for term in q.q.as_deref().unwrap_or("").split_whitespace() {
        if !text_hit(r, &term.to_lowercase()) {
            return false;
        }
    }
    true
}

/// List captured packets, newest first, applying a structured query.
///
/// P0：查询下推到 `PacketStore` —— 它按索引选出候选集、按 seq 降序遍历，并在
/// 凑够 `limit` 时立即停止（旧实现先收全量再 truncate）。最终判定仍由
/// `record_matches` 完成，所以索引不会改变查询语义，最坏只是退化成全扫。
///
/// P1-γ：返回体带 `has_more` / `next_cursor` / `stale`（见 `PacketQuery::before_seq`）。
/// **刻意没有 `total`**：统计总数必须扫完候选集，会把上面的提前终止作废。
pub fn list_query(profile_id: &str, q: &PacketQuery) -> Value {
    let st = STATE.lock().unwrap_or_else(|p| p.into_inner());
    let QueryOutcome {
        rows,
        has_more,
        next_cursor,
        stale,
        ..
    } = match st.captures.get(profile_id) {
        Some(cap) => cap.store.query(q, |r| record_matches(r, q)),
        None => QueryOutcome {
            rows: Vec::new(),
            scanned: 0,
            has_more: false,
            next_cursor: None,
            stale: false,
        },
    };
    let out: Vec<PacketSummary> = rows.into_iter().map(to_summary).collect();
    json!({
        "profile_id": profile_id,
        "count": out.len(),
        "packets": out,
        "has_more": has_more,
        "next_cursor": next_cursor,
        "stale": stale,
    })
}

/// List captured packets, newest first, with optional filters.
pub fn list(
    profile_id: &str,
    limit: Option<usize>,
    url: Option<&str>,
    status: Option<&str>,
    method: Option<&str>,
    r#type: Option<&str>,
) -> Value {
    list_query(
        profile_id,
        &PacketQuery {
            limit,
            url: url.map(str::to_string),
            status: status.map(str::to_string),
            method: method.map(str::to_string),
            kind: r#type.map(str::to_string),
            ..Default::default()
        },
    )
}

/// P0：给测试用例运行器的一次性观测快照 —— 摘要 + 响应体一次取齐。
///
/// 返回 `(摘要 JSON（同 `list()` 形状）, id -> body_text)`。旧路径里断言评估
/// 对每个断言都回调一次 `get()`：n 个断言就是 n 次「抢全局锁 + 把整条记录
/// 序列化成 JSON」，在 `MAX_OBSERVED = 5000` 下退化成 O(n²)，而且会跟采集
/// worker 抢同一把锁。现在锁只抢一次，断言侧只读纯内存的 map。
///
/// body 只在 `max_total_bytes` 预算内存在，所以快照额外占用的内存与 store
/// 同量级；「不限制」口径下才会跟着放大（用户显式选择的结果）。
pub fn observe(profile_id: &str, limit: usize) -> (Value, HashMap<String, String>) {
    let st = STATE.lock().unwrap_or_else(|p| p.into_inner());
    let Some(cap) = st.captures.get(profile_id) else {
        return (
            json!({ "profile_id": profile_id, "count": 0, "packets": [] }),
            HashMap::new(),
        );
    };
    let take = if limit == 0 { usize::MAX } else { limit };
    let mut packets: Vec<PacketSummary> = Vec::new();
    let mut bodies: HashMap<String, String> = HashMap::new();
    for rec in cap.store.iter_rev().take(take) {
        if let Some(b) = rec.body_text.as_deref().filter(|b| !b.is_empty()) {
            bodies.insert(rec.id.clone(), b.to_string());
        }
        packets.push(to_summary(rec));
    }
    (
        json!({ "profile_id": profile_id, "count": packets.len(), "packets": packets }),
        bodies,
    )
}

/// 最近 N 条抓包的**完整记录**（按时间正序）。
///
/// 给自动异常发现用 —— 它需要 `duration_ms` / `status` / `error` 这些
/// 摘要里也有、但不需要响应体的字段。`observe` 已经能给出摘要，但为了
/// 避免"同一份数据取两次锁"，这里单独给一个只取记录的轻量入口。
///
/// `limit == 0` 表示不限。
pub fn recent_records(profile_id: &str, limit: usize) -> Vec<PacketRecord> {
    let st = STATE.lock().unwrap_or_else(|p| p.into_inner());
    let Some(cap) = st.captures.get(profile_id) else {
        return Vec::new();
    };
    let take = if limit == 0 { usize::MAX } else { limit };
    let mut recs: Vec<PacketRecord> = cap.store.iter_rev().take(take).cloned().collect();
    // iter_rev 是"新的在前"，异常发现按时间正序读更顺手。
    recs.reverse();
    recs
}

/// One full record (headers + body). Errors with NOT_FOUND when absent.
pub fn get(profile_id: &str, id: &str) -> Result<Value> {
    let st = STATE.lock().unwrap_or_else(|p| p.into_inner());
    let cap = st
        .captures
        .get(profile_id)
        .ok_or_else(|| anyhow!("no capture state for profile {profile_id}"))?;
    // P0：走 `by_id` 索引 —— O(1)，不再线性扫描整轮抓包。
    let rec = cap
        .store
        .get(id)
        .ok_or_else(|| anyhow!("packet {id} not found"))?;
    Ok(json!(rec))
}

/// P3：本地结构化解码一条记录的响应体。取记录后交给 [`crate::packet_decode`]
/// 的注册表按序 probe；REST / Tauri / MCP 三个出口共用。
pub fn decode(profile_id: &str, id: &str) -> Result<Value> {
    let st = STATE.lock().unwrap_or_else(|p| p.into_inner());
    let cap = st
        .captures
        .get(profile_id)
        .ok_or_else(|| anyhow!("no capture state for profile {profile_id}"))?;
    let rec = cap
        .store
        .get(id)
        .ok_or_else(|| anyhow!("packet {id} not found"))?;
    Ok(match crate::packet_decode::decode_record(rec) {
        Some(mut v) => {
            if let Some(o) = v.as_object_mut() {
                o.insert("decoded".into(), json!(true));
                o.insert("packet_id".into(), json!(id));
            }
            v
        }
        None => json!({ "decoded": false, "packet_id": id, "note": "没有解码器命中：响应体缺失或不是可识别的格式" }),
    })
}

/// P4 状态类目：2xx/3xx/4xx/5xx/其他具体码；无状态码时按 error 区分。
fn status_class(status: Option<u16>, errored: bool) -> String {
    match status {
        Some(s) if (200..300).contains(&s) => "2xx".into(),
        Some(s) if (300..400).contains(&s) => "3xx".into(),
        Some(s) if (400..500).contains(&s) => "4xx".into(),
        Some(s) if (500..600).contains(&s) => "5xx".into(),
        Some(s) => format!("{s}"),
        None if errored => "error".into(),
        _ => "other".into(),
    }
}

/// 没有编码长度时的字节估算：text 按字节数；b64 按 3/4 还原。
fn body_size(rec: &PacketRecord) -> u64 {
    rec.body_text
        .as_deref()
        .map(|t| t.len() as u64)
        .or_else(|| rec.response_body_b64.as_deref().map(|b| b.len() as u64 * 3 / 4))
        .unwrap_or(0)
}

/// P4：全量口径的流量聚合（锁内一次遍历）。服务 CLI / MCP / 自动化 ——
/// **前端分组树刻意不吃这个接口**：它需要组内明细联动，且只统计"已加载的页"；
/// 本函数是全量口径，两份数据的口径差异是设计决定。
///
/// `by` ∈ {host, method, type, status}（status 按类目 2xx/3xx/4xx/5xx/error）。
/// 每桶 `{key, count, errors, bytes, total_ms, avg_ms, max_ms}`，按 count 降序
/// （平局按 key 字典序，输出稳定）。`bytes = encoded_data_length ?? 响应体估算`。
pub fn aggregate(profile_id: &str, by: &str) -> Result<Value> {
    if !matches!(by, "host" | "method" | "type" | "status") {
        return Err(anyhow!("by must be one of host|method|type|status, got `{by}`"));
    }
    let st = STATE.lock().unwrap_or_else(|p| p.into_inner());
    let cap = st
        .captures
        .get(profile_id)
        .ok_or_else(|| anyhow!("no capture state for profile {profile_id}"))?;
    #[derive(Default)]
    struct Bucket {
        count: u64,
        /// `error` 非空的记录数（CDP 层面的失败：net::ERR_*）。
        errors: u64,
        /// 有问题的记录数 = `error` 非空 **或** status >= 400 —— 与列表页
        /// 「错误」的口径一致（前端 stats.errors 就是这么算的）。两个计数
        /// 都留着：`errors` 是网络失败，`problems` 才是界面上那个「N 个错误」。
        problems: u64,
        bytes: u64,
        /// 缓存命中请求的字节（未走真实网络）。
        cache_bytes: u64,
        total_ms: i64,
        max_ms: i64,
        /// 有 duration 的记录数 —— avg 的分母（error/未完成的记录没有 duration，
        /// 不能稀释平均值）。
        timed: u64,
    }
    /// 分桶与全量合计共用同一套累加逻辑，避免两处口径漂移。
    fn bump(b: &mut Bucket, err: bool, problem: bool, bytes: u64, ms: Option<i64>) {
        b.count += 1;
        if err {
            b.errors += 1;
        }
        if problem {
            b.problems += 1;
        }
        b.bytes += bytes;
        if let Some(ms) = ms {
            b.total_ms += ms;
            b.timed += 1;
            if ms > b.max_ms {
                b.max_ms = ms;
            }
        }
    }
    fn avg_of(b: &Bucket) -> i64 {
        if b.timed > 0 {
            b.total_ms / b.timed as i64
        } else {
            0
        }
    }

    let mut buckets: HashMap<String, Bucket> = HashMap::new();
    // 全量合计。会话条显示的是它（全量），列表底部的统计只覆盖当前这一页 ——
    // 界面上两处必须不同源、各自标明口径。
    let mut g = Bucket::default();
    for rec in cap.store.iter() {
        let key = match by {
            "host" => url::Url::parse(&rec.url)
                .ok()
                .and_then(|u| u.host_str().map(str::to_string))
                .unwrap_or_else(|| "(invalid url)".into()),
            "method" => rec.method.clone(),
            "type" => rec.r#type.clone(),
            _ => status_class(rec.status, rec.error.is_some()),
        };
        let err = rec.error.is_some();
        let problem = err || rec.status.map(|s| s >= 400).unwrap_or(false);
        let bytes = rec
            .encoded_data_length
            .map(|n| n as u64)
            .unwrap_or_else(|| body_size(rec));
        let b = buckets.entry(key).or_default();
        if rec.cached {
            b.cache_bytes += bytes;
            g.cache_bytes += bytes;
        }
        bump(b, err, problem, bytes, rec.duration_ms);
        bump(&mut g, err, problem, bytes, rec.duration_ms);
    }
    let total: u64 = buckets.values().map(|b| b.count).sum();
    let mut rows: Vec<Value> = buckets
        .into_iter()
        .map(|(key, b)| {
            json!({
                "key": key,
                "count": b.count,
                "errors": b.errors,
                "problems": b.problems,
                "bytes": b.bytes,
                "cache_bytes": b.cache_bytes,
                "total_ms": b.total_ms,
                "avg_ms": avg_of(&b),
                "max_ms": b.max_ms,
            })
        })
        .collect();
    rows.sort_by(|x, y| {
        y["count"]
            .as_u64()
            .unwrap_or(0)
            .cmp(&x["count"].as_u64().unwrap_or(0))
            .then_with(|| x["key"].as_str().cmp(&y["key"].as_str()))
    });
    Ok(json!({
        "profile_id": profile_id,
        "by": by,
        "total": total,
        "bucket_count": rows.len(),
        // 全量合计（不分桶）：会话条用它。列表页的 stats 只算当前已加载的那一页，
        // 两处口径不同，界面上必须各自标注，不能混用。
        "totals": {
            "count": g.count,
            "errors": g.errors,
            "problems": g.problems,
            "bytes": g.bytes,
            "cache_bytes": g.cache_bytes,
            "net_bytes": g.bytes.saturating_sub(g.cache_bytes),
            "total_ms": g.total_ms,
            "avg_ms": avg_of(&g),
            "max_ms": g.max_ms,
            "timed": g.timed,
        },
        "buckets": rows,
    }))
}

/// Empty the in-memory buffer and delete the JSONL file when present.
pub fn clear(profile_id: &str) -> Value {
    let removed = with_capture(profile_id, |c| {
        let n = c.store.len();
        c.store.clear();
        // Frames belong to the same session view: clearing the console should
        // not leave orphaned socket frames behind.
        c.frames.clear();
        c.source = PacketSource::Live;
        n
    });
    // 先关 sink 再删文件：长驻句柄没关掉时 Windows 会拒绝删除（共享冲突）。
    sink_close(profile_id);
    if let Some(path) = packets_jsonl(profile_id) {
        remove_jsonl(&path);
    }
    if let Some(path) = frames_jsonl(profile_id) {
        remove_jsonl(&path);
    }
    json!({ "ok": true, "profile_id": profile_id, "removed": removed })
}

// ======================= worker lifecycle =======================

fn refresh_worker(profile_id: &str) {
    stop_worker(profile_id);
    maybe_spawn_worker(profile_id);
}

/// Spawn the capture worker for a profile when its config has capture enabled.
/// Safe to call on every launch: no-op when the worker is already alive.
pub fn maybe_spawn_worker(profile_id: &str) {
    if !capture_config(profile_id).enabled {
        return;
    }
    let mut st = STATE.lock().unwrap_or_else(|p| p.into_inner());
    let cap = st.captures.entry(profile_id.to_string()).or_default();
    if cap.worker.is_some() {
        return;
    }
    let (tx, rx) = watch::channel(false);
    let pid = profile_id.to_string();
    let task_pid = pid.clone();
    let cdp_stats: Arc<Mutex<Option<Arc<ConnStats>>>> = Arc::new(Mutex::new(None));
    let task_cdp_stats = Arc::clone(&cdp_stats);
    let ready: Arc<Mutex<std::collections::HashSet<String>>> = Arc::default();
    let task_ready = Arc::clone(&ready);
    // 同步命令（如 Tauri 的 `packet_configure`）会在主线程上走到这里 ——
    // 那里没有 Tokio 上下文，裸 `tokio::spawn` 会 panic 并 abort 进程
    // （实测 2026-09-17，见 spawn.rs 的模块注释）。
    let task = crate::spawn::detach(async move {
        run_worker(task_pid, rx, task_cdp_stats, task_ready).await;
    });
    cap.worker = Some(WorkerHandle { cancel: tx, task, cdp_stats, ready });
}

/// Stop the capture worker (call on profile exit or disable).
pub fn stop_worker(profile_id: &str) {
    let handle = {
        let mut st = STATE.lock().unwrap_or_else(|p| p.into_inner());
        st.captures.get_mut(profile_id).and_then(|c| c.worker.take())
    };
    if let Some(h) = handle {
        let _ = h.cancel.send(true);
        h.task.abort();
    }
    // worker 停了就没人再做定时 flush，这里把最后几行落盘（句柄留着，重开时不丢）。
    sink_flush(profile_id);
}

/// 采集 worker 自行终止时，把自己的句柄摘掉。
///
/// 必须摘：`maybe_spawn_worker` 只看 `cap.worker.is_some()`，句柄留着就等于
/// "永久占位"—— 一次终止会让后续所有启动请求都被 no-op 掉，把「日志刷屏」
/// 换成「采集再也起不来」，反而更糟。
/// 只清字段、不 abort（当前任务正在自己退出，abort 自己是没意义的）。
fn clear_worker_handle(profile_id: &str) {
    let mut st = STATE.lock().unwrap_or_else(|p| p.into_inner());
    if let Some(cap) = st.captures.get_mut(profile_id) {
        cap.worker = None;
    }
}

async fn run_worker(
    profile_id: String,
    mut cancel: watch::Receiver<bool>,
    cdp_stats: Arc<Mutex<Option<Arc<ConnStats>>>>,
    ready: Arc<Mutex<std::collections::HashSet<String>>>,
) {
    let mut backoff_ms = 300u64;
    // 「profile 已经不在运行」是终止性错误（与 fetch_intercept / traffic_stats
    // 同因）：引擎退出后没有可 attach 的对象，无限重试只会在 launcher 日志里
    // 每 5s 刷一条，并且让这个 worker 永远占着 `captures` 里的位置。
    let mut gone_streak = 0u32;
    loop {
        if *cancel.borrow() {
            return;
        }
        let attempt_started = std::time::Instant::now();
        match worker_once(&profile_id, &mut cancel, &cdp_stats, &ready).await {
            Ok(()) => return, // clean shutdown (cancel while connected)
            Err(e) => {
                eprintln!("[packet-capture] worker {profile_id}: {e}");
                if *cancel.borrow() {
                    return;
                }
                // 上一条连接稳定活过 30s 就把退避复位：否则一次抖动之后每次重连
                // 都白等 5s，这段时间的请求一条都抓不到。
                if attempt_started.elapsed() >= std::time::Duration::from_secs(30) {
                    backoff_ms = 300;
                }
                if e.to_string().contains("not running with CDP") {
                    gone_streak += 1;
                    if gone_streak >= 3 {
                        eprintln!(
                            "[packet-capture] worker {profile_id}: profile gone {gone_streak}x — worker exits instead of retrying"
                        );
                        clear_worker_handle(&profile_id);
                        return;
                    }
                } else {
                    gone_streak = 0;
                }
                tokio::select! {
                    _ = tokio::time::sleep(std::time::Duration::from_millis(backoff_ms)) => {}
                    _ = cancel.changed() => return,
                }
                backoff_ms = (backoff_ms * 2).min(5000);
            }
        }
    }
}
// ======================= CDP worker =======================

struct Inflight {
    session: String,
    /// CDP requestId（裸的，不带 session 前缀）。P2：握手记录的 `ws_id` 与
    /// 重定向 hop 记录的 id 规则都要用它。
    request_id: String,
    target_id: String,
    target_title: Option<String>,
    url: String,
    method: String,
    r#type: String,
    ts: String,
    request_headers: Value,
    post_data: Option<String>,
    status: Option<u16>,
    mime_type: Option<String>,
    response_headers: Value,
    error: Option<String>,
    /// 失败原因的结构化分类（见 `PacketRecord::error_kind`）。`loadingFailed`
    /// 时按 `errorText` / `blockedReason` 归类。
    error_kind: Option<String>,
    encoded_data_length: Option<i64>,
    /// 命中缓存（公共缓存 X-Forxy-Cache: HIT，或 Chromium 磁盘/内存缓存）。
    /// 命中的请求没有走真实网络，字节不应计入"网络流量"。
    cached: bool,
    /// 缓存命中来源（见 `PacketRecord::cache_source`）：`public-cache` /
    /// `disk` / `memory` / `revalidated`。只在最终记录里落地，重定向的
    /// 中间跳没有响应头可判 → `None`。
    cache_source: Option<String>,
    /// 请求发起者（见 `PacketRecord::initiator`），`requestWillBeSent` 时抓到
    /// 就定下来，之后不再变。
    initiator: Option<Value>,
    /// `Network.requestWillBeSent` monotonic timestamp (seconds).
    start_ts: Option<f64>,
    /// `Network.responseReceived` monotonic timestamp (seconds) — with
    /// `start_ts` this yields the time to first byte.
    resp_ts: Option<f64>,
    /// CDP ResourceTiming object from `Network.responseReceived.response`.
    timing: Option<Value>,
    protocol: Option<String>,
    remote_ip: Option<String>,
    remote_port: Option<i64>,
    /// P2：已经收尾的重定向跳数。第 n 次 `redirectResponse` 会把当前 inflight
    /// 收尾成 `"{key}#r{n}"` 的完整记录，然后 hops+1 继续下一跳。
    hops: u32,
    /// 当前这一跳的上一条记录 id（hop 记录或 None）。最终记录带着它出存储，
    /// 整条链可以倒着 `get()` 回溯。
    redirect_of: Option<String>,
    /// `Network.dataReceived` 累计的（解码后）字节数。
    bytes_received: u64,
    /// 响应头声明的正文字节数。只在响应**没有压缩**时记（那时收到的字节数才
    /// 和它可比）。
    content_length: Option<u64>,
    /// 最后一次 `dataReceived` 的单调时间戳。
    last_data_ts: Option<f64>,
    /// 按字节数判定「网络层已经收完」的时刻。之后还没等到 `loadingFinished`
    /// 就由事件循环的 tick 兜底收尾（见 [`NET_DONE_GRACE`]）。
    net_done_at: Option<std::time::Instant>,
    /// 这条记录是首波兜网建的（见 [`arm_first_wave_net`]）。兜网那份是完整发送头，
    /// 渲染进程侧的请求事件后到时不拿它（只有页面显式设置的头）覆盖这一份。
    via_net: bool,
    /// 请求发出时渲染进程侧的采集还没接上（兜网建的，或者从响应事件补建的）。
    /// 浏览器只为渲染进程侧看见过的请求留正文 —— 这种的 `getResponseBody` 必然
    /// 失败，收尾时给一句说得通的原因，而不是引擎的原始报错。
    blind_start: bool,
    /// 渲染进程侧报告过这条请求 —— 即这个会话的采集就位（`Network.enable` 回包）
    /// **之后**到过它的 Network 事件。主文档的 `requestWillBeSent` / `responseReceived`
    /// 是浏览器侧发的，采集就位之前也会到；而 `loadingFinished` 是渲染进程侧发的：
    /// 页面在采集就位之前就加载完的话它永远不来（实测内核 156，网页弹出的新标签页
    /// 的主文档就是这样），记录会一直「进行中」。所以「状态已知 + 这个标记为假 +
    /// 过了 [`NET_ONLY_GRACE`]」要由 tick 收尾。
    renderer_seen: bool,
    /// 状态第一次得知的时刻（见 [`renderer_seen`]）。
    status_at: Option<std::time::Instant>,
}

/// 首波兜网开着的时间上限。正常几十毫秒就撤（`Network.enable` 一回包）；
/// 到这个上限说明这个 target 的渲染进程侧采集始终没接上（target 已死之类），
/// 不能让它永远走拦截 —— 每个请求多一次往返、还不走缓存。
const NET_ARM_CAP: std::time::Duration = std::time::Duration::from_secs(10);
/// 状态得知之后，再等这么久还没有渲染进程侧的任何事件，就认定「渲染进程侧没
/// 看见这条请求」，按「正文没有保留」收尾（渲染进程侧若接上了，`loadingFinished`
/// 会正常来）。
const NET_ONLY_GRACE: std::time::Duration = std::time::Duration::from_millis(2000);

/// 一次重定向发生时，"上一跳"已经确定的全部信息。从 [`Inflight`] 拷出来的纯
/// 数据（不含任何 CDP 状态），`redirect_hop_record` 据此组装上一跳的完整记录；
/// 独立成 pub 结构是为了让集成测试能不走 CDP worker 直接构造输入。
pub struct HopSnapshot<'a> {
    pub session: &'a str,
    pub request_id: &'a str,
    /// 本跳的序号（第一条 3xx 是 0）。
    pub hop_index: u32,
    /// 上一跳记录的 id（首跳为 None）。
    pub redirect_of: Option<String>,
    pub key: String,
    pub url: String,
    pub method: String,
    pub r#type: String,
    pub ts: String,
    pub start_ts: Option<f64>,
    pub resp_ts: Option<f64>,
    pub request_headers: Value,
    pub post_data: Option<String>,
    pub timing: Option<Value>,
    pub protocol: Option<String>,
    pub remote_ip: Option<String>,
    pub remote_port: Option<i64>,
    pub target_id: Option<String>,
    pub target_title: Option<String>,
}

impl Inflight {
    fn snapshot(&self) -> HopSnapshot<'_> {
        HopSnapshot {
            session: &self.session,
            request_id: &self.request_id,
            hop_index: self.hops,
            redirect_of: self.redirect_of.clone(),
            key: format!("{}::{}", self.session, self.request_id),
            url: self.url.clone(),
            method: self.method.clone(),
            r#type: self.r#type.clone(),
            ts: self.ts.clone(),
            start_ts: self.start_ts,
            resp_ts: self.resp_ts,
            request_headers: self.request_headers.clone(),
            post_data: self.post_data.clone(),
            timing: self.timing.clone(),
            protocol: self.protocol.clone(),
            remote_ip: self.remote_ip.clone(),
            remote_port: self.remote_port,
            target_id: if self.target_id.is_empty() {
                None
            } else {
                Some(self.target_id.clone())
            },
            target_title: self.target_title.clone(),
        }
    }
}

#[derive(Clone)]
struct TargetMeta {
    target_id: String,
    title: Option<String>,
}

/// 给一个页面会话开 Network 域，失败就退避重试。目标还停在起跑线上时这条调用
/// 不会回包；会话已经没了（标签页关了）或连接断了就停。
///
/// 回包之后把这个 target 记进 `ready`：等着的调用方（`wait_target_ready`）据此知道
/// 「现在跳转，第一个请求就在抓包范围内」。
fn enable_network_with_retry(
    handle: CdpHandle,
    session: String,
    profile_id: String,
    target_id: String,
    ready: Arc<Mutex<std::collections::HashSet<String>>>,
    armed: Arc<Mutex<NetArmed>>,
) {
    crate::spawn::detach(async move {
        let params = json!({
            "maxTotalBufferSize": 64 * 1024 * 1024,
            "maxResourceBufferSize": 32 * 1024 * 1024,
        });
        let mut delay = std::time::Duration::from_millis(300);
        let mut attempt = 0u32;
        loop {
            attempt += 1;
            match handle
                .call_timeout(
                    Some(&session),
                    "Network.enable",
                    params.clone(),
                    std::time::Duration::from_secs(5),
                )
                .await
            {
                Ok(_) => {
                    if !target_id.is_empty() {
                        ready.lock().unwrap_or_else(|p| p.into_inner()).insert(target_id);
                    }
                    // 渲染进程侧的采集接上了：首波兜网功成身退。
                    disarm_first_wave_net(&handle, &session, &armed);
                    return;
                }
                Err(e) => {
                    let msg = e.to_string();
                    // 连接已关 / 会话已不存在：重试没有意义。
                    if msg.contains("closed") || msg.contains("session") {
                        eprintln!("[packet-capture] Network.enable {profile_id} session {session}: {msg}");
                        return;
                    }
                    if attempt == 1 || attempt % 10 == 0 {
                        eprintln!(
                            "[packet-capture] Network.enable {profile_id} session {session}: {msg} (retrying, attempt {attempt})"
                        );
                    }
                    if attempt >= 120 {
                        eprintln!(
                            "[packet-capture] Network.enable {profile_id} session {session}: giving up after {attempt} attempts — this tab's traffic is not captured"
                        );
                        return;
                    }
                    tokio::time::sleep(delay).await;
                    delay = (delay * 2).min(std::time::Duration::from_secs(2));
                }
            }
        }
    });
}

async fn worker_once(
    profile_id: &str,
    cancel: &mut watch::Receiver<bool>,
    cdp_stats: &Arc<Mutex<Option<Arc<ConnStats>>>>,
    ready: &Arc<Mutex<std::collections::HashSet<String>>>,
) -> Result<()> {
    let cfg = capture_config(profile_id);
    let cdp = Tracker::shared()
        .cdp(profile_id)
        .ok_or_else(|| anyhow!("profile not running with CDP"))?;

    // 采集走自己独占的一条连接（不复用 fetch_intercept 或 cdp_min 的）：一个
    // 慢的 Fetch 暂停不能拖住 Network 观测，反过来也一样。命令/事件的路由由
    // `cdp_conn` 负责 —— 它把响应按 id 分发、事件投到广播总线。
    let conn = CdpConn::open(&cdp.web_socket_debugger_url, Timeout::After(CAPTURE_CALL_TIMEOUT))
        .await?;
    let worker = conn.handle();
    let mut events = worker.subscribe();
    // 首波兜网（见 [`arm_first_wave_net`]）：放行任务必须先于第一条 `Fetch.enable`
    // 起来，订阅也得在发命令之前建好。页面 target 的装采集也由它做。
    let armed: Arc<Mutex<NetArmed>> = Arc::default();
    // 「正在枚举现存标签页」：`Target.setAutoAttach` 发出去到它的回包之后这一小段里
    // attach 上来的都是采集刚启动时就开着的标签页，不给它们开兜网（见 [`NetKind`]）。
    let enumerating = Arc::new(AtomicBool::new(true));
    let net_task = spawn_first_wave_net(
        worker.clone(),
        worker.subscribe(),
        profile_id,
        Arc::clone(ready),
        Arc::clone(&armed),
        Arc::clone(&enumerating),
    );
    // P5：把这条独占连接的计数器挂到 WorkerHandle 上，`status_json` 的
    // `stats.cdp` 段读得到。每次重连覆盖旧值（旧连接已死，快照无意义）。
    *cdp_stats.lock().unwrap_or_else(|p| p.into_inner()) = Some(worker.stats());
    // 换了一条连接：上一条连接上的「采集已就位」记录不作数 —— 新连接要重新 attach、
    // 重新开 Network，这之前跳转过去的话第一个请求照样抓不到。
    ready.lock().unwrap_or_else(|p| p.into_inner()).clear();
    // 上一条连接（或被 abort 的上一个 worker）没收尾的「进行中」记录，在这条连接
    // 上再也等不到收尾事件 —— 换连接必然换 session，旧请求对不上。先收成失败，
    // 别让它们在列表里永远转圈。
    with_capture(profile_id, |c| {
        c.store.abort_pending("net::ERR_ABORTED");
    });

    // Auto-attach to every child target of the profile browser: all open
    // windows/tabs plus any opened later (agent open_tab / Target.createTarget
    // / internal new-tab). Each page session gets Network.enable (read-only),
    // so traffic from every window/tab is captured and tagged with its
    // targetId. Non-page targets (service workers, OOPIF iframes, ...) are
    // attached but never have Network enabled, so they add no noise.
    worker
        .call(
            None,
            "Target.setAutoAttach",
            json!({ "autoAttach": true, "waitForDebuggerOnStart": false, "flatten": true }),
        )
        .await?;
    // 现存标签页的 `attachedToTarget` 是随上面这条命令发出来的，但处理它们的放行任务
    // 和这里是两个任务，未必已经处理到 —— 稍等一下再翻成「之后 attach 的都是新标签页」。
    // 在单独的任务里等：事件循环得马上开始收事件，不能让事件在总线里堆着。
    {
        let enumerating = Arc::clone(&enumerating);
        crate::spawn::detach(async move {
            tokio::time::sleep(std::time::Duration::from_millis(300)).await;
            enumerating.store(false, Ordering::SeqCst);
        });
    }

    let mut inflight: HashMap<String, Inflight> = HashMap::new();
    let mut sessions: HashMap<String, TargetMeta> = HashMap::new();
    // `Network.requestWillBeSentExtraInfo` 先到时的暂存（完整请求头，key 同
    // inflight："{session}::{requestId}"）。正常时序下它总在 requestWillBeSent
    // 之后，所以这里几乎始终为空。
    let mut extra_headers: HashMap<String, Value> = HashMap::new();
    // requestId → url ("{session}::{requestId}"): WebSocket / SSE frame events
    // only carry the connection id, so this is what lets a frame show up under
    // the URL it belongs to. The handshake request finishes (101) while the
    // socket stays open, so `inflight` cannot serve this purpose.
    let mut req_urls: HashMap<String, String> = HashMap::new();
    // WebSocket 握手。引擎对 WebSocket **不发**常规的 requestWillBeSent /
    // responseReceived / loadingFinished（实测内核 156），只有
    // webSocketWillSendHandshakeRequest / webSocketHandshakeResponseReceived
    // 两个专属事件 —— 握手记录只能靠它们拼出来，否则 WebSocket 连接在列表里
    // 根本不出现，它的帧也就没有入口可看。key 同 inflight。
    let mut ws_pending: HashMap<String, WsHandshake> = HashMap::new();
    // 握手已完成、还开着的连接：关闭时要把存活时长写回它的记录。
    let mut ws_open: HashMap<String, WsHandshake> = HashMap::new();

    let outcome: Result<()> = loop {
        tokio::select! {
            _ = cancel.changed() => break Ok(()),
            // 低频 profile 的 JSONL 行长可能一直卡在 BufWriter 里（按行数触发不了），
            // 用这个 500ms tick 兜底落盘。事件密集时该分支被反复重建、自然让位给事件。
            _ = tokio::time::sleep(std::time::Duration::from_millis(500)) => {
                sink_flush(profile_id);
                // 首波兜网的看门狗：放行任务停了而兜网还开着，替它撤掉 —— 否则
                // 之后被拦下的请求没有人放行。
                if net_task.is_finished() {
                    let stuck = armed
                        .lock()
                        .unwrap_or_else(|p| p.into_inner())
                        .sessions
                        .values()
                        .any(|e| e.armed);
                    if stuck {
                        eprintln!(
                            "[packet-capture] first-wave net ({profile_id}): releaser task is gone — disabling interception on every session"
                        );
                        disarm_all_first_wave_nets(&worker, &armed);
                    }
                }
                // 开了太久（渲染进程侧的采集始终没接上）：撤，见 [`NET_ARM_CAP`]。
                let expired: Vec<String> = armed
                    .lock()
                    .unwrap_or_else(|p| p.into_inner())
                    .sessions
                    .values()
                    .filter(|e| e.armed && e.since.elapsed() > NET_ARM_CAP)
                    .map(|e| e.network_session.clone())
                    .collect();
                for session in expired {
                    eprintln!(
                        "[packet-capture] first-wave net ({profile_id}): Network.enable never replied on session {session} — disabling interception"
                    );
                    disarm_first_wave_net(&worker, &session, &armed);
                }
                // 状态已知、渲染进程侧却始终没报告过的请求（采集就位之前就已发出并
                // 结束的，见 `Inflight::renderer_seen`）：`loadingFinished` 不会来了。
                // 正文还试一下 —— 主文档那种，渲染进程侧接上之后是取得到的。
                let blind_due: Vec<(String, String, String)> = inflight
                    .iter()
                    .filter(|(_, inf)| {
                        inf.status.is_some()
                            && inf.error.is_none()
                            && !inf.renderer_seen
                            && inf.status_at.is_some_and(|t| t.elapsed() > NET_ONLY_GRACE)
                    })
                    .map(|(k, inf)| (k.clone(), inf.session.clone(), inf.request_id.clone()))
                    .collect();
                for (_key, session, rid) in blind_due {
                    let synthetic = json!({ "requestId": rid });
                    finalize(&worker, &mut inflight, &cfg, profile_id, session, &synthetic, false, false, true).await;
                }
                // 网络层已经收完、却迟迟等不到 `loadingFinished` 的请求（见
                // [`NET_DONE_GRACE`]）：按接收完成收尾。
                let due: Vec<(String, String, String, f64)> = inflight
                    .iter()
                    .filter_map(|(k, inf)| {
                        let done = inf.net_done_at?;
                        if done.elapsed() < NET_DONE_GRACE {
                            return None;
                        }
                        Some((
                            k.clone(),
                            inf.session.clone(),
                            inf.request_id.clone(),
                            inf.last_data_ts?,
                        ))
                    })
                    .collect();
                for (_key, session, rid, ts) in due {
                    let synthetic = json!({ "requestId": rid, "timestamp": ts });
                    finalize(&worker, &mut inflight, &cfg, &profile_id, session, &synthetic, false, true, false).await;
                }
            }
            ev = events.recv_strict() => {
                let ev = match ev {
                    Ok(Recv::Event(v)) => v,
                    // 丢过事件：这个 profile 会有记录凭空缺失。统计类数据丢几条无所谓，
                    // 抓包记录缺了必须说出来 —— 以前静默跳过，缺了也查不出原因。
                    Ok(Recv::Lagged(n)) => {
                        eprintln!(
                            "[packet-capture] event bus lagged ({profile_id}): {n} events dropped — some packets of this profile are missing"
                        );
                        continue;
                    }
                    Err(e) => break Err(e),
                };
                let Some(m) = ev.get("method").and_then(|m| m.as_str()) else { continue };
                let _iteration = IterationTimer { profile_id, method: m, started: std::time::Instant::now() };
                match m {
                    "Target.attachedToTarget" => {
                        let Some(p) = ev.get("params") else { continue };
                        let Some(session) = p.get("sessionId").and_then(|x| x.as_str()) else { continue };
                        let info = p.get("targetInfo");
                        let target_id = info
                            .and_then(|i| i.get("targetId").and_then(|x| x.as_str()))
                            .unwrap_or("")
                            .to_string();
                        let title = info
                            .and_then(|i| i.get("title").and_then(|x| x.as_str()))
                            .map(str::to_string);
                        sessions.insert(
                            session.to_string(),
                            TargetMeta { target_id: target_id.clone(), title: title.clone() },
                        );
                        // 页面 target 的装采集（首波兜网 + `Network.enable`）不在这里做：
                        // 放行任务收到同一条事件时就做完了（见 [`attach_page`]）—— 这个
                        // 循环可能正卡在取正文上，新标签页的第一波请求不等人。这里只
                        // 记 target 信息，给后面的 Network 事件标 targetId 用。
                    }
                    "Target.detachedFromTarget" => {
                        let Some(p) = ev.get("params") else { continue };
                        let Some(session) = p.get("sessionId").and_then(|x| x.as_str()) else { continue };
                        // 标签页关了：它的「采集已就位」记录一并摘掉，别让等待方认错。
                        if let Some(meta) = sessions.remove(session) {
                            ready.lock().unwrap_or_else(|p| p.into_inner()).remove(&meta.target_id);
                        }
                        // 这个会话没了：它自己的兜网条目摘掉；它是某个 target 的 Network
                        // 会话的话，那个 target 的兜网会话也随 target 一起没了（拦截
                        // 跟着消失，不需要也没法再撤），只把条目清掉。
                        {
                            let mut nets = armed.lock().unwrap_or_else(|p| p.into_inner());
                            nets.sessions.remove(session);
                            nets.sessions.retain(|_, e| e.network_session != session);
                        }
                        let prefix = format!("{session}::");
                        // 这个窗口里还没收尾的请求：收成「已取消」，而不是让它们既不
                        // 出现在列表里、又永远标着进行中。状态已知、渲染进程侧却没
                        // 报告过的除外 —— 它们其实完成了（见 `Inflight::renderer_seen`）。
                        let keys: Vec<String> = inflight
                            .keys()
                            .filter(|k| k.starts_with(&prefix))
                            .cloned()
                            .collect();
                        for k in keys {
                            if let Some(inf) = inflight.remove(&k) {
                                if inf.status.is_some() && inf.error.is_none() && !inf.renderer_seen {
                                    store_record(profile_id, net_only_record(profile_id, &inf, cfg.redact_sensitive));
                                } else {
                                    cancel_inflight(profile_id, inf, cfg.redact_sensitive);
                                }
                            }
                        }
                        extra_headers.retain(|k, _| !k.starts_with(&prefix));
                        let ws_keys: Vec<String> = ws_pending
                            .keys()
                            .filter(|k| k.starts_with(&prefix))
                            .cloned()
                            .collect();
                        for k in ws_keys {
                            if let Some(h) = ws_pending.remove(&k) {
                                store_record(profile_id, ws_aborted(profile_id, &k, h, cfg.redact_sensitive));
                            }
                        }
                        ws_open.retain(|k, _| !k.starts_with(&prefix));
                    }
                    // 首波兜网拦下了一条请求：先记后放（放行在独立任务里，见
                    // [`spawn_first_wave_net`]）。记慢了不影响页面。
                    "Fetch.requestPaused" => {
                        if let Some(p) = ev.get("params") {
                            // 事件到的是兜网会话；记录要建在同一个 target 的 Network
                            // 会话上，后面的 extraInfo / 响应事件才落得到同一条记录上。
                            let net = ev.get("sessionId").and_then(|x| x.as_str()).unwrap_or("");
                            let network_session = armed
                                .lock()
                                .unwrap_or_else(|p| p.into_inner())
                                .sessions
                                .get(net)
                                .map(|e| e.network_session.clone());
                            let Some(session) = network_session else { continue };
                            let meta = sessions.get(&session).cloned();
                            on_request_paused(profile_id, &mut inflight, &cfg, &session, meta, p);
                        }
                    }
                    "Network.requestWillBeSent" => {
                        if let Some(p) = ev.get("params") {
                            let session = ev.get("sessionId").and_then(|x| x.as_str()).unwrap_or("");
                            // Remember requestId → url so WebSocket / SSE frames
                            // can be attributed to the connection carrying them
                            // (frame events only carry the id).
                            if let (Some(rid), Some(u)) = (
                                p.get("requestId").and_then(|x| x.as_str()),
                                p.pointer("/request/url").and_then(|x| x.as_str()),
                            ) {
                                if req_urls.len() > 4096 {
                                    req_urls.clear();
                                }
                                req_urls.insert(format!("{session}::{rid}"), u.to_string());
                            }
                            let meta = sessions.get(session).cloned();
                            on_request_will_be_sent(
                                profile_id,
                                &mut inflight,
                                &mut extra_headers,
                                &cfg,
                                session,
                                meta,
                                p,
                                session_ready(ready, &sessions, session),
                            );
                        }
                    }
                    // P5.1：完整请求头事件。`requestWillBeSent.request.headers` 只含页面
                    // 显式设置的头，浏览器自动附加的 accept-encoding / accept-language /
                    // sec-fetch-* / cookie 等只在这里出现。事件在对应 requestWillBeSent
                    // 之后到达（CDP 保证顺序），直接合并进 inflight；若因竞态先到则暂存，
                    // 等 requestWillBeSent 建好记录后再合并。
                    "Network.requestWillBeSentExtraInfo" => {
                        if let Some(p) = ev.get("params") {
                            let session = ev.get("sessionId").and_then(|x| x.as_str()).unwrap_or("");
                            let Some(rid) = p.get("requestId").and_then(|x| x.as_str()) else { continue };
                            let Some(headers) = p.get("headers").cloned() else { continue };
                            let key = format!("{session}::{rid}");
                            match inflight.get_mut(&key) {
                                Some(inf) => {
                                    // extraInfo.headers 是最终发出的完整集合（页面设置 + 浏览器
                                    // 自动附加），整体替换比逐键合并更准确。
                                    inf.request_headers = headers;
                                    // 兜网建的记录没有请求事件的时间戳：请求开始的
                                    // 单调时刻取这里的 requestTime，首字节时间靠它算。
                                    if inf.via_net && inf.start_ts.is_none() {
                                        inf.start_ts =
                                            p.pointer("/connectTiming/requestTime").and_then(|x| x.as_f64());
                                    }
                                }
                                None => {
                                    if extra_headers.len() > 4096 {
                                        extra_headers.clear();
                                    }
                                    extra_headers.insert(key, headers);
                                }
                            }
                        }
                    }
                    // 浏览器侧的「响应头到了」。兜网建的、渲染进程侧还没报告过的请求
                    // 靠它拿到状态 / 响应头（见 [`on_response_extra_info`]）。
                    "Network.responseReceivedExtraInfo" => {
                        if let Some(p) = ev.get("params") {
                            let session = ev.get("sessionId").and_then(|x| x.as_str()).unwrap_or("");
                            on_response_extra_info(profile_id, &mut inflight, &cfg, session, p);
                        }
                    }
                    // ---- WebSocket / SSE frames ----
                    // Plain `Network.enable` is enough: these events carry the
                    // frames themselves, no Fetch interception involved.
                    "Network.webSocketCreated" => {
                        if let Some(p) = ev.get("params") {
                            let session = ev.get("sessionId").and_then(|x| x.as_str()).unwrap_or("");
                            let ws_id = p.get("requestId").and_then(|x| x.as_str()).unwrap_or("").to_string();
                            let url = p.get("url").and_then(|x| x.as_str()).unwrap_or("").to_string();
                            req_urls.insert(format!("{session}::{ws_id}"), url.clone());
                            {
                                // 「连接建立」这一帧不随下面的去重 / 过滤走：帧自己有一套过滤。
                                let meta = sessions.get(session).cloned();
                                push_frame(
                                    profile_id,
                                    WsFrame {
                                        id: String::new(),
                                        ts: String::new(),
                                        ws_id: ws_id.clone(),
                                        url: url.clone(),
                                        direction: "lifecycle".to_string(),
                                        kind: "open".to_string(),
                                        opcode: None,
                                        payload: String::new(),
                                        len: 0,
                                        truncated: false,
                                        target_id: meta.as_ref().map(|m| m.target_id.clone()),
                                        target_title: meta.and_then(|m| m.title),
                                    },
                                );
                            }
                            if should_skip(&cfg, &url, "WebSocket") {
                                continue;
                            }
                            let key = format!("{session}::{ws_id}");
                            if ws_pending.contains_key(&key) || ws_open.contains_key(&key) {
                                continue;
                            }
                            let meta = sessions.get(session).cloned();
                            let now = chrono::Utc::now().timestamp_millis() as f64 / 1000.0;
                            let h = WsHandshake {
                                url,
                                ts: wall_time_to_rfc3339(Some(now)),
                                start_ts: now,
                                request_headers: json!({}),
                                target_id: meta.as_ref().map(|m| m.target_id.clone()).unwrap_or_default(),
                                target_title: meta.and_then(|m| m.title),
                                response: None,
                                resp_ts: None,
                                error: None,
                            };
                            // 连接一建立就先落一条「进行中」：连不上 / 握手被拒的连接
                            // 以前在列表里根本不出现（只剩几帧生命周期事件），排查时
                            // 完全看不见它试过。
                            store_record(profile_id, ws_record(profile_id, &key, &ws_id, &h, cfg.redact_sensitive, None));
                            ws_pending.insert(key, h);
                        }
                    }
                    "Network.webSocketWillSendHandshakeRequest" => {
                        if let Some(p) = ev.get("params") {
                            let session = ev.get("sessionId").and_then(|x| x.as_str()).unwrap_or("");
                            let Some(rid) = p.get("requestId").and_then(|x| x.as_str()) else { continue };
                            let key = format!("{session}::{rid}");
                            let url = req_urls.get(&key).cloned().unwrap_or_default();
                            if should_skip(&cfg, &url, "WebSocket") {
                                continue;
                            }
                            let meta = sessions.get(session).cloned();
                            let ts = ws_epoch(p.get("timestamp").and_then(|x| x.as_f64()));
                            let h = ws_pending.entry(key.clone()).or_insert_with(|| WsHandshake {
                                url: url.clone(),
                                ts: wall_time_to_rfc3339(Some(ts)),
                                start_ts: ts,
                                request_headers: json!({}),
                                target_id: meta.as_ref().map(|m| m.target_id.clone()).unwrap_or_default(),
                                target_title: meta.and_then(|m| m.title),
                                response: None,
                                resp_ts: None,
                                error: None,
                            });
                            h.request_headers = p.pointer("/request/headers").cloned().unwrap_or(json!({}));
                            h.start_ts = ts;
                            h.ts = wall_time_to_rfc3339(Some(ts));
                            if h.url.is_empty() {
                                h.url = url;
                            }
                            store_record(profile_id, ws_record(profile_id, &key, rid, h, cfg.redact_sensitive, None));
                        }
                    }
                    "Network.webSocketHandshakeResponseReceived" => {
                        if let Some(p) = ev.get("params") {
                            let session = ev.get("sessionId").and_then(|x| x.as_str()).unwrap_or("");
                            let Some(rid) = p.get("requestId").and_then(|x| x.as_str()) else { continue };
                            let key = format!("{session}::{rid}");
                            let resp_ts = ws_epoch(p.get("timestamp").and_then(|x| x.as_f64()));
                            let resp = p.get("response").cloned().unwrap_or(json!({}));
                            let mut h = match ws_pending.remove(&key) {
                                Some(h) => h,
                                None => {
                                    // 没赶上 WillSend（乱序 / 中途才 attach）：用 webSocketCreated
                                    // 记下的 URL 兜底。
                                    if ws_open.contains_key(&key) {
                                        continue;
                                    }
                                    let url = req_urls.get(&key).cloned().unwrap_or_default();
                                    if should_skip(&cfg, &url, "WebSocket") {
                                        continue;
                                    }
                                    let meta = sessions.get(session).cloned();
                                    WsHandshake {
                                        url,
                                        ts: wall_time_to_rfc3339(Some(resp_ts)),
                                        start_ts: resp_ts,
                                        request_headers: json!({}),
                                        target_id: meta.as_ref().map(|m| m.target_id.clone()).unwrap_or_default(),
                                        target_title: meta.and_then(|m| m.title),
                                        response: None,
                                        resp_ts: None,
                                        error: None,
                                    }
                                }
                            };
                            // 握手完成：记录就地收尾（101），不等连接关闭 —— 连接可能开几个
                            // 小时，而帧面板是从这条记录进去的。
                            h.response = Some(resp);
                            h.resp_ts = Some(resp_ts);
                            store_record(profile_id, ws_record(profile_id, &key, rid, &h, cfg.redact_sensitive, None));
                            ws_open.insert(key, h);
                        }
                    }
                    "Network.webSocketFrameSent" | "Network.webSocketFrameReceived" => {
                        if let Some(p) = ev.get("params") {
                            let session = ev.get("sessionId").and_then(|x| x.as_str()).unwrap_or("");
                            let ws_id = p.get("requestId").and_then(|x| x.as_str()).unwrap_or("").to_string();
                            let opcode = p.pointer("/response/opcode").and_then(|x| x.as_i64());
                            let payload = p
                                .pointer("/response/payloadData")
                                .and_then(|x| x.as_str())
                                .unwrap_or("");
                            let meta = sessions.get(session).cloned();
                            push_frame(
                                profile_id,
                                WsFrame {
                                    id: String::new(),
                                    ts: String::new(),
                                    url: req_urls
                                        .get(&format!("{session}::{ws_id}"))
                                        .cloned()
                                        .unwrap_or_default(),
                                    kind: match opcode {
                                        Some(1) => "text".to_string(),
                                        Some(2) => "binary".to_string(),
                                        Some(9) => "ping".to_string(),
                                        Some(10) => "pong".to_string(),
                                        _ => "other".to_string(),
                                    },
                                    ws_id,
                                    direction: if m.ends_with("Sent") { "send".to_string() } else { "recv".to_string() },
                                    opcode,
                                    payload: payload.to_string(),
                                    len: 0,
                                    truncated: false,
                                    target_id: meta.as_ref().map(|m| m.target_id.clone()),
                                    target_title: meta.and_then(|m| m.title),
                                },
                            );
                        }
                    }
                    "Network.webSocketFrameError" => {
                        if let Some(p) = ev.get("params") {
                            let session = ev.get("sessionId").and_then(|x| x.as_str()).unwrap_or("");
                            let ws_id = p.get("requestId").and_then(|x| x.as_str()).unwrap_or("").to_string();
                            // 还没握手成功就出错：落一条失败的连接记录（后面紧跟的
                            // closed 事件不会再重复一条）。
                            if let Some(mut h) = ws_pending.remove(&format!("{session}::{ws_id}")) {
                                h.error = Some(
                                    p.get("errorMessage")
                                        .and_then(|x| x.as_str())
                                        .unwrap_or("WebSocket error")
                                        .to_string(),
                                );
                                store_record(
                                    profile_id,
                                    ws_record(profile_id, &format!("{session}::{ws_id}"), &ws_id, &h, cfg.redact_sensitive, None),
                                );
                            }
                            let meta = sessions.get(session).cloned();
                            push_frame(
                                profile_id,
                                WsFrame {
                                    id: String::new(),
                                    ts: String::new(),
                                    url: req_urls
                                        .get(&format!("{session}::{ws_id}"))
                                        .cloned()
                                        .unwrap_or_default(),
                                    ws_id,
                                    direction: "lifecycle".to_string(),
                                    kind: "error".to_string(),
                                    opcode: None,
                                    payload: p
                                        .get("errorMessage")
                                        .and_then(|x| x.as_str())
                                        .unwrap_or("WebSocket error")
                                        .to_string(),
                                    len: 0,
                                    truncated: false,
                                    target_id: meta.as_ref().map(|m| m.target_id.clone()),
                                    target_title: meta.and_then(|m| m.title),
                                },
                            );
                        }
                    }
                    "Network.webSocketClosed" => {
                        if let Some(p) = ev.get("params") {
                            let session = ev.get("sessionId").and_then(|x| x.as_str()).unwrap_or("");
                            let ws_id = p.get("requestId").and_then(|x| x.as_str()).unwrap_or("").to_string();
                            let key = format!("{session}::{ws_id}");
                            // 这个事件不带时间戳，只能取「现在」。
                            let close_ts = ws_epoch(None);
                            if let Some(mut h) = ws_pending.remove(&key) {
                                // 没握手就关了：记成失败的连接。
                                h.error = Some(h.error.take().unwrap_or_else(|| "closed before handshake".to_string()));
                                store_record(profile_id, ws_record(profile_id, &key, &ws_id, &h, cfg.redact_sensitive, Some(close_ts)));
                            } else if let Some(h) = ws_open.remove(&key) {
                                // 握手记录早就落库了：把连接存活时长写回去。
                                ws_mark_closed(profile_id, &key, &ws_id, &h, cfg.redact_sensitive, close_ts);
                            }
                            let meta = sessions.get(session).cloned();
                            push_frame(
                                profile_id,
                                WsFrame {
                                    id: String::new(),
                                    ts: String::new(),
                                    url: req_urls
                                        .get(&format!("{session}::{ws_id}"))
                                        .cloned()
                                        .unwrap_or_default(),
                                    ws_id,
                                    direction: "lifecycle".to_string(),
                                    kind: "close".to_string(),
                                    opcode: None,
                                    payload: String::new(),
                                    len: 0,
                                    truncated: false,
                                    target_id: meta.as_ref().map(|m| m.target_id.clone()),
                                    target_title: meta.and_then(|m| m.title),
                                },
                            );
                        }
                    }
                    // Server-sent events: one long-lived HTTP response pushing
                    // messages. Frames are attributed via the same requestId map.
                    "Network.eventSourceMessageReceived" => {
                        if let Some(p) = ev.get("params") {
                            let session = ev.get("sessionId").and_then(|x| x.as_str()).unwrap_or("");
                            let ws_id = p.get("requestId").and_then(|x| x.as_str()).unwrap_or("").to_string();
                            let meta = sessions.get(session).cloned();
                            let data = p.get("data").and_then(|x| x.as_str()).unwrap_or("");
                            let event_name = p.get("eventName").and_then(|x| x.as_str()).unwrap_or("");
                            let payload = if event_name.is_empty() || event_name == "message" {
                                data.to_string()
                            } else {
                                format!("event: {event_name}\n{data}")
                            };
                            push_frame(
                                profile_id,
                                WsFrame {
                                    id: String::new(),
                                    ts: String::new(),
                                    url: req_urls
                                        .get(&format!("{session}::{ws_id}"))
                                        .cloned()
                                        .unwrap_or_default(),
                                    ws_id,
                                    direction: "recv".to_string(),
                                    kind: "sse".to_string(),
                                    opcode: None,
                                    payload,
                                    len: 0,
                                    truncated: false,
                                    target_id: meta.as_ref().map(|m| m.target_id.clone()),
                                    target_title: meta.and_then(|m| m.title),
                                },
                            );
                        }
                    }
                    "Network.responseReceived" => {
                        if let Some(p) = ev.get("params") {
                            let session = ev.get("sessionId").and_then(|x| x.as_str()).unwrap_or("");
                            // 「有响应、没请求」的补建（见 [`synthesize_missing_request`]）：
                            // 必须在 `on_response_received` 之前，那样响应侧字段才会落到
                            // 补出来的这条 inflight 上。
                            let meta = sessions.get(session).cloned();
                            synthesize_missing_request(
                                &mut inflight,
                                &mut extra_headers,
                                &cfg,
                                session,
                                meta,
                                p,
                            );
                            on_response_received(&mut inflight, session, p);
                            // 响应头到了：把状态码写到那条「进行中」的记录上 —— 别让人
                            // 对着一个「—」等到结束才知道是 200 还是 500。
                            if let Some(rid) = p.get("requestId").and_then(|x| x.as_str()) {
                                let key = format!("{session}::{rid}");
                                if let Some(inf) = inflight.get_mut(&key) {
                                    // 采集就位之后到的事件才算「渲染进程侧看得见」：
                                    // 主文档的这条是浏览器侧发的，就位之前也会到。
                                    if session_ready(ready, &sessions, session) {
                                        inf.renderer_seen = true;
                                    }
                                    if inf.status.is_some() && inf.status_at.is_none() {
                                        inf.status_at = Some(std::time::Instant::now());
                                    }
                                    let rec = inflight_record(profile_id, inf, cfg.redact_sensitive);
                                    store_record(profile_id, rec);
                                }
                            }
                        }
                    }
                    // 累计接收字节，用来判定「网络层收完」（见 [`NET_DONE_GRACE`]）。
                    "Network.dataReceived" => {
                        if let Some(p) = ev.get("params") {
                            let session = ev.get("sessionId").and_then(|x| x.as_str()).unwrap_or("");
                            let Some(rid) = p.get("requestId").and_then(|x| x.as_str()) else { continue };
                            let key = format!("{session}::{rid}");
                            let n = p.get("dataLength").and_then(|x| x.as_u64()).unwrap_or(0);
                            if let Some(inf) = inflight.get_mut(&key) {
                                // 这条只有渲染进程侧会发：`loadingFinished` 会来。
                                if session_ready(ready, &sessions, session) {
                                    inf.renderer_seen = true;
                                }
                                inf.bytes_received = inf.bytes_received.saturating_add(n);
                                inf.last_data_ts = p.get("timestamp").and_then(|x| x.as_f64());
                                let complete = inf
                                    .content_length
                                    .is_some_and(|len| len > 0 && inf.bytes_received >= len);
                                if complete && inf.net_done_at.is_none() {
                                    inf.net_done_at = Some(std::time::Instant::now());
                                }
                            }
                        }
                    }
                    "Network.loadingFinished" => {
                        let pid = profile_id.to_string();
                        if let Some(p) = ev.get("params").cloned() {
                            let session = ev.get("sessionId").and_then(|x| x.as_str()).unwrap_or("").to_string();
                            if let Some(rid) = p.get("requestId").and_then(|x| x.as_str()) {
                                extra_headers.remove(&format!("{session}::{rid}"));
                            }
                            finalize(&worker, &mut inflight, &cfg, &pid, session, &p, false, false, false).await;
                        }
                    }
                    "Network.loadingFailed" => {
                        let pid = profile_id.to_string();
                        if let Some(p) = ev.get("params").cloned() {
                            let session = ev.get("sessionId").and_then(|x| x.as_str()).unwrap_or("").to_string();
                            if let Some(rid) = p.get("requestId").and_then(|x| x.as_str()) {
                                extra_headers.remove(&format!("{session}::{rid}"));
                            }
                            finalize(&worker, &mut inflight, &cfg, &pid, session, &p, true, false, false).await;
                        }
                    }
                    _ => {}
                }
            }
        }
    };

    // 连接断了 / 被叫停：还挂着的请求在这条连接上等不到收尾事件了。收成「已取消」
    // 并落盘，而不是让它们既不出现、又永远标着进行中。
    // 连接断了 / 被叫停：兜网随连接一起没了，被拦下还没放行的请求由浏览器自己放走。
    armed.lock().unwrap_or_else(|p| p.into_inner()).sessions.clear();
    let rest: Vec<Inflight> = inflight.into_values().collect();
    for inf in rest {
        // 状态已知、渲染进程侧却没报告过的请求其实完成了（见 `Inflight::renderer_seen`）。
        if inf.status.is_some() && inf.error.is_none() && !inf.renderer_seen {
            store_record(profile_id, net_only_record(profile_id, &inf, cfg.redact_sensitive));
        } else {
            cancel_inflight(profile_id, inf, cfg.redact_sensitive);
        }
    }
    let ws_rest: Vec<(String, WsHandshake)> = ws_pending.into_iter().collect();
    for (k, h) in ws_rest {
        store_record(profile_id, ws_aborted(profile_id, &k, h, cfg.redact_sensitive));
    }
    outcome
}

/// WebSocket 专属事件的时间戳是「纪元秒」；万一引擎给的是别的基准（数值小得不
/// 像日期），就退回当前时间，别写出 1970 年的记录。
fn ws_epoch(t: Option<f64>) -> f64 {
    match t {
        Some(w) if w.is_finite() && w > 1e9 => w,
        _ => chrono::Utc::now().timestamp_millis() as f64 / 1000.0,
    }
}

/// WebSocket 连接从创建到握手结束之间先记着的东西。
#[derive(Clone)]
struct WsHandshake {
    url: String,
    /// 创建时刻（墙钟，RFC3339）。
    ts: String,
    /// 创建时刻（纪元秒）。
    start_ts: f64,
    request_headers: Value,
    target_id: String,
    target_title: Option<String>,
    /// `webSocketHandshakeResponseReceived` 的 response。
    response: Option<Value>,
    resp_ts: Option<f64>,
    /// `webSocketFrameError` 的报错。
    error: Option<String>,
}

/// 一条 WebSocket 连接记录。
///
/// `close_ts` 给出（连接关闭时）：`duration_ms` 是连接存活多久。否则它是握手
/// 耗时 —— 还在握手的记录是「进行中」；握手失败的记录带着 `error`。
#[allow(clippy::too_many_arguments)]
fn ws_record(
    profile_id: &str,
    key: &str,
    request_id: &str,
    h: &WsHandshake,
    redact: bool,
    close_ts: Option<f64>,
) -> PacketRecord {
    let resp = h.response.clone().unwrap_or(Value::Null);
    let response_headers = resp.get("headers").cloned().unwrap_or(json!({}));
    let (request_headers, response_headers) = if redact {
        (redact_headers(&h.request_headers), redact_headers(&response_headers))
    } else {
        (h.request_headers.clone(), response_headers)
    };
    let ms = |a: f64, b: f64| Some(((b - a) * 1000.0).round() as i64).filter(|v| *v >= 0);
    let handshake = ms(h.start_ts, h.resp_ts.unwrap_or(h.start_ts));
    let open = h.response.is_some();
    let error = h.error.clone();
    let error_kind = error.as_deref().map(error_kind).map(str::to_string);
    PacketRecord {
        seq: 0,
        id: key.to_string(),
        profile_id: profile_id.to_string(),
        target_id: if h.target_id.is_empty() { None } else { Some(h.target_id.clone()) },
        target_title: h.target_title.clone(),
        ts: h.ts.clone(),
        url: h.url.clone(),
        method: "GET".to_string(),
        r#type: "WebSocket".to_string(),
        request_headers,
        post_data: None,
        status: resp.get("status").and_then(|x| x.as_u64()).map(|x| x as u16),
        mime_type: None,
        response_headers,
        body_text: None,
        response_body_b64: None,
        body_truncated: false,
        error,
        error_kind,
        encoded_data_length: None,
        cached: false,
        duration_ms: close_ts.and_then(|c| ms(h.start_ts, c)).or(handshake),
        ttfb_ms: handshake,
        timings: None,
        protocol: if open { Some("websocket".to_string()) } else { None },
        remote_ip: None,
        remote_port: None,
        ws_id: Some(request_id.to_string()),
        redirect_of: None,
        initiator: None,
        cache_source: None,
        pending: !open && h.error.is_none(),
        body_missing: None,
    }
}

/// 连接关闭时把存活时长写回那条握手记录（它在握手完成时就落库了）。
fn ws_mark_closed(profile_id: &str, key: &str, request_id: &str, h: &WsHandshake, redact: bool, close_ts: f64) {
    let rec = ws_record(profile_id, key, request_id, h, redact, Some(close_ts));
    with_capture(profile_id, |c| {
        if c.store.get(key).is_some() {
            c.store.replace(rec);
        }
    });
}

/// 会话没了 / 连接断了，还没握手完的 WebSocket 按 `net::ERR_ABORTED` 收尾。
fn ws_aborted(profile_id: &str, key: &str, mut h: WsHandshake, redact: bool) -> PacketRecord {
    let request_id = key.rsplit("::").next().unwrap_or("").to_string();
    h.error = Some(h.error.take().unwrap_or_else(|| "net::ERR_ABORTED".to_string()));
    ws_record(profile_id, key, &request_id, &h, redact, None)
}

/// 进行中的请求此刻的样子：请求侧齐全，响应侧还没有。请求一发出就落一条，
/// 收尾时由 `finalize` 原地更新。
fn inflight_record(profile_id: &str, inf: &Inflight, redact: bool) -> PacketRecord {
    let (request_headers, response_headers) = if redact {
        (redact_headers(&inf.request_headers), redact_headers(&inf.response_headers))
    } else {
        (inf.request_headers.clone(), inf.response_headers.clone())
    };
    PacketRecord {
        seq: 0,
        id: format!("{}::{}", inf.session, inf.request_id),
        profile_id: profile_id.to_string(),
        target_id: if inf.target_id.is_empty() { None } else { Some(inf.target_id.clone()) },
        target_title: inf.target_title.clone(),
        ts: inf.ts.clone(),
        url: inf.url.clone(),
        method: inf.method.clone(),
        r#type: inf.r#type.clone(),
        request_headers,
        post_data: inf.post_data.clone(),
        status: inf.status,
        mime_type: inf.mime_type.clone(),
        response_headers,
        body_text: None,
        response_body_b64: None,
        body_truncated: false,
        error: inf.error.clone(),
        error_kind: inf.error_kind.clone(),
        encoded_data_length: inf.encoded_data_length,
        cached: inf.cached,
        duration_ms: None,
        ttfb_ms: None,
        timings: None,
        protocol: inf.protocol.clone(),
        remote_ip: inf.remote_ip.clone(),
        remote_port: inf.remote_port,
        ws_id: ws_id_of(&inf.r#type, &inf.request_id),
        redirect_of: inf.redirect_of.clone(),
        initiator: inf.initiator.clone(),
        cache_source: inf.cache_source.clone(),
        pending: true,
        body_missing: None,
    }
}

/// 窗口关了 / 连接断了，还挂着的请求按 Chromium 的说法就是 `net::ERR_ABORTED`。
fn cancel_inflight(profile_id: &str, inf: Inflight, redact: bool) {
    let mut rec = inflight_record(profile_id, &inf, redact);
    rec.pending = false;
    rec.error = Some("net::ERR_ABORTED".to_string());
    rec.error_kind = Some(error_kind("net::ERR_ABORTED").to_string());
    store_record(profile_id, rec);
}

// ---- event folding ----

/// 调用栈最多保留几帧。CDP 的 `initiator.stack.callFrames` 能到几十帧，
/// 全存下来一条记录就几 KB —— 5000 条缓冲下是几十 MB，而"谁发的"这个问题
/// 看前 5 帧就够了。
const INITIATOR_STACK_FRAMES: usize = 5;

/// 从 `Network.requestWillBeSent` 的 params 里裁出请求发起者。
///
/// 回答的是「这个请求为什么会出现」：风控排查上报源时，只有 URL 判不出是页面
/// 业务发的还是第三方 SDK 发的。输出形态刻意压成
/// `{ type, url, stack: ["fn@file:line:col", ...] }`，UI 竖着排就行。
fn initiator_of(p: &Value) -> Option<Value> {
    let ini = p.get("initiator")?;
    if !ini.is_object() {
        return None;
    }
    let mut out = serde_json::Map::new();
    if let Some(t) = ini.get("type").and_then(|v| v.as_str()) {
        out.insert("type".into(), json!(t));
    }
    if let Some(u) = ini.get("url").and_then(|v| v.as_str()) {
        out.insert("url".into(), json!(u));
    }
    if let Some(frames) = ini.pointer("/stack/callFrames").and_then(|v| v.as_array()) {
        let rows: Vec<Value> = frames
            .iter()
            .take(INITIATOR_STACK_FRAMES)
            .map(|f| {
                let name = f
                    .get("functionName")
                    .and_then(|v| v.as_str())
                    .filter(|s| !s.is_empty())
                    .unwrap_or("(anonymous)");
                let file = f.get("url").and_then(|v| v.as_str()).unwrap_or("");
                // CDP 的 line/column 从 0 起，编辑器和人都是从 1 起。
                let line = f.get("lineNumber").and_then(|v| v.as_u64()).unwrap_or(0) + 1;
                let col = f.get("columnNumber").and_then(|v| v.as_u64()).unwrap_or(0) + 1;
                json!(format!("{name}@{file}:{line}:{col}"))
            })
            .collect();
        if !rows.is_empty() {
            out.insert("stack".into(), Value::Array(rows));
        }
    }
    if out.is_empty() {
        None
    } else {
        Some(Value::Object(out))
    }
}

fn should_skip(cfg: &PacketCaptureConfig, url: &str, r#type: &str) -> bool {
    if cfg.skip_data && (url.starts_with("data:") || url.starts_with("blob:")) {
        return true;
    }
    if !cfg.filter_urls.is_empty() && !cfg.filter_urls.iter().any(|p| url_match(p, url)) {
        return true;
    }
    if !cfg.capture_types.is_empty()
        && !cfg
            .capture_types
            .iter()
            .any(|t| t.eq_ignore_ascii_case(r#type))
    {
        return true;
    }
    false
}

fn wall_time_to_rfc3339(wall_time: Option<f64>) -> String {
    if let Some(w) = wall_time {
        if w >= 0.0 && w.is_finite() {
            let secs = w.floor() as i64;
            let nanos = ((w - w.floor()) * 1e9).round().clamp(0.0, 999_999_999.0) as u32;
            if let Some(dt) = chrono::DateTime::<chrono::Utc>::from_timestamp(secs, nanos) {
                return dt.to_rfc3339_opts(chrono::SecondsFormat::Millis, true);
            }
        }
    }
    chrono::Utc::now().to_rfc3339_opts(chrono::SecondsFormat::Millis, true)
}

/// Turn a CDP `ResourceTiming` object into a HAR `timings` block (milliseconds,
/// `-1` = not applicable). Chromium uses `-1` sentinels for phases that never
/// happened (cached DNS, reused connection, ...), so each phase is only
/// emitted when both of its endpoints are non-negative. `receive` is derived
/// from the total duration so that the phases always add up to `time`.
fn har_timings(timing: Option<&Value>, duration_ms: Option<i64>) -> Option<Value> {
    let t = timing?;
    let ms = |k: &str| -> Option<i64> {
        let v = t.get(k).and_then(|x| x.as_f64())?;
        if v < 0.0 {
            None
        } else {
            // CDP ResourceTiming 除 requestTime（秒基线）外本身就是毫秒，
            // 旧实现再 ×1000 把所有阶段放大了 1000 倍。
            Some(v.round() as i64)
        }
    };
    let span = |a: &str, b: &str| -> i64 {
        match (ms(a), ms(b)) {
            (Some(s), Some(e)) if e >= s => e - s,
            _ => -1,
        }
    };
    let dns = span("dnsStart", "dnsEnd");
    let connect = span("connectStart", "connectEnd");
    let ssl = span("sslStart", "sslEnd");
    let send = span("sendStart", "sendEnd");
    // Time to first byte: from the last send milestone to the response headers.
    // CDP ResourceTiming 只有 receiveHeadersEnd（没有 receiveHeadersStart）——
    // 旧实现找错字段名，wait 恒为 -1。
    let wait = match (ms("sendEnd").or_else(|| ms("sendStart")), ms("receiveHeadersEnd")) {
        (Some(s), Some(e)) if e >= s => e - s,
        _ => -1,
    };
    // Everything before the first real phase: queueing, proxy negotiation and
    // service-worker start-up.
    let first_phase = ["proxyStart", "dnsStart", "connectStart", "sendStart"]
        .iter()
        .filter_map(|k| ms(k))
        .min();
    let worker_ready = ms("workerReady").or_else(|| ms("workerStart"));
    let blocked = match first_phase {
        Some(v) => (v - worker_ready.unwrap_or(0).min(v)).max(0),
        None => -1,
    };
    let head_sum: i64 = [blocked, dns, connect, ssl, send, wait]
        .iter()
        .filter(|v| **v > 0)
        .sum();
    let receive = match duration_ms {
        Some(d) => (d - head_sum).max(0),
        None => -1,
    };
    Some(json!({
        "blocked": blocked,
        "dns": dns,
        "connect": connect,
        "ssl": ssl,
        "send": send,
        "wait": wait,
        "receive": receive,
    }))
}

fn on_request_will_be_sent(
    profile_id: &str,
    inflight: &mut HashMap<String, Inflight>,
    // `Network.requestWillBeSentExtraInfo` 先于 `requestWillBeSent` 到达时的
    // 暂存区（key = "{session}::{requestId}"）。正常时序下 extraInfo 总在
    // requestWillBeSent 之后，这个 map 几乎始终为空 —— 它只是兜底竞态。
    extra_headers: &mut HashMap<String, Value>,
    cfg: &PacketCaptureConfig,
    session: &str,
    meta: Option<TargetMeta>,
    p: &Value,
    // 这条事件到的时候，这个会话的采集是否已经就位（见 `Inflight::renderer_seen`）。
    renderer_seen: bool,
) {
    let Some(request_id) = p.get("requestId").and_then(|x| x.as_str()) else { return };
    // requestId is only unique per attach session; key with the session too
    // so multiple windows/tabs never collide.
    let key = format!("{session}::{request_id}");
    if p.get("redirectResponse").is_some() {
        // P2：redirectResponse 到来 = 上一跳（那条 3xx）已经**完整结束** —— 它有
        // 自己的 URL/method/headers/status/timing。旧实现在 inflight 上原地覆盖，
        // 上一跳从此消失（列表/HAR 都只剩最后一跳）。现在把上一跳收尾成一条完整
        // 记录落进存储，inflight 重置后继续下一跳；最终记录的 id 保持不变。
        if let Some(inf) = inflight.get_mut(&key) {
            let hop = redirect_hop_record(
                profile_id,
                inf.snapshot(),
                p.get("redirectResponse").unwrap_or(&Value::Null),
                p.get("timestamp").and_then(|x| x.as_f64()),
                cfg.redact_sensitive,
            );
            push_record(profile_id, hop);
            // 请求侧换成本跳的；响应侧全部归零 —— 它们属于已收尾的上一跳，
            // 不归零会漏到最终记录里（旧实现正是这样把 3xx 状态带进 200 记录的）。
            if let Some(req) = p.get("request") {
                inf.url = req
                    .get("url")
                    .and_then(|x| x.as_str())
                    .unwrap_or("")
                    .to_string();
                inf.method = req
                    .get("method")
                    .and_then(|x| x.as_str())
                    .unwrap_or("GET")
                    .to_string();
                inf.request_headers = req.get("headers").cloned().unwrap_or(json!({}));
                inf.post_data = req.get("postData").and_then(|x| x.as_str()).map(str::to_string);
            }
            inf.status = None;
            inf.mime_type = None;
            inf.response_headers = json!({});
            inf.error = None;
            inf.encoded_data_length = None;
            inf.resp_ts = None;
            inf.timing = None;
            inf.protocol = None;
            inf.remote_ip = None;
            inf.remote_port = None;
            inf.start_ts = p.get("timestamp").and_then(|x| x.as_f64());
            inf.bytes_received = 0;
            inf.content_length = None;
            inf.last_data_ts = None;
            inf.net_done_at = None;
            // 下一跳的状态还不知道；上一跳若是渲染进程侧看见的，这一跳它也看得见。
            inf.status_at = None;
            inf.renderer_seen |= renderer_seen;
            inf.hops += 1;
            inf.redirect_of = Some(format!("{key}#r{}", inf.hops - 1));
            // 列表里那条「进行中」的记录同步换成这一跳的请求侧。
            let rec = inflight_record(profile_id, inf, cfg.redact_sensitive);
            store_record(profile_id, rec);
        }
        return;
    }
    let Some(req) = p.get("request") else { return };
    let url = req
        .get("url")
        .and_then(|x| x.as_str())
        .unwrap_or("")
        .to_string();
    let r#type = p
        .get("type")
        .and_then(|x| x.as_str())
        .unwrap_or("Other")
        .to_string();
    if should_skip(cfg, &url, &r#type) {
        return;
    }
    let target_id = meta.as_ref().map(|m| m.target_id.clone()).unwrap_or_default();
    let target_title = meta.and_then(|m| m.title);
    // 首波兜网已经为这条请求建过记录（`Fetch.requestPaused` 先于本事件到）：请求侧
    // 以本事件为准（时间 / 类型 / 发起者都是真值），但兜网那份是完整发送头，留着；
    // 「发出时渲染进程侧还没接上」也留着（正文取不到的原因要说对）。
    let earlier = inflight.get(&key);
    let net_headers = earlier.filter(|inf| inf.via_net).map(|inf| inf.request_headers.clone());
    let blind_start = earlier.is_some_and(|inf| inf.blind_start);
    inflight.insert(
        key.clone(),
        Inflight {
            session: session.to_string(),
            request_id: request_id.to_string(),
            target_id,
            target_title,
            url,
            method: req
                .get("method")
                .and_then(|x| x.as_str())
                .unwrap_or("GET")
                .to_string(),
            r#type,
            ts: wall_time_to_rfc3339(p.get("wallTime").and_then(|x| x.as_f64())),
            request_headers: req.get("headers").cloned().unwrap_or(json!({})),
            post_data: req.get("postData").and_then(|x| x.as_str()).map(str::to_string),
            status: None,
            mime_type: None,
            response_headers: json!({}),
            error: None,
            error_kind: None,
            encoded_data_length: None,
            cached: false,
            cache_source: None,
            initiator: initiator_of(p),
            start_ts: p.get("timestamp").and_then(|x| x.as_f64()),
            resp_ts: None,
            timing: None,
            protocol: None,
            remote_ip: None,
            remote_port: None,
            hops: 0,
            redirect_of: None,
            bytes_received: 0,
            content_length: None,
            last_data_ts: None,
            net_done_at: None,
            via_net: false,
            blind_start,
            renderer_seen,
            status_at: None,
        },
    );
    // `requestWillBeSent.request.headers` 只含页面显式设置的头 —— 浏览器自动附加的
    // accept-encoding / accept-language / sec-fetch-* / cookie 等只出现在
    // `requestWillBeSentExtraInfo.headers`（完整发送头）。若 extraInfo 已先到
    // （罕见竞态），把暂存的完整头合并进来。
    if let Some(h) = extra_headers.remove(&key).or(net_headers) {
        if let Some(inf) = inflight.get_mut(&key) {
            inf.request_headers = h;
        }
    }
    // 请求一发出就先落一条「进行中」的记录：慢接口、挂住的长连接、还没回来就被
    // 关掉的标签页里的请求，以前要等结束才出现在列表里（或者永远不出现）。
    if let Some(inf) = inflight.get(&key) {
        store_record(profile_id, inflight_record(profile_id, inf, cfg.redact_sensitive));
    }
}

/// P2：把一次 `redirectResponse` 折叠成"上一跳"的完整记录。
///
/// 3xx 响应早已交还浏览器，`Network.getResponseBody` 拿不到它的 body —— 所以
/// hop 记录刻意 `has_body = false`。status/mime/headers/timing 取
/// `redirectResponse`（重定向那一刻的权威快照），请求侧字段取 snapshot（也就是
/// **上一跳**的请求，不是 `p.request` —— 那已经是下一跳的了）。
///
/// 抽成 pub 纯函数：worker 事件循环与集成测试走同一份字段映射，不靠 CDP 环境。
pub fn redirect_hop_record(
    profile_id: &str,
    snap: HopSnapshot<'_>,
    redirect_response: &Value,
    new_request_ts: Option<f64>,
    redact: bool,
) -> PacketRecord {
    let get_str = |v: &Value, k: &str| -> Option<String> {
        v.get(k).and_then(|x| x.as_str()).map(str::to_string)
    };
    let status = redirect_response.get("status").and_then(|x| x.as_u64()).map(|x| x as u16);
    let mime_type = get_str(redirect_response, "mimeType");
    let response_headers = redirect_response.get("headers").cloned().unwrap_or(json!({}));
    let timing = redirect_response
        .get("timing")
        .cloned()
        .or_else(|| snap.timing.clone());
    let protocol = get_str(redirect_response, "protocol").or_else(|| snap.protocol.clone());
    let remote_ip = get_str(redirect_response, "remoteIPAddress").or_else(|| snap.remote_ip.clone());
    let remote_port = redirect_response.get("remotePort").and_then(|x| x.as_i64()).or(snap.remote_port);

    // CDP 时间戳是单调秒：`p.timestamp`（新请求的起点）= 上一跳的终点。
    let duration_ms = match (snap.start_ts, new_request_ts) {
        (Some(s), Some(e)) if e >= s => Some(((e - s) * 1000.0).round() as i64),
        _ => None,
    };
    let ttfb_ms = match (snap.start_ts, snap.resp_ts) {
        (Some(s), Some(e)) if e >= s => Some(((e - s) * 1000.0).round() as i64),
        _ => None,
    };
    let timings = har_timings(timing.as_ref(), duration_ms);

    let (request_headers, response_headers) = if redact {
        (redact_headers(&snap.request_headers), redact_headers(&response_headers))
    } else {
        (snap.request_headers, response_headers)
    };

    // ws_id 依赖 r#type / request_id，二者随后被 move 进字面量，必须先算。
    let ws_id = ws_id_of(&snap.r#type, &snap.request_id);
    PacketRecord {
        seq: 0, // 由 store 统一发号
        // 最终记录的 id 保持 `{session}::{requestId}` 不变（下游全兼容）；
        // hop 记录加 `#r{n}` 后缀，链可以倒着 get() 回溯。
        id: format!("{}#r{}", snap.key, snap.hop_index),
        profile_id: profile_id.to_string(),
        target_id: snap.target_id,
        target_title: snap.target_title,
        ts: snap.ts,
        url: snap.url,
        method: snap.method,
        r#type: snap.r#type,
        request_headers,
        post_data: snap.post_data,
        status,
        mime_type,
        response_headers,
        body_text: None,
        response_body_b64: None,
        body_truncated: false,
        error: None,
        error_kind: None,
        encoded_data_length: None,
        // hop 是 3xx 重定向快照，未走真实网络传输（无 body），不计入网络流量。
        cached: true,
        duration_ms,
        ttfb_ms,
        timings,
        protocol,
        remote_ip,
        remote_port,
        ws_id,
        redirect_of: snap.redirect_of,
        // hop 记录是重定向那一刻的快照：`HopSnapshot` 不带 initiator（请求
        // 发起者属于"这一整条请求"，不属于某一跳），缓存来源也无从判起 ——
        // 3xx 响应头里没有 X-Forxy-Cache，Chromium 也不给它 fromDiskCache。
        initiator: None,
        cache_source: None,
        pending: false,
        body_missing: None,
    }
}

/// 「有响应、没请求」的补建。
///
/// 这个内核对**渲染进程一启动就立刻发出的请求**不发 `Network.requestWillBeSent`
/// —— 实测 2026-12-05（内核 156）：网页弹出的后台新标签页（点 `target="_blank"`
/// 的链接），提交导航之前没有渲染进程，Network 域要等渲染进程出现才真正接上；
/// 接上那一刻页面已经在加载，第一波子资源（CSS / JS / 图片 / 第一个 fetch）只有
/// `responseReceived` + `requestWillBeSentExtraInfo` + `loadingFinished`，
/// 请求事件一条都没有。以前这类请求在列表里凭空消失。
///
/// 请求侧信息因此不完整：method 取 extraInfo 头里的 `:method`（HTTP/2/3；
/// HTTP/1.1 没有伪头 → 记 GET），没有 postData，initiator 拿不到。响应侧
/// （状态 / MIME / 头 / timing / 缓存标记）由随后的 `on_response_received`
/// 正常填上，`loadingFinished` 照常收尾取正文。
fn synthesize_missing_request(
    inflight: &mut HashMap<String, Inflight>,
    // `Network.requestWillBeSentExtraInfo` 先到时的暂存区。补建时正好用它取
    // 完整发送头（比 `requestWillBeSent.request.headers` 只有页面显式头的那份
    // 还全 —— 浏览器自动附加的 sec-fetch-* / cookie 都在里面）。
    extra_headers: &mut HashMap<String, Value>,
    cfg: &PacketCaptureConfig,
    session: &str,
    meta: Option<TargetMeta>,
    p: &Value,
) {
    let Some(request_id) = p.get("requestId").and_then(|x| x.as_str()) else { return };
    let key = format!("{session}::{request_id}");
    // 请求事件正常到达过（或已经补建过）：什么都不用做。
    if inflight.contains_key(&key) {
        return;
    }
    let Some(resp) = p.get("response") else { return };
    let Some(url) = resp.get("url").and_then(|x| x.as_str()) else { return };
    let r#type = p.get("type").and_then(|x| x.as_str()).unwrap_or("Other").to_string();
    if should_skip(cfg, url, &r#type) {
        return;
    }
    let extra = extra_headers.remove(&key);
    let method = extra
        .as_ref()
        .and_then(|h| wire_header(h, ":method"))
        .unwrap_or_else(|| "GET".to_string());
    let request_headers = extra.unwrap_or_else(|| resp.get("requestHeaders").cloned().unwrap_or(json!({})));
    let target_id = meta.as_ref().map(|m| m.target_id.clone()).unwrap_or_default();
    inflight.insert(
        key,
        Inflight {
            session: session.to_string(),
            request_id: request_id.to_string(),
            target_id,
            target_title: meta.and_then(|m| m.title),
            url: url.to_string(),
            method,
            r#type,
            // 请求事件的 wallTime 补不回来：记处理时刻（与真实发出时刻差几毫秒，
            // 只影响排序，不影响 duration —— duration 由 start_ts 缺失自然为 None）。
            ts: wall_time_to_rfc3339(None),
            request_headers,
            post_data: None,
            status: None,
            mime_type: None,
            response_headers: json!({}),
            error: None,
            error_kind: None,
            encoded_data_length: None,
            cached: false,
            cache_source: None,
            initiator: None,
            start_ts: None,
            resp_ts: None,
            timing: None,
            protocol: None,
            remote_ip: None,
            remote_port: None,
            hops: 0,
            redirect_of: None,
            bytes_received: 0,
            content_length: None,
            last_data_ts: None,
            net_done_at: None,
            via_net: false,
            blind_start: true,
            renderer_seen: false,
            status_at: None,
        },
    );
}

/// 这个会话的采集是否已经就位（`Network.enable` 回过包）。就位**之后**到的事件才
/// 算「渲染进程侧看得见这条请求」（见 `Inflight::renderer_seen`）。
fn session_ready(
    ready: &Arc<Mutex<HashSet<String>>>,
    sessions: &HashMap<String, TargetMeta>,
    session: &str,
) -> bool {
    sessions
        .get(session)
        .is_some_and(|meta| ready.lock().unwrap_or_else(|p| p.into_inner()).contains(&meta.target_id))
}

/// 事件循环的一次迭代卡了这么久，就记一条日志：循环卡住期间到达的事件都要排队，
/// 「进行中」的记录更新不了，兜网记信息也会晚（放行不受影响，那在另一个任务里）。
const SLOW_ITERATION: std::time::Duration = std::time::Duration::from_millis(300);

/// 事件循环单次迭代的计时。一次迭代里只有 `finalize` 取正文那一处会等 CDP。
struct IterationTimer<'a> {
    profile_id: &'a str,
    method: &'a str,
    started: std::time::Instant,
}

impl Drop for IterationTimer<'_> {
    fn drop(&mut self) {
        let took = self.started.elapsed();
        if took > SLOW_ITERATION {
            eprintln!(
                "[packet-capture] event loop blocked for {took:?} handling {} ({})",
                self.method, self.profile_id
            );
        }
    }
}

/// 完整发送头（对象形态 `{name: value}`，或数组形态 `[{name, value}]`）里取一个头。
fn wire_header(headers: &Value, name: &str) -> Option<String> {
    match headers {
        Value::Object(map) => map
            .iter()
            .find(|(k, _)| k.eq_ignore_ascii_case(name))
            .and_then(|(_, v)| v.as_str().map(str::to_string)),
        Value::Array(list) => list.iter().find_map(|h| {
            let n = h.get("name")?.as_str()?;
            let v = h.get("value")?.as_str()?;
            n.eq_ignore_ascii_case(name).then(|| v.to_string())
        }),
        _ => None,
    }
}

// ======================= 首波兜网 =======================

/// 兜网里控制面命令的上限（`Target.attachToTarget` / `Fetch.enable` /
/// `continueRequest` / `Fetch.disable`）。这些都是浏览器侧的处理，正常毫秒级回包；
/// 设上限只为了一次不回包不至于拖垮别的。
const NET_CALL_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(5);

/// 一个 target 用哪种首波兜网（为什么分三种见 [`arm_first_wave_net`]）。
#[derive(Clone, Copy, PartialEq, Eq)]
enum NetKind {
    /// 不开：第一波早就过去了（采集刚启动时枚举到的现存标签页）。
    None,
    /// 开在跑 Network 域的那条会话上：预埋的 about:blank 标签页。窗口里它一个请求
    /// 都没有，只是给「预埋等待超时、没就位就跳转了」那种情况兜个底。
    Shared,
    /// 开在自己另起的一条会话上：网页弹出的 / 带地址新建的标签页。
    Own,
}

/// 一条兜网会话。
struct NetEntry {
    /// 开启时刻（[`NET_ARM_CAP`] 从这里算）。
    since: std::time::Instant,
    /// 同一个 target 上跑 Network 域的那个会话（auto-attach 给的）。`Fetch.requestPaused`
    /// 到的是兜网会话，Network 事件到的是它 —— 记录按它建，两边才对得上号。
    network_session: String,
    /// 兜网还开着。撤掉之后条目留到 target 的会话没了为止：事件循环可能比放行任务
    /// 晚才处理那条 `requestPaused`，它还要靠这个条目找到 Network 会话。
    armed: bool,
    /// 兜网会话是自己 attach 出来的吗。是：撤的时候顺手断开；不是：它就是 Network
    /// 会话本身，绝不能断。
    own: bool,
}

/// 首波兜网的状态：兜网会话 → 信息。
#[derive(Default)]
struct NetArmed {
    sessions: HashMap<String, NetEntry>,
}

/// 给一个刚 attach 的页面 target 装上采集：Network 域 + 首波兜网（按 [`NetKind`]）。
///
/// 从放行任务里调（见 [`spawn_first_wave_net`]），不从采集事件循环里调：循环取一次
/// 正文可能卡上几百毫秒到一秒（实测），新标签页的第一波请求不等人。
fn attach_page(
    handle: &CdpHandle,
    network_session: &str,
    target_id: &str,
    profile_id: &str,
    ready: &Arc<Mutex<HashSet<String>>>,
    armed: &Arc<Mutex<NetArmed>>,
    kind: NetKind,
) {
    enable_network_with_retry(
        handle.clone(),
        network_session.to_string(),
        profile_id.to_string(),
        target_id.to_string(),
        Arc::clone(ready),
        Arc::clone(armed),
    );
    arm_first_wave_net(handle.clone(), network_session, target_id, profile_id, ready, armed, kind);
}

/// 退路：`FORXY_NO_FIRST_WAVE_NET=1` 关掉兜网（代价是网页弹出的新标签页第一波
/// 子资源抓不全），不用重新编译。
static NO_FIRST_WAVE_NET: std::sync::LazyLock<bool> = std::sync::LazyLock::new(|| {
    std::env::var("FORXY_NO_FIRST_WAVE_NET").map(|v| v == "1").unwrap_or(false)
});

/// 给一个新页面 target 开「首波兜网」：请求阶段的全 URL 拦截，一到就记、记完就放。
///
/// 为什么需要它：这个内核里，**新标签页渲染进程侧**的 Network 代理不是从第一毫秒
/// 起就工作的 —— 实测 2026-12-05（内核 156）：网页点 `target="_blank"` 链接弹出的
/// 标签页，提交导航、页面已经开始解析之后，它才处理排队的 DevTools 消息；在那之前
/// 页面已经发出的第一波子资源（head 里的 CSS / JS、首个内联脚本发的请求…）没有任何
/// 带 URL 的事件：渲染进程侧的 `requestWillBeSent` 不会补发；浏览器侧一定到的那两条
/// extraInfo 里 HTTP/1.1 又没有伪头（只有 Host），还原不出 URL。应用自己开的标签页
/// 靠预埋（先 about:blank、等 `Network.enable` 回包再跳转）绕开了它，网页自己弹出的
/// 标签页没有这个机会。`Fetch.requestPaused` 带着 URL / 方法 / 完整请求头 / 资源类型，
/// 是这段时间里唯一带 URL 的来源。Network 域一回包（渲染进程侧的采集接上了）就撤。
///
/// 开在哪条会话上，是这个内核的两条实测规律决定的（都是 2026-12-06）：
///
/// 1. 一个会话的 `Network.enable` 还没被渲染进程处理完之前，引擎不往客户端送**这个
///    会话**的通知，`Fetch.requestPaused` 也一样（同一条暂停事件，不带
///    `Network.enable` 的会话先到，带着的要等回包之后）。兜网和 Network 开在同一条
///    会话上，第一波子资源就得一直扣到回包才放得走。
/// 2. 给一个刚建出来的 about:blank 标签页**再 attach 一条会话**，它原来那条会话的
///    `Network.enable` 回包会拖过 1.5 秒（10 次里 7 次；不 attach 时 10 次里 0 次）。
///    预埋（`cdp_min::open_tab`）等的就是这个回包，等于每次开标签页都要等满上限。
///
/// 所以分三种（[`NetKind`]）：预埋的 about:blank 标签页开在自己的会话上（窗口里它
/// 一个请求都没有，规律 1 碰不到）；网页弹出的 / 带地址新建的标签页另起一条只开
/// Fetch 的会话（规律 2 只在 about:blank 上量到，弹出的标签页另起会话后回包时刻
/// 没变）；采集刚启动时枚举到的现存标签页不开（第一波早就过去了，别去动它们）。
///
/// 代价（只在窗口期内）：被拦下的请求不走 HTTP 缓存，每个请求多一次本机往返。
/// 放行在独立的 [`spawn_first_wave_net`] 任务里，不经过采集事件循环。
fn arm_first_wave_net(
    handle: CdpHandle,
    network_session: &str,
    target_id: &str,
    profile_id: &str,
    ready: &Arc<Mutex<HashSet<String>>>,
    armed: &Arc<Mutex<NetArmed>>,
    kind: NetKind,
) {
    if *NO_FIRST_WAVE_NET || kind == NetKind::None {
        return;
    }
    let armed = Arc::clone(armed);
    let ready = Arc::clone(ready);
    let network_session = network_session.to_string();
    let target_id = target_id.to_string();
    let profile_id = profile_id.to_string();
    crate::spawn::detach(async move {
        let (net_session, own) = if kind == NetKind::Shared {
            (network_session.clone(), false)
        } else {
            // 另起一条只做兜网的会话。同一条连接先进先出：attach 的回包先于后面的命令。
            let attached = handle
                .call_timeout(
                    None,
                    "Target.attachToTarget",
                    json!({ "targetId": target_id, "flatten": true }),
                    NET_CALL_TIMEOUT,
                )
                .await;
            match attached {
                Ok(v) => match v.get("sessionId").and_then(|x| x.as_str()) {
                    Some(s) if !s.is_empty() => (s.to_string(), true),
                    _ => return,
                },
                Err(e) => {
                    eprintln!(
                        "[packet-capture] first-wave net ({profile_id}): attach a net session to {target_id}: {e}"
                    );
                    return;
                }
            }
        };
        if let Err(e) = handle
            .call_timeout(
                Some(&net_session),
                "Fetch.enable",
                json!({ "patterns": [{ "urlPattern": "*" }] }),
                NET_CALL_TIMEOUT,
            )
            .await
        {
            // 会话可能已经没了（标签页秒关）；也可能命令其实生效了只是回包晚 ——
            // 两头都照顾：撤掉，自己起的会话再断开。
            eprintln!(
                "[packet-capture] first-wave net: Fetch.enable {net_session} ({profile_id}): {e}"
            );
            release_net_session(&handle, &net_session, own).await;
            return;
        }
        armed.lock().unwrap_or_else(|p| p.into_inner()).sessions.insert(
            net_session,
            NetEntry {
                since: std::time::Instant::now(),
                network_session: network_session.clone(),
                armed: true,
                own,
            },
        );
        // Network 域可能早已经接上了（渲染进程本来就在的 target，回包只要几毫秒）：
        // 那就没有窗口可言，立刻撤。
        if ready.lock().unwrap_or_else(|p| p.into_inner()).contains(&target_id) {
            disarm_first_wave_net(&handle, &network_session, &armed);
        }
    });
}

/// 撤掉一个 target 的兜网（`Fetch.disable`，自己起的会话顺手断开；不等回包）。
/// `network_session` 是那个 target 上跑 Network 域的会话。
fn disarm_first_wave_net(handle: &CdpHandle, network_session: &str, armed: &Arc<Mutex<NetArmed>>) {
    let nets = take_armed(armed, |e| e.network_session == network_session);
    if nets.is_empty() {
        return;
    }
    let handle = handle.clone();
    crate::spawn::detach(async move {
        release_nets(&handle, &nets).await;
    });
}

/// 撤掉全部兜网（丢了事件、放行任务出事的时候）。
fn disarm_all_first_wave_nets(handle: &CdpHandle, armed: &Arc<Mutex<NetArmed>>) {
    let nets = take_armed(armed, |_| true);
    if nets.is_empty() {
        return;
    }
    let handle = handle.clone();
    crate::spawn::detach(async move {
        release_nets(&handle, &nets).await;
    });
}

/// 把符合条件的兜网条目标成「已撤」，返回（兜网会话，是不是自己起的）。条目本身
/// 留着，见 [`NetEntry::armed`]。
fn take_armed(armed: &Arc<Mutex<NetArmed>>, matches: impl Fn(&NetEntry) -> bool) -> Vec<(String, bool)> {
    let mut st = armed.lock().unwrap_or_else(|p| p.into_inner());
    st.sessions
        .iter_mut()
        .filter(|(_, e)| e.armed && matches(e))
        .map(|(net, e)| {
            e.armed = false;
            (net.clone(), e.own)
        })
        .collect()
}

async fn release_nets(handle: &CdpHandle, nets: &[(String, bool)]) {
    for (net, own) in nets {
        release_net_session(handle, net, *own).await;
    }
}

/// 撤掉一条兜网会话：先 `Fetch.disable`，自己起的会话再断开。
///
/// 顺序不能反：撤网本身会把还暂停着的请求放走（实测 2026-12-06，先拦下不放、
/// 400ms 后撤网，页面随即自己加载完），而断开会话之后这条连接上就没法对它发命令了。
async fn release_net_session(handle: &CdpHandle, net_session: &str, own: bool) {
    if let Err(e) = handle
        .call_timeout(Some(net_session), "Fetch.disable", json!({}), NET_CALL_TIMEOUT)
        .await
    {
        // 会话已经没了是最常见的原因（标签页关了），不报。
        let msg = e.to_string();
        if !msg.contains("session") {
            eprintln!("[packet-capture] first-wave net: Fetch.disable {net_session}: {msg}");
        }
    }
    if !own {
        return;
    }
    let _ = handle
        .call_timeout(
            None,
            "Target.detachFromTarget",
            json!({ "sessionId": net_session }),
            NET_CALL_TIMEOUT,
        )
        .await;
}

/// 首波兜网的放行任务：这条连接上每一条 `Fetch.requestPaused` 一到就放行。
///
/// 独立于采集事件循环：循环里有一次 `getResponseBody` 等得久一点，被拦下的请求
/// 不能跟着一起等。也不看 [`NetArmed`] —— 这条连接上只有兜网会开 Fetch，来了就
/// 放行最安全（撤网之后晚到一毫秒的那条也一样）。
///
/// 新页面 target 的装采集（[`attach_page`]）也在这里做，同一个原因：这个任务
/// 永远不等任何 CDP 回包，而循环可能在取正文。按 target 去重：同一个 target 只
/// 装一次（兜网会话本身是这里 attach 出来的，不能因为它的 attach 再装一遍）。
/// 兜网开在哪条会话上按 [`NetKind`] 分：`enumerating` 为真时到的是采集刚启动、
/// `Target.setAutoAttach` 枚举出来的现存标签页，不开兜网；之后到的才是新标签页。
///
/// 用 [`EventStream::recv_strict`]：丢过事件就意味着可能有一条 `requestPaused`
/// 没人放行，那个请求会永远挂着。唯一安全的动作是把兜网全部撤掉。
///
/// 返回句柄给事件循环当看门狗用：任务停了（panic 之类）而兜网还开着，循环的
/// tick 会替它撤网。
fn spawn_first_wave_net(
    handle: CdpHandle,
    events: EventStream,
    profile_id: &str,
    ready: Arc<Mutex<HashSet<String>>>,
    armed: Arc<Mutex<NetArmed>>,
    enumerating: Arc<AtomicBool>,
) -> tokio::task::JoinHandle<()> {
    let profile_id = profile_id.to_string();
    tokio::spawn(async move {
        let mut events = events;
        let mut set_up: HashSet<String> = HashSet::new();
        loop {
            match events.recv_strict().await {
                Ok(Recv::Event(ev)) => {
                    let method = ev.get("method").and_then(|m| m.as_str()).unwrap_or("");
                    let params = &ev["params"];
                    if method == "Target.attachedToTarget" {
                        let info = &params["targetInfo"];
                        if info["type"] != "page" {
                            continue;
                        }
                        let (Some(session), Some(target_id)) = (
                            params["sessionId"].as_str(),
                            info["targetId"].as_str(),
                        ) else {
                            continue;
                        };
                        if !set_up.insert(target_id.to_string()) {
                            continue;
                        }
                        let url = info["url"].as_str().unwrap_or("");
                        let kind = if enumerating.load(Ordering::SeqCst) {
                            NetKind::None
                        } else if url == "about:blank" {
                            NetKind::Shared
                        } else {
                            NetKind::Own
                        };
                        attach_page(&handle, session, target_id, &profile_id, &ready, &armed, kind);
                        continue;
                    }
                    if method == "Target.detachedFromTarget" {
                        // 这个 target 上的会话没了；它要是再被 attach 上，重新装一遍。
                        if let Some(target_id) = params.get("targetId").and_then(|x| x.as_str()) {
                            set_up.remove(target_id);
                        }
                        continue;
                    }
                    if method != "Fetch.requestPaused" {
                        continue;
                    }
                    let Some(session) = ev.get("sessionId").and_then(|x| x.as_str()) else { continue };
                    let Some(request_id) = params.get("requestId").and_then(|x| x.as_str()) else {
                        continue;
                    };
                    // 只开了请求阶段；万一引擎给了响应阶段的暂停，也照放。
                    let call = if params.get("responseStatusCode").is_some() {
                        "Fetch.continueResponse"
                    } else {
                        "Fetch.continueRequest"
                    };
                    let handle = handle.clone();
                    let session = session.to_string();
                    let request_id = request_id.to_string();
                    crate::spawn::detach(async move {
                        let params = json!({ "requestId": request_id });
                        let mut last = String::new();
                        for _ in 0..3 {
                            match handle
                                .call_timeout(Some(&session), call, params.clone(), NET_CALL_TIMEOUT)
                                .await
                            {
                                Ok(_) => return,
                                Err(e) => last = e.to_string(),
                            }
                            // 两种「已经不用放」：兜网撤了（撤网本身就把还暂停着的请求
                            // 放走了，见 [`release_net_session`]）；或者兜网会话已经没了
                            // （撤网后断开、标签页关了 —— 拦截随会话一起消失）。重试和
                            // 报错都没有意义。
                            if last.contains("not enabled") || last.contains("not found") {
                                return;
                            }
                        }
                        // 放不出去：撤掉这个会话的拦截，让浏览器自己把请求放走。
                        eprintln!(
                            "[packet-capture] first-wave net: {call} {request_id} on {session} failed 3 times ({last}) — disabling interception on that session"
                        );
                        let _ = handle
                            .call_timeout(Some(&session), "Fetch.disable", json!({}), NET_CALL_TIMEOUT)
                            .await;
                    });
                }
                Ok(Recv::Lagged(n)) => {
                    eprintln!(
                        "[packet-capture] first-wave net: event bus lagged ({n} dropped) — disabling interception on every session"
                    );
                    disarm_all_first_wave_nets(&handle, &armed);
                }
                Err(_) => break,
            }
        }
    })
}

/// `Fetch.requestPaused`（请求阶段）：给这条请求先建一条「进行中」的记录。
///
/// 渲染进程侧之后若报告了它（`requestWillBeSent` / `responseReceived`），那些事件
/// 照常落到这条记录上并把它标成「渲染进程侧看得见」；始终没报告的话，状态来自
/// 随后的 [`on_response_extra_info`]，由 tick 按「正文没有保留」收尾。
fn on_request_paused(
    profile_id: &str,
    inflight: &mut HashMap<String, Inflight>,
    cfg: &PacketCaptureConfig,
    session: &str,
    meta: Option<TargetMeta>,
    p: &Value,
) {
    // `networkId` 就是 Network 域那条请求的 requestId（两条事件据此对上号）。
    let Some(request_id) = p
        .get("networkId")
        .and_then(|x| x.as_str())
        .or_else(|| p.get("requestId").and_then(|x| x.as_str()))
    else {
        return;
    };
    let key = format!("{session}::{request_id}");
    if inflight.contains_key(&key) {
        return;
    }
    let Some(req) = p.get("request") else { return };
    let url = req.get("url").and_then(|x| x.as_str()).unwrap_or("").to_string();
    let req_headers = req.get("headers").cloned().unwrap_or(json!({}));
    let r#type = match (
        p.get("resourceType").and_then(|x| x.as_str()).unwrap_or("Other"),
        wire_header(&req_headers, "sec-fetch-dest").as_deref(),
    ) {
        // 引擎对 fetch() 发的请求有时归成 Other：`Sec-Fetch-Dest: empty` 的就是它。
        ("Other", Some("empty")) => "Fetch".to_string(),
        (t, _) => t.to_string(),
    };
    // WebSocket 握手有自己的记录路径（`webSocketCreated` 那一套，id 相同），别重复建。
    if url.is_empty() || r#type == "WebSocket" || should_skip(cfg, &url, &r#type) {
        return;
    }
    let target_id = meta.as_ref().map(|m| m.target_id.clone()).unwrap_or_default();
    let target_title = meta.and_then(|m| m.title);
    inflight.insert(
        key.clone(),
        Inflight {
            session: session.to_string(),
            request_id: request_id.to_string(),
            target_id,
            target_title,
            method: req.get("method").and_then(|x| x.as_str()).unwrap_or("GET").to_string(),
            url,
            r#type,
            ts: wall_time_to_rfc3339(None),
            request_headers: req_headers,
            post_data: crate::fetch_intercept::post_data_of(req),
            status: None,
            mime_type: None,
            response_headers: json!({}),
            error: None,
            error_kind: None,
            encoded_data_length: None,
            cached: false,
            cache_source: None,
            initiator: None,
            start_ts: None,
            resp_ts: None,
            timing: None,
            protocol: None,
            remote_ip: None,
            remote_port: None,
            hops: 0,
            redirect_of: None,
            bytes_received: 0,
            content_length: None,
            last_data_ts: None,
            net_done_at: None,
            via_net: true,
            blind_start: true,
            renderer_seen: false,
            status_at: None,
        },
    );
    if let Some(inf) = inflight.get(&key) {
        store_record(profile_id, inflight_record(profile_id, inf, cfg.redact_sensitive));
    }
}

/// `Network.responseReceivedExtraInfo`（浏览器侧，一定会到）：兜网建的、渲染进程侧
/// 还没报告过的请求，状态 / 响应头从这里来。
///
/// 同一条请求的重定向各跳也各有一条本事件：没有请求事件可以分跳，后面那跳的
/// 响应直接覆盖前面那跳的 —— 列表里留下的是最终那一跳的状态。
fn on_response_extra_info(
    profile_id: &str,
    inflight: &mut HashMap<String, Inflight>,
    cfg: &PacketCaptureConfig,
    session: &str,
    p: &Value,
) {
    let Some(request_id) = p.get("requestId").and_then(|x| x.as_str()) else { return };
    let key = format!("{session}::{request_id}");
    let Some(inf) = inflight.get_mut(&key) else { return };
    // 渲染进程侧看得见它：状态以 `responseReceived` 为准（带 timing / 缓存标记）。
    if inf.renderer_seen {
        return;
    }
    // 只补缺的：主文档的 `responseReceived`（浏览器侧发的）已经带了更全的一份。
    let status = p.get("statusCode").and_then(|x| x.as_u64()).map(|x| x as u16);
    let headers = p.get("headers").cloned().unwrap_or(json!({}));
    if inf.status.is_none() {
        inf.status = status;
    }
    if inf.response_headers.as_object().is_none_or(|o| o.is_empty()) {
        inf.mime_type = wire_header(&headers, "content-type")
            .map(|v| v.split(';').next().unwrap_or("").trim().to_string())
            .filter(|s| !s.is_empty())
            .or(inf.mime_type.take());
        inf.response_headers = headers;
        inf.protocol = p.get("protocol").and_then(|x| x.as_str()).map(str::to_string);
        inf.remote_ip = p.get("remoteIPAddress").and_then(|x| x.as_str()).map(str::to_string);
        inf.remote_port = p.get("remotePort").and_then(|x| x.as_i64());
        if inf.cache_source.is_none() && status == Some(304) {
            inf.cache_source = Some("revalidated".to_string());
        }
    }
    if inf.resp_ts.is_none() {
        inf.resp_ts = p.get("timestamp").and_then(|x| x.as_f64());
    }
    if inf.status.is_some() && inf.status_at.is_none() {
        inf.status_at = Some(std::time::Instant::now());
    }
    let rec = inflight_record(profile_id, inf, cfg.redact_sensitive);
    store_record(profile_id, rec);
}

/// 状态已知、渲染进程侧始终没报告的请求的最终记录（标签页关闭 / worker 退出时
/// 还挂着的那批）：状态和两头的时间戳都有，正文没有。
fn net_only_record(profile_id: &str, inf: &Inflight, redact: bool) -> PacketRecord {
    let ttfb_ms = match (inf.start_ts, inf.resp_ts) {
        (Some(s), Some(e)) if e >= s => Some(((e - s) * 1000.0).round() as i64),
        _ => None,
    };
    let mut rec = inflight_record(profile_id, inf, redact);
    rec.pending = false;
    rec.ttfb_ms = ttfb_ms;
    rec.body_missing = Some(BLIND_NOTE.to_string());
    rec
}

fn on_response_received(inflight: &mut HashMap<String, Inflight>, session: &str, p: &Value) {
    let Some(request_id) = p.get("requestId").and_then(|x| x.as_str()) else { return };
    let key = format!("{session}::{request_id}");
    let Some(inf) = inflight.get_mut(&key) else { return };
    inf.resp_ts = p.get("timestamp").and_then(|x| x.as_f64());
    if let Some(resp) = p.get("response") {
        inf.status = resp.get("status").and_then(|x| x.as_u64()).map(|x| x as u16);
        inf.mime_type = resp.get("mimeType").and_then(|x| x.as_str()).map(str::to_string);
        inf.response_headers = resp.get("headers").cloned().unwrap_or(json!({}));
        // 网络层接收进度：正文长度已知、且没有压缩时，「已接收字节 == 正文长度」
        // 就说明网络层收完了（见 [`NET_DONE_GRACE`]）。压缩过的响应收到的字节数
        // 是解码后的，和 Content-Length 不可比，不参与这个判定。
        let headers = resp.get("headers").and_then(|x| x.as_object());
        let header = |name: &str| -> Option<String> {
            headers.and_then(|h| {
                h.iter()
                    .find(|(k, _)| k.eq_ignore_ascii_case(name))
                    .and_then(|(_, v)| v.as_str().map(str::to_string))
            })
        };
        let compressed = header("content-encoding")
            .map(|v| !v.trim().is_empty() && !v.eq_ignore_ascii_case("identity"))
            .unwrap_or(false);
        inf.content_length = if compressed {
            None
        } else {
            header("content-length").and_then(|v| v.trim().parse::<u64>().ok())
        };
        if inf.content_length == Some(0) {
            inf.net_done_at = Some(std::time::Instant::now());
        }
        if let Some(u) = resp.get("url").and_then(|x| x.as_str()) {
            inf.url = u.to_string();
        }
        // ResourceTiming is only meaningful for real network responses; for
        // cached/redirect hops Chromium reports it with -1 sentinels, which
        // `har_timings` normalises away.
        inf.timing = resp.get("timing").cloned();
        inf.protocol = resp
            .get("protocol")
            .and_then(|x| x.as_str())
            .map(str::to_string);
        inf.remote_ip = resp
            .get("remoteIPAddress")
            .and_then(|x| x.as_str())
            .map(str::to_string);
        inf.remote_port = resp.get("remotePort").and_then(|x| x.as_i64());
        let public_hit = resp
            .get("headers")
            .and_then(|x| x.as_object())
            .map(|h| {
                h.iter().any(|(k, v)| {
                    k.eq_ignore_ascii_case("x-forxy-cache")
                        && v.as_str().map(|s| s.eq_ignore_ascii_case("HIT")).unwrap_or(false)
                })
            })
            .unwrap_or(false);
        let from_disk = resp.get("fromDiskCache").and_then(|x| x.as_bool()).unwrap_or(false);
        let served_from_cache = resp
            .get("requestServedFromCache")
            .and_then(|x| x.as_bool())
            .unwrap_or(false);
        // 缓存命中信号：公共缓存合成响应（X-Forxy-Cache: HIT）或 Chromium
        // 磁盘/内存缓存（fromDiskCache / requestServedFromCache）。命中的
        // 请求没有真实网络传输，聚合时归入 cache_bytes 而非网络流量。
        let cached = from_disk || served_from_cache || public_hit;
        inf.cached = cached;
        // 归因口径：本引擎（Chromium 152）实测不发 fromDiskCache /
        // requestServedFromCache，所以真正稳定的两个来源是 public-cache 和
        // 304；磁盘/内存两个分支留着是为了在能拿到信号的构建上不丢信息。
        inf.cache_source = if public_hit {
            Some("public-cache".to_string())
        } else if from_disk {
            Some("disk".to_string())
        } else if served_from_cache {
            Some("memory".to_string())
        } else if inf.status == Some(304) {
            Some("revalidated".to_string())
        } else {
            None
        };
    }
}

/// 按字节数判定「网络层已经收完」之后，再等这么久还没有 `loadingFinished`
/// 就兜底收尾。
///
/// 为什么需要它：页面发起 `fetch()` 却不读响应体时（埋点、fire-and-forget 的
/// 上报很常见），这个内核不会发 `loadingFinished` —— 要等响应体被读走，或者
/// 等 JS 把 Response 回收掉时补一条 `loadingFailed(ERR_ABORTED)`。光等这条
/// 事件，这类请求要么在列表里永远「进行中」，要么过很久变成一条「失败」。
/// 实测 2026-12-05（内核 156）：同一个页面里 `.text()` 读过的 fetch 都正常
/// 结束，没读的那个 3 秒内没有 `loadingFinished`。
const NET_DONE_GRACE: std::time::Duration = std::time::Duration::from_millis(2000);

/// 「渲染进程侧没看见」的记录收尾时，正文没取到的原因说明。
const BLIND_NOTE: &str = "这条请求在采集（渲染进程侧）接上之前就已发出并结束，浏览器没有保留它的结束事件和正文；状态和时间是准的";
/// 同上，但渲染进程侧后来报告了它的结束（只是没看见它发出）。
const BLIND_START_NOTE: &str = "这条请求在采集（渲染进程侧）接上之前就已发出，浏览器没有为它保留正文；状态和时间是准的";

#[allow(clippy::too_many_arguments)]
async fn finalize(
    worker: &CdpHandle,
    inflight: &mut HashMap<String, Inflight>,
    cfg: &PacketCaptureConfig,
    profile_id: &str,
    session: String,
    p: &Value,
    failed: bool,
    // 没等到 `loadingFinished`：按「已接收字节 = Content-Length」判定收完的。
    net_done_only: bool,
    // 渲染进程侧始终没报告过这条请求（采集就位之前就已发出并结束的，见
    // `Inflight::renderer_seen`）：`loadingFinished` 永远不会来。
    blind: bool,
) {
    let Some(request_id) = p.get("requestId").and_then(|x| x.as_str()) else { return };
    let key = format!("{session}::{request_id}");
    let Some(mut inf) = inflight.remove(&key) else { return };
    let mut aborted_after_response = false;
    if failed {
        let text = p
            .get("errorText")
            .and_then(|x| x.as_str())
            .or_else(|| p.get("blockedReason").and_then(|x| x.as_str()))
            .unwrap_or("failed")
            .to_string();
        if text == "net::ERR_ABORTED" && inf.status.is_some() {
            // 响应头都到了才被取消：最常见的是页面没读 fetch 的响应体、Response
            // 被 JS 回收时浏览器取消加载器。服务端已经正常回过话了，这不该记成
            // 一次失败 —— 记下来的是「成功 + 正文没保留」。
            aborted_after_response = true;
        } else {
            inf.error = Some(text);
            inf.error_kind = Some(error_kind(inf.error.as_deref().unwrap_or_default()).to_string());
        }
    }
    inf.encoded_data_length = p.get("encodedDataLength").and_then(|x| x.as_i64());

    // CDP timestamps are monotonic seconds since an arbitrary epoch, so the
    // differences are meaningful even though the absolute values are not.
    let end_ts = p.get("timestamp").and_then(|x| x.as_f64());
    let duration_ms = match (inf.start_ts, end_ts) {
        (Some(s), Some(e)) if e >= s => Some(((e - s) * 1000.0).round() as i64),
        _ => None,
    };
    let ttfb_ms = match (inf.start_ts, inf.resp_ts) {
        (Some(s), Some(e)) if e >= s => Some(((e - s) * 1000.0).round() as i64),
        _ => None,
    };

    let mut body_text: Option<String> = None;
    let mut response_body_b64: Option<String> = None;
    let mut body_truncated = false;
    let mut body_missing: Option<String> = None;
    if cfg.body_capture && inf.error.is_none() {
        match worker
            .call(Some(&inf.session), "Network.getResponseBody", json!({ "requestId": request_id }))
            .await
        {
            Ok(v) => {
                let is_b64 = v.get("base64Encoded").and_then(|b| b.as_bool()).unwrap_or(false);
                if let Some(body) = v.get("body").and_then(|b| b.as_str()) {
                    let (capped, truncated) = cap_body(body, cfg.max_body_bytes);
                    body_truncated = truncated;
                    if is_b64 {
                        response_body_b64 = Some(capped);
                    } else {
                        body_text = Some(capped);
                    }
                }
            }
            Err(e) => {
                // 取不到正文（被浏览器淘汰 / 流式响应 / 超出缓冲）**不是请求失败**：
                // 单独记原因，别混进 `error` —— 以前写进 `error`，错误数、
                // `status:error` 筛选和异常扫描都会把一次成功的 200 算成失败。
                body_missing = Some(match (blind, net_done_only, aborted_after_response) {
                    (true, _, _) => BLIND_NOTE.to_string(),
                    (_, true, _) => "页面没有读取响应体，浏览器没有报告结束；按接收字节收尾，正文没有保留".to_string(),
                    (_, _, true) => {
                        "响应没读完就被取消（页面没有读取响应体，或页面被关闭 / 跳转），浏览器没有保留正文"
                            .to_string()
                    }
                    // 请求发出时渲染进程侧还没接上：浏览器只为它看见过的请求留正文，
                    // 这里失败是必然的，不是「正文被淘汰」之类的偶发情况。
                    _ if inf.blind_start => BLIND_START_NOTE.to_string(),
                    _ => e.to_string(),
                });
            }
        }
    }

    // 请求发出时已经落了一条「进行中」的记录：这里同 id 原地更新，并落盘。
    let mut rec = inflight_record(profile_id, &inf, cfg.redact_sensitive);
    rec.pending = false;
    rec.timings = har_timings(inf.timing.as_ref(), duration_ms);
    rec.duration_ms = duration_ms;
    rec.ttfb_ms = ttfb_ms;
    rec.body_text = body_text;
    rec.response_body_b64 = response_body_b64;
    rec.body_truncated = body_truncated;
    rec.body_missing = body_missing;
    store_record(profile_id, rec);
}

/// WebSocket / SSE 记录的连接 id。其余类型的记录没有"连接"概念 → None。
fn ws_id_of(r#type: &str, request_id: &str) -> Option<String> {
    let t = r#type.to_ascii_lowercase();
    if t == "websocket" || t == "eventsource" {
        Some(request_id.to_string())
    } else {
        None
    }
}

fn cap_body(body: &str, max: usize) -> (String, bool) {
    if max > 0 && body.len() > max {
        (body.chars().take(max).collect::<String>(), true)
    } else {
        (body.to_string(), false)
    }
}

// ---- sensitive-header redaction ----

const SENSITIVE_HEADERS: &[&str] = &[
    "cookie",
    "set-cookie",
    "authorization",
    "proxy-authorization",
    "x-api-key",
    "x-auth-token",
    "x-access-token",
    "api-key",
    "token",
];

fn is_sensitive_header(name: &str) -> bool {
    SENSITIVE_HEADERS.iter().any(|h| name.eq_ignore_ascii_case(h))
}

/// Redaction replacement for sensitive values: fully masked, no partial
/// hints survive into a stored or exported record.
///
/// Exported with the crate so the cookie export (`packet_cookies`) and the HAR
/// cookie arrays use the exact same sentinel — a record masked at capture time
/// is recognised by comparing against this string.
pub(crate) const MASK: &str = "********";

fn mask_secret(_v: &str) -> String {
    MASK.to_string()
}

fn redact_headers(headers: &Value) -> Value {
    let Some(map) = headers.as_object() else { return headers.clone() };
    let mut out = serde_json::Map::new();
    for (k, v) in map {
        if is_sensitive_header(k) {
            out.insert(k.clone(), json!(mask_secret(v.as_str().unwrap_or(""))));
        } else {
            out.insert(k.clone(), v.clone());
        }
    }
    Value::Object(out)
}

// ---- export-time secret masking (query params / bodies, HAR export) ----

/// Parameter names treated as secrets regardless of case: exact matches.
const SENSITIVE_PARAM_KEYS: &[&str] = &[
    "token",
    "access_token",
    "refresh_token",
    "auth_token",
    "auth-token",
    "password",
    "passwd",
    "pwd",
    "pass",
    "secret",
    "api_key",
    "apikey",
    "api-key",
    "x-api-key",
    "authorization",
    "session",
    "session_id",
    "sessionid",
    "sid",
    "sign",
    "signature",
    "code",
    "sms",
    "sms_code",
    "otp",
    "captcha",
    "verification_code",
    "card",
    "cvv",
    // Key-shaped names that are secrets on their own. A bare `key` is here, but
    // it is NOT a substring rule any more (see SENSITIVE_PARAM_SUFFIXES): a
    // substring match on "key" also swallowed `keyword`, `monkey` and
    // `hockey`, so ordinary search parameters came out as `********` in every
    // export — a false positive that made the file look broken.
    "key",
    "keyid",
    "key_id",
    "access_key",
    "secret_key",
    "secretkey",
    "private_key",
    "privatekey",
];

/// Compound names ending in a key suffix: `client_key`, `signing-key`, `a.key`.
/// Suffix (not substring) so `keyword` / `monkey` stay untouched.
const SENSITIVE_PARAM_SUFFIXES: &[&str] = &["_key", "-key", ".key"];

/// Substring patterns that also mark a parameter as secret (lowercased), so
/// compound names such as `accessToken` or `client_secret` are caught even
/// when they are not in the exact list.
const SENSITIVE_PARAM_SUBSTRINGS: &[&str] = &["token", "password", "passwd", "secret"];

fn is_sensitive_param(name: &str) -> bool {
    let n = name.to_ascii_lowercase();
    SENSITIVE_PARAM_KEYS.iter().any(|k| n == *k)
        || SENSITIVE_PARAM_SUFFIXES.iter().any(|k| n.ends_with(k))
        || SENSITIVE_PARAM_SUBSTRINGS.iter().any(|k| n.contains(k))
}

/// Recursively mask object values whose keys look sensitive (JSON-aware).
fn mask_json_secrets(v: &Value) -> Value {
    match v {
        Value::Object(map) => {
            let mut out = serde_json::Map::with_capacity(map.len());
            for (k, val) in map {
                if is_sensitive_param(k) {
                    out.insert(k.clone(), json!("********"));
                } else {
                    out.insert(k.clone(), mask_json_secrets(val));
                }
            }
            Value::Object(out)
        }
        Value::Array(arr) => Value::Array(arr.iter().map(mask_json_secrets).collect()),
        other => other.clone(),
    }
}

/// Mask sensitive values in `k=v&...` form-encoded strings (query strings and
/// urlencoded request bodies). Pairs that carry no `=` are left untouched.
fn mask_form_fields(body: &str) -> String {
    let mut out = String::with_capacity(body.len());
    for (i, pair) in body.split('&').enumerate() {
        if i > 0 {
            out.push('&');
        }
        let mut it = pair.splitn(2, '=');
        let key = it.next().unwrap_or("");
        let val = it.next();
        if is_sensitive_param(key) {
            out.push_str(key);
            if val.is_some() {
                out.push('=');
                out.push_str("********");
            }
        } else {
            out.push_str(pair);
        }
    }
    out
}

/// Mask sensitive keys in a JSON text body; non-JSON text passes through.
fn mask_text_body(mime: &str, body: &str) -> String {
    if mime.to_ascii_lowercase().contains("json") {
        match serde_json::from_str::<Value>(body) {
            Ok(v) => serde_json::to_string(&mask_json_secrets(&v))
                .unwrap_or_else(|_| body.to_string()),
            Err(_) => body.to_string(),
        }
    } else {
        body.to_string()
    }
}

/// Mask sensitive fields in a request body: JSON objects or urlencoded forms.
fn mask_post_body(mime: &str, body: &str) -> String {
    let mt = mime.to_ascii_lowercase();
    if mt.contains("json") {
        match serde_json::from_str::<Value>(body) {
            Ok(v) => serde_json::to_string(&mask_json_secrets(&v))
                .unwrap_or_else(|_| body.to_string()),
            Err(_) => mask_form_fields(body),
        }
    } else if mt.contains("x-www-form-urlencoded") {
        mask_form_fields(body)
    } else {
        body.to_string()
    }
}

/// Mask sensitive keys of a base64-encoded JSON response body, re-encoding the
/// result. Non-JSON payloads (images etc.) are kept unchanged.
fn mask_b64_body(b64: &str) -> String {
    use base64::engine::general_purpose::STANDARD as B64;
    use base64::Engine as _;
    let bytes = match B64.decode(b64) {
        Ok(b) => b,
        Err(_) => return b64.to_string(),
    };
    match serde_json::from_slice::<Value>(&bytes) {
        Ok(v) => match serde_json::to_vec(&mask_json_secrets(&v)) {
            Ok(out) => B64.encode(out),
            Err(_) => b64.to_string(),
        },
        Err(_) => b64.to_string(),
    }
}

/// Redact sensitive query values from a raw URL, preserving the original text
/// except for the masked pairs.
fn redact_url_query(raw: &str) -> String {
    let Some(qpos) = raw.find('?') else {
        return raw.to_string();
    };
    let frag = raw.find('#').unwrap_or(raw.len());
    let q = &raw[qpos + 1..frag];
    let mq = mask_form_fields(q);
    if mq == q {
        raw.to_string()
    } else {
        format!("{}?{}{}", &raw[..qpos], mq, &raw[frag..])
    }
}

// ---- cookie header parsing (HAR `cookies` arrays) ----

/// A response cookie as carried by a `Set-Cookie` header line.
struct SetCookie {
    name: String,
    value: String,
    path: Option<String>,
    domain: Option<String>,
    /// ISO 8601, as the HAR spec wants it. `None` when the attribute was not
    /// an RFC 2822 date we could read.
    expires: Option<String>,
    http_only: bool,
    secure: bool,
}

/// Case-insensitive header lookup. CDP lowercases header names in practice,
/// but imported HARs do not have to.
fn header_str<'a>(headers: &'a Value, name: &str) -> Option<&'a str> {
    headers
        .as_object()?
        .iter()
        .find(|(k, _)| k.eq_ignore_ascii_case(name))
        .and_then(|(_, v)| v.as_str())
}

/// True when the whole header value is the capture-time mask sentinel: the
/// plaintext never existed in this record, so the cookie *names* are unknown
/// too (a masked `Cookie` header has no parseable pairs left).
fn is_mask(raw: &str) -> bool {
    raw.trim() == MASK
}

/// `Cookie: a=1; b=2` → `[("a","1"), ("b","2")]`.
///
/// A pair without `=` is kept with an empty value (some sites send a bare
/// flag); an empty name is dropped.
fn parse_cookie_pairs(raw: &str) -> Vec<(String, String)> {
    raw.split(';')
        .filter_map(|part| {
            let part = part.trim();
            if part.is_empty() {
                return None;
            }
            match part.split_once('=') {
                Some((k, v)) => {
                    let k = k.trim();
                    if k.is_empty() {
                        None
                    } else {
                        Some((k.to_string(), v.trim().to_string()))
                    }
                }
                None => Some((part.to_string(), String::new())),
            }
        })
        .collect()
}

/// One `Set-Cookie` header value → zero or more cookies. CDP joins repeated
/// `Set-Cookie` headers with `\n` (that is how the detail panel splits them),
/// so each line is parsed independently.
fn parse_set_cookie(raw: &str) -> Vec<SetCookie> {
    let mut out = Vec::new();
    for line in raw.split('\n') {
        let line = line.trim();
        if line.is_empty() {
            continue;
        }
        let mut segs = line.split(';');
        let Some((name, value)) = segs.next().unwrap_or("").trim().split_once('=') else {
            continue;
        };
        let name = name.trim();
        if name.is_empty() {
            continue;
        }
        let mut c = SetCookie {
            name: name.to_string(),
            value: value.trim().to_string(),
            path: None,
            domain: None,
            expires: None,
            http_only: false,
            secure: false,
        };
        for attr in segs {
            let attr = attr.trim();
            if attr.is_empty() {
                continue;
            }
            let (k, v) = match attr.split_once('=') {
                Some((k, v)) => (k.trim().to_ascii_lowercase(), v.trim().to_string()),
                None => (attr.to_ascii_lowercase(), String::new()),
            };
            match k.as_str() {
                "path" => c.path = Some(v),
                "domain" => c.domain = Some(v),
                "expires" => c.expires = http_date_to_iso(&v),
                "secure" => c.secure = true,
                "httponly" => c.http_only = true,
                _ => {}
            }
        }
        out.push(c);
    }
    out
}

/// `Wed, 21 Oct 2015 07:28:00 GMT` → `2015-10-21T07:28:00.000Z`.
///
/// An unreadable date is dropped rather than passed through: HAR consumers
/// expect ISO 8601 and a raw RFC 2822 string there silently breaks sorting.
fn http_date_to_iso(raw: &str) -> Option<String> {
    use chrono::{DateTime, SecondsFormat, Utc};
    DateTime::parse_from_rfc2822(raw)
        .ok()
        .map(|d| d.with_timezone(&Utc).to_rfc3339_opts(SecondsFormat::Millis, true))
}

/// Request-side HAR `cookies` array, derived from the `Cookie` header.
///
/// A record masked at capture time has no recoverable names, so it yields one
/// explicitly-marked placeholder instead of an empty array: "there were
/// cookies, they were masked before storage" is information the user needs,
/// while `[]` reads as "this request sent no cookies".
fn har_request_cookies(headers: &Value, redact: bool) -> Vec<Value> {
    let Some(raw) = header_str(headers, "cookie") else {
        return vec![];
    };
    if is_mask(raw) {
        return vec![json!({
            "name": MASK,
            "value": MASK,
            "_comment": "masked at capture time (采集期已脱敏，原文不存在)",
        })];
    }
    parse_cookie_pairs(raw)
        .into_iter()
        .map(|(n, v)| {
            json!({
                "name": n,
                "value": if redact { MASK.to_string() } else { v },
            })
        })
        .collect()
}

/// Response-side HAR `cookies` array, derived from `Set-Cookie`.
fn har_response_cookies(headers: &Value, redact: bool) -> Vec<Value> {
    let Some(raw) = header_str(headers, "set-cookie") else {
        return vec![];
    };
    if is_mask(raw) {
        return vec![json!({
            "name": MASK,
            "value": MASK,
            "_comment": "masked at capture time (采集期已脱敏，原文不存在)",
        })];
    }
    parse_set_cookie(raw)
        .into_iter()
        .map(|c| {
            let mut o = json!({
                "name": c.name,
                "value": if redact { MASK.to_string() } else { c.value },
            });
            if let Some(p) = c.path {
                o["path"] = json!(p);
            }
            if let Some(d) = c.domain {
                o["domain"] = json!(d);
            }
            if let Some(e) = c.expires {
                o["expires"] = json!(e);
            }
            if c.http_only {
                o["httpOnly"] = json!(true);
            }
            if c.secure {
                o["secure"] = json!(true);
            }
            o
        })
        .collect()
}

// ======================= HAR export =======================

/// Export captured packets as an HTTP Archive (HAR 1.2) document.
///
/// This entry point is **always sanitised**, and it is the one used by the
/// diff engine (`packet_diff`) and by the two legacy `packet_export_har*`
/// commands, which have no redaction switch of their own:
/// - sensitive headers are fully masked regardless of the capture-time
///   `redact_sensitive` toggle,
/// - secret-bearing query parameters and urlencoded form fields become
///   `********`,
/// - JSON request/response bodies have sensitive keys masked recursively, and
///   base64-encoded JSON response bodies are decoded, masked, re-encoded.
///
/// The export screen does **not** go through here: it uses
/// [`export_to_file`], where the user's `redact` choice is honoured.
pub fn export_har(profile_id: &str) -> Result<Value> {
    let st = STATE.lock().unwrap_or_else(|p| p.into_inner());
    let cap = st
        .captures
        .get(profile_id)
        .ok_or_else(|| anyhow!("no capture state for {profile_id}"))?;
    let entries: Vec<Value> = cap
        .store
        .iter()
        .map(|r| record_to_har_entry(r, true))
        .collect();
    Ok(json!({
        "log": {
            "version": "1.2",
            "creator": { "name": "forxybrowser", "version": env!("CARGO_PKG_VERSION") },
            "pages": [],
            "entries": entries,
        }
    }))
}

fn har_headers(headers: &Value, redact: bool) -> Vec<Value> {
    // `redact == false` is the user explicitly asking for plaintext (only
    // reachable from the export screen, behind a warning): the captured header
    // values are written as-is. A record masked at capture time stays masked
    // either way — the plaintext was never stored.
    let source = if redact {
        redact_headers(headers)
    } else {
        headers.clone()
    };
    let Some(map) = source.as_object() else {
        return vec![];
    };
    map.iter()
        .map(|(k, v)| json!({ "name": k, "value": v.as_str().unwrap_or("") }))
        .collect()
}

/// Map a Chromium-reported protocol ("h2", "http/1.1", "h3") onto the
/// `httpVersion` string the HAR spec expects.
fn har_http_version(protocol: Option<&str>) -> String {
    match protocol.map(|s| s.to_ascii_lowercase()) {
        Some(p) if p == "h2" || p == "http/2" || p == "http2" => "HTTP/2".to_string(),
        Some(p) if p == "h3" || p.starts_with("http/3") || p == "quic" => "HTTP/3".to_string(),
        Some(p) if p.starts_with("http/1.0") => "HTTP/1.0".to_string(),
        Some(p) if p.starts_with("http/1.1") => "HTTP/1.1".to_string(),
        Some(p) if p.starts_with("http/") => p.to_ascii_uppercase(),
        _ => "HTTP/1.1".to_string(),
    }
}

/// HAR 文档的固定开头（到 `"entries":[` 为止）。导出与预估共用，字节数不会分叉。
fn har_open_tag() -> String {
    format!(
        "{{\"log\":{{\"version\":\"1.2\",\"creator\":{{\"name\":\"forxybrowser\",\"version\":\"{}\"}},\"pages\":[],\"entries\":[",
        env!("CARGO_PKG_VERSION")
    )
}

/// 请求体在 HAR 里的 mimeType：取请求头里的 content-type，没有就按表单。
fn post_data_mime(r: &PacketRecord) -> &str {
    r.request_headers
        .get("content-type")
        .and_then(|v| v.as_str())
        .unwrap_or("application/x-www-form-urlencoded")
}

/// One record → one HAR entry.
///
/// `redact` is the export-time switch. When it is `false` the user asked for
/// plaintext: headers, query values, bodies and cookie values are written as
/// captured. Values masked at **capture** time stay masked either way.
fn record_to_har_entry(r: &PacketRecord, redact: bool) -> Value {
    let query: Vec<Value> = match url::Url::parse(&r.url) {
        Ok(u) => u
            .query_pairs()
            .map(|(k, v)| {
                let name = k.to_string();
                let value = if redact && is_sensitive_param(&name) {
                    MASK.to_string()
                } else {
                    v.to_string()
                };
                json!({ "name": name, "value": value })
            })
            .collect(),
        Err(_) => vec![],
    };
    let url = if redact {
        redact_url_query(&r.url)
    } else {
        r.url.clone()
    };
    let post_size = r.post_data.as_ref().map(|s| s.len() as i64).unwrap_or(0);
    let resp_size = r
        .encoded_data_length
        .or_else(|| {
            r.body_text
                .as_ref()
                .map(|b| b.len() as i64)
                .or_else(|| r.response_body_b64.as_ref().map(|b| b.len() as i64))
        })
        .unwrap_or(0);

    let mut content = json!({
        "size": resp_size,
        "mimeType": r.mime_type.clone().unwrap_or_else(|| "text/plain".to_string()),
    });
    if let Some(t) = &r.body_text {
        content["text"] = json!(if redact {
            mask_text_body(r.mime_type.as_deref().unwrap_or("text/plain"), t)
        } else {
            t.clone()
        });
    } else if let Some(b) = &r.response_body_b64 {
        content["text"] = json!(if redact { mask_b64_body(b) } else { b.clone() });
        content["encoding"] = json!("base64");
    }
    if r.body_truncated {
        content["_comment"] = json!("body truncated by max_body_bytes");
    }

    let http_version = har_http_version(r.protocol.as_deref());
    let mut entry = json!({
        "startedDateTime": r.ts,
        "time": r.duration_ms.unwrap_or(-1),
        "request": {
            "method": r.method,
            "url": url,
            "httpVersion": http_version,
            "headers": har_headers(&r.request_headers, redact),
            "queryString": query,
            "cookies": har_request_cookies(&r.request_headers, redact),
            "headersSize": -1,
            "bodySize": post_size,
        },
        "response": {
            "status": r.status.unwrap_or(0),
            "statusText": "",
            "httpVersion": http_version,
            "headers": har_headers(&r.response_headers, redact),
            "cookies": har_response_cookies(&r.response_headers, redact),
            "content": content,
            "redirectURL": "",
            "headersSize": -1,
            "bodySize": resp_size,
        },
        "cache": {},
        "timings": r.timings.clone().unwrap_or_else(|| {
            json!({ "blocked": -1, "dns": -1, "ssl": -1, "connect": -1, "send": -1, "wait": -1, "receive": -1 })
        }),
    });
    if let Some(pd) = &r.post_data {
        let mime = post_data_mime(r);
        let text = if redact {
            mask_post_body(mime, pd)
        } else {
            pd.clone()
        };
        entry["request"]["postData"] = json!({ "mimeType": mime, "text": text });
    }
    if let Some(tid) = &r.target_id {
        entry["_targetId"] = json!(tid);
    }
    // P2：重定向链（Chrome DevTools 的 _redirect* 扩展字段风格）。hop 记录本身
    // 也是一条 entry（_redirectOf 指向它的上一跳）。
    if let Some(prev) = &r.redirect_of {
        entry["_redirectOf"] = json!(prev);
    }
    if let Some(t) = &r.target_title {
        entry["_targetTitle"] = json!(t);
    }
    if let Some(e) = &r.error {
        entry["_error"] = json!(e);
    }
    if let Some(p) = &r.protocol {
        entry["_protocol"] = json!(p);
    }
    if let Some(ip) = &r.remote_ip {
        entry["_remoteIPAddress"] = json!(ip);
    }
    if let Some(tt) = r.ttfb_ms {
        entry["_ttfb"] = json!(tt);
    }
    entry["_type"] = json!(r.r#type);
    entry
}

// ======================= 多格式导出 =======================
//
// 一条命令覆盖四种出口，而不是给每种格式各开一个。动机：导出这件事真正会
// 出错的只有三处 —— 口径（导哪些）、脱敏（能不能外发）、体量（几百 MB 会不会
// 把内存撑爆）。所以这里把三者都做成显式参数，并且**流式写盘**：一次只持有
// 一条记录，缓冲区多大都不会变成一个大 String。

/// 导出选项。
///
/// 脱敏的默认值是「开」。**HAR 现在也听这个开关**：关掉导出的是明文凭据
/// （Cookie / Bearer / 密钥类参数都在），界面上有二次确认，只该用于对内留档。
/// 注意：采集期 `redact_sensitive` 遮掉的值无论这里怎么选都回不来 —— 原文
/// 从未进过缓冲区。
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct ExportOptions {
    /// 带上请求体 / 响应体。关掉就只剩元数据，文件小一两个数量级。
    #[serde(default = "export_default_true")]
    pub bodies: bool,
    /// 导出前脱敏。
    #[serde(default = "export_default_true")]
    pub redact: bool,
    /// `urls` 格式去重。
    #[serde(default)]
    pub dedupe: bool,
}

impl Default for ExportOptions {
    fn default() -> Self {
        Self {
            bodies: true,
            redact: true,
            dedupe: false,
        }
    }
}

fn export_default_true() -> bool {
    true
}

/// CSV 字段转义：值里出现 `,` `"` 或换行就整体加引号并翻倍内部引号
/// （RFC 4180 那一套）。Excel 打开是首要使用场景，别在这上面自作聪明。
fn csv_field(s: &str) -> String {
    if s.contains(',') || s.contains('"') || s.contains('\n') || s.contains('\r') {
        format!("\"{}\"", s.replace('"', "\"\""))
    } else {
        s.to_string()
    }
}

/// 把一条记录序列化成「脱敏后的 Value」，供 JSONL 出口使用。
fn record_to_redacted_value(r: &PacketRecord) -> Result<Value> {
    let mut v = serde_json::to_value(r)?;
    let mime = r.mime_type.clone().unwrap_or_else(|| "text/plain".to_string());
    v["url"] = json!(redact_url_query(&r.url));
    if let Some(obj) = v.as_object_mut() {
        if let Some(h) = obj.get("request_headers") {
            let rh = redact_headers(h);
            obj.insert("request_headers".into(), rh);
        }
        if let Some(h) = obj.get("response_headers") {
            let rh = redact_headers(h);
            obj.insert("response_headers".into(), rh);
        }
    }
    if let Some(pd) = &r.post_data {
        v["post_data"] = json!(mask_post_body(&mime, pd));
    }
    if let Some(t) = &r.body_text {
        v["body_text"] = json!(mask_text_body(&mime, t));
    }
    if let Some(b) = &r.response_body_b64 {
        v["response_body_b64"] = json!(mask_b64_body(b));
    }
    Ok(v)
}

/// 按格式 + 口径把抓包导出到 `path`。
///
/// - `format` ∈ {har, jsonl, csv, urls}
/// - `scope`  ∈ {all, filtered, selected}：
///     all      导出整个缓冲区（当前保留策略下的全量）
///     filtered 只导命中 `query` 的（与列表页同一套 `record_matches`）
///     selected 只导 `ids` 里的
///
/// 先写 `<path>.part` 再改名：中途失败（磁盘满 / 进程被杀）不会留下一个半截
/// 文件冒充「导出成功」。返回体带上实际条数和字节数 —— 界面拿它做提示，
/// 不猜。
pub fn export_to_file(
    profile_id: &str,
    path: &str,
    format: &str,
    scope: &str,
    query: Option<&PacketQuery>,
    ids: Option<&[String]>,
    options: &ExportOptions,
) -> Result<Value> {
    use std::io::Write;

    if path.trim().is_empty() {
        return Err(anyhow!("path must not be empty"));
    }
    validate_export(format, scope, query, ids)?;
    let id_set = export_id_set(ids);

    let target = std::path::PathBuf::from(path);
    if let Some(dir) = target.parent() {
        if !dir.as_os_str().is_empty() {
            std::fs::create_dir_all(dir)?;
        }
    }
    let part = std::path::PathBuf::from(format!("{path}.part"));
    let file = std::fs::File::create(&part)?;
    let mut w = std::io::BufWriter::with_capacity(256 * 1024, file);

    let mut exported: u64 = 0;
    let mut seen_urls: HashSet<String> = HashSet::new();

    {
        let st = STATE.lock().unwrap_or_else(|p| p.into_inner());
        let cap = st
            .captures
            .get(profile_id)
            .ok_or_else(|| anyhow!("no capture state for {profile_id}"))?;

        let keep = |r: &PacketRecord| export_keep(scope, query, id_set.as_ref(), r);

        match format {
            "har" => {
                write!(w, "{}", har_open_tag())?;
                let mut first = true;
                for rec in cap.store.iter() {
                    if !keep(rec) {
                        continue;
                    }
                    let mut entry = record_to_har_entry(rec, options.redact);
                    if !options.bodies {
                        // 只摘正文，保留 size / mimeType 这些元数据 —— 全删掉
                        // 这份 HAR 就没法用来对账了。
                        if let Some(o) = entry.get_mut("response").and_then(|v| v.get_mut("content")).and_then(|v| v.as_object_mut()) {
                            o.remove("text");
                            o.remove("encoding");
                        }
                        if let Some(o) = entry.get_mut("request").and_then(|v| v.get_mut("postData")).and_then(|v| v.as_object_mut()) {
                            o.remove("text");
                        }
                    }
                    if !first {
                        write!(w, ",")?;
                    }
                    first = false;
                    serde_json::to_writer(&mut w, &entry)?;
                    exported += 1;
                }
                writeln!(w, "]}}}}")?;
            }
            "jsonl" => {
                for rec in cap.store.iter() {
                    if !keep(rec) {
                        continue;
                    }
                    let mut v = if options.redact {
                        record_to_redacted_value(rec)?
                    } else {
                        serde_json::to_value(rec)?
                    };
                    if !options.bodies {
                        if let Some(o) = v.as_object_mut() {
                            o.remove("post_data");
                            o.remove("body_text");
                            o.remove("response_body_b64");
                        }
                    }
                    serde_json::to_writer(&mut w, &v)?;
                    w.write_all(b"\n")?;
                    exported += 1;
                }
            }
            "csv" => {
                w.write_all(CSV_HEADER.as_bytes())?;
                for rec in cap.store.iter() {
                    if !keep(rec) {
                        continue;
                    }
                    let line = csv_row(rec, options.redact);
                    w.write_all(line.as_bytes())?;
                    w.write_all(b"\n")?;
                    exported += 1;
                }
            }
            _ => {
                for rec in cap.store.iter() {
                    if !keep(rec) {
                        continue;
                    }
                    let url = if options.redact {
                        redact_url_query(&rec.url)
                    } else {
                        rec.url.clone()
                    };
                    if options.dedupe && !seen_urls.insert(url.clone()) {
                        continue;
                    }
                    w.write_all(url.as_bytes())?;
                    w.write_all(b"\n")?;
                    exported += 1;
                }
            }
        }
    }

    w.flush()?;
    let file = w.into_inner().map_err(|e| anyhow!("flush export: {e}"))?;
    let bytes_written = file.metadata()?.len();
    drop(file);
    std::fs::rename(&part, &target)
        .map_err(|e| anyhow!("rename {} -> {}: {e}", part.display(), target.display()))?;

    Ok(json!({
        "ok": true,
        "profile_id": profile_id,
        "path": path,
        "format": format,
        "scope": scope,
        "exported": exported,
        "bytes": bytes_written,
        "in_store": cap_len(profile_id),
    }))
}

/// 导出参数校验（`export_to_file` 与 `estimate_export` 共用一份，口径不会分叉）。
fn validate_export(
    format: &str,
    scope: &str,
    query: Option<&PacketQuery>,
    ids: Option<&[String]>,
) -> Result<()> {
    if !matches!(format, "har" | "jsonl" | "csv" | "urls") {
        return Err(anyhow!("format must be one of har|jsonl|csv|urls, got `{format}`"));
    }
    validate_scope(scope, query, ids)
}

/// 范围参数校验（与格式无关）。Cookie 导出复用同一套口径。
fn validate_scope(scope: &str, query: Option<&PacketQuery>, ids: Option<&[String]>) -> Result<()> {
    if !matches!(scope, "all" | "filtered" | "selected") {
        return Err(anyhow!("scope must be one of all|filtered|selected, got `{scope}`"));
    }
    if scope == "filtered" && query.is_none() {
        return Err(anyhow!("scope=filtered 需要带 query"));
    }
    if scope == "selected" && ids.map(|i| i.is_empty()).unwrap_or(true) {
        return Err(anyhow!("scope=selected 需要带 ids"));
    }
    Ok(())
}

/// 按导出口径收集「这批记录涉及的域名」（小写、去重、字典序）。
///
/// 给 Cookie 导出用：抓包记录本身不含 Cookie 库，能提供的只有「用户正在看
/// 哪几个站点」，真正的 Cookie 值要从该环境的 Cookies 库里取。父域不在这里
/// 展开 —— 匹配时用后缀规则，`a.b.example.com` 自动命中 `.example.com`。
pub fn scope_hosts(
    profile_id: &str,
    scope: &str,
    query: Option<&PacketQuery>,
    ids: Option<&[String]>,
) -> Result<Vec<String>> {
    validate_scope(scope, query, ids)?;
    let id_set = export_id_set(ids);
    let mut hosts: std::collections::BTreeSet<String> = std::collections::BTreeSet::new();
    let st = STATE.lock().unwrap_or_else(|p| p.into_inner());
    let cap = st
        .captures
        .get(profile_id)
        .ok_or_else(|| anyhow!("no capture state for {profile_id}"))?;
    for rec in cap.store.iter() {
        if !export_keep(scope, query, id_set.as_ref(), rec) {
            continue;
        }
        if let Some(h) = url::Url::parse(&rec.url)
            .ok()
            .and_then(|u| u.host_str().map(str::to_string))
        {
            let h = h.trim().trim_end_matches('.').to_ascii_lowercase();
            if !h.is_empty() {
                hosts.insert(h);
            }
        }
    }
    Ok(hosts.into_iter().collect())
}

fn export_id_set(ids: Option<&[String]>) -> Option<HashSet<&str>> {
    ids.map(|i| i.iter().map(|s| s.as_str()).collect())
}

/// 这条记录在给定口径下导不导。导出与预估共用。
fn export_keep(
    scope: &str,
    query: Option<&PacketQuery>,
    ids: Option<&HashSet<&str>>,
    r: &PacketRecord,
) -> bool {
    match scope {
        "all" => true,
        "filtered" => query.map(|q| record_matches(r, q)).unwrap_or(true),
        _ => ids.map(|s| s.contains(r.id.as_str())).unwrap_or(false),
    }
}

/// CSV 的一行（不含换行）。
fn csv_row(rec: &PacketRecord, redact: bool) -> String {
    let host = url::Url::parse(&rec.url)
        .ok()
        .and_then(|u| u.host_str().map(str::to_string))
        .unwrap_or_default();
    let url = if redact { redact_url_query(&rec.url) } else { rec.url.clone() };
    let req_bytes = rec.post_data.as_ref().map(|s| s.len()).unwrap_or(0);
    let resp_bytes = rec
        .encoded_data_length
        .map(|n| n.max(0) as usize)
        .unwrap_or_else(|| body_size(rec) as usize);
    let row = [
        rec.ts.clone(),
        rec.method.clone(),
        rec.status.map(|s| s.to_string()).unwrap_or_default(),
        rec.r#type.clone(),
        host,
        url,
        rec.mime_type.clone().unwrap_or_default(),
        req_bytes.to_string(),
        resp_bytes.to_string(),
        rec.duration_ms.map(|n| n.to_string()).unwrap_or_default(),
        rec.ttfb_ms.map(|n| n.to_string()).unwrap_or_default(),
        rec.protocol.clone().unwrap_or_default(),
        rec.remote_ip.clone().unwrap_or_default(),
        rec.error.clone().unwrap_or_default(),
        rec.target_title.clone().unwrap_or_default(),
    ];
    row.iter().map(|s| csv_field(s)).collect::<Vec<String>>().join(",")
}

const CSV_HEADER: &str = "ts,method,status,type,host,url,mime,req_bytes,resp_bytes,duration_ms,ttfb_ms,protocol,remote_ip,error,target_title\n";

/// 只数字节的 writer：预估时序列化照常走，但不产出任何东西。
struct CountingWriter(u64);

impl std::io::Write for CountingWriter {
    fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
        self.0 += buf.len() as u64;
        Ok(buf.len())
    }
    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

/// 一个字符串写成 JSON 字符串后的长度（含两侧引号）。转义规则同 serde_json：
/// `"` `\` 与几个常见控制字符占 2，其余控制字符占 6，非 ASCII 原样 UTF-8。
fn json_str_len(s: &str) -> usize {
    let mut n = 2;
    for c in s.chars() {
        n += match c {
            '"' | '\\' | '\n' | '\r' | '\t' | '\u{08}' | '\u{0c}' => 2,
            c if (c as u32) < 0x20 => 6,
            _ => c.len_utf8(),
        };
    }
    n
}

/// 预估时正文（响应体 + 请求体）不超过这个大小，就交给导出用的同一个脱敏 /
/// 压缩函数去算，字节数精确；更大的正文先摘掉、再按原长度补 —— JSON 解析 /
/// 序列化的开销不值得，而相对误差可以忽略。
const EXACT_BODY_LIMIT: usize = 256 * 1024;

/// 一条记录去掉正文三件套（响应体 / base64 体 / 请求体）之后的拷贝。其余字段
/// 照常 —— 不能 `r.clone()`，那会把正文整份拷一遍。
fn lite_clone(r: &PacketRecord) -> PacketRecord {
    PacketRecord {
        seq: r.seq,
        id: r.id.clone(),
        profile_id: r.profile_id.clone(),
        target_id: r.target_id.clone(),
        target_title: r.target_title.clone(),
        ts: r.ts.clone(),
        url: r.url.clone(),
        method: r.method.clone(),
        r#type: r.r#type.clone(),
        request_headers: r.request_headers.clone(),
        post_data: None,
        status: r.status,
        mime_type: r.mime_type.clone(),
        response_headers: r.response_headers.clone(),
        body_text: None,
        response_body_b64: None,
        body_truncated: r.body_truncated,
        error: r.error.clone(),
        error_kind: r.error_kind.clone(),
        encoded_data_length: r.encoded_data_length,
        cached: r.cached,
        duration_ms: r.duration_ms,
        ttfb_ms: r.ttfb_ms,
        timings: r.timings.clone(),
        protocol: r.protocol.clone(),
        remote_ip: r.remote_ip.clone(),
        remote_port: r.remote_port,
        ws_id: r.ws_id.clone(),
        redirect_of: r.redirect_of.clone(),
        initiator: r.initiator.clone(),
        cache_source: r.cache_source.clone(),
        pending: r.pending,
        body_missing: r.body_missing.clone(),
    }
}

/// 正文三件套的总字节数，以及是否按导出口径精确计算（见 [`EXACT_BODY_LIMIT`]）。
fn body_budget(r: &PacketRecord) -> (usize, bool) {
    let total = [&r.post_data, &r.body_text, &r.response_body_b64]
        .iter()
        .filter_map(|s| s.as_ref().map(|s| s.len()))
        .sum();
    (total, total <= EXACT_BODY_LIMIT)
}

/// 把真实正文装回那份拷贝（只在精确计算时用）。
fn keep_bodies(lite: &mut PacketRecord, r: &PacketRecord) {
    lite.post_data = r.post_data.clone();
    lite.body_text = r.body_text.clone();
    lite.response_body_b64 = r.response_body_b64.clone();
}

/// HAR 里一条 entry 的序列化长度。
///
/// 正文不大时与 `export_to_file` 写出的逐字节一致：记录交给同一个
/// `record_to_har_entry`（脱敏、JSON 压缩都算得准），不带正文的情形也照导出
/// 那样把 `text` / `encoding` 摘掉。正文太大时骨架照常组装、序列化一次，正文
/// 长度参与的三个数字字段（`content.size` / 两个 `bodySize`）按真实长度回填，
/// 正文本身按原长度补（近似）。
fn har_entry_len(r: &PacketRecord, bodies: bool, redact: bool) -> u64 {
    let (_, exact) = body_budget(r);
    let mut lite = lite_clone(r);
    if exact {
        keep_bodies(&mut lite, r);
    }
    let mut entry = record_to_har_entry(&lite, redact);
    let body_len = r
        .body_text
        .as_ref()
        .map(|b| b.len())
        .or_else(|| r.response_body_b64.as_ref().map(|b| b.len()))
        .unwrap_or(0) as i64;
    let resp_size = r.encoded_data_length.unwrap_or(body_len);
    entry["response"]["content"]["size"] = json!(resp_size);
    entry["response"]["bodySize"] = json!(resp_size);
    if let Some(pd) = &r.post_data {
        entry["request"]["bodySize"] = json!(pd.len() as i64);
    }
    if !bodies {
        // 和导出一样：只摘正文，size / mimeType 这些元数据留着。
        if let Some(o) = entry
            .pointer_mut("/response/content")
            .and_then(|v| v.as_object_mut())
        {
            o.remove("text");
            o.remove("encoding");
        }
        if let Some(o) = entry
            .pointer_mut("/request/postData")
            .and_then(|v| v.as_object_mut())
        {
            o.remove("text");
        }
    }
    let mut w = CountingWriter(0);
    let _ = serde_json::to_writer(&mut w, &entry);
    let mut n = w.0;
    if !exact {
        if bodies {
            if let Some(t) = r.body_text.as_deref() {
                n += 8 + json_str_len(t) as u64; // ,"text":"…"
            } else if let Some(b) = r.response_body_b64.as_deref() {
                n += 28 + json_str_len(b) as u64; // ,"text":"…","encoding":"base64"
            }
        }
        if let Some(pd) = r.post_data.as_deref() {
            let mime = json_str_len(post_data_mime(r)) as u64;
            // 带正文：,"postData":{"mimeType":"…","text":"…"}；不带正文只留 mimeType。
            n += if bodies { 33 + mime + json_str_len(pd) as u64 } else { 25 + mime };
        }
    }
    n
}

/// JSONL 里一行的长度（含换行）。脱敏时和导出走同一个 `record_to_redacted_value`
/// （URL / 头 / 请求体的脱敏、JSON 正文的压缩都算得准）；不带正文时照导出那样
/// 把三个键整个删掉。正文太大时先摘掉算骨架，再按原长度补（近似）。
fn jsonl_len(r: &PacketRecord, redact: bool, bodies: bool) -> u64 {
    let (_, exact) = body_budget(r);
    let mut probe = lite_clone(r);
    if exact {
        keep_bodies(&mut probe, r);
    }
    let v = if redact {
        record_to_redacted_value(&probe).unwrap_or(Value::Null)
    } else {
        serde_json::to_value(&probe).unwrap_or(Value::Null)
    };
    let mut v = v;
    if !bodies {
        if let Some(o) = v.as_object_mut() {
            o.remove("post_data");
            o.remove("body_text");
            o.remove("response_body_b64");
        }
    }
    let mut w = CountingWriter(0);
    let _ = serde_json::to_writer(&mut w, &v);
    let mut n = w.0 + 1;
    if !exact && bodies {
        // 摘掉的正文按原长度补回去：它们在骨架里是 `null`（4 个字符）。
        for text in [&r.post_data, &r.body_text, &r.response_body_b64].into_iter().flatten() {
            n += json_str_len(text) as u64 - 4;
        }
    }
    n
}

/// 导出前的体量预估。口径（导哪些记录）与序列化方式和 `export_to_file` 完全
/// 一致，只是不落盘。
///
/// 为什么不让前端自己估：以前界面上的「约 N MB」拿**线上传输字节**
/// （压缩后的 `encoded_data_length`）乘个系数，而导出写出来的是**解压后的正文**
/// —— 文本类资源压缩比 5-15 倍很常见，加上 JSON 转义，估 29 MB 实际写出
/// 402 MB。`bytes_no_bodies` 是同一口径关掉正文后的体积，给用户取舍用。
pub fn estimate_export(
    profile_id: &str,
    format: &str,
    scope: &str,
    query: Option<&PacketQuery>,
    ids: Option<&[String]>,
    options: &ExportOptions,
) -> Result<Value> {
    let (count, bytes) = estimate_bytes(profile_id, format, scope, query, ids, options)?;
    // 「不带正文」是同一组选项只把正文关掉之后的大小 —— 和导出走同一个函数，
    // 不会出现开关关了、数字却还是带正文的那种。
    let no_bodies = ExportOptions { bodies: false, ..options.clone() };
    let (_, bytes_no_bodies) = estimate_bytes(profile_id, format, scope, query, ids, &no_bodies)?;
    Ok(json!({
        "ok": true,
        "count": count,
        "bytes": bytes,
        "bytes_no_bodies": bytes_no_bodies,
    }))
}

/// 按给定选项，这份导出会有多少条、多少字节。口径（导哪些）与序列化方式和
/// `export_to_file` 一致，只是不落盘。
fn estimate_bytes(
    profile_id: &str,
    format: &str,
    scope: &str,
    query: Option<&PacketQuery>,
    ids: Option<&[String]>,
    options: &ExportOptions,
) -> Result<(u64, u64)> {
    validate_export(format, scope, query, ids)?;
    let id_set = export_id_set(ids);
    let mut count = 0u64;
    let mut bytes = 0u64;
    let mut seen_urls: HashSet<String> = HashSet::new();
    {
        let st = STATE.lock().unwrap_or_else(|p| p.into_inner());
        let cap = st
            .captures
            .get(profile_id)
            .ok_or_else(|| anyhow!("no capture state for {profile_id}"))?;
        for rec in cap.store.iter() {
            if !export_keep(scope, query, id_set.as_ref(), rec) {
                continue;
            }
            if format == "urls" && options.dedupe {
                let url = if options.redact { redact_url_query(&rec.url) } else { rec.url.clone() };
                if !seen_urls.insert(url) {
                    continue;
                }
            }
            bytes += match format {
                "har" => har_entry_len(rec, options.bodies, options.redact),
                "jsonl" => jsonl_len(rec, options.redact, options.bodies),
                "csv" => csv_row(rec, options.redact).len() as u64 + 1,
                _ => {
                    let url = if options.redact { redact_url_query(&rec.url) } else { rec.url.clone() };
                    url.len() as u64 + 1
                }
            };
            count += 1;
        }
    }
    if format == "csv" {
        bytes += CSV_HEADER.len() as u64;
    } else if format == "har" {
        // 开头标签 + 条目间的逗号 + 结尾的 `]}}` 和换行。
        bytes += har_open_tag().len() as u64 + count.saturating_sub(1) + 4;
    }
    Ok((count, bytes))
}

/// 缓冲区里当前有多少条（用于「导出 N / 共 M」的提示）。
fn cap_len(profile_id: &str) -> u64 {
    STATE
        .lock()
        .unwrap_or_else(|p| p.into_inner())
        .captures
        .get(profile_id)
        .map(|c| c.store.len() as u64)
        .unwrap_or(0)
}

// ---- URL glob matching (same semantics as fetch_intercept::url_match) ----

fn url_match(pattern: &str, url: &str) -> bool {
    if pattern.is_empty() || pattern == "*" {
        return true;
    }
    if !pattern.contains('*') {
        return url.contains(pattern);
    }
    wildcard_match(pattern, url)
}

fn wildcard_match(pattern: &str, url: &str) -> bool {
    let parts: Vec<&str> = pattern.split('*').collect();
    let mut pos = 0usize;
    for (i, part) in parts.iter().enumerate() {
        if part.is_empty() {
            continue;
        }
        let Some(idx) = url[pos..].find(*part) else { return false };
        if i == 0 && idx != 0 {
            return false;
        }
        pos += idx + part.len();
    }
    if let Some(last) = parts.last() {
        if !last.is_empty() && pos != url.len() {
            return false;
        }
    }
    true
}
