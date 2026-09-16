// Project (项目) — a user-visible container that groups related registration /
// account-warming work with a shared on-disk HTTP cache.
//
// A project owns:
//   - an optional fingerprint template (platform + version + timezone combo);
//     bound => every profile created under the project starts from that
//     template; unbound => each profile keeps a fresh random fingerprint.
//   - a project-level data-saver (省流) default applied to new profiles.
//   - a shared HTTP disk cache under <data_root>/projects/<id>/http-cache.
//     Profiles under the project point --disk-cache-dir there, so
//     account-agnostic public CDN assets (e.g. chatgpt.com/cdn/assets JS/CSS)
//     are downloaded once per shard and reused across profile/batch runs
//     instead of being re-fetched every time a temporary profile is created.
//
// Concurrency: each project splits its cache budget into `max_concurrency`
// shards and an active shard is picked per running profile (preferring a free
// shard), so concurrent profiles in one project rarely contend on the same
// directory. The effective shard count and per-shard size adapt live to the
// current concurrency: every launch recomputes geometry from the number of
// profiles of that project that are running right now, so raising/lowering
// concurrency changes cache geometry for subsequent launches. Deleting a
// project deletes its cache together with it.

use crate::store;
use anyhow::Result;
use chrono::Utc;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::collections::HashMap;
use std::collections::HashSet;
use std::fs;
use std::path::PathBuf;
use std::sync::{Mutex, OnceLock};

pub const DEFAULT_MAX_CONCURRENCY: u32 = 8;
pub const DEFAULT_CACHE_BUDGET_MB: u32 = 1024;
/// Auto-created projects (API/Agent with project_id/project_name) live this
/// long without any use (profile created / bound / launched) before the
/// periodic sweep removes them together with their cache.
pub const DEFAULT_TTL_SECONDS: u64 = 1800;
/// Floor so a tiny budget still leaves Chromium a usable cache.
const MIN_SHARD_BYTES: u64 = 16 * 1024 * 1024;

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct Project {
    pub id: String,
    pub name: String,
    pub notes: String,
    /// Bound fingerprint template id (fingerprint_templates/). None = unbound
    /// (every profile keeps its own random fingerprint).
    pub fingerprint_template_id: Option<String>,
    /// Project-level data-saver default: "off" | "images" | "images_video"
    /// | "images_video_font". Applied to new profiles that don't set their own.
    pub save_data: Option<String>,
    /// Planned max concurrency; the effective shard count adapts live.
    pub max_concurrency: u32,
    /// Total cache budget in MB, split across effective shards.
    pub cache_budget_mb: u32,
    /// Optional auto-delete TTL in seconds since the last use (touch).
    /// None/0 = keep forever (manual, long-lived projects). API/Agent
    /// auto-created projects default to DEFAULT_TTL_SECONDS; every reference
    /// (create profile / bind / launch) refreshes `last_touched_at`, and
    /// `sweep_expired` removes a project that idles past its TTL.
    #[serde(default)]
    pub ttl_seconds: Option<u64>,
    /// Last time this project was used. UTC RFC3339. Refreshed on every touch.
    #[serde(default = "default_touched")]
    pub last_touched_at: String,
    /// UTC RFC3339.
    pub created_at: String,
    pub updated_at: String,
}

impl Default for Project {
    fn default() -> Self {
        Self {
            id: uuid::Uuid::new_v4().simple().to_string(),
            name: String::new(),
            notes: String::new(),
            fingerprint_template_id: None,
            save_data: None,
            max_concurrency: DEFAULT_MAX_CONCURRENCY,
            cache_budget_mb: DEFAULT_CACHE_BUDGET_MB,
            ttl_seconds: None,
            last_touched_at: Utc::now().to_rfc3339(),
            created_at: Utc::now().to_rfc3339(),
            updated_at: Utc::now().to_rfc3339(),
        }
    }
}

