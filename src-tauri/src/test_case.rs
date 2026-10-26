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
///
/// 前 9 条是「存在性 / 计数 / 内容」——它们只看得见"有没有"。
/// 后 3 条是本次补的**判定深度**：`count_equals` 抓重复提交（幂等），
/// `order_before` 抓流程顺序（A 必须先于 B），`json_path` 抓响应契约里的
/// 具体字段——注册/登录这类流程真正会坏的就是这三处。
pub const ASSERT_KINDS: [&str; 12] = [
    "status_is",
    "no_server_errors",
    "no_request_failures",
    "url_present",
    "url_absent",
    "body_contains",
    "max_duration_ms",
    "min_requests",
    "max_requests",
    "count_equals",
    "order_before",
    "json_path",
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
    /// `order_before` 的**后一个** URL：本断言要求 `url` 先出现、`second_url`
    /// 后出现。只有 `order_before` 读它，其余断言留空（"先于谁"这个问题对
    /// 计数 / 内容类断言没有意义）。
    #[serde(default)]
    pub second_url: Option<String>,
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
    /// 失败时自动归档本次抓包（默认开）。断言判完就清缓冲，判失败了却没有
    /// 现场，等于只能看着一条 FAIL 猜原因 —— 归档把"判定"闭环成"留证"。
    #[serde(default = "default_true")]
    pub archive_on_failure: bool,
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
    /// 失败时自动归档的抓包名（`packet-archives/<name>`）。有它就能把这次运行
    /// 的完整流量原样捞回来复盘，不用再复现一次。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub archive: Option<String>,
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
    pub archive_on_failure: Option<bool>,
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
            // `json_path` 的 value 是 {path, op, expect} 对象，缺 path 就等于
            // 什么都没断言 —— 在保存时拦住，别等跑完才在报告里看到一句"缺 path"。
            "body_contains" | "status_is" | "max_duration_ms" | "min_requests" | "max_requests"
            | "count_equals" => {
                if a.value.is_none() {
                    return Err(anyhow!("断言 `{}` 需要 value", a.kind));
                }
            }
            "json_path" => {
                let path = a
                    .value
                    .as_ref()
                    .and_then(|v| v.get("path"))
                    .and_then(|v| v.as_str())
                    .map(str::trim)
                    .unwrap_or("");
                if path.is_empty() {
                    return Err(anyhow!("断言 json_path 的 value 需要 path（如 $.data.token）"));
                }
            }
            "order_before" => {
                let before = a.url.as_deref().map(str::trim).unwrap_or("");
                let after = a.second_url.as_deref().map(str::trim).unwrap_or("");
                if before.is_empty() || after.is_empty() {
                    return Err(anyhow!("断言 order_before 需要 url（前置）和 second_url（后置）"));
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
        archive_on_failure: input.archive_on_failure.unwrap_or(true),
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
    /// RFC3339 时间戳。顺序类断言（`order_before`）靠它排序 —— 抓包列表是
    /// 新的在前，直接用列表下标会把顺序整个反过来。旧 JSONL 没有 ts 时是空串，
    /// 排序时统一沉到最前（见 `collect_observed`）。
    pub ts: String,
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
    let mut observed: Vec<ObservedPacket> = list
        .get("packets")
        .and_then(|v| v.as_array())
        .map(|arr| {
            arr.iter()
                .map(|p| ObservedPacket {
                    id: p.get("id").and_then(|v| v.as_str()).unwrap_or("").to_string(),
                    method: p.get("method").and_then(|v| v.as_str()).unwrap_or("GET").to_string(),
                    url: p.get("url").and_then(|v| v.as_str()).unwrap_or("").to_string(),
                    ts: p.get("ts").and_then(|v| v.as_str()).unwrap_or("").to_string(),
                    status: p.get("status").and_then(|v| v.as_u64()).map(|s| s as u16),
                    error: p.get("error").and_then(|v| v.as_str()).map(str::to_string),
                    duration_ms: p.get("duration_ms").and_then(|v| v.as_i64()),
                })
                .collect()
        })
        .unwrap_or_default();
    // 抓包列表是「新的在前」，顺序断言要的是时间正序。缺 ts 的记录（旧 JSONL）
    // 统一排在最前，不会把有时间戳的记录挤到后面去。
    observed.sort_by(|a, b| match (a.ts.is_empty(), b.ts.is_empty()) {
        (true, true) => std::cmp::Ordering::Equal,
        (true, false) => std::cmp::Ordering::Less,
        (false, true) => std::cmp::Ordering::Greater,
        (false, false) => a.ts.cmp(&b.ts),
    });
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
        "count_equals" => format!(
            "{sc} 恰好出现 {} 次",
            a.value.as_ref().and_then(|v| v.as_u64()).unwrap_or(0)
        ),
        "order_before" => format!(
            "{sc} 先于 {}",
            a.second_url.as_deref().unwrap_or("(未指定后置接口)")
        ),
        "json_path" => format!(
            "{sc} 响应 {}",
            a.value
                .as_ref()
                .and_then(|v| v.get("path"))
                .and_then(|v| v.as_str())
                .unwrap_or("(未指定路径)")
        ),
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
        // 幂等：重复提交是最常见也最难靠肉眼发现的回归（表单被点了两次、
        // 重试逻辑没收敛）。`min/max_requests` 只能给出区间，判不出"恰好一次"。
        "count_equals" => {
            let want = a.value.as_ref().and_then(|v| v.as_u64()).unwrap_or(0) as usize;
            if count == want {
                result(a, true, format!("实际 {count} 次，与期望一致"))
            } else {
                result(
                    a,
                    false,
                    format!("实际 {count} 次，期望恰好 {want} 次：{}", sample(&matched, 4)),
                )
            }
        }
        "order_before" => {
            let before = a.url.as_deref().map(str::trim).filter(|u| !u.is_empty());
            let after = a.second_url.as_deref().map(str::trim).filter(|u| !u.is_empty());
            let (Some(_), Some(after)) = (before, after) else {
                return result(
                    a,
                    false,
                    "order_before 需要 url（前置接口）和 second_url（后置接口）".to_string(),
                );
            };
            // `observed` 已按 ts 升序排过（见 collect_observed），下标即时间顺序。
            let first_pos = observed.iter().position(|o| matches(a, o));
            let after_pos = observed
                .iter()
                .position(|o| crate::fetch_intercept::url_match(after, &o.url));
            match (first_pos, after_pos) {
                (None, _) => result(a, false, format!("{} 没有出现，无法判断顺序", scope(a))),
                (_, None) => result(a, false, format!("后置接口 `{after}` 没有出现，无法判断顺序")),
                (Some(i), Some(j)) if i < j => result(
                    a,
                    true,
                    format!("{} 首次出现在第 {} 条，早于 `{after}` 的第 {} 条", scope(a), i + 1, j + 1),
                ),
                (Some(i), Some(j)) => result(
                    a,
                    false,
                    format!(
                        "顺序颠倒：`{after}` 在第 {} 条，{} 在第 {} 条",
                        j + 1,
                        scope(a),
                        i + 1
                    ),
                ),
            }
        }
        "json_path" => evaluate_json_path(a, &matched, body_lookup),
        other => result(a, false, format!("未知断言类型 `{other}`")),
    }
}

/// 极简 JSON 路径求值：`$.a.b[0].c` / `a.b.c`。
///
/// 刻意不支持通配与过滤表达式 —— 断言要回答的是"这个字段在不在、等于什么"，
/// 不是把它做成一门查询语言。够用且不会在用户手里长出歧义。
fn json_path_lookup<'a>(root: &'a Value, path: &str) -> Option<&'a Value> {
    let mut rest = path
        .trim()
        .trim_start_matches('$')
        .trim_start_matches('.')
        .to_string();
    if rest.is_empty() {
        return Some(root);
    }
    let mut cur = root;
    while !rest.is_empty() {
        if rest.starts_with('[') {
            let inner = &rest[1..];
            let end = inner.find(']')?;
            let idx: usize = inner[..end].trim().parse().ok()?;
            cur = cur.get(idx)?;
            rest = inner[end + 1..].trim_start_matches('.').to_string();
        } else {
            let end = rest.find(|c| c == '.' || c == '[').unwrap_or(rest.len());
            let key = &rest[..end];
            if key.is_empty() {
                return None;
            }
            cur = cur.get(key)?;
            let tail = &rest[end..];
            rest = tail.strip_prefix('.').unwrap_or(tail).to_string();
        }
    }
    Some(cur)
}

