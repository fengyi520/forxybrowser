use crate::store;
use anyhow::{Context, Result};
use serde::{Deserialize, Serialize};
use std::fs;
use std::path::PathBuf;

/// Launcher-side view of a profile (wraps raw FingerprintConfig JSON).
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ProfileMeta {
    pub id: String,
    pub name: String,
    pub notes: String,
    pub proxy_id: Option<String>,
    /// Pinned browser engine (id from the Engines page); None = global default.
    #[serde(default)]
    pub engine_id: Option<String>,
    pub last_launched_at: Option<String>,
    pub created_at: Option<String>,
    pub pinned: bool,
    pub folder: String,
    /// Accumulated runtime across every launch; UI shows this plus the
    /// current-session uptime when the profile is running.
    #[serde(default)]
    pub total_runtime_ms: u64,
    /// Icon accent, `#rrggbb`. None = derived from the name, which is what the
    /// browser does on its own.
    #[serde(default)]
    pub color: Option<String>,
    /// Extension ids from the library, loaded at launch.
    #[serde(default)]
    pub extensions: Vec<String>,
    /// Short quick-start code; lets automation start a profile without its id.
    #[serde(default)]
    pub quick_code: Option<String>,
    /// Profile-level network environment: "direct" | "system" | "custom".
    /// None = follow the global Settings -> Network environment.
    #[serde(default)]
    pub network: Option<String>,
    /// Custom upstream endpoint, used when `network == "custom"`.
    #[serde(default)]
    pub network_proxy: Option<crate::settings::UpstreamProxy>,
    /// Profile-level data-saver (省流) mode; absent = off.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub save_data: Option<String>,
    /// Owning project id (projects/); None = standalone profile. Project
    /// membership drives the shared HTTP disk cache and, at creation, an
    /// optional bound fingerprint template.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub project_id: Option<String>,

}

