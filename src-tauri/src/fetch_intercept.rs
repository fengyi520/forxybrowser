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
//! while this backend process is alive.
//!
//! The worker auto-attaches to EVERY page target (Target.setAutoAttach), not
//! just the first tab: automation clients (turb-gpt / playwright) connect via
//! CDP and run their flow in tabs they open themselves, so a first-tab-only
//! session would sit idle while the real traffic happens elsewhere. Each page
//! session gets Fetch (interception + global-cache) and Network (read-only
//! response events for the project hit/miss stats).

use std::collections::{BTreeMap, HashMap, HashSet};
use std::path::PathBuf;
use std::sync::Mutex;
use std::time::Duration;

use anyhow::{anyhow, Result};
use base64::Engine as _;
use futures_util::{SinkExt, StreamExt};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use tokio::sync::{oneshot, watch};
use tokio::time::Instant;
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

/// Fault injection attached to a rule: makes the matched requests slow and/or
/// fail, so behaviour under a degraded network can be tested without touching
/// the real server.
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct FaultSpec {
    /// Hold the request at the Fetch pause for this many ms before letting it
    /// continue. 0 = no added latency.
    #[serde(default)]
    pub delay_ms: u64,
    /// Fail this share of matched requests (0-100) instead of letting them
    /// through. 100 = always fail.
    #[serde(default)]
    pub error_rate: u8,
    /// CDP error reason for injected failures; defaults to "Failed".
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error_reason: Option<String>,
}

/// Sampler for fault injection: returns true on roughly `rate`% of calls.
/// A time-seeded xorshift-ish mix — not cryptographic, just good enough that
/// "30% of requests fail" behaves like 30%.
fn roll_percent(rate: u8) -> bool {
    use std::sync::atomic::{AtomicU64, Ordering};
    static SEQ: AtomicU64 = AtomicU64::new(0);
    let n = SEQ.fetch_add(1, Ordering::Relaxed);
    let nanos = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.subsec_nanos() as u64)
        .unwrap_or(0);
    let mixed = n
        .wrapping_mul(6_364_136_223_846_793_005)
        .wrapping_add(nanos)
        .wrapping_add(0x9E37_79B9_7F4A_7C15);
    ((mixed >> 33) % 100) < rate as u64
}

// ======================= interactive breakpoints (断点) =======================

/// Per-profile interactive breakpoint: matched requests are parked at the
/// Fetch pause until the UI issues a verdict. Unlike rules this is a
/// *dialogue*, not a policy — the point is to look at the request and change
/// it before it goes out.
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct BreakpointConfig {
    pub enabled: bool,
    /// URL glob (same semantics as rules); empty = every request.
    #[serde(default)]
    pub url: String,
    #[serde(default)]
    pub method: String,
}

/// A parked request, waiting for continue / fail.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct BreakpointHold {
    /// "{session}::{request_id}" — the worker resolves this back to a target.
    pub key: String,
    pub request_id: String,
    pub session: String,
    pub url: String,
    pub method: String,
    #[serde(default)]
    pub resource_type: Option<String>,
    pub headers: Value,
    #[serde(default)]
    pub post_data: Option<String>,
    pub held_at: String,
}

/// One verdict, drained by the worker's tick (the CDP sink is worker-owned,
/// so UI actions go through this queue instead of calling CDP directly).
#[derive(Clone, Debug)]
pub enum BpCommand {
    Continue {
        key: String,
        url: Option<String>,
        method: Option<String>,
        headers: Option<std::collections::BTreeMap<String, String>>,
        post_data: Option<String>,
    },
    Fail {
        key: String,
        reason: String,
    },
}