fn safe_id(id: &str) -> Result<String> {
    if id.is_empty() || id.contains(['/', '\\']) || id.contains("..") {
        anyhow::bail!("invalid project id");
    }
    Ok(id.to_string())
}

/// serde fallback for project files that predate `last_touched_at`.
fn default_touched() -> String {
    Utc::now().to_rfc3339()
}

/// Map a caller TTL: 0 => permanent, positive => seconds, None => default TTL
/// (only used when auto-creating).
fn ttl_from(ttl_seconds: Option<u64>) -> Option<u64> {
    Some(ttl_seconds.unwrap_or(DEFAULT_TTL_SECONDS)).filter(|t| *t > 0)
}

/// Keep auto-created names unique so two batches never silently share one
/// cache (account isolation). Appends a short numeric suffix on a collision.
fn unique_name(name: &str) -> String {
    let exists = |n: &str| -> bool {
        list().map(|ps| ps.iter().any(|p| p.name == n)).unwrap_or(false)
    };
    if !exists(name) {
        return name.to_string();
    }
    for i in 1u32.. {
        let candidate = format!("{name}-{i}");
        if !exists(&candidate) {
            return candidate;
        }
    }
    unreachable!()
}

/// Root of every project, following the movable data root.
///
/// Metadata (`<id>.json`) and cache (`<id>/http-cache`) MUST resolve through
/// the same root: they are two halves of one project, and the migration that
/// relocates the data root moves this directory as a unit. Reading metadata
/// from `config_root()` while writing the cache under `data_root()` used to
/// strand the cache behind after a relocation, which made the UI report 0 B
/// for a project whose cache was still sitting on the old drive.
fn projects_root() -> Result<PathBuf> {
    Ok(store::data_root()?.join("projects"))
}

fn config_path(id: &str) -> Result<PathBuf> {
    let id = safe_id(id)?;
    Ok(projects_root()?.join(format!("{id}.json")))
}

/// Shared HTTP cache root for a project (follows the movable data root).
fn cache_root(id: &str) -> Result<PathBuf> {
    let id = safe_id(id)?;
    Ok(projects_root()?.join(id).join("http-cache"))
}

// ---- CRUD ----

pub fn list() -> Result<Vec<Project>> {
    let dir = projects_root()?;
    if !dir.exists() {
        return Ok(Vec::new());
    }
    let mut out = Vec::new();
    for entry in fs::read_dir(&dir)? {
        let entry = entry?;
        if entry.path().extension().and_then(|s| s.to_str()) != Some("json") {
            continue;
        }
        if let Ok(body) = fs::read_to_string(entry.path()) {
            if let Ok(p) = serde_json::from_str::<Project>(&body) {
                out.push(p);
            }
        }
    }
    out.sort_by(|a, b| b.created_at.cmp(&a.created_at));
    Ok(out)
}

pub fn get(id: &str) -> Result<Option<Project>> {
    let p = config_path(id)?;
    if !p.exists() {
        return Ok(None);
    }
    let body = fs::read_to_string(&p)?;
    Ok(serde_json::from_str(&body).ok())
}

pub fn save_entry(mut p: Project) -> Result<Project> {
    if p.id.is_empty() {
        p.id = uuid::Uuid::new_v4().simple().to_string();
        p.created_at = Utc::now().to_rfc3339();
    } else {
        // Preserve the original creation time on edits.
        if let Ok(Some(existing)) = get(&p.id) {
            p.created_at = existing.created_at;
        }
    }
    if p.name.trim().is_empty() {
        anyhow::bail!("project name is required");
    }
    p.max_concurrency = p.max_concurrency.clamp(1, 64);
    p.cache_budget_mb = p.cache_budget_mb.clamp(32, 4096);
    p.updated_at = Utc::now().to_rfc3339();
    let path = config_path(&p.id)?;
    crate::store::atomic_write(&path, serde_json::to_string_pretty(&p)?.as_bytes())?;
    Ok(p)
}

