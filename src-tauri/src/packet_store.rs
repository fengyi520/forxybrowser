//! packet_store.rs — 抓包记录的进程内主存储与索引（P0 数据面）.
//!
//! 主存储是 `BTreeMap<seq, PacketRecord>`：`seq` 是每个 profile 单调递增的
//! 稳定主键，既给出「按到达顺序」的天然排序，也让索引可以只存 seq —— 旧实现
//! 用 `VecDeque`，`pop_front` 之后任何基于下标的索引都会立刻失效。
//!
//! **索引不漂移的唯一保证**：`records` 与 `index` 都是私有字段，只能经由
//! [`PacketStore`] 的方法一起更新（`insert` / `remove_seq` / `clear` /
//! `replace_all`）。不要给外部留任何直接改 `records` 的口子。
//!
//! 查询分两段：「候选集」由索引给出，最终判定由调用方传入的 `matches` 谓词
//! 完成。索引只负责缩小到一个**必然包含全部真实命中**的超集，所以它永远不
//! 会改变查询语义——最坏情况只是退化成全扫。`QueryOutcome::scanned` 记录实际
//! 做过谓词判定的记录数，测试用它断言「索引生效」，而不是断言耗时（耗时会
//! flaky）。

use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::io::{BufWriter, Write};
use std::path::Path;
use std::time::Instant;

use serde::{Deserialize, Serialize};
use serde_json::Value;

// ======================= 数据模型 =======================

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct PacketRecord {
    /// CDP requestId (unique per attach session).
    pub id: String,
    /// 进程内单调递增序号，主存储与索引的稳定主键。旧 JSONL 无此字段：
    /// `serde(default)` 让它读成 0，装载时由 [`PacketStore`] 重新发号。
    #[serde(default)]
    pub seq: u64,
    pub profile_id: String,
    /// CDP targetId of the window/tab this request came from.
    pub target_id: Option<String>,
    /// Page title snapshot at attach time (window/tab distinguisher).
    pub target_title: Option<String>,
    /// RFC3339 UTC timestamp (Network.wallTime when available).
    pub ts: String,
    pub url: String,
    pub method: String,
    #[serde(rename = "type")]
    pub r#type: String,
    pub request_headers: Value,
    pub post_data: Option<String>,
    pub status: Option<u16>,
    pub mime_type: Option<String>,
    pub response_headers: Value,
    /// Response body when base64Encoded was false (text payloads).
    pub body_text: Option<String>,
    /// Response body as base64 when base64Encoded was true (binary payloads).
    pub response_body_b64: Option<String>,
    /// True when the stored body was truncated by max_body_bytes.
    pub body_truncated: bool,
    /// loadingFailed errorText / blockedReason.
    pub error: Option<String>,
    /// 失败原因的**结构化分类**（见 `packet_capture::error_kind`）：
    /// `dns` / `tls` / `timeout` / `blocked` / `refused` / `reset` / `connection`
    /// / `protocol` / `unknown`。
    ///
    /// `error` 字段是 Chromium 的原始 `net::ERR_*` 字符串，对排查注册失败
    /// 不够用 —— "ERR_NAME_NOT_RESOLVED" 和 "ERR_CONNECTION_REFUSED" 要
    /// 采取的行动完全不同（前者是 DNS/hosts 问题，后者是被拒连）。这个字段
    /// 把归类结果落库，前端按类别给可读说明。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error_kind: Option<String>,
    /// Network.loadingFinished encodedDataLength (not always present).
    pub encoded_data_length: Option<i64>,
    /// 命中缓存（公共缓存 X-Forxy-Cache: HIT，或 Chromium 磁盘/内存缓存）。
    /// 未走真实网络；聚合时不计入网络流量。旧 JSONL 无此字段 → false。
    #[serde(default)]
    pub cached: bool,
    /// Wall-clock duration in ms: loadingFinished/loadingFailed timestamp
    /// minus requestWillBeSent timestamp. None when CDP timestamps are
    /// missing (older persisted JSONL lines).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub duration_ms: Option<i64>,
    /// Time to first byte in ms (responseReceived - requestWillBeSent).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub ttfb_ms: Option<i64>,
    /// HAR-shaped phase breakdown (blocked/dns/connect/ssl/send/wait/receive)
    /// derived from the CDP ResourceTiming on `Network.responseReceived`.
    /// Only present when Chromium actually reported timing for the request.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub timings: Option<Value>,
    /// Protocol as reported by Chromium ("http/1.1", "h2", "h3", ...).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub protocol: Option<String>,
    /// Remote IP address / port of the socket that served the response.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub remote_ip: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub remote_port: Option<i64>,
    /// P2：WebSocket / SSE 记录的连接 id（= CDP requestId，与 `WsFrame::ws_id`
    /// 同一套命名空间）—— 帧与握手记录据此精确归属，前端不再按 URL 猜。
    /// 旧 JSONL / HAR 导入没有这个字段 → `None`。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ws_id: Option<String>,
    /// P2：重定向链。该记录的**上一跳**记录 id（hop 记录形如 `"{id}#r{n}"`，
    /// 首跳为 `None`）。链可以倒着 `get()` 回溯；逐出时链会断（记录是环形缓冲，
    /// 这是语义的一部分，不做补偿）。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub redirect_of: Option<String>,
    /// 请求是谁发起的（CDP `Network.requestWillBeSent.initiator`）。
    ///
    /// 回答的是「这个请求为什么会出现」——风控排查上报源时，光有 URL 判不出
    /// 是页面业务发的还是第三方 SDK 发的。只保留裁剪后的形态：
    /// `{ "type": "script"|"parser"|..., "url": ..., "stack": ["fn@file:line:col", ...] }`，
    /// 栈最多 5 帧（CDP 原始栈能到几十帧，全存下来会吃掉半个缓冲预算）。
    /// 旧 JSONL / HAR 导入没有 → `None`。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub initiator: Option<Value>,
    /// 缓存命中来源。与 `cached` 的关系：`cached` 是「有没有走真实网络」的
    /// 布尔口径（聚合用它分流量），`cache_source` 是「走的哪一层缓存」的
    /// 归因口径（排查用它定位）。两者同源、一起写，不互相推导。
    ///
    /// 取值：`public-cache`（公共缓存 X-Forxy-Cache: HIT）、`disk`、
    /// `memory`、`revalidated`（304，走了网络但没传体）。`None` = 未命中。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cache_source: Option<String>,
    /// 请求还在进行中（已发出、还没收尾）。请求一发出就先落一条进行中的记录，
    /// 收尾时原地更新 —— 以前记录只在收尾时才出现，长连接（SSE / 下载 / 长轮询）
    /// 进行中在列表里是看不见的。进行中的记录只存在于内存，不落盘。
    #[serde(default, skip_serializing_if = "is_false")]
    pub pending: bool,
    /// 响应体没能取回的原因（被浏览器淘汰 / 流式响应 / 超出缓冲）。**不是错误**：
    /// 请求本身是成功的。以前写进 `error`，错误数、`status:error` 筛选和异常扫描
    /// 都会把它算成失败。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub body_missing: Option<String>,
}

