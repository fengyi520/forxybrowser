//! 自动异常发现 —— 不写断言也能看出"这次跑得不对劲"。
//!
//! 断言是**人写死的期望**（"必须出现 X"、"最多 3 次"）。但有一类问题在写
//! 断言之前就已经存在，且不写断言就完全看不见：
//!
//! - 接口返回了 5xx（某个第三方挂了）
//! - 冒出了**没见过的域名**（埋点、追踪、灰度端点、甚至是数据外泄）
//! - 某个接口比上次慢了一截（后端退化）
//! - 请求数暴涨（重试风暴、埋点重复上报）
//!
//! 这些都属于"跑完看一眼就知道不对劲"的信号。本模块在用例运行结束时自动
//! 扫一遍当次抓包，产出 findings 列表挂到 [`crate::test_case::RunResult`]，
//! 报告里也会带上。
//!
//! 与断言的关系：**findings 不判成败**，只提示。断言是硬门槛，findings 是
//! 雷达 —— 一条 finding 不该把用例判红（否则每次第三方抖动都变红，警报就
//! 没人看了），但必须出现在报告和运行结果里。

use serde::{Deserialize, Serialize};
use serde_json::{json, Value};

use crate::packet_store::PacketRecord;

/// 一条异常发现。
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct Finding {
    /// `server_error` / `new_domain` / `latency_regressed` / `request_spike`
    /// / `request_failed`。
    pub kind: String,
    /// 一句话说明（中文，直接可读）。
    pub detail: String,
    /// 严重度：`error`（明确的故障）/ `warn`（值得看一眼）。
    pub severity: String,
    /// 相关 URL（多条时给第一条）。
    #[serde(default)]
    pub url: Option<String>,
}

/// 判定"新域名"的参数。
pub struct DetectOptions<'a> {
    /// 上一次运行的域名集合。空 = 第一次跑，只报 5xx / 失败 / 尖峰。
    pub known_domains: &'a std::collections::HashSet<String>,
    /// 慢于上次的倍数（1.5 = 慢 50% 算异常）。
    pub latency_ratio: f64,
    /// 慢于上次的绝对增量下限（毫秒），滤掉小数字的抖动。
    pub latency_floor_ms: i64,
    /// 请求数超过上次的倍数（2.0 = 翻倍算异常）。
    pub spike_ratio: f64,
    /// 请求数超过上次的绝对增量下限。
    pub spike_floor: usize,
}

impl Default for DetectOptions<'_> {
    fn default() -> Self {
        // 空的 HashSet 借用一个静态量，避免 Default impl 里造临时值再借出去
        // （E0515：不能返回引用临时值的引用）。
        static EMPTY: std::sync::LazyLock<std::collections::HashSet<String>> =
            std::sync::LazyLock::new(std::collections::HashSet::new);
        Self {
            known_domains: &EMPTY,
            latency_ratio: 1.5,
            latency_floor_ms: 200,
            spike_ratio: 2.0,
            spike_floor: 5,
        }
    }
}

/// 域名提取。
fn host_of(url: &str) -> String {
    url::Url::parse(url)
        .ok()
        .and_then(|u| u.host_str().map(|h| h.to_ascii_lowercase()))
        .unwrap_or_default()
}