/// Mark a project as used right now (TTL renewal). Called whenever a profile
/// is created under / bound to / launched from the project, so an active
/// batch keeps the project alive.
pub fn touch(id: &str) -> Result<()> {
    if let Some(mut p) = get(id)? {
        p.last_touched_at = Utc::now().to_rfc3339();
        save_entry(p)?;
    }
    Ok(())
}

/// Resolve which project a profile should join, auto-creating when needed.
///
/// - `project_id` present  -> return it; create the project when it does not
///   exist yet (idempotent: re-using the same id later extends its TTL).
/// - `project_id` absent but `project_name` present -> create a NEW project
///   with that name (a numeric suffix de-dupes an existing same-name project),
///   so each auto batch gets its own isolated cache.
/// - both absent -> Ok((None, false)) (standalone profile).
///
/// Returns (resolved project id, created). Joining an existing project renews
/// its `last_touched_at`; an explicit `ttl_seconds` (0 = permanent) overrides
/// the stored lifetime, otherwise auto-created projects use DEFAULT_TTL_SECONDS.
pub fn resolve(
    project_id: Option<&str>,
    project_name: Option<&str>,
    ttl_seconds: Option<u64>,
) -> Result<(Option<String>, bool)> {
    if let Some(pid) = project_id.map(str::trim).filter(|s| !s.is_empty()) {
        let id = safe_id(pid)?;
        if let Some(mut p) = get(&id)? {
            if let Some(ttl) = ttl_seconds {
                p.ttl_seconds = if ttl == 0 { None } else { Some(ttl) };
            }
            p.last_touched_at = Utc::now().to_rfc3339();
            save_entry(p)?;
            return Ok((Some(id), false));
        }
        // Unknown id -> auto-create under that id (a stable anchor for
        // renewal: sending the same project_id again keeps the same project).
        let mut p = Project::default();
        p.id = id.clone();
        p.name = id.clone();
        p.ttl_seconds = ttl_from(ttl_seconds);
        save_entry(p)?;
        return Ok((Some(id), true));
    }
    if let Some(name) = project_name.map(str::trim).filter(|s| !s.is_empty()) {
        let mut p = Project::default();
        p.name = unique_name(name);
        p.ttl_seconds = ttl_from(ttl_seconds);
        let saved = save_entry(p)?;
        return Ok((Some(saved.id), true));
    }
    Ok((None, false))
}

/// Delete a project together with its shared cache. Refused while any profile
/// of this project is running (its engine holds the cache files open on
/// Windows and the directory cannot be removed).
pub fn delete(id: &str) -> Result<()> {
    let id = safe_id(id)?;
    if let Some(running) = running_profile_in_project(&id) {
        anyhow::bail!("project has a running profile ({running}); close it first");
    }
    // Detach every profile so edits/restores never resurrect a dead project id.
    let _ = crate::profile::clear_project(&id);
    // Cache first (the bulk), config json last so a failed delete never leaves
    // an orphan project without its cache flag.
    let root = projects_root()?.join(&id);
    if root.exists() {
        fs::remove_dir_all(&root)?;
    }
    drop_active(&id);
    invalidate_cache_bytes(&id);
    let cfg = config_path(&id)?;
    if cfg.exists() {
        fs::remove_file(cfg)?;
    }
    Ok(())
}

/// Delete auto projects whose TTL expired with no activity and no running
/// profile. Returns the removed project ids. Called periodically from the
/// launcher; a project that is still running is left for the next sweep.
pub fn sweep_expired() -> Result<Vec<String>> {
    let now = Utc::now();
    let mut removed = Vec::new();
    for p in list()? {
        let Some(ttl) = p.ttl_seconds.filter(|t| *t > 0) else {
            continue;
        };
        if running_count(&p.id) > 0 {
            continue;
        }
        let touched = chrono::DateTime::parse_from_rfc3339(&p.last_touched_at)
            .map(|dt| dt.with_timezone(&chrono::Utc))
            .unwrap_or(now);
        let idle_secs = (now - touched).num_seconds();
        if idle_secs >= ttl as i64 {
            match delete(&p.id) {
                Ok(()) => removed.push(p.id),
                Err(e) => eprintln!("[launcher] project TTL sweep: skip {}: {e}", p.id),
            }
        }
    }
    Ok(removed)
}

