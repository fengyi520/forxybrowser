//! Independent, metadata-only traffic observer.
//!
//! This observer owns its CDP connection and lifecycle; it does not read or
//! modify packet-capture settings, request/response bodies, or packet JSONL.
//! It stores only sanitized URL/method aggregates in memory. Response bytes
//! come from `Network.loadingFinished.encodedDataLength`; request body sizes are
//! estimated from Content-Length only. Neither metric equals proxy-tunnel
//! billing, which also includes headers and protocol overhead.
//!
//! 观察者**默认跟随每个运行中的环境**（与 `fetch_intercept` 的公共缓存 worker
//! 同一个取舍：每个运行中的环境本来就已经挂着一条只读 CDP 连接）。面板上的
//! 「停止全部环境」是显式的退出开关，只作用于本次 launcher 运行 —— 下一次启动
//! 回到默认跟随。
//!
//! 为什么默认开着：临时实例由接口/自动化创建，存活几分钟就被删掉，没人能在它
//! 活着的那几秒里逐个点「开始采集」。会话级的一次性开关会静默失效 —— 用户以为
//! 在采集，实际一个临时窗口都没跟上。

use anyhow::{anyhow, Result};
use chrono::Utc;
use serde::Serialize;
use serde_json::{json, Value};
use std::collections::{BTreeMap, HashMap, HashSet};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Mutex, OnceLock};
use std::time::Duration;
use tokio::sync::watch;

use crate::cdp_conn::{CdpConn, Timeout};
use crate::process::Tracker;

const MAX_TRACKED_URLS: usize = 2_000;
const CONNECT_TIMEOUT: Duration = Duration::from_secs(10);
/// 是否自动跟随每个运行中的环境。默认开；面板上的「停止全部环境」置为 false。
static AUTO_CAPTURE_ALL: AtomicBool = AtomicBool::new(true);

/// 测试用：把某 profile 的 CDP 端点改写成指定 URL。
///
/// 与 `cdp_min::set_cdp_endpoint_for_test` 同一个套路：**pub 而不是
/// `#[cfg(test)]`** —— `#[cfg(test)]` 的函数在 `tests/` 里不可见（lib 以非
/// test 模式编译），而观察者的 worker 只能在环回 CDP 服务器上验收。
static ENDPOINT_OVERRIDE: OnceLock<Mutex<HashMap<String, String>>> = OnceLock::new();

fn endpoint_override() -> &'static Mutex<HashMap<String, String>> {
    ENDPOINT_OVERRIDE.get_or_init(|| Mutex::new(HashMap::new()))
}

pub fn set_cdp_endpoint_for_test(profile_id: &str, url: &str) {
    endpoint_override()
        .lock()
        .unwrap_or_else(|p| p.into_inner())
        .insert(profile_id.to_string(), url.to_string());
}

pub fn clear_cdp_endpoint_for_test(profile_id: &str) {
    endpoint_override()
        .lock()
        .unwrap_or_else(|p| p.into_inner())
        .remove(profile_id);
}

