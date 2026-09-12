// Account pool (账号池): a business-layer abstraction over the existing
// profile + proxy + cookie primitives.
//
// One account = one real-world identity on a platform (FB / Google / Amazon /
// TikTok ...). It binds the underlying resources the user actually operates:
//   profile_id  -> the fingerprint browser environment
//   proxy_id    -> the exit IP bound to it
//   cookies     -> the login state snapshot (checked on demand from the
//                  profile's cookie database)
//
// Persisted at $CONFIG/forxybrowser/accounts.json (vault-encrypted like
// proxies.json). Status drives the phase machine used for 养号:
//   new -> warming -> stable
//        \\-> risk / verification / banned (clicked back out by the user)
//
// Design mirrors scheduler.rs / proxy.rs: a process-global cache with
// write-through saves, trivial filesystem store, no locks beyond the store's.

use anyhow::Result;
use chrono::Utc;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::path::PathBuf;

use crate::store;

// ---- status machine ----

pub const STATUS_NEW: &str = "new";
pub const STATUS_WARMING: &str = "warming";
pub const STATUS_STABLE: &str = "stable";
pub const STATUS_RISK: &str = "risk";
pub const STATUS_VERIFICATION: &str = "verification";
pub const STATUS_BANNED: &str = "banned";

pub const ALL_STATUSES: [&str; 6] = [
    STATUS_NEW,
    STATUS_WARMING,
    STATUS_STABLE,
    STATUS_RISK,
    STATUS_VERIFICATION,
    STATUS_BANNED,
];

pub fn valid_status(s: &str) -> bool {
    ALL_STATUSES.contains(&s)
}

// ---- persisted model ----

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct AccountEntry {
    pub id: String,
    /// Platform slug: "facebook", "google", "amazon", "tiktok", "other" ...
    pub platform: String,
    /// The human identity: login email / handle / account name.
    pub account_name: String,
    /// Bound fingerprint profile, if registered from one.
    pub profile_id: Option<String>,
    /// Bound proxy id from proxies.json.
    pub proxy_id: Option<String>,
    /// Phase-machine status (see ALL_STATUSES).
    pub status: String,
    pub tags: Vec<String>,
    pub notes: String,
    /// "YYYY-MM-DD" registration date (optional, user-entered).
    pub registered_at: Option<String>,
    /// UTC RFC3339.
    pub created_at: String,
    /// UTC RFC3339.
    pub updated_at: String,
    /// Last cookie check outcome: "ok" | "empty" | null when never checked.
    pub cookie_status: Option<String>,
    /// UTC RFC3339 of the last cookie check.
    pub cookie_checked_at: Option<String>,
}

