//! Project health (项目健康分 · 自动一致性巡检).
//!
//! 防关联的核心风险是同项目内并发窗口之间的指纹漂移。本项目把「fingerprint
//! 三件套手测」升级为自动巡检：对项目内正在运行的 profile 并发跑 `detect::run`
//! (和浏览器看到的一模一样的探针), 在关键指纹轴上做多数投票基线, 汇总成
//! 项目健康分 / 差异报告。
//!
//! Score model: 每个 profile 与项目多数基线一致的程度 (0-100); 项目分 = 各
//! profile 平均。不一致的 key 会出现在该 profile 的 diffs 里, 全体不均的 key
//! 汇总到 `divergent_keys` —— 这就是下一步该去 fingerprint 模板里对齐的点。

use anyhow::Result;
use serde_json::{json, Value};
use std::collections::BTreeMap;
use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::OnceLock;

use crate::store;

/// 参与一致性的关键指纹轴 (对应 detect.rs 探针返回的扁平 key 路径)。
/// 刻意排除 WebRTC public IP / 网络类: 同一项目使用代理池时出口本就不同,
/// 它们属于外部环境而不是 profile 配置漂移。
const HEALTH_KEYS: &[&str] = &[
    "userAgent",
    "platform",
    "language",
    "timezone",
    "timezoneOffset",
    "hardwareConcurrency",
    "deviceMemory",
    "maxTouchPoints",
    "screen.width",
    "screen.height",
    "screen.colorDepth",
    "canvas",
    "webgl.vendor",
    "webgl.renderer",
    "webgl.version",
    "audio",
    "fonts",
    "webgpu.present",
    "uaClientHintsHigh.architecture",
    "uaClientHintsHigh.bitness",
    "uaClientHintsHigh.platformVersion",
];

// ---- snapshot storage ----

fn snapshots_path() -> Result<PathBuf> {
    Ok(store::config_root()?.join("projects-health.json"))
}

static SNAPSHOTS: OnceLock<std::sync::Mutex<HashMap<String, Value>>> = OnceLock::new();

fn snapshots() -> &'static std::sync::Mutex<HashMap<String, Value>> {
    SNAPSHOTS.get_or_init(|| std::sync::Mutex::new(HashMap::new()))
}

/// Load the on-disk snapshot map into memory once (best-effort).
fn load_snapshots() {
    let Ok(path) = snapshots_path() else { return };
    let Ok(body) = std::fs::read_to_string(path) else { return };
    if let Ok(map) = serde_json::from_str::<HashMap<String, Value>>(&body) {
        if let Ok(mut g) = snapshots().lock() {
            *g = map;
        }
    }
}

fn persist() {
    let map = snapshots().lock().map(|g| g.clone()).unwrap_or_default();
    let Ok(body) = serde_json::to_string_pretty(&map) else { return };
    let Ok(path) = snapshots_path() else { return };
    if let Some(parent) = path.parent() {
        let _ = std::fs::create_dir_all(parent);
    }
    let _ = std::fs::write(path, body);
}

/// 最新一次健康检查快照; `None` = 还没跑过 (或无数据)。
pub fn get_snapshot(project_id: &str) -> Option<Value> {
    load_snapshots();
    snapshots()
        .lock()
        .ok()?
        .get(project_id)
        .cloned()
        .map(normalize)
}

/// Legacy snapshots (written before the flat shape) kept `score` /
/// `divergent_keys` / `profiles` / the checked-profile count under a nested
/// `health` object, which the UI reads from the top level — so a finished
/// check looked like "never run". Normalize on read: promote those fields to
/// the top level and turn `checked` into a boolean. Already-flat snapshots
/// pass through untouched.
fn normalize(mut report: Value) -> Value {
    let Some(health) = report.get("health").cloned() else {
        return report;
    };
    if report.get("checked_count").is_some() {
        return report;
    }
    if let Some(obj) = report.as_object_mut() {
        obj.insert("checked".into(), Value::Bool(true));
        if let Some(n) = health.get("checked").and_then(|v| v.as_u64()) {
            obj.insert("checked_count".into(), json!(n));
        }
        for key in ["score", "divergent_keys", "profiles"] {
            if let Some(v) = health.get(key) {
                obj.insert(key.into(), v.clone());
            }
        }
    }
    report
}

// ---- value extraction helpers ----

fn value_string(v: &Value) -> String {
    match v {
        Value::String(s) => s.clone(),
        Value::Number(n) => n.to_string(),
        Value::Bool(b) => b.to_string(),
        _ => serde_json::to_string(v).unwrap_or_default(),
    }
}

/// Pick a dotted path from the detect result and normalize it to a comparable
/// string. Arrays (fonts) are sorted + joined so order never creates a fake
/// diff; missing/null keys collapse to "" (ignored by the baseline when every
/// profile lacks the key, e.g. about:blank hides WebGPU).
fn pick(obj: &Value, path: &str) -> String {
    let mut cur = obj;
    for part in path.split('.') {
        match cur.get(part) {
            Some(v) => cur = v,
            None => return String::new(),
        }
    }
    match cur {
        Value::Null => String::new(),
        Value::Array(items) => {
            let mut list: Vec<String> = items.iter().map(value_string).collect();
            list.sort();
            list.join("|")
        }
        other => value_string(other),
    }
}

