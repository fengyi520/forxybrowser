//! 两次抓包运行的逐条对比（性能回归）。
//!
//! [`crate::packet_diff`] 回答的是**契约**问题："接口的形状变了吗"（query
//! key、JSON 字段路径、状态码）。它看的是指纹，不看耗时和体积。
//!
//! 本模块回答的是**性能**问题："同一套流程跑两次，有什么不一样"。
//! 逐条比对两个抓包快照，标出：
//! - **新增** / **消失**的接口（流程多了一步或少了一步）
//! - **状态码变化**（200 → 500 之类）
//! - **延迟劣化**（同接口慢了一截）
//! - **响应体变大**（同接口 payload 膨胀）
//!
//! 匹配键用 `METHOD host/path?queryKeys` —— query **只比 key 不比 value**，
//! 因为 token、时间戳这类 value 每次都变，比 value 会让所有接口都判成"变了"。
//!
//! 与 `packet_diff` 的分工：
//! | | packet_diff | 本模块 |
//! |---|---|---|
//! | 比什么 | 接口契约（字段/结构） | 运行时表现（状态/耗时/体积） |
//! | 基准 | HAR 基线（结构指纹） | 另一次抓包归档（完整快照） |
//! | 回答 | "接口形状变了吗" | "这次跑得和上次一样吗" |

use anyhow::{anyhow, Result};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};

/// 延迟劣化判定阈值：比值超过这个倍数 **且** 绝对增量超过地板值才算劣化。
///
/// 两者都要满足是为了滤掉两种噪声：
/// - 3ms → 6ms（慢了 2 倍，但绝对值微不足道）
/// - 800ms → 810ms（慢了 1.25 倍，但只差 10ms）
const LATENCY_RATIO: f64 = 1.5;
const LATENCY_FLOOR_MS: i64 = 100;
/// 响应体膨胀判定阈值（字节）。小于这个差值视为噪声。
const SIZE_FLOOR_BYTES: i64 = 1024;
/// 响应体膨胀判定阈值（相对）。
const SIZE_RATIO: f64 = 1.5;

/// 一条请求在对比中的身份 + 表现。
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct ComparedEntry {
    /// 稳定身份：`METHOD host/path?key1&key2`。
    pub key: String,
    pub method: String,
    /// 展示用 URL：host + path + query 的 key（不含 value）。
    pub url: String,
    pub status: Option<u16>,
    pub duration_ms: Option<i64>,
    pub body_bytes: i64,
    /// 该身份在本次快照里出现的次数。
    #[serde(default)]
    pub hits: usize,
}

/// 一处差异。
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct Difference {
    /// `added` / `removed` / `status_changed` / `latency_regressed` /
    /// `latency_improved` / `body_grown` / `body_shrunk`。
    pub kind: String,
    /// 差异对应的接口身份。
    pub key: String,
    /// 人类可读的一句话。
    pub detail: String,
    /// 相关数值（旧 → 新），按差异类型含义不同。
    #[serde(default)]
    pub from: Option<i64>,
    #[serde(default)]
    pub to: Option<i64>,
}

/// 两次快照的对比结果。
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct Comparison {
    pub baseline_name: String,
    pub current_name: String,
    pub baseline_count: usize,
    pub current_count: usize,
    pub differences: Vec<Difference>,
    /// 无差异 = true。
    pub identical: bool,
    /// 差异按类型计数。
    pub summary: Value,
}

/// 一次抓包快照的摘要（用于对比，不必回读完整归档）。
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct Snapshot {
    pub name: String,
    pub saved_at: String,
    pub profile_id: String,
    pub record_count: usize,
    pub entries: Vec<ComparedEntry>,
}

/// 从一条记录算出对比用的身份键与展示 URL。
///
/// query 只保留 key：value 每次运行都变（token / 时间戳 / nonce），
/// 比 value 会让所有带 query 的接口都判成"变了"。
fn identity(method: &str, url: &str) -> (String, String) {
    let parsed = url::Url::parse(url).ok();
    let host = parsed
        .as_ref()
        .and_then(|u| u.host_str().map(str::to_string))
        .unwrap_or_default();
    let path = parsed
        .as_ref()
        .and_then(|u| u.path().to_string().into())
        .unwrap_or_else(|| url.to_string());
    let mut keys: Vec<String> = Vec::new();
    if let Some(q) = parsed.as_ref().and_then(|u| u.query()) {
        for pair in q.split('&') {
            if pair.is_empty() {
                continue;
            }
            let k = pair.split('=').next().unwrap_or(pair);
            keys.push(k.to_string());
        }
    }
    keys.sort();
    let key = format!("{} {host}{path}", method.to_ascii_uppercase());
    let key = if keys.is_empty() {
        key
    } else {
        format!("{key}?{}", keys.join("&"))
    };
    let display = if keys.is_empty() {
        format!("{host}{path}")
    } else {
        format!("{host}{path}?{}", keys.join("&"))
    };
    (key, display)
}

