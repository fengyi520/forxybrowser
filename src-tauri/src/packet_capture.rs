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

use std::collections::{HashMap, HashSet, VecDeque};
use std::path::PathBuf;
use std::sync::Mutex;

use anyhow::{anyhow, Result};
use futures_util::{SinkExt, StreamExt};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use tokio::sync::{broadcast, oneshot, watch};
use tokio_tungstenite::tungstenite::Message;

use crate::process::Tracker;

type WsStream = tokio_tungstenite::WebSocketStream<
    tokio_tungstenite::MaybeTlsStream<tokio::net::TcpStream>,
>;
type WsSink = futures_util::stream::SplitSink<WsStream, Message>;

/// In-memory ring-buffer default: 0 = unlimited (keep every captured packet
/// for the whole profile session). Callers that care about RSS can pin a
/// finite cap from the packet console's 缓冲上限 selector.
const DEFAULT_BUFFER_SIZE: usize = 0;
const DEFAULT_MAX_BODY_BYTES: usize = 1 << 20; // 1 MiB stored per response body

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
    #[serde(default)]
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
            persist: false,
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

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct PacketRecord {
    /// CDP requestId (unique per attach session).
    pub id: String,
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
    /// Network.loadingFinished encodedDataLength (not always present).
    pub encoded_data_length: Option<i64>,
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
}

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
    pub target_id: Option<String>,
    pub target_title: Option<String>,
    pub has_body: bool,
    pub body_bytes: usize,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub duration_ms: Option<i64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub protocol: Option<String>,
}

// ======================= state =======================

struct WorkerHandle {
    cancel: watch::Sender<bool>,
    task: tokio::task::JoinHandle<()>,
}