fn is_false(b: &bool) -> bool {
    !*b
}

/// One row in the capture list (no body payload). Deliberately without `seq`:
/// the front-end contract must not change in P0.
#[derive(Clone, Debug, Serialize)]
pub struct PacketSummary {
    pub id: String,
    pub ts: String,
    pub url: String,
    pub method: String,
    #[serde(rename = "type")]
    pub r#type: String,
    pub status: Option<u16>,
    pub mime_type: Option<String>,
    pub error: Option<String>,
    /// 失败原因分类（见 `PacketRecord::error_kind`）。列表里直接显示类别，
    /// 不用前端再对 `net::ERR_*` 字符串做一遍匹配。
    #[serde(skip_serializing_if = "Option::is_none")]
    pub error_kind: Option<String>,
    pub target_id: Option<String>,
    pub target_title: Option<String>,
    pub has_body: bool,
    pub body_bytes: usize,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub duration_ms: Option<i64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub protocol: Option<String>,
    /// P2：WebSocket / SSE 记录的连接 id（见 `PacketRecord::ws_id`）。有它，
    /// 帧面板就能走 `by_ws_id` 索引精确归属，而不是按 URL 通配匹配。
    #[serde(skip_serializing_if = "Option::is_none")]
    pub ws_id: Option<String>,
    /// 请求还在进行中：已发出、还没收尾（没有状态码也没有错误）。
    #[serde(skip_serializing_if = "is_false")]
    pub pending: bool,
}

/// Split terms without losing quoted phrases. Quotes only open at the start of
/// a token or immediately after a colon; apostrophes in words stay literal.
/// Keep delimiters until each field value is decoded.
fn search_tokens(input: &str) -> Vec<&str> {
    let mut tokens = Vec::new();
    let mut start = None;
    let mut quote = None;
    let mut escaped = false;
    let mut previous = None;
    for (i, c) in input.char_indices() {
        if let Some(delimiter) = quote {
            if escaped {
                escaped = false;
            } else if c == '\\' {
                escaped = true;
            } else if c == delimiter {
                quote = None;
            }
        } else if c.is_whitespace() {
            if let Some(begin) = start.take() {
                tokens.push(&input[begin..i]);
            }
        } else {
            if (c == '"' || c == '\'') && (start.is_none() || previous == Some(':')) {
                quote = Some(c);
            }
            start.get_or_insert(i);
        }
        previous = Some(c);
    }
    if let Some(begin) = start {
        tokens.push(&input[begin..]);
    }
    tokens
}

/// Remove phrase delimiters and unescape only the active quote and backslash.
/// Other backslashes (for example in paths) remain literal.
fn search_term(raw: &str) -> String {
    let mut out = String::new();
    let mut quote = None;
    let mut previous = None;
    let mut chars = raw.chars().peekable();
    while let Some(c) = chars.next() {
        if let Some(delimiter) = quote {
            if c == '\\' && chars.peek().is_some_and(|next| *next == delimiter || *next == '\\') {
                out.push(chars.next().unwrap());
            } else if c == delimiter {
                quote = None;
            } else {
                out.push(c);
            }
        } else if (c == '"' || c == '\'') && (previous.is_none() || previous == Some(':')) {
            quote = Some(c);
        } else {
            out.push(c);
        }
        previous = Some(c);
    }
    out
}

/// Parse a finite nonnegative decimal with an explicitly supported unit.
fn search_quantity(v: &str, units: &[(&str, f64)], upper: f64) -> Option<f64> {
    let split = v.find(|c: char| !c.is_ascii_digit() && c != '.').unwrap_or(v.len());
    let (number, unit) = v.split_at(split);
    let unit = unit.trim_start();
    if number.is_empty() || number.ends_with('.') || number.bytes().filter(|c| *c == b'.').count() > 1 {
        return None;
    }
    let n = number.parse::<f64>().ok()?;
    let mult = units.iter().find(|(name, _)| unit.eq_ignore_ascii_case(name))?.1;
    let value = (n * mult).round();
    // Match the frontend's Number.isSafeInteger bound before integer conversion.
    (n.is_finite() && n >= 0.0 && value.is_finite() && value < upper.min(9007199254740992.0)).then_some(value)
}

fn valid_search_status(s: &str) -> bool {
    if s == "error" || (s.len() == 3 && s.ends_with("xx") && (b'1'..=b'5').contains(&s.as_bytes()[0])) {
        return true;
    }
    let number = s.strip_prefix(">=").or_else(|| s.strip_prefix('<')).unwrap_or(s);
    number.len() == 3 && number.bytes().all(|c| c.is_ascii_digit())
        && number.parse::<u16>().is_ok_and(|n| (100..=599).contains(&n))
}

/// Console syntax shared with the frontend: type is resource kind, mime is
/// MIME, body/request/response/header target only their corresponding fields.
/// Unrecognized or invalid conditions remain full-text terms (AND).
pub fn parse_console_query(input: &str, limit: Option<usize>) -> PacketQuery {
    let mut q = PacketQuery { limit, ..Default::default() };
    let mut terms = Vec::new();
    for raw in search_tokens(input) {
        let (key, val) = match raw.split_once(':') {
            Some((k, v)) if !v.is_empty() && k.chars().all(|c| c.is_ascii_alphabetic() || c == '-') => {
                (k.to_ascii_lowercase(), search_term(v).trim().to_string())
            }
            _ => {
                terms.push(search_term(raw).to_lowercase());
                continue;
            }
        };
        if val.is_empty() {
            terms.push(search_term(raw).to_lowercase());
            continue;
        }
        match key.as_str() {
            "status" if valid_search_status(&val.to_ascii_lowercase()) => q.status = Some(val.to_ascii_lowercase()),
            "url" => q.url = Some(val),
            "domain" | "host" => q.domain = Some(val),
            "method" if val.bytes().all(|c| c.is_ascii_alphabetic()) => q.method = Some(val.to_ascii_uppercase()),
            "type" => q.kind = Some(val),
            "mime" => q.mime = Some(val),
            "body" => q.body = Some(val),
            "request" | "req" => q.request_body = Some(val),
            "response" | "res" => q.response_body = Some(val),
            "header" | "headers" => q.header = Some(val),
            "larger-than" => match search_quantity(&val, &[("", 1.0), ("b", 1.0), ("k", 1024.0), ("kb", 1024.0), ("m", 1048576.0), ("mb", 1048576.0)], usize::MAX as f64) {
                Some(n) => q.min_size = Some(n as usize),
                None => terms.push(search_term(raw).to_lowercase()),
            },
            "slower-than" => match search_quantity(&val, &[("", 1.0), ("ms", 1.0), ("s", 1000.0)], i64::MAX as f64) {
                Some(n) => q.slower_than = Some(n as i64),
                None => terms.push(search_term(raw).to_lowercase()),
            },
            _ => terms.push(search_term(raw).to_lowercase()),
        }
    }
    if !terms.is_empty() {
        q.q = Some(terms.join(" "));
    }
    q
}

