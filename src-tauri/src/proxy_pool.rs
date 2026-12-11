// Proxy pool + rotation (代理池与轮换策略).
//
// Batch account operators keep a pool of exit IPs and rotate through them.
// A pool is an ordered/random/country-filtered view over existing proxies:
//   strategy:
//     round_robin -> cycle through proxy_ids one by one
//     random      -> pick any proxy in the pool (uuid-v4 entropy, no extra dep)
//     country     -> only proxies whose GeoInfo country matches
//     fastest     -> lowest last-probed latency first
//   rotate_on_failure -> `mark_failure` skips a dead proxy for the next picks
//
// Two layers keep a pick from handing out a dead exit, and they answer
// different questions:
//   * `rotate_on_failure` is the *recent* memory: this run just saw that exit
//     fail, so skip it until the cursor rolls past. In-memory, per process.
//   * `proxy_health` is the *durable* verdict: this exit has failed N checks
//     in a row across restarts, so it is parked. Isolated nodes never enter
//     the candidate set at all.
//
// Runtime cursor (round-robin index + recently failed ids) is in-memory only
// and resets with the app; the pool list itself persists to
// $CONFIG/forxybrowser/proxy_pool.json (vault-encrypted, like proxies.json).

use anyhow::Result;
use serde::{Deserialize, Serialize};
use std::collections::HashSet;
use std::path::PathBuf;
use std::sync::Mutex;

use crate::store;

// ---- strategy ----

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum PoolStrategy {
    RoundRobin,
    Random,
    Country { country: String },
    /// Lowest latency first, from the health monitor's last successful probe.
    /// A node that has never answered ranks behind every node that has — an
    /// unprobed exit is not a fast one.
    Fastest,
}

impl Default for PoolStrategy {
    fn default() -> Self {
        PoolStrategy::RoundRobin
    }
}

// ---- persisted model ----

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct ProxyPoolEntry {
    pub id: String,
    pub name: String,
    pub proxy_ids: Vec<String>,
    pub strategy: PoolStrategy,
    /// Skip a proxy after it fails a connectivity check until the pool rolls
    /// past it again.
    pub rotate_on_failure: bool,
    pub notes: String,
}