/// Ids of profiles that are running right now and belong to `project_id`.
pub fn running_profile_ids(project_id: &str) -> Vec<String> {
    let running: HashSet<String> = crate::process::Tracker::shared()
        .running()
        .into_iter()
        .map(|r| r.profile_id)
        .collect();
    running
        .into_iter()
        .filter(|pid| {
            crate::profile::load_raw(pid)
                .map(|s| s.meta.project_id.as_deref() == Some(project_id))
                .unwrap_or(false)
        })
        .collect()
}

/// First running profile id that belongs to `project_id`, if any.
fn running_profile_in_project(project_id: &str) -> Option<String> {
    running_profile_ids(project_id).into_iter().next()
}

/// How many profiles of `project_id` are running right now.
pub fn running_count(project_id: &str) -> usize {
    running_profile_ids(project_id).len()
}

/// Non-temporary persisted profiles that belong to a project.
pub fn profile_count(project_id: &str) -> usize {
    crate::profile::count_in_project(project_id)
}

/// Effective shared-cache shard count right now:
/// min(active profiles, max_concurrency), at least 1. This is what pick_shard
/// uses for live geometry; the UI shows it so the capacity/片数 adapts to the
/// actual concurrency.
pub fn effective_shards(project_id: &str) -> u32 {
    let max_c = get(project_id)
        .ok()
        .flatten()
        .map(|p| p.max_concurrency)
        .unwrap_or(DEFAULT_MAX_CONCURRENCY)
        .clamp(1, 64);
    (running_count(project_id) as u32).clamp(1, max_c)
}

/// Compact JSON list for UI/API callers.
pub fn summary_list() -> Result<Vec<Value>> {
    Ok(list()?
        .into_iter()
        .map(|p| {
            json!({
                "id": p.id,
                "name": p.name,
                "notes": p.notes,
                "fingerprint_template_id": p.fingerprint_template_id,
                "save_data": p.save_data,
                "max_concurrency": p.max_concurrency,
                "cache_budget_mb": p.cache_budget_mb,
                "ttl_seconds": p.ttl_seconds,
                "last_touched_at": p.last_touched_at,
                "created_at": p.created_at,
                "updated_at": p.updated_at,
            })
        })
        .collect())
}

// ---- Live shared-cache geometry ----

/// In-memory shard assignments: project_id -> (profile_id -> shard).
/// GC'd against the process Tracker on every pick, so no explicit release.
static ACTIVE: OnceLock<Mutex<HashMap<String, HashMap<String, u32>>>> = OnceLock::new();

fn active_map() -> &'static Mutex<HashMap<String, HashMap<String, u32>>> {
    ACTIVE.get_or_init(|| Mutex::new(HashMap::new()))
}

fn drop_active(project_id: &str) {
    if let Ok(mut m) = active_map().lock() {
        m.remove(project_id);
    }
}