#[derive(Clone, Debug, Default, Deserialize, Serialize)]
pub struct PacketQuery {
    pub limit: Option<usize>,
    pub url: Option<String>,
    /// Exact status ("404"), class ("4xx"), or "error" (>=400 or failed).
    pub status: Option<String>,
    pub method: Option<String>,
    #[serde(rename = "type")]
    pub kind: Option<String>,
    /// Full-text over URL, request/response headers, request and response
    /// bodies. Whitespace-separated terms must all match (AND).
    pub q: Option<String>,
    /// Case-insensitive substring of either request or response text body.
    pub body: Option<String>,
    /// Case-insensitive substring of request post_data only.
    pub request_body: Option<String>,
    /// Case-insensitive substring of response body_text only.
    pub response_body: Option<String>,
    /// Case-insensitive substring of request or response header names/values.
    pub header: Option<String>,
    /// Host only, e.g. "api.example.com". Substring match, so it is **not**
    /// indexable (see `PacketStore::candidate_seqs`).
    pub domain: Option<String>,
    /// Substring of the MIME type, e.g. "json".
    pub mime: Option<String>,
    /// Minimum response body size in bytes.
    pub min_size: Option<usize>,
    /// Minimum duration in ms.
    pub slower_than: Option<i64>,
    /// 分页游标：**只取 `seq < before_seq` 的记录**（P1-γ）。
    ///
    /// 语义就是「上一页最旧那一条的 seq」，客户端把它原样回传即可翻到更早的
    /// 一页。不用 offset：`seq` 是单调主键，逐出只会从最旧端发生，所以按
    /// `seq` 往下翻永远不会因为新包到达而错位或漏条——offset 在同一个场景下
    /// 会既重复又漏。缺省 = 从最新一条开始（第一页）。
    pub before_seq: Option<u64>,
}

// ======================= 内存预算 =======================

/// 逐出阈值。`PacketCaptureConfig::buffer_size`（UI「缓冲上限」）仍然是唯一口径：
/// `> 0` → `max_records` 就等于它；`== 0` → [`MemoryBudget::UNLIMITED`]，一条不逐。
/// 这个结构存在的意义是「把逐出决策集中到一处、可单测」，而不是偷偷加一层上限。
///
/// 帧（`FrameStore`）不在这里：它的上限按**条数**独立给（`FrameStore::cap`），
/// 由同一个 `buffer_size` 派生出比例值，混进这个结构只会让两个语义纠缠。
#[derive(Clone, Copy, Debug, Serialize, Deserialize)]
pub struct MemoryBudget {
    /// 记录的硬上限。
    pub max_records: usize,
    /// body / post_data / headers 的粗略总字节上限。
    pub max_total_bytes: usize,
}

impl MemoryBudget {
    /// 不限制。对齐 `buffer_size == 0`（UI「缓冲上限」选「不限制」）的历史语义：
    /// 用户显式选择不限制时，不能让预算把记录悄悄逐掉 —— 静默丢数据比占内存更糟。
    pub const UNLIMITED: Self = Self {
        max_records: usize::MAX,
        max_total_bytes: usize::MAX,
    };
}

impl Default for MemoryBudget {
    fn default() -> Self {
        Self {
            max_records: 20_000,
            max_total_bytes: 64 << 20, // 64 MiB
        }
    }
}

/// 单条记录的内存占用估算。不做精确计量：只要与真实占用同量级、且**单调**
/// 地跟着 body 增长即可（逐出决策看的是相对大小）。
pub fn record_cost(r: &PacketRecord) -> usize {
    const BASE: usize = 192;
    BASE + r.url.len()
        + r.post_data.as_deref().map_or(0, str::len)
        + r.body_text.as_deref().map_or(0, str::len)
        + r.response_body_b64.as_deref().map_or(0, str::len)
        + headers_cost(&r.request_headers)
        + headers_cost(&r.response_headers)
}

fn headers_cost(h: &Value) -> usize {
    match h {
        Value::Object(m) => m
            .iter()
            .map(|(k, v)| k.len() + v.as_str().map_or(16, str::len))
            .sum(),
        Value::Array(a) => a.len() * 24,
        _ => 0,
    }
}

// ======================= 索引 =======================

/// 索引与主存储必须同步更新。字段私有 + 只经 `PacketStore` 方法访问是唯一保证。
#[derive(Default)]
struct PacketIndex {
    /// id → seq。消灭 `get(id)` 的线性查找。
    by_id: HashMap<String, u64>,
    /// 0..=4 = status 的 1xx..5xx；5 = 失败桶（`error.is_some()`）；6 = 越界
    /// 状态码（`<100` / `>=600`）。一条记录可以同时落在 status 桶与失败桶里
    /// （500 + error 是两个桶）。
    by_status_class: [BTreeSet<u64>; 7],
    /// 大写归一后的 method → seq 集合。
    by_method: HashMap<String, BTreeSet<u64>>,
    /// 小写归一后的 CDP resource type → seq 集合。
    by_kind: HashMap<String, BTreeSet<u64>>,
}

/// 状态码桶下标（`PacketIndex::by_status_class` 的 7 个桶）。
///
/// `0..=4` = 1xx..5xx，`5` = 请求失败（`error.is_some()`），`6` = 越界状态码。
///
/// 越界状态码（`<100` 或 `>=600`）必须单独成桶：理论上限是 599，但 HAR 导入与
/// CDP 异常都可能给出 0 或 6xx，而 `(c / 100) as usize - 1` 在 `c >= 600` 时会
/// 算出 5 以上、直接把 `[BTreeSet; N]` 越界 panic 掉。
fn status_class(c: u16) -> usize {
    match c / 100 {
        1..=5 => c as usize / 100 - 1,
        _ => 6,
    }
}

fn index_insert(idx: &mut PacketIndex, seq: u64, r: &PacketRecord) {
    if !r.id.is_empty() {
        idx.by_id.insert(r.id.clone(), seq);
    }
    if let Some(c) = r.status {
        idx.by_status_class[status_class(c)].insert(seq);
    }
    if r.error.is_some() {
        idx.by_status_class[5].insert(seq);
    }
    let m = r.method.trim().to_uppercase();
    if !m.is_empty() {
        idx.by_method.entry(m).or_default().insert(seq);
    }
    let k = r.r#type.trim().to_lowercase();
    if !k.is_empty() {
        idx.by_kind.entry(k).or_default().insert(seq);
    }
}

fn index_remove(idx: &mut PacketIndex, seq: u64, r: &PacketRecord) {
    if !r.id.is_empty() {
        // 只在仍指向本 seq 时删除：同 id 被重新插入（HAR 导入）不会误删新条目。
        if idx.by_id.get(&r.id).copied() == Some(seq) {
            idx.by_id.remove(&r.id);
        }
    }
    if let Some(c) = r.status {
        idx.by_status_class[status_class(c)].remove(&seq);
    }
    if r.error.is_some() {
        idx.by_status_class[5].remove(&seq);
    }
    let m = r.method.trim().to_uppercase();
    let empty = match idx.by_method.get_mut(&m) {
        Some(set) => {
            set.remove(&seq);
            set.is_empty()
        }
        None => false,
    };
    if empty {
        idx.by_method.remove(&m);
    }
    let k = r.r#type.trim().to_lowercase();
    let empty = match idx.by_kind.get_mut(&k) {
        Some(set) => {
            set.remove(&seq);
            set.is_empty()
        }
        None => false,
    };
    if empty {
        idx.by_kind.remove(&k);
    }
}

