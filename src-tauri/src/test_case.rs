//! Test cases + assertions (用例与断言).
//!
//! A test case is a reproducible experiment on one environment:
//!   rule set (optional) → network shaping (optional) → traffic (a script, or
//!   whatever happens during the observation window) → assertions over what was
//!   actually captured.
//!
//! Assertions read the packet-capture buffer rather than the page, so "the page
//! looks fine" and "the API contract held" are separable. Every run restores
//! the environment (throttle cleared, rules cleared) so a case never leaks its
//! setup into the next one.
//!
//! Storage: `<config_root>/test-cases.json` (vault-sealed, like net-rules.json).

use std::collections::HashMap;
use std::path::PathBuf;
use std::time::Duration;

use anyhow::{anyhow, Result};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};

use crate::fetch_intercept::Throttle;

const WINDOW_DEFAULT_MS: u64 = 10_000;
const WINDOW_MIN_MS: u64 = 1_000;
const WINDOW_MAX_MS: u64 = 600_000;
/// Cap on how many packets a single run inspects, so an assertion cannot stall
/// the run on a huge buffer.
const MAX_OBSERVED: usize = 5_000;

/// Every assertion kind the runner understands.
pub const ASSERT_KINDS: [&str; 9] = [
    "status_is",
    "no_server_errors",
    "no_request_failures",
    "url_present",
    "url_absent",
    "body_contains",
    "max_duration_ms",
    "min_requests",
    "max_requests",
];

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct Assertion {
    /// One of ASSERT_KINDS.
    pub kind: String,
    /// URL glob/substring to scope the assertion to; empty = every request.
    #[serde(default)]
    pub url: Option<String>,
    /// Optional method filter (GET/POST/...).
    #[serde(default)]
    pub method: Option<String>,
    /// Expected value: status code, substring, threshold or count.
    #[serde(default)]
    pub value: Option<Value>,
    /// Human label shown in the UI.
    #[serde(default)]
    pub label: Option<String>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct TestCase {
    pub id: String,
    pub name: String,
    #[serde(default)]
    pub description: String,
    /// Rule set to apply for the duration of the run.
    #[serde(default)]
    pub rule_set: Option<String>,
    /// Network shaping to apply for the duration of the run.
    #[serde(default)]
    pub throttle: Option<Throttle>,
    /// How long to observe traffic (and the upper bound for a driving script).
    #[serde(default = "default_window")]
    pub window_ms: u64,
    /// Optional automation script that drives the flow.
    #[serde(default)]
    pub script_id: Option<String>,
    /// Clear the capture buffer before the run (default true: the assertions
    /// should only see this run's traffic).
    #[serde(default = "default_true")]
    pub clear_before: bool,
    pub assertions: Vec<Assertion>,
    #[serde(default)]
    pub created_at: String,
    #[serde(default)]
    pub updated_at: String,
    #[serde(default)]
    pub last_run: Option<RunResult>,
}

fn default_window() -> u64 {
    WINDOW_DEFAULT_MS
}
fn default_true() -> bool {
    true
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct AssertionResult {
    pub label: String,
    pub kind: String,
    pub passed: bool,
    pub detail: String,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct RunResult {
    pub at: String,
    pub passed: bool,
    pub total: usize,
    pub failed: usize,
    /// Wall-clock duration of the run (includes the observation window).
    pub duration_ms: u64,
    /// Packets seen in the observation window.
    pub observed: usize,
    /// Setup/teardown notes (script did not finish, script failed to start, ...).
    #[serde(default)]
    pub note: String,
    pub results: Vec<AssertionResult>,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
struct CaseStore {
    #[serde(default)]
    cases: Vec<TestCase>,
}

fn store_path() -> Result<PathBuf> {
    Ok(crate::store::config_root()?.join("test-cases.json"))
}

fn load() -> CaseStore {
    let Ok(p) = store_path() else {
        return CaseStore::default();
    };
    if !p.exists() {
        return CaseStore::default();
    }
    let body = crate::vault::read_text(&p)
        .or_else(|_| std::fs::read_to_string(&p))
        .unwrap_or_default();
    crate::store::parse_json_or_backup(&p, &body).unwrap_or_default()
}

fn save_store(st: &CaseStore) -> Result<()> {
    let body = serde_json::to_string_pretty(st)?;
    crate::vault::write_text(&store_path()?, &body)?;
    Ok(())
}

// ======================= CRUD =======================

pub fn list() -> Result<Vec<TestCase>> {
    let mut st = load();
    st.cases.sort_by(|a, b| b.updated_at.cmp(&a.updated_at));
    Ok(st.cases)
}

pub fn get(id: &str) -> Result<TestCase> {
    load()
        .cases
        .into_iter()
        .find(|c| c.id == id)
        .ok_or_else(|| anyhow!("no test case `{id}`"))
}

#[derive(Clone, Debug, Deserialize)]
pub struct CaseInput {
    #[serde(default)]
    pub id: Option<String>,
    pub name: String,
    #[serde(default)]
    pub description: Option<String>,
    #[serde(default)]
    pub rule_set: Option<String>,
    #[serde(default)]
    pub throttle: Option<Throttle>,
    #[serde(default)]
    pub window_ms: Option<u64>,
    #[serde(default)]
    pub script_id: Option<String>,
    #[serde(default)]
    pub clear_before: Option<bool>,
    #[serde(default)]
    pub assertions: Vec<Assertion>,
}

fn validate(input: &CaseInput) -> Result<()> {
    if input.name.trim().is_empty() {
        return Err(anyhow!("用例需要一个名字"));
    }
    if let Some(w) = input.window_ms {
        if !(WINDOW_MIN_MS..=WINDOW_MAX_MS).contains(&w) {
            return Err(anyhow!("观测窗口需在 1-600 秒之间"));
        }
    }
    if input.assertions.is_empty() {
        return Err(anyhow!("用例至少需要一条断言"));
    }
    for a in &input.assertions {
        if !ASSERT_KINDS.contains(&a.kind.as_str()) {
            return Err(anyhow!(
                "未知断言类型 `{}`（可用：{}）",
                a.kind,
                ASSERT_KINDS.join(", ")
            ));
        }
        match a.kind.as_str() {
            "body_contains" | "status_is" | "max_duration_ms" | "min_requests" | "max_requests" => {
                if a.value.is_none() {
                    return Err(anyhow!("断言 `{}` 需要 value", a.kind));
                }
            }
            _ => {}
        }
    }
    Ok(())
}

/// Create or update a case (empty id creates one).
pub fn save(input: CaseInput) -> Result<TestCase> {
    validate(&input)?;
    let now = chrono::Utc::now().to_rfc3339();
    let mut st = load();
    let existing_idx = input
        .id
        .as_deref()
        .filter(|i| !i.trim().is_empty())
        .and_then(|id| st.cases.iter().position(|c| c.id == id));
    let (id, created_at, last_run) = match existing_idx {
        Some(i) => (
            st.cases[i].id.clone(),
            st.cases[i].created_at.clone(),
            st.cases[i].last_run.clone(),
        ),
        None => (
            format!("tc_{}", uuid::Uuid::new_v4().simple()),
            now.clone(),
            None,
        ),
    };
    let case = TestCase {
        id,
        name: input.name.trim().to_string(),
        description: input.description.unwrap_or_default(),
        rule_set: input.rule_set.filter(|s| !s.trim().is_empty()),
        throttle: input.throttle,
        window_ms: input.window_ms.unwrap_or(WINDOW_DEFAULT_MS),
        script_id: input.script_id.filter(|s| !s.trim().is_empty()),
        clear_before: input.clear_before.unwrap_or(true),
        assertions: input.assertions,
        created_at,
        updated_at: now,
        last_run,
    };
    match existing_idx {
        Some(i) => st.cases[i] = case.clone(),
        None => st.cases.push(case.clone()),
    }
    save_store(&st)?;
    Ok(case)
}

pub fn delete(id: &str) -> Result<Value> {
    let mut st = load();
    let before = st.cases.len();
    st.cases.retain(|c| c.id != id);
    let removed = before != st.cases.len();
    save_store(&st)?;
    Ok(json!({ "ok": true, "removed": removed }))
}

// ======================= assertions =======================

/// One captured request as the assertion engine sees it. Public so assertions
/// can be evaluated (and tested) against a hand-built sample.
pub struct ObservedPacket {
    pub id: String,
    pub method: String,
    pub url: String,
    pub status: Option<u16>,
    pub error: Option<String>,
    pub duration_ms: Option<i64>,
}

/// 观测快照：断言引擎要看的包摘要 + `id -> 响应体`。
///
/// P0：摘要与响应体一次取齐（`packet_capture::observe`，只抢一次全局锁）。
/// 旧实现是「`list()` 拿摘要 + 断言阶段逐条回调 `get()`」，n 个断言 × 每条
/// 锁 + 全量反序列化 = O(n²)，还会和采集 worker 抢锁。
fn collect_observed(profile_id: &str) -> (Vec<ObservedPacket>, HashMap<String, String>) {
    let (list, bodies) = crate::packet_capture::observe(profile_id, MAX_OBSERVED);
    let observed = list
        .get("packets")
        .and_then(|v| v.as_array())
        .map(|arr| {
            arr.iter()
                .map(|p| ObservedPacket {
                    id: p.get("id").and_then(|v| v.as_str()).unwrap_or("").to_string(),
                    method: p.get("method").and_then(|v| v.as_str()).unwrap_or("GET").to_string(),
                    url: p.get("url").and_then(|v| v.as_str()).unwrap_or("").to_string(),
                    status: p.get("status").and_then(|v| v.as_u64()).map(|s| s as u16),
                    error: p.get("error").and_then(|v| v.as_str()).map(str::to_string),
                    duration_ms: p.get("duration_ms").and_then(|v| v.as_i64()),
                })
                .collect()
        })
        .unwrap_or_default();
    (observed, bodies)
}

fn scope(a: &Assertion) -> String {
    let mut parts = Vec::new();
    if let Some(u) = a.url.as_deref().filter(|u| !u.trim().is_empty()) {
        parts.push(u.to_string());
    }
    if let Some(m) = a.method.as_deref().filter(|m| !m.trim().is_empty()) {
        parts.push(format!("[{m}]"));
    }
    if parts.is_empty() {
        "全部请求".to_string()
    } else {
        parts.join(" ")
    }
}

fn matches(a: &Assertion, o: &ObservedPacket) -> bool {
    if let Some(m) = a.method.as_deref().filter(|m| !m.trim().is_empty()) {
        if !o.method.eq_ignore_ascii_case(m.trim()) {
            return false;
        }
    }
    match a.url.as_deref().map(str::trim).filter(|u| !u.is_empty()) {
        Some(pattern) => crate::fetch_intercept::url_match(pattern, &o.url),
        None => true,
    }
}

fn default_label(a: &Assertion) -> String {
    let sc = scope(a);
    match a.kind.as_str() {
        "status_is" => format!("{sc} 状态码 = {}", a.value.as_ref().and_then(|v| v.as_u64()).unwrap_or(0)),
        "no_server_errors" => format!("{sc} 无 5xx"),
        "no_request_failures" => format!("{sc} 无请求失败"),
        "url_present" => format!("{sc} 至少出现一次"),
        "url_absent" => format!("{sc} 不应出现"),
        "body_contains" => format!(
            "{sc} 响应包含 `{}`",
            a.value.as_ref().and_then(|v| v.as_str()).unwrap_or("")
        ),
        "max_duration_ms" => format!("{sc} 最慢不超过 {}ms", a.value.as_ref().and_then(|v| v.as_i64()).unwrap_or(0)),
        "min_requests" => format!("{sc} 请求数 ≥ {}", a.value.as_ref().and_then(|v| v.as_u64()).unwrap_or(0)),
        "max_requests" => format!("{sc} 请求数 ≤ {}", a.value.as_ref().and_then(|v| v.as_u64()).unwrap_or(0)),
        other => format!("{sc} {other}"),
    }
}

fn result(a: &Assertion, passed: bool, detail: String) -> AssertionResult {
    AssertionResult {
        label: a.label.clone().filter(|l| !l.trim().is_empty()).unwrap_or_else(|| default_label(a)),
        kind: a.kind.clone(),
        passed,
        detail,
    }
}

/// A short "method path (status)" list for failure details.
fn sample(matched: &[&ObservedPacket], limit: usize) -> String {
    matched
        .iter()
        .take(limit)
        .map(|o| {
            let tail = o.url.rsplit('/').next().unwrap_or(&o.url);
            match o.status {
                Some(s) => format!("{} /{} ({s})", o.method, tail),
                None => format!("{} /{}", o.method, tail),
            }
        })
        .collect::<Vec<_>>()
        .join("、")
}

/// Evaluate one assertion against observed packets. `body_lookup` supplies the
/// stored response body for a packet id (only `body_contains` needs it), which
/// keeps this function free of the capture store and easy to test.
pub fn evaluate(
    a: &Assertion,
    observed: &[ObservedPacket],
    body_lookup: &dyn Fn(&str) -> Option<String>,
) -> AssertionResult {
    let matched: Vec<&ObservedPacket> = observed.iter().filter(|o| matches(a, o)).collect();
    let count = matched.len();

    match a.kind.as_str() {
        "url_present" => {
            if count > 0 {
                result(a, true, format!("观测到 {count} 次：{}", sample(&matched, 3)))
            } else {
                result(a, false, format!("{} 没有出现", scope(a)))
            }
        }
        "url_absent" => {
            if count == 0 {
                result(a, true, "未出现（符合预期）".to_string())
            } else {
                result(a, false, format!("出现了 {count} 次：{}", sample(&matched, 3)))
            }
        }
        "status_is" => {
            let want = a.value.as_ref().and_then(|v| v.as_u64()).map(|s| s as u16);
            let Some(want) = want else {
                return result(a, false, "缺少期望状态码".to_string());
            };
            if count == 0 {
                return result(a, false, format!("{} 没有出现，无法判断状态码", scope(a)));
            }
            let bad: Vec<&ObservedPacket> = matched
                .iter()
                .copied()
                .filter(|o| o.status != Some(want))
                .collect();
            if bad.is_empty() {
                result(a, true, format!("{count} 条匹配请求状态码均为 {want}"))
            } else {
                result(
                    a,
                    false,
                    format!("{want} 之外还有 {} 条：{}", bad.len(), sample(&bad, 4)),
                )
            }
        }
        "no_server_errors" => {
            let bad: Vec<&ObservedPacket> = matched
                .iter()
                .copied()
                .filter(|o| o.status.map(|s| s >= 500).unwrap_or(false))
                .collect();
            if bad.is_empty() {
                result(a, true, format!("{count} 条匹配请求无 5xx"))
            } else {
                result(a, false, format!("{} 条 5xx：{}", bad.len(), sample(&bad, 4)))
            }
        }
        "no_request_failures" => {
            let bad: Vec<&ObservedPacket> = matched.iter().copied().filter(|o| o.error.is_some()).collect();
            if bad.is_empty() {
                result(a, true, format!("{count} 条匹配请求都完成了"))
            } else {
                let detail = bad
                    .iter()
                    .take(4)
                    .map(|o| format!("{} ({})", o.url, o.error.as_deref().unwrap_or("failed")))
                    .collect::<Vec<_>>()
                    .join("、");
                result(a, false, format!("{} 条失败：{detail}", bad.len()))
            }
        }
        "body_contains" => {
            let needle = a.value.as_ref().and_then(|v| v.as_str()).unwrap_or("");
            if needle.is_empty() {
                return result(a, false, "需要 value 指定要查找的文本".to_string());
            }
            if count == 0 {
                return result(a, false, format!("{} 没有出现，无法检查响应体", scope(a)));
            }
            for o in &matched {
                if let Some(body) = body_lookup(&o.id) {
                    if body.contains(needle) {
                        return result(a, true, format!("在 {} 的响应体中找到", o.url));
                    }
                }
            }
            result(
                a,
                false,
                format!("{count} 条匹配请求的响应体都不含 `{needle}`（可能未开启响应体抓取留）"),
            )
        }
        "max_duration_ms" => {
            let want = a.value.as_ref().and_then(|v| v.as_i64()).unwrap_or(0);
            let timed: Vec<&ObservedPacket> = matched.iter().copied().filter(|o| o.duration_ms.is_some()).collect();
            if timed.is_empty() {
                return result(a, true, "无耗时数据可判断（跳过）".to_string());
            }
            let slowest = timed.iter().max_by_key(|o| o.duration_ms.unwrap_or(0)).unwrap();
            let value = slowest.duration_ms.unwrap_or(0);
            if value <= want {
                result(a, true, format!("最慢 {value}ms ≤ {want}ms"))
            } else {
                result(a, false, format!("{} 耗时 {value}ms 超过 {want}ms", slowest.url))
            }
        }
        "min_requests" | "max_requests" => {
            let want = a.value.as_ref().and_then(|v| v.as_u64()).unwrap_or(0) as usize;
            let ok = if a.kind == "min_requests" { count >= want } else { count <= want };
            let op = if a.kind == "min_requests" { "≥" } else { "≤" };
            result(a, ok, format!("实际 {count} 条，要求 {op} {want}"))
        }
        other => result(a, false, format!("未知断言类型 `{other}`")),
    }
}

// ======================= runner =======================

/// Run a case against a profile: set up the environment, collect traffic for
/// the observation window, assert, then restore everything.
pub async fn run(profile_id: &str, case_id: &str) -> Result<Value> {
    let mut case = get(case_id)?;
    let started = std::time::Instant::now();

    // 1) setup
    if case.clear_before {
        crate::packet_capture::clear(profile_id);
    }
    if let Some(set) = case.rule_set.clone() {
        crate::fetch_intercept::apply_rule_set(profile_id, &set)?;
    }
    if let Some(th) = case.throttle.clone() {
        crate::fetch_intercept::set_throttle(profile_id, Some(th))?;
    }

    // 2) traffic: a script when configured, otherwise the observation window is
    //    simply opened and whoever is driving the flow (manual, MCP, REST) fills
    //    it. The window is always honoured so assertions see a stable sample.
    let mut note = String::new();
    let window = Duration::from_millis(case.window_ms);
    match case.script_id.clone() {
        Some(script_id) => match crate::scripts::start(profile_id, &script_id, false) {
            Ok(true) => {
                let deadline = std::time::Instant::now() + window;
                loop {
                    tokio::time::sleep(Duration::from_millis(400)).await;
                    if !crate::scripts::running_ids().iter().any(|p| p == profile_id) {
                        break;
                    }
                    if std::time::Instant::now() >= deadline {
                        note = "脚本在观测窗口内没有结束，已按当前抓包结果判定".to_string();
                        break;
                    }
                }
            }
            Ok(false) => note = "脚本没有启动（环境是否在运行？）".to_string(),
            Err(e) => note = format!("脚本启动失败：{e}"),
        },
        None => tokio::time::sleep(window).await,
    }

    // 3) observe + assert
    let (observed, bodies) = collect_observed(profile_id);
    // 断言侧只读这份快照，不再逐条回 `packet_capture::get()`（见 collect_observed）。
    let body_lookup = |id: &str| -> Option<String> { bodies.get(id).cloned() };
    let results: Vec<AssertionResult> = case
        .assertions
        .iter()
        .map(|a| evaluate(a, &observed, &body_lookup))
        .collect();
    let failed = results.iter().filter(|r| !r.passed).count();

    // 4) teardown — a case must never leak its interception setup
    if case.throttle.is_some() {
        let _ = crate::fetch_intercept::set_throttle(profile_id, None);
    }
    if case.rule_set.is_some() {
        let _ = crate::fetch_intercept::clear_rules(profile_id);
    }

    let run = RunResult {
        at: chrono::Utc::now().to_rfc3339(),
        passed: failed == 0,
        total: results.len(),
        failed,
        duration_ms: started.elapsed().as_millis() as u64,
        observed: observed.len(),
        note,
        results,
    };

    // 5) remember the outcome on the case
    case.last_run = Some(run.clone());
    case.updated_at = chrono::Utc::now().to_rfc3339();
    let mut st = load();
    if let Some(i) = st.cases.iter().position(|c| c.id == case.id) {
        st.cases[i] = case;
        let _ = save_store(&st);
    }

    Ok(json!({
        "ok": true,
        "profile_id": profile_id,
        "case_id": run_case_id(case_id),
        "run": run,
    }))
}

fn run_case_id(id: &str) -> String {
    id.to_string()
}

// ======================= environment matrix =======================

#[derive(Clone, Debug, Deserialize)]
pub struct MatrixInput {
    pub profile_ids: Vec<String>,
    /// Per-environment wall-clock cap (each run already honours its window).
    #[serde(default)]
    pub timeout_ms: Option<u64>,
}

/// Run one case against several environments, serially, and compare. Serial
/// on purpose: results arrive in a stable order, a hanging environment is
/// contained by the per-run timeout, and the setup/teardown of one environment
/// can never interfere with another's.
pub async fn run_matrix(case_id: &str, input: &MatrixInput) -> Result<Value> {
    let case = get(case_id)?;
    let _ = &case; // existence check: a bad case id fails fast, before any run
    if input.profile_ids.is_empty() {
        return Err(anyhow!("profile_ids 不能为空"));
    }
    let timeout = Duration::from_millis(input.timeout_ms.unwrap_or(180_000).max(1_000));

    let mut results: Vec<Value> = Vec::new();
    for pid in &input.profile_ids {
        let started = std::time::Instant::now();
        let outcome = tokio::time::timeout(timeout, run(pid, case_id)).await;
        let (ok, run_value, error) = match outcome {
            Ok(Ok(v)) => {
                let passed = v.pointer("/run/passed").and_then(|x| x.as_bool()).unwrap_or(false);
                (passed, Some(v), None)
            }
            Ok(Err(e)) => (false, None, Some(e.to_string())),
            Err(_) => (false, None, Some("运行超时".to_string())),
        };
        results.push(json!({
            "profile_id": pid,
            "ok": ok,
            "duration_ms": started.elapsed().as_millis() as u64,
            "run": run_value,
            "error": error,
        }));
    }

    let passed = results.iter().filter(|r| r["ok"] == true).count();
    Ok(json!({
        "case_id": case_id,
        "case_name": case.name,
        "total": results.len(),
        "passed": passed,
        "failed": results.len() - passed,
        "all_passed": passed == results.len(),
        "results": results,
    }))
}

/// Assertion kinds for the UI (kept in one place so the frontend can render a
/// picker without hardcoding them).
pub fn kinds() -> Value {
    json!({
        "kinds": [
            { "kind": "status_is", "label": "状态码等于", "needs_value": "number", "hint": "匹配请求的每个响应都等于该状态码" },
            { "kind": "no_server_errors", "label": "无 5xx", "needs_value": null, "hint": "匹配范围内没有 500-599" },
            { "kind": "no_request_failures", "label": "无请求失败", "needs_value": null, "hint": "匹配范围内没有被中断/失败的请求" },
            { "kind": "url_present", "label": "接口出现", "needs_value": null, "hint": "至少抓到一个匹配请求" },
            { "kind": "url_absent", "label": "接口不出现", "needs_value": null, "hint": "一个匹配请求都没有" },
            { "kind": "body_contains", "label": "响应包含文本", "needs_value": "text", "hint": "需要开启响应体抓取" },
            { "kind": "max_duration_ms", "label": "最慢不超过 (ms)", "needs_value": "number", "hint": "匹配范围内最大耗时不超过该值" },
            { "kind": "min_requests", "label": "请求数不少于", "needs_value": "number", "hint": "匹配请求条数下限" },
            { "kind": "max_requests", "label": "请求数不多于", "needs_value": "number", "hint": "匹配请求条数上限，用来抓重试风暴" },
        ]
    })
}

// ======================= report export (报告导出) =======================

fn esc(s: &str) -> String {
    s.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
        .replace('"', "&quot;")
}

const REPORT_CSS: &str = r#"
body{font-family:system-ui,-apple-system,"Segoe UI",sans-serif;max-width:880px;margin:32px auto;padding:0 16px;color:#1a1a1a}
h1{font-size:20px;font-weight:600;margin:0 0 4px}h2{font-size:15px;font-weight:600;margin:24px 0 8px}
.meta{color:#666;font-size:13px;margin-bottom:20px}
.badge{display:inline-block;padding:2px 8px;border-radius:4px;font-size:12px;font-weight:600}
.pass{background:#e6f6ea;color:#0f6e3d}.fail{background:#fbe9e9;color:#a32d2d}
table{border-collapse:collapse;width:100%;font-size:13px}
th,td{border:1px solid #e2e2e2;padding:7px 10px;text-align:left;vertical-align:top}
th{background:#f5f5f5;font-weight:600}tr.fail td{background:#fdf3f3}
.note{background:#fff8e6;border:1px solid #eeddab;padding:8px 12px;border-radius:6px;font-size:13px;margin:12px 0}
.small{color:#888;font-size:12px}
"#;

fn render_run_block(run: &RunResult) -> String {
    let mut rows = String::new();
    for r in &run.results {
        let cls = if r.passed { "pass" } else { "fail" };
        let verdict = if r.passed { "PASS" } else { "FAIL" };
        rows.push_str(&format!(
            "<tr class=\"{cls}\"><td style=\"white-space:nowrap\"><span class=\"badge {cls}\">{verdict}</span></td><td>{}</td><td>{}</td></tr>\n",
            esc(&r.label),
            esc(&r.detail),
        ));
    }
    let note = if run.note.is_empty() {
        String::new()
    } else {
        format!("<div class=\"note\">{}</div>", esc(&run.note))
    };
    format!(
        "<p class=\"meta\">{} · 断言 {} 条（失败 {}）· 观测 {} 条请求 · 用时 {} ms · {}</p>{note}\
         <table><tr><th style=\"width:70px\">结果</th><th style=\"width:38%\">断言</th><th>说明</th></tr>{rows}</table>",
        if run.passed { "<span class=\"badge pass\">通过</span>" } else { "<span class=\"badge fail\">失败</span>" },
        run.total,
        run.failed,
        run.observed,
        run.duration_ms,
        esc(&run.at),
    )
}

fn render_matrix_block(matrix: &Value) -> String {
    let mut rows = String::new();
    let empty = Vec::new();
    let items = matrix
        .get("results")
        .and_then(|v| v.as_array())
        .unwrap_or(&empty);
    for r in items {
        let pid = r.get("profile_id").and_then(|v| v.as_str()).unwrap_or("?");
        let ok = r.get("ok").and_then(|v| v.as_bool()).unwrap_or(false);
        let dur = r.get("duration_ms").and_then(|v| v.as_u64()).unwrap_or(0);
        let err = r.get("error").and_then(|v| v.as_str()).unwrap_or("");
        let mut detail = String::new();
        if let Some(run) = r.get("run") {
            for a in run.get("results").and_then(|v| v.as_array()).unwrap_or(&empty) {
                let passed = a.get("passed").and_then(|v| v.as_bool()).unwrap_or(false);
                if !passed {
                    detail.push_str(&format!(
                        "<div>· {} — {}</div>",
                        esc(a.get("label").and_then(|v| v.as_str()).unwrap_or("?")),
                        esc(a.get("detail").and_then(|v| v.as_str()).unwrap_or("")),
                    ));
                }
            }
        }
        let cls = if ok { "pass" } else { "fail" };
        let verdict = if ok { "PASS" } else { "FAIL" };
        rows.push_str(&format!(
            "<tr class=\"{cls}\"><td>{}</td><td style=\"white-space:nowrap\"><span class=\"badge {cls}\">{verdict}</span></td><td style=\"white-space:nowrap\">{dur} ms</td><td>{}{}</td></tr>\n",
            esc(pid),
            esc(err),
            detail,
        ));
    }
    let passed = matrix.get("passed").and_then(|v| v.as_u64()).unwrap_or(0);
    let total = matrix.get("total").and_then(|v| v.as_u64()).unwrap_or(0);
    format!(
        "<h2>矩阵结果</h2><p class=\"meta\">{passed}/{total} 个环境通过</p>\
         <table><tr><th>环境</th><th style=\"width:80px\">结果</th><th style=\"width:90px\">耗时</th><th>失败明细</th></tr>{rows}</table>"
    )
}

/// Render + save a self-contained HTML report for a case: its last single run
/// (and, when given, the matrix comparison). No external resources, so the
/// file opens anywhere and can be attached to a ticket as-is.
pub fn save_report(case_id: &str, matrix: Option<&Value>) -> Result<Value> {
    let case = get(case_id)?;
    let matrix = matrix.filter(|m| !m.is_null());
    let run = case.last_run.as_ref();
    if run.is_none() && matrix.is_none() {
        return Err(anyhow!("该用例还没有运行结果，先跑一次再导出报告"));
    }
    let body = match (run, matrix) {
        (Some(r), Some(m)) => format!("{}{}", render_run_block(r), render_matrix_block(m)),
        (Some(r), None) => render_run_block(r),
        (None, Some(m)) => render_matrix_block(m),
        (None, None) => unreachable!(),
    };
    let all_passed = match (run, matrix) {
        (_, Some(m)) => m.get("all_passed").and_then(|v| v.as_bool()).unwrap_or(false),
        (Some(r), _) => r.passed,
        (None, None) => false,
    };
    let verdict = if all_passed { "通过" } else { "失败" };
    let desc = if case.description.trim().is_empty() {
        String::new()
    } else {
        format!("<p class=\"meta\">{}</p>", esc(&case.description))
    };
    let html = format!(
        "<!DOCTYPE html><html lang=\"zh\"><head><meta charset=\"utf-8\"><title>{} — 测试报告</title><style>{}</style></head>\
         <body><h1>{} <span class=\"badge {}\">{}</span></h1>{desc}{body}\
         <p class=\"small\">forxybrowser · 生成于 {}</p></body></html>",
        esc(&case.name),
        REPORT_CSS,
        esc(&case.name),
        if all_passed { "pass" } else { "fail" },
        verdict,
        chrono::Utc::now().format("%Y-%m-%d %H:%M:%S UTC"),
    );
    let dir = crate::store::data_root()?.join("reports");
    std::fs::create_dir_all(&dir)?;
    let stamp = chrono::Utc::now().format("%Y%m%d-%H%M%S");
    let path = dir.join(format!("{}-{stamp}.html", case.id));
    std::fs::write(&path, &html)?;
    Ok(json!({
        "ok": true,
        "path": path.to_string_lossy(),
        "case_id": case.id,
        "all_passed": all_passed,
    }))
}