/// 扫一遍当次抓包，产出 findings。
pub fn detect(records: &[PacketRecord], opts: &DetectOptions<'_>) -> Vec<Finding> {
    let mut out: Vec<Finding> = Vec::new();
    if records.is_empty() {
        return out;
    }

    // 1) 5xx 与请求失败
    let mut server_errors: Vec<&PacketRecord> = records
        .iter()
        .filter(|r| r.status.map(|s| s >= 500).unwrap_or(false))
        .collect();
    if !server_errors.is_empty() {
        let first = server_errors[0];
        let hosts: std::collections::BTreeSet<String> = server_errors
            .iter()
            .map(|r| host_of(&r.url))
            .filter(|h| !h.is_empty())
            .collect();
        out.push(Finding {
            kind: "server_error".into(),
            detail: format!(
                "{} 个接口返回 5xx，涉及 {}",
                server_errors.len(),
                hosts.iter().cloned().collect::<Vec<_>>().join("、")
            ),
            severity: "error".into(),
            url: Some(first.url.clone()),
        });
    }
    let failures: Vec<&PacketRecord> = records.iter().filter(|r| r.error.is_some()).collect();
    if !failures.is_empty() {
        // 按 error_kind 归类计数
        let mut kinds: std::collections::BTreeMap<String, usize> = std::collections::BTreeMap::new();
        for r in &failures {
            let k = r
                .error_kind
                .clone()
                .unwrap_or_else(|| "unknown".to_string());
            *kinds.entry(k).or_insert(0) += 1;
        }
        let detail = kinds
            .iter()
            .map(|(k, c)| format!("{k} × {c}"))
            .collect::<Vec<_>>()
            .join("，");
        out.push(Finding {
            kind: "request_failed".into(),
            detail: format!("{} 个请求失败（{detail}）", failures.len()),
            severity: "error".into(),
            url: Some(failures[0].url.clone()),
        });
    }

    // 2) 新域名
    if !opts.known_domains.is_empty() {
        let mut new_domains: std::collections::BTreeMap<String, usize> =
            std::collections::BTreeMap::new();
        for r in records {
            let h = host_of(&r.url);
            if h.is_empty() || opts.known_domains.contains(&h) {
                continue;
            }
            *new_domains.entry(h).or_insert(0) += 1;
        }
        if !new_domains.is_empty() {
            let list = new_domains
                .iter()
                .map(|(d, c)| format!("{d}（{c} 次）"))
                .collect::<Vec<_>>()
                .join("、");
            out.push(Finding {
                kind: "new_domain".into(),
                detail: format!("出现上轮没有的域名：{list}"),
                severity: "warn".into(),
                url: records
                    .iter()
                    .find(|r| {
                        let h = host_of(&r.url);
                        !h.is_empty() && new_domains.contains_key(&h)
                    })
                    .map(|r| r.url.clone()),
            });
        }
    }

    // 3) 请求数尖峰
    let baseline_count = opts.known_domains.len();
    let _ = baseline_count; // 域名集合不携带计数，尖峰判定在 compare 侧做
    out
}

/// 从两次抓包快照里做"相对上次"的异常检测。
///
/// 绝对检测（5xx / 失败 / 新域名）看当次；相对检测（延迟劣化 / 请求尖峰）
/// 必须有上一次做参照，所以单独一个函数。
pub fn detect_against_baseline(
    records: &[PacketRecord],
    baseline_counts: &std::collections::HashMap<String, usize>,
    baseline_durations: &std::collections::HashMap<String, i64>,
    opts: &DetectOptions<'_>,
) -> Vec<Finding> {
    let mut out = detect(records, opts);
    if records.is_empty() {
        return out;
    }

    // 请求数尖峰
    let total = records.len();
    let baseline_total: usize = baseline_counts.values().sum();
    if baseline_total > 0
        && total as f64 >= baseline_total as f64 * opts.spike_ratio
        && total >= baseline_total + opts.spike_floor
    {
        out.push(Finding {
            kind: "request_spike".into(),
            detail: format!("请求数 {baseline_total} → {total}，异常放大"),
            severity: "warn".into(),
            url: None,
        });
    }

    // 延迟劣化：同身份接口比上一次
    let mut current: std::collections::HashMap<String, i64> = std::collections::HashMap::new();
    for r in records {
        if let Some(d) = r.duration_ms {
            let key = identity_key(&r.method, &r.url);
            let e = current.entry(key).or_insert(d);
            if d > *e {
                *e = d;
            }
        }
    }
    for (key, cd) in &current {
        let Some(bd) = baseline_durations.get(key) else {
            continue;
        };
        if *bd <= 0 {
            continue;
        }
        let ratio = *cd as f64 / *bd as f64;
        if ratio >= opts.latency_ratio && (cd - bd) >= opts.latency_floor_ms {
            out.push(Finding {
                kind: "latency_regressed".into(),
                detail: format!("{key} 延迟 {bd}ms → {cd}ms（慢 {ratio:.1} 倍）"),
                severity: "warn".into(),
                url: None,
            });
        }
    }
    out
}

/// 抓包身份键（与 `packet_compare` 保持一致的口径）：METHOD host/path。
fn identity_key(method: &str, url: &str) -> String {
    let parsed = url::Url::parse(url).ok();
    let host = parsed
        .as_ref()
        .and_then(|u| u.host_str().map(str::to_string))
        .unwrap_or_default();
    let path = parsed
        .as_ref()
        .and_then(|u| u.path().to_string().into())
        .unwrap_or_default();
    format!("{} {host}{path}", method.to_ascii_uppercase())
}