/// 多数投票基线 + 每 profile 差异。只对「至少 2 个 profile 且多数非空」的
/// key 下结论, 避免单个 profile 或空值把自己变成漂移。
fn analyze(results: &[(String, Value)]) -> Value {
    let mut per_key: BTreeMap<&str, BTreeMap<String, usize>> = BTreeMap::new();
    for (_pid, r) in results {
        for key in HEALTH_KEYS {
            let v = pick(r, key);
            if v.is_empty() {
                continue;
            }
            *per_key.entry(key).or_default().entry(v).or_insert(0) += 1;
        }
    }

    // expected value per key = the majority among profiles that expose it.
    let mut expected: BTreeMap<&str, String> = BTreeMap::new();
    for (key, counts) in &per_key {
        if let Some((v, _)) = counts.iter().max_by_key(|(_, c)| **c) {
            expected.insert(key, v.clone());
        }
    }

    let mut divergent: Vec<&str> = Vec::new();
    let profiles: Vec<Value> = results
        .iter()
        .map(|(pid, r)| {
            let mut diffs: Vec<Value> = Vec::new();
            let mut keys_checked = 0usize;
            let mut keys_matching = 0usize;
            for key in HEALTH_KEYS {
                let actual = pick(r, key);
                if actual.is_empty() {
                    continue;
                }
                keys_checked += 1;
                let Some(exp) = expected.get(key) else { continue };
                if exp != &actual {
                    // Only count a real divergence when at least one other
                    // profile actually differs (i.e. the key is non-uniform).
                    if per_key.get(key).map(|c| c.len() > 1).unwrap_or(false) {
                        diffs.push(json!({
                            "key": key,
                            "expected": exp,
                            "actual": actual,
                        }));
                    } else {
                        keys_matching += 1;
                    }
                } else {
                    keys_matching += 1;
                }
            }
            let score = if keys_checked == 0 {
                100.0
            } else {
                (100.0 * keys_matching as f64 / keys_checked as f64).round()
            };
            json!({
                "profile_id": pid,
                "score": score,
                "keys_checked": keys_checked,
                "diff_count": diffs.len(),
                "diffs": diffs,
            })
        })
        .collect();

    // Project-level: which keys are non-uniform across the checked set?
    for (key, counts) in &per_key {
        if counts.len() > 1 {
            divergent.push(key);
        }
    }
    divergent.sort_unstable();

    let n = profiles.len().max(1) as f64;
    let total: f64 = profiles
        .iter()
        .filter_map(|p| p.get("score").and_then(|s| s.as_f64()))
        .sum();
    let score = (total / n).round();

    json!({
        "checked": results.len(),
        "score": score,
        "divergent_keys": divergent,
        "profiles": profiles,
    })
}

/// 对项目内正在运行的 profile 并发跑一次指纹一致性巡检, 存快照并返回报告。
pub async fn run_check(project_id: &str) -> Result<Value> {
    let running = crate::projects::running_profile_ids(project_id);
    let mut results: Vec<(String, Value)> = Vec::new();
    let mut errors: Vec<Value> = Vec::new();

    // Run concurrently (bounded: project concurrency is 1..64, detect is a
    // single CDP evaluate per profile).
    let mut futures = Vec::new();
    for pid in &running {
        futures.push(async move {
            let r = crate::detect::run(pid).await;
            (pid.clone(), r)
        });
    }
    use futures_util::StreamExt as _;
    let mut buffered = futures_util::stream::FuturesUnordered::from_iter(futures);
    while let Some((pid, r)) = buffered.next().await {
        match r {
            Ok(v) => results.push((pid, v)),
            Err(e) => errors.push(json!({ "profile_id": pid, "error": e.to_string() })),
        }
    }

    let health = analyze(&results);
    // Flat shape: the UI (HealthChip / ProjectHealthDialog) reads
    // checked / checked_count / score / divergent_keys / profiles from the
    // top level. `health` stays nested for REST consumers.
    let report = json!({
        "project_id": project_id,
        "checked_at": chrono::Utc::now().to_rfc3339(),
        "running": running.len(),
        "checked": true,
        "checked_count": results.len(),
        "score": health.get("score").cloned().unwrap_or(Value::Null),
        "divergent_keys": health.get("divergent_keys").cloned().unwrap_or(json!([])),
        "profiles": health.get("profiles").cloned().unwrap_or(json!([])),
        "errors": errors,
        "health": health,
    });

    if let Ok(mut g) = snapshots().lock() {
        g.insert(project_id.to_string(), report.clone());
        drop(g);
        persist();
    }
    Ok(report)
}