#[derive(Default)]
struct ProfileCapture {
    config: PacketCaptureConfig,
    records: VecDeque<PacketRecord>,
    /// WebSocket / SSE frames, interleaved in arrival order. Frames vastly
    /// outnumber requests (a chatty socket sends hundreds per page), hence the
    /// larger default cap.
    frames: VecDeque<WsFrame>,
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
fn status_json(profile_id: &str) -> Value {
    let st = STATE.lock().unwrap_or_else(|p| p.into_inner());
    let cap = st.captures.get(profile_id);
    match cap {
        None => json!({
            "profile_id": profile_id,
            "config": PacketCaptureConfig::default(),
            "worker_alive": false,
            "count": 0,
        }),
        Some(cap) => json!({
            "profile_id": profile_id,
            "config": cap.config,
            "worker_alive": cap.worker.is_some(),
            "count": cap.records.len(),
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

/// Max payload kept per frame: one large binary frame must not blow up the
/// buffer, and frames are far more numerous than requests.
const MAX_FRAME_BYTES: usize = 8 * 1024;
const DEFAULT_FRAME_CAP: usize = 5_000;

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

fn cap_frame_payload(payload: &str) -> (String, bool) {
    if payload.len() <= MAX_FRAME_BYTES {
        return (payload.to_string(), false);
    }
    // Cut on a char boundary so the stored slice stays valid UTF-8.
    let mut end = MAX_FRAME_BYTES;
    while end > 0 && !payload.is_char_boundary(end) {
        end -= 1;
    }
    (payload[..end].to_string(), true)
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
    let persist_line = {
        let mut st = STATE.lock().unwrap_or_else(|p| p.into_inner());
        let cap = st.captures.entry(profile_id.to_string()).or_default();
        // A capped profile gets a proportional frame budget (frames outnumber
        // requests by a lot); uncapped keeps a sane ceiling.
        let cap_frames = if cap.config.buffer_size > 0 {
            (cap.config.buffer_size * 4).max(DEFAULT_FRAME_CAP)
        } else {
            DEFAULT_FRAME_CAP
        };
        let line = if cap.config.persist {
            serde_json::to_string(&frame).ok()
        } else {
            None
        };
        cap.frames.push_back(frame);
        while cap.frames.len() > cap_frames {
            cap.frames.pop_front();
        }
        line
    };
    if let Some(line) = persist_line {
        if let Some(path) = frames_jsonl(profile_id) {
            use std::io::Write;
            if let Ok(mut f) = std::fs::OpenOptions::new().create(true).append(true).open(&path) {
                let _ = writeln!(f, "{line}");
            }
        }
    }
}

/// Captured frames in arrival order (oldest first, like a socket log).
pub fn list_frames(
    profile_id: &str,
    limit: Option<usize>,
    ws_id: Option<&str>,
    direction: Option<&str>,
    url: Option<&str>,
) -> Value {
    let frames: Vec<WsFrame> = {
        let st = STATE.lock().unwrap_or_else(|p| p.into_inner());
        st.captures
            .get(profile_id)
            .map(|c| c.frames.iter().cloned().collect())
            .unwrap_or_default()
    };
    let mut out: Vec<WsFrame> = frames
        .into_iter()
        .filter(|f| ws_id.map(|w| f.ws_id == w).unwrap_or(true))
        .filter(|f| direction.map(|d| f.direction == d).unwrap_or(true))
        .filter(|f| url.map(|u| url_match(u, &f.url)).unwrap_or(true))
        .collect();
    let total = out.len();
    if let Some(l) = limit {
        if out.len() > l {
            out.drain(0..out.len() - l);
        }
    }
    json!({
        "profile_id": profile_id,
        "count": out.len(),
        "total": total,
        "frames": out,
    })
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
    if let Some(path) = frames_jsonl(profile_id) {
        let _ = std::fs::remove_file(path);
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
        // Reverse push_front: the batch lands oldest-first at the head of the
        // deque, which list() then walks newest-first as usual.
        for e in entries.iter().rev() {
            let Some(mut rec) = har_entry_to_record(e) else {
                continue;
            };
            rec.profile_id = profile_id.to_string();
            c.records.push_front(rec);
            imported += 1;
        }
        while c.records.len() > cap {
            c.records.pop_back();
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
    Some(PacketRecord {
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
        encoded_data_length: e.pointer("/response/_transferSize").and_then(|v| v.as_i64()),
        duration_ms: e.get("time").and_then(|v| v.as_i64()).filter(|t| *t >= 0),
        ttfb_ms: None,
        timings: None,
        protocol: Some("imported".into()),
        remote_ip: None,
        remote_port: None,
    })
}

fn archive_path(name: &str) -> Result<PathBuf> {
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
            .map(|c| (c.records.iter().cloned().collect(), c.frames.iter().cloned().collect()))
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
        c.records = records.into_iter().collect();
        c.frames = frames.into_iter().collect();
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
        target_id: r.target_id.clone(),
        target_title: r.target_title.clone(),
        has_body: body_bytes > 0,
        body_bytes,
        duration_ms: r.duration_ms,
        protocol: r.protocol.clone(),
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

/// Subscribe to live packets for a profile. Used by the REST websocket
/// (`GET /ws/packets`); the receiver yields `PacketSummary` values in capture
/// order and a `Lagged(n)` error when the consumer falls behind.
pub fn subscribe(profile_id: &str) -> broadcast::Receiver<PacketSummary> {
    bus_sender(profile_id).subscribe()
}

fn push_record(profile_id: &str, rec: PacketRecord) {
    let (persist_line, summary) = {
        let mut st = STATE.lock().unwrap_or_else(|p| p.into_inner());
        let cap = st.captures.entry(profile_id.to_string()).or_default();
        // 0 = 不限制：保留本会话全部抓包（缓冲上限由 UI 的「缓冲上限」控制）。
        let cap_size = cap.config.buffer_size;
        let summary = to_summary(&rec);
        cap.records.push_back(rec);
        if cap_size > 0 {
            while cap.records.len() > cap_size {
                cap.records.pop_front();
            }
        }
        let line = if cap.config.persist {
            cap.records.back().and_then(|r| serde_json::to_string(r).ok())
        } else {
            None
        };
        (line, summary)
    };
    if let Some(line) = persist_line {
        if let Some(path) = packets_jsonl(profile_id) {
            use std::io::Write;
            if let Ok(mut f) = std::fs::OpenOptions::new().create(true).append(true).open(&path) {
                if writeln!(f, "{line}").is_err() {
                    eprintln!("[packet-capture] append {profile_id} failed");
                }
            }
        }
    }
    // Fan out to live consumers (GET /ws/packets). Deliberately outside the
    // state lock: `send` only takes the bus lock, so a slow websocket client
    // can never stall the capture worker. No receivers is not an error.
    let _ = bus_sender(profile_id).send(summary);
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

/// Structured capture query. Superset of the positional filters `list` accepts:
/// the extra fields serve the console's search box (`status:>=400 domain:x`),
/// and everything is evaluated server-side because full-text search needs the
/// bodies, which never reach the client until a packet is opened.
#[derive(Clone, Debug, Default, Deserialize)]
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
    /// Host only, e.g. "api.example.com".
    pub domain: Option<String>,
    /// Substring of the MIME type, e.g. "json".
    pub mime: Option<String>,
    /// Minimum response body size in bytes.
    pub min_size: Option<usize>,
    /// Minimum duration in ms.
    pub slower_than: Option<i64>,
}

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

/// Status filter grammar: "404" exact, "4xx" class, "error" (>=400 or failed),
/// ">=500", "<300".
fn status_matches(status: Option<u16>, failed: bool, s: &str) -> bool {
    if s.eq_ignore_ascii_case("error") {
        return failed || status.map(|c| c >= 400).unwrap_or(false);
    }
    if s.len() == 3 && s.ends_with("xx") {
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
    // Full-text: every whitespace-separated term must match (AND).
    for term in q.q.as_deref().unwrap_or("").split_whitespace() {
        if !text_hit(r, &term.to_lowercase()) {
            return false;
        }
    }
    true
}

/// List captured packets, newest first, applying a structured query.
pub fn list_query(profile_id: &str, q: &PacketQuery) -> Value {
    let st = STATE.lock().unwrap_or_else(|p| p.into_inner());
    let mut out: Vec<PacketSummary> = Vec::new();
    if let Some(cap) = st.captures.get(profile_id) {
        for r in cap.records.iter().rev() {
            if !record_matches(r, q) {
                continue;
            }
            out.push(to_summary(r));
        }
    }
    if let Some(l) = q.limit {
        out.truncate(l);
    }
    json!({ "profile_id": profile_id, "count": out.len(), "packets": out })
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

/// One full record (headers + body). Errors with NOT_FOUND when absent.
pub fn get(profile_id: &str, id: &str) -> Result<Value> {
    let st = STATE.lock().unwrap_or_else(|p| p.into_inner());
    let cap = st
        .captures
        .get(profile_id)
        .ok_or_else(|| anyhow!("no capture state for profile {profile_id}"))?;
    let rec = cap
        .records
        .iter()
        .find(|r| r.id == id)
        .ok_or_else(|| anyhow!("packet {id} not found"))?;
    Ok(json!(rec))
}

/// Empty the in-memory buffer and delete the JSONL file when present.
pub fn clear(profile_id: &str) -> Value {
    let removed = with_capture(profile_id, |c| {
        let n = c.records.len();
        c.records.clear();
        // Frames belong to the same session view: clearing the console should
        // not leave orphaned socket frames behind.
        c.frames.clear();
        n
    });
    if let Some(path) = packets_jsonl(profile_id) {
        if path.exists() {
            let _ = std::fs::remove_file(&path);
        }
    }
    if let Some(path) = frames_jsonl(profile_id) {
        if path.exists() {
            let _ = std::fs::remove_file(&path);
        }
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
    let task = tokio::spawn(async move {
        run_worker(task_pid, rx).await;
    });
    cap.worker = Some(WorkerHandle { cancel: tx, task });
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
}

async fn run_worker(profile_id: String, mut cancel: watch::Receiver<bool>) {
    let mut backoff_ms = 300u64;
    loop {
        if *cancel.borrow() {
            return;
        }
        match worker_once(&profile_id, &mut cancel).await {
            Ok(()) => return, // clean shutdown (cancel while connected)
            Err(e) => {
                eprintln!("[packet-capture] worker {profile_id}: {e}");
                if *cancel.borrow() {
                    return;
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

struct Shared {
    pending: Mutex<HashMap<u64, oneshot::Sender<Value>>>,
    next_id: Mutex<u64>,
}

struct Worker {
    sink: WsSink,
    shared: std::sync::Arc<Shared>,
}

impl Worker {
    /// Send a CDP command on `session` (`None` = browser session) and await
    /// its response. Bounded so a window closing mid-call cannot hang the
    /// whole capture worker.
    async fn call(&mut self, session: Option<&str>, method: &str, params: Value) -> Result<Value> {
        let id = {
            let mut n = self.shared.next_id.lock().unwrap_or_else(|p| p.into_inner());
            *n += 1;
            *n
        };
        let (tx, rx) = oneshot::channel();
        self.shared.pending.lock().unwrap_or_else(|p| p.into_inner()).insert(id, tx);
        let mut msg = json!({ "id": id, "method": method, "params": params });
        if let Some(s) = session {
            msg["sessionId"] = json!(s);
        }
        if let Err(e) = self.sink.send(Message::Text(msg.to_string())).await {
            // Never leave the oneshot in `pending`: the map only gets an
            // entry removed when a response with this id arrives, which
            // never will after a failed send.
            self.shared.pending.lock().unwrap_or_else(|p| p.into_inner()).remove(&id);
            return Err(anyhow!("send {method}: {e}"));
        }
        let awaited = tokio::time::timeout(std::time::Duration::from_secs(10), rx).await;
        // Same cleanup on timeout / dropped responder.
        self.shared.pending.lock().unwrap_or_else(|p| p.into_inner()).remove(&id);
        let resp = awaited
            .map_err(|_| anyhow!("timeout waiting for CDP {method}"))?
            .map_err(|_| anyhow!("no CDP response for {method}"))?;
        if let Some(err) = resp.get("error") {
            return Err(anyhow!("CDP {method}: {err}"));
        }
        Ok(resp.get("result").cloned().unwrap_or(json!({})))
    }
}

struct Inflight {
    session: String,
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
    encoded_data_length: Option<i64>,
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
}

#[derive(Clone)]
struct TargetMeta {
    target_id: String,
    title: Option<String>,
}

async fn worker_once(profile_id: &str, cancel: &mut watch::Receiver<bool>) -> Result<()> {
    let cfg = capture_config(profile_id);
    let cdp = Tracker::shared()
        .cdp(profile_id)
        .ok_or_else(|| anyhow!("profile not running with CDP"))?;
    let (ws, _) = tokio_tungstenite::connect_async(&cdp.web_socket_debugger_url)
        .await
        .map_err(|e| anyhow!("connect: {e}"))?;
    let (sink, mut stream) = ws.split();

    // Reader task: route command responses -> oneshots, events -> channel.
    // Events (including Target.attachedToTarget emitted by setAutoAttach while
    // we wait for responses) are always forwarded, never dropped.
    let shared = std::sync::Arc::new(Shared {
        pending: Mutex::new(HashMap::new()),
        next_id: Mutex::new(0),
    });
    let (event_tx, mut event_rx) = tokio::sync::mpsc::unbounded_channel::<Value>();
    {
        let shared = shared.clone();
        tokio::spawn(async move {
            while let Some(msg) = stream.next().await {
                let Ok(Message::Text(text)) = msg else { continue };
                let Ok(v) = serde_json::from_str::<Value>(&text) else { continue };
                if let Some(idv) = v.get("id").and_then(|x| x.as_u64()) {
                    if let Some(tx) = shared.pending.lock().unwrap_or_else(|p| p.into_inner()).remove(&idv) {
                        let _ = tx.send(v);
                        continue;
                    }
                }
                let _ = event_tx.send(v);
            }
            // Socket closed: fail every still-pending call so neither the map
            // nor the awaiting tasks leak until the worker is replaced.
            let leftovers: Vec<oneshot::Sender<Value>> =
                shared.pending.lock().unwrap_or_else(|p| p.into_inner()).drain().map(|(_, tx)| tx).collect();
            for tx in leftovers {
                let _ = tx.send(json!({ "error": "CDP socket closed" }));
            }
        });
    }

    let mut worker = Worker { sink, shared };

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

    let mut inflight: HashMap<String, Inflight> = HashMap::new();
    let mut sessions: HashMap<String, TargetMeta> = HashMap::new();
    // requestId → url ("{session}::{requestId}"): WebSocket / SSE frame events
    // only carry the connection id, so this is what lets a frame show up under
    // the URL it belongs to. The handshake request finishes (101) while the
    // socket stays open, so `inflight` cannot serve this purpose.
    let mut req_urls: HashMap<String, String> = HashMap::new();

    loop {
        tokio::select! {
            _ = cancel.changed() => return Ok(()),
            ev = event_rx.recv() => {
                let Some(ev) = ev else { return Err(anyhow!("event channel closed")) };
                let Some(m) = ev.get("method").and_then(|m| m.as_str()) else { continue };
                match m {
                    "Target.attachedToTarget" => {
                        let Some(p) = ev.get("params") else { continue };
                        let Some(session) = p.get("sessionId").and_then(|x| x.as_str()) else { continue };
                        let info = p.get("targetInfo");
                        let is_page = info
                            .and_then(|i| i.get("type").and_then(|x| x.as_str()))
                            == Some("page");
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
                        if is_page {
                            // Read-only enable. Raising both buffers keeps
                            // Network.getResponseBody usable for larger bodies.
                            if let Err(e) = worker
                                .call(
                                    Some(session),
                                    "Network.enable",
                                    json!({
                                        "maxTotalBufferSize": 64 * 1024 * 1024,
                                        "maxResourceBufferSize": 32 * 1024 * 1024,
                                    }),
                                )
                                .await
                            {
                                eprintln!("[packet-capture] Network.enable {profile_id} session {session}: {e}");
                            }
                        }
                    }
                    "Target.detachedFromTarget" => {
                        let Some(p) = ev.get("params") else { continue };
                        let Some(session) = p.get("sessionId").and_then(|x| x.as_str()) else { continue };
                        sessions.remove(session);
                        // Drain any requests that never finished in that window.
                        let prefix = format!("{session}::");
                        inflight.retain(|k, _| !k.starts_with(&prefix));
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
                            on_request_will_be_sent(&mut inflight, &cfg, session, meta, p);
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
                            let meta = sessions.get(session).cloned();
                            push_frame(
                                profile_id,
                                WsFrame {
                                    id: String::new(),
                                    ts: String::new(),
                                    ws_id,
                                    url,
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
                            on_response_received(&mut inflight, session, p);
                        }
                    }
                    "Network.loadingFinished" => {
                        let pid = profile_id.to_string();
                        if let Some(p) = ev.get("params").cloned() {
                            let session = ev.get("sessionId").and_then(|x| x.as_str()).unwrap_or("").to_string();
                            finalize(&mut worker, &mut inflight, &cfg, &pid, session, &p, false).await;
                        }
                    }
                    "Network.loadingFailed" => {
                        let pid = profile_id.to_string();
                        if let Some(p) = ev.get("params").cloned() {
                            let session = ev.get("sessionId").and_then(|x| x.as_str()).unwrap_or("").to_string();
                            finalize(&mut worker, &mut inflight, &cfg, &pid, session, &p, true).await;
                        }
                    }
                    _ => {}
                }
            }
        }
    }
}

// ---- event folding ----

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
            Some((v * 1000.0).round() as i64)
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
    let wait = match (ms("sendEnd").or_else(|| ms("sendStart")), ms("receiveHeadersStart")) {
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
    inflight: &mut HashMap<String, Inflight>,
    cfg: &PacketCaptureConfig,
    session: &str,
    meta: Option<TargetMeta>,
    p: &Value,
) {
    let Some(request_id) = p.get("requestId").and_then(|x| x.as_str()) else { return };
    // requestId is only unique per attach session; key with the session too
    // so multiple windows/tabs never collide.
    let key = format!("{session}::{request_id}");
    if p.get("redirectResponse").is_some() {
        // Redirect hop for an existing request: update in place.
        if let Some(inf) = inflight.get_mut(&key) {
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
                if let Some(pd) = req.get("postData").and_then(|x| x.as_str()) {
                    inf.post_data = Some(pd.to_string());
                }
            }
            if let Some(resp) = p.get("redirectResponse") {
                inf.status = resp
                    .get("status")
                    .and_then(|x| x.as_u64())
                    .map(|x| x as u16);
                inf.mime_type = resp
                    .get("mimeType")
                    .and_then(|x| x.as_str())
                    .map(str::to_string);
                inf.response_headers = resp.get("headers").cloned().unwrap_or(json!({}));
            }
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
    inflight.insert(
        key,
        Inflight {
            session: session.to_string(),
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
            encoded_data_length: None,
            start_ts: p.get("timestamp").and_then(|x| x.as_f64()),
            resp_ts: None,
            timing: None,
            protocol: None,
            remote_ip: None,
            remote_port: None,
        },
    );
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
    }
}

async fn finalize(
    worker: &mut Worker,
    inflight: &mut HashMap<String, Inflight>,
    cfg: &PacketCaptureConfig,
    profile_id: &str,
    session: String,
    p: &Value,
    failed: bool,
) {
    let Some(request_id) = p.get("requestId").and_then(|x| x.as_str()) else { return };
    let key = format!("{session}::{request_id}");
    let Some(mut inf) = inflight.remove(&key) else { return };
    if failed {
        inf.error = Some(
            p.get("errorText")
                .and_then(|x| x.as_str())
                .or_else(|| p.get("blockedReason").and_then(|x| x.as_str()))
                .unwrap_or("failed")
                .to_string(),
        );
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
    let timings = har_timings(inf.timing.as_ref(), duration_ms);

    let mut body_text: Option<String> = None;
    let mut response_body_b64: Option<String> = None;
    let mut body_truncated = false;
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
                // Likely evicted / opaque body (e.g. data already purged) —
                // keep the record, mark it as body-less.
                if inf.error.is_none() {
                    inf.error = Some(format!("body unavailable: {e}"));
                }
            }
        }
    }

    // Optionally mask sensitive header values before anything is stored or
    // persisted (JSONL / HAR export read from the same records).
    let (request_headers, response_headers) = if cfg.redact_sensitive {
        (redact_headers(&inf.request_headers), redact_headers(&inf.response_headers))
    } else {
        (inf.request_headers, inf.response_headers)
    };

    push_record(
        profile_id,
        PacketRecord {
            id: key,
            profile_id: profile_id.to_string(),
            target_id: if inf.target_id.is_empty() { None } else { Some(inf.target_id) },
            target_title: inf.target_title,
            ts: inf.ts,
            url: inf.url,
            method: inf.method,
            r#type: inf.r#type,
            request_headers,
            post_data: inf.post_data,
            status: inf.status,
            mime_type: inf.mime_type,
            response_headers,
            body_text,
            response_body_b64,
            body_truncated,
            error: inf.error,
            encoded_data_length: inf.encoded_data_length,
            duration_ms,
            ttfb_ms,
            timings,
            protocol: inf.protocol,
            remote_ip: inf.remote_ip,
            remote_port: inf.remote_port,
        },
    );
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
fn mask_secret(_v: &str) -> String {
    "********".to_string()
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
];

/// Substring patterns that also mark a parameter as secret (lowercased), so
/// compound names such as `accessToken`, `client_secret`, `publishable_key`
/// are caught even when they are not in the exact list.
const SENSITIVE_PARAM_SUBSTRINGS: &[&str] =
    &["token", "password", "passwd", "secret", "key"];

fn is_sensitive_param(name: &str) -> bool {
    let n = name.to_ascii_lowercase();
    SENSITIVE_PARAM_KEYS.iter().any(|k| n == *k)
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

// ======================= HAR export =======================

/// Export captured packets as an HTTP Archive (HAR 1.2) document.
///
/// Export is always sanitised, so a shared `.har` cannot leak session
/// cookies, Bearer tokens or credential fields:
/// - sensitive headers are fully masked regardless of the capture-time
///   `redact_sensitive` toggle,
/// - secret-bearing query parameters and urlencoded form fields become
///   `********`,
/// - JSON request/response bodies have sensitive keys masked recursively, and
///   base64-encoded JSON response bodies are decoded, masked, re-encoded.
pub fn export_har(profile_id: &str) -> Result<Value> {
    let st = STATE.lock().unwrap_or_else(|p| p.into_inner());
    let cap = st
        .captures
        .get(profile_id)
        .ok_or_else(|| anyhow!("no capture state for {profile_id}"))?;
    let entries: Vec<Value> = cap.records.iter().map(record_to_har_entry).collect();
    Ok(json!({
        "log": {
            "version": "1.2",
            "creator": { "name": "forxybrowser", "version": env!("CARGO_PKG_VERSION") },
            "pages": [],
            "entries": entries,
        }
    }))
}

fn har_headers(headers: &Value) -> Vec<Value> {
    // Always mask sensitive headers at export time, independent of the
    // capture-time `redact_sensitive` toggle.
    let redacted = redact_headers(headers);
    let Some(map) = redacted.as_object() else { return vec![] };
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

fn record_to_har_entry(r: &PacketRecord) -> Value {
    let query: Vec<Value> = match url::Url::parse(&r.url) {
        Ok(u) => u
            .query_pairs()
            .map(|(k, v)| {
                let name = k.to_string();
                let value = if is_sensitive_param(&name) {
                    "********".to_string()
                } else {
                    v.to_string()
                };
                json!({ "name": name, "value": value })
            })
            .collect(),
        Err(_) => vec![],
    };
    let url = redact_url_query(&r.url);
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
        content["text"] = json!(mask_text_body(
            r.mime_type.as_deref().unwrap_or("text/plain"),
            t,
        ));
    } else if let Some(b) = &r.response_body_b64 {
        content["text"] = json!(mask_b64_body(b));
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
            "headers": har_headers(&r.request_headers),
            "queryString": query,
            "cookies": [],
            "headersSize": -1,
            "bodySize": post_size,
        },
        "response": {
            "status": r.status.unwrap_or(0),
            "statusText": "",
            "httpVersion": http_version,
            "headers": har_headers(&r.response_headers),
            "cookies": [],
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
        let mime = r
            .request_headers
            .get("content-type")
            .and_then(|v| v.as_str())
            .unwrap_or("application/x-www-form-urlencoded")
            .to_string();
        entry["request"]["postData"] =
            json!({ "mimeType": mime, "text": mask_post_body(&mime, pd) });
    }
    if let Some(tid) = &r.target_id {
        entry["_targetId"] = json!(tid);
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