/// Choose a shard for `profile_id` under `project_id` and compute the
/// per-shard byte budget. Adapts to live concurrency:
///   effective_shards = clamp(active_in_project, 1, max_concurrency)
///   bytes_per_shard  = budget_mb * 1MiB / effective_shards
/// A free shard is preferred (no lock contention); when every shard is busy
/// it falls back to round-robin — Chromium degrades to an in-memory cache on
/// the rare lock fight instead of crashing.
pub fn pick_shard(project_id: &str, profile_id: &str) -> (u32, u64, u32) {
    let project = get(project_id).ok().flatten();
    let max_c = project
        .as_ref()
        .map(|p| p.max_concurrency)
        .unwrap_or(DEFAULT_MAX_CONCURRENCY)
        .clamp(1, 64);
    let budget_mb = project
        .as_ref()
        .map(|p| p.cache_budget_mb)
        .unwrap_or(DEFAULT_CACHE_BUDGET_MB)
        .clamp(32, 4096);
    let budget_bytes = budget_mb as u64 * 1024 * 1024;

    // GC: forget profiles the process Tracker no longer knows about.
    let running_now: HashSet<String> = crate::process::Tracker::shared()
        .running()
        .into_iter()
        .map(|r| r.profile_id)
        .collect();
    #[allow(clippy::mutable_key_type)]
    let mut map = active_map().lock().unwrap_or_else(|p| p.into_inner());
    let slot = map.entry(project_id.to_string()).or_default();
    slot.retain(|pid, _| running_now.contains(pid));

    // +1 = the profile we are picking a shard for right now.
    let active_in_project = (slot.len() + 1) as u32;
    let effective_shards = active_in_project.min(max_c).max(1);
    let bytes_per_shard = (budget_bytes / effective_shards as u64).max(MIN_SHARD_BYTES);

    let taken: HashSet<u32> = slot.values().copied().collect();
    let free = (0..effective_shards).find(|s| !taken.contains(s));
    let shard = free.unwrap_or_else(|| active_in_project % effective_shards);
    slot.insert(profile_id.to_string(), shard);
    (shard, bytes_per_shard, effective_shards)
}

///// Cache dir + per-shard byte budget for a profile launch. None when the
/// profile has no project. A profile pointing at an unknown project (e.g. one
/// already TTL-swept) must not resurrect an orphan cache directory, so it is
/// skipped. Using the cache renews the project's TTL.
pub fn launch_cache_args(project_id: &str, profile_id: &str) -> Option<(PathBuf, u64)> {
    if get(project_id).ok().flatten().is_none() {
        return None;
    }
    let _ = touch(project_id);
    let (shard, bytes, _shards) = pick_shard(project_id, profile_id);
    let base = cache_root(project_id).ok()?;
    let dir = base.join(format!("shard-{shard:02}"));
    if std::fs::create_dir_all(&dir).is_err() {
        return None;
    }
    Some((dir, bytes))
}

/// Short-lived memo for `cache_bytes`: walking a project's cache means reading
/// the metadata of every file Chromium ever wrote there, and the UI polls the
/// stats while the page is open. A few seconds of staleness is invisible next
/// to the cost of the walk itself. Entries are also dropped eagerly whenever we
/// delete a project or its cache.
fn cache_bytes_memo() -> &'static Mutex<HashMap<String, (std::time::Instant, u64)>> {
    static MEMO: OnceLock<Mutex<HashMap<String, (std::time::Instant, u64)>>> = OnceLock::new();
    MEMO.get_or_init(|| Mutex::new(HashMap::new()))
}

const CACHE_BYTES_TTL: std::time::Duration = std::time::Duration::from_secs(5);

/// Forget one project's memoised cache size (call after any write that could
/// change it: deletion, clear, geometry changes).
pub fn invalidate_cache_bytes(id: &str) {
    if let Ok(mut m) = cache_bytes_memo().lock() {
        m.remove(id);
    }
}

/// Total bytes currently on disk under a project's cache (best-effort).
/// Memoised for `CACHE_BYTES_TTL` so a polling UI does not re-walk the tree on
/// every tick.
pub fn cache_bytes(id: &str) -> u64 {
    if let Ok(m) = cache_bytes_memo().lock() {
        if let Some((at, bytes)) = m.get(id) {
            if at.elapsed() < CACHE_BYTES_TTL {
                return *bytes;
            }
        }
    }
    let Ok(root) = cache_root(id) else { return 0 };
    fn walk(dir: &std::path::Path, acc: &mut u64) {
        let Ok(rd) = fs::read_dir(dir) else { return };
        for e in rd.flatten() {
            let p = e.path();
            if p.is_dir() {
                walk(&p, acc);
            } else if let Ok(md) = e.metadata() {
                *acc += md.len();
            }
        }
    }
    let mut total = 0u64;
    walk(&root, &mut total);
    if let Ok(mut m) = cache_bytes_memo().lock() {
        m.insert(id.to_string(), (std::time::Instant::now(), total));
    }
    total
}