/// 观察者的连接目标：优先测试改写，否则取 tracker 里该 profile 的 CDP 端点。
///
/// 运行环境与测试走同一个入口 —— worker 里不再各自查一次 Tracker，避免两处
/// 判断（能不能开始、连哪里）漂移。
fn cdp_endpoint(profile_id: &str) -> Option<String> {
    if let Some(url) = endpoint_override()
        .lock()
        .unwrap_or_else(|p| p.into_inner())
        .get(profile_id)
    {
        return Some(url.clone());
    }
    Tracker::shared()
        .cdp(profile_id)
        .map(|cdp| cdp.web_socket_debugger_url)
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CacheDisposition {
    /// An explicit cache signal was received from CDP or Forxy's public cache.
    Cached,
    /// Positive response bytes prove a response came over the network.
    Network,
    /// No explicit cache signal and no response bytes; do not guess.
    Unknown,
}

#[derive(Clone, Debug, Default, Serialize)]
struct TrafficTotals {
    requests: u64,
    completed_responses: u64,
    failed_requests: u64,
    cache_hits: u64,
    network_responses: u64,
    unknown_cache_state: u64,
    response_bytes: u64,
    estimated_cached_bytes: u64,
    request_body_bytes_estimate: u64,
    request_body_size_unknown_requests: u64,
    omitted_url_requests: u64,
}

#[derive(Clone, Debug, Default, Serialize)]
struct UrlCounters {
    url: String,
    method: String,
    requests: u64,
    cache_hits: u64,
    network_responses: u64,
    unknown_cache_state: u64,
    failed_requests: u64,
    response_bytes: u64,
    estimated_cached_bytes: u64,
    request_body_bytes_estimate: u64,
    request_body_size_unknown_requests: u64,
    resource_types: BTreeMap<String, u64>,
    statuses: BTreeMap<String, u64>,
}

/// Small, body-free accumulator. It is public so integration tests can exercise
/// the exact aggregation seam used by the live CDP worker.
#[derive(Clone, Debug, Default)]
pub struct TrafficStatsData {
    totals: TrafficTotals,
    urls: BTreeMap<TrafficStatsKey, UrlCounters>,
}

/// Sanitized URL and normalized method used to correlate in-flight requests.
pub type TrafficStatsKey = (String, String);

impl TrafficStatsData {
    /// Build a stable grouping key without retaining URL credentials, query
    /// values, or fragments. Query-bearing variants intentionally collapse to
    /// `?query-redacted`, which is sufficient to identify cache-busting URLs.
    pub fn safe_url_label(raw: &str) -> String {
        match url::Url::parse(raw) {
            Ok(mut parsed) => {
                let _ = parsed.set_username("");
                let _ = parsed.set_password(None);
                if parsed.query().is_some() {
                    parsed.set_query(Some("query-redacted"));
                }
                parsed.set_fragment(None);
                parsed.to_string()
            }
            Err(_) => raw
                .split(['?', '#'])
                .next()
                .unwrap_or(raw)
                .chars()
                .take(2048)
                .collect(),
        }
    }

    /// Use only the request's Content-Length metadata. If CDP confirms a body
    /// exists but exposes no length, leave the estimate unknown; never inspect
    /// or retain the body itself.
    pub fn estimate_request_body_bytes(
        content_length: Option<&str>,
        has_post_data: bool,
    ) -> Option<u64> {
        if let Some(content_length) = content_length {
            return content_length.trim().parse::<u64>().ok();
        }
        if has_post_data {
            None
        } else {
            Some(0)
        }
    }

    /// Count a request and return its sanitized URL/method key. A missing body
    /// estimate is counted as unknown and never treated as zero bytes.
    pub fn record_request(
        &mut self,
        raw_url: &str,
        method: &str,
        resource_type: &str,
        request_body_bytes_estimate: Option<u64>,
    ) -> TrafficStatsKey {
        let label = Self::safe_url_label(raw_url);
        let method = normalize_http_method(method);
        let key = (label.clone(), method.clone());
        self.totals.requests += 1;
        match request_body_bytes_estimate {
            Some(bytes) => self.totals.request_body_bytes_estimate += bytes,
            None => self.totals.request_body_size_unknown_requests += 1,
        }
        if !self.urls.contains_key(&key) && self.urls.len() >= MAX_TRACKED_URLS {
            self.totals.omitted_url_requests += 1;
            return key;
        }
        let row = self.urls.entry(key.clone()).or_insert_with(|| UrlCounters {
            url: label.clone(),
            method: method.clone(),
            ..UrlCounters::default()
        });
        row.requests += 1;
        match request_body_bytes_estimate {
            Some(bytes) => row.request_body_bytes_estimate += bytes,
            None => row.request_body_size_unknown_requests += 1,
        }
        let kind = if resource_type.is_empty() {
            "Other"
        } else {
            resource_type
        };
        *row.resource_types.entry(kind.to_string()).or_insert(0) += 1;
        key
    }

    /// Account for a completed response. Cached bytes are explicitly labelled
    /// estimates; they never enter `response_bytes`.
    pub fn record_finished(
        &mut self,
        key: &TrafficStatsKey,
        status: Option<u16>,
        response_bytes: u64,
        disposition: CacheDisposition,
        estimated_cached_bytes: u64,
    ) {
        self.totals.completed_responses += 1;
        match disposition {
            CacheDisposition::Cached => {
                self.totals.cache_hits += 1;
                self.totals.estimated_cached_bytes += estimated_cached_bytes;
            }
            CacheDisposition::Network => {
                self.totals.network_responses += 1;
                self.totals.response_bytes += response_bytes;
            }
            CacheDisposition::Unknown => {
                self.totals.unknown_cache_state += 1;
                self.totals.response_bytes += response_bytes;
            }
        }
        if let Some(row) = self.urls.get_mut(key) {
            match disposition {
                CacheDisposition::Cached => {
                    row.cache_hits += 1;
                    row.estimated_cached_bytes += estimated_cached_bytes;
                }
                CacheDisposition::Network => {
                    row.network_responses += 1;
                    row.response_bytes += response_bytes;
                }
                CacheDisposition::Unknown => {
                    row.unknown_cache_state += 1;
                    row.response_bytes += response_bytes;
                }
            }
            if let Some(status) = status {
                *row.statuses.entry(status.to_string()).or_insert(0) += 1;
            }
        }
    }

    pub fn record_failure(&mut self, key: &TrafficStatsKey) {
        self.totals.failed_requests += 1;
        if let Some(row) = self.urls.get_mut(key) {
            row.failed_requests += 1;
        }
    }

    pub fn snapshot(&self) -> Value {
        let mut urls: Vec<UrlCounters> = self.urls.values().cloned().collect();
        urls.sort_by(|a, b| {
            b.response_bytes
                .saturating_add(b.request_body_bytes_estimate)
                .cmp(
                    &a.response_bytes
                        .saturating_add(a.request_body_bytes_estimate),
                )
                .then_with(|| b.response_bytes.cmp(&a.response_bytes))
                .then_with(|| b.estimated_cached_bytes.cmp(&a.estimated_cached_bytes))
                .then_with(|| a.url.cmp(&b.url))
                .then_with(|| a.method.cmp(&b.method))
        });
        json!({ "totals": self.totals, "urls": urls })
    }
}

struct WorkerHandle {
    cancel: watch::Sender<bool>,
    /// auto-attach 装好之前为 false。启动路径要等它 —— 自动化在 `/start` 返回后
    /// 立刻导航，等不到就会漏掉注册页的首屏请求（见 launch.rs 的同一处说明）。
    ready: watch::Receiver<bool>,
    task: tokio::task::JoinHandle<()>,
}

#[derive(Default)]
struct ProfileStats {
    data: TrafficStatsData,
    started_at: Option<String>,
    /// 创建序号（见 `NEXT_SEQ`）；淘汰时用它定"最老"。
    seq: u64,
    worker: Option<WorkerHandle>,
}

fn state() -> &'static Mutex<HashMap<String, ProfileStats>> {
    static STATE: OnceLock<Mutex<HashMap<String, ProfileStats>>> = OnceLock::new();
    STATE.get_or_init(|| Mutex::new(HashMap::new()))
}