/// Profile-wide network shaping (CDP `Network.emulateNetworkConditions`).
/// `None` bandwidth means "do not limit" (-1 to Chromium).
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct Throttle {
    #[serde(default)]
    pub latency_ms: Option<i64>,
    #[serde(default)]
    pub download_bps: Option<i64>,
    #[serde(default)]
    pub upload_bps: Option<i64>,
    /// Cut the network entirely (offline mode).
    #[serde(default)]
    pub offline: bool,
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
    /// Latency / failure injection. Applied before block, mock and request
    /// edits, so a fault can be layered on top of any other outcome.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub fault: Option<FaultSpec>,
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
    /// Per-profile network shaping (latency / bandwidth cap / offline).
    /// Absent = real network conditions.
    throttle: HashMap<String, Throttle>,
    /// Named rule sets: reusable bundles a profile can adopt in one call.
    sets: HashMap<String, RuleSet>,
    /// Interactive breakpoints: config, parked requests, verdicts to execute.
    breakpoints: HashMap<String, BreakpointConfig>,
    holds: HashMap<String, Vec<BreakpointHold>>,
    bp_commands: HashMap<String, Vec<BpCommand>>,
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
/// Shared with test_case assertions so "which requests does this assertion
/// scope to" is the same question as "which requests does this rule match".
pub(crate) fn url_match(pattern: &str, url: &str) -> bool {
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

// ======================= persistence (net-rules.json) =======================

/// A named bundle of rules: save once, apply to any profile later. This is
/// what makes interception setups reusable across environments and runs.
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct RuleSet {
    pub name: String,
    #[serde(default)]
    pub rules: Vec<NetRule>,
    #[serde(default)]
    pub updated_at: String,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
struct RuleStore {
    /// Rules currently applied to each profile.
    #[serde(default)]
    profiles: HashMap<String, Vec<NetRule>>,
    #[serde(default)]
    sets: HashMap<String, RuleSet>,
}

fn store_path() -> Result<PathBuf> {
    Ok(crate::store::config_root()?.join("net-rules.json"))
}

fn load_store() -> RuleStore {
    let Ok(p) = store_path() else {
        return RuleStore::default();
    };
    if !p.exists() {
        return RuleStore::default();
    }
    let body = crate::vault::read_text(&p)
        .or_else(|_| std::fs::read_to_string(&p))
        .unwrap_or_default();
    crate::store::parse_json_or_backup(&p, &body).unwrap_or_default()
}

fn save_store(st: &RuleStore) -> Result<()> {
    let body = serde_json::to_string_pretty(st)?;
    crate::vault::write_text(&store_path()?, &body)?;
    Ok(())
}

static STORE_LOADED: std::sync::Once = std::sync::Once::new();

/// Pull the persisted rules into memory the first time anything touches
/// interception, so a launcher restart keeps every profile's setup.
fn ensure_loaded() {
    STORE_LOADED.call_once(|| {
        let st = load_store();
        let mut s = STATE.lock().unwrap_or_else(|p| p.into_inner());
        for (pid, rules) in st.profiles {
            if !rules.is_empty() {
                s.rules.insert(pid, rules);
            }
        }
        s.sets = st.sets;
    });
}

/// Write one profile's rules back to disk, leaving the rule sets untouched.
fn persist_profile_rules(profile_id: &str) {
    let snapshot = rules_snapshot(profile_id);
    let mut st = load_store();
    if snapshot.is_empty() {
        st.profiles.remove(profile_id);
    } else {
        st.profiles.insert(profile_id.to_string(), snapshot);
    }
    if let Err(e) = save_store(&st) {
        eprintln!("[net-intercept] persist rules {profile_id}: {e}");
    }
}

// ======================= public rule API =======================

pub fn list_rules(profile_id: &str) -> Result<Value> {
    ensure_loaded();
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
    ensure_loaded();
    if rule.id.trim().is_empty() {
        return Err(anyhow!("rule id must not be empty"));
    }
    if rule.url.trim().is_empty() {
        return Err(anyhow!("rule url must not be empty"));
    }
    if rule.block.is_none() && rule.request.is_none() && rule.response.is_none() && rule.fault.is_none() {
        return Err(anyhow!("rule needs block/request/response/fault side effects"));
    }
    if let Some(f) = &rule.fault {
        if f.error_rate > 100 {
            return Err(anyhow!("fault.error_rate must be 0-100"));
        }
    }
    let (count, upserted) = {
        let mut st = STATE.lock().unwrap_or_else(|p| p.into_inner());
        let list = st.rules.entry(profile_id.to_string()).or_default();
        let existed = list.iter().any(|r| r.id == rule.id);
        list.retain(|r| r.id != rule.id);
        list.push(rule.clone());
        (list.len(), existed)
    };
    refresh_worker(profile_id);
    persist_profile_rules(profile_id);
    Ok(json!({ "ok": true, "upserted": upserted, "count": count, "rule": rule }))
}

pub fn remove_rule(profile_id: &str, id: &str) -> Result<Value> {
    let (removed, remaining) = {
        let mut st = STATE.lock().unwrap_or_else(|p| p.into_inner());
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
    persist_profile_rules(profile_id);
    Ok(json!({ "ok": true, "removed": removed, "remaining": remaining }))
}

pub fn clear_rules(profile_id: &str) -> Result<Value> {
    let removed = {
        let mut st = STATE.lock().unwrap_or_else(|p| p.into_inner());
        st.rules.remove(profile_id).map(|v| v.len()).unwrap_or(0)
    };
    // Keep the worker alive: the global public-asset cache still needs it.
    refresh_worker(profile_id);
    persist_profile_rules(profile_id);
    Ok(json!({ "ok": true, "removed": removed }))
}

// ======================= network shaping (限速/弱网/离线) =======================

/// CDP `Network.emulateNetworkConditions` parameters for a throttle profile.
/// -1 tells Chromium "do not limit this direction"; latency is always applied
/// (0 when unset) because offline needs the call anyway.
fn emulate_params(th: &Throttle) -> Value {
    fn or_neg(v: Option<i64>) -> i64 {
        v.filter(|x| *x >= 0).unwrap_or(-1)
    }
    json!({
        "offline": th.offline,
        "latency": th.latency_ms.unwrap_or(0).max(0),
        "downloadThroughput": or_neg(th.download_bps),
        "uploadThroughput": or_neg(th.upload_bps),
    })
}

/// Current shaping for a profile, if any. Applied to every page session the
/// worker attaches to, so it survives tab switches and new tabs.
pub fn throttle_of(profile_id: &str) -> Option<Throttle> {
    STATE
        .lock()
        .unwrap_or_else(|p| p.into_inner())
        .throttle
        .get(profile_id)
        .cloned()
}

/// Set or clear network shaping for a profile. `None` restores the real
/// network. The worker is restarted so every attached session picks the new
/// conditions up (same path rule changes take).
pub fn set_throttle(profile_id: &str, th: Option<Throttle>) -> Result<Value> {
    if let Some(t) = &th {
        if let Some(l) = t.latency_ms {
            if l < 0 || l > 600_000 {
                return Err(anyhow!("latency_ms must be 0-600000"));
            }
        }
        if let Some(d) = t.download_bps {
            if d < -1 {
                return Err(anyhow!("download_bps must be >= 0 (or omit for unlimited)"));
            }
        }
        if let Some(u) = t.upload_bps {
            if u < -1 {
                return Err(anyhow!("upload_bps must be >= 0 (or omit for unlimited)"));
            }
        }
    }
    {
        let mut st = STATE.lock().unwrap_or_else(|p| p.into_inner());
        match th {
            Some(t) => st.throttle.insert(profile_id.to_string(), t),
            None => st.throttle.remove(profile_id),
        };
    }
    refresh_worker(profile_id);
    Ok(json!({
        "ok": true,
        "profile_id": profile_id,
        "throttle": throttle_of(profile_id),
    }))
}

// ======================= interactive breakpoints API =======================

/// Set or clear the profile's interactive breakpoint.
pub fn set_breakpoint(profile_id: &str, cfg: BreakpointConfig) -> Result<Value> {
    {
        let mut st = STATE.lock().unwrap_or_else(|p| p.into_inner());
        if cfg.enabled {
            st.breakpoints.insert(profile_id.to_string(), cfg.clone());
        } else {
            st.breakpoints.remove(profile_id);
        }
    }
    // Parked requests survive a disable on purpose: disabling while requests
    // are held would strand the browser's open pauses forever.
    let bp = if cfg.enabled { json!(cfg) } else { Value::Null };
    Ok(json!({
        "ok": true,
        "profile_id": profile_id,
        "breakpoint": bp,
        "holds": list_holds(profile_id)["count"],
    }))
}

pub fn breakpoint_of(profile_id: &str) -> Option<BreakpointConfig> {
    STATE
        .lock()
        .unwrap_or_else(|p| p.into_inner())
        .breakpoints
        .get(profile_id)
        .cloned()
}

fn breakpoint_hits(profile_id: &str, url: &str, method: &str) -> bool {
    let Some(cfg) = breakpoint_of(profile_id) else {
        return false;
    };
    if !cfg.method.trim().is_empty() && !method.eq_ignore_ascii_case(cfg.method.trim()) {
        return false;
    }
    match cfg.url.trim() {
        "" | "*" => true,
        pattern => url_match(pattern, url),
    }
}

/// Requests currently parked for a verdict, oldest first.
pub fn list_holds(profile_id: &str) -> Value {
    let holds: Vec<BreakpointHold> = STATE
        .lock()
        .unwrap_or_else(|p| p.into_inner())
        .holds
        .get(profile_id)
        .cloned()
        .unwrap_or_default();
    json!({ "profile_id": profile_id, "count": holds.len(), "holds": holds })
}

fn park_hold(
    profile_id: &str,
    key: &str,
    request_id: &str,
    session: &str,
    req: &Value,
    params: &Value,
) {
    let hold = BreakpointHold {
        key: key.to_string(),
        request_id: request_id.to_string(),
        session: session.to_string(),
        url: req.get("url").and_then(|v| v.as_str()).unwrap_or("").to_string(),
        method: req.get("method").and_then(|v| v.as_str()).unwrap_or("GET").to_string(),
        resource_type: params.get("resourceType").and_then(|v| v.as_str()).map(str::to_string),
        headers: req.get("headers").cloned().unwrap_or(json!({})),
        post_data: req
            .pointer("/postData/text")
            .and_then(|v| v.as_str())
            .map(str::to_string),
        held_at: chrono::Utc::now().to_rfc3339_opts(chrono::SecondsFormat::Millis, true),
    };
    // Duplicate pause events for the same request are ignored, and the queue
    // is bounded: a runaway page must not pin unbounded memory while parked.
    let evicted: Option<String> = {
        let mut st = STATE.lock().unwrap_or_else(|p| p.into_inner());
        let list = st.holds.entry(profile_id.to_string()).or_default();
        if list.iter().any(|h| h.key == hold.key) {
            return;
        }
        let mut evicted = None;
        if list.len() >= 64 {
            // Release the oldest hold automatically rather than leak it: a
            // parked request nobody answers stalls its page either way.
            evicted = list.first().map(|h| h.key.clone());
            list.remove(0);
        }
        list.push(hold);
        evicted
    };
    if let Some(key) = evicted {
        let mut st = STATE.lock().unwrap_or_else(|p| p.into_inner());
        st.bp_commands
            .entry(profile_id.to_string())
            .or_default()
            .push(BpCommand::Fail {
                key,
                reason: "TimedOut".to_string(),
            });
    }
}

fn remove_hold(profile_id: &str, key: &str) {
    let mut st = STATE.lock().unwrap_or_else(|p| p.into_inner());
    if let Some(list) = st.holds.get_mut(profile_id) {
        list.retain(|h| h.key != key);
        if list.is_empty() {
            st.holds.remove(profile_id);
        }
    }
}

fn queue_bp_command(profile_id: &str, cmd: BpCommand) -> usize {
    let mut st = STATE.lock().unwrap_or_else(|p| p.into_inner());
    let q = st.bp_commands.entry(profile_id.to_string()).or_default();
    q.push(cmd);
    q.len()
}

fn drain_bp_commands(profile_id: &str) -> Vec<BpCommand> {
    let mut st = STATE.lock().unwrap_or_else(|p| p.into_inner());
    st.bp_commands.remove(profile_id).unwrap_or_default()
}

/// Release a parked request, optionally with edits applied on the way out.
pub fn bp_continue(
    profile_id: &str,
    key: &str,
    url: Option<String>,
    method: Option<String>,
    headers: Option<std::collections::BTreeMap<String, String>>,
    post_data: Option<String>,
) -> Result<Value> {
    if key.trim().is_empty() {
        return Err(anyhow!("hold key must not be empty"));
    }
    let n = queue_bp_command(profile_id, BpCommand::Continue { key: key.to_string(), url, method, headers, post_data });
    Ok(json!({ "ok": true, "queued": n }))
}

/// Fail a parked request (CDP error reason, defaults to Failed).
pub fn bp_fail(profile_id: &str, key: &str, reason: Option<String>) -> Result<Value> {
    if key.trim().is_empty() {
        return Err(anyhow!("hold key must not be empty"));
    }
    let n = queue_bp_command(
        profile_id,
        BpCommand::Fail {
            key: key.to_string(),
            reason: reason.unwrap_or_else(|| "Failed".to_string()),
        },
    );
    Ok(json!({ "ok": true, "queued": n }))
}

/// Release every parked request of the profile unchanged.
pub fn bp_continue_all(profile_id: &str) -> Result<Value> {
    let keys: Vec<String> = STATE
        .lock()
        .unwrap_or_else(|p| p.into_inner())
        .holds
        .get(profile_id)
        .cloned()
        .unwrap_or_default()
        .into_iter()
        .map(|h| h.key)
        .collect();
    for key in &keys {
        queue_bp_command(profile_id, BpCommand::Continue { key: key.clone(), url: None, method: None, headers: None, post_data: None });
    }
    Ok(json!({ "ok": true, "released": keys.len() }))
}

// ======================= rule sets (可复用规则组) =======================

fn validate_rule(r: &NetRule) -> Result<()> {
    if r.id.trim().is_empty() {
        return Err(anyhow!("rule id must not be empty"));
    }
    if r.url.trim().is_empty() {
        return Err(anyhow!("rule url must not be empty"));
    }
    if r.block.is_none() && r.request.is_none() && r.response.is_none() && r.fault.is_none() {
        return Err(anyhow!("rule needs block/request/response/fault side effects"));
    }
    if let Some(f) = &r.fault {
        if f.error_rate > 100 {
            return Err(anyhow!("fault.error_rate must be 0-100"));
        }
    }
    Ok(())
}

/// All named rule sets, newest first.
pub fn list_rule_sets() -> Result<Value> {
    ensure_loaded();
    let mut sets: Vec<RuleSet> = STATE
        .lock()
        .unwrap_or_else(|p| p.into_inner())
        .sets
        .values()
        .cloned()
        .collect();
    sets.sort_by(|a, b| b.updated_at.cmp(&a.updated_at));
    Ok(json!({ "count": sets.len(), "sets": sets }))
}

/// Create or replace a named rule set so the same interception setup can be
/// re-applied to any profile later.
pub fn save_rule_set(name: &str, rules: Vec<NetRule>) -> Result<Value> {
    ensure_loaded();
    let name = name.trim().to_string();
    if name.is_empty() {
        return Err(anyhow!("rule set needs a name"));
    }
    if rules.is_empty() {
        return Err(anyhow!("rule set needs at least one rule"));
    }
    for r in &rules {
        validate_rule(r)?;
    }
    let entry = RuleSet {
        name: name.clone(),
        rules: rules.clone(),
        updated_at: chrono::Utc::now().to_rfc3339(),
    };
    let mut st = load_store();
    st.sets.insert(name.clone(), entry.clone());
    save_store(&st)?;
    STATE
        .lock()
        .unwrap_or_else(|p| p.into_inner())
        .sets
        .insert(name.clone(), entry);
    Ok(json!({ "ok": true, "name": name, "count": rules.len() }))
}

pub fn delete_rule_set(name: &str) -> Result<Value> {
    ensure_loaded();
    let mut st = load_store();
    let removed = st.sets.remove(name).is_some();
    save_store(&st)?;
    STATE.lock().unwrap_or_else(|p| p.into_inner()).sets.remove(name);
    Ok(json!({ "ok": true, "removed": removed }))
}

/// Copy a saved rule set onto a profile, replacing whatever it had. The worker
/// restarts so the new patterns take effect immediately.
pub fn apply_rule_set(profile_id: &str, name: &str) -> Result<Value> {
    ensure_loaded();
    let set = STATE
        .lock()
        .unwrap_or_else(|p| p.into_inner())
        .sets
        .get(name)
        .cloned()
        .ok_or_else(|| anyhow!("no rule set `{name}`"))?;
    {
        let mut s = STATE.lock().unwrap_or_else(|p| p.into_inner());
        s.rules.insert(profile_id.to_string(), set.rules.clone());
    }
    refresh_worker(profile_id);
    persist_profile_rules(profile_id);
    Ok(json!({
        "ok": true,
        "profile_id": profile_id,
        "set": name,
        "count": set.rules.len(),
        "rules": set.rules,
    }))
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
        let mut st = STATE.lock().unwrap_or_else(|p| p.into_inner());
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
    STATE.lock().unwrap_or_else(|p| p.into_inner()).save_data.get(profile_id).cloned()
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
    ensure_loaded();
    let mut st = STATE.lock().unwrap_or_else(|p| p.into_inner());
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
        let mut st = STATE.lock().unwrap_or_else(|p| p.into_inner());
        st.workers.remove(profile_id)
    };
    if let Some(h) = handle {
        let _ = h.cancel.send(true);
        h.task.abort();
    }
    // 会话收尾：该 profile 本轮的命中/未命中/拒绝原因落一行 activity.log。
    // 无 worker / 无缓存活动时是 no-op；规则变更触发的 refresh 会把一次
    // 运行拆成两行，属可接受的近似。
    crate::public_cache::flush_session_log(profile_id);
    // 项目共享 HTTP 缓存（--disk-cache-dir）的本会话命中计数并入累计文件。
    crate::http_cache_stats::flush_profile(profile_id);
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
    /// Session the next `call()` targets. Per-event handlers reassign it to
    /// the session the event arrived on before issuing CDP calls.
    session: String,
    profile_id: String,
    /// 归属项目（profile 档案里的 project_id，worker 启动时解析一次）。
    /// None = 未关联项目/项目已删 → 计数落 "unassigned" 桶。
    project_id: Option<String>,
}

impl Worker {
    async fn call_on(&mut self, session: Option<&str>, method: &str, params: Value) -> Result<Value> {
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
            // A response will never route back to this id after a failed
            // send — drop the oneshot so `pending` cannot leak.
            self.shared.pending.lock().unwrap_or_else(|p| p.into_inner()).remove(&id);
            return Err(anyhow!("send {method}: {e}"));
        }
        // No timeout here by design (the reader task owns reconnects and
        // drops every oneshot when the socket dies); a dead responder still
        // surfaces as the `rx.await` error below.
        let resp = rx.await.map_err(|_| anyhow!("no CDP response for {method}"))?;
        if let Some(err) = resp.get("error") {
            return Err(anyhow!("CDP {method}: {err}"));
        }
        Ok(resp.get("result").cloned().unwrap_or(json!({})))
    }

    async fn call(&mut self, method: &str, params: Value) -> Result<Value> {
        let session = self.session.clone();
        self.call_on(Some(&session), method, params).await
    }
}

async fn worker_once(profile_id: &str, cancel: &mut watch::Receiver<bool>) -> Result<()> {
    let cdp = Tracker::shared()
        .cdp(profile_id)
        .ok_or_else(|| anyhow!("profile not running with CDP"))?;
    let (ws, _) = tokio_tungstenite::connect_async(&cdp.web_socket_debugger_url)
        .await
        .map_err(|e| anyhow!("connect: {e}"))?;
    let (sink, mut stream) = ws.split();

    // Reader task FIRST: setAutoAttach emits Target.attachedToTarget events
    // for existing tabs while setup is still in flight, and dropping them
    // would leave those tabs un-intercepted for the whole session.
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
            // Socket closed: fail every still-pending call so the map and the
            // awaiting tasks do not leak until the worker is replaced.
            let leftovers: Vec<oneshot::Sender<Value>> =
                shared.pending.lock().unwrap_or_else(|p| p.into_inner()).drain().map(|(_, tx)| tx).collect();
            for tx in leftovers {
                let _ = tx.send(json!({ "error": "CDP socket closed" }));
            }
        });
    }

    let mut worker = Worker {
        sink,
        shared,
        session: String::new(),
        profile_id: profile_id.to_string(),
        // 项目归因按 worker 会话解析一次即可：profile_set_project 中途改绑
        // 极少见，不值得在每个缓存事件上多读一次档案。
        project_id: crate::profile::load_raw(profile_id).ok().and_then(|sp| sp.meta.project_id),
    };

    // Auto-attach to every child target of the profile browser: all open
    // windows/tabs plus any opened later (automation clients open their own
    // tabs via Target.createTarget). Existing tabs are attached immediately;
    // future ones as they appear. Non-page targets (service workers, OOPIF
    // iframes, ...) are attached but get no domains enabled — no noise.
    worker
        .call_on(
            None,
            "Target.setAutoAttach",
            json!({ "autoAttach": true, "waitForDebuggerOnStart": false, "flatten": true }),
        )
        .await?;

    // Requests we opted into the Response stage only to capture a global-cache
    // entry (whitelisted public CDN static assets); no rule rewrite attached.
    // Keyed by "{session}::{request_id}" — request ids are only unique within
    // a session.
    let mut pending_cache: HashSet<String> = HashSet::new();
    let mut pending_resp: HashMap<String, ResponseMod> = HashMap::new();
    // 已被启动器公共缓存直接 fulfill 的请求 key：其响应字节从未进
    // Chromium 的 HTTP 缓存，事后到达的 Network.responseReceived 不该再
    // 被算成未命中（命中已由 bump_public 记在项目上）。
    let mut served_public: HashSet<String> = HashSet::new();
    // Network.requestServedFromCache 报过的请求 key：这是 CDP 规范的
    // 「本请求由缓存(内存或磁盘)服务」信号，部分请求只发这个事件、
    // response 里不带 fromDiskCache，靠它兜底认内存命中。
    let mut served_cache: HashSet<String> = HashSet::new();
    // 已被启动器公共缓存 fulfill（请求阶段直接给 body）的请求 key：这些
    // 请求不产生任何网络传输，`Network.loadingFinished` 的
    // encodedDataLength 必须排除，否则「实际流量」会被凭空放大。
    let mut public_fulfilled: HashSet<String> = HashSet::new();
    // Page sessions with Fetch+Network enabled.
    let mut sessions: HashSet<String> = HashSet::new();
    // Pauses parked by an injected `delay_ms`, keyed by due time (+ a sequence
    // number so two events due at the same instant both survive).
    let mut delayed: BTreeMap<(Instant, u64), Value> = BTreeMap::new();
    let mut delay_seq: u64 = 0;
    // Poll cadence for interactive-breakpoint verdicts queued by the UI.
    let mut bp_tick = tokio::time::interval(Duration::from_millis(250));

    loop {
        let next_due = delayed.keys().next().map(|(t, _)| *t);
        tokio::select! {
            _ = cancel.changed() => return Ok(()),
            // Injected latencies ripen here rather than inside the handler, so
            // a 10s-delayed request never blocks the ones behind it.
            _ = async {
                match next_due {
                    Some(t) => tokio::time::sleep_until(t).await,
                    None => std::future::pending::<()>().await,
                }
            } => {
                let now = Instant::now();
                let keys: Vec<(Instant, u64)> =
                    delayed.range(..=(now, u64::MAX)).map(|(k, _)| *k).collect();
                for k in keys {
                    if let Some(ev) = delayed.remove(&k) {
                        handle_paused(
                            &mut worker,
                            &mut pending_resp,
                            &mut pending_cache,
                            &mut served_public,
                            &mut public_fulfilled,
                            &mut delayed,
                            &mut delay_seq,
                            ev,
                        )
                        .await;
                    }
                }
            }
            // Interactive-breakpoint verdicts: the CDP sink is owned here, so
            // this tick is the only place that can act on the UI's decisions.
            _ = bp_tick.tick() => {
                for cmd in drain_bp_commands(profile_id) {
                    let (key, session, request_id) = match &cmd {
                        BpCommand::Continue { key, .. } | BpCommand::Fail { key, .. } => {
                            let mut it = key.splitn(2, "::");
                            let s = it.next().unwrap_or("").to_string();
                            let r = it.next().unwrap_or("").to_string();
                            (key.clone(), s, r)
                        }
                    };
                    remove_hold(profile_id, &key);
                    worker.session = session;
                    match cmd {
                        BpCommand::Continue { url, method, headers, post_data, .. } => {
                            let mut params_cont = json!({ "requestId": request_id });
                            if let Some(u) = url.filter(|s| !s.trim().is_empty()) {
                                params_cont["url"] = json!(u.trim());
                            }
                            if let Some(m) = method.filter(|s| !s.trim().is_empty()) {
                                params_cont["method"] = json!(m.trim().to_uppercase());
                            }
                            if let Some(h) = headers.filter(|m| !m.is_empty()) {
                                params_cont["headers"] = json!(h);
                            }
                            if let Some(pd) = post_data.filter(|s| !s.is_empty()) {
                                params_cont["postData"] = json!(pd);
                            }
                            let _ = worker.call("Fetch.continueRequest", params_cont).await;
                        }
                        BpCommand::Fail { reason, .. } => {
                            let _ = worker
                                .call(
                                    "Fetch.failRequest",
                                    json!({ "requestId": request_id, "errorReason": normalize_error_reason(&reason) }),
                                )
                                .await;
                        }
                    }
                }
            }
            ev = event_rx.recv() => {
                let Some(ev) = ev else { return Err(anyhow!("event channel closed")) };
                match ev.get("method").and_then(|m| m.as_str()) {
                    Some("Target.attachedToTarget") => {
                        let Some(params) = ev.get("params") else { continue };
                        let Some(session) = params.get("sessionId").and_then(|x| x.as_str()) else { continue };
                        let is_page = params
                            .pointer("/targetInfo/type")
                            .and_then(|x| x.as_str())
                            == Some("page");
                        if !is_page || !sessions.insert(session.to_string()) {
                            continue;
                        }
                        // Fetch: request-stage interception for everything,
                        // plus Response-stage patterns for the public-cache
                        // whitelist. Chromium 152 events carry no stage field;
                        // the per-request `interceptResponse: true` opt-in is
                        // NOT honored by the engine build (2.0.2 field
                        // evidence) — the URL-scoped Response patterns are
                        // what actually makes whitelisted responses pause.
                        let mut patterns = vec![json!({ "urlPattern": "*", "requestStage": "Request" })];
                        for prefix in crate::public_cache::WHITELIST_PREFIXES {
                            patterns.push(json!({
                                "urlPattern": format!("{prefix}*"),
                                "requestStage": "Response",
                            }));
                        }
                        if let Err(e) = worker
                            .call_on(Some(session), "Fetch.enable", json!({ "patterns": patterns }))
                            .await
                        {
                            eprintln!("[net-intercept] worker {profile_id}: Fetch.enable {session}: {e}");
                            sessions.remove(session);
                            continue;
                        }
                        // 项目共享 HTTP 缓存的命中统计需要 Network 域的只读
                        // 观察事件（responseReceived 的 fromDiskCache /
                        // cachedTime）。不拦截任何请求，只是被动接收事件。
                        if let Err(e) = worker.call_on(Some(session), "Network.enable", json!({})).await {
                            eprintln!(
                                "[net-intercept] worker {profile_id}: Network.enable unavailable, http-cache hit stats disabled: {e}"
                            );
                        }
                        // Shaping has to be re-applied per session: it is a
                        // page-scoped CDP setting that a reconnect resets.
                        if let Some(th) = throttle_of(profile_id) {
                            if let Err(e) = worker
                                .call_on(
                                    Some(session),
                                    "Network.emulateNetworkConditions",
                                    emulate_params(&th),
                                )
                                .await
                            {
                                eprintln!(
                                    "[net-intercept] worker {profile_id}: emulateNetworkConditions {session}: {e}"
                                );
                            }
                        }
                    }
                    Some("Target.detachedFromTarget") => {
                        let Some(params) = ev.get("params") else { continue };
                        let Some(session) = params.get("sessionId").and_then(|x| x.as_str()) else { continue };
                        sessions.remove(session);
                        let prefix = format!("{session}::");
                        pending_resp.retain(|k, _| !k.starts_with(&prefix));
                        pending_cache.retain(|k| !k.starts_with(&prefix));
                        served_public.retain(|k| !k.starts_with(&prefix));
                        served_cache.retain(|k| !k.starts_with(&prefix));
                        public_fulfilled.retain(|k| !k.starts_with(&prefix));
                    }
                    Some("Fetch.requestPaused") => {
                        handle_paused(
                            &mut worker,
                            &mut pending_resp,
                            &mut pending_cache,
                            &mut served_public,
                            &mut public_fulfilled,
                            &mut delayed,
                            &mut delay_seq,
                            ev,
                        )
                        .await;
                    }
                    Some("Network.requestServedFromCache") => {
                        if let Some(params) = ev.get("params") {
                            let session = ev.get("sessionId").and_then(|x| x.as_str()).unwrap_or("");
                            if let Some(rid) = params.get("requestId").and_then(|x| x.as_str()) {
                                if served_cache.len() > 4096 {
                                    served_cache.clear();
                                }
                                served_cache.insert(pkey(session, rid));
                            }
                        }
                    }
                    Some("Network.responseReceived") => {
                        handle_http_cache_event(
                            &worker,
                            &mut served_public,
                            &mut served_cache,
                            &ev,
                        );
                    }
                    Some("Network.loadingFinished") => {
                        // 真实网络流量：「实际消耗了多少流量」= encodedDataLength
                        // 累加（缓存命中时为 0）。公共缓存直接 fulfill 的请求
                        // 没有任何网络传输，靠 public_fulfilled 排除，避免把
                        // 「本来就没下载」的字节算成消耗。
                        if let Some(params) = ev.get("params") {
                            let session = ev.get("sessionId").and_then(|x| x.as_str()).unwrap_or("");
                            let rid = params.get("requestId").and_then(|x| x.as_str()).unwrap_or("");
                            let key = pkey(session, rid);
                            if rid.is_empty() || !public_fulfilled.remove(&key) {
                                let enc = params
                                    .get("encodedDataLength")
                                    .and_then(|v| v.as_f64())
                                    .unwrap_or(0.0);
                                if enc > 0.0 {
                                    crate::http_cache_stats::bump_net(
                                        worker.project_id.as_deref(),
                                        &worker.profile_id,
                                        enc as u64,
                                    );
                                }
                            }
                        }
                    }
                    _ => {}
                }
            }
        }
    }
}