impl Default for AccountEntry {
    fn default() -> Self {
        let now = Utc::now().to_rfc3339();
        Self {
            id: uuid::Uuid::new_v4().simple().to_string(),
            platform: "other".into(),
            account_name: String::new(),
            profile_id: None,
            proxy_id: None,
            status: STATUS_NEW.into(),
            tags: Vec::new(),
            notes: String::new(),
            registered_at: None,
            created_at: now.clone(),
            updated_at: now,
            cookie_status: None,
            cookie_checked_at: None,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
pub struct AccountStore {
    pub accounts: Vec<AccountEntry>,
}

// ---- storage ----

pub fn path() -> Result<PathBuf> {
    Ok(store::config_root()?.join("accounts.json"))
}

fn load() -> Result<AccountStore> {
    let p = path()?;
    if !p.exists() {
        return Ok(AccountStore::default());
    }
    let body = crate::vault::read_text(&p)
        .or_else(|_| std::fs::read_to_string(&p))
        .unwrap_or_default();
    Ok(serde_json::from_str(&body).unwrap_or_default())
}

fn save(s: &AccountStore) -> Result<()> {
    let body = serde_json::to_string_pretty(s)?;
    crate::vault::write_text(&path()?, &body)?;
    Ok(())
}

/// Persist a single account (update or insert) and keep the list sorted so
/// the UI shows newest first.
fn upsert(entry: AccountEntry) -> Result<AccountEntry> {
    let mut st = load()?;
    if let Some(existing) = st.accounts.iter_mut().find(|a| a.id == entry.id) {
        *existing = entry.clone();
    } else {
        st.accounts.push(entry.clone());
    }
    st.accounts
        .sort_by(|a, b| b.created_at.cmp(&a.created_at));
    save(&st)?;
    Ok(entry)
}

// ---- public API ----

pub fn list() -> Result<Vec<AccountEntry>> {
    let mut st = load()?;
    st.accounts.sort_by(|a, b| b.created_at.cmp(&a.created_at));
    Ok(st.accounts)
}

pub fn get(id: &str) -> Result<Option<AccountEntry>> {
    Ok(load()?.accounts.into_iter().find(|a| a.id == id))
}

/// Create or update one account. Empty id = create with a fresh id.
pub fn save_entry(mut entry: AccountEntry) -> Result<AccountEntry> {
    if entry.id.is_empty() {
        entry.id = uuid::Uuid::new_v4().simple().to_string();
        entry.created_at = Utc::now().to_rfc3339();
    }
    if !valid_status(&entry.status) {
        entry.status = STATUS_NEW.into();
    }
    if entry.platform.trim().is_empty() {
        entry.platform = "other".into();
    }
    entry.updated_at = Utc::now().to_rfc3339();
    upsert(entry)
}

pub fn delete(id: &str) -> Result<()> {
    let mut st = load()?;
    st.accounts.retain(|a| a.id != id);
    save(&st)
}

/// Register an account straight from a profile: the account name defaults to
/// the profile name, and the profile's bound proxy is carried over, so the
/// user never has to re-type the mapping they already configured.
pub fn import_from_profile(profile_id: &str, platform: Option<&str>) -> Result<AccountEntry> {
    let profiles = crate::profile::list_all()?;
    let meta = profiles
        .into_iter()
        .find(|p| p.id == profile_id)
        .ok_or_else(|| anyhow::anyhow!("profile not found: {profile_id}"))?;
    let platform = platform
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or("other");
    let mut entry = AccountEntry {
        account_name: meta.name.clone(),
        profile_id: Some(meta.id),
        proxy_id: meta.proxy_id.clone(),
        platform: platform.into(),
        notes: meta.notes.clone(),
        ..Default::default()
    };
    // A freshly registered account starts life as a new account.
    entry = upsert(entry)?;
    // Snapshot the current cookie state immediately as a first signal.
    if entry.profile_id.is_some() {
        let _ = check_cookies(&entry.id);
    }
    Ok(entry)
}

pub fn update_status(id: &str, status: &str) -> Result<AccountEntry> {
    if !valid_status(status) {
        anyhow::bail!("invalid account status: {status} (one of {ALL_STATUSES:?})");
    }
    let mut st = load()?;
    let Some(entry) = st.accounts.iter_mut().find(|a| a.id == id) else {
        anyhow::bail!("account not found: {id}");
    };
    entry.status = status.into();
    entry.updated_at = Utc::now().to_rfc3339();
    let entry = entry.clone();
    save(&st)?;
    Ok(entry)
}

pub fn set_tags(id: &str, tags: Vec<String>) -> Result<AccountEntry> {
    let mut tags: Vec<String> = tags
        .into_iter()
        .map(|t| t.trim().to_string())
        .filter(|t| !t.is_empty())
        .collect();
    tags.sort();
    tags.dedup();
    let mut st = load()?;
    let Some(entry) = st.accounts.iter_mut().find(|a| a.id == id) else {
        anyhow::bail!("account not found: {id}");
    };
    entry.tags = tags;
    entry.updated_at = Utc::now().to_rfc3339();
    let entry = entry.clone();
    save(&st)?;
    Ok(entry)
}

/// Whether a cookie check should auto-flag the account: only healthy lifecycle
/// states (new / warming / stable) with an empty cookie set get promoted to
/// `verification` automatically, so the 养号 dashboard surfaces them. Explicit
/// risk / verification / banned states are left to manual triage.
fn should_auto_flag_cookie_expiry(status: &str, cookie_status: Option<&str>) -> bool {
    cookie_status == Some("empty")
        && matches!(status, STATUS_NEW | STATUS_WARMING | STATUS_STABLE)
}

/// Re-read the bound profile's cookie database and record how many cookies it
/// has. A healthy logged-in profile has a handful of domain cookies; zero is
/// a strong signal the session expired / was never created. This is a cheap
/// heuristic, not a live page check.
pub fn check_cookies(id: &str) -> Result<AccountEntry> {
    let mut st = load()?;
    let Some(entry) = st.accounts.iter_mut().find(|a| a.id == id) else {
        anyhow::bail!("account not found: {id}");
    };
    let now = Utc::now().to_rfc3339();
    let day = now.get(..10).unwrap_or(&now).to_string();
    entry.cookie_checked_at = Some(now);
    match &entry.profile_id {
        Some(pid) => {
            let count = crate::cookies::export(pid).map(|c| c.len()).unwrap_or(0);
            let empty = count == 0;
            entry.cookie_status = Some(if empty { "empty".to_string() } else { "ok".to_string() });
            if !empty {
                // healthy again (or never empty): leave the status alone so a
                // manual triage decision is not silently overwritten
            } else if should_auto_flag_cookie_expiry(&entry.status, entry.cookie_status.as_deref()) {
                // Account pool <-> schedule integration: an expired login on a
                // healthy-lifecycle account auto-advances it to `verification`
                // so the user is prompted to re-login before the next round.
                entry.status = STATUS_VERIFICATION.to_string();
                let marker = format!("[auto] cookies empty ({day})");
                if !entry.notes.contains("[auto] cookies empty") {
                    let mut n = entry.notes.trim().to_string();
                    if !n.is_empty() {
                        n.push('\n');
                    }
                    n.push_str(&marker);
                    entry.notes = n;
                }
            }
        }
        None => {
            entry.cookie_status = Some("no_profile".to_string());
        }
    }
    entry.updated_at = Utc::now().to_rfc3339();
    let out = entry.clone();
    save(&st)?;
    Ok(out)
}

/// Update every account matching an optional current status / platform filter.
/// Returns how many were changed.
pub fn batch_set_status(
    current_status: Option<&str>,
    platform: Option<&str>,
    new_status: &str,
) -> Result<usize> {
    if !valid_status(new_status) {
        anyhow::bail!("invalid account status: {new_status}");
    }
    let mut st = load()?;
    let mut changed = 0usize;
    for a in st.accounts.iter_mut() {
        if let Some(s) = current_status {
            if a.status != s {
                continue;
            }
        }
        if let Some(p) = platform {
            if !p.is_empty() && a.platform != p {
                continue;
            }
        }
        a.status = new_status.into();
        a.updated_at = Utc::now().to_rfc3339();
        changed += 1;
    }
    save(&st)?;
    Ok(changed)
}

/// Dashboard aggregates for the Accounts page: counts per status / platform.
pub fn stats() -> Result<Value> {
    let accounts = list()?;
    let mut by_status = serde_json::Map::new();
    let mut by_platform = serde_json::Map::new();
    let mut bound = 0usize;
    let mut with_cookies = 0usize;
    for a in &accounts {
        let sc = by_status.entry(a.status.clone()).or_insert_with(|| json!(0));
        *sc = json!(sc.as_u64().unwrap_or(0) + 1);
        let pc = by_platform
            .entry(a.platform.clone())
            .or_insert_with(|| json!(0));
        *pc = json!(pc.as_u64().unwrap_or(0) + 1);
        if a.profile_id.is_some() {
            bound += 1;
        }
        if a.cookie_status.as_deref() == Some("ok") {
            with_cookies += 1;
        }
    }
    Ok(json!({
        "total": accounts.len(),
        "bound_profiles": bound,
        "cookie_ok": with_cookies,
        "by_status": by_status,
        "by_platform": by_platform,
    }))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn auto_flag_only_fires_on_healthy_lifecycle_with_empty_cookies() {
        // healthy lifecycle + empty cookies -> flag
        assert!(should_auto_flag_cookie_expiry(STATUS_NEW, Some("empty")));
        assert!(should_auto_flag_cookie_expiry(STATUS_WARMING, Some("empty")));
        assert!(should_auto_flag_cookie_expiry(STATUS_STABLE, Some("empty")));
        // manual triage states are never overwritten
        assert!(!should_auto_flag_cookie_expiry(STATUS_RISK, Some("empty")));
        assert!(!should_auto_flag_cookie_expiry(STATUS_VERIFICATION, Some("empty")));
        assert!(!should_auto_flag_cookie_expiry(STATUS_BANNED, Some("empty")));
        // healthy cookies never trigger
        assert!(!should_auto_flag_cookie_expiry(STATUS_STABLE, Some("ok")));
        assert!(!should_auto_flag_cookie_expiry(STATUS_STABLE, None));
    }
}