// ======================= 查询结果 =======================

/// `scanned` = 实际做过谓词判定的记录数。索引生效时它应远小于 `len()`；
/// 这是「索引是否真的用上」的确定性证据（比断言耗时稳）。
///
/// 后三个字段是 P1-γ 的分页契约（见 [`PacketQuery::before_seq`]）。**刻意不提供
/// `total`**：算总数必须扫完整个候选集，会把 P0 的提前终止彻底作废；客户端的
/// 「还有没有更多」由 `has_more` 回答，「已经翻了多少」由客户端自己累加。
pub struct QueryOutcome<'a> {
    pub rows: Vec<&'a PacketRecord>,
    pub scanned: usize,
    /// 更早的一页还有命中。实现是 `limit + 1` 探测法：多取一条就知道，
    /// 代价是最多多跑一次谓词。`limit` 缺省（不限条数）时恒为 `false`。
    pub has_more: bool,
    /// 下一页游标 = 本页最旧一条的 `seq`。**只在 `has_more == true` 时给出**，
    /// 所以 `next_cursor.is_some()` 恒等于 `has_more`：本页为空、或已经翻到底，
    /// 都是 `None`。这样客户端就算只判断 `if let Some(c) = next_cursor` 也不会
    /// 死循环。
    pub next_cursor: Option<u64>,
    /// 游标失效：`before_seq` 指向的那条记录已被逐出（或已被 `clear`）。
    /// 此时 `rows` 必为空，客户端该提示「更早的记录已被内存预算逐出」并重置到
    /// 第一页 —— 而不是把它当成「没有更多了」。
    pub stale: bool,
}

// ======================= 主存储 =======================

pub struct PacketStore {
    next_seq: u64,
    records: BTreeMap<u64, PacketRecord>,
    index: PacketIndex,
    budget: MemoryBudget,
    bytes: usize,
    evicted: u64,
    /// P5：累计进入过 store 的记录数（含后来被逐出的）—— `len + evicted` 的
    /// 独立来源，观测"这条链路一共处理了多少"。
    inserted: u64,
}

impl Default for PacketStore {
    fn default() -> Self {
        Self::new()
    }
}

impl PacketStore {
    pub fn new() -> Self {
        Self::with_budget(MemoryBudget::default())
    }

    pub fn with_budget(budget: MemoryBudget) -> Self {
        Self {
            next_seq: 0,
            records: BTreeMap::new(),
            index: PacketIndex::default(),
            budget,
            bytes: 0,
            evicted: 0,
            inserted: 0,
        }
    }

    pub fn len(&self) -> usize {
        self.records.len()
    }

    pub fn is_empty(&self) -> bool {
        self.records.is_empty()
    }

    /// 当前估算占用（字节）。
    pub fn bytes(&self) -> usize {
        self.bytes
    }

    /// 累计被预算逐出的条数（P5 可观测性会消费它）。
    pub fn evicted(&self) -> u64 {
        self.evicted
    }

    /// P5：累计插入的条数（含后来被逐出的）。
    pub fn inserted(&self) -> u64 {
        self.inserted
    }

    pub fn next_seq(&self) -> u64 {
        self.next_seq
    }

    /// 缓冲里最旧的 `seq`（`None` = 空）。逐出只会从最旧端发生，所以
    /// 「游标 < 最旧」等价于「游标指向的那条已经被逐出」——`stale` 的判定依据。
    pub fn oldest_seq(&self) -> Option<u64> {
        self.records.keys().next().copied()
    }

    pub fn budget(&self) -> MemoryBudget {
        self.budget
    }

    /// 插入一条记录：**统一发号**（忽略传入的 `seq`）、写主存储、更新索引，
    /// 最后按预算逐出。返回本次逐出的条数。
    pub fn insert(&mut self, mut rec: PacketRecord) -> usize {
        self.next_seq += 1;
        rec.seq = self.next_seq;
        self.inserted += 1;
        let seq = rec.seq;
        self.bytes += record_cost(&rec);
        index_insert(&mut self.index, seq, &rec);
        self.records.insert(seq, rec);
        self.evict_to_budget()
    }

    /// 按 id 取（O(1)：索引给出 seq，再 BTreeMap 查）。
    pub fn get(&self, id: &str) -> Option<&PacketRecord> {
        let seq = *self.index.by_id.get(id)?;
        self.records.get(&seq)
    }

    /// 原地替换一条已有记录（同 id、同 seq）：进行中的请求收尾时用。索引按新内容
    /// 重建一遍，占用按新旧差额调整。id 不存在时返回 `false`，由调用方决定是否新插。
    pub fn replace(&mut self, rec: PacketRecord) -> bool {
        let Some(seq) = self.index.by_id.get(&rec.id).copied() else {
            return false;
        };
        let Some(old_cost) = self.records.get(&seq).map(record_cost) else {
            return false;
        };
        let (records, index) = (&self.records, &mut self.index);
        if let Some(old) = records.get(&seq) {
            index_remove(index, seq, old);
        }
        self.bytes = self.bytes.saturating_sub(old_cost) + record_cost(&rec);
        let mut rec = rec;
        rec.seq = seq;
        index_insert(&mut self.index, seq, &rec);
        self.records.insert(seq, rec);
        self.evict_to_budget();
        true
    }

    /// 把缓冲区里所有还标着「进行中」的记录收尾。worker 换了一条连接之后，
    /// 旧连接上没收尾的请求再也对不上了 —— 留着「进行中」就是永远转圈。
    /// 返回收掉了几条。
    ///
    /// 已经拿到响应头的按「成功、正文没保留」收：服务端回过话，不算失败 ——
    /// 和采集 worker 里 `loadingFailed(ERR_ABORTED)` 的口径一致。
    pub fn abort_pending(&mut self, error: &str) -> usize {
        let ids: Vec<String> = self
            .records
            .values()
            .filter(|r| r.pending)
            .map(|r| r.id.clone())
            .collect();
        for id in &ids {
            if let Some(mut rec) = self.get(id).cloned() {
                rec.pending = false;
                if rec.status.is_some() {
                    rec.body_missing =
                        Some("采集器重连之前响应没有收尾，浏览器没有保留正文".to_string());
                } else {
                    rec.error = Some(error.to_string());
                }
                self.replace(rec);
            }
        }
        ids.len()
    }

    pub fn get_seq(&self, seq: u64) -> Option<&PacketRecord> {
        self.records.get(&seq)
    }