/// 保留多少个"已经关掉、但聚合还在"的环境。临时实例一批就是几十个，全留着会随
/// 运行时长无限涨；超出后淘汰最老的、且此刻没在运行的那些。运行中（或有活着的
/// worker）的条目永不淘汰。
const MAX_RETAINED_PROFILES: usize = 64;

/// 单调递增的创建序号 —— 淘汰时按它排序（比解析 started_at 稳）。
static NEXT_SEQ: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(1);

fn entry_for<'a>(
    all: &'a mut HashMap<String, ProfileStats>,
    profile_id: &str,
) -> &'a mut ProfileStats {
    let seq = NEXT_SEQ.fetch_add(1, Ordering::Relaxed);
    all.entry(profile_id.to_string())
        .or_insert_with(|| ProfileStats { seq, ..ProfileStats::default() })
}

/// 淘汰只发生在"又有一个新环境开始被观察"的时候，且只丢已经停下、不在运行中的
/// 条目 —— 它们的内存聚合是临时实例关闭后唯一还能看的数据，所以留一批，不清空。
fn trim_retained(all: &mut HashMap<String, ProfileStats>) {
    if all.len() <= MAX_RETAINED_PROFILES {
        return;
    }
    let running: HashSet<String> = Tracker::shared()
        .running()
        .into_iter()
        .map(|p| p.profile_id)
        .collect();
    let mut droppable: Vec<(u64, String)> = all
        .iter()
        .filter(|(id, p)| {
            !running.contains(*id)
                && !p.worker.as_ref().is_some_and(|w| !w.task.is_finished())
        })
        .map(|(id, p)| (p.seq, id.clone()))
        .collect();
    droppable.sort();
    let excess = all.len() - MAX_RETAINED_PROFILES;
    for (_, id) in droppable.into_iter().take(excess) {
        all.remove(&id);
    }
}

