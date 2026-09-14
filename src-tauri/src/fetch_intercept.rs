//! CDP Fetch-domain request/response interception (方案B: 协议级拦截).
//!
//! A long-lived per-profile worker attaches to the page target and enables
//! the Fetch domain. Each paused request is matched against the profile's
//! rule table and either:
//!   - blocked            (Fetch.failRequest)
//!   - mocked             (Fetch.fulfillRequest, no server contact)
//!   - continued with request edits (Fetch.continueRequest)
//!   - continued as-is
//! Response-stage interception (Fetch.continueResponse) rewrites a real
//! response's status/headers, so protocol-level response rewrites work even
//! for requests the page JS hook (方案A) cannot see (navigations, images,
//! scripts, XHR/fetch internals). Chromium 152 removed the body override
//! from continueResponse, so replacement bodies are served at the Request
//! stage via Fetch.fulfillRequest (synthetic response, no server round-trip).
//!
//! Rules live in backend memory for the process lifetime (like init scripts),
//! and a worker is re-spawned on launch, so profile stop/start keeps working
//! while this backend process is alive. One worker covers the first page
//! target (same attach semantics as the rest of cdp_min).

use std::collections::{HashMap, HashSet};
use std::sync::Mutex;

use anyhow::{anyhow, Result};
use base64::Engine as _;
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

// ======================= rule model =======================

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct RequestMod {
    /// Rewrite the request URL.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub url: Option<String>,
    /// Rewrite the request method.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub method: Option<String>,
    /// Header overrides / additions (case-insensitive override of originals).
    #[serde(default, skip_serializing_if = "HashMap::is_empty")]
    pub headers: HashMap<String, String>,
    /// Replace the POST body (only takes effect on requests with a body).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub post_data: Option<String>,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct ResponseMod {
    /// Replacement HTTP status for a real (non-mock) response.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub status: Option<u16>,
    /// Extra/override response headers.
    #[serde(default, skip_serializing_if = "HashMap::is_empty")]
    pub headers: HashMap<String, String>,
    /// Convenience Content-Type override (merged into headers).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub content_type: Option<String>,
    /// Exact replacement body (UTF-8). Takes precedence over the original body.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub body: Option<String>,
    /// Mock payload: fulfill the request without contacting the server.
    /// When set, this wins over `body` and no real request is sent.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub mock: Option<Value>,
    /// Status used for mock mode (default 200).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub mock_status: Option<u16>,
}

impl ResponseMod {
    /// Whether this rule needs the Fetch Response stage enabled (it touches a
    /// real response: status/headers/body). Pure mocks happen at the Request
    /// stage via fulfillRequest and do not need it.
    fn needs_response_stage(&self) -> bool {
        // Only status/header rewrites touch the real response. Replacement
        // bodies (body/mock) are served synthetically at the Request stage
        // via fulfillRequest - Chromium 152 does not support body overrides on
        // Fetch.continueResponse.
        self.status.is_some() || !self.headers.is_empty() || self.content_type.is_some()
    }
}

/// Accept `block` as a CDP error-reason string or a boolean. `true` maps to
/// the default CDP reason so the documented `"block": true` form keeps
/// working, while `false`/`null`/absent all mean "no block".
fn de_opt_block_reason<'de, D>(deserializer: D) -> std::result::Result<Option<String>, D::Error>
where
    D: serde::Deserializer<'de>,
{
    use serde::de::Error as _;
    match Option::<Value>::deserialize(deserializer)? {
        None | Some(Value::Null) => Ok(None),
        Some(Value::String(s)) => {
            let s = s.trim().to_string();
            Ok(if s.is_empty() { None } else { Some(s) })
        }
        Some(Value::Bool(true)) => Ok(Some("BlockedByClient".to_string())),
        Some(Value::Bool(false)) => Ok(None),
        Some(other) => Err(D::Error::custom(format!(
            "block must be a boolean or a CDP error-reason string, got {other}"
        ))),
    }
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct NetRule {
    /// Stable unique id (upsert key).
    pub id: String,
    /// URL glob; `*` is a wildcard. No wildcard = substring match.
    pub url: String,
    /// Optional method filter; case-insensitive. Empty/None = all methods.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub method: Option<String>,
    /// If set, the request is aborted. Accepts either a CDP errorReason
    /// string (e.g. "BlockedByClient", "Failed", "Aborted"; anything
    /// unrecognised is normalised to "BlockedByClient") or a boolean, so both
    /// the UI's `"block": "BlockedByClient"` and the documented/tested
    /// `"block": true` forms round-trip. `false`/`null` means "no block".
    /// Takes precedence over edits/mocks.
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "de_opt_block_reason"
    )]
    pub block: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub request: Option<RequestMod>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub response: Option<ResponseMod>,
}

// ======================= backend state =======================

struct WorkerHandle {
    cancel: watch::Sender<bool>,
    task: tokio::task::JoinHandle<()>,
}