// ---- 项目缓存维护（清空 / 文件查看） ----

/// Clear a project's shared HTTP cache: wipe every shard directory and
/// recreate an empty root. Refused while any profile of this project is
/// running (its engine keeps the cache files open; a wipe underneath would
/// corrupt the session). Returns the freed bytes. The cumulative hit-rate
/// stats are reset together with the cache — a wiped cache starts from zero
/// on disk and in the counters.
pub fn clear_cache(id: &str) -> Result<u64> {
    let id = safe_id(id)?;
    if let Some(running) = running_profile_in_project(&id) {
        anyhow::bail!("project has a running profile ({running}); close it first");
    }
    let bytes = cache_bytes(&id);
    let root = cache_root(&id)?;
    if root.exists() {
        fs::remove_dir_all(&root)?;
    }
    fs::create_dir_all(&root)?;
    invalidate_cache_bytes(&id);
    crate::http_cache_stats::reset_project(&id);
    Ok(bytes)
}

/// File-level listing of a project's shared HTTP cache.
///
/// The cache is Chromium's blockfile format (`index` + `data_0..3` +
/// `f_xxxxxx` external files); entry URLs live inside the block files' linked
/// structures and are not recoverable cheaply, so this lists files — not
/// URLs. URL-level visibility for public CDN assets belongs to the global
/// public cache (see `public_cache::entries`).
pub fn cache_files(id: &str) -> Result<Value> {
    let id = safe_id(id)?;
    let root = cache_root(&id)?;
    let mut files: Vec<Value> = Vec::new();
    let mut total_bytes = 0u64;
    if root.exists() {
        fn walk(dir: &std::path::Path, rel: &str, files: &mut Vec<Value>, total: &mut u64) {
            let Ok(rd) = fs::read_dir(dir) else { return };
            for e in rd.flatten() {
                let p = e.path();
                let name = e.file_name().to_string_lossy().to_string();
                let rel_child = if rel.is_empty() {
                    name.clone()
                } else {
                    format!("{rel}/{name}")
                };
                if p.is_dir() {
                    walk(&p, &rel_child, files, total);
                } else if let Ok(md) = e.metadata() {
                    *total += md.len();
                    let shard = rel_child
                        .split('/')
                        .next()
                        .filter(|s| s.starts_with("shard-"))
                        .unwrap_or("")
                        .to_string();
                    files.push(json!({
                        // shard-XX for shard files; "" for the top level
                        "shard": shard,
                        "path": rel_child,
                        "bytes": md.len(),
                        "modified": md.modified().ok()
                            .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
                            .map(|d| d.as_secs()),
                    }));
                }
            }
        }
        walk(&root, "", &mut files, &mut total_bytes);
    }
    files.sort_by(|a, b| {
        let ka = a.get("bytes").and_then(|v| v.as_u64()).unwrap_or(0);
        let kb = b.get("bytes").and_then(|v| v.as_u64()).unwrap_or(0);
        kb.cmp(&ka).then_with(|| {
            a.get("path")
                .and_then(|v| v.as_str())
                .unwrap_or("")
                .cmp(b.get("path").and_then(|v| v.as_str()).unwrap_or(""))
        })
    });
    Ok(json!({
        "files": files,
        "count": files.len(),
        "total_bytes": total_bytes,
        "total_mb": ((total_bytes as f64) / (1024.0 * 1024.0) * 100.0).round() / 100.0,
    }))
}

// ---- Clone (项目级模板) ----