/// On-disk `<profiles_dir>/<id>.json`: FingerprintConfig + `_meta` envelope.
#[derive(Debug, Clone, Serialize, Deserialize, Default)]
pub struct StoredProfile {
    #[serde(rename = "_meta", default)]
    pub meta: StoredMeta,
    /// Verbatim FingerprintConfig payload (round-trip, not parsed).
    #[serde(flatten)]
    pub config: serde_json::Map<String, serde_json::Value>,
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
pub struct StoredMeta {
    #[serde(default)]
    pub id: String,
    #[serde(default)]
    pub proxy_id: Option<String>,
    /// Pinned engine id (Engines page). None = follow the global default.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub engine_id: Option<String>,
    #[serde(default)]
    pub last_launched_at: Option<String>,
    /// "@<unix_secs>" creation marker.
    #[serde(default)]
    pub created_at: Option<String>,
    #[serde(default)]
    pub pinned: bool,
    /// Empty = unfiled (All tab).
    #[serde(default)]
    pub folder: String,
    /// Cumulative engine uptime in milliseconds; bumped by the Tracker
    /// when the child exits.  Persists across launcher restarts.
    #[serde(default)]
    pub total_runtime_ms: u64,
    /// Source library fingerprint id; MUST round-trip — drives the editor GPU select.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub gpu_preset_id: Option<String>,
    /// Inline proxy from temporary profile API; not in proxy store.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub inline_proxy: Option<crate::proxy::ProxyEntry>,
    /// Hidden from listings; auto-deleted on close.
    #[serde(default, skip_serializing_if = "is_false")]
    pub temporary: bool,
    /// Icon accent, `#rrggbb`; absent = derived from the name.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub color: Option<String>,
    /// Extension ids from the library.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub extensions: Vec<String>,
    /// Short quick-start code; lets automation start a profile without its id.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub quick_code: Option<String>,
    /// Profile-level network environment: "direct" | "system" | "custom";
    /// absent = follow the global Settings -> Network environment.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub network: Option<String>,
    /// Custom upstream endpoint, used when `network == "custom"`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub network_proxy: Option<crate::settings::UpstreamProxy>,
    /// Profile-level data-saver (省流) mode: "off" | "images" | "images_video"
    /// | "images_video_font". None = off.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub save_data: Option<String>,
    /// Owning project id (projects/); None = standalone profile.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub project_id: Option<String>,
}

fn is_false(b: &bool) -> bool {
    !*b
}

pub(crate) fn path_for(id: &str) -> Result<PathBuf> {
    if id.contains(['/', '\\', '.']) {
        anyhow::bail!("invalid profile id");
    }
    Ok(store::profiles_dir()?.join(format!("{id}.json")))
}

pub fn list_all() -> Result<Vec<ProfileMeta>> {
    let dir = store::profiles_dir()?;
    let mut out = Vec::new();
    for entry in fs::read_dir(&dir)? {
        let entry = entry?;
        if entry.path().extension().and_then(|s| s.to_str()) != Some("json") {
            continue;
        }
        let path = entry.path();
        let body = fs::read_to_string(&path)?;
        let Ok(mut stored): std::result::Result<StoredProfile, _> = serde_json::from_str(&body) else {
            continue;
        };
        // Hide ephemeral profiles.
        if stored.meta.temporary {
            continue;
        }
        // Backfill legacy profiles' created_at from file mtime, then persist.
        if stored.meta.created_at.is_none() {
            let mtime = entry
                .metadata()
                .ok()
                .and_then(|m| m.modified().ok())
                .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
                .map(|d| format!("@{}", d.as_secs()));
            if let Some(ts) = mtime {
                stored.meta.created_at = Some(ts);
                if let Ok(body) = serde_json::to_string_pretty(&stored) {
                    let _g = profile_io_lock();
                    let _ = store::atomic_write(&path, body.as_bytes());
                }
            }
        }
        let name = stored
            .config
            .get("name")
            .and_then(|v| v.as_str())
            .unwrap_or("(unnamed)")
            .to_string();
        let notes = stored
            .config
            .get("notes")
            .and_then(|v| v.as_str())
            .unwrap_or("")
            .to_string();
        out.push(ProfileMeta {
            id: stored.meta.id,
            name,
            notes,
            proxy_id: stored.meta.proxy_id,
            engine_id: stored.meta.engine_id,
            last_launched_at: stored.meta.last_launched_at,
            created_at: stored.meta.created_at,
            pinned: stored.meta.pinned,
            folder: stored.meta.folder,
            total_runtime_ms: stored.meta.total_runtime_ms,
            color: stored.meta.color,
            extensions: stored.meta.extensions,
            quick_code: stored.meta.quick_code,
            network: stored.meta.network,
            network_proxy: stored.meta.network_proxy,
            save_data: stored.meta.save_data,
            project_id: stored.meta.project_id,
        });
    }
    // Pinned first, then newest-first by created_at; name fallback for same-second ties.
    out.sort_by(|a, b| {
        match (a.pinned, b.pinned) {
            (true, false) => return std::cmp::Ordering::Less,
            (false, true) => return std::cmp::Ordering::Greater,
            _ => {}
        }
        match (&b.created_at, &a.created_at) {
            (Some(bv), Some(av)) => bv.cmp(av),
            (Some(_), None) => std::cmp::Ordering::Less,
            (None, Some(_)) => std::cmp::Ordering::Greater,
            (None, None) => a.name.cmp(&b.name),
        }
    });
    Ok(out)
}

/// Delete leftover temporary profiles after a crash; returns count.
pub fn purge_temporary() -> Result<usize> {
    let dir = store::profiles_dir()?;
    let mut n = 0;
    for entry in fs::read_dir(&dir)? {
        let entry = entry?;
        if entry.path().extension().and_then(|s| s.to_str()) != Some("json") {
            continue;
        }
        let Ok(body) = fs::read_to_string(entry.path()) else { continue; };
        let Ok(stored): std::result::Result<StoredProfile, _> = serde_json::from_str(&body) else {
            continue;
        };
        if stored.meta.temporary && !stored.meta.id.is_empty() {
            let _ = delete(&stored.meta.id);
            n += 1;
        }
    }
    Ok(n)
}

/// Serializes read-modify-write sequences on profile JSON files. Every save
/// merges owned fields (created_at, pinned, runtime counter, …) from the
/// stored copy, so two concurrent RMW sequences — e.g. an engine-exit
/// `add_runtime` racing a UI edit save — can drop one side's changes. One
/// global lock is sufficient: these are rare, short, local-file operations.
/// `save_raw` takes it internally; `save_raw_locked` is for callers that
/// already hold it (std Mutex is not reentrant).
static PROFILE_IO: std::sync::Mutex<()> = std::sync::Mutex::new(());

pub fn profile_io_lock() -> std::sync::MutexGuard<'static, ()> {
    PROFILE_IO.lock().unwrap_or_else(|p| p.into_inner())
}

