// API Key management: long-lived bearer keys with scoped permissions and
// optional project binding.
//
// Keys are stored as a SHA-256 hash (never plaintext) under
// `<config_root>/api_keys.json`. The full secret is returned exactly once at
// creation/rotation; each stored row keeps a short prefix for display only.
// The auth middleware in `api.rs` accepts either the master JWT (full access)
// or a valid API key (subject to its permission/project scope).

use crate::store;
use anyhow::Result;
use serde::{Deserialize, Serialize};
use std::fs;

pub const PERM_READ: &str = "read";
pub const PERM_WRITE: &str = "write";

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ApiKey {
    pub id: String,
    pub name: String,
    /// sha256("forxy-apikey:" + secret). Never shown to clients.
    pub key_hash: String,
    /// First 8 chars of the secret, for display ("fx_ab12...").
    pub key_prefix: String,
    /// ["read"] = read-only; ["read","write"] = full access.
    #[serde(default)]
    pub permissions: Vec<String>,
    /// Bound project id; Some => accepted calls are limited to profiles of
    /// this project. None => any project.
    #[serde(default)]
    pub project_id: Option<String>,
    /// Unix seconds after which the key stops working; None = never.
    #[serde(default)]
    pub expires_at: Option<u64>,
    /// Disabled keys are rejected without deleting their row.
    #[serde(default = "default_true")]
    pub enabled: bool,
    #[serde(default)]
    pub created_at: u64,
    #[serde(default)]
    pub last_used_at: Option<u64>,
}

/// Verified key payload injected into the request by the auth middleware.
#[derive(Debug, Clone)]
pub struct VerifiedKey {
    pub id: String,
    pub name: String,
    pub permissions: Vec<String>,
    pub project_id: Option<String>,
}

fn default_true() -> bool {
    true
}

fn now() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
}

pub fn hash_key(secret: &str) -> String {
    use sha2::{Digest, Sha256};
    let mut h = Sha256::new();
    h.update(b"forxy-apikey:");
    h.update(secret.as_bytes());
    format!("{:x}", h.finalize())
}

fn new_id() -> String {
    uuid::Uuid::new_v4().simple().to_string()
}

/// Random 48-char secret, `fx_` prefixed so it is recognisable in logs and
/// command lines without being confused with a JWT.
fn generate_secret() -> String {
    use getrandom::getrandom;
    const CHARS: &[u8] = b"ABCDEFGHJKLMNPQRSTUVWXYZabcdefghijkmnopqrstuvwxyz23456789";
    let mut buf = [0u8; 44];
    if getrandom(&mut buf).is_ok() {
        let chars: String = buf.iter().map(|b| CHARS[(*b as usize) % CHARS.len()] as char).collect();
        format!("fx_{chars}")
    } else {
        format!("fx_{}", uuid::Uuid::new_v4().simple())
    }
}

// ---- store ----

/// Serializes load→mutate→save on api_keys.json. Every API request's auth
/// middleware runs `verify` (a read-modify-write for last_used_at); without
/// the lock, a concurrent create/rotate/save based on a stale snapshot could
/// drop the new or rotated key row.
static KEYS_IO: std::sync::Mutex<()> = std::sync::Mutex::new(());

fn keys_io_lock() -> std::sync::MutexGuard<'static, ()> {
    KEYS_IO.lock().unwrap_or_else(|p| p.into_inner())
}

fn load_raw() -> Result<Vec<ApiKey>> {
    let path = store::api_keys_path()?;
    if !path.exists() {
        return Ok(Vec::new());
    }
    let body = fs::read_to_string(&path)?;
    store::parse_json_or_backup(&path, &body)
}

fn save_raw(keys: &[ApiKey]) -> Result<()> {
    let path = store::api_keys_path()?;
    let body = serde_json::to_string_pretty(keys)?;
    store::atomic_write(&path, body.as_bytes())
}

pub fn list() -> Result<Vec<ApiKey>> {
    load_raw()
}

pub fn get(id: &str) -> Result<Option<ApiKey>> {
    Ok(load_raw()?.into_iter().find(|k| k.id == id))
}

/// Shape accepted by `POST /api-keys` (and reused by the Settings panel).
#[derive(Debug, Clone, Default)]
pub struct CreateReq {
    pub name: String,
    /// raw permission tokens: "read" | "write" | "all" | "full".
    pub permissions: Vec<String>,
    pub project_id: Option<String>,
    /// Relative lifetime in seconds; None = never expires.
    pub expires_in_secs: Option<u64>,
}

