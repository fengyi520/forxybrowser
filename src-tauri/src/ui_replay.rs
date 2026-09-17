//! UI-level operation record & replay (UI 级操作录制回放): capture a login /
//! signup flow once via CDP input instrumentation, then replay it verbatim in
//! every profile window of a project — batch registration / account warming,
//! with the project's shared HTTP cache hitting on every replay.
//!
//! Layering on top of scripts.rs:
//!   - recording reuses `scripts::record_start/stop` (same page-instrumented
//!     click/fill/scroll/navigation capture, selector-based),
//!   - replay drives each profile through `scripts::run_step` (the identical
//!     step vocabulary: navigate/click/fill/press/wait/scroll/eval).
//! The value-add: a flow recorded once becomes a *project template* that is
//! replayed in N brand-new (or reused) windows — each window keeps its own
//! fingerprint, proxy and profile cookies, so the batch behaves like N real
//! users doing the same signup.
//!
//! Storage mirrors scripts.rs / packet_replay.rs: `ui_replays.json` under the
//! config dir, vault-encrypted when the master key exists.

use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::Mutex;
use std::time::Duration;

use anyhow::{anyhow, Result};
use serde::{Deserialize, Serialize};

use crate::{launch, process::Tracker, scripts, store};

// ---- persisted model ----

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct UiReplay {
    pub id: String,
    pub name: String,
    pub description: String,
    /// Recorded UI steps (scripts::Step vocabulary — navigate/click/fill/...).
    pub steps: Vec<scripts::Step>,
    /// Which profile the flow was recorded on (provenance + display).
    pub source_profile_id: Option<String>,
    /// Project the flow belongs to, if any (project template).
    pub source_project_id: Option<String>,
    pub created_at: String,
    pub updated_at: String,
    pub run_count: u64,
    pub last_run_at: Option<String>,
    pub last_run_result: Option<String>,
}

impl Default for UiReplay {
    fn default() -> Self {
        let now = chrono::Utc::now().to_rfc3339();
        Self {
            id: String::new(),
            name: String::new(),
            description: String::new(),
            steps: Vec::new(),
            source_profile_id: None,
            source_project_id: None,
            created_at: now.clone(),
            updated_at: now,
            run_count: 0,
            last_run_at: None,
            last_run_result: None,
        }
    }
}