fn start_one(profile_id: &str) -> Result<Value> {
    if cdp_endpoint(profile_id).is_none() {
        return Err(anyhow!("Profile is not running with CDP: {profile_id}"));
    }
    let mut all = state().lock().unwrap_or_else(|p| p.into_inner());
    let profile = entry_for(&mut all, profile_id);
    if profile
        .worker
        .as_ref()
        .is_some_and(|w| !w.task.is_finished())
    {
        return Ok(snapshot_for(profile_id, profile));
    }
    let (cancel, rx) = watch::channel(false);
    let (ready_tx, ready) = watch::channel(false);
    let task_profile = profile_id.to_string();
    let task = crate::spawn::detach(async move {
        run_worker(task_profile, rx, ready_tx).await;
    });
    profile.started_at = Some(Utc::now().to_rfc3339());
    profile.worker = Some(WorkerHandle { cancel, ready, task });
    let snapshot = snapshot_for(profile_id, profile);
    trim_retained(&mut all);
    Ok(snapshot)
}

/// Wait until the observer has installed browser-level auto-attach, so a window
/// that starts loading immediately after launch is still counted. Returns
/// straight away when this profile has no observer (opted out, or not running).
pub async fn wait_worker_ready(profile_id: &str, timeout: Duration) -> Result<()> {
    let mut ready = {
        let all = state().lock().unwrap_or_else(|p| p.into_inner());
        all.get(profile_id).and_then(|p| p.worker.as_ref()).map(|w| w.ready.clone())
    };
    let Some(receiver) = ready.as_mut() else {
        return Ok(());
    };
    if *receiver.borrow() {
        return Ok(());
    }
    let waited = tokio::time::timeout(timeout, async {
        // `changed()` 在值变化前返回；true 之后一直保持 —— 重连不需要再等。
        while !*receiver.borrow() {
            if receiver.changed().await.is_err() {
                return;
            }
        }
    })
    .await;
    match waited {
        Ok(()) => Ok(()),
        Err(_) => Err(anyhow!(
            "traffic observer for {profile_id} did not attach within {timeout:?}"
        )),
    }
}

fn snapshot_for(profile_id: &str, profile: &ProfileStats) -> Value {
    let mut snapshot = profile.data.snapshot();
    snapshot["profile_id"] = json!(profile_id);
    snapshot["profile_running"] = json!(cdp_endpoint(profile_id).is_some());
    snapshot["worker_alive"] = json!(profile
        .worker
        .as_ref()
        .is_some_and(|w| !w.task.is_finished()));
    snapshot["auto_capture_all"] = json!(AUTO_CAPTURE_ALL.load(Ordering::Relaxed));
    snapshot["started_at"] = json!(profile.started_at);
    snapshot
}