#[derive(Default)]
struct State {
    rules: HashMap<String, Vec<NetRule>>,
    /// Per-profile data-saver (省流) mode: "images" | "images_video" |
    /// "images_video_font". Absent = off (nothing blocked).
    save_data: HashMap<String, String>,
    workers: HashMap<String, WorkerHandle>,
}

static STATE: std::sync::LazyLock<Mutex<State>> =
    std::sync::LazyLock::new(|| Mutex::new(State::default()));

fn rules_snapshot(profile_id: &str) -> Vec<NetRule> {
    STATE
        .lock()
        .unwrap()
        .rules
        .get(profile_id)
        .cloned()
        .unwrap_or_default()
}

/// First rule (insertion order wins) that matches the request.
fn match_rule(profile_id: &str, url: &str, method: &str) -> Option<NetRule> {
    STATE
        .lock()
        .unwrap()
        .rules
        .get(profile_id)?
        .iter()
        .find(|r| {
            if let Some(m) = &r.method {
                if !m.eq_ignore_ascii_case(method) {
                    return false;
                }
            }
            url_match(&r.url, url)
        })
        .cloned()
}

/// URL glob matching: empty pattern or "*" matches everything; a pattern
/// without "*" is a plain substring match; with "*" each segment must appear
/// in order, and only the first/last non-empty segments anchor the ends.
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
        let found = match url[pos..].find(*part) {
            Some(idx) => idx,
            None => return false,
        };
        // First non-empty segment must anchor at the start of the URL.
        if i == 0 && found != 0 {
            return false;
        }
        pos += found + part.len();
    }
    // Last non-empty segment must anchor at the end of the URL.
    if let Some(last) = parts.last() {
        if !last.is_empty() && pos != url.len() {
            return false;
        }
    }
    true
}

// ======================= public rule API =======================

pub fn list_rules(profile_id: &str) -> Result<Value> {
    let rules = rules_snapshot(profile_id);
    Ok(json!({
        "profile_id": profile_id,
        "count": rules.len(),
        "rules": rules,
    }))
}

/// Add or replace a rule. After the mutation the per-profile worker is
/// restarted so Fetch.enable patterns (Request/Response stage) reflect the
/// new rule set. Rules are advisory in-memory state, not persisted.
pub fn set_rule(profile_id: &str, rule: &NetRule) -> Result<Value> {
    if rule.id.trim().is_empty() {
        return Err(anyhow!("rule id must not be empty"));
    }
    if rule.url.trim().is_empty() {
        return Err(anyhow!("rule url must not be empty"));
    }
    if rule.block.is_none() && rule.request.is_none() && rule.response.is_none() {
        return Err(anyhow!("rule needs block/request/response side effects"));
    }
    let (count, upserted) = {
        let mut st = STATE.lock().unwrap();
        let list = st.rules.entry(profile_id.to_string()).or_default();
        let existed = list.iter().any(|r| r.id == rule.id);
        list.retain(|r| r.id != rule.id);
        list.push(rule.clone());
        (list.len(), existed)
    };
    refresh_worker(profile_id);
    Ok(json!({ "ok": true, "upserted": upserted, "count": count, "rule": rule }))
}

pub fn remove_rule(profile_id: &str, id: &str) -> Result<Value> {
    let (removed, remaining) = {
        let mut st = STATE.lock().unwrap();
        let list = st
            .rules
            .get_mut(profile_id)
            .ok_or_else(|| anyhow!("no rules for profile {profile_id}"))?;
        let before = list.len();
        list.retain(|r| r.id != id);
        let removed = before != list.len();
        let remaining = list.len();
        if remaining == 0 {
            st.rules.remove(profile_id);
        }
        (removed, remaining)
    };
    refresh_worker(profile_id);
    Ok(json!({ "ok": true, "removed": removed, "remaining": remaining }))
}

pub fn clear_rules(profile_id: &str) -> Result<Value> {
    let removed = {
        let mut st = STATE.lock().unwrap();
        st.rules.remove(profile_id).map(|v| v.len()).unwrap_or(0)
    };
    // Keep the worker alive: the global public-asset cache still needs it.
    refresh_worker(profile_id);
    Ok(json!({ "ok": true, "removed": removed }))
}

// ======================= data-saver (省流) mode =======================

/// Persist the profile's data-saver mode in backend memory and (re)start the
/// interception worker only when it actually changed. Modes:
///   "off" | "images" | "images_video" | "images_video_font".
/// Blocks matching CDP resource types (Image/Imageset/Media/Font) at the
/// Fetch pause, so pages keep working while heavy payloads stop downloading.
pub fn set_save_data(profile_id: &str, mode: &str) -> Result<Value> {
    let m = mode.trim().to_string();
    if !matches!(m.as_str(), "off" | "" | "images" | "images_video" | "images_video_font") {
        return Err(anyhow!("invalid save-data mode: {mode}"));
    }
    let changed = {
        let mut st = STATE.lock().unwrap();
        let next: Option<String> = if m.is_empty() || m == "off" {
            None
        } else {
            Some(m)
        };
        let cur = st.save_data.get(profile_id).cloned();
        if cur != next {
            match &next {
                Some(nm) => {
                    st.save_data.insert(profile_id.to_string(), nm.clone());
                }
                None => {
                    st.save_data.remove(profile_id);
                }
            }
            true
        } else {
            false
        }
    };
    if changed {
        refresh_worker(profile_id);
    }
    Ok(json!({
        "ok": true,
        "profile_id": profile_id,
        "save_data": save_data_mode(profile_id).unwrap_or_else(|| "off".to_string()),
    }))
}