pub fn load_raw(id: &str) -> Result<StoredProfile> {
    let path = path_for(id)?;
    let body = fs::read_to_string(&path).with_context(|| format!("read {}", path.display()))?;
    let stored: StoredProfile = serde_json::from_str(&body)?;
    Ok(stored)
}

/// Deterministic non-zero 32-bit seed from the profile id + noise slot (FNV-1a).
/// Same id + slot always yields the same seed (stable fingerprint across
/// launches/edits); different ids yield different seeds (unique per profile).
fn derive_noise_seed(id: &str, slot: &str) -> u32 {
    let s = format!("{id}::{slot}");
    let mut h: u32 = 2166136261;
    for b in s.bytes() {
        h ^= b as u32;
        h = h.wrapping_mul(16777619);
    }
    // 0 is the "derive automatically" sentinel — never hand it back as a value.
    if h == 0 {
        1
    } else {
        h
    }
}

/// Replace every auto-sentinel noise seed (`seed == 0` or absent) with a
/// stable per-profile value derived from the final profile id.  The UI can't
/// know the id at create time, so it sends `seed: 0` for every vector; without
/// this every freshly-created profile would otherwise share one placeholder
/// seed and produce an identical canvas/audio/WebGL fingerprint.
fn fill_noise_seeds(config: &mut serde_json::Map<String, serde_json::Value>, id: &str) {
    let Some(noise) = config.get_mut("noise").and_then(|n| n.as_object_mut()) else {
        return;
    };
    for (slot, block) in noise.iter_mut() {
        let Some(obj) = block.as_object_mut() else {
            continue;
        };
        let needs = obj
            .get("seed")
            .and_then(|v| v.as_u64())
            .map(|n| n == 0)
            .unwrap_or(true);
        if needs {
            obj.insert("seed".into(), serde_json::Value::from(derive_noise_seed(id, slot)));
        }
    }
}

/// Reset every noise seed back to the auto sentinel so the next `save_raw`
/// re-derives them from a fresh id.  Used when cloning so the copy doesn't
/// inherit the source's canvas/audio/WebGL fingerprint.
pub(crate) fn clear_noise_seeds(config: &mut serde_json::Map<String, serde_json::Value>) {
    let Some(noise) = config.get_mut("noise").and_then(|n| n.as_object_mut()) else {
        return;
    };
    for (_, block) in noise.iter_mut() {
        if let Some(obj) = block.as_object_mut() {
            obj.insert("seed".into(), serde_json::Value::from(0u32));
        }
    }
}

pub fn save_raw(stored: &mut StoredProfile) -> Result<()> {
    let _g = profile_io_lock();
    save_raw_locked(stored)
}