    /// 按到达顺序正序迭代（最旧在前）。
    pub fn iter(&self) -> impl Iterator<Item = &PacketRecord> + '_ {
        self.records.values()
    }

    /// 按到达顺序倒序迭代（最新在前）——列表展示用的方向。
    pub fn iter_rev(&self) -> impl DoubleEndedIterator<Item = &PacketRecord> + '_ {
        self.records.values().rev()
    }

    /// 结构化查询：索引选候选集 → seq 降序（可带 `before_seq` 游标）→ `matches`
    /// 兜底 → 凑够 limit 即停。
    ///
    /// `matches` 由调用方传入（`packet_capture::record_matches`），因此本模块
    /// 不含任何 HTTP 语义，只负责「缩小范围 + 提前终止」。
    ///
    /// 游标只是把遍历**起点**从「最新」挪到「`before_seq` 之前」，所以：
    /// 候选集仍然是超集，索引语义不变；`scanned` 也只跟本页有关。
    pub fn query<F>(&self, q: &PacketQuery, matches: F) -> QueryOutcome<'_>
    where
        F: Fn(&PacketRecord) -> bool,
    {
        let limit = q.limit.unwrap_or(usize::MAX);
        let mut out: Vec<&PacketRecord> = Vec::new();
        let mut scanned = 0usize;
        if limit == 0 || self.records.is_empty() {
            return QueryOutcome {
                rows: out,
                scanned,
                has_more: false,
                next_cursor: None,
                stale: false,
            };
        }
        // `stale` 只在游标那条**已经不在缓冲里**时为真（逐出必然先吃掉最旧的
        // 那批，所以判据就是 `before_seq < oldest_seq()`）。
        let stale = match (q.before_seq, self.oldest_seq()) {
            (Some(b), Some(oldest)) => b < oldest,
            _ => false,
        };
        // 多取一条用来判定 `has_more`；saturating 让「不限条数」这一路不会溢出。
        let want = limit.saturating_add(1);
        // 游标缺省 = u64::MAX（全部 seq 都 `< u64::MAX`），即从最新一条开始。
        let before = q.before_seq.unwrap_or(u64::MAX);

        match self.candidate_seqs(q) {
            Some(cands) => {
                out.reserve(want.min(cands.len()));
                for seq in cands.range(..before).rev() {
                    let Some(r) = self.records.get(seq) else { continue };
                    scanned += 1;
                    if matches(r) {
                        out.push(r);
                        if out.len() >= want {
                            break;
                        }
                    }
                }
            }
            None => {
                out.reserve(want.min(self.records.len()));
                for (_, r) in self.records.range(..before).rev() {
                    scanned += 1;
                    if matches(r) {
                        out.push(r);
                        if out.len() >= want {
                            break;
                        }
                    }
                }
            }
        }
        // 多出来的那条是「下一页的第一条」，本页不要它。`out` 是"新→旧"，
        // 所以多出来的必然在末尾。
        let has_more = limit != usize::MAX && out.len() > limit;
        if has_more {
            out.pop();
        }
        // 已经到底就不给游标：让 `next_cursor.is_some() == has_more` 成为硬约束，
        // 客户端只判断游标存在与否也不会空转。
        let next_cursor = if has_more {
            out.last().map(|r| r.seq)
        } else {
            None
        };
        QueryOutcome {
            rows: out,
            scanned,
            has_more,
            next_cursor,
            stale,
        }
    }

    /// 哪些过滤条件能翻译成索引候选集？
    ///
    /// 返回 `None` = 没有可用索引（调用方退化为全扫）；返回 `Some(空集)` =
    /// 索引断言「不可能有命中」，这是合法的立即返回。
    ///
    /// `url` / `q` / body/header 定向字段 / `domain` / `mime` / `min_size` /
    /// `slower_than` **刻意不进索引**：`domain` 是 host 子串包含（`contains`），任何按 host 建的
    /// 精确/后缀索引都会漏掉 `example.com` 命中 `example.com.cn` 这类情况。
    /// 要为它建 n-gram 倒排才有保证，留给 P0.5。
    fn candidate_seqs(&self, q: &PacketQuery) -> Option<BTreeSet<u64>> {
        let mut acc: Option<BTreeSet<u64>> = None;

        if let Some(s) = q.status.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
            let set = self.status_candidates(s)?;
            acc = Some(merge(acc, set));
        }

        if let Some(m) = q.method.as_deref().map(str::trim).filter(|m| !m.is_empty()) {
            let key = m.to_uppercase();
            let set = self.index.by_method.get(&key).cloned().unwrap_or_default();
            acc = Some(merge(acc, set));
        }

        if let Some(k) = q.kind.as_deref().map(str::trim).filter(|k| !k.is_empty()) {
            let key = k.to_lowercase();
            let set = self.index.by_kind.get(&key).cloned().unwrap_or_default();
            acc = Some(merge(acc, set));
        }

        acc
    }

    /// 把 `PacketQuery::status` 的语法翻译成候选桶。
    ///
    /// 与 `packet_capture::status_matches` 必须保持"索引是超集"的关系：
    /// 这里只需保证不漏（可以多），最终判定仍由 `status_matches` 做。**拿不准
    /// 的写法一律返回 `None`，退回全扫** —— 少一个索引只会慢，多裁一条就是错。
    fn status_candidates(&self, s: &str) -> Option<BTreeSet<u64>> {
        /// 越界状态码桶（`<100` / `>=600`）。
        const OTHER: usize = 6;

        if s.eq_ignore_ascii_case("error") {
            // error = failed || status >= 400 → 4xx/5xx + 失败 + 越界（6xx 也 >=400）
            return Some(self.buckets(&[3, 4, 5, OTHER]));
        }
        // 与最终判定一致：结构化查询和控制台都接受大小写状态码类目。
        if s.len() == 3 && s.get(1..).is_some_and(|suffix| suffix.eq_ignore_ascii_case("xx")) && s.as_bytes()[0].is_ascii_digit() {
            let class = (s.as_bytes()[0] - b'0') as usize;
            return match class {
                // "1xx".."5xx" → 对应桶。
                1..=5 => Some(self.buckets(&[class - 1])),
                // "0xx"（命中 status < 100）与 "6xx"（命中 600..699）没有对应桶 → 全扫
                _ => None,
            };
        }
        if let Some(rest) = s.strip_prefix(">=") {
            return match rest.parse::<u16>() {
                // st >= n，n <= 100 时 1xx..5xx 与越界桶都可能命中：全扫更省心。
                Ok(n) if n <= 100 => None,
                Ok(n) => {
                    let start = ((n / 100) as usize).saturating_sub(1).min(4);
                    let mut idxs: Vec<usize> = (start..=4).collect();
                    idxs.push(OTHER); // 6xx 及以上
                    Some(self.buckets(&idxs))
                }
                Err(_) => None,
            };
        }
        if let Some(rest) = s.strip_prefix('<') {
            return match rest.parse::<u16>() {
                // st < 100 只可能落在越界桶。
                Ok(n) if n <= 100 => Some(self.buckets(&[OTHER])),
                Ok(n) => {
                    // st < n ⟹ 最大 class = (n-1)/100
                    let hi = ((n - 1) / 100) as usize;
                    let mut idxs: Vec<usize> = (0..hi.min(5)).collect();
                    idxs.push(OTHER);
                    Some(self.buckets(&idxs))
                }
                Err(_) => None,
            };
        }
        match s.parse::<u16>() {
            // 精确状态码：命中必在它所属的 class 桶里（超集）。
            Ok(n) if (100..=599).contains(&n) => Some(self.buckets(&[n as usize / 100 - 1])),
            // 可解析但越界（0 / 6xx+）：没有对应精度的桶，全扫。
            Ok(_) => None,
            // 无法解析：`status_matches` 会忽略它，所以这里也不能用索引。
            Err(_) => None,
        }
    }

    fn buckets(&self, idxs: &[usize]) -> BTreeSet<u64> {
        let mut out = BTreeSet::new();
        for &i in idxs {
            if let Some(set) = self.index.by_status_class.get(i) {
                out.extend(set.iter().copied());
            }
        }
        out
    }

    /// 清空记录与索引（不动 `next_seq`，保证 seq 在 profile 生命周期内单调）。
    pub fn clear(&mut self) {
        self.records.clear();
        self.index = PacketIndex::default();
        self.bytes = 0;
    }

    /// 用给定集合整体替换（归档装载）。按给定顺序重新发号，返回被逐出的条数。
    pub fn replace_all(&mut self, recs: Vec<PacketRecord>) -> usize {
        self.clear();
        let mut evicted = 0;
        for r in recs {
            evicted += self.insert(r);
        }
        evicted
    }

    /// 调整预算并按需逐出，返回本次逐出的条数。
    pub fn set_budget(&mut self, budget: MemoryBudget) -> usize {
        self.budget = budget;
        self.evict_to_budget()
    }

    fn over_budget(&self) -> bool {
        // 至少保留一条：单条超大 body 不应把存储清空。
        self.records.len() > self.budget.max_records
            || (self.bytes > self.budget.max_total_bytes && self.records.len() > 1)
    }

    fn evict_to_budget(&mut self) -> usize {
        let mut n = 0;
        while self.over_budget() {
            let Some(seq) = self.records.keys().next().copied() else {
                break;
            };
            if !self.remove_seq(seq) {
                break;
            }
            n += 1;
        }
        self.evicted += n as u64;
        n
    }

    /// 删一条并同步清索引。索引与主存储的唯一删除出口。
    fn remove_seq(&mut self, seq: u64) -> bool {
        let Some(rec) = self.records.remove(&seq) else {
            return false;
        };
        self.bytes = self.bytes.saturating_sub(record_cost(&rec));
        index_remove(&mut self.index, seq, &rec);
        true
    }
}