fn normalize_perms(perms: &[String]) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    for p in perms {
        match p.trim() {
            "read" => out.push(PERM_READ.to_string()),
            "write" | "all" | "full" => out.push(PERM_WRITE.to_string()),
            _ => {}
        }
    }
    out.sort();
    out.dedup();
    // Empty permission list degrades to read-only (least privilege).
    if out.is_empty() {
        vec![PERM_READ.to_string()]
    } else {
        out
    }
}

/// Create a new key. Returns the stored row plus the one-time plaintext
/// secret; the plaintext is not persisted and cannot be recovered later.
pub fn create(req: CreateReq) -> Result<(ApiKey, String)> {
    let name = req.name.trim().to_string();
    if name.is_empty() {
        anyhow::bail!("name must not be empty");
    }
    let secret = generate_secret();
    let key = ApiKey {
        id: new_id(),
        name,
        key_hash: hash_key(&secret),
        key_prefix: secret.chars().take(8).collect(),
        permissions: normalize_perms(&req.permissions),
        project_id: req
            .project_id
            .map(|s| s.trim().to_string())
            .filter(|s| !s.is_empty()),
        expires_at: req.expires_in_secs.map(|s| now().saturating_add(s)),
        enabled: true,
        created_at: now(),
        last_used_at: None,
    };
    let _g = keys_io_lock();
    let mut keys = load_raw()?;
    keys.push(key.clone());
    save_raw(&keys)?;
    Ok((key, secret))
}

/// Rotate an existing key's secret; the row keeps id/name/scope.
pub fn rotate(id: &str) -> Result<(ApiKey, String)> {
    let _g = keys_io_lock();
    let mut keys = load_raw()?;
    let idx = keys
        .iter()
        .position(|k| k.id == id)
        .ok_or_else(|| anyhow::anyhow!("api key not found: {id}"))?;
    let secret = generate_secret();
    keys[idx].key_hash = hash_key(&secret);
    keys[idx].key_prefix = secret.chars().take(8).collect();
    keys[idx].last_used_at = None;
    // Rotation mints a fresh credential, so it also renews the key: an expiry
    // inherited from the old secret would otherwise make the new one unusable
    // the moment the rotation response is returned.
    keys[idx].expires_at = None;
    let key = keys[idx].clone();
    save_raw(&keys)?;
    Ok((key, secret))
}

/// Update mutable fields of a key. `None` keeps the current value.
pub fn update(
    id: &str,
    name: Option<String>,
    permissions: Option<Vec<String>>,
    project_id: Option<Option<String>>,
    expires_at: Option<Option<u64>>,
    enabled: Option<bool>,
) -> Result<ApiKey> {
    let _g = keys_io_lock();
    let mut keys = load_raw()?;
    let idx = keys
        .iter()
        .position(|k| k.id == id)
        .ok_or_else(|| anyhow::anyhow!("api key not found: {id}"))?;
    if let Some(name) = name {
        let name = name.trim();
        if name.is_empty() {
            anyhow::bail!("name must not be empty");
        }
        keys[idx].name = name.to_string();
    }
    if let Some(perms) = permissions {
        keys[idx].permissions = normalize_perms(&perms);
    }
    // `project_id: Some(None)` clears the binding; `None` leaves it untouched.
    if let Some(p) = project_id {
        keys[idx].project_id = p.map(|s| s.trim().to_string()).filter(|s| !s.is_empty());
    }
    if let Some(exp) = expires_at {
        keys[idx].expires_at = exp;
    }
    if let Some(en) = enabled {
        keys[idx].enabled = en;
    }
    let key = keys[idx].clone();
    save_raw(&keys)?;
    Ok(key)
}

pub fn delete(id: &str) -> Result<bool> {
    let _g = keys_io_lock();
    let mut keys = load_raw()?;
    let before = keys.len();
    keys.retain(|k| k.id != id);
    if keys.len() == before {
        return Ok(false);
    }
    save_raw(&keys)?;
    Ok(true)
}