/// Merge + persist; caller must hold `profile_io_lock()`.
fn save_raw_locked(stored: &mut StoredProfile) -> Result<()> {
    let is_new = stored.meta.id.is_empty();
    if is_new {
        stored.meta.id = uuid::Uuid::new_v4().to_string();
    }
    // Carry created_at/pinned/folder/last_launched_at through edits.
    // pinned and folder are owned by set_pin/set_folder respectively.
    if !is_new {
        if let Ok(existing) = load_raw(&stored.meta.id) {
            if stored.meta.created_at.is_none() {
                stored.meta.created_at = existing.meta.created_at;
            }
            stored.meta.pinned = existing.meta.pinned;
            if stored.meta.folder.is_empty() {
                stored.meta.folder = existing.meta.folder;
            }
            if stored.meta.last_launched_at.is_none() {
                stored.meta.last_launched_at = existing.meta.last_launched_at;
            }
            // total_runtime_ms is owned by the Tracker — every save (edit /
            // proxy bind / folder move) carries the existing counter through.
            if stored.meta.total_runtime_ms == 0 {
                stored.meta.total_runtime_ms = existing.meta.total_runtime_ms;
            }
            // quick_code is owned by the launcher (the UI never sends it), so
            // edits carry the stored one through instead of minting a new code.
            if stored.meta.quick_code.is_none() {
                stored.meta.quick_code = existing.meta.quick_code;
            }
        }
    }
    if stored.meta.created_at.is_none() {
        stored.meta.created_at = Some(chrono_now_iso());
    }
    // Mint a unique short code for brand-new profiles (and any legacy ones that
    // predate quick codes) so automation can always target them by code.
    if stored.meta.quick_code.is_none() {
        stored.meta.quick_code = Some(make_quick_code());
    }
    // The id is now final (freshly minted for new profiles, carried through for
    // edits) — derive per-profile noise seeds from it so each profile gets a
    // unique-but-stable fingerprint instead of sharing the UI's placeholder.
    fill_noise_seeds(&mut stored.config, &stored.meta.id);
    let path = path_for(&stored.meta.id)?;
    let body = serde_json::to_string_pretty(stored)?;
    // Atomic replace: a crash mid-write must not leave a truncated profile
    // (which list_all would then silently skip — data loss by invisibility).
    store::atomic_write(&path, body.as_bytes())?;
    Ok(())
}

pub fn delete(id: &str) -> Result<()> {
    let path = path_for(id)?;
    if path.exists() {
        fs::remove_file(path)?;
    }
    // Also wipe per-profile user-data-dir.
    let udd = store::user_data_root()?.join(id);
    if udd.exists() {
        let _ = fs::remove_dir_all(udd);
    }
    Ok(())
}

/// Add `ms` to the persisted total_runtime_ms counter.  Called by the
/// process Tracker when the engine exits — totals survive launcher restarts.
pub fn add_runtime(id: &str, ms: u64) -> Result<()> {
    // The lock spans load→mutate→save: without it a concurrent UI edit's
    // save_raw could resurrect a stale counter (the merge only carries the
    // field through when the incoming value is 0).
    let _g = profile_io_lock();
    let mut p = load_raw(id)?;
    p.meta.total_runtime_ms = p.meta.total_runtime_ms.saturating_add(ms);
    save_raw_locked(&mut p)?;
    Ok(())
}

/// Bind (or clear) the profile's proxy.
///
/// Takes the IO lock itself and writes through `save_raw_locked`. Callers must
/// NOT hold `profile_io_lock()` when calling this — it is a non-reentrant
/// mutex, so composing it with `save_raw` would deadlock the thread. Pool
/// assignment goes through here for exactly that reason.
pub fn set_proxy_id(id: &str, proxy_id: Option<&str>) -> Result<()> {
    let _g = profile_io_lock();
    let mut p = load_raw(id)?;
    p.meta.proxy_id = proxy_id.map(|s| s.to_string());
    save_raw_locked(&mut p)
}

/// Touch last_launched_at; optionally switch bound proxy.
pub fn touch_launched(id: &str, proxy_id: Option<String>) -> Result<()> {
    let _g = profile_io_lock();
    let mut p = load_raw(id)?;
    p.meta.last_launched_at = Some(chrono_now_iso());
    if proxy_id.is_some() {
        p.meta.proxy_id = proxy_id;
    }
    save_raw_locked(&mut p)?;
    Ok(())
}