/// 两个候选集的交集：`None` 表示"此前没有约束"，直接采用新集合。
fn merge(acc: Option<BTreeSet<u64>>, next: BTreeSet<u64>) -> BTreeSet<u64> {
    match acc {
        Some(a) => a.intersection(&next).copied().collect(),
        None => next,
    }
}

// ======================= 落盘 sink =======================

/// 攒够这么多行就强制 flush。
const FLUSH_LINES: usize = 64;
/// 距上次 flush 超过这么久，下一次写入时顺带 flush（兜底；采集侧另有定时 tick）。
const FLUSH_MS: u128 = 250;

/// 单个 JSONL 的体积上限：256 MiB。
///
/// 采集现在默认全量落盘（body 不截断），没有上限就只是把「内存涨爆」换成
/// 「磁盘涨爆」。到顶后轮转成 `<name>.1`（旧的 `.1` 直接覆盖），所以每
/// profile 的磁盘峰值 = 2 × 该值。轮转出去的文件不再进读取路径（`capture_targets`
/// 只认 `.jsonl`），相当于「最近 256 MiB 可查」。
pub const MAX_JSONL_BYTES: u64 = 256 * 1024 * 1024;

/// 长驻的 JSONL 追加器：一次 open 长期持有，写入进 `BufWriter`、按行数/时间 flush。
///
/// 旧实现是"每条记录 `OpenOptions::open` + write"——高频抓包时每条一次建句柄与
/// 一次 syscall，且每条都单独 flush（无法合并）。这里把句柄与缓冲都做成长期对象，
/// 生命周期由调用方（采集侧）管理。
pub struct JsonlSink {
    writer: BufWriter<std::fs::File>,
    lines: usize,
    last_flush: Instant,
    /// 已写入字节数（含还压在 `BufWriter` 里没 flush 的部分）。轮转判断用它，
    /// 不要去 stat 文件 —— 未 flush 的那截还没进磁盘，会低估。
    bytes: u64,
}

impl JsonlSink {
    /// 以追加模式打开（不存在则创建）。
    pub fn open(path: &Path) -> Option<Self> {
        let f = std::fs::OpenOptions::new().create(true).append(true).open(path).ok()?;
        let bytes = f.metadata().map(|m| m.len()).unwrap_or(0);
        Some(Self {
            writer: BufWriter::with_capacity(64 * 1024, f),
            lines: 0,
            last_flush: Instant::now(),
            bytes,
        })
    }

    /// 追加一行。返回 `false` = 句柄已经坏了 —— 调用方应丢弃它，下次写入重开。
    pub fn append_line(&mut self, line: &str) -> bool {
        if writeln!(self.writer, "{line}").is_err() {
            return false;
        }
        self.lines += 1;
        self.bytes = self.bytes.saturating_add(line.len() as u64 + 1);
        if self.lines >= FLUSH_LINES || self.last_flush.elapsed().as_millis() >= FLUSH_MS {
            return self.flush();
        }
        true
    }

    /// 当前文件大小（含未 flush 的缓冲）。
    pub fn size_bytes(&self) -> u64 {
        self.bytes
    }

    /// 把体积计数归零。只给**轮转失败**的降级路径用：文件改名没成功时，
    /// 从零重新计一遍，避免之后每一行都去撞一次注定失败的 `rename`。
    pub fn reset_size(&mut self) {
        self.bytes = 0;
    }

    /// 把缓冲区刷到磁盘。
    pub fn flush(&mut self) -> bool {
        let ok = self.writer.flush().is_ok();
        self.lines = 0;
        self.last_flush = Instant::now();
        ok
    }

    /// 自上次 flush 以来攒在缓冲里的行数（可观测性 / 测试用）。
    pub fn pending_lines(&self) -> usize {
        self.lines
    }
}

// ======================= 帧（WebSocket / SSE） =======================

/// 单帧 payload 的保留上限：一个大的二进制帧不能把缓冲撑爆，而且帧的条数
/// 远多于请求。
pub const MAX_FRAME_BYTES: usize = 8 * 1024;
/// 默认帧上限（`buffer_size == 0` 时用它）。
pub const DEFAULT_FRAME_CAP: usize = 5_000;

/// 把 payload 截到 [`MAX_FRAME_BYTES`] 以内（在 char boundary 上切，存储里的
/// 切片保持合法 UTF-8）。返回 `(截后, 是否截断)`。`packet_capture` 的
/// `cap_frame_payload` 与帧重组共用这一份口径。
pub fn cap_frame_bytes(payload: &str) -> (String, bool) {
    if payload.len() <= MAX_FRAME_BYTES {
        return (payload.to_string(), false);
    }
    let mut end = MAX_FRAME_BYTES;
    while end > 0 && !payload.is_char_boundary(end) {
        end -= 1;
    }
    (payload[..end].to_string(), true)
}