impl Default for ProxyPoolEntry {
    fn default() -> Self {
        Self {
            id: uuid::Uuid::new_v4().simple().to_string(),
            name: String::new(),
            proxy_ids: Vec::new(),
            strategy: PoolStrategy::RoundRobin,
            rotate_on_failure: true,
            notes: String::new(),
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
pub struct ProxyPoolStore {
    pub pools: Vec<ProxyPoolEntry>,
}

// ---- runtime cursor ----

#[derive(Debug, Default)]
struct PoolRuntime {
    /// Next round-robin index per pool id.
    cursor: std::collections::HashMap<String, usize>,
    /// Recently failed proxy ids per pool id (skipped while rotate_on_failure).
    failed: std::collections::HashMap<String, HashSet<String>>,
}

fn runtime() -> &'static Mutex<PoolRuntime> {
    static RT: std::sync::OnceLock<Mutex<PoolRuntime>> = std::sync::OnceLock::new();
    RT.get_or_init(|| Mutex::new(PoolRuntime::default()))
}

// ---- storage ----

pub fn path() -> Result<PathBuf> {
    Ok(store::config_root()?.join("proxy_pool.json"))
}

fn load() -> Result<ProxyPoolStore> {
    let p = path()?;
    if !p.exists() {
        return Ok(ProxyPoolStore::default());
    }
    let body = crate::vault::read_text(&p)
        .or_else(|_| std::fs::read_to_string(&p))
        .unwrap_or_default();
    crate::store::parse_json_or_backup(&p, &body)
}

fn save(s: &ProxyPoolStore) -> Result<()> {
    let body = serde_json::to_string_pretty(s)?;
    crate::vault::write_text(&path()?, &body)?;
    Ok(())
}

// ---- public API ----

pub fn list() -> Result<Vec<ProxyPoolEntry>> {
    let mut st = load()?;
    st.pools.sort_by(|a, b| a.name.cmp(&b.name));
    Ok(st.pools)
}

pub fn get(id: &str) -> Result<Option<ProxyPoolEntry>> {
    Ok(load()?.pools.into_iter().find(|p| p.id == id))
}

/// Create or update a pool (empty id = create). Refuses pools with no
/// proxies -- the whole point is a rotation over something.
pub fn save_entry(mut pool: ProxyPoolEntry) -> Result<ProxyPoolEntry> {
    if pool.id.is_empty() {
        pool.id = uuid::Uuid::new_v4().simple().to_string();
    }
    if pool.name.trim().is_empty() {
        anyhow::bail!("pool name is required");
    }
    if pool.proxy_ids.is_empty() {
        anyhow::bail!("a pool needs at least one proxy");
    }
    let mut st = load()?;
    if let Some(existing) = st.pools.iter_mut().find(|p| p.id == pool.id) {
        *existing = pool.clone();
    } else {
        st.pools.push(pool.clone());
    }
    save(&st)?;
    Ok(pool)
}

pub fn delete(id: &str) -> Result<()> {
    let mut st = load()?;
    st.pools.retain(|p| p.id != id);
    save(&st)
}

/// The proxies a pool may hand out right now: its own members, minus anything
/// the health monitor has parked and minus anything this process has just seen
/// fail (when `rotate_on_failure` is on).
///
/// Factored out of `next` so the preview, the stats and the rotation all agree
/// on what "eligible" means — a preview that showed a parked node would be
/// lying about what the next launch gets.
fn candidates(pool: &ProxyPoolEntry, proxies: &[crate::proxy::ProxyEntry]) -> Vec<String> {
    let failed_set = if pool.rotate_on_failure {
        runtime()
            .lock()
            .map(|rt| rt.failed.get(&pool.id).cloned().unwrap_or_default())
            .unwrap_or_default()
    } else {
        HashSet::new()
    };
    let isolated = crate::proxy_health::isolated_ids();

    let mut out: Vec<String> = pool
        .proxy_ids
        .iter()
        .filter(|pid| proxies.iter().any(|p| &p.id == *pid))
        .filter(|pid| !isolated.contains(*pid))
        .filter(|pid| !failed_set.contains(*pid))
        .cloned()
        .collect();

    if let PoolStrategy::Country { country } = &pool.strategy {
        out.retain(|pid| {
            proxies
                .iter()
                .find(|p| &p.id == pid)
                .map(|p| p.country.eq_ignore_ascii_case(country))
                .unwrap_or(false)
        });
    }
    out
}

/// Pick the next proxy id from a pool per its strategy.
pub fn next(id: &str) -> Result<Option<String>> {
    let Some(pool) = get(id)? else {
        anyhow::bail!("proxy pool not found: {id}");
    };
    if pool.proxy_ids.is_empty() {
        return Ok(None);
    }
    let proxies = crate::proxy::list().unwrap_or_default();
    let pool_candidates = candidates(&pool, &proxies);
    if pool_candidates.is_empty() {
        // Everything in the pool is parked or just failed. Returning a parked
        // node would defeat the point of parking it; the caller decides what
        // to do with "nothing available".
        return Ok(None);
    }

    let chosen = match &pool.strategy {
        PoolStrategy::RoundRobin => {
            let mut rt = runtime().lock().unwrap_or_else(|p| p.into_inner());
            let len = pool_candidates.len();
            let idx = rt.cursor.entry(id.to_string()).or_insert(0);
            let pick = *idx % len;
            *idx = (pick + 1) % len;
            pool_candidates[pick].clone()
        }
        PoolStrategy::Random => {
            let entropy = uuid::Uuid::new_v4().as_u128();
            pool_candidates[(entropy % pool_candidates.len() as u128) as usize].clone()
        }
        PoolStrategy::Country { .. } => {
            // Filtered in `candidates`; spread within the country.
            let entropy = uuid::Uuid::new_v4().as_u128();
            pool_candidates[(entropy % pool_candidates.len() as u128) as usize].clone()
        }
        PoolStrategy::Fastest => {
            let latencies: std::collections::HashMap<String, u128> = crate::proxy_health::records()
                .into_iter()
                .filter_map(|r| r.latency_ms.map(|ms| (r.proxy_id, ms)))
                .collect();
            pool_candidates
                .iter()
                .min_by_key(|pid| latencies.get(*pid).copied().unwrap_or(u128::MAX))
                .cloned()
                .expect("candidates is non-empty")
        }
    };
    Ok(Some(chosen))
}

/// Resolve the next pick into a full proxy entry (convenience for tools and
/// the UI preview). Returns None when the pool is empty / country has no match.
pub fn resolve(id: &str) -> Result<Option<crate::proxy::ProxyEntry>> {
    let Some(pid) = next(id)? else {
        return Ok(None);
    };
    Ok(crate::proxy::list()?.into_iter().find(|p| p.id == pid))
}

/// Record a failed pick so rotation skips it while it stays in the failed set.
///
/// Also counts toward the durable health verdict: a pool that keeps hitting a
/// dead exit reaches the isolation threshold on its own, without waiting for
/// the next scheduled sweep.
pub fn mark_failure(id: &str, proxy_id: &str) -> Result<()> {
    {
        let mut rt = runtime().lock().unwrap_or_else(|p| p.into_inner());
        rt.failed
            .entry(id.to_string())
            .or_default()
            .insert(proxy_id.to_string());
    }
    let _ = crate::proxy_health::record_result(
        proxy_id,
        Err(format!("pool {id} reported a failed launch")),
    );
    Ok(())
}

/// Drop the failed set (e.g. after a successful run) so every proxy is
/// eligible again.
pub fn clear_failures(id: &str) -> Result<()> {
    let mut rt = runtime().lock().unwrap_or_else(|p| p.into_inner());
    rt.failed.remove(id);
    Ok(())
}

// ---- inspection ----

/// One row of the pool preview: a member, its verdict, and whether the pool
/// would hand it out right now.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PoolMember {
    pub proxy_id: String,
    pub name: String,
    /// "host:port" of the entry, or empty when the proxy was deleted while
    /// still listed in the pool (a dangling member the UI should flag).
    pub endpoint: String,
    pub country: String,
    pub missing: bool,
    pub isolated: bool,
    pub health: String,
    pub latency_ms: Option<u128>,
    pub last_error: String,
    pub eligible: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
pub struct PoolStats {
    pub total: usize,
    pub eligible: usize,
    pub isolated: usize,
    pub missing: usize,
    pub countries: Vec<String>,
    /// Mean last-probed latency over the members that have one.
    pub avg_latency_ms: Option<u128>,
}

/// Full member breakdown for the pool detail panel.
pub fn inspect(id: &str) -> Result<(Vec<PoolMember>, PoolStats)> {
    let Some(pool) = get(id)? else {
        anyhow::bail!("proxy pool not found: {id}");
    };
    let proxies = crate::proxy::list().unwrap_or_default();
    let eligible: HashSet<String> = candidates(&pool, &proxies).into_iter().collect();
    let health: std::collections::HashMap<String, crate::proxy_health::HealthRecord> =
        crate::proxy_health::records()
            .into_iter()
            .map(|r| (r.proxy_id.clone(), r))
            .collect();

    let mut members = Vec::with_capacity(pool.proxy_ids.len());
    for pid in &pool.proxy_ids {
        let entry = proxies.iter().find(|p| &p.id == pid);
        let rec = health.get(pid);
        members.push(PoolMember {
            proxy_id: pid.clone(),
            name: entry.map(|e| e.name.clone()).unwrap_or_default(),
            endpoint: entry
                .map(|e| format!("{}:{}", e.host, e.port))
                .unwrap_or_default(),
            country: entry.map(|e| e.country.clone()).unwrap_or_default(),
            missing: entry.is_none(),
            isolated: rec.map(|r| r.state == crate::proxy_health::HealthState::Isolated).unwrap_or(false),
            health: rec
                .map(|r| {
                    serde_json::to_value(r.state)
                        .ok()
                        .and_then(|v| v.as_str().map(|s| s.to_string()))
                        .unwrap_or_else(|| "unknown".into())
                })
                .unwrap_or_else(|| "unknown".into()),
            latency_ms: rec.and_then(|r| r.latency_ms),
            last_error: rec.map(|r| r.last_error.clone()).unwrap_or_default(),
            eligible: eligible.contains(pid),
        });
    }

    let mut countries: Vec<String> = members
        .iter()
        .filter(|m| !m.country.is_empty())
        .map(|m| m.country.to_uppercase())
        .collect();
    countries.sort();
    countries.dedup();

    let latencies: Vec<u128> = members.iter().filter_map(|m| m.latency_ms).collect();
    let stats = PoolStats {
        total: members.len(),
        eligible: members.iter().filter(|m| m.eligible).count(),
        isolated: members.iter().filter(|m| m.isolated).count(),
        missing: members.iter().filter(|m| m.missing).count(),
        countries,
        avg_latency_ms: if latencies.is_empty() {
            None
        } else {
            Some(latencies.iter().sum::<u128>() / latencies.len() as u128)
        },
    };
    Ok((members, stats))
}

/// Stop listing a proxy that no longer exists, so a pool's stats stop counting
/// a deleted node as an isolatable one. Returns the ids that were dropped.
pub fn prune_missing(id: &str) -> Result<Vec<String>> {
    let mut st = load()?;
    let live: HashSet<String> = crate::proxy::list()?
        .into_iter()
        .map(|p| p.id)
        .collect();
    let Some(pool) = st.pools.iter_mut().find(|p| p.id == id) else {
        anyhow::bail!("proxy pool not found: {id}");
    };
    let before = pool.proxy_ids.clone();
    pool.proxy_ids.retain(|pid| live.contains(pid));
    let dropped: Vec<String> = before
        .into_iter()
        .filter(|pid| !pool.proxy_ids.contains(pid))
        .collect();
    if !dropped.is_empty() {
        save(&st)?;
    }
    Ok(dropped)
}

// ---- assignment ----

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
pub struct AssignOutcome {
    pub assigned: usize,
    pub skipped: usize,
    pub errors: Vec<String>,
    /// profile_id → proxy_id actually bound.
    pub bindings: Vec<(String, String)>,
}

/// Hand out the pool's next exit to each of `profile_ids`.
///
/// Each profile gets its own pick, so N profiles land on N exits; when the
/// pool runs dry (every member parked) the remaining profiles are reported as
/// skipped rather than silently sharing a known-dead node.
pub fn assign(id: &str, profile_ids: &[String]) -> Result<AssignOutcome> {
    let mut out = AssignOutcome::default();
    for pid in profile_ids {
        match next(id)? {
            Some(proxy_id) => match bind_profile(pid, Some(&proxy_id)) {
                Ok(()) => {
                    out.assigned += 1;
                    out.bindings.push((pid.clone(), proxy_id));
                }
                Err(e) => {
                    out.skipped += 1;
                    out.errors.push(format!("{pid}: {e:#}"));
                }
            },
            None => {
                out.skipped += 1;
                out.errors.push(format!(
                    "{pid}: no eligible proxy left in pool {id} (all parked or failing)"
                ));
            }
        }
    }
    Ok(out)
}

/// Unbind whatever proxy a profile currently has (used by "clear pool").
pub fn unbind(profile_ids: &[String]) -> Result<usize> {
    let mut n = 0usize;
    for pid in profile_ids {
        if bind_profile(pid, None).is_ok() {
            n += 1;
        }
    }
    Ok(n)
}

fn bind_profile(profile_id: &str, proxy_id: Option<&str>) -> Result<()> {
    crate::profile::set_proxy_id(profile_id, proxy_id)
}

// ---- export / import ----

/// Portable pool description: names instead of ids, so a pool can be moved
/// between installs where ids differ.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PoolExport {
    pub version: u32,
    pub name: String,
    pub notes: String,
    pub strategy: PoolStrategy,
    pub rotate_on_failure: bool,
    pub members: Vec<PoolExportMember>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PoolExportMember {
    pub name: String,
    pub kind: String,
    pub host: String,
    pub port: u16,
    pub username: String,
    pub country: String,
}

pub fn export(id: &str) -> Result<PoolExport> {
    let Some(pool) = get(id)? else {
        anyhow::bail!("proxy pool not found: {id}");
    };
    let proxies = crate::proxy::list()?;
    let members = pool
        .proxy_ids
        .iter()
        .filter_map(|pid| proxies.iter().find(|p| &p.id == pid))
        .map(|p| PoolExportMember {
            name: p.name.clone(),
            kind: p.kind.to_string(),
            host: p.host.clone(),
            port: p.port,
            username: p.username.clone(),
            country: p.country.clone(),
        })
        .collect();
    Ok(PoolExport {
        version: 1,
        name: pool.name,
        notes: pool.notes,
        strategy: pool.strategy,
        rotate_on_failure: pool.rotate_on_failure,
        members,
    })
}

/// Rebuild a pool from an export. Members are matched to local proxies by
/// endpoint; ones that are not present here are created (without credentials
/// — a share file deliberately carries usernames, never passwords).
pub fn import(data: PoolExport) -> Result<(ProxyPoolEntry, usize)> {
    let mut proxies = crate::proxy::load()?.proxies;
    let mut ids = Vec::new();
    let mut created = 0usize;
    for m in data.members {
        let kind = match m.kind.as_str() {
            "http" => crate::proxy::ProxyKind::Http,
            "https" => crate::proxy::ProxyKind::Https,
            _ => crate::proxy::ProxyKind::Socks5,
        };
        if let Some(existing) = proxies
            .iter()
            .find(|p| p.host == m.host && p.port == m.port && p.username == m.username)
        {
            ids.push(existing.id.clone());
            continue;
        }
        let entry = crate::proxy::ProxyEntry {
            id: uuid::Uuid::new_v4().to_string(),
            name: if m.name.is_empty() {
                format!("{}:{}", m.host, m.port)
            } else {
                m.name
            },
            kind,
            host: m.host,
            port: m.port,
            username: m.username,
            password: String::new(),
            country: m.country,
            notes: String::new(),
            cipher: String::new(),
            use_upstream: false,
            source_id: String::new(),
        };
        ids.push(entry.id.clone());
        proxies.push(entry);
        created += 1;
    }
    if created > 0 {
        crate::proxy::replace_all(proxies)?;
    }
    if ids.is_empty() {
        anyhow::bail!("the file lists no usable proxies");
    }
    let pool = save_entry(ProxyPoolEntry {
        id: String::new(),
        name: data.name,
        proxy_ids: ids,
        strategy: data.strategy,
        rotate_on_failure: data.rotate_on_failure,
        notes: data.notes,
    })?;
    Ok((pool, created))
}