/// Current live data-saver mode for a profile; None = off.
pub fn save_data_mode(profile_id: &str) -> Option<String> {
    STATE.lock().unwrap().save_data.get(profile_id).cloned()
}

/// Does `mode` block this CDP resource type? Scripts, stylesheets, XHR/fetch,
/// documents, websockets and manifests are never touched.
fn save_data_blocks(mode: &str, resource_type: &str) -> bool {
    let is_image = matches!(resource_type, "Image" | "Imageset");
    let is_media = resource_type == "Media";
    let is_font = resource_type == "Font";
    match mode {
        "images" => is_image,
        "images_video" => is_image || is_media,
        "images_video_font" => is_image || is_media || is_font,
        _ => false,
    }
}


// ======================= worker lifecycle =======================

/// (Re)start the worker for a profile if it has rules; stop it otherwise.
/// Called after every rule mutation and on profile launch.
fn refresh_worker(profile_id: &str) {
    stop_worker(profile_id);
    maybe_spawn_worker(profile_id);
}

/// Spawn a worker if this profile has no worker yet.
/// Safe to call on every launch: no-op when the worker is already alive.
pub fn maybe_spawn_worker(profile_id: &str) {
    // The global public-asset cache (白名单静态资源跨项目共享) is always on
    // for every running profile, so a worker is always spawned. Rules and the
    // per-profile data-saver merely add interception on top of it.
    let mut st = STATE.lock().unwrap();
    if st.workers.contains_key(profile_id) {
        return;
    }
    let (tx, rx) = watch::channel(false);
    let pid = profile_id.to_string();
    let task_pid = pid.clone();
    let task = tokio::spawn(async move {
        run_worker(task_pid, rx).await;
    });
    st.workers.insert(pid, WorkerHandle { cancel: tx, task });
}