/// User-editable payload (create / update / record-stop).
#[derive(Debug, Clone, Serialize, Deserialize, Default)]
#[serde(default)]
pub struct UiReplayInput {
    pub id: String,
    pub name: String,
    pub description: String,
    pub steps: Vec<scripts::Step>,
    pub source_profile_id: Option<String>,
    pub source_project_id: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
struct UiReplayStore {
    replays: Vec<UiReplay>,
}

// ---- storage ----

pub fn path() -> Result<PathBuf> {
    Ok(store::config_root()?.join("ui_replays.json"))
}

fn load() -> Result<UiReplayStore> {
    let p = path()?;
    if !p.exists() {
        return Ok(UiReplayStore::default());
    }
    let body = crate::vault::read_text(&p)
        .or_else(|_| std::fs::read_to_string(&p))
        .unwrap_or_default();
    crate::store::parse_json_or_backup(&p, &body)
}

fn save(st: &UiReplayStore) -> Result<()> {
    let body = serde_json::to_string_pretty(st)?;
    crate::vault::write_text(&path()?, &body)?;
    Ok(())
}

// ---- public CRUD ----

/// All saved UI replays, newest first.
pub fn list() -> Result<Vec<UiReplay>> {
    let mut st = load()?;
    st.replays.sort_by(|a, b| b.updated_at.cmp(&a.updated_at));
    Ok(st.replays)
}

pub fn get(id: &str) -> Result<UiReplay> {
    load()?
        .replays
        .into_iter()
        .find(|r| r.id == id)
        .ok_or_else(|| anyhow!("no ui replay `{id}`"))
}

/// Create or update a UI replay. An empty input id creates a fresh one.
pub fn save_entry(input: UiReplayInput) -> Result<UiReplay> {
    if input.name.trim().is_empty() {
        return Err(anyhow!("ui replay needs a name"));
    }
    let now = chrono::Utc::now().to_rfc3339();
    let mut st = load()?;
    if input.id.is_empty() {
        let r = UiReplay {
            id: uuid::Uuid::new_v4().simple().to_string(),
            name: input.name.trim().to_string(),
            description: input.description,
            steps: input.steps,
            source_profile_id: input.source_profile_id,
            source_project_id: input.source_project_id,
            created_at: now.clone(),
            updated_at: now,
            run_count: 0,
            last_run_at: None,
            last_run_result: None,
        };
        st.replays.push(r.clone());
        save(&st)?;
        return Ok(r);
    }
    let Some(existing) = st.replays.iter_mut().find(|r| r.id == input.id) else {
        return Err(anyhow!("no ui replay `{}`", input.id));
    };
    existing.name = input.name.trim().to_string();
    existing.description = input.description;
    if !input.steps.is_empty() {
        existing.steps = input.steps;
    }
    if let Some(pid) = input.source_project_id {
        existing.source_project_id = Some(pid);
    }
    existing.updated_at = now;
    let out = existing.clone();
    save(&st)?;
    Ok(out)
}

/// Remove a UI replay; returns whether one was removed.
pub fn delete(id: &str) -> Result<bool> {
    let mut st = load()?;
    let before = st.replays.len();
    st.replays.retain(|r| r.id != id);
    if st.replays.len() == before {
        return Ok(false);
    }
    save(&st)?;
    Ok(true)
}

/// Record a run outcome onto the replay (persisted, shown in the UI).
fn mark_run(replay_id: &str, result: Result<(), String>) {
    let mut st = match load() {
        Ok(s) => s,
        Err(_) => return,
    };
    let Some(r) = st.replays.iter_mut().find(|r| r.id == replay_id) else {
        return;
    };
    r.run_count = r.run_count.saturating_add(1);
    r.last_run_at = Some(chrono::Utc::now().to_rfc3339());
    r.last_run_result = result.err();
    let _ = save(&st);
}

// ---- recording (delegates to scripts.rs visual recorder) ----

/// Start recording on a live profile (launches a headed CDP window if needed).
pub async fn record_start(profile_id: &str) -> Result<()> {
    scripts::record_start(profile_id).await
}

/// Poll the recording session on a profile (None = not recording).
pub fn record_status(profile_id: &str) -> Option<scripts::RecordingInfo> {
    scripts::record_status(profile_id)
}

/// Stop recording and persist the captured steps as a UI replay template.
pub async fn record_stop(
    profile_id: &str,
    name: &str,
    description: &str,
    source_project_id: Option<&str>,
) -> Result<UiReplay> {
    let steps = scripts::record_stop(profile_id).await?;
    if steps.is_empty() {
        return Err(anyhow!("no steps captured — nothing to save"));
    }
    let entry = UiReplayInput {
        id: String::new(),
        name: name.to_string(),
        description: description.to_string(),
        steps,
        source_profile_id: Some(profile_id.to_string()),
        source_project_id: source_project_id.map(|s| s.to_string()),
    };
    let out = save_entry(entry)?;
    crate::notify_store_changed("ui_replays");
    Ok(out)
}

// ---- single-profile replay ----

/// Live status of one UI-replay run (polled by UI / REST).
#[derive(Debug, Clone, Serialize)]
pub struct UiRunState {
    pub replay_id: String,
    pub profile_id: String,
    pub running: bool,
    pub step_index: usize,
    pub step_total: usize,
    pub step_desc: String,
    pub ok: bool,
    pub error: Option<String>,
    pub started_at: String,
    pub finished_at: Option<String>,
}

static RUNS: std::sync::LazyLock<Mutex<HashMap<String, tokio::task::AbortHandle>>> =
    std::sync::LazyLock::new(|| Mutex::new(HashMap::new()));
static RUN_STATES: std::sync::LazyLock<Mutex<HashMap<String, UiRunState>>> =
    std::sync::LazyLock::new(|| Mutex::new(HashMap::new()));

pub fn is_running(profile_id: &str) -> bool {
    RUNS.lock().map(|g| g.contains_key(profile_id)).unwrap_or(false)
}

/// Latest run state for a profile (finished state kept briefly).
pub fn status(profile_id: &str) -> Option<UiRunState> {
    RUN_STATES.lock().ok().and_then(|g| g.get(profile_id).cloned())
}

/// Abort the running UI replay on a profile; returns whether one was running.
pub fn stop(profile_id: &str) -> bool {
    let handle = RUNS.lock().ok().and_then(|mut g| g.remove(profile_id));
    if let Some(h) = handle {
        h.abort();
        if let Ok(mut g) = RUN_STATES.lock() {
            if let Some(st) = g.get_mut(profile_id) {
                st.running = false;
                st.error = Some("stopped by user".into());
            }
        }
        true
    } else {
        false
    }
}

fn set_state(profile_id: &str, st: UiRunState) {
    if let Ok(mut g) = RUN_STATES.lock() {
        g.insert(profile_id.to_string(), st);
    }
}

/// Start replaying a saved UI flow on one profile. Returns Ok(false) when
/// already running on that profile.
pub fn start(profile_id: &str, replay_id: &str, headless: bool) -> Result<bool> {
    let replay = get(replay_id)?;
    {
        let mut g = RUNS.lock().map_err(|_| anyhow!("ui replay registry poisoned"))?;
        if g.contains_key(profile_id) {
            return Ok(false);
        }
        let pid = profile_id.to_string();
        let handle = crate::spawn::detach(run_replay(pid.clone(), replay, headless));
        g.insert(pid, handle.abort_handle());
    }
    Ok(true)
}

async fn run_replay(profile_id: String, replay: UiReplay, headless: bool) {
    eprintln!(
        "[ui-replay] {profile_id}: playing `{}` ({} steps)",
        replay.name,
        replay.steps.len()
    );
    set_state(
        &profile_id,
        UiRunState {
            replay_id: replay.id.clone(),
            profile_id: profile_id.clone(),
            running: true,
            step_index: 0,
            step_total: replay.steps.len(),
            step_desc: "starting".into(),
            ok: false,
            error: None,
            started_at: chrono::Utc::now().to_rfc3339(),
            finished_at: None,
        },
    );
    crate::webhook::fire(
        "ui_replay.started",
        serde_json::json!({
            "profile_id": profile_id,
            "replay_id": replay.id,
            "replay_name": replay.name,
            "steps": replay.steps.len(),
        }),
    );

    // Ensure a browser is up. CDP is always on these days, but launch with
    // the configured headless flag when the profile isn't running yet.
    if Tracker::shared().cdp(&profile_id).is_none() {
        if Tracker::shared().running().iter().any(|r| r.profile_id == profile_id) {
            eprintln!("[ui-replay] {profile_id}: running headed without CDP — cannot drive it");
            finish_run(&profile_id, &replay, Err("no_cdp_on_headed".to_string()));
            return;
        }
        if let Err(e) = launch::launch_profile_synced(&profile_id, true, headless, None, 0, "").await {
            eprintln!("[ui-replay] {profile_id}: launch failed: {e}");
            finish_run(&profile_id, &replay, Err(format!("launch_failed: {e}")));
            return;
        }
    }
    let mut ready = Tracker::shared().cdp(&profile_id).is_some();
    for _ in 0..20 {
        if ready {
            break;
        }
        tokio::time::sleep(Duration::from_millis(300)).await;
        ready = Tracker::shared().cdp(&profile_id).is_some();
    }
    if !ready {
        eprintln!("[ui-replay] {profile_id}: CDP never came up");
        finish_run(&profile_id, &replay, Err("cdp_timeout".to_string()));
        return;
    }

    let total = replay.steps.len();
    let mut ok = true;
    let mut first_err = None;
    for (i, step) in replay.steps.iter().enumerate() {
        if !is_running(&profile_id) {
            break; // user stopped
        }
        let desc = step.describe();
        set_state(
            &profile_id,
            UiRunState {
                replay_id: replay.id.clone(),
                profile_id: profile_id.clone(),
                running: true,
                step_index: i,
                step_total: total,
                step_desc: desc.clone(),
                ok: false,
                error: None,
                started_at: chrono::Utc::now().to_rfc3339(),
                finished_at: None,
            },
        );
        crate::webhook::fire(
            "ui_replay.step",
            serde_json::json!({
                "profile_id": profile_id,
                "replay_id": replay.id,
                "step_index": i,
                "step_total": total,
                "step": desc,
            }),
        );
        if let Err(e) = scripts::run_step(&profile_id, step).await {
            eprintln!("[ui-replay] {profile_id}: step {i}/{total} failed: {e}");
            ok = false;
            first_err = Some(e.to_string());
            break;
        }
    }
    finish_run(&profile_id, &replay, if ok { Ok(()) } else { Err(first_err.unwrap_or_else(|| "stopped".into())) });
}

fn finish_run(profile_id: &str, replay: &UiReplay, result: Result<(), String>) {
    let now = chrono::Utc::now().to_rfc3339();
    let err = result.as_ref().err().cloned();
    {
        let mut g = match RUN_STATES.lock() {
            Ok(g) => g,
            Err(_) => return,
        };
        if let Some(s) = g.get_mut(profile_id) {
            s.running = false;
            s.ok = result.is_ok();
            s.error = err.clone();
            s.finished_at = Some(now);
        }
    }
    let _ = RUNS.lock().map(|mut g| g.remove(profile_id));
    mark_run(&replay.id, match result {
        Ok(()) => Ok(()),
        Err(e) => Err(e),
    });
    let _ = replay;
}

// ---- batch replay (project-wide) ----

/// One profile's outcome inside a batch.
#[derive(Debug, Clone, Serialize)]
pub struct BatchItemResult {
    pub profile_id: String,
    pub ok: bool,
    pub error: Option<String>,
    pub started_at: String,
    pub finished_at: Option<String>,
}

/// Live batch job (keyed by replay id; UI + REST poll it).
#[derive(Debug, Clone, Serialize)]
pub struct BatchRun {
    pub replay_id: String,
    pub project_id: Option<String>,
    pub running: bool,
    pub done: usize,
    pub total: usize,
    pub ok_count: usize,
    pub results: Vec<BatchItemResult>,
    pub started_at: String,
    pub finished_at: Option<String>,
    pub error: Option<String>,
}

static BATCHES: std::sync::LazyLock<Mutex<HashMap<String, BatchRun>>> =
    std::sync::LazyLock::new(|| Mutex::new(HashMap::new()));
static BATCH_HANDLES: std::sync::LazyLock<Mutex<HashMap<String, tokio::task::AbortHandle>>> =
    std::sync::LazyLock::new(|| Mutex::new(HashMap::new()));

/// Latest batch state for a replay id (finished state kept briefly).
pub fn batch_status(replay_id: &str) -> Option<BatchRun> {
    BATCHES.lock().ok().and_then(|g| g.get(replay_id).cloned())
}

/// Abort the running batch for a replay id.
pub fn stop_batch(replay_id: &str) -> bool {
    let handle = BATCH_HANDLES.lock().ok().and_then(|mut g| g.remove(replay_id));
    if let Some(h) = handle {
        h.abort();
        if let Ok(mut g) = BATCHES.lock() {
            if let Some(b) = g.get_mut(replay_id) {
                b.running = false;
                b.error = Some("stopped by user".into());
            }
        }
        true
    } else {
        false
    }
}

/// Replay a saved UI flow across an explicit profile list. `concurrency`
/// caps how many windows run at once (project batch registration / 养号).
pub fn start_batch(
    replay_id: &str,
    project_id: Option<&str>,
    profiles: Vec<String>,
    concurrency: usize,
) -> Result<BatchRun> {
    let replay = get(replay_id)?;
    if profiles.is_empty() {
        anyhow::bail!("no profiles selected for ui replay batch");
    }
    let conc = concurrency.clamp(1, 16);
    let now = chrono::Utc::now().to_rfc3339();
    let batch = BatchRun {
        replay_id: replay_id.to_string(),
        project_id: project_id.map(|s| s.to_string()),
        running: true,
        done: 0,
        total: profiles.len(),
        ok_count: 0,
        results: Vec::new(),
        started_at: now,
        finished_at: None,
        error: None,
    };
    {
        let mut g = BATCHES.lock().map_err(|_| anyhow!("ui batch registry poisoned"))?;
        if g.contains_key(replay_id) {
            anyhow::bail!("a ui replay batch is already running for this replay");
        }
        g.insert(replay_id.to_string(), batch.clone());
    }
    let rid = replay_id.to_string();
    let pj = project_id.map(|s| s.to_string());
    let handle = tokio::spawn(run_batch(rid.clone(), pj, profiles, conc, replay));
    BATCH_HANDLES
        .lock()
        .map_err(|_| anyhow!("ui batch registry poisoned"))?
        .insert(rid, handle.abort_handle());
    Ok(batch)
}

async fn run_batch(
    replay_id: String,
    project_id: Option<String>,
    profiles: Vec<String>,
    concurrency: usize,
    replay: UiReplay,
) {
    let sem = std::sync::Arc::new(tokio::sync::Semaphore::new(concurrency));
    let mut handles = Vec::with_capacity(profiles.len());
    for pid in profiles {
        let permit = match sem.clone().acquire_owned().await {
            Ok(p) => p,
            Err(_) => break,
        };
        let rid = replay_id.clone();
        let rep = replay.clone();
        handles.push(tokio::spawn(async move {
            let started = chrono::Utc::now().to_rfc3339();
            let out = run_replay_report(&pid, &rid, &rep).await;
            drop(permit);
            (pid, out, started)
        }));
    }
    let mut done = 0usize;
    let mut ok_count = 0usize;
    let mut results: Vec<BatchItemResult> = Vec::new();
    for h in handles {
        match h.await {
            Ok((pid, res, started)) => {
                let (ok, err) = match res {
                    Ok(()) => (true, None),
                    Err(e) => (false, Some(e.to_string())),
                };
                if ok {
                    ok_count += 1;
                }
                done += 1;
                results.push(BatchItemResult {
                    profile_id: pid,
                    ok,
                    error: err,
                    started_at: started,
                    finished_at: Some(chrono::Utc::now().to_rfc3339()),
                });
            }
            Err(e) => {
                done += 1;
                results.push(BatchItemResult {
                    profile_id: "<aborted>".into(),
                    ok: false,
                    error: Some(format!("batch task error: {e}")),
                    started_at: chrono::Utc::now().to_rfc3339(),
                    finished_at: Some(chrono::Utc::now().to_rfc3339()),
                });
            }
        }
        // Live-progress trickle so the UI can follow long batches.
        if let Ok(mut g) = BATCHES.lock() {
            if let Some(b) = g.get_mut(&replay_id) {
                b.done = done;
                b.ok_count = ok_count;
                b.results = results.clone();
            }
        }
    }
    if let Ok(mut g) = BATCHES.lock() {
        if let Some(b) = g.get_mut(&replay_id) {
            b.done = done;
            b.ok_count = ok_count;
            b.results = results;
            b.running = false;
            b.finished_at = Some(chrono::Utc::now().to_rfc3339());
        }
    }
    let _ = BATCH_HANDLES.lock().map(|mut g| g.remove(&replay_id));
    let _ = project_id;
}

/// Run one replay and map the outcome to a reportable Result; each profile
/// is driven synchronously so the shared-cache + fingerprint isolation
/// behaves like N independent real users.
async fn run_replay_report(profile_id: &str, replay_id: &str, replay: &UiReplay) -> Result<()> {
    if Tracker::shared().cdp(profile_id).is_none() {
        if Tracker::shared().running().iter().any(|r| r.profile_id == profile_id) {
            return Err(anyhow!("running headed without CDP"));
        }
        launch::launch_profile_synced(profile_id, true, false, None, 0, "").await?;
        let mut ready = false;
        for _ in 0..20 {
            if Tracker::shared().cdp(profile_id).is_some() {
                ready = true;
                break;
            }
            tokio::time::sleep(Duration::from_millis(300)).await;
        }
        if !ready {
            return Err(anyhow!("cdp_timeout"));
        }
    }
    for step in &replay.steps {
        scripts::run_step(profile_id, step).await?;
    }
    // A successful replay keeps the run counter / last result fresh.
    mark_run(replay_id, Ok(()));
    Ok(())
}

/// Non-temporary profile ids that belong to a project.
pub fn project_targets(project_id: &str) -> Result<Vec<String>> {
    let dir = store::profiles_dir()?;
    let mut out = Vec::new();
    for entry in std::fs::read_dir(&dir)? {
        let entry = entry?;
        if entry.path().extension().and_then(|s| s.to_str()) != Some("json") {
            continue;
        }
        let Ok(body) = std::fs::read_to_string(entry.path()) else {
            continue;
        };
        let Ok(stored): std::result::Result<crate::profile::StoredProfile, _> =
            serde_json::from_str(&body)
        else {
            continue;
        };
        if !stored.meta.temporary && stored.meta.project_id.as_deref() == Some(project_id) {
            out.push(stored.meta.id);
        }
    }
    Ok(out)
}

/// Replay a saved UI flow across every profile of a project (batch
/// registration / 养号: each new window gets its own fingerprint + shared
/// cache). `concurrency` caps simultaneous windows; 0 = 2 (safe default).
pub fn start_project(project_id: &str, replay_id: &str, concurrency: usize) -> Result<BatchRun> {
    let profiles = project_targets(project_id)?;
    start_batch(replay_id, Some(project_id), profiles, concurrency)
}

// ---- tiny helpers for api.rs / lib.rs ----

/// One replay's stable list shape for the frontend table.
pub fn as_value(r: &UiReplay) -> serde_json::Value {
    serde_json::json!({
        "id": r.id,
        "name": r.name,
        "description": r.description,
        "steps": r.steps,
        "source_profile_id": r.source_profile_id,
        "source_project_id": r.source_project_id,
        "created_at": r.created_at,
        "updated_at": r.updated_at,
        "run_count": r.run_count,
        "last_run_at": r.last_run_at,
        "last_run_result": r.last_run_result,
    })
}