pub fn status(profile_id: &str) -> Value {
    let all = state().lock().unwrap_or_else(|p| p.into_inner());
    match all.get(profile_id) {
        Some(profile) => snapshot_for(profile_id, profile),
        None => {
            let mut snapshot = TrafficStatsData::default().snapshot();
            snapshot["profile_id"] = json!(profile_id);
            snapshot["profile_running"] = json!(cdp_endpoint(profile_id).is_some());
            snapshot["worker_alive"] = json!(false);
            snapshot["auto_capture_all"] = json!(AUTO_CAPTURE_ALL.load(Ordering::Relaxed));
            snapshot["started_at"] = Value::Null;
            snapshot
        }
    }
}

pub fn start(profile_id: &str) -> Result<Value> {
    start_one(profile_id)
}

pub fn stop(profile_id: &str) -> Value {
    stop_worker(profile_id);
    status(profile_id)
}

pub fn clear(profile_id: &str) -> Value {
    let mut all = state().lock().unwrap_or_else(|p| p.into_inner());
    let profile = entry_for(&mut all, profile_id);
    profile.data = TrafficStatsData::default();
    profile.started_at = if profile
        .worker
        .as_ref()
        .is_some_and(|w| !w.task.is_finished())
    {
        Some(Utc::now().to_rfc3339())
    } else {
        None
    };
    snapshot_for(profile_id, profile)
}

/// Start observers for every running profile and automatically attach to
/// profiles launched later. Also the "resume" path after `stop_all` — the flag
/// itself is per-launcher (a restart goes back to the default, which is on).
pub fn start_all() -> Value {
    AUTO_CAPTURE_ALL.store(true, Ordering::Relaxed);
    let running = Tracker::shared().running();
    let mut started = Vec::new();
    let mut errors = Vec::new();
    for profile in running.into_iter().filter(|p| p.cdp.is_some()) {
        match start_one(&profile.profile_id) {
            Ok(_) => started.push(profile.profile_id),
            Err(error) => errors.push(error.to_string()),
        }
    }
    json!({ "auto_capture_all": true, "started": started, "errors": errors })
}

/// Explicit opt-out for the rest of this launcher run: stop every observer and
/// stop following new profiles. Aggregates stay readable.
pub fn stop_all() -> Value {
    AUTO_CAPTURE_ALL.store(false, Ordering::Relaxed);
    let ids: Vec<String> = state()
        .lock()
        .unwrap_or_else(|p| p.into_inner())
        .keys()
        .cloned()
        .collect();
    for id in &ids {
        stop_worker(id);
    }
    json!({ "auto_capture_all": false, "stopped": ids })
}

pub fn auto_capture_all_enabled() -> bool {
    AUTO_CAPTURE_ALL.load(Ordering::Relaxed)
}

/// Called when a new browser CDP endpoint becomes available: keep every window
/// observed (temporary / API-created ones included) unless the user opted out.
pub fn maybe_spawn_worker(profile_id: &str) {
    if auto_capture_all_enabled() {
        let _ = start_one(profile_id);
    }
}

/// Stop the observer when the profile exits. Aggregates remain available until
/// cleared or the app exits, including for temporary profiles.
pub fn stop_worker(profile_id: &str) {
    let handle = state()
        .lock()
        .unwrap_or_else(|p| p.into_inner())
        .get_mut(profile_id)
        .and_then(|p| p.worker.take());
    if let Some(handle) = handle {
        let _ = handle.cancel.send(true);
        handle.task.abort();
    }
}

/// Dropdown targets include running temporary profiles and profiles with
/// retained in-memory stats, so parallel registration runs can be selected.
pub fn capture_targets() -> Vec<String> {
    let mut ids: HashSet<String> = Tracker::shared()
        .running()
        .into_iter()
        .map(|p| p.profile_id)
        .collect();
    ids.extend(
        state()
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .keys()
            .cloned(),
    );
    let mut out: Vec<String> = ids.into_iter().collect();
    out.sort();
    out
}