/// Stop the worker for a profile (call on profile exit or rule clear).
/// Aborts the task so a re-spawn never races the old Fetch session.
pub fn stop_worker(profile_id: &str) {
    let handle = {
        let mut st = STATE.lock().unwrap();
        st.workers.remove(profile_id)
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
                eprintln!("[net-intercept] worker {profile_id}: {e}");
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
    session: String,
    profile_id: String,
}

impl Worker {
    async fn call(&mut self, method: &str, params: Value) -> Result<Value> {
        let id = {
            let mut n = self.shared.next_id.lock().unwrap();
            *n += 1;
            *n
        };
        let (tx, rx) = oneshot::channel();
        self.shared.pending.lock().unwrap().insert(id, tx);
        let msg = json!({ "id": id, "method": method, "params": params, "sessionId": self.session });
        self.sink
            .send(Message::Text(msg.to_string()))
            .await
            .map_err(|e| anyhow!("send {method}: {e}"))?;
        let resp = rx.await.map_err(|_| anyhow!("no CDP response for {method}"))?;
        if let Some(err) = resp.get("error") {
            return Err(anyhow!("CDP {method}: {err}"));
        }
        Ok(resp.get("result").cloned().unwrap_or(json!({})))
    }
}

async fn worker_once(profile_id: &str, cancel: &mut watch::Receiver<bool>) -> Result<()> {
    let cdp = Tracker::shared()
        .cdp(profile_id)
        .ok_or_else(|| anyhow!("profile not running with CDP"))?;
    let (ws, _) = tokio_tungstenite::connect_async(&cdp.web_socket_debugger_url)
        .await
        .map_err(|e| anyhow!("connect: {e}"))?;
    let (mut sink, mut stream) = ws.split();

    // Attach to the first page target (flatten), like cdp_min::attach.
    let session = {
        let id = 1u64;
        let msg = json!({ "id": id, "method": "Target.getTargets", "params": {} });
        sink.send(Message::Text(msg.to_string())).await?;
        let v = recv_response(&mut stream, id).await?;
        let list = v
            .pointer("/result/targetInfos")
            .and_then(|x| x.as_array())
            .ok_or_else(|| anyhow!("no targetInfos"))?;
        let target_id = list
            .iter()
            .find(|t| t.get("type").and_then(|x| x.as_str()) == Some("page"))
            .and_then(|t| t.get("targetId").and_then(|x| x.as_str()))
            .ok_or_else(|| anyhow!("no page target"))?;
        let msg = json!({
            "id": 2,
            "method": "Target.attachToTarget",
            "params": { "targetId": target_id, "flatten": true }
        });
        sink.send(Message::Text(msg.to_string())).await?;
        let v = recv_response(&mut stream, 2).await?;
        v.pointer("/result/sessionId")
            .and_then(|x| x.as_str())
            .map(str::to_string)
            .ok_or_else(|| anyhow!("attach returned no sessionId"))?
    };

    // Enable Fetch at the Request stage only. Chromium 152 pauses an
    // individual request at the Response stage only when interceptResponse:
    // true is passed on continueRequest, so a global "Response" pattern is
    // neither required nor used. Mocks/replacement bodies are handled at the
    // Request stage.
    let patterns = vec![json!({ "urlPattern": "*", "requestStage": "Request" })];
    {
        let msg = json!({
            "id": 3,
            "method": "Fetch.enable",
            "params": { "patterns": patterns },
            "sessionId": session
        });
        sink.send(Message::Text(msg.to_string())).await?;
        let _ = recv_response(&mut stream, 3).await?;
    }

    // Reader task: route command responses -> oneshots, events -> channel.
    let shared = std::sync::Arc::new(Shared {
        pending: Mutex::new(HashMap::new()),
        next_id: Mutex::new(3),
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

    let mut worker = Worker {
        sink,
        shared,
        session,
        profile_id: profile_id.to_string(),
    };
    let mut pending_resp: HashMap<String, ResponseMod> = HashMap::new();
    // Requests we opted into the Response stage only to capture a global-cache
    // entry (whitelisted public CDN static assets); no rule rewrite attached.
    let mut pending_cache: HashSet<String> = HashSet::new();

    loop {
        tokio::select! {
            _ = cancel.changed() => return Ok(()),
            ev = event_rx.recv() => {
                let Some(ev) = ev else { return Err(anyhow!("event channel closed")) };
                if ev.get("method").and_then(|m| m.as_str()) == Some("Fetch.requestPaused") {
                    handle_paused(&mut worker, &mut pending_resp, &mut pending_cache, ev).await;
                }
            }
        }
    }
}

async fn recv_response(
    stream: &mut futures_util::stream::SplitStream<WsStream>,
    id: u64,
) -> Result<Value> {
    let deadline = tokio::time::Instant::now() + std::time::Duration::from_secs(15);
    loop {
        let msg = tokio::time::timeout_at(deadline, stream.next())
            .await
            .map_err(|_| anyhow!("timeout waiting for response {id}"))?
            .ok_or_else(|| anyhow!("ws closed waiting for {id}"))??;
        let Message::Text(text) = msg else { continue };
        let Ok(v) = serde_json::from_str::<Value>(&text) else { continue };
        if v.get("id").and_then(|x| x.as_u64()) == Some(id) {
            if let Some(err) = v.get("error") {
                return Err(anyhow!("CDP error: {err}"));
            }
            return Ok(v);
        }
    }
}

// ======================= pause handling =======================

async fn handle_paused(
    w: &mut Worker,
    pending_resp: &mut HashMap<String, ResponseMod>,
    pending_cache: &mut HashSet<String>,
    ev: Value,
) {
    let Some(params) = ev.get("params") else { return };
    let Some(request_id) = params
        .get("requestId")
        .and_then(|v| v.as_str())
        .map(str::to_string)
    else {
        return;
    };
    // Chromium 152 events carry no stage field: a pause at the Response
    // stage is identified by presence of responseStatusCode/responseStatusText/
    // responseHeaders/responseErrorReason.
    let is_response_stage = params.get("responseStatusCode").is_some()
        || params.get("responseStatusText").is_some()
        || params.get("responseHeaders").is_some()
        || params.get("responseErrorReason").is_some();

    // ---- Response stage: rewrite a real response that we queued upstream ----
    if is_response_stage {
        if let Some(plan) = pending_resp.remove(&request_id) {
            apply_response_plan(w, &request_id, &plan, &params).await;
        } else if pending_cache.remove(&request_id) {
            // Global-cache write-back: capture the whitelisted static body so
            // the next profile (any project) can serve it without a download.
            capture_public_cache(w, &request_id, &params).await;
        } else {
            // No rewrite queued for this response — let it through untouched.
            let _ = w
                .call("Fetch.continueResponse", json!({ "requestId": request_id }))
                .await;
        }
        return;
    }

    // ---- Request stage ----
    let Some(req) = params.get("request") else {
        let _ = w
            .call("Fetch.continueRequest", json!({ "requestId": request_id }))
            .await;
        return;
    };
    let url = req.get("url").and_then(|v| v.as_str()).unwrap_or("");
    let method = req.get("method").and_then(|v| v.as_str()).unwrap_or("GET");

    // Bound the pending-response table (leaks happen when a request never
    // reaches the Response stage: cache hits, aborted, etc.).
    if pending_resp.len() > 1024 {
        pending_resp.clear();
    }

    // 0) Data-saver (省流) interception: block by CDP resource type
    //    before URL-rule matching. Only heavy payloads are blocked (Image,
    //    Imageset, Media, Font); scripts, stylesheets, XHR/fetch, documents
    //    and websockets are never touched.
    if let Some(mode) = save_data_mode(&w.profile_id) {
        if let Some(rt) = params.get("resourceType").and_then(|v| v.as_str()) {
            if save_data_blocks(&mode, rt) {
                let _ = w
                    .call(
                        "Fetch.failRequest",
                        json!({ "requestId": request_id, "errorReason": "BlockedByClient" }),
                    )
                    .await;
                return;
            }
        }
    }

    let Some(rule) = match_rule(&w.profile_id, url, method) else {
        // No user rule: fall back to the global public-asset cache, which
        // serves whitelisted static CDN resources from a cross-project shared
        // disk cache, or captures them on first fetch for later reuse.
        handle_public_cache(w, pending_cache, &request_id, &params, url, method).await;
        return;
    };

    // 1) block
    if let Some(reason) = &rule.block {
        let reason = normalize_error_reason(reason);
        let _ = w
            .call(
                "Fetch.failRequest",
                json!({ "requestId": request_id, "errorReason": reason }),
            )
            .await;
        return;
    }

    // 2) mock / replacement body (no server contact)
    if let Some(resp) = &rule.response {
        if let Some(mock) = &resp.mock {
            fulfill_mock(w, &request_id, resp, mock).await;
            return;
        }
        if let Some(body) = &resp.body {
            fulfill_mock(w, &request_id, resp, &Value::String(body.clone())).await;
            return;
        }
    }

    // 3) request edits + (optionally) queue a real-response rewrite
    let mut params_cont = json!({ "requestId": request_id });
    if let Some(rm) = &rule.request {
        apply_request_mod(&mut params_cont, req, rm);
    }
    if let Some(plan) = rule.response.as_ref().filter(|r| r.needs_response_stage()) {
        pending_resp.insert(request_id.clone(), plan.clone());
        // Opt this single request into Response-stage interception.
        params_cont["interceptResponse"] = json!(true);
    }
    let _ = w.call("Fetch.continueRequest", params_cont).await;
}

// ======================= global public-asset cache =======================

/// Request-stage handling for the cross-project shared public-asset cache.
/// Only whitelisted static GETs are eligible:
///   - HIT  -> Fetch.fulfillRequest with the cached body (no server contact).
///   - MISS -> continueRequest + interceptResponse:true, then capture the real
///             body at the Response stage for the next profile to reuse.
/// Anything outside the whitelist is continued untouched.
async fn handle_public_cache(
    w: &mut Worker,
    pending_cache: &mut HashSet<String>,
    request_id: &str,
    params: &Value,
    url: &str,
    method: &str,
) {
    let rt = params.get("resourceType").and_then(|v| v.as_str()).unwrap_or("");
    if !crate::public_cache::eligible(url, method, rt) {
        let _ = w
            .call("Fetch.continueRequest", json!({ "requestId": request_id }))
            .await;
        return;
    }
    match crate::public_cache::lookup(url) {
        Some(resp) => {
            crate::public_cache::bump_hit(resp.body.len() as u64);
            fulfill_from_cache(w, request_id, &resp).await;
        }
        None => {
            crate::public_cache::bump_miss();
            if pending_cache.len() > 1024 {
                pending_cache.clear();
            }
            pending_cache.insert(request_id.to_string());
            let _ = w
                .call(
                    "Fetch.continueRequest",
                    json!({
                        "requestId": request_id,
                        "interceptResponse": true,
                    }),
                )
                .await;
        }
    }
}

/// Serve a cached response without contacting the server. Whitelisted headers
/// are replayed; CORS + a cache marker are added so the page keeps working.
async fn fulfill_from_cache(
    w: &mut Worker,
    request_id: &str,
    resp: &crate::public_cache::CachedResponse,
) {
    let mut headers: Vec<Value> = resp
        .entry
        .headers
        .iter()
        .map(|[n, v]| json!({ "name": n, "value": v }))
        .collect();
    if !headers.iter().any(|h| {
        h.get("name")
            .and_then(|n| n.as_str())
            .map(|n| n.eq_ignore_ascii_case("access-control-allow-origin"))
            .unwrap_or(false)
    }) {
        headers.push(json!({ "name": "Access-Control-Allow-Origin", "value": "*" }));
    }
    headers.push(json!({ "name": "X-Forxy-Cache", "value": "HIT" }));
    let body_b64 = base64::engine::general_purpose::STANDARD.encode(&resp.body);
    let _ = w
        .call(
            "Fetch.fulfillRequest",
            json!({
                "requestId": request_id,
                "responseCode": resp.entry.status,
                "responseHeaders": headers,
                "body": body_b64,
            }),
        )
        .await;
}

/// Response-stage write-back: fetch the real body of a whitelisted static
/// request and store it in the global cache. Every failure falls back to
/// continueResponse so the page never hangs.
async fn capture_public_cache(w: &mut Worker, request_id: &str, params: &Value) {
    let url = params
        .pointer("/request/url")
        .and_then(|v| v.as_str())
        .unwrap_or("");
    let status = params
        .get("responseStatusCode")
        .and_then(|v| v.as_u64())
        .unwrap_or(0) as u16;
    let rt = params.get("resourceType").and_then(|v| v.as_str()).unwrap_or("");
    // Only 200 static GETs from the whitelist are cachable; re-validate at the
    // Response stage with the real response in hand.
    if status != 200 || !crate::public_cache::eligible(url, "GET", rt) {
        let _ = w
            .call("Fetch.continueResponse", json!({ "requestId": request_id }))
            .await;
        return;
    }
    let headers = params
        .get("responseHeaders")
        .and_then(|v| v.as_array())
        .cloned()
        .unwrap_or_default();
    // Skip responses that set cookies before paying for getResponseBody.
    if headers.iter().any(|h| {
        h.get("name")
            .and_then(|n| n.as_str())
            .map(|n| n.eq_ignore_ascii_case("set-cookie"))
            .unwrap_or(false)
    }) {
        let _ = w
            .call("Fetch.continueResponse", json!({ "requestId": request_id }))
            .await;
        return;
    }
    let body = match w
        .call("Fetch.getResponseBody", json!({ "requestId": request_id }))
        .await
    {
        Ok(v) => {
            let raw = v.get("body").and_then(|b| b.as_str()).unwrap_or("");
            let is_b64 = v
                .get("base64Encoded")
                .and_then(|b| b.as_bool())
                .unwrap_or(false);
            if is_b64 {
                base64::engine::general_purpose::STANDARD
                    .decode(raw)
                    .unwrap_or_default()
            } else {
                raw.as_bytes().to_vec()
            }
        }
        Err(_) => Vec::new(),
    };
    if !body.is_empty() {
        if crate::public_cache::store(url, status, &headers, &body).unwrap_or(false) {
            crate::public_cache::bump_stored();
        }
    }
    let _ = w
        .call("Fetch.continueResponse", json!({ "requestId": request_id }))
        .await;
}

/// Map any user-supplied block value onto the CDP errorReason enum so
/// `Fetch.failRequest` never rejects a rule and leaves the request paused.
fn normalize_error_reason(v: &str) -> &str {
    const VALID: &[&str] = &[
        "Failed",
        "Aborted",
        "TimedOut",
        "AccessDenied",
        "ConnectionClosed",
        "ConnectionReset",
        "ConnectionRefused",
        "ConnectionAborted",
        "ConnectionFailed",
        "NameNotResolved",
        "InternetDisconnected",
        "AddressUnreachable",
        "BlockedByClient",
        "BlockedByResponse",
    ];
    let t = v.trim();
    if VALID.iter().any(|x| *x == t) {
        t
    } else {
        "BlockedByClient"
    }
}

/// Normalize the original request headers into the HeaderEntry[] array that
/// Fetch.continueRequest expects. Chromium 152 delivers request.headers as
/// an object map ({"Accept": "*/*", ...}), not an array.
fn normalize_request_headers(
    req_headers: Option<&Value>,
    overrides: &HashMap<String, String>,
) -> Vec<Value> {
    let mut headers: Vec<Value> = Vec::new();
    match req_headers {
        Some(Value::Array(arr)) => {
            for h in arr {
                let name = h.get("name").and_then(|n| n.as_str()).unwrap_or("");
                if name.is_empty() || overrides.keys().any(|k| k.eq_ignore_ascii_case(name)) {
                    continue;
                }
                headers.push(h.clone());
            }
        }
        Some(Value::Object(map)) => {
            for (k, v) in map {
                if overrides.keys().any(|kk| kk.eq_ignore_ascii_case(k)) {
                    continue;
                }
                headers.push(json!({ "name": k, "value": v.as_str().unwrap_or("") }));
            }
        }
        _ => {}
    }
    headers
}

/// Merge original request headers + overrides, then set url/method/postData.
fn apply_request_mod(out: &mut Value, req: &Value, rm: &RequestMod) {
    if let Some(u) = &rm.url {
        if !u.is_empty() {
            out["url"] = json!(u);
        }
    }
    if let Some(m) = &rm.method {
        if !m.is_empty() {
            out["method"] = json!(m);
        }
    }
    if let Some(pd) = &rm.post_data {
        // postData is a CDP "binary" field: base64 on the wire.
        out["postData"] = json!(base64::engine::general_purpose::STANDARD.encode(pd.as_bytes()));
    }
    if rm.headers.is_empty() {
        return;
    }
    // continueRequest headers REPLACE the original set, so start from the
    // originals (object map on Chromium 152) and add the overrides.
    let mut headers = normalize_request_headers(req.get("headers"), &rm.headers);
    for (k, v) in &rm.headers {
        headers.push(json!({ "name": k, "value": v }));
    }
    if !headers.is_empty() {
        out["headers"] = json!(headers);
    }
}

/// Serve a mock response without contacting the server.
async fn fulfill_mock(w: &mut Worker, request_id: &str, resp: &ResponseMod, mock: &Value) {
    let code = resp.mock_status.unwrap_or(200);
    let body_str = match mock {
        Value::String(s) => s.clone(),
        other => serde_json::to_string(other).unwrap_or_else(|_| "null".to_string()),
    };
    let default_ct = if mock.is_string() {
        let s = body_str.trim_start();
        if s.starts_with('{') || s.starts_with('[') {
            "application/json; charset=utf-8"
        } else {
            "text/plain; charset=utf-8"
        }
    } else {
        "application/json; charset=utf-8"
    };
    let mut headers: Vec<Value> = vec![json!({ "name": "Content-Type", "value": default_ct })];
    for (k, v) in &resp.headers {
        replace_header(&mut headers, k, v);
    }
    if let Some(ct) = &resp.content_type {
        replace_header(&mut headers, "Content-Type", ct);
    }
    let body_b64 = base64::engine::general_purpose::STANDARD.encode(body_str.as_bytes());
    let _ = w
        .call(
            "Fetch.fulfillRequest",
            json!({
                "requestId": request_id,
                "responseCode": code,
                "responseHeaders": headers,
                "body": body_b64,
            }),
        )
        .await;
}

/// Compute the (status, headers) pair for continueResponse. Chromium 152
/// rejects overriding one without the other ("Cannot override only status or
/// headers"), so status and headers are always sent together; the original
/// body is preserved because continueResponse has no body override.
fn build_response_override(
    original_status: Option<u16>,
    original_headers: Option<&Value>,
    plan: &ResponseMod,
) -> (u16, Vec<Value>) {
    let status = plan.status.unwrap_or(original_status.unwrap_or(200));
    let mut headers: Vec<Value> = Vec::new();
    match original_headers {
        Some(Value::Array(arr)) => {
            for h in arr {
                if let Some(name) = h.get("name").and_then(|n| n.as_str()) {
                    if !plan.headers.keys().any(|k| k.eq_ignore_ascii_case(name)) {
                        headers.push(h.clone());
                    }
                }
            }
        }
        _ => {}
    }
    for (k, v) in &plan.headers {
        replace_header(&mut headers, k, v);
    }
    if let Some(ct) = &plan.content_type {
        replace_header(&mut headers, "Content-Type", ct);
    }
    (status, headers)
}

/// Rewrite a real response's status/headers (original body is preserved).
async fn apply_response_plan(
    w: &mut Worker,
    request_id: &str,
    plan: &ResponseMod,
    params: &Value,
) {
    // An errored original response has nothing to rewrite - let it through so
    // the page observes the failure instead of hanging.
    if params.get("responseErrorReason").is_some() && params.get("responseStatusCode").is_none() {
        let _ = w
            .call("Fetch.continueResponse", json!({ "requestId": request_id }))
            .await;
        return;
    }
    let (status, headers) = build_response_override(
        params
            .get("responseStatusCode")
            .and_then(|v| v.as_u64())
            .map(|v| v as u16),
        params.get("responseHeaders"),
        plan,
    );
    let _ = w
        .call(
            "Fetch.continueResponse",
            json!({
                "requestId": request_id,
                "responseCode": status,
                "responseHeaders": headers,
            }),
        )
        .await;
}

fn replace_header(headers: &mut Vec<Value>, name: &str, value: &str) {
    headers.retain(|h| {
        !h.get("name")
            .and_then(|n| n.as_str())
            .map(|n| n.eq_ignore_ascii_case(name))
            .unwrap_or(false)
    });
    headers.push(json!({ "name": name, "value": value }));
}

// ======================= tests =======================

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn url_match_substring() {
        assert!(url_match("example.com", "https://example.com/path"));
        assert!(!url_match("example.com", "https://other.org/path"));
        assert!(url_match("", "https://anything/x"));
        assert!(url_match("*", "https://anything/x"));
    }

    #[test]
    fn url_match_glob() {
        assert!(url_match("https://api.*.com/*", "https://api.x.com/a"));
        assert!(url_match("https://api.*.com/*", "https://api.x.com/a/b?c=1"));
        assert!(!url_match("https://api.*.com/*", "https://other.x.com/a"));
        assert!(!url_match("https://api.*.com/*", "https://api.x.com"));
        assert!(url_match("*.jpg", "https://cdn.example.com/a.jpg"));
        assert!(!url_match("*.jpg", "https://cdn.example.com/a.png"));
        assert!(url_match("https://a.com/start*", "https://a.com/start"));
        assert!(url_match("https://a.com/start*", "https://a.com/start_of_long_path"));
        assert!(url_match("https://a.com/*/end", "https://a.com/x/y/end"));
    }

    #[test]
    fn rule_json_roundtrip() {
        let raw = serde_json::json!({
            "id": "r1",
            "url": "https://api.example.com/*",
            "method": "POST",
            "request": { "headers": { "X-Fx": "1" }, "post_data": "a=1" },
            "response": { "body": "{\"ok\":true}", "status": 201, "content_type": "application/json" }
        });
        let rule: NetRule = serde_json::from_value(raw).unwrap();
        assert_eq!(rule.method.as_deref(), Some("POST"));
        let req = rule.request.unwrap();
        assert_eq!(req.headers.get("X-Fx").map(|s| s.as_str()), Some("1"));
        let resp = rule.response.unwrap();
        assert!(resp.needs_response_stage());
        assert_eq!(resp.status, Some(201));
    }

    #[test]
    fn mock_does_not_need_response_stage() {
        let raw = serde_json::json!({
            "id": "m1",
            "url": "https://x.com/*",
            "response": { "mock": { "ok": true } }
        });
        let rule: NetRule = serde_json::from_value(raw).unwrap();
        let resp = rule.response.unwrap();
        assert!(!resp.needs_response_stage());
    }

    #[test]
    fn block_accepts_bool_and_string() {
        let as_bool: NetRule = serde_json::from_value(serde_json::json!({
            "id": "b-true",
            "url": "https://x.com/*",
            "block": true
        }))
        .unwrap();
        assert_eq!(as_bool.block.as_deref(), Some("BlockedByClient"));

        let as_false: NetRule = serde_json::from_value(serde_json::json!({
            "id": "b-false",
            "url": "https://x.com/*",
            "block": false
        }))
        .unwrap();
        assert!(as_false.block.is_none());

        let as_string: NetRule = serde_json::from_value(serde_json::json!({
            "id": "b-str",
            "url": "https://x.com/*",
            "block": "Aborted"
        }))
        .unwrap();
        assert_eq!(as_string.block.as_deref(), Some("Aborted"));
    }

    #[test]
    fn normalize_error_reason_maps_unknown() {
        assert_eq!(normalize_error_reason("BlockedByClient"), "BlockedByClient");
        assert_eq!(normalize_error_reason("blah"), "BlockedByClient");
        assert_eq!(normalize_error_reason("  Aborted  "), "Aborted");
    }

    #[test]
    fn body_alone_does_not_need_response_stage() {
        let raw = serde_json::json!({
            "id": "b1",
            "url": "https://x.com/*",
            "response": { "body": "{\"ok\":true}" }
        });
        let rule: NetRule = serde_json::from_value(raw).unwrap();
        let resp = rule.response.unwrap();
        assert!(!resp.needs_response_stage());
        // status/headers do
        let raw2 = serde_json::json!({
            "id": "b2",
            "url": "https://x.com/*",
            "response": { "headers": { "X-T": "1" } }
        });
        let rule2: NetRule = serde_json::from_value(raw2).unwrap();
        assert!(rule2.response.unwrap().needs_response_stage());
    }

    #[test]
    fn normalize_request_headers_object_map() {
        let req = json!({ "headers": { "Accept": "*/*", "X-Orig": "1" } });
        let mut overrides = HashMap::new();
        overrides.insert("x-orig".to_string(), "2".to_string());
        let out = normalize_request_headers(req.get("headers"), &overrides);
        let names: Vec<&str> = out
            .iter()
            .filter_map(|h| h.get("name").and_then(|n| n.as_str()))
            .collect();
        assert_eq!(names, vec!["Accept"]);
    }

    #[test]
    fn normalize_request_headers_array_form() {
        let req = json!({ "headers": [{ "name": "Accept", "value": "*/*" }] });
        let out = normalize_request_headers(req.get("headers"), &HashMap::new());
        assert_eq!(out.len(), 1);
    }

    #[test]
    fn build_response_override_pairs_status_and_headers() {
        let plan = ResponseMod {
            status: Some(503),
            headers: HashMap::new(),
            content_type: None,
            ..Default::default()
        };
        let orig_hdrs = json!([
            { "name": "Content-Type", "value": "application/json" },
            { "name": "X-Orig", "value": "yes" }
        ]);
        let (status, headers) = build_response_override(Some(200), Some(&orig_hdrs), &plan);
        assert_eq!(status, 503);
        assert!(
            headers.iter().any(|h| h.get("name").and_then(|n| n.as_str()) == Some("Content-Type")),
            "original content-type preserved"
        );
        assert!(headers.iter().any(|h| h.get("name").and_then(|n| n.as_str()) == Some("X-Orig")));

        // headers-only keeps the original status
        let mut m = HashMap::new();
        m.insert("X-New".to_string(), "1".to_string());
        let plan2 = ResponseMod {
            headers: m,
            ..Default::default()
        };
        let (status2, headers2) = build_response_override(Some(200), Some(&orig_hdrs), &plan2);
        assert_eq!(status2, 200);
        assert!(headers2.iter().any(|h| h.get("name").and_then(|n| n.as_str()) == Some("X-New")));
    }
}