/// A WebSocket / SSE frame, or a connection lifecycle marker. Without this the
/// console can only show the HTTP upgrade (101) and everything the socket
/// actually carries stays invisible.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct WsFrame {
    pub id: String,
    pub ts: String,
    /// CDP request id of the connection the frame belongs to.
    pub ws_id: String,
    pub url: String,
    /// "send" | "recv" | "lifecycle"
    pub direction: String,
    /// "text" | "binary" | "ping" | "pong" | "sse" | "open" | "close" | "error"
    pub kind: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub opcode: Option<i64>,
    pub payload: String,
    /// Payload length in bytes as received, before any truncation.
    pub len: usize,
    pub truncated: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub target_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub target_title: Option<String>,
}

/// 帧列表的结构化查询条件。与 [`PacketQuery`] 同构：REST（`api.rs`）与 Tauri
/// 命令共用同一个结构，字段名不可能在两个入口之间漂移。
///
/// `ws_id` 能翻译成索引候选（`by_ws_id`）；`direction` / `url` **刻意不进索引**
/// —— url 是 glob / host 子串语义，按 host 建索引一定会漏（同 `PacketQuery::domain`），
/// 所以它们仍由调用方通过 `matches` 判定，本模块只知道"还有别的条件"。
#[derive(Clone, Debug, Default, Deserialize)]
pub struct FrameQuery {
    pub limit: Option<usize>,
    /// 分页游标：**只取 `seq < before_seq` 的帧**（语义同 `PacketQuery::before_seq`）。
    ///
    /// 帧按"旧→新"返回、`limit` 截的是**最新**的 N 条，所以「加载更早」= 拿本页
    /// 最旧那一帧的 seq 当游标再取一页；`before_seq` 缺省 = 最新的一页。
    pub before_seq: Option<u64>,
    /// 只取这条连接（CDP request id）的帧。
    pub ws_id: Option<String>,
    /// "send" | "recv" | "lifecycle"
    pub direction: Option<String>,
    /// URL glob（与 net-rules 同语义）。
    pub url: Option<String>,
}

impl FrameQuery {
    /// 除 `ws_id` 外是否还有过滤条件 —— 有则 `total` 必须扫完窗口才算得准。
    pub fn has_other_filters(&self) -> bool {
        self.direction.is_some() || self.url.is_some()
    }
}

/// `FrameStore::query` 的结果。
///
/// `total` = 游标窗口（`seq < before_seq`）内**忽略 limit** 的命中数（UI 的
/// "显示 N / 共 M"）。不带游标时窗口就是全集，也就是历史语义 —— 所以老调用方
/// 读到的 `total` 一字不变；带游标时它表示"这个窗口里还有 M 条"。
pub struct FrameOutcome<'a> {
    /// 命中的帧，**升序**（旧→新），与 `list_frames` 的历史返回顺序一致。
    pub rows: Vec<&'a WsFrame>,
    pub total: usize,
    /// 实际跑过谓词的帧数（索引是否生效的确定性证据）。
    pub scanned: usize,
    /// 更早的窗口里还有命中（`total > rows.len()`，两条分支都是精确值）。
    pub has_more: bool,
    /// 下一页游标 = 本页**最旧**那一帧的 `seq`；只在 `has_more == true` 时给出
    /// （`next_cursor.is_some()` 恒等于 `has_more`）。
    pub next_cursor: Option<u64>,
    /// 游标失效：`before_seq` 指向的那一帧已被上限逐出。含义与
    /// `QueryOutcome::stale` 一致 —— 是「更早的帧已经被丢了」，不是「没有更早的了」。
    pub stale: bool,
}

/// 帧的主存储：与 `PacketStore` 同构 —— seq 稳定主键 + `by_ws_id` 索引 + 上限逐出。
///
/// 帧的条数远多于请求（一个话痨 socket 每页几百条），所以「按连接筛帧」必须有
/// 索引：旧实现是「锁内把全部帧 clone 一遍再 filter」，UI 一点开「帧」Tab 就是
/// 一次全量拷贝。
///
/// 上限按**条数**给（帧只留 payload，且逐出策略就是"丢最旧的"），不用字节预算。
pub struct FrameStore {
    next_seq: u64,
    frames: BTreeMap<u64, WsFrame>,
    by_ws_id: HashMap<String, BTreeSet<u64>>,
    cap: usize,
    evicted: u64,
    /// P5：累计插入的帧数（含后来被逐出的）。
    inserted: u64,
}

impl Default for FrameStore {
    fn default() -> Self {
        Self::new(DEFAULT_FRAME_CAP)
    }
}

impl FrameStore {
    pub fn new(cap: usize) -> Self {
        Self {
            next_seq: 0,
            frames: BTreeMap::new(),
            by_ws_id: HashMap::new(),
            cap,
            evicted: 0,
            inserted: 0,
        }
    }

    pub fn len(&self) -> usize {
        self.frames.len()
    }

    pub fn is_empty(&self) -> bool {
        self.frames.is_empty()
    }

    pub fn cap(&self) -> usize {
        self.cap
    }

    pub fn evicted(&self) -> u64 {
        self.evicted
    }

    /// P5：累计插入的帧数（含后来被逐出的）。
    pub fn inserted(&self) -> u64 {
        self.inserted
    }

    /// 缓冲里最旧的 `seq`（`None` = 空）。与 `PacketStore::oldest_seq` 同义：
    /// 逐出只从最旧端发生，所以「游标 < 最旧」= 游标那一帧已被逐出。
    pub fn oldest_seq(&self) -> Option<u64> {
        self.frames.keys().next().copied()
    }