// ======================= pause handling =======================

/// 项目共享 HTTP 缓存（--disk-cache-dir）的真实命中统计。
/// Chromium 不上报磁盘缓存命中率，但 `Network.responseReceived` 的每个
/// 响应都带 `fromDiskCache` / `cachedTime`：
///   - fromDiskCache == true                 -> 磁盘缓存命中
///   - cachedTime > 0（非磁盘命中）           -> 内存缓存命中
///   - 其余                                   -> 未命中（真实网络下载）
/// 只统计静态资源类型（动态请求从不进磁盘缓存，统计只会稀释命中率）。
/// 省流量按响应的 resourceSize 近似——磁盘命中时 encodedDataLength 为 0，
/// resourceSize 才是「这次没有重新下载」的字节数。
fn handle_http_cache_event(
    w: &Worker,
    served_public: &mut HashSet<String>,
    served_cache: &mut HashSet<String>,
    ev: &Value,
) {
    let Some(params) = ev.get("params") else { return };
    let rt = params.get("type").and_then(|v| v.as_str()).unwrap_or("");
    if !crate::public_cache::is_static_resource_type(rt) {
        return;
    }
    let session = ev.get("sessionId").and_then(|v| v.as_str()).unwrap_or("");
    let request_id = params.get("requestId").and_then(|v| v.as_str()).unwrap_or("");
    let key = pkey(session, request_id);
    // 启动器公共缓存已 fulfill：省流已记在 public_hits，这里不再计入未命中
    //（此类请求的响应字节根本没走 Chromium 的 HTTP 缓存）。
    if !request_id.is_empty() && served_public.remove(&key) {
        return;
    }
    let Some(resp) = params.get("response") else { return };
    let from_disk = resp.get("fromDiskCache").and_then(|v| v.as_bool()).unwrap_or(false);
    let cached_time = resp.get("cachedTime").and_then(|v| v.as_f64()).unwrap_or(0.0);
    // CDP 规范的缓存命中信号兜底：只发 requestServedFromCache、响应里不带
    // fromDiskCache 的请求，按内存命中计。
    let served_from_cache = !request_id.is_empty() && served_cache.remove(&key);
    let saved = resp
        .get("resourceSize")
        .and_then(|v| v.as_f64())
        .unwrap_or(0.0)
        .max(0.0) as u64;
    crate::http_cache_stats::bump(
        w.project_id.as_deref(),
        &w.profile_id,
        from_disk,
        !from_disk && (served_from_cache || cached_time > 0.0),
        if from_disk || served_from_cache || cached_time > 0.0 { saved } else { 0 },
    );
}