/// Validate a bearer secret against the stored hashes; refreshes
/// `last_used_at` on success. Returns None for unknown/disabled/expired keys.
pub fn verify(secret: &str) -> Option<VerifiedKey> {
    let hash = hash_key(secret);
    // Lock spans load→mutate→save: this runs on every API request and would
    // otherwise race create/rotate (stale-snapshot save can drop rows).
    let _g = keys_io_lock();
    let mut keys = load_raw().ok()?;
    let idx = keys.iter().position(|k| k.key_hash == hash)?;
    if !keys[idx].enabled {
        return None;
    }
    if let Some(exp) = keys[idx].expires_at {
        if now() >= exp {
            return None;
        }
    }
    keys[idx].last_used_at = Some(now());
    let _ = save_raw(&keys);
    Some(VerifiedKey {
        id: keys[idx].id.clone(),
        name: keys[idx].name.clone(),
        permissions: keys[idx].permissions.clone(),
        project_id: keys[idx].project_id.clone(),
    })
}

/// Client-facing view: no key_hash, no secret.
pub fn public_view(k: &ApiKey) -> serde_json::Value {
    serde_json::json!({
        "id": k.id,
        "name": k.name,
        "key_prefix": k.key_prefix,
        "permissions": k.permissions,
        "project_id": k.project_id,
        "expires_at": k.expires_at,
        "enabled": k.enabled,
        "created_at": k.created_at,
        "last_used_at": k.last_used_at,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Point config_root() at a fresh temp dir for the duration of `f`.
    fn isolated_store(f: impl FnOnce()) {
        // `set_config_root_for_test` is process-global; share the store test
        // lock so this cannot race a `set_data_root` test (or another
        // config-root test) that is running in parallel.
        let _serial = store::DATA_ROOT_TEST_SERIAL.lock().unwrap_or_else(|p| p.into_inner());
        let dir = std::env::temp_dir().join(format!(
            "forxy-api-keys-{}",
            uuid::Uuid::new_v4().simple()
        ));
        std::fs::create_dir_all(&dir).unwrap();
        let _ = store::set_config_root_for_test(Some(dir.clone()));
        f();
        let _ = store::set_config_root_for_test(None);
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn hash_is_stable_and_one_way() {
        let a = hash_key("fx_abc");
        let b = hash_key("fx_abc");
        assert_eq!(a, b);
        assert_ne!(a, "fx_abc");
        assert_ne!(hash_key("fx_abd"), a);
    }

    #[test]
    fn create_verify_rotate_delete_roundtrip() {
        isolated_store(|| {
            let (key, secret) = create(CreateReq {
                name: "部署脚本".into(),
                permissions: vec!["read".into()],
                project_id: Some("proj-a".into()),
                expires_in_secs: Some(3600),
            })
            .unwrap();
            assert!(secret.starts_with("fx_"));
            assert_eq!(key.key_prefix, secret.chars().take(8).collect::<String>());

            // Correct secret verifies; enabled + not expired.
            let v = verify(&secret).expect("fresh key verifies");
            assert_eq!(v.id, key.id);
            assert_eq!(v.project_id.as_deref(), Some("proj-a"));
            assert!(v.permissions.contains(&PERM_READ.to_string()));

            // Wrong secret does not.
            assert!(verify("fx_wrong").is_none());
            assert!(verify(&format!("{secret}x")).is_none());

            // Disabled keys are rejected.
            update(&key.id, None, None, None, None, Some(false)).unwrap();
            assert!(verify(&secret).is_none());
            update(&key.id, None, None, None, None, Some(true)).unwrap();
            assert!(verify(&secret).is_some());

            // Expired keys are rejected.
            update(&key.id, None, None, None, Some(Some(now().saturating_sub(10))), None)
                .unwrap();
            assert!(verify(&secret).is_none());

            // Rotate invalidates the old secret.
            let (_, new_secret) = rotate(&key.id).unwrap();
            assert!(verify(&secret).is_none());
            assert!(verify(&new_secret).is_some());

            assert!(delete(&key.id).unwrap());
            assert!(!delete(&key.id).unwrap());
            assert!(verify(&new_secret).is_none());
        });
    }

    #[test]
    fn permission_normalization() {
        assert_eq!(normalize_perms(&[]), vec!["read".to_string()]);
        assert_eq!(
            normalize_perms(&["read".into(), "write".into()]),
            vec!["read".to_string(), "write".to_string()]
        );
        assert_eq!(normalize_perms(&["all".into()]), vec!["write".to_string()]);
        assert!(normalize_perms(&["write".into()]).contains(&PERM_WRITE.to_string()));
    }
}
