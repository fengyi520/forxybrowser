//! HAR baseline diff (接口契约回归).
//!
//! A "baseline" is a fingerprint of what a profile's traffic looked like at a
//! known-good moment: which endpoints were called, with which request
//! parameters, and what shape the responses had. Re-running the same flow later
//! and diffing against that baseline answers the question contract tests care
//! about — "did anything about the interface change?" — without needing the
//! backend's schema.
//!
//! Deliberately not a byte-level HAR compare: values are already masked by
//! `packet_capture::export_har` (tokens, cookies, sensitive query params), and
//! the diff compares *structure* (paths, parameter names, JSON key sets, status
//! codes, latency), so dynamic values never produce noise.
//!
//! Storage: `<config_root>/har-baselines.json`, sealed with the vault like
//! scripts.json and net-rules.json.

use std::collections::{BTreeSet, HashMap};
use std::path::PathBuf;

use anyhow::{anyhow, Result};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};

/// How deep the response-JSON key walk goes. Deeper than this and the diff
/// starts reporting noise from nested list items.
const MAX_KEY_DEPTH: usize = 3;
/// Latency is only reported as a change past this floor, so normal jitter does
/// not drown the real regressions.
const DURATION_FLOOR_MS: i64 = 150;
const DURATION_RATIO: f64 = 1.5;