fn json_type_name(v: &Value) -> &'static str {
    match v {
        Value::Null => "null",
        Value::Bool(_) => "boolean",
        Value::Number(_) => "number",
        Value::String(_) => "string",
        Value::Array(_) => "array",
        Value::Object(_) => "object",
    }
}

/// `json_path` 的求值独立成函数：它是唯一需要「解析响应体 + 路径寻址 +
/// 操作符比较」三步的断言，塞进 `evaluate` 的 match 会把那个函数撑得没法读。
///
/// 口径是「**每一条**可解析的匹配响应都要满足」（与 `status_is` 一致），
/// 至少有一条被解析才算通过；一条都没解析出来 = 失败（多半是没开响应体抓取）。
fn evaluate_json_path(
    a: &Assertion,
    matched: &[&ObservedPacket],
    body_lookup: &dyn Fn(&str) -> Option<String>,
) -> AssertionResult {
    let Some(path) = a
        .value
        .as_ref()
        .and_then(|v| v.get("path"))
        .and_then(|v| v.as_str())
        .map(str::trim)
        .filter(|s| !s.is_empty())
    else {
        return result(a, false, "json_path 需要 value.path（如 $.data.token）".to_string());
    };
    let op = a
        .value
        .as_ref()
        .and_then(|v| v.get("op"))
        .and_then(|v| v.as_str())
        .unwrap_or("exists");
    if !matches!(op, "exists" | "eq" | "neq" | "contains" | "type") {
        return result(
            a,
            false,
            format!("未知操作符 `{op}`，可用：exists / eq / neq / contains / type"),
        );
    }
    let expect = a
        .value
        .as_ref()
        .and_then(|v| v.get("expect"))
        .cloned()
        .unwrap_or(Value::Null);
    if matched.is_empty() {
        return result(a, false, format!("{} 没有出现，无法检查响应体", scope(a)));
    }

    let mut parsed = 0usize;
    for o in matched {
        let Some(body) = body_lookup(&o.id) else { continue };
        let Ok(v) = serde_json::from_str::<Value>(&body) else {
            continue;
        };
        parsed += 1;
        let got = match json_path_lookup(&v, path) {
            Some(g) => g,
            None => {
                return result(
                    a,
                    false,
                    format!("{} 的响应里没有 `{path}`", o.url),
                )
            }
        };
        let ok = match op {
            "exists" => !got.is_null(),
            "eq" => got == &expect,
            "neq" => got != &expect,
            "contains" => match (got.as_str(), expect.as_str()) {
                (Some(s), Some(n)) => s.contains(n),
                _ => false,
            },
            _ => json_type_name(got) == expect.as_str().unwrap_or(""),
        };
        if !ok {
            let shown = if got.is_string() {
                format!("\"{}\"", got.as_str().unwrap_or(""))
            } else {
                got.to_string()
            };
            return result(
                a,
                false,
                format!("{} 的 `{path}` = {shown}，不满足 {op} {}", o.url, expect),
            );
        }
    }
    if parsed == 0 {
        return result(
            a,
            false,
            "匹配请求的响应体都不是合法 JSON（可能未开启响应体抓取）".to_string(),
        );
    }
    result(
        a,
        true,
        format!("{parsed} 条匹配响应的 `{path}` 都满足 {op}"),
    )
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

    // 5) 失败留证：把本次抓包原样归档，报告里挂上名字。
    //
    // 断言判完缓冲就被下一次运行清掉了，判失败却没有现场 = 只能对着一条 FAIL
    // 猜。归档失败**不能**让整次运行判失败（成败只由断言决定），所以只记进
    // note —— 否则"归档目录不可写"会把所有用例变成红的。
    let passed = failed == 0;
    let mut archive: Option<String> = None;
    if !passed && case.archive_on_failure {
        let stamp = chrono::Utc::now().format("%Y%m%d-%H%M%S");
        let name = format!("case-{}-{stamp}", case.id);
        match crate::packet_capture::archive_save(profile_id, &name) {
            Ok(_) => archive = Some(name),
            Err(e) => {
                let msg = format!("失败抓包归档失败：{e}");
                note = if note.is_empty() { msg } else { format!("{note}；{msg}") };
            }
        }
    }

    let run = RunResult {
        at: chrono::Utc::now().to_rfc3339(),
        passed,
        total: results.len(),
        failed,
        duration_ms: started.elapsed().as_millis() as u64,
        observed: observed.len(),
        archive,
        note,
        results,
    };

    // 6) remember the outcome on the case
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
            { "kind": "count_equals", "label": "恰好出现 N 次", "needs_value": "number", "hint": "幂等检查：多一次是重复提交，少一次是没发出" },
            { "kind": "order_before", "label": "A 先于 B", "needs_value": null, "hint": "URL 是前置接口，「后置接口」填 B；按抓包时间正序比较首次出现" },
            { "kind": "json_path", "label": "响应字段 (JSON)", "needs_value": "json", "hint": "值填 {\"path\":\"$.data.token\",\"op\":\"exists\",\"expect\":...}" },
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
    // 失败现场：归档名直接写进报告，拿到报告的人不用再问"当时抓到什么"。
    let archive = match run.archive.as_deref() {
        Some(a) => format!(
            "<div class=\"note\">失败现场已归档：<code>{}</code> — 抓包台 → 归档 → 装载，即可复盘本次流量</div>",
            esc(a)
        ),
        None => String::new(),
    };
    format!(
        "<p class=\"meta\">{} · 断言 {} 条（失败 {}）· 观测 {} 条请求 · 用时 {} ms · {}</p>{note}{archive}\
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
            // 失败环境的归档名一并列出，矩阵里可以直接跳到对应现场。
            if let Some(a) = r.pointer("/run/archive").and_then(|v| v.as_str()) {
                detail.push_str(&format!("<div class=\"small\">归档：{}</div>", esc(a)));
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