/// Non-temporary persisted profile ids that belong to `project_id` (oldest
/// first, stable order so every clone gets the same set).
fn project_profile_ids(project_id: &str) -> Vec<String> {
    crate::profile::list_all()
        .unwrap_or_default()
        .into_iter()
        .filter(|m| m.project_id.as_deref() == Some(project_id))
        .map(|m| m.id)
        .collect()
}

/// Clone one profile into a fresh id, re-tag it to the new project and rename
/// it `{project_name} {i}` so a template project's batch is directly readable.
/// Errors are per-profile (logged, not fatal): one broken profile must not
/// abort the whole template clone.
fn clone_profile_into(src_id: &str, dest_project_id: &str, project_name: &str, index: usize) {
    let result = (|| -> anyhow::Result<()> {
        let meta = crate::profile::clone_profile(src_id)?;
        // Rename the copy so the new project's set is self-describing.
        if let Ok(mut stored) = crate::profile::load_raw(&meta.id) {
            stored.config.insert(
                "name".into(),
                serde_json::Value::String(format!("{project_name} {index}")),
            );
            let _ = crate::profile::save_raw(&mut stored);
        }
        crate::profile::set_project(&meta.id, Some(dest_project_id))?;
        Ok(())
    })();
    if let Err(e) = result {
        eprintln!("[projects] clone profile {src_id} -> {dest_project_id} skip: {e}");
    }
}

/// Clone an existing tuned project into `count` new projects (项目级模板).

/// Every clone copies the project config (bound fingerprint template,
/// data-saver default, concurrency/cache budget, TTL) but NOT the on-disk HTTP
/// cache — clones start from an empty cache so a template never duplicates
/// gigabytes of CDN data or stale shards.

/// When `clone_profiles` is set, the source project's profiles are cloned into
/// each new project too (fresh ids + re-randomized fingerprints/quick codes via
/// `profile::clone_profile`), so a tuned batch setup (bound proxy/pool +
/// net-rules + init-scripts) becomes `count` independent ready-to-run projects
/// in one shot. `count` clamps 1..=50.
pub fn clone_project(
    project_id: &str,
    name_prefix: Option<&str>,
    count: u32,
    ttl_seconds: Option<u64>,
    clone_profiles: bool,
) -> Result<Vec<Project>> {
    let src = get(project_id)?
        .ok_or_else(|| anyhow::anyhow!("project not found: {project_id}"))?;
    let count = count.clamp(1, 50) as usize;
    let prefix = name_prefix
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or(&src.name);
    let now = Utc::now().to_rfc3339();
    // Snapshot the source profile set once; every clone gets the same members.
    let src_profiles = if clone_profiles {
        project_profile_ids(project_id)
    } else {
        Vec::new()
    };
    let mut out = Vec::with_capacity(count);
    for i in 1..=count {
        let name = if count == 1 {
            unique_name(&format!("{prefix}-clone"))
        } else {
            unique_name(&format!("{prefix}-clone-{i}"))
        };
        let p = Project {
            id: uuid::Uuid::new_v4().simple().to_string(),
            name: name.clone(),
            notes: if src.notes.trim().is_empty() {
                format!("Cloned from {}", src.name)
            } else {
                format!("{} (cloned from {})", src.notes.trim(), src.name)
            },
            fingerprint_template_id: src.fingerprint_template_id.clone(),
            save_data: src.save_data.clone(),
            max_concurrency: src.max_concurrency,
            cache_budget_mb: src.cache_budget_mb,
            ttl_seconds: match ttl_seconds {
                Some(0) => None,
                Some(t) => Some(t),
                None => src.ttl_seconds,
            },
            last_touched_at: now.clone(),
            created_at: now.clone(),
            updated_at: now.clone(),
        };
        save_entry(p.clone())?;
        for (idx, src_pid) in src_profiles.iter().enumerate() {
            clone_profile_into(src_pid, &p.id, &name, idx);
        }
        out.push(p);
    }
    Ok(out)
}