    /// 升序（最旧在前）——归档与落盘用的方向。
    pub fn iter(&self) -> impl Iterator<Item = &WsFrame> + '_ {
        self.frames.values()
    }

    /// 插入一帧：统一发号、写主存储、更新 `by_ws_id` 索引，最后按上限逐出。
    /// 返回本次逐出的条数。
    pub fn insert(&mut self, frame: WsFrame) -> usize {
        self.next_seq += 1;
        let seq = self.next_seq;
        self.inserted += 1;
        if !frame.ws_id.is_empty() {
            self.by_ws_id.entry(frame.ws_id.clone()).or_default().insert(seq);
        }
        self.frames.insert(seq, frame);
        self.evict_to_cap()
    }

    /// 调整上限并按需逐出，返回本次逐出的条数。
    pub fn set_cap(&mut self, cap: usize) -> usize {
        self.cap = cap;
        self.evict_to_cap()
    }

    pub fn clear(&mut self) {
        self.frames.clear();
        self.by_ws_id.clear();
    }

    /// 整体替换（归档装载）。按给定顺序重新发号。
    pub fn replace_all(&mut self, frames: Vec<WsFrame>) -> usize {
        self.clear();
        let mut evicted = 0;
        for f in frames {
            evicted += self.insert(f);
        }
        evicted
    }

    /// 按连接 id 取帧（升序）。索引直接给出候选，不再全表扫。
    pub fn by_ws(&self, ws_id: &str) -> impl Iterator<Item = &WsFrame> + '_ {
        self.by_ws_id
            .get(ws_id)
            .into_iter()
            .flat_map(|set| set.iter())
            .filter_map(|seq| self.frames.get(seq))
    }

    /// P3：WS continuation 重组 —— `opcode == 0` 的分片不落新帧，而是追加到
    /// 同连接**同方向**的最后一条 text 帧上。这是读时语义：内存缓冲里的帧被
    /// 拼成完整消息，落盘的事件日志行不受影响（persist 在 store 之外）。
    ///
    /// binary 分片刻意不拼（payload 是 b64，无法安全按字节对齐拼接）→ 返回
    /// `false`，调用方退回"独立成帧"的旧行为。宿主帧已截断（触顶）时，后续
    /// 分片被静默吸收丢弃 —— 继续独立成帧只会伪装成一条新消息。
    ///
    /// 返回 `true` = 分片已被宿主吸收（含因上限被丢弃的情况）。
    pub fn append_continuation(&mut self, ws_id: &str, direction: &str, payload: &str) -> bool {
        let Some(set) = self.by_ws_id.get(ws_id) else { return false };
        // 从最新往回找宿主：text 帧可追加；同方向的 binary 帧说明这条消息是
        // 二进制的 —— 不拼，也不许挂到更早的 text 帧上（那会错序）。
        let mut host: Option<u64> = None;
        let mut binary_message = false;
        for seq in set.iter().rev() {
            let Some(f) = self.frames.get(seq) else { continue };
            if f.direction != direction {
                continue;
            }
            match f.kind.as_str() {
                "text" => {
                    host = Some(*seq);
                    break;
                }
                "binary" => {
                    binary_message = true;
                    break;
                }
                _ => continue, // ping/pong/lifecycle 不打断宿主查找
            }
        }
        if binary_message {
            return false;
        }
        let Some(seq) = host else { return false };
        let Some(f) = self.frames.get_mut(&seq) else { return false };
        if f.truncated {
            return true;
        }
        let mut combined = f.payload.clone();
        combined.push_str(payload);
        let (p, truncated) = cap_frame_bytes(&combined);
        f.payload = p;
        f.len = combined.len();
        f.truncated = truncated;
        true
    }

    /// 帧的列表查询：`ws_id` 走索引；`matches` 由调用方给出（direction / url 语义）。
    ///
    /// 返回语义和旧 `list_frames` 完全一致（不带游标时）：
    /// - `limit` 截的是**最新的** limit 条（`rows` 仍按升序返回）；
    /// - `total` 是忽略 limit 的命中数（UI 的"共 M 条"）。
    ///
    /// P1-γ 加游标 `before_seq`：把遍历窗口裁到 `seq < before_seq` 之后，上述
    /// 两条语义**原样**成立，只是"全集"变成了"游标窗口"。因此「加载更早」不再
    /// 需要把 limit 越调越大（旧前端是 200 → 700 → 1200，每翻一次重传全部已加载
    /// 的帧，O(n²) 流量），而是每次只取新窗口的那一页。
    ///
    /// `count_free`（无 ws_id 且无其他条件）时 `total` 可以直接由窗口长度得到，
    /// 于是凑够 limit 就能提前终止；带游标时窗口长度要现数一遍 —— 这是唯一为
    /// 游标多付的一次遍历，且只发生在「既不筛连接也不筛方向/URL」的调用上。
    pub fn query<F>(&self, q: &FrameQuery, matches: F) -> FrameOutcome<'_>
    where
        F: Fn(&WsFrame) -> bool,
    {
        let limit = q.limit.unwrap_or(usize::MAX);
        let mut rows: Vec<&WsFrame> = Vec::new();
        let mut total = 0usize;
        let mut scanned = 0usize;
        // `WsFrame` 里**没有** `seq` 字段（seq 是存储的主键，不是帧的属性），
        // 所以本页最旧那一帧的 seq 只能在遍历时顺手记下来：收集方向是"新→旧"，
        // 最后一次 push 进去的就是本页最旧的一条。
        let mut page_oldest_seq: Option<u64> = None;
        if self.frames.is_empty() {
            return FrameOutcome {
                rows,
                total,
                scanned,
                has_more: false,
                next_cursor: None,
                stale: false,
            };
        }
        let stale = match (q.before_seq, self.oldest_seq()) {
            (Some(b), Some(oldest)) => b < oldest,
            _ => false,
        };
        let before = q.before_seq.unwrap_or(u64::MAX);
        // 只有"全集 + 无其他条件"才能免去计数遍历（此时 total 就是窗口长度）。
        let count_free = q.ws_id.is_none() && !q.has_other_filters();
        if count_free {
            total = if q.before_seq.is_none() {
                self.frames.len()
            } else {
                self.frames.range(..before).count()
            };
        }

        let empty = BTreeSet::new();
        match q.ws_id.as_deref().map(|w| self.by_ws_id.get(w).unwrap_or(&empty)) {
            Some(cands) => {
                // 按连接筛：候选集很小，但 total 必须扫完窗口才能算准
                //（`count_free` 不可能为真：ws_id 就是过滤条件之一）。
                for seq in cands.range(..before).rev() {
                    let Some(f) = self.frames.get(seq) else { continue };
                    scanned += 1;
                    if matches(f) {
                        total += 1;
                        if rows.len() < limit {
                            rows.push(f);
                            page_oldest_seq = Some(*seq);
                        }
                    }
                }
            }
            None => {
                for (seq, f) in self.frames.range(..before).rev() {
                    scanned += 1;
                    if matches(f) {
                        if !count_free {
                            total += 1;
                        }
                        if rows.len() < limit {
                            rows.push(f);
                            page_oldest_seq = Some(*seq);
                        }
                    }
                    if count_free && rows.len() >= limit {
                        break; // 无过滤 + 只要最新 limit 条 → 提前终止
                    }
                }
            }
        }
        rows.reverse(); // 收集方向是"新→旧"，对外统一成"旧→新"
        // 窗口里还有更旧的命中 → "加载更多"才有意义。两条分支的 total 都是精确值，
        // 所以这个判断不会出现"点了加载却什么都没有"。
        let has_more = total > rows.len();
        // 游标 = 本页最旧那一帧的 seq（`page_oldest_seq` 是最后一次 push 的那条）。
        let next_cursor = if has_more { page_oldest_seq } else { None };
        FrameOutcome {
            rows,
            total,
            scanned,
            has_more,
            next_cursor,
            stale,
        }
    }

    fn evict_to_cap(&mut self) -> usize {
        let mut n = 0;
        while self.frames.len() > self.cap {
            let Some(seq) = self.frames.keys().next().copied() else {
                break;
            };
            if !self.remove_seq(seq) {
                break;
            }
            n += 1;
        }
        self.evicted += n as u64;
        n
    }

    /// 删一帧并同步清索引。索引与主存储的唯一删除出口。
    fn remove_seq(&mut self, seq: u64) -> bool {
        let Some(f) = self.frames.remove(&seq) else {
            return false;
        };
        if !f.ws_id.is_empty() {
            let empty = match self.by_ws_id.get_mut(&f.ws_id) {
                Some(set) => {
                    set.remove(&seq);
                    set.is_empty()
                }
                None => false,
            };
            if empty {
                self.by_ws_id.remove(&f.ws_id);
            }
        }
        true
    }
}