#[derive(Clone)]
struct Inflight {
    key: TrafficStatsKey,
    status: Option<u16>,
    cached: bool,
    content_length: Option<u64>,
}

async fn run_worker(
    profile_id: String,
    mut cancel: watch::Receiver<bool>,
    ready: watch::Sender<bool>,
) {
    let mut backoff_ms = 300u64;
    // 与 fetch_intercept 的 worker 同因：「端点已消失」是终止性错误，重试没
    // 有意义，只会在 launcher 日志里刷屏，并让 wait_worker_ready 每次都白等满。
    let mut gone_streak = 0u32;
    loop {
        if *cancel.borrow() {
            return;
        }
        match worker_once(&profile_id, &mut cancel, &ready).await {
            Ok(()) => return,
            Err(error) => {
                eprintln!("[traffic-stats] worker {profile_id}: {error}");
                if *cancel.borrow() {
                    return;
                }
                if error.to_string().contains("no active CDP endpoint") {
                    gone_streak += 1;
                    if gone_streak >= 3 {
                        eprintln!(
                            "[traffic-stats] worker {profile_id}: endpoint gone {gone_streak}x — worker exits instead of retrying"
                        );
                        return;
                    }
                } else {
                    gone_streak = 0;
                }
                tokio::select! {
                    _ = tokio::time::sleep(Duration::from_millis(backoff_ms)) => {}
                    _ = cancel.changed() => return,
                }
                backoff_ms = (backoff_ms * 2).min(5000);
            }
        }
    }
}