/// 从 HAR 归档文档生成快照。
///
/// 归档格式见 [`crate::packet_capture::archive_save`]：`{records: [...],
/// frames: [...]}`。只取 records（帧不参与接口级对比）。
pub fn snapshot_from_archive(name: &str, doc: &Value) -> Snapshot {
    let mut entries: Vec<ComparedEntry> = Vec::new();
    if let Some(records) = doc.get("records").and_then(|v| v.as_array()) {
        for r in records {
            let method = r.get("method").and_then(|v| v.as_str()).unwrap_or("GET");
            let url = r.get("url").and_then(|v| v.as_str()).unwrap_or("");
            if url.is_empty() {
                continue;
            }
            // 重定向中间跳不算独立接口（它只是链路的一环）。hop 记录的 id 带
            // `#r{n}` 后缀。以前按 `redirect_of` 判 —— 但它是设给「被重定向之后的
            // 那一跳」的：被排除的是最终那条 200，第一跳 3xx 反倒被当成了接口。
            let is_hop = r
                .get("id")
                .and_then(|v| v.as_str())
                .and_then(|id| id.rsplit_once("#r"))
                .map(|(_, n)| !n.is_empty() && n.bytes().all(|b| b.is_ascii_digit()))
                .unwrap_or(false);
            if is_hop {
                continue;
            }
            // 还没结束的「进行中」记录不算一次完整请求。
            if r.get("pending").and_then(|v| v.as_bool()).unwrap_or(false) {
                continue;
            }
            let (key, display) = identity(method, url);
            let body_bytes = r
                .get("body_text")
                .and_then(|v| v.as_str())
                .map(|s| s.len() as i64)
                .or_else(|| {
                    r.get("response_body_b64")
                        .and_then(|v| v.as_str())
                        .map(|s| s.len() as i64)
                })
                .unwrap_or(0);
            let entry = ComparedEntry {
                key: key.clone(),
                method: method.to_string(),
                url: display,
                status: r.get("status").and_then(|v| v.as_u64()).map(|s| s as u16),
                duration_ms: r.get("duration_ms").and_then(|v| v.as_i64()),
                body_bytes,
                hits: 1,
            };
            // 同一身份出现多次时合并（保留最慢的那次 —— 对比性能时最慢的才是瓶颈）
            match entries.iter_mut().find(|e| e.key == key) {
                Some(existing) => {
                    existing.hits += 1;
                    existing.duration_ms = match (existing.duration_ms, entry.duration_ms) {
                        (Some(a), Some(b)) => Some(a.max(b)),
                        (a, b) => a.or(b),
                    };
                    existing.body_bytes = existing.body_bytes.max(entry.body_bytes);
                    if existing.status.is_none() {
                        existing.status = entry.status;
                    }
                }
                None => entries.push(entry),
            }
        }
    }
    Snapshot {
        name: name.to_string(),
        saved_at: doc
            .get("saved_at")
            .and_then(|v| v.as_str())
            .unwrap_or_default()
            .to_string(),
        profile_id: doc
            .get("profile_id")
            .and_then(|v| v.as_str())
            .unwrap_or_default()
            .to_string(),
        record_count: entries.iter().map(|e| e.hits).sum(),
        entries,
    }
}

/// 读一个归档并生成快照。
///
/// **只读**：直接读归档文件，不走 `packet_capture::archive_load` —— 后者会把
/// 归档内容**灌进 profile 的抓包缓冲**（覆盖当前视图），对比功能绝不能有
/// 这个副作用。
pub fn snapshot(name: &str) -> Result<Snapshot> {
    let path = crate::packet_capture::archive_path(name)?;
    let body = crate::vault::read_text(&path).or_else(|_| std::fs::read_to_string(&path))?;
    let doc: Value = serde_json::from_str(&body)
        .map_err(|e| anyhow!("归档 `{name}` 不是合法 JSON：{e}"))?;
    Ok(snapshot_from_archive(name, &doc))
}

