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
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use anyhow::{anyhow, Result};
use base64::Engine as _;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use tokio::sync::{watch, Semaphore};
use tokio::task::JoinSet;
use tokio::time::Instant;

use crate::cdp_conn::{CdpConn, CdpHandle, Recv, Timeout};
use crate::process::Tracker;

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

/// 一条断点规则。断点是**对话**不是策略：命中的请求停住，等人看一眼再决定
/// 放行 / 改参 / 失败。旧模型（`BreakpointConfig`）每个 profile 只允许一条
/// 规则、且只能停在请求发出前；现在多条并存、各自独立开关、各自带命中上限，
/// 并且可以停在响应回来之后。
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct BreakpointRule {
    /// 稳定 id（upsert 键）。
    pub id: String,
    /// 界面上的名字；空则用 id 前 8 位显示。
    #[serde(default)]
    pub name: String,
    #[serde(default = "yes")]
    pub enabled: bool,
    /// URL glob，语义同 `NetRule.url`；空 / "*" = 拦全部。
    #[serde(default)]
    pub url: String,
    /// 方法（单个，大小写不敏感）；空 = 不限。
    #[serde(default)]
    pub method: String,
    /// CDP `resourceType` 白名单，按原样大小写比较（"XHR"/"Fetch"/"Document"…）；
    /// 空 = 不限。
    #[serde(default)]
    pub resource_types: Vec<String>,
    /// 状态码条件，只在 `stage == "response"` 时有意义：
    /// `">=400"` / `"4xx"` / `"404"` / `"error"`（语义同抓包查询的 status）。
    #[serde(default)]
    pub status: String,
    /// 暂停点：`request` = 请求发出前（可改 URL / 方法 / 头 / 体）；
    /// `response` = 响应回来后。**响应侧只能改状态码和响应头** ——
    /// Chromium 152 起 `Fetch.continueResponse` 不收 body，要改 body 只能
    /// 整体伪造（`Fetch.fulfillRequest`，真实服务端就不参与了）。
    #[serde(default = "stage_request")]
    pub stage: String,
    /// 命中上限，0 = 不限。达到上限后规则自动停用（不删除，计数留着）。
    #[serde(default)]
    pub hits_limit: u32,
}

fn yes() -> bool {
    true
}

fn stage_request() -> String {
    "request".to_string()
}

/// A parked request, waiting for continue / fail / fulfill.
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
    /// 请求头（响应侧暂停时也带上，方便直接看是哪个请求）。
    pub headers: Value,
    /// 响应侧暂停时的状态码（请求侧为 null）。
    #[serde(default)]
    pub status: Option<u16>,
    /// 响应侧暂停时的响应头（请求侧为 null）。
    #[serde(default)]
    pub response_headers: Value,
    #[serde(default)]
    pub post_data: Option<String>,
    /// 命中的规则 id / 名字，和 `stage` 一起回答「为什么停在这儿」。
    pub rule_id: String,
    #[serde(default)]
    pub rule_name: String,
    /// "request" | "response"
    pub stage: String,
    pub held_at: String,
}

