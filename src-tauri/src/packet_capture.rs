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

use std::collections::{HashMap, VecDeque};
use std::path::PathBuf;
use std::sync::Mutex;

use anyhow::{anyhow, Result};
use futures_util::{SinkExt, StreamExt};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use tokio::sync::{oneshot, watch};
use tokio_tungstenite::tungstenite::Message;

use crate::process::Tracker;

type WsStream = tokio_tungstenite::WebSocketStream<
    tokio_tungstenite::MaybeTlsStream<tokio::net::TcpStream>,
>;
type WsSink = futures_util::stream::SplitSink<WsStream, Message>;

const DEFAULT_BUFFER_SIZE: usize = 500;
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
    /// In-memory ring-buffer cap per profile.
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

#[derive(Clone, Debug, Serialize)]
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
    worker: Option<WorkerHandle>,
}

#[derive(Default)]
struct State {
    captures: HashMap<String, ProfileCapture>,
}

static STATE: std::sync::LazyLock<Mutex<State>> = std::sync::LazyLock::new(|| Mutex::new(State::default()));

fn with_capture<R>(profile_id: &str, f: impl FnOnce(&mut ProfileCapture) -> R) -> R {
    let mut st = STATE.lock().unwrap();
    let cap = st.captures.entry(profile_id.to_string()).or_default();
    f(cap)
}

fn capture_config(profile_id: &str) -> PacketCaptureConfig {
    with_capture(profile_id, |c| c.config.clone())
}
fn status_json(profile_id: &str) -> Value {
    let st = STATE.lock().unwrap();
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

fn push_record(profile_id: &str, rec: PacketRecord) {
    let persist_line = {
        let mut st = STATE.lock().unwrap();
        let cap = st.captures.entry(profile_id.to_string()).or_default();
        let cap_size = cap.config.buffer_size.max(1);
        cap.records.push_back(rec);
        while cap.records.len() > cap_size {
            cap.records.pop_front();
        }
        if cap.config.persist {
            cap.records.back().and_then(|r| serde_json::to_string(r).ok())
        } else {
            None
        }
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
}

// ======================= public config / query API =======================

pub fn status(profile_id: &str) -> Value {
    status_json(profile_id)
}

/// Apply a partial config patch and restart the worker so new settings take
/// effect (worst case a few ms of re-attach). Returns the fresh status.
pub fn configure(profile_id: &str, patch: &PacketCapturePatch) -> Result<Value> {
    if let Some(b) = patch.buffer_size {
        if b == 0 {
            return Err(anyhow!("buffer_size must be >= 1"));
        }
    }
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

/// List captured packets, newest first, with optional filters.
pub fn list(
    profile_id: &str,
    limit: Option<usize>,
    url: Option<&str>,
    status: Option<&str>,
    method: Option<&str>,
    r#type: Option<&str>,
) -> Value {
    let parsed_status = status.and_then(|s| s.trim().parse::<u16>().ok());
    let st = STATE.lock().unwrap();
    let mut out: Vec<PacketSummary> = Vec::new();
    if let Some(cap) = st.captures.get(profile_id) {
        for r in cap.records.iter().rev() {
            if let Some(u) = url {
                if !u.is_empty() && !r.url.to_lowercase().contains(&u.to_lowercase()) {
                    continue;
                }
            }
            if let Some(s) = parsed_status {
                if r.status != Some(s) {
                    continue;
                }
            }
            if let Some(m) = method {
                if !m.is_empty() && !r.method.eq_ignore_ascii_case(m) {
                    continue;
                }
            }
            if let Some(t) = r#type {
                if !t.is_empty() && !r.r#type.eq_ignore_ascii_case(t) {
                    continue;
                }
            }
            let body_bytes = r
                .body_text
                .as_ref()
                .map(|b| b.len())
                .or_else(|| r.response_body_b64.as_ref().map(|b| b.len()))
                .unwrap_or(0);
            out.push(PacketSummary {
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
            });
        }
    }
    if let Some(l) = limit {
        out.truncate(l);
    }
    json!({ "profile_id": profile_id, "count": out.len(), "packets": out })
}

/// One full record (headers + body). Errors with NOT_FOUND when absent.
pub fn get(profile_id: &str, id: &str) -> Result<Value> {
    let st = STATE.lock().unwrap();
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
        n
    });
    if let Some(path) = packets_jsonl(profile_id) {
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
    let mut st = STATE.lock().unwrap();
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
        let mut st = STATE.lock().unwrap();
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
            let mut n = self.shared.next_id.lock().unwrap();
            *n += 1;
            *n
        };
        let (tx, rx) = oneshot::channel();
        self.shared.pending.lock().unwrap().insert(id, tx);
        let mut msg = json!({ "id": id, "method": method, "params": params });
        if let Some(s) = session {
            msg["sessionId"] = json!(s);
        }
        self.sink
            .send(Message::Text(msg.to_string()))
            .await
            .map_err(|e| anyhow!("send {method}: {e}"))?;
        let resp = tokio::time::timeout(std::time::Duration::from_secs(10), rx)
            .await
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
                    if let Some(tx) = shared.pending.lock().unwrap().remove(&idv) {
                        let _ = tx.send(v);
                        continue;
                    }
                }
                let _ = event_tx.send(v);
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
                            let meta = sessions.get(session).cloned();
                            on_request_will_be_sent(&mut inflight, &cfg, session, meta, p);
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
        },
    );
}

fn on_response_received(inflight: &mut HashMap<String, Inflight>, session: &str, p: &Value) {
    let Some(request_id) = p.get("requestId").and_then(|x| x.as_str()) else { return };
    let key = format!("{session}::{request_id}");
    let Some(inf) = inflight.get_mut(&key) else { return };
    if let Some(resp) = p.get("response") {
        inf.status = resp.get("status").and_then(|x| x.as_u64()).map(|x| x as u16);
        inf.mime_type = resp.get("mimeType").and_then(|x| x.as_str()).map(str::to_string);
        inf.response_headers = resp.get("headers").cloned().unwrap_or(json!({}));
        if let Some(u) = resp.get("url").and_then(|x| x.as_str()) {
            inf.url = u.to_string();
        }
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
    let st = STATE.lock().unwrap();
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

    let mut entry = json!({
        "startedDateTime": r.ts,
        "time": -1,
        "request": {
            "method": r.method,
            "url": url,
            "httpVersion": "HTTP/1.1",
            "headers": har_headers(&r.request_headers),
            "queryString": query,
            "cookies": [],
            "headersSize": -1,
            "bodySize": post_size,
        },
        "response": {
            "status": r.status.unwrap_or(0),
            "statusText": "",
            "httpVersion": "HTTP/1.1",
            "headers": har_headers(&r.response_headers),
            "cookies": [],
            "content": content,
            "redirectURL": "",
            "headersSize": -1,
            "bodySize": resp_size,
        },
        "cache": {},
        "timings": { "blocked": -1, "dns": -1, "ssl": -1, "connect": -1, "send": 0, "wait": 0, "receive": 0 },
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