async fn worker_once(
    profile_id: &str,
    cancel: &mut watch::Receiver<bool>,
    ready: &watch::Sender<bool>,
) -> Result<()> {
    let endpoint = cdp_endpoint(profile_id)
        .ok_or_else(|| anyhow!("profile has no active CDP endpoint"))?;
    let conn = CdpConn::open(&endpoint, Timeout::After(CONNECT_TIMEOUT)).await?;
    let worker = conn.handle();
    let mut events = worker.subscribe();
    worker
        .call(
            None,
            "Target.setAutoAttach",
            json!({ "autoAttach": true, "waitForDebuggerOnStart": false, "flatten": true }),
        )
        .await?;
    // auto-attach 装好了 —— 从这一刻起的请求都会进聚合。等着的启动路径可以放行。
    let _ = ready.send(true);

    let mut inflight: HashMap<String, Inflight> = HashMap::new();
    let mut page_sessions: HashSet<String> = HashSet::new();
    loop {
        let event = tokio::select! {
            _ = cancel.changed() => return Ok(()),
            // `EventStream::recv` 自己跳过总线上被丢弃的事件（Lagged），只在
            // 连接关闭时返回 Err —— 交给 run_worker 重连。
            event = events.recv() => event?,
        };
        let Some(method) = event.get("method").and_then(Value::as_str) else {
            continue;
        };
        let Some(params) = event.get("params") else {
            continue;
        };
        let session = event.get("sessionId").and_then(Value::as_str).unwrap_or("");
        match method {
            "Target.attachedToTarget" => {
                let Some(child_session) = params.get("sessionId").and_then(Value::as_str) else {
                    continue;
                };
                let is_page =
                    params.pointer("/targetInfo/type").and_then(Value::as_str) == Some("page");
                if is_page {
                    page_sessions.insert(child_session.to_string());
                    // 单个会话 enable 失败不该拆掉整条连接：目标可能在 attach 与
                    // enable 之间被关掉（自动化开/关标签页时很常见）。记一条日志
                    // 继续 —— 用 `?` 会把整个 worker 打回重连，而重连期间所有页面
                    // 的新请求都不会被记账。
                    if let Err(error) = worker
                        .call(Some(child_session), "Network.enable", json!({}))
                        .await
                    {
                        eprintln!(
                            "[traffic-stats] worker {profile_id}: Network.enable {child_session}: {error}"
                        );
                    }
                }
            }
            "Target.detachedFromTarget" => {
                let Some(child_session) = params.get("sessionId").and_then(Value::as_str) else {
                    continue;
                };
                page_sessions.remove(child_session);
                let prefix = format!("{child_session}::");
                inflight.retain(|key, _| !key.starts_with(&prefix));
            }
            "Network.requestWillBeSent" if page_sessions.contains(session) => {
                let Some(request_id) = params.get("requestId").and_then(Value::as_str) else {
                    continue;
                };
                let key = format!("{session}::{request_id}");
                if let Some(redirect) = params.get("redirectResponse") {
                    if let Some(previous) = inflight.remove(&key) {
                        finish_redirect(profile_id, &previous, redirect);
                    }
                }
                let Some(request) = params.get("request") else {
                    continue;
                };
                let Some(raw_url) = request.get("url").and_then(Value::as_str) else {
                    continue;
                };
                if !is_http_url(raw_url) {
                    continue;
                }
                let resource_type = params
                    .get("type")
                    .and_then(Value::as_str)
                    .unwrap_or("Other")
                    .to_string();
                let method = request
                    .get("method")
                    .and_then(Value::as_str)
                    .unwrap_or("GET");
                let request_content_length = header_value(request.get("headers"), "content-length");
                let has_post_data = request
                    .get("hasPostData")
                    .and_then(Value::as_bool)
                    .unwrap_or(false);
                let request_body_bytes_estimate = TrafficStatsData::estimate_request_body_bytes(
                    request_content_length.as_deref(),
                    has_post_data,
                );
                let aggregate_key = record_request(
                    profile_id,
                    raw_url,
                    method,
                    &resource_type,
                    request_body_bytes_estimate,
                );
                inflight.insert(
                    key,
                    Inflight {
                        key: aggregate_key,
                        status: None,
                        cached: false,
                        content_length: None,
                    },
                );
            }
            "Network.requestServedFromCache" if page_sessions.contains(session) => {
                if let Some(request_id) = params.get("requestId").and_then(Value::as_str) {
                    if let Some(request) = inflight.get_mut(&format!("{session}::{request_id}")) {
                        request.cached = true;
                    }
                }
            }
            "Network.responseReceived" if page_sessions.contains(session) => {
                let Some(request_id) = params.get("requestId").and_then(Value::as_str) else {
                    continue;
                };
                let Some(request) = inflight.get_mut(&format!("{session}::{request_id}")) else {
                    continue;
                };
                let Some(response) = params.get("response") else {
                    continue;
                };
                request.status = response
                    .get("status")
                    .and_then(Value::as_u64)
                    .map(|status| status as u16);
                request.cached |= response_is_cached(response);
                request.content_length = header_value(response.get("headers"), "content-length")
                    .and_then(|value| value.parse::<u64>().ok());
            }
            "Network.loadingFinished" if page_sessions.contains(session) => {
                let Some(request_id) = params.get("requestId").and_then(Value::as_str) else {
                    continue;
                };
                if let Some(request) = inflight.remove(&format!("{session}::{request_id}")) {
                    let bytes = params
                        .get("encodedDataLength")
                        .and_then(Value::as_u64)
                        .unwrap_or(0);
                    let disposition = if request.cached {
                        CacheDisposition::Cached
                    } else if bytes > 0 {
                        CacheDisposition::Network
                    } else {
                        CacheDisposition::Unknown
                    };
                    let estimate = request.content_length.unwrap_or(bytes);
                    record_finished(
                        profile_id,
                        &request.key,
                        request.status,
                        bytes,
                        disposition,
                        estimate,
                    );
                }
            }
            "Network.loadingFailed" if page_sessions.contains(session) => {
                if let Some(request_id) = params.get("requestId").and_then(Value::as_str) {
                    if let Some(request) = inflight.remove(&format!("{session}::{request_id}")) {
                        record_failure(profile_id, &request.key);
                    }
                }
            }
            _ => {}
        }
    }
}