/// One verdict, drained by the worker's tick (the CDP sink is worker-owned,
/// so UI actions go through this queue instead of calling CDP directly).
#[derive(Clone, Debug)]
pub enum BpCommand {
    /// 请求侧放行，可带改写。
    Continue {
        key: String,
        url: Option<String>,
        method: Option<String>,
        headers: Option<std::collections::BTreeMap<String, String>>,
        post_data: Option<String>,
    },
    /// 响应侧放行：只有状态码和响应头可改（见 `BreakpointRule::stage`）。
    ContinueResponse {
        key: String,
        status: Option<u16>,
        headers: Option<std::collections::BTreeMap<String, String>>,
    },
    /// 响应侧整体伪造：不发真实请求，直接编一个响应。
    Fulfill {
        key: String,
        status: u16,
        headers: std::collections::BTreeMap<String, String>,
        body: String,
        mime: Option<String>,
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
    ready: watch::Receiver<bool>,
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
    /// Interactive breakpoints: rules, parked requests, per-rule hit counts,
    /// verdicts to execute, and a generation counter the worker uses to know
    /// when to re-issue `Fetch.enable` with new Response-stage patterns.
    breakpoints: HashMap<String, Vec<BreakpointRule>>,
    /// profile → rule_id → 命中次数（规则删除后一起清掉）。
    bp_hits: HashMap<String, HashMap<String, u64>>,
    /// profile → 规则表版本号。改规则时 +1；worker 的 tick 发现对不上就重发
    /// `Fetch.enable`。**不重启 worker** —— 重启会掐掉 CDP 连接，正停在断点上的
    /// 请求会被一起带走，用户刚看到的那条就消失了。
    bp_gen: HashMap<String, u64>,
    holds: HashMap<String, Vec<BreakpointHold>>,
    bp_commands: HashMap<String, Vec<BpCommand>>,
    workers: HashMap<String, WorkerHandle>,
    /// Per-profile UA override params (already shaped for
    /// `Emulation.setUserAgentOverride`). Pushed at launch from the same
    /// fingerprint.json the engine reads, then replayed onto every page session
    /// so JS, HTTP and out-of-process iframes agree on UA/UA-CH.
    ua_overrides: HashMap<String, Value>,
}

static STATE: std::sync::LazyLock<Mutex<State>> =
    std::sync::LazyLock::new(|| Mutex::new(State::default()));

/// Build the `Emulation.setUserAgentOverride` payload for a profile.
///
/// Everything comes from the same `fingerprint.json` the engine loads, so the
/// renderer (JS) and the network stack (Sec-CH-UA-*) are fed one source of
/// truth. Returns None when the config carries no user_agent / brand_version —
/// an incomplete override would make things worse, not better.
pub fn build_ua_override(cfg: &serde_json::Map<String, Value>) -> Option<Value> {
    let nav = cfg.get("navigator")?.as_object()?;
    let ua = nav.get("user_agent")?.as_str()?.trim().to_string();
    if ua.is_empty() {
        return None;
    }
    let platform = nav.get("platform")?.as_str()?.to_string();
    let ch = cfg.get("client_hints").and_then(|v| v.as_object());

    // Refuse to guess a browser version: without brand_version the engine's own
    // value stands and this override is skipped entirely.
    let major = ch.and_then(|c| c.get("brand_version")).and_then(|v| v.as_str())?;
    if major.is_empty() {
        return None;
    }
    let full = ch
        .and_then(|c| c.get("brand_full_version"))
        .and_then(|v| v.as_str())
        .filter(|s| !s.is_empty())
        .unwrap_or(major);
    let brand = ch
        .and_then(|c| c.get("brand"))
        .and_then(|v| v.as_str())
        .filter(|s| !s.is_empty())
        .unwrap_or("Google Chrome");
    let grease_brand = ch
        .and_then(|c| c.get("grease_brand"))
        .and_then(|v| v.as_str())
        .filter(|s| !s.is_empty())
        .unwrap_or("Not?A_Brand");
    let grease_ver = ch
        .and_then(|c| c.get("grease_version"))
        .and_then(|v| v.as_str())
        .filter(|s| !s.is_empty())
        .unwrap_or("24");
    let grease_full = ch
        .and_then(|c| c.get("grease_full_version"))
        .and_then(|v| v.as_str())
        .filter(|s| !s.is_empty())
        .unwrap_or("24.0.0.0");
    let mobile = ch.and_then(|c| c.get("mobile")).and_then(|v| v.as_bool()).unwrap_or(false);
    let arch = ch
        .and_then(|c| c.get("architecture"))
        .and_then(|v| v.as_str())
        .filter(|s| !s.is_empty())
        .unwrap_or("x86");
    let bitness = ch
        .and_then(|c| c.get("bitness"))
        .and_then(|v| v.as_str())
        .filter(|s| !s.is_empty())
        .unwrap_or("64");
    let wow64 = ch.and_then(|c| c.get("wow64")).and_then(|v| v.as_bool()).unwrap_or(false);
    let pv = ch
        .and_then(|c| c.get("platform_version"))
        .and_then(|v| v.as_str())
        .unwrap_or("");
    let model = nav.get("model").and_then(|v| v.as_str()).unwrap_or("");

    // navigator.platform is a different string from the UA-CH platform name:
    // "MacIntel" vs "macOS", "Win32" vs "Windows".
    let nav_platform = nav
        .get("platform_value")
        .and_then(|v| v.as_str())
        .filter(|s| !s.is_empty())
        .map(|s| s.to_string())
        .unwrap_or_else(|| match platform.as_str() {
            "macOS" => "MacIntel".to_string(),
            "Windows" => "Win32".to_string(),
            "Linux" => "Linux x86_64".to_string(),
            "Android" => "Linux armv81".to_string(),
            "iOS" => "iPhone".to_string(),
            _ => String::new(),
        });

    // Real Chrome order: GREASE first, then Chromium, then the branded entry.
    Some(json!({
        "userAgent": ua,
        "platform": nav_platform,
        "userAgentMetadata": {
            "brands": [
                { "brand": grease_brand, "version": grease_ver },
                { "brand": "Chromium", "version": major },
                { "brand": brand, "version": major }
            ],
            "fullVersionList": [
                { "brand": grease_brand, "version": grease_full },
                { "brand": "Chromium", "version": full },
                { "brand": brand, "version": full }
            ],
            "fullVersion": full,
            "platform": platform,
            "platformVersion": pv,
            "architecture": arch,
            "model": model,
            "mobile": mobile,
            "bitness": bitness,
            "wow64": wow64
        }
    }))
}

/// Remember (or clear) a profile's UA override. Called at launch with params
/// built by [`build_ua_override`]; cleared when the profile stops.
pub fn set_ua_override(profile_id: &str, params: Option<Value>) {
    // Escape hatch for engines that already align UA-CH on their own: set
    // FORXY_NO_UA_OVERRIDE=1 and the CDP layer stands down, no rebuild needed.
    if std::env::var("FORXY_NO_UA_OVERRIDE").map(|v| v == "1").unwrap_or(false) {
        return;
    }
    let mut st = STATE.lock().unwrap_or_else(|p| p.into_inner());
    match params {
        Some(p) => {
            st.ua_overrides.insert(profile_id.to_string(), p);
        }
        None => {
            st.ua_overrides.remove(profile_id);
        }
    }
}

/// The UA override to replay onto a freshly attached page session.
fn ua_override_of(profile_id: &str) -> Option<Value> {
    STATE
        .lock()
        .unwrap_or_else(|p| p.into_inner())
        .ua_overrides
        .get(profile_id)
        .cloned()
}

/// OpenAI 的风控信号线：Statsig 事件上报 / AB 实验分流 / 遥测 / sentinel。
///
/// 真人 100% 会发这些请求，服务端靠它们建立账号的行为画像；本地一旦掐断，
/// 账号画像就是空的 —— 这比任何伪造的指纹都显眼。
const SIGNAL_MARKERS: &[&str] = &[
    "chatgpt.com/ces/",
    "ab.chatgpt.com",
    "awe/api/v2/rum",
    "sentinel.openai.com",
    "backend-api/sentinel",
    "statsig",
];

/// 当前 profile 的网络规则里，哪些「风控信号域」被 block 了。
///
/// 只看 `block` 字段：规则带 block 就是掐断，不管它挂在哪个域上。
pub fn blocked_signal_domains(profile_id: &str) -> Vec<String> {
    rules_snapshot(profile_id)
        .iter()
        .filter(|r| r.block.is_some())
        .filter(|r| {
            let url = r.url.to_ascii_lowercase();
            SIGNAL_MARKERS.iter().any(|m| url.contains(m))
        })
        .map(|r| r.url.clone())
        .collect()
}

/// 一键解除当前 profile 里所有「风控信号线」的拦截（直接删掉这些 block 规则）。
///
/// 这类规则省下的流量只有几 KB，代价是服务端完全看不到这个客户端的行为
/// 事件 —— 账号画像全空，邮箱注册环节往往直接被放行策略拦掉。这是最快的
/// 止血口：不用改代码、不用删缓存，改完立刻重发 `Fetch.enable`。
pub fn unblock_signal_domains(profile_id: &str) -> Result<Value> {
    ensure_loaded();
    let targets: Vec<String> = rules_snapshot(profile_id)
        .iter()
        .filter(|r| r.block.is_some())
        .filter(|r| {
            let url = r.url.to_ascii_lowercase();
            SIGNAL_MARKERS.iter().any(|m| url.contains(m))
        })
        .map(|r| r.id.clone())
        .collect();
    let mut removed: Vec<String> = Vec::new();
    for id in targets {
        if remove_rule(profile_id, &id).is_ok() {
            removed.push(id);
        }
    }
    Ok(json!({ "ok": true, "removed": removed, "count": removed.len() }))
}

/// 所有 profile 一并解除信号线拦截。规则表是 per-profile 存的，要逐个清。
pub fn unblock_signal_domains_all() -> Result<Value> {
    ensure_loaded();
    let profiles: Vec<String> = STATE
        .lock()
        .unwrap_or_else(|p| p.into_inner())
        .rules
        .keys()
        .cloned()
        .collect();
    let mut total = 0u64;
    let mut detail: Vec<Value> = Vec::new();
    for pid in profiles {
        if let Ok(out) = unblock_signal_domains(&pid) {
            let n = out.get("count").and_then(|v| v.as_u64()).unwrap_or(0);
            if n > 0 {
                total += n;
                detail.push(json!({ "profile_id": pid, "removed": n }));
            }
        }
    }
    Ok(json!({ "ok": true, "removed": total, "profiles": detail }))
}

fn rules_snapshot(profile_id: &str) -> Vec<NetRule> {    STATE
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

fn bump_bp_gen(profile_id: &str) -> u64 {
    let mut st = STATE.lock().unwrap_or_else(|p| p.into_inner());
    let g = st.bp_gen.entry(profile_id.to_string()).or_insert(0);
    *g += 1;
    *g
}

pub fn bp_gen_of(profile_id: &str) -> u64 {
    STATE
        .lock()
        .unwrap_or_else(|p| p.into_inner())
        .bp_gen
        .get(profile_id)
        .copied()
        .unwrap_or(0)
}

fn bp_rules_of(profile_id: &str) -> Vec<BreakpointRule> {
    STATE
        .lock()
        .unwrap_or_else(|p| p.into_inner())
        .breakpoints
        .get(profile_id)
        .cloned()
        .unwrap_or_default()
}

/// 规则 + 运行时状态（命中数 / 是否已停用）。命中数是**运行时**的，别混进
/// `BreakpointRule` —— 那份结构是用户配置，读回来要能原样写回去。
fn bp_view(profile_id: &str) -> Value {
    let rules = bp_rules_of(profile_id);
    let hits = STATE
        .lock()
        .unwrap_or_else(|p| p.into_inner())
        .bp_hits
        .get(profile_id)
        .cloned()
        .unwrap_or_default();
    let rows: Vec<Value> = rules
        .iter()
        .map(|r| {
            let n = hits.get(&r.id).copied().unwrap_or(0);
            let exhausted = r.hits_limit > 0 && n >= r.hits_limit as u64;
            json!({
                "id": r.id,
                "name": r.name,
                "enabled": r.enabled,
                "url": r.url,
                "method": r.method,
                "resource_types": r.resource_types,
                "status": r.status,
                "stage": r.stage,
                "hits_limit": r.hits_limit,
                "hits": n,
                "exhausted": exhausted,
                "active": r.enabled && !exhausted,
            })
        })
        .collect();
    Value::Array(rows)
}

/// 规则 + 运行状态（命中数 / 是否已停用），REST / Tauri / MCP 的读出口。
pub fn list_breakpoint_rules(profile_id: &str) -> Value {
    json!({
        "profile_id": profile_id,
        "count": bp_rules_of(profile_id).len(),
        "rules": bp_view(profile_id),
    })
}

fn validate_bp_rule(r: &BreakpointRule) -> Result<()> {
    if r.id.trim().is_empty() {
        return Err(anyhow!("breakpoint rule id must not be empty"));
    }
    if r.stage != "request" && r.stage != "response" {
        return Err(anyhow!("stage must be `request` or `response`, got `{}`", r.stage));
    }
    if !r.status.trim().is_empty() && r.stage != "response" {
        return Err(anyhow!("status 只在 stage=response 时有意义"));
    }
    // 以前不校验写法：填错的状态码条件在匹配时被当成「不限制」，规则会停在
    // 每一个响应上，用户还以为条件生效了。
    if !r.status.trim().is_empty() && !crate::packet_capture::status_spec_valid(&r.status) {
        return Err(anyhow!(
            "状态码条件写法不对：`{}`。可填 404（精确）、4xx / 5xx（一类）、error、>=500、<300",
            r.status.trim()
        ));
    }
    Ok(())
}

/// 整表替换 profile 的断点规则（前端「保存」用的就是这个，一次写入永不半途）。
pub fn set_breakpoint_rules(profile_id: &str, rules: Vec<BreakpointRule>) -> Result<Value> {
    for r in &rules {
        validate_bp_rule(r)?;
    }
    {
        let mut st = STATE.lock().unwrap_or_else(|p| p.into_inner());
        if rules.is_empty() {
            st.breakpoints.remove(profile_id);
        } else {
            st.breakpoints.insert(profile_id.to_string(), rules.clone());
        }
        // 规则删了就把它的命中数一起丢掉，免得 id 复用后继承旧计数。
        let live: std::collections::HashSet<&str> = rules.iter().map(|r| r.id.as_str()).collect();
        if let Some(h) = st.bp_hits.get_mut(profile_id) {
            h.retain(|k, _| live.contains(k.as_str()));
        }
    }
    bump_bp_gen(profile_id);
    // 停用/删除规则不会动已停住的请求 —— 把它们丢掉等于让页面永挂。
    Ok(json!({
        "ok": true,
        "profile_id": profile_id,
        "rules": bp_view(profile_id),
        "holds": list_holds(profile_id)["count"],
    }))
}

/// 新增或替换一条规则。
pub fn upsert_breakpoint_rule(profile_id: &str, rule: BreakpointRule) -> Result<Value> {
    validate_bp_rule(&rule)?;
    {
        let mut st = STATE.lock().unwrap_or_else(|p| p.into_inner());
        let list = st.breakpoints.entry(profile_id.to_string()).or_default();
        match list.iter_mut().find(|r| r.id == rule.id) {
            Some(slot) => *slot = rule.clone(),
            None => list.push(rule.clone()),
        }
    }
    bump_bp_gen(profile_id);
    Ok(json!({ "ok": true, "profile_id": profile_id, "rules": bp_view(profile_id) }))
}

/// 删除一条规则（已停住的请求保持停住，需要单独放行）。
pub fn delete_breakpoint_rule(profile_id: &str, rule_id: &str) -> Result<Value> {
    if rule_id.trim().is_empty() {
        return Err(anyhow!("rule id must not be empty"));
    }
    {
        let mut st = STATE.lock().unwrap_or_else(|p| p.into_inner());
        if let Some(list) = st.breakpoints.get_mut(profile_id) {
            list.retain(|r| r.id != rule_id);
            if list.is_empty() {
                st.breakpoints.remove(profile_id);
            }
        }
        if let Some(h) = st.bp_hits.get_mut(profile_id) {
            h.remove(rule_id);
        }
    }
    bump_bp_gen(profile_id);
    Ok(json!({ "ok": true, "profile_id": profile_id, "rules": bp_view(profile_id) }))
}

/// 清零命中计数（单条或全部）。停用的规则会被重新激活。
pub fn reset_breakpoint_hits(profile_id: &str, rule_id: Option<String>) -> Result<Value> {
    {
        let mut st = STATE.lock().unwrap_or_else(|p| p.into_inner());
        match rule_id.as_deref() {
            Some(id) if !id.trim().is_empty() => {
                if let Some(h) = st.bp_hits.get_mut(profile_id) {
                    h.remove(id);
                }
            }
            _ => {
                st.bp_hits.remove(profile_id);
            }
        }
    }
    bump_bp_gen(profile_id);
    Ok(json!({ "ok": true, "profile_id": profile_id, "rules": bp_view(profile_id) }))
}

/// 规则表 → CDP `Fetch.enable` patterns，按 stage 拆成（请求侧, 响应侧）。
///
/// **请求侧 pattern 必须按规则 URL 收窄，不能挂通配**：请求一旦被 CDP 拦截，
/// Chromium 就跳过 HTTP 缓存查找（Puppeteer 的已知行为——"enabling request
/// interception disables page caching"）。曾经无条件挂 Request 阶段 `*`，
/// 结果项目共享磁盘缓存只写不读（disk hits 恒 0），公共缓存白名单之外的
/// 请求每次全量重下，单次注册流量从十几 MB 涨到 50+ MB（实测 2026-09-18）。
/// 没有请求侧规则时就不给任何 Request pattern，让缓存照常工作。
///
/// 响应侧必须按 URL 收窄：挂一个 `*` 的 Response pattern 等于让每个响应都
/// 停下来问一句，代价全在用户身上（while 一条响应侧规则都没有时，白名单
/// 那几条照旧）。
///
/// CDP 的 `urlPattern` 是不带 `*` 就要求**完全相等**，而我们的规则语义是不
/// 带 `*` 按子串匹配。两者差得很远，所以这里补成 `*x*`；带 `*` 的照原样交
/// 给 CDP（它自己的首尾锚定和我们一致）。URL 为空/`*` 的规则语义是匹配一
/// 切，只能老老实实给通配 —— 此时缓存失效是该规则自带的代价。
pub fn rule_fetch_patterns(profile_id: &str) -> (Vec<Value>, Vec<Value>) {
    let mut req: Vec<Value> = Vec::new();
    let mut resp: Vec<Value> = Vec::new();
    let mut seen_req: std::collections::HashSet<String> = std::collections::HashSet::new();
    let mut seen_resp: std::collections::HashSet<String> = std::collections::HashSet::new();
    for r in bp_rules_of(profile_id) {
        if !r.enabled {
            continue;
        }
        let pattern = match r.url.trim() {
            "" | "*" => "*".to_string(),
            p if p.contains('*') => p.to_string(),
            p => format!("*{p}*"),
        };
        if r.stage == "response" {
            if seen_resp.insert(pattern.clone()) {
                resp.push(json!({ "urlPattern": pattern, "requestStage": "Response" }));
            }
        } else if seen_req.insert(pattern.clone()) {
            req.push(json!({ "urlPattern": pattern, "requestStage": "Request" }));
        }
    }
    (req, resp)
}

/// 网络拦截规则（NetRule）→ patterns。请求侧按 URL 收窄；带响应侧改写
/// （status/header，`needs_response_stage`）的规则额外补一条 Response
/// pattern —— 引擎不认 `interceptResponse: true`，响应侧必须显式挂 pattern
/// 才停得下来（mock/替换 body 在 Request 阶段就 fulfill，不需要）。
fn net_rule_patterns(profile_id: &str) -> (Vec<Value>, Vec<Value>) {
    ensure_loaded();
    let list = rules_snapshot(profile_id);
    let mut req: Vec<Value> = Vec::new();
    let mut resp: Vec<Value> = Vec::new();
    let mut seen_req: std::collections::HashSet<String> = std::collections::HashSet::new();
    let mut seen_resp: std::collections::HashSet<String> = std::collections::HashSet::new();
    for r in list {
        let pattern = match r.url.trim() {
            "" | "*" => "*".to_string(),
            p if p.contains('*') => p.to_string(),
            p => format!("*{p}*"),
        };
        if seen_req.insert(pattern.clone()) {
            req.push(json!({ "urlPattern": pattern, "requestStage": "Request" }));
        }
        let needs_resp_stage =
            matches!(r.response.as_ref(), Some(rm) if rm.needs_response_stage());
        if needs_resp_stage && seen_resp.insert(pattern.clone()) {
            resp.push(json!({ "urlPattern": pattern, "requestStage": "Response" }));
        }
    }
    (req, resp)
}

/// 组装 CDP `Fetch.enable` 的完整 pattern 表（新会话 attach 和规则表变更
/// 重发共用）。
///
/// 请求侧**不再无条件挂 `*` 通配**：被 CDP 拦截的请求会跳过 HTTP 缓存
/// 查找（Chromium 行为，Puppeteer 文档同款警告），通配等于把项目共享磁盘
/// 缓存整体关掉 —— 缓存只写不读（disk hits 恒 0），公共缓存白名单之外的
/// 请求每次全量重下，单次注册流量从十几 MB 涨到 50+ MB（实测 2026-09-18）。
/// 现在请求侧只挂三类：
///   1. 公共缓存白名单前缀 —— 公共缓存的直接回包（Request 阶段 fulfill）
///      和首次捕获（Response 阶段写回）都靠它，两者都要挂；
///   2. 请求侧规则（断点 + NetRule，按 URL 收窄）；
///   3. 省流模式 —— 按 CDP 资源类型拦截，urlPattern 表达不了，通配是
///      省流模式自带的代价（用户显式开启才生效）。
fn fetch_enable_patterns(profile_id: &str) -> Vec<Value> {
    let mut patterns: Vec<Value> = Vec::new();
    for prefix in crate::public_cache::whitelist_prefixes() {
        patterns.push(json!({
            "urlPattern": format!("{prefix}*"),
            "requestStage": "Request",
        }));
        patterns.push(json!({
            "urlPattern": format!("{prefix}*"),
            "requestStage": "Response",
        }));
    }
    let (req, resp) = rule_fetch_patterns(profile_id);
    patterns.extend(req);
    patterns.extend(resp);
    let (net_req, net_resp) = net_rule_patterns(profile_id);
    patterns.extend(net_req);
    patterns.extend(net_resp);
    if save_data_mode(profile_id).is_some() {
        patterns.push(json!({ "urlPattern": "*", "requestStage": "Request" }));
    }
    patterns
}

/// Does this record satisfy the rule's method / resourceType / status / URL
/// conditions? Kept in one place so 试匹配 and 真实拦截 不会各说各话。
fn bp_rule_matches(r: &BreakpointRule, url: &str, method: &str, rt: &str, status: Option<u16>) -> bool {
    if !r.method.trim().is_empty() && !method.eq_ignore_ascii_case(r.method.trim()) {
        return false;
    }
    if !r.resource_types.is_empty() && !r.resource_types.iter().any(|x| x.eq_ignore_ascii_case(rt)) {
        return false;
    }
    let st = r.status.trim();
    // `failed = false`：响应侧暂停意味着请求**拿到了**响应，CDP 层面的
    // net::ERR_* 不会出现在这里，所以 `status:error` 在这里等价于 >=400。
    // 写法不合法的条件按「不命中」处理：保存时已经校验过，这里只兜住旧数据。
    if !st.is_empty() && !crate::packet_capture::status_spec_valid(st) {
        return false;
    }
    if !st.is_empty() && !crate::packet_capture::status_matches(status, false, st) {
        return false;
    }
    match r.url.trim() {
        "" | "*" => true,
        pattern => url_match(pattern, url),
    }
}

/// First rule (insertion order wins) that matches and still has budget left.
fn match_breakpoint(
    profile_id: &str,
    url: &str,
    method: &str,
    rt: &str,
    status: Option<u16>,
    stage: &str,
) -> Option<BreakpointRule> {
    let hits = STATE
        .lock()
        .unwrap_or_else(|p| p.into_inner())
        .bp_hits
        .get(profile_id)
        .cloned()
        .unwrap_or_default();
    bp_rules_of(profile_id).into_iter().find(|r| {
        r.enabled
            && r.stage == stage
            && bp_rule_matches(r, url, method, rt, status)
            && !(r.hits_limit > 0 && hits.get(&r.id).copied().unwrap_or(0) >= r.hits_limit as u64)
    })
}

fn bump_bp_hit(profile_id: &str, rule_id: &str) -> u64 {
    let mut st = STATE.lock().unwrap_or_else(|p| p.into_inner());
    let n = st
        .bp_hits
        .entry(profile_id.to_string())
        .or_default()
        .entry(rule_id.to_string())
        .or_insert(0);
    *n += 1;
    *n
}

/// 试匹配：拿一条「假想请求」跑一遍规则表，回答「会不会停、停在哪条」。
/// 不计数、不改状态 —— 它就是个干跑。
pub fn bp_test(
    profile_id: &str,
    url: &str,
    method: &str,
    resource_type: &str,
    status: Option<u16>,
) -> Result<Value> {
    if url.trim().is_empty() {
        return Err(anyhow!("url must not be empty"));
    }
    let stage = if status.is_some() { "response" } else { "request" };
    let hit = match_breakpoint(profile_id, url, method, resource_type, status, stage);
    Ok(json!({
        "profile_id": profile_id,
        "url": url,
        "method": method,
        "resource_type": resource_type,
        "status": status,
        "stage": stage,
        "matched": hit.as_ref().map(|r| json!({
            "rule_id": r.id,
            "rule_name": r.name,
            "stage": r.stage,
        })),
    }))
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

/// 待决记录里最多放多大的请求体（它要原样发给界面编辑）。
const HOLD_POST_DATA_CAP: usize = 1024 * 1024;

/// `Fetch.requestPaused` 里的请求体：小的时候是 `postData` 字符串，大了改用
/// `postDataEntries`（分块、base64）。
///
/// 以前按 HAR 的形状读 `postData.text` —— 协议里没有这一层，请求侧断点的待决记录里
/// 请求体永远是空的（实测 2026-12-05，内核 156）。
///
/// pub：集成测试（tests/fetch_intercept_bp.rs）覆盖两种形状。
pub fn post_data_of(req: &Value) -> Option<String> {
    if let Some(s) = req.get("postData").and_then(|v| v.as_str()) {
        return Some(s.to_string());
    }
    let entries = req.get("postDataEntries")?.as_array()?;
    let mut out: Vec<u8> = Vec::new();
    for e in entries {
        let Some(b) = e.get("bytes").and_then(|v| v.as_str()) else { continue };
        match base64::engine::general_purpose::STANDARD.decode(b) {
            Ok(chunk) => out.extend_from_slice(&chunk),
            Err(_) => return None,
        }
        if out.len() > HOLD_POST_DATA_CAP {
            return None;
        }
    }
    String::from_utf8(out).ok()
}

/// 断点放行时发给 `Fetch.continueRequest` 的完整请求头（`[{name, value}]`）。
///
/// 这个参数是**整份替换**，不是合并：只发改动的那几个，原请求里其它头全被丢掉；值为空的
/// 头会原样发成空头，不会被删掉（真机实测 2026-12-05：X-Keep 丢了、X-Drop 变成空头）。
/// 所以从原请求头出发：和改动同名的（不分大小写）先摘掉，改动里值非空的再放回去 ——
/// 改动里值为空就是「删掉这个头」。
///
/// pub：集成测试（tests/fetch_intercept_bp.rs）覆盖合并规则。
pub fn merge_continue_headers(
    original: &Value,
    edits: &std::collections::BTreeMap<String, String>,
) -> Value {
    let mut merged: Vec<(String, String)> = Vec::new();
    // 引擎给的是对象（名字 → 值）；万一是 `[{name, value}]` 数组也认。
    match original {
        Value::Object(map) => {
            for (k, v) in map {
                if let Some(s) = v.as_str() {
                    merged.push((k.clone(), s.to_string()));
                }
            }
        }
        Value::Array(list) => {
            for h in list {
                match (h.get("name").and_then(|v| v.as_str()), h.get("value").and_then(|v| v.as_str())) {
                    (Some(k), Some(v)) if !k.is_empty() => merged.push((k.to_string(), v.to_string())),
                    _ => {}
                }
            }
        }
        _ => {}
    }
    for (k, v) in edits {
        merged.retain(|(name, _)| !name.eq_ignore_ascii_case(k));
        if !v.is_empty() {
            merged.push((k.clone(), v.clone()));
        }
    }
    Value::Array(merged.into_iter().map(|(k, v)| json!({ "name": k, "value": v })).collect())
}

/// 造一条待决记录。请求侧 / 响应侧只差几个字段，共用一份去重 + 上限逻辑。
#[allow(clippy::too_many_arguments)]
fn make_hold(
    key: &str,
    request_id: &str,
    session: &str,
    rule: &BreakpointRule,
    stage: &str,
    req: &Value,
    params: &Value,
) -> BreakpointHold {
    BreakpointHold {
        key: key.to_string(),
        request_id: request_id.to_string(),
        session: session.to_string(),
        url: req.get("url").and_then(|v| v.as_str()).unwrap_or("").to_string(),
        method: req.get("method").and_then(|v| v.as_str()).unwrap_or("GET").to_string(),
        resource_type: params.get("resourceType").and_then(|v| v.as_str()).map(str::to_string),
        headers: req.get("headers").cloned().unwrap_or(json!({})),
        status: params
            .get("responseStatusCode")
            .and_then(|v| v.as_u64())
            .map(|n| n as u16),
        response_headers: params.get("responseHeaders").cloned().unwrap_or(Value::Null),
        post_data: post_data_of(req),
        rule_id: rule.id.clone(),
        rule_name: if rule.name.trim().is_empty() {
            rule.id.chars().take(8).collect()
        } else {
            rule.name.clone()
        },
        stage: stage.to_string(),
        held_at: chrono::Utc::now().to_rfc3339_opts(chrono::SecondsFormat::Millis, true),
    }
}

/// 返回是否真的入了队。同一条请求的重复暂停事件返回 false —— 这种情况不该
/// 再记一次命中。
fn park_hold(profile_id: &str, hold: BreakpointHold) -> bool {
    let key = hold.key.clone();
    // Duplicate pause events for the same request are ignored, and the queue
    // is bounded: a runaway page must not pin unbounded memory while parked.
    let evicted: Option<String> = {
        let mut st = STATE.lock().unwrap_or_else(|p| p.into_inner());
        let list = st.holds.entry(profile_id.to_string()).or_default();
        if list.iter().any(|h| h.key == key) {
            return false;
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
    true
}

/// 连接没了 = 停在上面的请求一起没了。devtools 会话断开时 Chromium 会把所有被
/// Fetch 暂停的请求放行（或直接判失败），重连之后旧记录全是幽灵：界面里永远
/// 「等待放行」，点放行也只是往新连接发一条对不上号的命令。
fn drop_stale_holds(profile_id: &str) -> usize {
    let mut st = STATE.lock().unwrap_or_else(|p| p.into_inner());
    st.bp_commands.remove(profile_id);
    st.holds.remove(profile_id).map(|l| l.len()).unwrap_or(0)
}

/// 请求侧命中检查。命中则把记录塞进待决队列，返回 true
/// （调用方必须**不**再对这次暂停发任何 CDP 命令 —— 暂停就这样挂着）。
pub fn park_request_breakpoint(
    profile_id: &str,
    key: &str,
    request_id: &str,
    session: &str,
    url: &str,
    method: &str,
    resource_type: &str,
    req: &Value,
    params: &Value,
) -> bool {
    let Some(rule) = match_breakpoint(profile_id, url, method, resource_type, None, "request") else {
        return false;
    };
    if !park_hold(
        profile_id,
        make_hold(key, request_id, session, &rule, "request", req, params),
    ) {
        return true;
    }
    // 入队成功才计命中：重复的暂停事件不再白加一次。
    bump_bp_hit(profile_id, &rule.id);
    true
}

/// 响应侧命中检查。语义同上，但条件是响应状态码。
pub fn park_response_breakpoint(
    profile_id: &str,
    key: &str,
    request_id: &str,
    session: &str,
    url: &str,
    method: &str,
    resource_type: &str,
    status: Option<u16>,
    req: &Value,
    params: &Value,
) -> bool {
    let Some(rule) = match_breakpoint(profile_id, url, method, resource_type, status, "response") else {
        return false;
    };
    if !park_hold(
        profile_id,
        make_hold(key, request_id, session, &rule, "response", req, params),
    ) {
        return true;
    }
    bump_bp_hit(profile_id, &rule.id);
    true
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

fn hold_stage(profile_id: &str, key: &str) -> Option<String> {
    STATE
        .lock()
        .unwrap_or_else(|p| p.into_inner())
        .holds
        .get(profile_id)?
        .iter()
        .find(|h| h.key == key)
        .map(|h| h.stage.clone())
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

/// Release a parked **请求侧** hold, optionally with edits applied on the way
/// out. 响应侧的记录请走 `bp_continue_response` / `bp_fulfill` —— 它只能改
/// 状态码和响应头，改 URL / 请求体对它没有意义。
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
    if hold_stage(profile_id, key).as_deref() == Some("response") {
        return bp_continue_response(profile_id, key, None, headers);
    }
    let n = queue_bp_command(profile_id, BpCommand::Continue { key: key.to_string(), url, method, headers, post_data });
    Ok(json!({ "ok": true, "queued": n }))
}

/// 响应侧放行：只能改状态码 + 响应头（Chromium 152 起 continueResponse 不收 body）。
pub fn bp_continue_response(
    profile_id: &str,
    key: &str,
    status: Option<u16>,
    headers: Option<std::collections::BTreeMap<String, String>>,
) -> Result<Value> {
    if key.trim().is_empty() {
        return Err(anyhow!("hold key must not be empty"));
    }
    let n = queue_bp_command(
        profile_id,
        BpCommand::ContinueResponse {
            key: key.to_string(),
            status,
            headers,
        },
    );
    Ok(json!({ "ok": true, "queued": n }))
}

/// 响应侧整体伪造：不发真实请求，直接编一个响应（状态码 / 头 / body）。
/// 这是响应侧唯一能改 body 的路子 —— 改不动就换掉整个响应。
pub fn bp_fulfill(
    profile_id: &str,
    key: &str,
    status: Option<u16>,
    headers: Option<std::collections::BTreeMap<String, String>>,
    body: String,
    mime: Option<String>,
) -> Result<Value> {
    if key.trim().is_empty() {
        return Err(anyhow!("hold key must not be empty"));
    }
    let n = queue_bp_command(
        profile_id,
        BpCommand::Fulfill {
            key: key.to_string(),
            status: status.unwrap_or(200),
            headers: headers.unwrap_or_default(),
            body,
            mime,
        },
    );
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

/// Release every parked request of the profile unchanged（按各自的方向选命令）。
pub fn bp_continue_all(profile_id: &str) -> Result<Value> {
    let holds: Vec<BreakpointHold> = STATE
        .lock()
        .unwrap_or_else(|p| p.into_inner())
        .holds
        .get(profile_id)
        .cloned()
        .unwrap_or_default();
    for h in &holds {
        if h.stage == "response" {
            queue_bp_command(
                profile_id,
                BpCommand::ContinueResponse {
                    key: h.key.clone(),
                    status: None,
                    headers: None,
                },
            );
        } else {
            queue_bp_command(
                profile_id,
                BpCommand::Continue {
                    key: h.key.clone(),
                    url: None,
                    method: None,
                    headers: None,
                    post_data: None,
                },
            );
        }
    }
    Ok(json!({ "ok": true, "released": holds.len() }))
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
    let (ready_tx, ready_rx) = watch::channel(false);
    let pid = profile_id.to_string();
    let task_pid = pid.clone();
    // 断点规则的增删改都从同步 Tauri 命令进来，会落到主线程 —— 用 detach
    // 而不是裸 `tokio::spawn`，否则一保存规则就 abort 整个进程。
    let task = crate::spawn::detach(async move {
        run_worker(task_pid, rx, ready_tx).await;
    });
    st.workers.insert(pid, WorkerHandle { cancel: tx, ready: ready_rx, task });
}

/// Wait until browser-level auto-attach is installed. New tabs are then
/// paused before their first request and configured by the worker before
/// they are allowed to run. A timeout keeps launch usable if CDP is broken.
pub async fn wait_worker_ready(profile_id: &str, timeout: Duration) -> Result<()> {
    let mut ready = {
        let st = STATE.lock().unwrap_or_else(|p| p.into_inner());
        st.workers.get(profile_id).ok_or_else(|| anyhow!("intercept worker missing"))?.ready.clone()
    };
    tokio::time::timeout(timeout, async {
        loop {
            if *ready.borrow() {
                return Ok(());
            }
            ready.changed().await.map_err(|_| anyhow!("intercept worker stopped before ready"))?;
        }
    })
    .await
    .map_err(|_| anyhow!("intercept worker ready timeout"))?
}

/// 全局配置（如公共缓存白名单）变化后，重启所有运行中的 worker，让
/// Fetch.enable 的 urlPattern（请求侧/响应侧都依赖当前白名单）立即刷新。
/// 全局拦截 pattern 变化（白名单被自动学习扩充）后，让运行中的 worker 在下一拍
/// 重新下发 Fetch.enable。
///
/// 与 `refresh_all_workers` 的分工：后者会 stop + spawn，而自动学习的调用点就在
/// worker 自己的事件循环里 —— 停掉自己会打断正在处理的事件。bump 世代只改一个
/// 计数器，事件循环本来就会比对它并重发 Fetch.enable。
pub fn refresh_all_worker_patterns() {
    let ids: Vec<String> = STATE
        .lock()
        .unwrap_or_else(|p| p.into_inner())
        .workers
        .keys()
        .cloned()
        .collect();
    for id in ids {
        bump_bp_gen(&id);
    }
}

pub fn refresh_all_workers() {
    let ids: Vec<String> = STATE
        .lock()
        .unwrap_or_else(|p| p.into_inner())
        .workers
        .keys()
        .cloned()
        .collect();
    for id in ids {
        refresh_worker(&id);
    }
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

async fn run_worker(profile_id: String, mut cancel: watch::Receiver<bool>, ready: watch::Sender<bool>) {
    let mut backoff_ms = 300u64;
    // 「profile 已经不在运行」是终止性错误：worker 是随 profile 启动注册的，
    // 引擎退出后就没有可 attach 的对象了。原来这里以 5s 上限无限重试，一个
    // 僵死的 worker 能刷出上千条同样的日志（2026-10-29 实测 1307 条），除了
    // 噪声，还会让下一次 wait_worker_ready 白等满整个超时。
    let mut gone_streak = 0u32;
    // 一次连接活够这么久才算"稳定过"。没有这条，退避只涨不落：偶发一次抖动
    // 之后，后面每次重连都要白等 5s，用户看到的就是"新标签页要卡好几秒"。
    const STABLE_RUN: Duration = Duration::from_secs(30);
    // worker 因「profile 已经停了」退出时，停在断点上的请求也随连接一起没了：
    // 待决列表别留到下一次启动才清。
    let _holds_guard = DropHoldsOnExit(profile_id.clone());
    loop {
        if *cancel.borrow() {
            return;
        }
        let attempt_started = Instant::now();
        match worker_once(&profile_id, &mut cancel, &ready).await {
            Ok(()) => return, // clean shutdown (cancel while connected)
            Err(e) => {
                let ran_for = attempt_started.elapsed();
                let _ = ready.send(false);
                eprintln!("[net-intercept] worker {profile_id}: {e}");
                if *cancel.borrow() {
                    return;
                }
                if is_profile_gone(&e) {
                    gone_streak += 1;
                    if gone_streak >= 3 {
                        eprintln!(
                            "[net-intercept] worker {profile_id}: profile gone {gone_streak}x — worker exits instead of retrying"
                        );
                        return;
                    }
                } else {
                    gone_streak = 0;
                }
                tokio::select! {
                    _ = tokio::time::sleep(std::time::Duration::from_millis(backoff_ms)) => {}
                    _ = cancel.changed() => return,
                }
                backoff_ms = if ran_for >= STABLE_RUN {
                    300
                } else {
                    (backoff_ms * 2).min(5000)
                };
            }
        }
    }
}

/// worker 的错误是否属于「这个 profile 已经不该再 attach」的终止性情况。
///
/// 只看目标是否消失，不看网络/TLS 之类的瞬时错误 —— 后者仍然值得退避重试。
fn is_profile_gone(err: &anyhow::Error) -> bool {
    let text = err.to_string();
    text.contains("profile not running with CDP") || text.contains("intercept worker missing")
}

/// worker 退出（任何原因）时清掉这个 profile 的待决断点记录。
struct DropHoldsOnExit(String);

impl Drop for DropHoldsOnExit {
    fn drop(&mut self) {
        drop_stale_holds(&self.0);
    }
}

// ======================= CDP worker =======================

/// 拦截 worker 的调用上下文。
///
/// 连接本身（socket、命令与事件的路由、掉线收尾）已经上移到 `cdp_conn`；这里
/// 只保留与拦截业务有关的状态：归属身份，以及「下一条命令打向哪个 session」。
struct Ctx {
    conn: CdpHandle,
    /// Session the next `call()` targets. Per-event handlers reassign it to
    /// the session the event arrived on before issuing CDP calls.
    session: String,
    profile_id: String,
    /// 归属项目（profile 档案里的 project_id，worker 启动时解析一次）。
    /// None = 未关联项目/项目已删 → 计数落 "unassigned" 桶。
    project_id: Option<String>,
}

/// A public static response seen outside the Fetch URL patterns. Its body can
/// be read through Network after loadingFinished without intercepting the
/// request (and without disabling Chromium's own HTTP-cache lookup).
struct ObservedStatic {
    url: String,
    headers: Vec<Value>,
}

impl Ctx {
    /// 发一条命令到显式指定的 session（`None` = 浏览器级）。
    async fn call_on(&self, session: Option<&str>, method: &str, params: Value) -> Result<Value> {
        self.conn.call(session, method, params).await
    }

    /// 发一条命令到当前 session。
    async fn call(&self, method: &str, params: Value) -> Result<Value> {
        self.call_on(Some(&self.session), method, params).await
    }

    /// 控制面命令：本机回环是毫秒级，给个短上限。
    ///
    /// 只用于"装拦截 / 放行"这类**必须尽快结束**的调用。数据面
    /// （`continueRequest` / `fulfillRequest` / `continueResponse`）不要用 ——
    /// 它们的等待可能合法地很长，那里仍然是连接级的 `Timeout::None`。
    async fn call_on_timeout(
        &self,
        session: Option<&str>,
        method: &str,
        params: Value,
        timeout: Duration,
    ) -> Result<Value> {
        self.conn.call_timeout(session, method, params, timeout).await
    }
}

/// attach 阶段控制面命令的上限。本机回环是毫秒级，3s 已经极度宽松；
/// 目的不是"等得起"，而是"等不起也必须有尽头"。
const CONTROL_TIMEOUT: Duration = Duration::from_secs(3);

/// 新标签页 attach 时，**回包要等渲染进程**的那两条命令（UA 覆盖、限速）的上限。
///
/// 前台新标签页：渲染进程一起来就回包，实测几十毫秒以内，这个上限碰不到。
///
/// 后台打开的新标签页（点 `target="_blank"` 的链接那种）在提交导航之前**没有
/// 渲染进程**，而导航又被 `waitForDebuggerOnStart` 冻着、要等这里放行才开始 ——
/// 这两条命令于是谁也等不到谁，只能等超时。以前上限是 3s：放行排在它们后面，
/// 实测（内核 156）点完链接 6.0 秒主文档请求才发出，标签页空白 6 秒。
///
/// 超时之后直接放行是安全的：浏览器一侧的生效在命令**派发**时就完成了（实测
/// 那条 6 秒后发出的主文档请求，UA / UA-CH 与配置一致），而且同一条连接的
/// 命令是先进先出 —— 覆盖一定排在 `runIfWaitingForDebugger` 前面被处理。
const ATTACH_REPLY_TIMEOUT: Duration = Duration::from_millis(500);

/// 健康探针的单次上限。本机回环应当毫秒级；超过 1.5s 基本可以认定这条连接
/// 已经没有救了（连丢两次才算数，见 `worker_once` 的 health 分支）。
const HEALTH_PROBE_TIMEOUT: Duration = Duration::from_millis(1500);

/// 事件循环体一次迭代的最长合法耗时，超过即判"卡死"。
///
/// 正常的迭代远小于 1 秒。唯一合法的慢路径是新标签页的 attach 安装：Fetch.enable
/// 上限 3s，要等渲染进程的两条各 500ms（见 [`ATTACH_REPLY_TIMEOUT`]），全部超时
/// 也只到 4s。所以 20s 还没转完一圈，只可能是某个不设超时的数据面调用
/// （`continueRequest` / `fulfillRequest` 之类，连接级 `Timeout::None`）等不到回包了。
const LOOP_STALL: Duration = Duration::from_secs(20);
/// 看门狗的检查间隔。
const LOOP_STALL_CHECK: Duration = Duration::from_secs(5);
/// 循环在 `select!` 里空等时给看门狗报平安的节拍。
const LOOP_ALIVE_TICK: Duration = Duration::from_secs(1);

/// `worker_once` 返回时停掉看门狗。
struct StallWatchdog(tokio::task::JoinHandle<()>);

impl Drop for StallWatchdog {
    fn drop(&mut self) {
        self.0.abort();
    }
}

/// 放行一个被 `waitForDebuggerOnStart` 冻结的 target。
///
/// **刻意不等回包。** 这是所有新标签页（以及新 service worker / OOPIF）的
/// 唯一解冻路径 —— 一旦这次调用自己卡住，后面每一个新标签页都会跟着陪葬，
/// 而已经打开的页面毫发无损（它们早就放行过了）。不等回包仍然安全：
/// writer 是单任务 FIFO 队列，调用方在放行之前已经把 `Fetch.enable` await
/// 完成（入队更早），"先装拦截、再放行"的顺序不会乱；`runIfWaitingForDebugger`
/// 本身也是幂等的，重复发没有副作用。
fn resume_target(conn: &CdpHandle, session: &str) {
    if session.is_empty() {
        return;
    }
    let conn = conn.clone();
    let session = session.to_string();
    crate::spawn::detach(async move {
        let _ = conn
            .call(Some(&session), "Runtime.runIfWaitingForDebugger", json!({}))
            .await;
    });
}

/// 给一个页面会话开 Network 域（只读，只为缓存命中统计），**不等回包**。
///
/// 放在 [`resume_target`] 之后调用：这条命令的回包同样要等渲染进程，放进 attach
/// 流程里同步等，后台新标签页就得为一条纯统计多空白一个超时周期。
fn observe_network(conn: &CdpHandle, session: &str, profile_id: &str) {
    if session.is_empty() {
        return;
    }
    let conn = conn.clone();
    let session = session.to_string();
    let profile_id = profile_id.to_string();
    crate::spawn::detach(async move {
        if let Err(e) = conn
            .call_timeout(Some(&session), "Network.enable", json!({}), CONTROL_TIMEOUT)
            .await
        {
            eprintln!(
                "[net-intercept] worker {profile_id}: Network.enable unavailable, http-cache hit stats disabled: {e}"
            );
        }
    });
}

/// 让 `worker_once` 的**每一条**返回路径都确定性关闭连接。
///
/// 为什么不能靠默认的"最后一个句柄消失才关"：意外退出（事件总线 lag、心跳失败、
/// socket 报错）之后，后台捕获任务手里可能还攥着 `CdpHandle` clone，socket 会
/// 多活十几秒。这段时间里**旧连接的 `autoAttach(waitForDebuggerOnStart: true)`
/// 依然生效** —— 新标签页会被新旧两条连接同时冻结，而旧连接已经没有事件循环
/// 去 resume 它们了。那正好又回到"新标签页永远打不开"。
struct CloseConnOnDrop(CdpConn);

impl Drop for CloseConnOnDrop {
    fn drop(&mut self) {
        self.0.close();
    }
}

async fn worker_once(
    profile_id: &str,
    cancel: &mut watch::Receiver<bool>,
    ready: &watch::Sender<bool>,
) -> Result<()> {
    let cdp = Tracker::shared()
        .cdp(profile_id)
        .ok_or_else(|| anyhow!("profile not running with CDP"))?;

    // 拦截走自己独占的一条连接（不复用 packet_capture 或 cdp_min 的）：一个被
    // inject 延迟 / 断点 park 住的暂停只影响这条连接。命令与事件的路由交给
    // `cdp_conn` —— 它先起 reader 再把句柄交出来，所以 setAutoAttach 在 setup
    // 期间为已有标签页发出的 `Target.attachedToTarget` 不会被丢掉。
    //
    // 超时策略：这里**刻意不设**（`Timeout::None`）。带 Fetch 暂停的调用可能
    // 合法地等很久，而 socket 死掉时由 reader drain 未决调用兜底。
    // 控制面命令另外用 `call_on_timeout(CONTROL_TIMEOUT)` 单独设上限。
    //
    // `CloseConnOnDrop`：本函数任何一条返回路径（包括下面 lag 触发的重建）都会
    // 立刻关掉 socket，不留"旧连接还挂着 autoAttach"的窗口。
    let conn = CloseConnOnDrop(CdpConn::open(&cdp.web_socket_debugger_url, Timeout::None).await?);
    let mut events = conn.0.handle().subscribe();
    // 新连接上不可能有旧连接的暂停：上一条连接断开时 Chromium 已经把它们全放行了。
    let stale = drop_stale_holds(profile_id);
    if stale > 0 {
        eprintln!("[net-intercept] worker {profile_id}: dropped {stale} breakpoint hold(s) left over from a closed connection");
    }

    let mut worker = Ctx {
        conn: conn.0.handle(),
        session: String::new(),
        profile_id: profile_id.to_string(),
        // 项目归因按 worker 会话解析一次即可：profile_set_project 中途改绑
        // 极少见，不值得在每个缓存事件上多读一次档案。
        project_id: crate::profile::load_raw(profile_id).ok().and_then(|sp| sp.meta.project_id),
    };

    // Auto-attach to every child target of the profile browser: all open
    // windows/tabs plus any opened later (automation clients open their own
    // tabs via Target.createTarget). Existing tabs are attached immediately;
    // future ones as they appear. New targets must wait for us to install
    // Fetch/Network before they run, otherwise fast parallel registration
    // tabs can make their static requests before cache interception exists.
    worker
        .call_on(
            None,
            "Target.setAutoAttach",
            json!({ "autoAttach": true, "waitForDebuggerOnStart": true, "flatten": true }),
        )
        .await?;
    let _ = ready.send(true);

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
    // 兜底：只按 requestId 记"这条被公共缓存 fulfil 过"。CDP 的 requestId 在同一
    // 浏览器实例内唯一，而 `session::requestId` 的对齐实测会失配（失配时被缓存的
    // 请求会被当成真下载计入消耗）。宁可少记（保守）也不能虚增。
    let mut public_fulfilled_rid: HashSet<String> = HashSet::new();
    // 本地合成响应（命中回放/mock/伪造）在 **Network 事件流里**的 requestId。
    // 必须在这里记：Fetch.fulfillRequest 的 requestId 与随后 Network 事件的
    // requestId 并不是同一个，只按 fulfill 侧记会漏（实测 misses 已经归零，
    // 但字节仍从 loadingFinished 的兜底分支漏进 net，且落进 "other" 桶）。
    let mut synthesized_net: HashSet<String> = HashSet::new();
    // 等待 loadingFinished 判决的静态请求：key -> (resourceSize, resourceType)。
    // 本引擎（Chromium 152 构建）的 responseReceived 对缓存命中的响应**不带
    // fromDiskCache/cachedTime，requestServedFromCache 也缺失**（实测
    // 2026-09-18：五次运行 disk_hits/mem_hits 恒 0，而 shard 文件系统证据
    // 显示缓存复用真实发生）——所以收到静态 responseReceived 时不能立即
    // 判「未命中」，先挂起，等 loadingFinished 的 encodedDataLength 定案：
    // 0 字节 = 缓存服务（没走网络），>0 = 真实下载（计未命中 + 净流量）。
    let mut pending_net: HashMap<String, (u64, String)> = HashMap::new();
    // Network.responseReceived has no method; pair it with requestWillBeSent
    // so only GETs can be saved by the passive observation path.
    let mut request_methods: HashMap<String, String> = HashMap::new();
    let mut observed_static: HashMap<String, ObservedStatic> = HashMap::new();
    // Body reads run off the event loop: a burst of static assets must not
    // make the CDP event subscriber lag and drop later Network events.
    let capture_slots = Arc::new(Semaphore::new(8));
    let mut capture_tasks = JoinSet::new();
    // Page sessions with Fetch+Network enabled.
    let mut sessions: HashSet<String> = HashSet::new();
    // Pauses parked by an injected `delay_ms`, keyed by due time (+ a sequence
    // number so two events due at the same instant both survive).
    let mut delayed: BTreeMap<(Instant, u64), Value> = BTreeMap::new();
    let mut delay_seq: u64 = 0;
    // Poll cadence for interactive-breakpoint verdicts queued by the UI.
    let mut bp_tick = tokio::time::interval(Duration::from_millis(250));
    // socket 静默死亡的兜底。对端半开 / NAT 超时 / 引擎崩溃时不会有任何事件
    // 到达，而事件总线也不会自己发 `Closed`（发送端还好端端挂在 `Shared` 里）
    // —— `recv_strict()` 会永久阻塞，worker 变成僵尸：不报错、不重建，新标签页
    // 永远停在冻结态。
    //
    // 只查 `is_closed()` 不够：那只在 reader 已经退出时才为真，而真正的半开
    // 连接上 reader 正安安静静地卡在 `stream.next()` 里。必须**主动问一句**。
    let mut health = tokio::time::interval(Duration::from_secs(5));
    health.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
    let mut probe_misses = 0u32;
    // 上次生效的断点规则表版本号。对不上就重发 `Fetch.enable` —— 响应侧断点
    // 需要 Response-stage pattern，而 pattern 只能在 enable 时给。
    // 初值取当前版本：worker 起来时 attach 那一刻已经按当前规则表 enable 过了。
    let mut applied_bp_gen: u64 = bp_gen_of(profile_id);

    // 循环体卡死的兜底。
    //
    // 上面的 health 心跳只在循环回到 `select!` 时才被评估：循环体里任何一个不设
    // 超时的数据面调用若等不到回包（渲染进程僵住时 `Network.enable` 就会这样，
    // 日志里有先例），心跳永远轮不到执行 —— worker 不报错、不重建，之后每个新
    // 标签页都冻在 `Target.attachedToTarget` 的队尾。所以由一个独立任务盯着
    // 「循环有多久没转完一圈」：循环每转一圈在圈头报时，空等时由 alive_tick 报时；
    // 两个都不动，就是在跑的那一圈卡住了。
    let loop_base = Instant::now();
    let progressed = Arc::new(AtomicU64::new(0));
    let watchdog = {
        let progressed = progressed.clone();
        let conn = worker.conn.clone();
        let profile_id = profile_id.to_string();
        crate::spawn::detach(async move {
            loop {
                tokio::time::sleep(LOOP_STALL_CHECK).await;
                let idle_ms = loop_base.elapsed().as_millis() as u64
                    - progressed.load(Ordering::Relaxed);
                if idle_ms <= LOOP_STALL.as_millis() as u64 {
                    continue;
                }
                // 关连接而不是只标记：卡住的那次调用会立刻拿到错误返回，循环体
                // 走完回到 `select!`，看到总线已关闭才去重建 —— 新连接重新
                // setAutoAttach 一遍现存 target，把还冻着的逐个放行。
                eprintln!(
                    "[net-intercept] worker {profile_id}: event loop stalled for {idle_ms} ms — closing the connection so it is rebuilt"
                );
                conn.close();
                return;
            }
        })
    };
    let _watchdog = StallWatchdog(watchdog);
    let mut alive_tick = tokio::time::interval(LOOP_ALIVE_TICK);

    loop {
        progressed.store(loop_base.elapsed().as_millis() as u64, Ordering::Relaxed);
        let next_due = delayed.keys().next().map(|(t, _)| *t);
        tokio::select! {
            _ = cancel.changed() => return Ok(()),
            // 只为给看门狗报"我还在等事件"。
            _ = alive_tick.tick() => {},
            _ = capture_tasks.join_next(), if !capture_tasks.is_empty() => {},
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
                            &mut public_fulfilled_rid,
                            &mut delayed,
                            &mut delay_seq,
                            &capture_slots,
                            ev,
                        )
                        .await;
                    }
                }
            }
            // Interactive-breakpoint verdicts. 连接层现在给了外部一个可调用的
            // 句柄，理论上可以不经过这里；但本批只换实现、不改机制，判决仍然
            // 走队列 + tick 串行执行 —— 改动那部分单独一批做，免得风险叠加。
            _ = bp_tick.tick() => {
                // 断点规则表变了 → 重发 Fetch.enable。**不重启 worker**：重启会
                // 掐掉 CDP 连接，正停在断点上的请求会被一起带走。
                let gen = bp_gen_of(profile_id);
                if gen != applied_bp_gen {
                    applied_bp_gen = gen;
                    let patterns = fetch_enable_patterns(profile_id);
                    for s in sessions.iter() {
                        // 控制面调用：和 attach 路径一样设上限，一个不应答的
                        // session 不能把后面的判决和新标签页一起钉住。
                        if let Err(e) = worker
                            .call_on_timeout(Some(s), "Fetch.enable", json!({ "patterns": patterns }), CONTROL_TIMEOUT)
                            .await
                        {
                            eprintln!("[net-intercept] worker {profile_id}: re-Fetch.enable {s}: {e}");
                        }
                    }
                }
                for cmd in drain_bp_commands(profile_id) {
                    let (key, session, request_id) = match &cmd {
                        BpCommand::Continue { key, .. }
                        | BpCommand::ContinueResponse { key, .. }
                        | BpCommand::Fulfill { key, .. }
                        | BpCommand::Fail { key, .. } => {
                            let mut it = key.splitn(2, "::");
                            let s = it.next().unwrap_or("").to_string();
                            let r = it.next().unwrap_or("").to_string();
                            (key.clone(), s, r)
                        }
                    };
                    // 响应侧的原始状态码/响应头在 park 时抄进了 hold，tick 手上
                    // 已经没有那份 requestPaused 事件了，所以先取出来再用。
                    let hold = STATE
                        .lock()
                        .unwrap_or_else(|p| p.into_inner())
                        .holds
                        .get(profile_id)
                        .and_then(|l| l.iter().find(|h| h.key == key).cloned());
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
                                let original = hold.as_ref().map(|h| h.headers.clone()).unwrap_or(Value::Null);
                                params_cont["headers"] = merge_continue_headers(&original, &h);
                            }
                            if let Some(pd) = post_data.filter(|s| !s.is_empty()) {
                                // 协议里这个字段是 binary：按 base64 发，引擎解码后才交给网络层
                                // （规则改写那条路一直是这么发的）。以前发原文 —— 不是合法 base64
                                // 时整条放行被拒、退回原样放行，改写悄悄丢了；碰巧像 base64 时
                                // 发出去的是解码后的乱码。
                                params_cont["postData"] =
                                    json!(base64::engine::general_purpose::STANDARD.encode(pd.as_bytes()));
                            }
                            if worker.call("Fetch.continueRequest", params_cont).await.is_err() {
                                // 带修改的放行被拒（比如改出了一个非法 URL）：退回原样放行，
                                // 别让页面永远挂着 —— 这条记录已经从待决列表里摘掉了。
                                let _ = worker
                                    .call("Fetch.continueRequest", json!({ "requestId": request_id }))
                                    .await;
                            }
                        }
                        BpCommand::ContinueResponse { status, headers, .. } => {
                            bp_continue_response_call(&mut worker, &request_id, hold.as_ref(), status, headers.as_ref())
                                .await;
                        }
                        BpCommand::Fulfill { status, headers, body, mime, .. } => {
                            bp_fulfill_call(
                                &mut worker,
                                &request_id,
                                hold.as_ref(),
                                status,
                                &headers,
                                &body,
                                mime.as_deref(),
                            )
                            .await;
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
            // P0-4：连接被判死就退出，让 `run_worker` 重建并重新枚举 target。
            // 5s 一拍、连丢两次才判定 —— 单次抖动不该重建（重建会让所有断点上
            // 的请求一起消失），但也不能一直忍着。
            _ = health.tick() => {
                if worker.conn.is_closed() {
                    return Err(anyhow!("CDP connection died mid-session"));
                }
                // 半开连接只能靠主动探针发现。`Target.getTargets` 是只读的浏览器级
                // 命令，本机回环应当毫秒级返回。
                match worker
                    .conn
                    .call_timeout(None, "Target.getTargets", json!({}), HEALTH_PROBE_TIMEOUT)
                    .await
                {
                    Ok(_) => probe_misses = 0,
                    Err(e) => {
                        if worker.conn.is_closed() {
                            return Err(anyhow!("CDP connection died mid-session"));
                        }
                        // 只有"等不到回包"才算连接没救；协议错误（比如引擎不认
                        // 这条命令）不该触发重建，否则会变成无脑重启。
                        if e.to_string().contains("timeout waiting for CDP") {
                            probe_misses += 1;
                            if probe_misses >= 2 {
                                return Err(anyhow!(
                                    "CDP connection unresponsive ({probe_misses} probes) — rebuilding"
                                ));
                            }
                        } else {
                            probe_misses = 0;
                        }
                    }
                }
            }
            ev = events.recv_strict() => {
                let ev = match ev {
                    Ok(Recv::Event(v)) => v,
                    // 丢过事件 ⇒ `sessions` 与"谁还被冻着"这两份状态都不可信了。
                    // 继续跑只会产出更诡异的行为（某个标签页永远空白、某条请求
                    // 永远挂着）。唯一安全的动作是断开重连：新连接用 setAutoAttach
                    // 把现存 target 重新枚举一遍，并逐个重新安装拦截 + 放行。
                    Ok(Recv::Lagged(n)) => {
                        return Err(anyhow!(
                            "event bus lagged, {n} events dropped — rebuilding to re-attach every target"
                        ))
                    }
                    Err(e) => return Err(e),
                };
                match ev.get("method").and_then(|m| m.as_str()) {
                    Some("Target.attachedToTarget") => {
                        let Some(params) = ev.get("params") else { continue };
                        let Some(session) = params.get("sessionId").and_then(|x| x.as_str()) else { continue };
                        let is_page = params
                            .pointer("/targetInfo/type")
                            .and_then(|x| x.as_str())
                            .is_some_and(|kind| matches!(kind, "page" | "iframe"));
                        if !is_page {
                            // Auto-attach pauses *all* new target types. Even
                            // targets we do not instrument must be resumed.
                            resume_target(&worker.conn, session);
                            continue;
                        }
                        if !sessions.insert(session.to_string()) {
                            resume_target(&worker.conn, session);
                            continue;
                        }
                        // 下面这一串全是**控制面**调用：本机回环毫秒级。给它们设上限
                        // 的原因不是"等得起"，而是这条路径同时负责解冻**后面每一个**
                        // 新标签页 —— 任何一次调用不发回包，整个事件循环停摆，新标签页
                        // 就永久停在空白页（这正是用户报的现象）。
                        // UA / UA-CH override, replayed onto every page
                        // session: the command is page-scoped, so each new tab
                        // and each out-of-process iframe needs its own copy.
                        // It lands while the target is still paused, i.e. before
                        // the first request can leave — so the very first
                        // Sec-CH-UA-* header already matches the config.
                        //
                        // 回包要等渲染进程，所以上限是 [`ATTACH_REPLY_TIMEOUT`] 而不是
                        // 3s：后台打开的新标签页在放行之前根本没有渲染进程（见那边的
                        // 注释），这里每多等一秒，页面就多空白一秒。
                        if let Some(params) = ua_override_of(profile_id) {
                            if let Err(e) = worker
                                .call_on_timeout(
                                    Some(session),
                                    "Emulation.setUserAgentOverride",
                                    params,
                                    ATTACH_REPLY_TIMEOUT,
                                )
                                .await
                            {
                                eprintln!(
                                    "[net-intercept] worker {profile_id}: setUserAgentOverride {session}: {e}"
                                );
                            }
                        }
                        // Fetch patterns 由 `fetch_enable_patterns` 统一组装：
                        // 请求侧只挂白名单 + 规则 URL + 省流通配，不再无条件
                        // 通配 —— 通配拦截会让 Chromium 绕过整个 HTTP 缓存
                        // （项目磁盘缓存只写不读，实测 2026-09-18）。
                        // Chromium 152 events carry no stage field; the
                        // per-request `interceptResponse: true` opt-in is NOT
                        // honored by the engine build (2.0.2 field evidence)
                        // — the URL-scoped Response patterns are what actually
                        // makes whitelisted responses pause.
                        let patterns = fetch_enable_patterns(profile_id);
                        if let Err(e) = worker
                            .call_on_timeout(
                                Some(session),
                                "Fetch.enable",
                                json!({ "patterns": patterns }),
                                CONTROL_TIMEOUT,
                            )
                            .await
                        {
                            eprintln!("[net-intercept] worker {profile_id}: Fetch.enable {session}: {e}");
                            sessions.remove(session);
                            resume_target(&worker.conn, session);
                            continue;
                        }
                        // Shaping has to be re-applied per session: it is a
                        // page-scoped CDP setting that a reconnect resets.
                        // 同样要等渲染进程回包，所以同样用短上限。
                        if let Some(th) = throttle_of(profile_id) {
                            if let Err(e) = worker
                                .call_on_timeout(
                                    Some(session),
                                    "Network.emulateNetworkConditions",
                                    emulate_params(&th),
                                    ATTACH_REPLY_TIMEOUT,
                                )
                                .await
                            {
                                eprintln!(
                                    "[net-intercept] worker {profile_id}: emulateNetworkConditions {session}: {e}"
                                );
                            }
                        }
                        // Release the newly created tab only once interception is up.
                        // 不等回包 —— 见 `resume_target` 的注释。
                        resume_target(&worker.conn, session);
                        // 项目共享 HTTP 缓存的命中统计需要 Network 域的只读
                        // 观察事件（responseReceived 的 fromDiskCache /
                        // cachedTime）。不拦截任何请求，只是被动接收事件。
                        //
                        // 放在放行**之后**发、不等回包：它只是统计，晚到几毫秒最多漏掉
                        // 第一条响应的缓存标记；放在放行之前等回包，后台新标签页就得多
                        // 空白 3 秒。
                        observe_network(&worker.conn, session, profile_id);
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
                        pending_net.retain(|k, _| !k.starts_with(&prefix));
                        request_methods.retain(|k, _| !k.starts_with(&prefix));
                        observed_static.retain(|k, _| !k.starts_with(&prefix));
                    }
                    Some("Network.requestWillBeSent") => {
                        if let Some(params) = ev.get("params") {
                            let session = ev.get("sessionId").and_then(Value::as_str).unwrap_or("");
                            let rid = params.get("requestId").and_then(Value::as_str).unwrap_or("");
                            let method = params.pointer("/request/method").and_then(Value::as_str).unwrap_or("");
                            if !rid.is_empty() && !method.is_empty() {
                                if request_methods.len() > 4096 {
                                    request_methods.clear();
                                }
                                request_methods.insert(pkey(session, rid), method.to_string());
                            }
                        }
                    }
                    Some("Fetch.requestPaused") => {
                        handle_paused(
                            &mut worker,
                            &mut pending_resp,
                            &mut pending_cache,
                            &mut served_public,
                            &mut public_fulfilled,
                            &mut public_fulfilled_rid,
                            &mut delayed,
                            &mut delay_seq,
                            &capture_slots,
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
                        if let Some(candidate) = observed_static_candidate(&ev, &request_methods) {
                            let session = ev.get("sessionId").and_then(Value::as_str).unwrap_or("");
                            let rid = ev.pointer("/params/requestId").and_then(Value::as_str).unwrap_or("");
                            if observed_static.len() > 4096 {
                                observed_static.clear();
                            }
                            observed_static.insert(pkey(session, rid), candidate);
                            crate::public_cache::bump_event(
                                "observe:candidate",
                                worker.project_id.as_deref(),
                                &worker.profile_id,
                            );
                        } else if let Some(resp) = ev.pointer("/params/response") {
                            let url = resp.get("url").and_then(Value::as_str).unwrap_or("");
                            let rt = ev.pointer("/params/type").and_then(Value::as_str).unwrap_or("");
                            let headers = resp.get("headers").unwrap_or(&Value::Null);
                            let ct = headers.as_object().and_then(|h| {
                                h.iter().find(|(k, _)| k.eq_ignore_ascii_case("content-type"))
                                    .and_then(|(_, v)| v.as_str())
                            }).unwrap_or("");
                            if crate::public_cache::auto_learn_enabled()
                                && crate::public_cache::is_observable_static(url, rt, ct)
                                && !crate::public_cache::whitelist_prefixes().iter().any(|p| url.starts_with(p))
                                && !crate::public_cache::is_synthesized_response(headers)
                            {
                                let session = ev.get("sessionId").and_then(Value::as_str).unwrap_or("");
                                let rid = ev.pointer("/params/requestId").and_then(Value::as_str).unwrap_or("");
                                let event = if request_methods.contains_key(&pkey(session, rid)) {
                                    "observe:ineligible"
                                } else {
                                    "observe:method-missing"
                                };
                                crate::public_cache::bump_event_url(
                                    event, url, worker.project_id.as_deref(), &worker.profile_id,
                                );
                            }
                        }
                        handle_http_cache_event(
                            &worker,
                            &mut served_public,
                            &mut served_cache,
                            &mut pending_net,
                            &mut synthesized_net,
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
                            request_methods.remove(&key);
                            let enc = params
                                .get("encodedDataLength")
                                .and_then(|v| v.as_f64())
                                .unwrap_or(0.0);
                            // 引擎不给 fromDiskCache 的静态请求在 pending_net
                            // 里等这个事件定案：0 字节 = 缓存服务，>0 = 真下载。
                            let mut served_locally = |rid: &str| {
                                crate::public_cache::is_served_locally(
                                    &key,
                                    rid,
                                    &mut public_fulfilled,
                                    &mut public_fulfilled_rid,
                                    &mut synthesized_net,
                                )
                            };
                            if let Some((saved, rt)) = pending_net.remove(&key) {
                                if !rid.is_empty() && served_locally(rid) {
                                    // 本地合成（公共缓存命中/mock/伪造），没有网络传输。
                                } else if enc > 0.0 {
                                    crate::http_cache_stats::bump(
                                        worker.project_id.as_deref(),
                                        &worker.profile_id,
                                        false,
                                        false,
                                        0,
                                    );
                                    crate::http_cache_stats::bump_net_typed(
                                        worker.project_id.as_deref(),
                                        &worker.profile_id,
                                        enc as u64,
                                        &rt,
                                    );
                                } else {
                                    // 没走网络 = 缓存（磁盘或内存）服务了这次请求。
                                    // 引擎缺失信号时统一归磁盘命中（跨运行复用
                                    // 正是磁盘缓存的职责）。
                                    crate::http_cache_stats::bump(
                                        worker.project_id.as_deref(),
                                        &worker.profile_id,
                                        true,
                                        false,
                                        saved,
                                    );
                                }
                            } else {
                                // 动态请求 / 未经 responseReceived 的静态：只记流量。
                                // 先判"本地合成"再决定 —— 短路顺序不能反，否则
                                // requestId 缺失时会把合成响应当成真下载。
                                if !served_locally(rid) && enc > 0.0 {
                                    crate::http_cache_stats::bump_net_typed(
                                        worker.project_id.as_deref(),
                                        &worker.profile_id,
                                        enc as u64,
                                        "other",
                                    );
                                }
                            }
                            if let Some(candidate) = observed_static.remove(&key) {
                                let conn = worker.conn.clone();
                                let project = worker.project_id.clone();
                                let profile = worker.profile_id.clone();
                                let session = session.to_string();
                                let rid = rid.to_string();
                                let slots = capture_slots.clone();
                                capture_tasks.spawn(async move {
                                    let Ok(_permit) = slots.acquire_owned().await else { return };
                                    capture_observed_static(
                                        &conn, project.as_deref(), &profile, &session, &rid, candidate,
                                    ).await;
                                });
                            }
                        }
                    }
                    Some("Network.loadingFailed") => {
                        // 被取消/失败的请求不会有 loadingFinished：把挂起的
                        // 判决撤掉（不计命中也不计未命中，无字节入账）。
                        if let Some(params) = ev.get("params") {
                            let session = ev.get("sessionId").and_then(|x| x.as_str()).unwrap_or("");
                            let rid = params.get("requestId").and_then(|x| x.as_str()).unwrap_or("");
                            let key = pkey(session, rid);
                            pending_net.remove(&key);
                            request_methods.remove(&key);
                            observed_static.remove(&key);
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
/// Chromium 不上报磁盘缓存命中率，`Network.responseReceived` 的
/// `fromDiskCache` / `cachedTime` 在本引擎构建上**对缓存命中缺失**
/// （与「事件不带 stage 字段」同源的怪癖，2026-09-18 实测五连 0），
/// 所以归因以「字节是否真走网络」为准绳：
///   - responseReceived 带命中信号（fromDiskCache/cachedTime/
///     requestServedFromCache） -> 立即计命中（engine 兼容路径）；
///   - 无信号的静态请求       -> 挂进 pending_net，由 loadingFinished 的
///     encodedDataLength 定案：0 字节 = 缓存服务（命中），>0 = 真实下载
///     （未命中 + 净流量）。动态请求只记净流量，不进命中统计。
/// 省流量按响应的 resourceSize 近似——磁盘命中时 encodedDataLength 为 0，
/// resourceSize 才是「这次没有重新下载」的字节数（无信号路径下事件缺失时
/// saved 记 0，命中数不受影响）。
fn handle_http_cache_event(
    w: &Ctx,
    served_public: &mut HashSet<String>,
    served_cache: &mut HashSet<String>,
    pending_net: &mut HashMap<String, (u64, String)>,
    synthesized_net: &mut HashSet<String>,
    ev: &Value,
) {
    let Some(params) = ev.get("params") else { return };
    let session = ev.get("sessionId").and_then(|v| v.as_str()).unwrap_or("");
    let request_id = params.get("requestId").and_then(|v| v.as_str()).unwrap_or("");
    let key = pkey(session, request_id);
    // The replay marker is authoritative even if Chromium reports this
    // fulfilled static asset as "Other". Check it before the type filter;
    // otherwise loadingFinished charges its local body as network traffic.
    if crate::public_cache::record_synthesized_network_response(
        params, session, synthesized_net,
    ) {
        served_public.remove(&key);
        return;
    }
    let rt = params.get("type").and_then(|v| v.as_str()).unwrap_or("");
    let Some(resp) = params.get("response") else { return };
    let obs_url = resp.get("url").and_then(|v| v.as_str()).unwrap_or("");
    let headers = resp.get("headers").cloned().unwrap_or(json!({}));
    let ct = headers.as_object().and_then(|h| {
        h.iter().find(|(k, _)| k.eq_ignore_ascii_case("content-type"))
            .and_then(|(_, v)| v.as_str())
    }).unwrap_or("");
    if !crate::public_cache::is_observable_static(obs_url, rt, ct) {
        return;
    }
    // 启动器公共缓存已 fulfill：省流已记在 public_hits，这里不再计入未命中
    //（此类请求的响应字节根本没走 Chromium 的 HTTP 缓存）。
    if !request_id.is_empty() && served_public.remove(&key) {
        return;
    }
    // 自动学习：非白名单的静态响应也"看得见"（Network 事件不需要 CDP 拦截），
    // 用与落盘同一套闸门判断这个目录是不是账号无关的公开静态资源；被两个不同
    // profile 确认过的目录会自动加入白名单并热生效。
    if !obs_url.is_empty() {
        let status = resp.get("status").and_then(|v| v.as_u64()).unwrap_or(0) as u16;
        if let Some(prefix) =
            crate::public_cache::learn_from_observation(obs_url, status, &headers, &w.profile_id)
        {
            eprintln!("[public-cache] learned prefix {prefix} (from {obs_url})");
            crate::public_cache::bump_event_url(
                "learn:prefix",
                &prefix,
                w.project_id.as_deref(),
                &w.profile_id,
            );
            refresh_all_worker_patterns();
        }
    }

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
    if from_disk || served_from_cache || cached_time > 0.0 {
        // 引擎上报了命中信号：按原语义立即入账（磁盘/内存分别计）。
        crate::http_cache_stats::bump(
            w.project_id.as_deref(),
            &w.profile_id,
            from_disk,
            !from_disk,
            saved,
        );
        return;
    }
    // 无命中信号：不能判未命中（引擎不给字段）。挂起等 loadingFinished
    // 用 encodedDataLength 判决；有界防泄漏（与 served_* 同策略）。
    if pending_net.len() > 4096 {
        pending_net.clear();
    }
    pending_net.insert(key, (saved, rt.to_string()));
}

/// Prefixed map key: CDP request ids are only unique within a session, and
/// the worker now serves every tab (auto-attach).
fn pkey(session: &str, request_id: &str) -> String {
    format!("{session}::{request_id}")
}

/// Network-domain observation of a static response outside the current Fetch
/// patterns. This is deliberately stricter than the configured CDN whitelist:
/// the origin must explicitly allow shared caching before we read the body.
fn observed_static_candidate(
    ev: &Value,
    request_methods: &HashMap<String, String>,
) -> Option<ObservedStatic> {
    let params = ev.get("params")?;
    let rid = params.get("requestId")?.as_str()?;
    let session = ev.get("sessionId").and_then(Value::as_str).unwrap_or("");
    let method = request_methods.get(&pkey(session, rid))?;
    let rt = params.get("type")?.as_str()?;
    let response = params.get("response")?;
    let url = response.get("url")?.as_str()?;
    if !crate::public_cache::auto_learn_enabled() {
        return None;
    }
    if crate::public_cache::whitelist_prefixes().iter().any(|p| url.starts_with(p)) {
        return None;
    }
    let headers = response.get("headers")?;
    if crate::public_cache::is_synthesized_response(headers) {
        return None;
    }
    let status = response.get("status")?.as_u64()? as u16;
    if !crate::public_cache::observed_capture_eligible(url, status, headers, method, rt) {
        return None;
    }
    let headers = headers.as_object()?.iter().filter_map(|(name, value)| {
        value.as_str().map(|value| json!({ "name": name, "value": value }))
    }).collect();
    Some(ObservedStatic { url: url.to_string(), headers })
}

/// Capture after the request has completed; no Fetch pause or extra origin
/// request is involved. Failures are observable but never block page loading.
async fn capture_observed_static(
    conn: &CdpHandle,
    scope_p: Option<&str>,
    scope_pr: &str,
    session: &str,
    rid: &str,
    candidate: ObservedStatic,
) {
    let response = match conn.call(Some(session), "Network.getResponseBody", json!({ "requestId": rid })).await {
        Ok(v) => v,
        Err(_) => {
            crate::public_cache::bump_event_url("observe:body-error", &candidate.url, scope_p, scope_pr);
            return;
        }
    };
    let raw = response.get("body").and_then(Value::as_str).unwrap_or("");
    let body = if response.get("base64Encoded").and_then(Value::as_bool).unwrap_or(false) {
        base64::engine::general_purpose::STANDARD.decode(raw).unwrap_or_default()
    } else {
        raw.as_bytes().to_vec()
    };
    if body.is_empty() {
        crate::public_cache::bump_event_url("observe:body-empty", &candidate.url, scope_p, scope_pr);
        return;
    }
    match crate::public_cache::store(&candidate.url, 200, &candidate.headers, &body, scope_p, scope_pr) {
        Ok(true) => {
            crate::public_cache::bump_stored(scope_p, scope_pr);
            crate::public_cache::bump_event_url("observe:stored", &candidate.url, scope_p, scope_pr);
        }
        Ok(false) => {}
        Err(_) => crate::public_cache::bump_event_url("observe:store-error", &candidate.url, scope_p, scope_pr),
    }
}

async fn handle_paused(
    w: &mut Ctx,
    pending_resp: &mut HashMap<String, ResponseMod>,
    pending_cache: &mut HashSet<String>,
    served_public: &mut HashSet<String>,
    public_fulfilled: &mut HashSet<String>,
    public_fulfilled_rid: &mut HashSet<String>,
    // Deferred pauses: an injected delay parks the event here instead of
    // sleeping in the handler, so one slow request cannot stall the others.
    delayed: &mut BTreeMap<(Instant, u64), Value>,
    delay_seq: &mut u64,
    // Concurrency budget for the global-cache write-back bodies. The bodies
    // themselves are read by a background task (see `spawn_public_cache`) —
    // never here.
    capture_slots: &Arc<Semaphore>,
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
        // 0.4) 响应侧断点优先于一切响应改写：人要看，规则让路。命中就停在这儿，
        // 不碰 pending_resp / pending_cache —— 等判决（放行 / 改状态码与响应头 /
        // 伪造 / 失败）到了再走对应的 CDP 调用。
        let r_url = params.pointer("/request/url").and_then(|v| v.as_str()).unwrap_or("");
        let r_method = params.pointer("/request/method").and_then(|v| v.as_str()).unwrap_or("GET");
        let r_rt = params.get("resourceType").and_then(|v| v.as_str()).unwrap_or("");
        let r_status = params
            .get("responseStatusCode")
            .and_then(|v| v.as_u64())
            .map(|n| n as u16);
        let req_obj = params.get("request").cloned().unwrap_or(json!({}));
        if !r_url.is_empty()
            && park_response_breakpoint(
                &w.profile_id, &key, &request_id, &session, r_url, r_method, r_rt, r_status, &req_obj, params,
            )
        {
            return;
        }
        if let Some(plan) = pending_resp.remove(&key) {
            apply_response_plan(w, &request_id, &plan, &params).await;
        } else if pending_cache.remove(&key) {
            // Global-cache write-back: capture the whitelisted static body so
            // the next profile (any project) can serve it without a download.
            // Handed off the event loop — see `spawn_public_cache`.
            spawn_public_cache(w, &session, &request_id, &params, capture_slots);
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
                spawn_public_cache(w, &session, &request_id, &params, capture_slots);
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

    // 0.6) Interactive breakpoint (请求侧): park for the UI. A breakpoint is a
    // human decision, so it outranks rules; the pause stays open (the page
    // waits) until the verdict arrives via the worker's command tick.
    let rt = params.get("resourceType").and_then(|v| v.as_str()).unwrap_or("");
    // 请求体较大时引擎不在暂停事件里带正文（只有 `hasPostData = true`）。断点停在这儿
    // 本来就是给人看的：专门取一次，否则界面上请求体是空的、也没法在原文上改。
    // 只在确实会停的时候才取，普通请求不多这一次往返。
    let req_full;
    let req = if req.get("postData").is_none()
        && req.get("postDataEntries").is_none()
        && req.get("hasPostData").and_then(|v| v.as_bool()) == Some(true)
        && match_breakpoint(&w.profile_id, url, method, rt, None, "request").is_some()
    {
        req_full = match w
            .call_on_timeout(
                Some(&*session),
                "Fetch.getRequestPostData",
                json!({ "requestId": request_id }),
                CONTROL_TIMEOUT,
            )
            .await
        {
            Ok(v) if v.get("postData").is_some() => {
                let mut r = req.clone();
                r["postData"] = v.get("postData").cloned().unwrap_or(Value::Null);
                r
            }
            _ => req.clone(),
        };
        &req_full
    } else {
        req
    };
    if park_request_breakpoint(
        &w.profile_id,
        &key,
        &request_id,
        &session,
        url,
        method,
        rt,
        req,
        params,
    ) {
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
            public_fulfilled_rid,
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
    w: &mut Ctx,
    pending_cache: &mut HashSet<String>,
    served_public: &mut HashSet<String>,
    public_fulfilled: &mut HashSet<String>,
    public_fulfilled_rid: &mut HashSet<String>,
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
    // 按当前作用域查找：`profile` 作用域下只有同一个 profile 写入的条目会
    // 命中，跨账号复用（聚类证据）被切断。
    match crate::public_cache::lookup_scoped(url, &w.profile_id) {
        Some(resp) => {
            let saved = resp.body.len() as u64;
            if let Err(e) = fulfill_from_cache(w, request_id, &resp).await {
                crate::public_cache::bump_event_url(
                    "replay:error", url, w.project_id.as_deref(), &w.profile_id,
                );
                eprintln!("[public-cache] fulfill failed for {url}: {e}");
                let _ = w.call("Fetch.continueRequest", json!({ "requestId": request_id })).await;
                return;
            }
            crate::public_cache::bump_hit(w.project_id.as_deref(), &w.profile_id, saved);
            // Only a confirmed fulfill is counted as proxy traffic saved.
            crate::http_cache_stats::bump_public(w.project_id.as_deref(), &w.profile_id, saved);
            if served_public.len() > 4096 {
                served_public.clear();
            }
            let network_id = params
                .get("networkId")
                .and_then(|v| v.as_str())
                .filter(|v| !v.is_empty());
            // responseReceived uses the Network-domain ID, not necessarily
            // the Fetch.requestPaused ID. Keep HTTP-cache hit accounting from
            // counting this same locally fulfilled response a second time.
            served_public.insert(pkey(&w.session, network_id.unwrap_or(request_id)));
            // 同时标记为「无网络传输」：loadingFinished 的 encodedDataLength
            // 不能算进实际流量。
            if public_fulfilled.len() > 4096 {
                public_fulfilled.clear();
            }
            if public_fulfilled_rid.len() > 4096 {
                public_fulfilled_rid.clear();
            }
            crate::public_cache::record_fulfilled_network_ids(
                &w.session,
                request_id,
                network_id,
                public_fulfilled,
                public_fulfilled_rid,
            );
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
/// `content-encoding` is dropped when the stored body is already decoded
/// (see `public_cache::strip_stale_content_encoding`): entries written before
/// that guard exist on disk with a bogus `content-encoding`, and correcting
/// them here fixes those entries on their next hit instead of needing a wipe.
async fn fulfill_from_cache(
    w: &mut Ctx,
    request_id: &str,
    resp: &crate::public_cache::CachedResponse,
) -> Result<()> {
    // 回放侧拿不到 content-length（它不在回放头白名单里），传 None 让判定
    // 退化成魔数嗅探。
    let replay_headers =
        crate::public_cache::strip_stale_content_encoding(&resp.entry.headers, &resp.body, None);
    let mut headers: Vec<Value> = replay_headers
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
    headers.push(json!({
        "name": crate::public_cache::LOCAL_HIT_HEADER,
        "value": crate::public_cache::LOCAL_HIT_VALUE,
    }));
    let body_b64 = base64::engine::general_purpose::STANDARD.encode(&resp.body);
    w
        .call(
            "Fetch.fulfillRequest",
            json!({
                "requestId": request_id,
                "responseCode": resp.entry.status,
                "responseHeaders": headers,
                "body": body_b64,
            }),
        )
        .await?;
    Ok(())
}

/// Hand a Response-stage global-cache write-back to a background task.
///
/// **必须离开事件循环执行。** `Fetch.getResponseBody` 要等引擎回包，而引擎
/// 此刻正被我们停在 Fetch 断点上 —— 任何一次慢响应都会把 `tokio::select!`
/// 主循环钉住。那个循环同时负责 `Target.attachedToTarget`，而新标签页是被
/// `waitForDebuggerOnStart` 冻结着的：循环一卡，`Runtime.runIfWaitingForDebugger`
/// 就发不出去，新标签页永远停在空白页（看着像"一直转圈"）。已打开的页面
/// 早就放过行了，所以只有新开的窗口受影响 —— 这正是用户报的现象。
///
/// 与 `capture_observed_static` 共用同一套 `capture_slots` 并发预算。
fn spawn_public_cache(
    w: &Ctx,
    session: &str,
    request_id: &str,
    params: &Value,
    slots: &Arc<Semaphore>,
) {
    let conn = w.conn.clone();
    let project = w.project_id.clone();
    let profile = w.profile_id.clone();
    let session = session.to_string();
    let rid = request_id.to_string();
    let params = params.clone();
    let slots = slots.clone();
    crate::spawn::detach(async move {
        // Held for the whole capture. Never bail out before `continueResponse`
        // has been sent: the request is paused and the page waits on it.
        let _permit = slots.acquire().await;
        capture_public_cache(&conn, &session, project.as_deref(), &profile, &rid, &params).await;
    });
}

/// Response-stage write-back: fetch the real body of a whitelisted static
/// request and store it in the global cache. Every failure falls back to
/// continueResponse so the page never hangs.
///
/// Runs on a background task (see [`spawn_public_cache`]); every CDP call here
/// is bounded so a dead window cannot pin a worker slot forever.
async fn capture_public_cache(
    conn: &CdpHandle,
    session: &str,
    project_id: Option<&str>,
    profile_id: &str,
    request_id: &str,
    params: &Value,
) {
    // The response stage actually fired for a tracked request — this single
    // counter proves the per-request interceptResponse opt-in works end to
    // end (the #124/#125 investigation had no way to see this).
    let (scope_p, scope_pr) = (project_id, profile_id);
    // 超时口径：body 读取不该等太久（正常是毫秒级）。等不到就当空 body，
    // 下面的 `continueResponse` 才是不能省的那一步。
    const BODY_TIMEOUT: Duration = Duration::from_secs(15);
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
        crate::public_cache::bump_event_url("capture:non200", url, scope_p, scope_pr);
        let _ = conn
            .call(Some(session), "Fetch.continueResponse", json!({ "requestId": request_id }))
            .await;
        return;
    }
    if !crate::public_cache::eligible(url, "GET", rt) {
        crate::public_cache::bump_event_url("capture:ineligible", url, scope_p, scope_pr);
        let _ = conn
            .call(Some(session), "Fetch.continueResponse", json!({ "requestId": request_id }))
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
        crate::public_cache::bump_event_url("capture:set-cookie", url, scope_p, scope_pr);
        let _ = conn
            .call(Some(session), "Fetch.continueResponse", json!({ "requestId": request_id }))
            .await;
        return;
    }
    let body = match tokio::time::timeout(
        BODY_TIMEOUT,
        conn.call(Some(session), "Fetch.getResponseBody", json!({ "requestId": request_id })),
    )
    .await
    {
        Ok(Ok(v)) => {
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
        // 超时 / 引擎拒答（窗口中途关闭、body 已被回收）：当空 body 处理。
        _ => Vec::new(),
    };
    if body.is_empty() {
        crate::public_cache::bump_event_url("capture:body-empty", url, scope_p, scope_pr);
    }
    if !body.is_empty() {
        if crate::public_cache::store(url, status, &headers, &body, scope_p, scope_pr)
            .unwrap_or(false)
        {
            crate::public_cache::bump_stored(scope_p, scope_pr);
        }
    }
    let _ = conn
        .call(Some(session), "Fetch.continueResponse", json!({ "requestId": request_id }))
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
async fn fulfill_mock(w: &mut Ctx, request_id: &str, resp: &ResponseMod, mock: &Value) {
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
    // 本地合成标记：规则 mock 在请求阶段 fulfill，服务端没参与 —— 记账时不能
    // 把这些字节算成"消耗流量"（它们没走网络）。
    crate::public_cache::mark_synthesized(&mut headers, crate::public_cache::LOCAL_MOCK_VALUE);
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
    w: &mut Ctx,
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

/// 响应侧放行。Chromium 只接受「状态码 + 响应头」成对覆盖，而且**没有 body
/// 覆盖**（152 起），所以「只改状态码」也得把原始响应头一起带上。
/// `hold` 为 None 说明记录已经被清掉了 —— 那就原样放行，别把页面挂死。
async fn bp_continue_response_call(
    w: &mut Ctx,
    request_id: &str,
    hold: Option<&BreakpointHold>,
    status: Option<u16>,
    edits: Option<&std::collections::BTreeMap<String, String>>,
) {
    if status.is_none() && edits.is_none() {
        let _ = w
            .call("Fetch.continueResponse", json!({ "requestId": request_id }))
            .await;
        return;
    }
    let mut headers: Vec<Value> = hold
        .map(|h| h.response_headers.clone())
        .filter(|v| v.is_array())
        .and_then(|v| v.as_array().cloned())
        .unwrap_or_default();
    if let Some(edits) = edits {
        for (k, v) in edits {
            replace_header(&mut headers, k, v);
        }
    }
    let code = status.or_else(|| hold.and_then(|h| h.status)).unwrap_or(200);
    let _ = w
        .call(
            "Fetch.continueResponse",
            json!({
                "requestId": request_id,
                "responseCode": code,
                "responseHeaders": headers,
            }),
        )
        .await;
}

/// 响应侧伪造：一个字节都不去真实服务端要，直接给 Chromium 一份完整响应。
/// 这是**响应侧唯一能改 body 的路子** —— 改不动就整个换掉。
async fn bp_fulfill_call(
    w: &mut Ctx,
    request_id: &str,
    hold: Option<&BreakpointHold>,
    status: u16,
    headers: &std::collections::BTreeMap<String, String>,
    body: &str,
    mime: Option<&str>,
) {
    let mut hs: Vec<Value> = hold
        .map(|h| h.response_headers.clone())
        .filter(|v| v.is_array())
        .and_then(|v| v.as_array().cloned())
        .unwrap_or_default();
    for (k, v) in headers {
        replace_header(&mut hs, k, v);
    }
    // 只有**请求侧**暂停时的整体伪造才是本地合成（服务端没参与）；响应侧暂停
    // 后的 body 替换，真实字节已经下载过了，不能标 —— 否则会漏记真实流量。
    if hold.map(|h| h.status.is_none()).unwrap_or(true) {
        crate::public_cache::mark_synthesized(&mut hs, crate::public_cache::LOCAL_RULE_VALUE);
    }
    let ct = mime.map(str::to_string).unwrap_or_else(|| {
        let s = body.trim_start();
        if s.starts_with('{') || s.starts_with('[') {
            "application/json; charset=utf-8".to_string()
        } else {
            "text/plain; charset=utf-8".to_string()
        }
    });
    replace_header(&mut hs, "Content-Type", &ct);
    let body_b64 = base64::engine::general_purpose::STANDARD.encode(body.as_bytes());
    let _ = w
        .call(
            "Fetch.fulfillRequest",
            json!({
                "requestId": request_id,
                "responseCode": status,
                "responseHeaders": hs,
                "body": body_b64,
            }),
        )
        .await;
}

fn replace_header(headers: &mut Vec<Value>, name: &str, value: &str) {    headers.retain(|h| {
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
