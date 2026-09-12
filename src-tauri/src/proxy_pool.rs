// Proxy pool + rotation (代理池与轮换策略).
//
// Batch account operators keep a pool of exit IPs and rotate through them.
// A pool is an ordered/random/country-filtered view over existing proxies:
//   strategy:
//     round_robin -> cycle through proxy_ids one by one
//     random      -> pick any proxy in the pool (uuid-v4 entropy, no extra dep)
//     country     -> only proxies whose GeoInfo country matches
//   rotate_on_failure -> `mark_failure` skips a dead proxy for the next picks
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
    Ok(serde_json::from_str(&body).unwrap_or_default())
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

/// Pick the next proxy id from a pool per its strategy.
pub fn next(id: &str) -> Result<Option<String>> {
    let Some(pool) = get(id)? else {
        anyhow::bail!("proxy pool not found: {id}");
    };
    if pool.proxy_ids.is_empty() {
        return Ok(None);
    }
    let failed_set = if pool.rotate_on_failure {
        runtime()
            .lock()
            .map(|rt| rt.failed.get(id).cloned().unwrap_or_default())
            .unwrap_or_default()
    } else {
        HashSet::new()
    };

    let chosen: Option<String> = match &pool.strategy {
        PoolStrategy::RoundRobin => {
            let mut rt = runtime().lock().unwrap_or_else(|p| p.into_inner());
            let len = pool.proxy_ids.len();
            let idx = rt.cursor.entry(id.to_string()).or_insert(0);
            // advance until we find one that is not failed (bounded scan)
            let mut pick = *idx % len;
            for _ in 0..len {
                if !failed_set.contains(&pool.proxy_ids[pick]) {
                    break;
                }
                pick = (pick + 1) % len;
            }
            *idx = (pick + 1) % len;
            Some(pool.proxy_ids[pick].clone())
        }
        PoolStrategy::Random => {
            let entropy = uuid::Uuid::new_v4().as_u128();
            let mut pick = (entropy % pool.proxy_ids.len() as u128) as usize;
            for _ in 0..pool.proxy_ids.len() {
                if !failed_set.contains(&pool.proxy_ids[pick]) {
                    break;
                }
                pick = (pick + 1) % pool.proxy_ids.len();
            }
            Some(pool.proxy_ids[pick].clone())
        }
        PoolStrategy::Country { country } => {
            let proxies = crate::proxy::list().unwrap_or_default();
            let candidates: Vec<&String> = pool
                .proxy_ids
                .iter()
                .filter(|pid| {
                    proxies
                        .iter()
                        .find(|pr| &pr.id == *pid)
                        .map(|pr| pr.country.eq_ignore_ascii_case(country))
                        .unwrap_or(false)
                })
                .collect();
            if candidates.is_empty() {
                None
            } else {
                let entropy = uuid::Uuid::new_v4().as_u128();
                let mut pick = (entropy % candidates.len() as u128) as usize;
                for _ in 0..candidates.len() {
                    if !failed_set.contains(candidates[pick]) {
                        break;
                    }
                    pick = (pick + 1) % candidates.len();
                }
                Some(candidates[pick].to_string())
            }
        }
    };
    Ok(chosen)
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
pub fn mark_failure(id: &str, proxy_id: &str) -> Result<()> {
    let mut rt = runtime().lock().unwrap_or_else(|p| p.into_inner());
    rt.failed
        .entry(id.to_string())
        .or_default()
        .insert(proxy_id.to_string());
    Ok(())
}

/// Drop the failed set (e.g. after a successful run) so every proxy is
/// eligible again.
pub fn clear_failures(id: &str) -> Result<()> {
    let mut rt = runtime().lock().unwrap_or_else(|p| p.into_inner());
    rt.failed.remove(id);
    Ok(())
}