/// 从一组记录里提取域名集合（用于下一轮的"新域名"比对）。
pub fn domain_set(records: &[PacketRecord]) -> std::collections::HashSet<String> {
    records
        .iter()
        .map(|r| host_of(&r.url))
        .filter(|h| !h.is_empty())
        .collect()
}

/// 从一组记录里提取每个身份键的出现次数与最慢耗时（供下一轮比对）。
pub fn baseline_maps(
    records: &[PacketRecord],
) -> (
    std::collections::HashMap<String, usize>,
    std::collections::HashMap<String, i64>,
) {
    let mut counts: std::collections::HashMap<String, usize> = std::collections::HashMap::new();
    let mut durations: std::collections::HashMap<String, i64> = std::collections::HashMap::new();
    for r in records {
        let key = identity_key(&r.method, &r.url);
        *counts.entry(key.clone()).or_insert(0) += 1;
        if let Some(d) = r.duration_ms {
            let e = durations.entry(key).or_insert(d);
            if d > *e {
                *e = d;
            }
        }
    }
    (counts, durations)
}

/// findings → JSON（报告与 API 共用）。
pub fn findings_json(findings: &[Finding]) -> Value {
    json!({
        "count": findings.len(),
        "findings": findings,
    })
}

/// 读一个归档里的 records（只读，不碰 profile 的抓包缓冲）。
///
/// 不能借用 [`crate::packet_capture::archive_load`]：那个会把归档**灌进**
/// profile 缓冲、覆盖当前视图，扫异常的接口绝不能有这个副作用。
fn archive_records(name: &str) -> anyhow::Result<Vec<PacketRecord>> {
    let path = crate::packet_capture::archive_path(name)?;
    let body = crate::vault::read_text(&path).or_else(|_| std::fs::read_to_string(&path))?;
    let doc: Value = serde_json::from_str(&body)
        .map_err(|e| anyhow::anyhow!("归档 `{name}` 不是合法 JSON：{e}"))?;
    let records = doc
        .get("records")
        .cloned()
        .unwrap_or_else(|| Value::Array(Vec::new()));
    Ok(serde_json::from_value(records).unwrap_or_default())
}

/// 扫一次当前抓包缓冲，产出异常发现。
///
/// 这是 findings 的**独立入口**（断言之外）：不用建用例、不用写断言，运行
/// 中随手就能问一句"这轮有哪里不对劲"。给了 `baseline`（另一个归档名）时
/// 才做相对判断（新域名 / 延迟劣化 / 请求尖峰），否则只报绝对信号。
pub fn scan(profile_id: &str, limit: usize, baseline: Option<&str>) -> anyhow::Result<Value> {
    let limit = limit.clamp(1, 20_000);
    let records = crate::packet_capture::recent_records(profile_id, limit);

    let (findings, used_baseline) = match baseline.map(str::trim).filter(|s| !s.is_empty()) {
        Some(name) => {
            let base = archive_records(name)?;
            let (counts, durations) = baseline_maps(&base);
            let domains = domain_set(&base);
            let opts = DetectOptions {
                known_domains: &domains,
                ..Default::default()
            };
            (
                detect_against_baseline(&records, &counts, &durations, &opts),
                Some(name.to_string()),
            )
        }
        None => {
            // 没有基线：域名集合为空意味着「凡是域名都算已知」，否则第一次
            // 扫就会把所有域名报成"新域名"，噪声盖住真信号。
            let all_known = domain_set(&records);
            let opts = DetectOptions {
                known_domains: &all_known,
                ..Default::default()
            };
            (detect(&records, &opts), None)
        }
    };

    let errors = findings.iter().filter(|f| f.severity == "error").count();
    let mut out = findings_json(&findings);
    if let Some(o) = out.as_object_mut() {
        o.insert("scanned".into(), json!(records.len()));
        o.insert("baseline".into(), json!(used_baseline));
        o.insert("errors".into(), json!(errors));
        o.insert("warnings".into(), json!(findings.len() - errors));
        o.insert(
            "note".into(),
            json!("findings 只是雷达，不判成败；断言才是硬门槛"),
        );
    }
    Ok(out)
}