fn is_http_url(raw: &str) -> bool {
    url::Url::parse(raw)
        .map(|parsed| matches!(parsed.scheme(), "http" | "https"))
        .unwrap_or(false)
}

fn normalize_http_method(raw: &str) -> String {
    const MAX_METHOD_LEN: usize = 32;
    const EXTRA_TOKEN_CHARS: &[u8] = b"!#$%&'*+-.^_`|~";

    let method = raw.trim().to_ascii_uppercase();
    let valid = !method.is_empty()
        && method.len() <= MAX_METHOD_LEN
        && method.bytes().all(|byte| {
            byte.is_ascii_uppercase() || byte.is_ascii_digit() || EXTRA_TOKEN_CHARS.contains(&byte)
        });
    if valid {
        method
    } else {
        "OTHER".to_string()
    }
}

fn response_is_cached(response: &Value) -> bool {
    let explicit = [
        "fromDiskCache",
        "fromPrefetchCache",
        "requestServedFromCache",
    ]
    .iter()
    .any(|field| {
        response
            .get(field)
            .and_then(Value::as_bool)
            .unwrap_or(false)
    }) || response
        .get("cachedTime")
        .and_then(Value::as_f64)
        .unwrap_or(0.0)
        > 0.0;
    explicit || {
        response
            .get("headers")
            .and_then(Value::as_object)
            .map(|headers| {
                headers.iter().any(|(key, value)| {
                    key.eq_ignore_ascii_case("x-forxy-cache")
                        && value
                            .as_str()
                            .is_some_and(|s| s.eq_ignore_ascii_case("HIT"))
                })
            })
            .unwrap_or(false)
    }
}

fn header_value(headers: Option<&Value>, needle: &str) -> Option<String> {
    headers?.as_object()?.iter().find_map(|(key, value)| {
        key.eq_ignore_ascii_case(needle)
            .then(|| value.as_str().map(str::to_string))
            .flatten()
    })
}

fn record_request(
    profile_id: &str,
    raw_url: &str,
    method: &str,
    resource_type: &str,
    request_body_bytes_estimate: Option<u64>,
) -> TrafficStatsKey {
    let mut all = state().lock().unwrap_or_else(|p| p.into_inner());
    entry_for(&mut all, profile_id)
        .data
        .record_request(raw_url, method, resource_type, request_body_bytes_estimate)
}

fn record_finished(
    profile_id: &str,
    key: &TrafficStatsKey,
    status: Option<u16>,
    bytes: u64,
    disposition: CacheDisposition,
    estimated_cached_bytes: u64,
) {
    if let Some(profile) = state()
        .lock()
        .unwrap_or_else(|p| p.into_inner())
        .get_mut(profile_id)
    {
        profile
            .data
            .record_finished(key, status, bytes, disposition, estimated_cached_bytes);
    }
}

fn record_failure(profile_id: &str, key: &TrafficStatsKey) {
    if let Some(profile) = state()
        .lock()
        .unwrap_or_else(|p| p.into_inner())
        .get_mut(profile_id)
    {
        profile.data.record_failure(key);
    }
}

fn finish_redirect(profile_id: &str, previous: &Inflight, response: &Value) {
    let bytes = response
        .get("encodedDataLength")
        .and_then(Value::as_u64)
        .unwrap_or(0);
    let cached = previous.cached || response_is_cached(response);
    let disposition = if cached {
        CacheDisposition::Cached
    } else if bytes > 0 {
        CacheDisposition::Network
    } else {
        CacheDisposition::Unknown
    };
    let content_length = header_value(response.get("headers"), "content-length")
        .and_then(|value| value.parse::<u64>().ok())
        .or(previous.content_length)
        .unwrap_or(bytes);
    let status = response
        .get("status")
        .and_then(Value::as_u64)
        .map(|status| status as u16)
        .or(previous.status);
    record_finished(
        profile_id,
        &previous.key,
        status,
        bytes,
        disposition,
        content_length,
    );
}