/// 对比两个快照。
pub fn compare_snapshots(baseline: &Snapshot, current: &Snapshot) -> Comparison {
    let mut differences: Vec<Difference> = Vec::new();

    let base_map: std::collections::HashMap<&str, &ComparedEntry> = baseline
        .entries
        .iter()
        .map(|e| (e.key.as_str(), e))
        .collect();
    let cur_map: std::collections::HashMap<&str, &ComparedEntry> = current
        .entries
        .iter()
        .map(|e| (e.key.as_str(), e))
        .collect();

    // 1) 新增 / 消失
    for e in &current.entries {
        if !base_map.contains_key(e.key.as_str()) {
            differences.push(Difference {
                kind: "added".into(),
                key: e.key.clone(),
                detail: format!("新增接口 {}（基线里没有）", e.url),
                from: None,
                to: Some(e.duration_ms.unwrap_or(0)),
            });
        }
    }
    for e in &baseline.entries {
        if !cur_map.contains_key(e.key.as_str()) {
            differences.push(Difference {
                kind: "removed".into(),
                key: e.key.clone(),
                detail: format!("消失接口 {}（本次没有出现）", e.url),
                from: Some(e.duration_ms.unwrap_or(0)),
                to: None,
            });
        }
    }

    // 2) 共有的接口比表现
    for e in &current.entries {
        let Some(b) = base_map.get(e.key.as_str()) else {
            continue;
        };
        // 状态码变化
        if b.status != e.status {
            differences.push(Difference {
                kind: "status_changed".into(),
                key: e.key.clone(),
                detail: format!(
                    "{} 状态码 {} → {}",
                    e.url,
                    b.status.map(|c| c.to_string()).unwrap_or("-".into()),
                    e.status.map(|c| c.to_string()).unwrap_or("-".into())
                ),
                from: b.status.map(|c| c as i64),
                to: e.status.map(|c| c as i64),
            });
        }
        // 延迟
        if let (Some(bd), Some(cd)) = (b.duration_ms, e.duration_ms) {
            if bd > 0 && cd > 0 {
                let ratio = cd as f64 / bd as f64;
                if ratio >= LATENCY_RATIO && (cd - bd) >= LATENCY_FLOOR_MS {
                    differences.push(Difference {
                        kind: "latency_regressed".into(),
                        key: e.key.clone(),
                        detail: format!("{} 延迟 {bd}ms → {cd}ms（慢 {:.1} 倍）", e.url, ratio),
                        from: Some(bd),
                        to: Some(cd),
                    });
                } else if ratio <= 1.0 / LATENCY_RATIO && (bd - cd) >= LATENCY_FLOOR_MS {
                    differences.push(Difference {
                        kind: "latency_improved".into(),
                        key: e.key.clone(),
                        detail: format!("{} 延迟 {bd}ms → {cd}ms（快 {:.1} 倍）", e.url, bd as f64 / cd as f64),
                        from: Some(bd),
                        to: Some(cd),
                    });
                }
            }
        }
        // 响应体
        if b.body_bytes > 0 && e.body_bytes > 0 {
            let delta = e.body_bytes - b.body_bytes;
            let ratio = e.body_bytes as f64 / b.body_bytes as f64;
            if delta >= SIZE_FLOOR_BYTES && ratio >= SIZE_RATIO {
                differences.push(Difference {
                    kind: "body_grown".into(),
                    key: e.key.clone(),
                    detail: format!(
                        "{} 响应体 {}B → {}B（涨 {:.1} 倍）",
                        e.url, b.body_bytes, e.body_bytes, ratio
                    ),
                    from: Some(b.body_bytes),
                    to: Some(e.body_bytes),
                });
            } else if -delta >= SIZE_FLOOR_BYTES && ratio <= 1.0 / SIZE_RATIO {
                differences.push(Difference {
                    kind: "body_shrunk".into(),
                    key: e.key.clone(),
                    detail: format!(
                        "{} 响应体 {}B → {}B（缩小 {:.1} 倍）",
                        e.url, b.body_bytes, e.body_bytes, b.body_bytes as f64 / e.body_bytes as f64
                    ),
                    from: Some(b.body_bytes),
                    to: Some(e.body_bytes),
                });
            }
        }
    }

    // 汇总：按类型计数
    let mut counts: std::collections::BTreeMap<String, usize> = std::collections::BTreeMap::new();
    for d in &differences {
        *counts.entry(d.kind.clone()).or_insert(0) += 1;
    }
    let summary = json!({
        "by_kind": counts,
        "total": differences.len(),
        // 只有这两类算"真回归"：接口多了/少了，或状态码坏了。
        "regressions": differences.iter().filter(|d| {
            matches!(d.kind.as_str(), "added" | "removed" | "status_changed")
        }).count(),
    });

    Comparison {
        baseline_name: baseline.name.clone(),
        current_name: current.name.clone(),
        baseline_count: baseline.entries.len(),
        current_count: current.entries.len(),
        differences,
        identical: false, // 下面统一算
        summary,
    }
    .with_identical()
}

impl Comparison {
    fn with_identical(mut self) -> Self {
        self.identical = self.differences.is_empty();
        self
    }
}

/// 对比两个已保存的抓包归档。
pub fn compare_archives(baseline_name: &str, current_name: &str) -> Result<Value> {
    if baseline_name == current_name {
        return Err(anyhow!("要对比两个不同的归档"));
    }
    let b = snapshot(baseline_name)?;
    let c = snapshot(current_name)?;
    let cmp = compare_snapshots(&b, &c);
    Ok(serde_json::to_value(cmp)?)
}