pub fn clone_profile(id: &str) -> Result<ProfileMeta> {
    let mut src = load_raw(id)?;
    let new_id = uuid::Uuid::new_v4().to_string();
    let old_name = src
        .config
        .get("name")
        .and_then(|v| v.as_str())
        .unwrap_or("profile")
        .to_string();
    src.meta.id = new_id.clone();
    src.meta.last_launched_at = None;
    src.meta.created_at = None;
    src.meta.pinned = false;
    // The copy gets its own quick code — save_raw mints one.
    src.meta.quick_code = None;
    src.config
        .insert("name".into(), serde_json::Value::String(format!("{old_name} (copy)")));
    // Re-randomize CPU/RAM/platform_version so the copy doesn't collide on those axes.
    crate::randomize_platform_version(&mut src.config);
    crate::randomize_hardware(&mut src.config);
    // Same reasoning for the fingerprint noise: drop the source's seeds so
    // save_raw re-derives fresh ones from new_id, giving the copy its own
    // canvas/audio/WebGL fingerprint instead of a clone of the original's.
    clear_noise_seeds(&mut src.config);
    save_raw(&mut src)?;
    Ok(ProfileMeta {
        id: src.meta.id,
        name: format!("{old_name} (copy)"),
        notes: src
            .config
            .get("notes")
            .and_then(|v| v.as_str())
            .unwrap_or("")
            .to_string(),
        proxy_id: src.meta.proxy_id,
        engine_id: src.meta.engine_id,
        last_launched_at: None,
        created_at: src.meta.created_at,
        pinned: false,
        folder: src.meta.folder,
        total_runtime_ms: 0,
        color: src.meta.color,
        extensions: src.meta.extensions,
        quick_code: src.meta.quick_code,
        network: src.meta.network,
        network_proxy: src.meta.network_proxy,
        save_data: src.meta.save_data,
        project_id: src.meta.project_id,
    })
}

/// Flip pin flag.
pub fn set_pin(id: &str, pinned: bool) -> Result<()> {
    let _g = profile_io_lock();
    let mut p = load_raw(id)?;
    p.meta.pinned = pinned;
    let path = path_for(&p.meta.id)?;
    let body = serde_json::to_string_pretty(&p)?;
    store::atomic_write(&path, body.as_bytes())?;
    Ok(())
}

/// Assign folder tag (empty string clears).
pub fn set_folder(id: &str, folder: &str) -> Result<()> {
    let _g = profile_io_lock();
    let mut p = load_raw(id)?;
    p.meta.folder = folder.trim().to_string();
    let path = path_for(&p.meta.id)?;
    let body = serde_json::to_string_pretty(&p)?;
    store::atomic_write(&path, body.as_bytes())?;
    Ok(())
}

/// Assign (or clear, with None) the owning project of a profile.
pub fn set_project(id: &str, project_id: Option<&str>) -> Result<()> {
    let _g = profile_io_lock();
    let mut p = load_raw(id)?;
    p.meta.project_id = project_id
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty());
    let path = path_for(&p.meta.id)?;
    let body = serde_json::to_string_pretty(&p)?;
    store::atomic_write(&path, body.as_bytes())?;
    Ok(())
}

/// Detach every profile that belongs to `project_id`; returns how many were
/// re-tagged. Called when a project is deleted so no profile resurrects a
/// dead project id through a later edit.
pub fn clear_project(project_id: &str) -> Result<usize> {
    let dir = store::profiles_dir()?;
    let _g = profile_io_lock();
    let mut n = 0;
    for entry in fs::read_dir(&dir)? {
        let entry = entry?;
        if entry.path().extension().and_then(|s| s.to_str()) != Some("json") {
            continue;
        }
        let Ok(body) = fs::read_to_string(entry.path()) else { continue };
        let Ok(mut stored): std::result::Result<StoredProfile, _> = serde_json::from_str(&body)
        else {
            continue;
        };
        if stored.meta.project_id.as_deref() == Some(project_id) {
            stored.meta.project_id = None;
            if let Ok(out) = serde_json::to_string_pretty(&stored) {
                let _ = store::atomic_write(&entry.path(), out.as_bytes());
                n += 1;
            }
        }
    }
    Ok(n)
}

/// Non-temporary persisted profiles that belong to a project.
pub fn count_in_project(project_id: &str) -> usize {
    let Ok(dir) = store::profiles_dir() else { return 0 };
    let Ok(rd) = fs::read_dir(dir) else { return 0 };
    rd.flatten()
        .filter(|e| e.path().extension().and_then(|s| s.to_str()) == Some("json"))
        .filter_map(|e| fs::read_to_string(e.path()).ok())
        .filter_map(|body| serde_json::from_str::<StoredProfile>(&body).ok())
        .filter(|s| !s.meta.temporary && s.meta.project_id.as_deref() == Some(project_id))
        .count()
}