/// Prefixed map key: CDP request ids are only unique within a session, and
/// the worker now serves every tab (auto-attach).
fn pkey(session: &str, request_id: &str) -> String {
    format!("{session}::{request_id}")
}

async fn handle_paused(
    w: &mut Worker,
    pending_resp: &mut HashMap<String, ResponseMod>,
    pending_cache: &mut HashSet<String>,
    served_public: &mut HashSet<String>,
    public_fulfilled: &mut HashSet<String>,
    // Deferred pauses: an injected delay parks the event here instead of
    // sleeping in the handler, so one slow request cannot stall the others.
    delayed: &mut BTreeMap<(Instant, u64), Value>,
    delay_seq: &mut u64,
    ev: Value,
) {
    // Route subsequent CDP calls (continue/fulfill/continueResponse) to the
    // session this pause came from; helper handlers below rely on w.session.
    let session = ev
        .get("sessionId")
        .and_then(|v| v.as_str())
        .unwrap_or("")
        .to_string();
    w.session = session.clone();
    let Some(params) = ev.get("params") else { return };
    let Some(request_id) = params
        .get("requestId")
        .and_then(|v| v.as_str())
        .map(str::to_string)
    else {
        return;
    };
    let key = pkey(&session, &request_id);
    // Chromium 152 events carry no stage field: a pause at the Response
    // stage is identified by presence of responseStatusCode/responseStatusText/
    // responseHeaders/responseErrorReason.
    let is_response_stage = params.get("responseStatusCode").is_some()
        || params.get("responseStatusText").is_some()
        || params.get("responseHeaders").is_some()
        || params.get("responseErrorReason").is_some();

    // ---- Response stage: rewrite a real response that we queued upstream ----
    if is_response_stage {
        if let Some(plan) = pending_resp.remove(&key) {
            apply_response_plan(w, &request_id, &plan, &params).await;
        } else if pending_cache.remove(&key) {
            // Global-cache write-back: capture the whitelisted static body so
            // the next profile (any project) can serve it without a download.
            capture_public_cache(w, &request_id, &params).await;
        } else {
            // Not tracked (rule rewrites live in pending_resp; cache misses
            // in pending_cache). With the whitelist Response patterns this
            // also catches requests whose tracking was lost (pending_cache
            // sweep, engine re-issue) — capture eligible ones instead of
            // letting the bytes go to waste.
            let url = params
                .pointer("/request/url")
                .and_then(|v| v.as_str())
                .unwrap_or("");
            let method = params
                .pointer("/request/method")
                .and_then(|v| v.as_str())
                .unwrap_or("GET");
            let rt = params
                .get("resourceType")
                .and_then(|v| v.as_str())
                .unwrap_or("");
            // Real method (not a hardcoded GET): the Response pattern is
            // URL-scoped, so non-GET whitelisted traffic lands here too and
            // must stay uncached.
            if !url.is_empty() && crate::public_cache::eligible(url, method, rt) {
                crate::public_cache::bump_event(
                    "capture:untracked",
                    w.project_id.as_deref(),
                    &w.profile_id,
                );
                capture_public_cache(w, &request_id, &params).await;
            } else {
                // No rewrite queued for this response — let it through untouched.
                let _ = w
                    .call("Fetch.continueResponse", json!({ "requestId": request_id }))
                    .await;
            }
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

    // 0.6) Interactive breakpoint: park for the UI. A breakpoint is a human
    // decision, so it outranks rules; the pause stays open (the page waits)
    // until the verdict arrives via the worker's command tick.
    if breakpoint_hits(&w.profile_id, url, method) {
        park_hold(&w.profile_id, &key, &request_id, &session, req, params);
        return;
    }

    let Some(rule) = match_rule(&w.profile_id, url, method) else {
        // No user rule: fall back to the global public-asset cache, which
        // serves whitelisted static CDN resources from a cross-project shared
        // disk cache, or captures them on first fetch for later reuse.
        handle_public_cache(
            w,
            pending_cache,
            served_public,
            public_fulfilled,
            &key,
            &request_id,
            &params,
            url,
            method,
        )
        .await;
        return;
    };

    // 0.5) fault injection: added latency and/or a share of failures. Runs
    //      before block/mock/edits so a fault layers on top of any outcome.
    if let Some(fault) = &rule.fault {
        if fault.delay_ms > 0 && params.get("_faultDelayed").is_none() {
            let mut deferred = ev.clone();
            deferred["params"]["_faultDelayed"] = json!(true);
            *delay_seq += 1;
            let seq = *delay_seq;
            delayed.insert(
                (Instant::now() + Duration::from_millis(fault.delay_ms), seq),
                deferred,
            );
            return;
        }
        if fault.error_rate > 0 && roll_percent(fault.error_rate) {
            let reason = normalize_error_reason(fault.error_reason.as_deref().unwrap_or("Failed"));
            let _ = w
                .call(
                    "Fetch.failRequest",
                    json!({ "requestId": request_id, "errorReason": reason }),
                )
                .await;
            return;
        }
    }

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
        pending_resp.insert(key, plan.clone());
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
    served_public: &mut HashSet<String>,
    public_fulfilled: &mut HashSet<String>,
    key: &str,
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
            let saved = resp.body.len() as u64;
            crate::public_cache::bump_hit(w.project_id.as_deref(), &w.profile_id, saved);
            // 项目侧同步记一笔「公共缓存命中」：白名单静态资源在请求阶段
            // 就被 fulfill，字节不进项目 HTTP 缓存，不同步记的话项目命中
            // 率永远是 0。
            crate::http_cache_stats::bump_public(w.project_id.as_deref(), &w.profile_id, saved);
            if served_public.len() > 4096 {
                served_public.clear();
            }
            served_public.insert(key.to_string());
            // 同时标记为「无网络传输」：loadingFinished 的 encodedDataLength
            // 不能算进实际流量。
            if public_fulfilled.len() > 4096 {
                public_fulfilled.clear();
            }
            public_fulfilled.insert(key.to_string());
            fulfill_from_cache(w, request_id, &resp).await;
        }
        None => {
            crate::public_cache::bump_miss(w.project_id.as_deref(), &w.profile_id);
            // Large cap: a registration run streams ~600 whitelisted assets;
            // clearing mid-run would orphan in-flight captures. 4096 is still
            // a trivial memory bound (one short string per request).
            if pending_cache.len() > 4096 {
                pending_cache.clear();
            }
            pending_cache.insert(key.to_string());
            // interceptResponse:true is belt-and-braces since the URL-scoped
            // Response patterns in Fetch.enable; engines that ignore it (this
            // one does) still pause via the pattern.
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
    // The response stage actually fired for a tracked request — this single
    // counter proves the per-request interceptResponse opt-in works end to
    // end (the #124/#125 investigation had no way to see this).
    // Owned copies: the tuple must not borrow `w` across the `w.call(...)`
    // mutable borrows below (E0502).
    let scope = (w.project_id.clone(), w.profile_id.clone());
    let (scope_p, scope_pr) = (scope.0.as_deref(), scope.1.as_str());
    crate::public_cache::bump_event("capture:reached", scope_p, scope_pr);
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
    if status != 200 {
        crate::public_cache::bump_event("capture:non200", scope_p, scope_pr);
        let _ = w
            .call("Fetch.continueResponse", json!({ "requestId": request_id }))
            .await;
        return;
    }
    if !crate::public_cache::eligible(url, "GET", rt) {
        crate::public_cache::bump_event("capture:ineligible", scope_p, scope_pr);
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
    // Skip responses that set a non-technical cookie before paying for
    // getResponseBody. Technical cookies (__cf_bm) are stripped later by
    // public_cache::store — the replay header whitelist never carries
    // Set-Cookie, so a cached entry is always cookie-free.
    if crate::public_cache::has_disallowed_set_cookie(&headers) {
        crate::public_cache::bump_event("capture:set-cookie", scope_p, scope_pr);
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
    if body.is_empty() {
        crate::public_cache::bump_event("capture:body-empty", scope_p, scope_pr);
    }
    if !body.is_empty() {
        if crate::public_cache::store(url, status, &headers, &body, scope_p, scope_pr)
            .unwrap_or(false)
        {
            crate::public_cache::bump_stored(scope_p, scope_pr);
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