/// One endpoint as seen in a capture: stable identity plus the structure that
/// the diff compares.
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct EndpointPrint {
    /// Stable identity: "METHOD path?key1&key2" (query values never included).
    pub key: String,
    pub method: String,
    /// Display URL: path plus query *keys* only.
    pub url: String,
    pub status: Option<u16>,
    pub mime: Option<String>,
    /// Query + JSON body parameter names.
    #[serde(default)]
    pub request_keys: Vec<String>,
    /// Flattened `a.b[].c` paths of the response JSON (empty for non-JSON).
    #[serde(default)]
    pub response_keys: Vec<String>,
    /// Response body looked like JSON (controls whether key diffs are trusted).
    #[serde(default)]
    pub json: bool,
    pub duration_ms: Option<i64>,
    /// How many times this endpoint was seen in the captured window.
    #[serde(default)]
    pub hits: usize,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct Baseline {
    pub name: String,
    pub profile_id: String,
    pub created_at: String,
    /// Number of captured requests the fingerprint was built from.
    pub sample_count: usize,
    pub endpoints: Vec<EndpointPrint>,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
struct BaselineStore {
    /// Keyed by "<profile_id>::<name>".
    #[serde(default)]
    baselines: HashMap<String, Baseline>,
}

fn store_path() -> Result<PathBuf> {
    Ok(crate::store::config_root()?.join("har-baselines.json"))
}

fn load_store() -> BaselineStore {
    let Ok(p) = store_path() else {
        return BaselineStore::default();
    };
    if !p.exists() {
        return BaselineStore::default();
    }
    let body = crate::vault::read_text(&p)
        .or_else(|_| std::fs::read_to_string(&p))
        .unwrap_or_default();
    crate::store::parse_json_or_backup(&p, &body).unwrap_or_default()
}

fn save_store(st: &BaselineStore) -> Result<()> {
    let body = serde_json::to_string_pretty(st)?;
    crate::vault::write_text(&store_path()?, &body)?;
    Ok(())
}

fn store_key(profile_id: &str, name: &str) -> String {
    format!("{profile_id}::{name}")
}

// ======================= fingerprinting =======================

/// Flatten a JSON value into sorted `a.b[].c`-style key paths.
fn json_paths(v: &Value, prefix: &str, depth: usize, out: &mut BTreeSet<String>) {
    if depth > MAX_KEY_DEPTH {
        return;
    }
    match v {
        Value::Object(map) => {
            for (k, val) in map {
                let path = if prefix.is_empty() {
                    k.to_string()
                } else {
                    format!("{prefix}.{k}")
                };
                out.insert(path.clone());
                json_paths(val, &path, depth + 1, out);
            }
        }
        Value::Array(items) => {
            let path = if prefix.is_empty() {
                "[]".to_string()
            } else {
                format!("{prefix}[]")
            };
            if let Some(first) = items.first() {
                out.insert(path.clone());
                json_paths(first, &path, depth + 1, out);
            }
        }
        _ => {}
    }
}

fn post_data_keys(entry: &Value) -> Vec<String> {
    let Some(text) = entry.pointer("/request/postData/text").and_then(|v| v.as_str()) else {
        return Vec::new();
    };
    match serde_json::from_str::<Value>(text) {
        Ok(Value::Object(map)) => map.keys().cloned().collect(),
        _ => Vec::new(),
    }
}

/// Build one endpoint fingerprint from a HAR entry.
fn endpoint_print(entry: &Value) -> Option<EndpointPrint> {
    let method = entry.pointer("/request/method").and_then(|v| v.as_str())?.to_string();
    let raw_url = entry.pointer("/request/url").and_then(|v| v.as_str()).unwrap_or("");
    // Query *names* only: values change per run (and are masked anyway).
    let mut query_keys: Vec<String> = entry
        .pointer("/request/queryString")
        .and_then(|v| v.as_array())
        .map(|arr| {
            arr.iter()
                .filter_map(|q| q.get("name").and_then(|n| n.as_str()).map(str::to_string))
                .collect()
        })
        .unwrap_or_default();
    query_keys.sort();
    query_keys.dedup();

    // Identity: schema + host + path + query names.
    let (base, host_path) = match url::Url::parse(raw_url) {
        Ok(u) => {
            let path = u.path().to_string();
            let host = u.host_str().unwrap_or("").to_string();
            (
                format!("{}://{}{}", u.scheme(), host, path),
                format!("{host}{path}"),
            )
        }
        Err(_) => (raw_url.to_string(), raw_url.to_string()),
    };
    let key = if query_keys.is_empty() {
        format!("{method} {base}")
    } else {
        format!("{method} {base}?{}", query_keys.join("&"))
    };
    let url = if query_keys.is_empty() {
        host_path
    } else {
        format!("{host_path}?{}", query_keys.join("&"))
    };

    let status = entry
        .pointer("/response/status")
        .and_then(|v| v.as_u64())
        .map(|s| s as u16);
    let mime = entry
        .pointer("/response/content/mimeType")
        .and_then(|v| v.as_str())
        .map(str::to_string);

    let mut request_keys = query_keys.clone();
    request_keys.extend(post_data_keys(entry));
    request_keys.sort();
    request_keys.dedup();

    // Response structure: only meaningful for JSON bodies.
    let mut response_keys: Vec<String> = Vec::new();
    let mut is_json = false;
    if let Some(text) = entry.pointer("/response/content/text").and_then(|v| v.as_str()) {
        let trimmed = text.trim_start();
        if trimmed.starts_with('{') || trimmed.starts_with('[') {
            if let Ok(v) = serde_json::from_str::<Value>(text) {
                let mut set = BTreeSet::new();
                json_paths(&v, "", 1, &mut set);
                response_keys = set.into_iter().collect();
                is_json = true;
            }
        }
    }

    Some(EndpointPrint {
        key,
        method,
        url,
        status,
        mime,
        request_keys,
        response_keys,
        json: is_json,
        duration_ms: entry.get("time").and_then(|v| v.as_i64()).filter(|t| *t >= 0),
        hits: 1,
    })
}

/// Fingerprint the current in-memory capture of a profile.
pub fn fingerprint(profile_id: &str) -> Result<Vec<EndpointPrint>> {
    let har = crate::packet_capture::export_har(profile_id)?;
    Ok(fingerprint_har(&har))
}

/// Fingerprint a HAR document. Exposed so an imported HAR can be compared too,
/// and so the diff is testable without a live browser.
pub fn fingerprint_har(har: &Value) -> Vec<EndpointPrint> {
    let entries = har
        .pointer("/log/entries")
        .and_then(|v| v.as_array())
        .cloned()
        .unwrap_or_default();
    fingerprint_entries(&entries)
}

fn fingerprint_entries(entries: &[Value]) -> Vec<EndpointPrint> {
    let mut by_key: HashMap<String, EndpointPrint> = HashMap::new();
    let mut order: Vec<String> = Vec::new();
    for entry in entries {
        let Some(print) = endpoint_print(entry) else { continue };
        match by_key.get_mut(&print.key) {
            Some(existing) => {
                // Later hits win for status/latency (last observed state), but
                // parameter and field sets accumulate so a rarely-used field is
                // not lost just because another call omitted it.
                existing.hits += 1;
                existing.status = print.status.or(existing.status);
                existing.duration_ms = print.duration_ms.or(existing.duration_ms);
                for k in print.request_keys {
                    if !existing.request_keys.contains(&k) {
                        existing.request_keys.push(k);
                    }
                }
                for k in print.response_keys {
                    if !existing.response_keys.contains(&k) {
                        existing.response_keys.push(k);
                    }
                }
            }
            None => {
                order.push(print.key.clone());
                by_key.insert(print.key.clone(), print);
            }
        }
    }
    let mut out: Vec<EndpointPrint> = order.into_iter().filter_map(|k| by_key.remove(&k)).collect();
    for e in out.iter_mut() {
        e.request_keys.sort();
        e.response_keys.sort();
    }
    out
}

// ======================= baseline CRUD =======================

/// Snapshot the profile's current capture as a named baseline.
pub fn create_baseline(profile_id: &str, name: &str) -> Result<Value> {
    let name = name.trim();
    if name.is_empty() {
        return Err(anyhow!("baseline needs a name"));
    }
    let endpoints = fingerprint(profile_id)?;
    if endpoints.is_empty() {
        return Err(anyhow!(
            "当前没有抓包数据，先让环境跑一遍流程再建立基线"
        ));
    }
    let sample_count: usize = endpoints.iter().map(|e| e.hits).sum();
    let baseline = Baseline {
        name: name.to_string(),
        profile_id: profile_id.to_string(),
        created_at: chrono::Utc::now().to_rfc3339(),
        sample_count,
        endpoints: endpoints.clone(),
    };
    let mut st = load_store();
    st.baselines
        .insert(store_key(profile_id, name), baseline.clone());
    save_store(&st)?;
    Ok(json!({
        "ok": true,
        "name": name,
        "profile_id": profile_id,
        "endpoints": endpoints.len(),
        "sample_count": sample_count,
        "created_at": baseline.created_at,
    }))
}

pub fn list_baselines(profile_id: &str) -> Result<Value> {
    let st = load_store();
    let prefix = format!("{profile_id}::");
    let mut items: Vec<Value> = st
        .baselines
        .iter()
        .filter(|(k, _)| k.starts_with(&prefix))
        .map(|(_, b)| {
            json!({
                "name": b.name,
                "created_at": b.created_at,
                "endpoints": b.endpoints.len(),
                "sample_count": b.sample_count,
            })
        })
        .collect();
    items.sort_by(|a, b| {
        b["created_at"]
            .as_str()
            .unwrap_or("")
            .cmp(a["created_at"].as_str().unwrap_or(""))
    });
    Ok(json!({ "profile_id": profile_id, "count": items.len(), "baselines": items }))
}

pub fn delete_baseline(profile_id: &str, name: &str) -> Result<Value> {
    let mut st = load_store();
    let removed = st.baselines.remove(&store_key(profile_id, name)).is_some();
    save_store(&st)?;
    Ok(json!({ "ok": true, "removed": removed }))
}

fn diff_sets(baseline: &[String], current: &[String]) -> (Vec<String>, Vec<String>) {
    let b: BTreeSet<&String> = baseline.iter().collect();
    let c: BTreeSet<&String> = current.iter().collect();
    let added = c.difference(&b).map(|s| (*s).clone()).collect();
    let removed = b.difference(&c).map(|s| (*s).clone()).collect();
    (added, removed)
}

/// Compare the profile's *current* capture against a stored baseline.
pub fn diff(profile_id: &str, name: &str) -> Result<Value> {
    let st = load_store();
    let baseline = st
        .baselines
        .get(&store_key(profile_id, name))
        .cloned()
        .ok_or_else(|| anyhow!("没有名为 `{name}` 的基线"))?;
    let current = fingerprint(profile_id)?;
    let mut out = diff_prints(&baseline.endpoints, &current);
    out["profile_id"] = json!(profile_id);
    out["name"] = json!(name);
    out["baseline_created_at"] = json!(baseline.created_at);
    Ok(out)
}

/// Compare two fingerprints. Split out of `diff` so the comparison itself is a
/// pure function: usable with an imported HAR, and testable without a browser.
pub fn diff_prints(baseline: &[EndpointPrint], current: &[EndpointPrint]) -> Value {
    let mut cur_by_key: HashMap<String, EndpointPrint> = HashMap::new();
    for e in current {
        cur_by_key.insert(e.key.clone(), e.clone());
    }
    let base_by_key: HashMap<String, EndpointPrint> = baseline
        .iter()
        .map(|e| (e.key.clone(), e.clone()))
        .collect();

    let base_keys: Vec<String> = baseline.iter().map(|e| e.key.clone()).collect();
    let cur_keys: Vec<String> = current.iter().map(|e| e.key.clone()).collect();
    let (added_keys, removed_keys) = diff_sets(&base_keys, &cur_keys);

    let added: Vec<Value> = added_keys
        .iter()
        .filter_map(|k| cur_by_key.get(k))
        .map(|e| json!({ "key": e.key, "method": e.method, "url": e.url, "status": e.status, "hits": e.hits }))
        .collect();
    let removed: Vec<Value> = removed_keys
        .iter()
        .filter_map(|k| base_by_key.get(k))
        .map(|e| json!({ "key": e.key, "method": e.method, "url": e.url, "status": e.status, "hits": e.hits }))
        .collect();

    let mut changed: Vec<Value> = Vec::new();
    for key in base_keys.iter().filter(|k| cur_by_key.contains_key(*k)) {
        let b = &base_by_key[key];
        let c = &cur_by_key[key];
        let mut entry = serde_json::Map::new();

        if b.status != c.status {
            entry.insert(
                "status".into(),
                json!({ "from": b.status, "to": c.status }),
            );
        }
        // Key-set diffs only make sense when both sides were JSON.
        if b.json && c.json {
            let (req_added, req_removed) = diff_sets(&b.request_keys, &c.request_keys);
            if !req_added.is_empty() {
                entry.insert("request_keys_added".into(), json!(req_added));
            }
            if !req_removed.is_empty() {
                entry.insert("request_keys_removed".into(), json!(req_removed));
            }
            let (resp_added, resp_removed) = diff_sets(&b.response_keys, &c.response_keys);
            if !resp_added.is_empty() {
                entry.insert("response_keys_added".into(), json!(resp_added));
            }
            if !resp_removed.is_empty() {
                entry.insert("response_keys_removed".into(), json!(resp_removed));
            }
        }
        if let (Some(from), Some(to)) = (b.duration_ms, c.duration_ms) {
            let grew = to as f64 > from as f64 * DURATION_RATIO;
            if grew && (to - from).abs() >= DURATION_FLOOR_MS {
                entry.insert("duration_ms".into(), json!({ "from": from, "to": to }));
            }
        }

        if !entry.is_empty() {
            let mut obj = serde_json::Map::new();
            obj.insert("key".into(), json!(key));
            obj.insert("method".into(), json!(c.method));
            obj.insert("url".into(), json!(c.url));
            for (k, v) in entry {
                obj.insert(k, v);
            }
            changed.push(Value::Object(obj));
        }
    }

    let ok = added.is_empty() && removed.is_empty() && changed.is_empty();
    json!({
        "ok": ok,
        "summary": {
            "baseline_endpoints": baseline.len(),
            "current_endpoints": current.len(),
            "added": added.len(),
            "removed": removed.len(),
            "changed": changed.len(),
        },
        "added": added,
        "removed": removed,
        "changed": changed,
    })
}