/// Retag profiles from folder `old` to `new`; returns count.
pub fn rename_folder(old: &str, new: &str) -> Result<usize> {
    let dir = store::profiles_dir()?;
    let new = new.trim();
    let _g = profile_io_lock();
    let mut n = 0;
    for entry in fs::read_dir(&dir)? {
        let entry = entry?;
        if entry.path().extension().and_then(|s| s.to_str()) != Some("json") {
            continue;
        }
        let Ok(body) = fs::read_to_string(entry.path()) else { continue; };
        let Ok(mut stored): std::result::Result<StoredProfile, _> = serde_json::from_str(&body)
        else {
            continue;
        };
        if stored.meta.folder == old {
            stored.meta.folder = new.to_string();
            if let Ok(out) = serde_json::to_string_pretty(&stored) {
                let _ = store::atomic_write(&entry.path(), out.as_bytes());
            }
            n += 1;
        }
    }
    Ok(n)
}

/// Delete folder; `delete_profiles` true removes, false unfiles. Returns count.
pub fn delete_folder(name: &str, delete_profiles: bool) -> Result<usize> {
    let dir = store::profiles_dir()?;
    let _g = profile_io_lock();
    let mut n = 0;
    for entry in fs::read_dir(&dir)? {
        let entry = entry?;
        if entry.path().extension().and_then(|s| s.to_str()) != Some("json") {
            continue;
        }
        let Ok(body) = fs::read_to_string(entry.path()) else { continue; };
        let Ok(mut stored): std::result::Result<StoredProfile, _> = serde_json::from_str(&body)
        else {
            continue;
        };
        if stored.meta.folder == name {
            if delete_profiles {
                // Through the trash, like every other delete — a folder wiped
                // by mistake is exactly the case the week is there for.
                if crate::trash::move_to_trash(&stored.meta.id).is_err() {
                    let _ = delete(&stored.meta.id);
                }
            } else {
                stored.meta.folder = String::new();
                if let Ok(out) = serde_json::to_string_pretty(&stored) {
                    let _ = store::atomic_write(&entry.path(), out.as_bytes());
                }
            }
            n += 1;
        }
    }
    Ok(n)
}

/// Per-profile user-data-dir; created on first call.
pub fn user_data_dir(id: &str) -> Result<PathBuf> {
    if id.contains(['/', '\\', '.']) {
        anyhow::bail!("invalid profile id");
    }
    let p = store::user_data_root()?.join(id);
    std::fs::create_dir_all(&p)?;
    Ok(p)
}

/// 6-char unambiguous quick code (drops 0/O/1/I/l). Retries on collision so a
/// brand-new profile never steals an existing profile's code.
fn make_quick_code() -> String {
    const ALPHABET: &[u8] = b"23456789ABCDEFGHJKMNPQRSTUVWXYZabcdefghjkmnpqrstuvwxyz";
    let used = used_quick_codes();
    loop {
        let mut code = String::with_capacity(6);
        for _ in 0..6 {
            let mut byte = [0u8; 1];
            if getrandom::getrandom(&mut byte).is_ok() {
                code.push(ALPHABET[(byte[0] as usize) % ALPHABET.len()] as char);
            } else {
                // Extremely unlikely; fall back to a deterministic character so
                // the generator still terminates.
                code.push(ALPHABET[(used.len() + code.len()) % ALPHABET.len()] as char);
            }
        }
        if !used.contains(&code) {
            return code;
        }
    }
}

/// Every quick code currently persisted across all profiles.
fn used_quick_codes() -> std::collections::HashSet<String> {
    let mut used = std::collections::HashSet::new();
    let Ok(dir) = store::profiles_dir() else { return used; };
    let Ok(rd) = fs::read_dir(dir) else { return used; };
    for entry in rd.flatten() {
        let Ok(body) = fs::read_to_string(entry.path()) else { continue; };
        let Ok(stored): std::result::Result<StoredProfile, _> = serde_json::from_str(&body) else {
            continue;
        };
        if let Some(code) = stored.meta.quick_code {
            used.insert(code);
        }
    }
    used
}

fn chrono_now_iso() -> String {
    use std::time::{SystemTime, UNIX_EPOCH};
    let s = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0);
    format!("@{s}")
}
