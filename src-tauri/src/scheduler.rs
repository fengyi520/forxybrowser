//! Scheduled tasks (定时任务).
//!
//! A background loop fires the cookies robot (`robot::start`) on a chosen set
//! of profiles at fixed intervals or at a daily / weekly wall-clock time.
//! This is the "养号" driver: schedule a batch of accounts to browse at a
//! quiet hour, and every trigger launches each profile's own robot config
//! (scroll speed, dwell, no-images/videos, headless, close-after).
//!
//! Design:
//! - One json file under the config root (`schedules.json`), cached in a
//!   process-global registry with write-through saves.
//! - The loop ticks every 2s and only touches due tasks; `last_run_date`
//!   stops daily/weekly tasks from re-firing inside the same local day and
//!   gives them catch-up when the app was closed at trigger time.
//! - Everything is fire-and-forget from the API: `run_task` spawns robot
//!   starts in a tiny bounded batch and never blocks a caller.

use std::path::PathBuf;
use std::sync::Mutex;

use anyhow::{anyhow, Context, Result};
use chrono::{Datelike, NaiveTime};
use serde::{Deserialize, Serialize};
use serde_json::json;

use crate::store;

/// How a task is triggered.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum Trigger {
    /// Repeat every N milliseconds after the previous run (or creation).
    Interval { interval_ms: u64 },
    /// Run once per day at local "HH:MM".
    Daily { time: String },
    /// Run once per week at local "HH:MM" on `weekday` (1 = Monday … 7 = Sunday).
    Weekly { weekday: u32, time: String },
}

impl Trigger {
    pub fn validate(&self) -> Result<()> {
        match self {
            Trigger::Interval { interval_ms } => {
                anyhow::ensure!(*interval_ms >= 10_000, "interval must be at least 10 seconds");
                Ok(())
            }
            Trigger::Daily { time } => parse_hhmm(time).map(|_| ()),
            Trigger::Weekly { weekday, time } => {
                anyhow::ensure!((1..=7).contains(weekday), "weekday must be 1..=7 (1 = Monday)");
                parse_hhmm(time).map(|_| ())
            }
        }
    }
}

/// Account-pool scope for a scheduled task (账号池联动). When set, the task
/// picks its environments dynamically from accounts.json at fire time:
/// only accounts whose platform / status / tags match AND that are bound to a
/// profile take part; banned accounts are always skipped. Empty lists mean
/// "no constraint", so an empty scope = every bound, non-banned account.
#[derive(Debug, Clone, Serialize, Deserialize, Default)]
#[serde(default)]
pub struct AccountScope {
    /// Platform slug(s), e.g. "facebook"; empty = any platform.
    pub platforms: Vec<String>,
    /// Account status(es), e.g. "stable"; empty = any status.
    pub statuses: Vec<String>,
    /// Tag(s); empty = any tags.
    pub tags: Vec<String>,
}

impl AccountScope {
    /// Whether `platform` / `status` / `tags` satisfy this scope. Empty lists
    /// act as wildcards; tags match when the account has any of them.
    pub fn matches(&self, platform: &str, status: &str, tags: &[String]) -> bool {
        if !self.platforms.is_empty() && !self.platforms.iter().any(|p| p == platform) {
            return false;
        }
        if !self.statuses.is_empty() && !self.statuses.iter().any(|s| s == status) {
            return false;
        }
        if !self.tags.is_empty() && !tags.iter().any(|t| self.tags.contains(t)) {
            return false;
        }
        true
    }
}

/// User-editable payload for create / update.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct TaskInput {
    #[serde(default)]
    pub action: TaskAction,
    pub name: String,
    #[serde(default)]
    pub enabled: bool,
    /// Fixed environment list used when `account_scope` is None.
    pub profile_ids: Vec<String>,
    /// Optional account-pool scope: when present, the task's environment set
    /// is resolved dynamically from accounts.json at fire time instead of the
    /// fixed `profile_ids` list (new accounts matching the scope are picked up
    /// automatically; banned ones are skipped).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub account_scope: Option<AccountScope>,
    pub trigger: Trigger,
    /// "YYYY-MM-DD" window; empty = unbounded.
    #[serde(default)]
    pub start_date: String,
    /// "YYYY-MM-DD" window; empty = unbounded.
    #[serde(default)]
    pub end_date: String,
}

/// One persisted schedule (runtime stats included).
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct ScheduledTask {
    #[serde(default)]
    pub action: TaskAction,
    pub id: String,
    pub name: String,
    pub enabled: bool,
    pub profile_ids: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub account_scope: Option<AccountScope>,
    pub trigger: Trigger,
    pub start_date: String,
    pub end_date: String,
    /// UTC RFC3339 creation time; also the anchor for interval timing.
    pub created_at: String,
    /// UTC RFC3339 of the last execution (scheduled or manual).
    pub last_run_at: Option<String>,
    /// Local execution date "YYYY-MM-DD"; guards daily/weekly tasks.
    pub last_run_date: Option<String>,
    /// Human summary of the last run, e.g. "started 3, already running 1".
    pub last_run_result: Option<String>,
    pub run_count: u64,
}

impl Default for ScheduledTask {
    fn default() -> Self {
        Self {
            action: TaskAction::Robot,
            id: String::new(),
            name: String::new(),
            enabled: true,
            profile_ids: Vec::new(),
            account_scope: None,
            trigger: Trigger::Interval { interval_ms: 3_600_000 },
            start_date: String::new(),
            end_date: String::new(),
            created_at: String::new(),
            last_run_at: None,
            last_run_date: None,
            last_run_result: None,
            run_count: 0,
        }
    }
}

/// Outcome of one profile inside a schedule run.
#[derive(Debug, Clone, Serialize)]
pub struct RunReport {
    pub profile_id: String,
    pub started: bool,
    pub already_running: bool,
    pub error: Option<String>,
}

/// What a schedule fires when due: the cookies robot, an automation script, or
/// an RPA workflow.
#[derive(Debug, Clone, Serialize, Deserialize, Default)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum TaskAction {
    /// Run the per-profile cookies robot (养号).
    #[default]
    Robot,
    /// Run one saved automation script on each profile of the task.
    Script { script_id: String },
    /// Run one RPA workflow on each profile of the task.
    ///
    /// This is what makes a workflow's `trigger` node's "schedule" mode real:
    /// the timing lives here, and the graph decides what happens.
    Workflow {
        workflow_id: String,
        /// Wait for each run to finish before counting it started. Off by
        /// default: a long workflow should not hold the schedule's tick open.
        #[serde(default)]
        wait: bool,
        /// Seconds to wait when `wait` is on, before giving up on the run.
        #[serde(default)]
        wait_timeout_secs: u64,
    },
    /// Run a saved network test case (抓包用例 + 断言) on each profile.
    ///
    /// 这是"回归守护"那条链的最后一环：用例断言接口契约，自动异常发现
    /// 标出新域名 / 5xx / 延迟劣化，跑完通过 webhook 推一条结果。
    /// 没有它，定时任务只能"跑流程"，跑完没有"判对错"的环节。
    TestCase {
        case_id: String,
        /// 断言失败时是否算这次调度失败（默认 true）。
        #[serde(default = "default_true")]
        fail_on_assertion: bool,
    },
}

fn default_true() -> bool {
    true
}

// ---- storage & in-process registry ----

static TASKS: Mutex<Option<Vec<ScheduledTask>>> = Mutex::new(None);

fn path() -> Result<PathBuf> {
    Ok(store::config_root()?.join("schedules.json"))
}

fn load_tasks() -> Result<Vec<ScheduledTask>> {
    let p = path()?;
    if !p.exists() {
        return Ok(Vec::new());
    }
    let body = std::fs::read_to_string(&p).with_context(|| format!("read {}", p.display()))?;
    serde_json::from_str(&body).context("parse schedules.json")
}

fn save_tasks(tasks: &[ScheduledTask]) -> Result<()> {
    let p = path()?;
    store::atomic_write(&p, serde_json::to_string_pretty(tasks)?.as_bytes())?;
    Ok(())
}

fn lock_cache() -> Result<std::sync::MutexGuard<'static, Option<Vec<ScheduledTask>>>> {
    // SAFETY: TASKS is a 'static, never-moved global; the guard borrows it
    // for as long as it lives, which is what MutexGuard does normally.
    // Recover from poisoning instead of failing every call forever after a
    // single panic inside a critical section.
    let g = TASKS.lock().unwrap_or_else(|p| p.into_inner());
    Ok(g)
}

fn ensure_loaded(g: &mut Option<Vec<ScheduledTask>>) {
    if g.is_none() {
        *g = Some(load_tasks().unwrap_or_default());
    }
}

pub fn list() -> Result<Vec<ScheduledTask>> {
    let mut g = lock_cache()?;
    ensure_loaded(&mut g);
    Ok(g.as_ref().expect("initialized above").clone())
}

/// Create (`existing_id` None) or update a task. Returns the stored task.
pub fn upsert(input: TaskInput, existing_id: Option<&str>) -> Result<ScheduledTask> {
    input.trigger.validate()?;
    let mut g = lock_cache()?;
    ensure_loaded(&mut g);
    let tasks = g.as_mut().expect("initialized above");
    if let Some(id) = existing_id {
        let Some(task) = tasks.iter_mut().find(|t| t.id == id) else {
            return Err(anyhow!("no schedule `{id}`"));
        };
        task.action = input.action;
        task.name = input.name;
        task.enabled = input.enabled;
        task.profile_ids = input.profile_ids;
        task.account_scope = input.account_scope;
        task.trigger = input.trigger;
        task.start_date = input.start_date;
        task.end_date = input.end_date;
        let out = task.clone();
        save_tasks(tasks)?;
        return Ok(out);
    }
    let task = ScheduledTask {
        action: input.action,
        id: uuid::Uuid::new_v4().to_string(),
        name: input.name,
        enabled: input.enabled,
        profile_ids: input.profile_ids,
        account_scope: input.account_scope,
        trigger: input.trigger,
        start_date: input.start_date,
        end_date: input.end_date,
        created_at: chrono::Utc::now().to_rfc3339(),
        last_run_at: None,
        last_run_date: None,
        last_run_result: None,
        run_count: 0,
    };
    tasks.push(task.clone());
    save_tasks(tasks)?;
    Ok(task)
}

/// Remove a task; returns whether one was removed.
pub fn delete(id: &str) -> Result<bool> {
    let mut g = lock_cache()?;
    ensure_loaded(&mut g);
    let tasks = g.as_mut().expect("initialized above");
    let before = tasks.len();
    tasks.retain(|t| t.id != id);
    if tasks.len() == before {
        return Ok(false);
    }
    save_tasks(tasks)?;
    Ok(true)
}

// ---- due-time logic ----

/// A task is due when enabled, inside its date window, and its trigger's
/// condition became true since the last run.
fn is_due(task: &ScheduledTask, now: &chrono::DateTime<chrono::Local>) -> bool {
    if !task.enabled {
        return false;
    }
    let today = now.format("%Y-%m-%d").to_string();
    if !task.start_date.is_empty() && today < task.start_date {
        return false;
    }
    if !task.end_date.is_empty() && today > task.end_date {
        return false;
    }
    let already_today = task.last_run_date.as_deref() == Some(today.as_str());
    match &task.trigger {
        Trigger::Interval { interval_ms } => {
            let base = task
                .last_run_at
                .as_deref()
                .or(Some(task.created_at.as_str()))
                .and_then(|s| chrono::DateTime::parse_from_rfc3339(s).ok())
                .map(|dt| dt.with_timezone(&chrono::Utc));
            let Some(base) = base else { return false };
            chrono::Utc::now()
                >= base + chrono::Duration::milliseconds(*interval_ms as i64)
        }
        Trigger::Daily { time } => {
            let Ok(target) = parse_hhmm(time) else { return false };
            !already_today && now.time() >= target
        }
        Trigger::Weekly { weekday, time } => {
            let Ok(target) = parse_hhmm(time) else { return false };
            let iso_wd = now.weekday().num_days_from_monday() + 1;
            !already_today && iso_wd == *weekday && now.time() >= target
        }
    }
}

fn parse_hhmm(s: &str) -> Result<NaiveTime> {
    let parts: Vec<&str> = s.split(':').collect();
    let h: u32 = parts
        .first()
        .and_then(|x| x.parse().ok())
        .ok_or_else(|| anyhow!("bad time `{s}`, expected HH:MM"))?;
    let m: u32 = parts
        .get(1)
        .and_then(|x| x.parse().ok())
        .ok_or_else(|| anyhow!("bad time `{s}`, expected HH:MM"))?;
    NaiveTime::from_hms_opt(h, m, 0).ok_or_else(|| anyhow!("bad time `{s}`, expected HH:MM"))
}

// ---- execution ----

/// Resolve the environments a task should run on right now:
/// - `account_scope` present → derive profile ids from accounts.json at fire
///   time (only bound, non-banned accounts matching the scope participate);
/// - otherwise → the fixed `profile_ids` list (legacy behaviour).
pub fn resolve_profiles(task: &ScheduledTask) -> Vec<String> {
    let Some(scope) = &task.account_scope else {
        return task.profile_ids.clone();
    };
    let accounts = match crate::accounts::list() {
        Ok(list) => list,
        Err(e) => {
            eprintln!("[scheduler] {}: resolve_profiles failed: {e}", task.id);
            return Vec::new();
        }
    };
    let mut out: Vec<String> = Vec::new();
    for a in accounts {
        // A dynamic scope only drives accounts with a live environment bound.
        let Some(pid) = &a.profile_id else { continue };
        if a.status == crate::accounts::STATUS_BANNED {
            continue; // never farm a banned account
        }
        if scope.matches(&a.platform, &a.status, &a.tags) && !out.contains(pid) {
            out.push(pid.clone());
        }
    }
    out
}

/// Start the robot on every profile of the task, two at a time. Never fails
/// the caller; a profile that errors is reported in the returned list.
pub async fn run_task(task: &ScheduledTask) -> Vec<RunReport> {
    let ids = resolve_profiles(task);
    match &task.action {
        TaskAction::Robot => run_robot_on_profiles(&ids).await,
        TaskAction::Script { script_id } => run_script_on_profiles(&ids, script_id).await,
        TaskAction::Workflow {
            workflow_id,
            wait,
            wait_timeout_secs,
        } => run_workflow_on_profiles(&ids, workflow_id, *wait, *wait_timeout_secs).await,
        TaskAction::TestCase {
            case_id,
            fail_on_assertion,
        } => run_test_case_on_profiles(&ids, case_id, *fail_on_assertion).await,
    }
}

/// Run a network test case on every profile of the task, serially.
///
/// Test cases mutate the capture buffer (they clear it before the run) and
/// install interception rules, so they must not run concurrently on the same
/// profile — and profiles are independent, but keeping it serial also keeps
/// the webhook messages in a deterministic order.
async fn run_test_case_on_profiles(
    ids: &[String],
    case_id: &str,
    fail_on_assertion: bool,
) -> Vec<RunReport> {
    let mut out = Vec::new();
    for id in ids {
        let profile_id = id.clone();
        let cid = case_id.to_string();
        let report = match crate::test_case::run(&profile_id, &cid).await {
            Ok(v) => {
                let passed = v
                    .get("run")
                    .and_then(|r| r.get("passed"))
                    .and_then(|p| p.as_bool())
                    .unwrap_or(false);
                let failed = v
                    .get("run")
                    .and_then(|r| r.get("failed"))
                    .and_then(|f| f.as_u64())
                    .unwrap_or(0);
                let findings = v
                    .get("run")
                    .and_then(|r| r.get("findings"))
                    .and_then(|f| f.as_array())
                    .map(|a| a.len())
                    .unwrap_or(0);
                let error = if !passed && fail_on_assertion {
                    Some(format!("断言失败 {failed} 条（另有 {findings} 条异常发现）"))
                } else {
                    None
                };
                RunReport {
                    profile_id,
                    started: true,
                    already_running: false,
                    error,
                }
            }
            Err(e) => RunReport {
                profile_id,
                started: false,
                already_running: false,
                error: Some(format!("{e:#}")),
            },
        };
        out.push(report);
    }
    out
}

/// Launch the cookies robot on every profile, two at a time.
async fn run_robot_on_profiles(ids: &[String]) -> Vec<RunReport> {
    let sem = std::sync::Arc::new(tokio::sync::Semaphore::new(2));
    let mut handles = Vec::new();
    for id in ids {
        let permit = match sem.clone().acquire_owned().await {
            Ok(p) => p,
            Err(_) => break,
        };
        let id = id.clone();
        handles.push(tokio::spawn(async move {
            let _permit = permit;
            match crate::robot::start(&id) {
                Ok(true) => RunReport { profile_id: id, started: true, already_running: false, error: None },
                Ok(false) => RunReport { profile_id: id, started: false, already_running: true, error: None },
                Err(e) => RunReport { profile_id: id, started: false, already_running: false, error: Some(e.to_string()) },
            }
        }));
    }
    let mut out = Vec::with_capacity(handles.len());
    for h in handles {
        match h.await {
            Ok(r) => out.push(r),
            Err(e) if e.is_panic() => {
                eprintln!("[scheduler] worker panicked: {e}");
                crate::log::write_json(
                    "error",
                    "scheduler",
                    "task worker panicked; report lost",
                    Some(serde_json::json!({ "error": e.to_string() })),
                );
            }
            Err(e) => {
                eprintln!("[scheduler] worker cancelled: {e}");
            }
        }
    }
    out
}

/// Run one workflow on every profile of the task, two at a time.
///
/// Unlike a script, a workflow run reports back: `wait` blocks each slot until
/// the run settles, so a schedule with `wait` on is a queue of bounded runs
/// rather than a launcher. Off, a slot frees as soon as the run is started.
async fn run_workflow_on_profiles(
    ids: &[String],
    workflow_id: &str,
    wait: bool,
    wait_timeout_secs: u64,
) -> Vec<RunReport> {
    let sem = std::sync::Arc::new(tokio::sync::Semaphore::new(2));
    let mut handles = Vec::new();
    for id in ids {
        let permit = match sem.clone().acquire_owned().await {
            Ok(p) => p,
            Err(_) => break,
        };
        let id = id.clone();
        let workflow_id = workflow_id.to_string();
        handles.push(tokio::spawn(async move {
            let _permit = permit;
            match crate::workflow_exec::start(&workflow_id, Some(id.clone()), "schedule") {
                Ok(run_id) if wait => {
                    let timeout = wait_timeout_secs.clamp(5, 24 * 3600);
                    let outcome: Option<String> = wait_for_run(&run_id, timeout).await;
                    RunReport {
                        profile_id: id,
                        started: outcome.as_deref() == Some("success"),
                        already_running: false,
                        error: match outcome.as_deref() {
                            Some("success") => None,
                            Some(other) => Some(format!("run {run_id} {other}")),
                            None => Some(format!("run {run_id} did not settle in {timeout}s")),
                        },
                    }
                }
                Ok(_) => RunReport {
                    profile_id: id,
                    started: true,
                    already_running: false,
                    error: None,
                },
                Err(e) => RunReport {
                    profile_id: id,
                    started: false,
                    already_running: false,
                    error: Some(format!("{e:#}")),
                },
            }
        }));
    }
    let mut out = Vec::with_capacity(handles.len());
    for h in handles {
        match h.await {
            Ok(r) => out.push(r),
            Err(e) if e.is_panic() => {
                eprintln!("[scheduler] workflow worker panicked: {e}");
                crate::log::write_json(
                    "error",
                    "scheduler",
                    "workflow worker panicked; report lost",
                    Some(serde_json::json!({ "error": e.to_string() })),
                );
            }
            Err(e) => eprintln!("[scheduler] workflow worker cancelled: {e}"),
        }
    }
    out
}

/// Block until a run leaves the live registry, then read its verdict from the
/// history. `None` means it was still running when the timeout expired.
async fn wait_for_run(run_id: &str, timeout_secs: u64) -> Option<String> {
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(timeout_secs);
    loop {
        match crate::workflow_exec::state_of(run_id) {
            Some(s) if s.status == "running" => {}
            Some(s) => return Some(s.status),
            None => {
                return crate::workflow_exec::get_run(run_id)
                    .map(|r| r.status.as_str().to_string())
            }
        }
        if std::time::Instant::now() >= deadline {
            return None;
        }
        tokio::time::sleep(std::time::Duration::from_millis(500)).await;
    }
}

/// Run one saved automation script on every profile, two at a time.
async fn run_script_on_profiles(ids: &[String], script_id: &str) -> Vec<RunReport> {
    let sem = std::sync::Arc::new(tokio::sync::Semaphore::new(2));
    let mut handles = Vec::new();
    for id in ids {
        let permit = match sem.clone().acquire_owned().await {
            Ok(p) => p,
            Err(_) => break,
        };
        let id = id.clone();
        let script_id = script_id.to_string();
        handles.push(tokio::spawn(async move {
            let _permit = permit;
            match crate::scripts::start(&id, &script_id, false) {
                Ok(true) => RunReport { profile_id: id, started: true, already_running: false, error: None },
                Ok(false) => RunReport { profile_id: id, started: false, already_running: true, error: None },
                Err(e) => RunReport { profile_id: id, started: false, already_running: false, error: Some(e.to_string()) },
            }
        }));
    }
    let mut out = Vec::with_capacity(handles.len());
    for h in handles {
        match h.await {
            Ok(r) => out.push(r),
            Err(e) if e.is_panic() => {
                eprintln!("[scheduler] worker panicked: {e}");
                crate::log::write_json(
                    "error",
                    "scheduler",
                    "task worker panicked; report lost",
                    Some(serde_json::json!({ "error": e.to_string() })),
                );
            }
            Err(e) => {
                eprintln!("[scheduler] worker cancelled: {e}");
            }
        }
    }
    out
}
fn summarize(reports: &[RunReport]) -> String {
    let started = reports.iter().filter(|r| r.started).count();
    let already = reports.iter().filter(|r| r.already_running).count();
    let failed = reports.iter().filter(|r| r.error.is_some()).count();
    if reports.is_empty() {
        "no profiles".to_string()
    } else if failed > 0 {
        format!("started {started}, already running {already}, failed {failed}")
    } else {
        format!("started {started}, already running {already}")
    }
}

fn mark_ran(id: &str, reports: &[RunReport]) -> Result<()> {
    let now_utc = chrono::Utc::now().to_rfc3339();
    let today = chrono::Local::now().format("%Y-%m-%d").to_string();
    let mut g = lock_cache()?;
    ensure_loaded(&mut g);
    let tasks = g.as_mut().expect("initialized above");
    let Some(task) = tasks.iter_mut().find(|t| t.id == id) else {
        return Ok(());
    };
    task.last_run_at = Some(now_utc);
    task.last_run_date = Some(today);
    task.last_run_result = Some(summarize(reports));
    task.run_count = task.run_count.saturating_add(1);
    save_tasks(tasks)
}

/// Run + record the outcome + fire the webhook. Used by both the loop and the
/// manual "run now" API.
pub async fn execute_and_mark(task: &ScheduledTask) -> Vec<RunReport> {
    let reports = run_task(task).await;
    if let Err(e) = mark_ran(&task.id, &reports) {
        eprintln!("[scheduler] {}: mark_ran failed: {e}", task.id);
    }
    let action = match &task.action {
        TaskAction::Robot => "robot".to_string(),
        TaskAction::Script { script_id } => format!("script:{script_id}"),
        TaskAction::Workflow { workflow_id, .. } => format!("workflow:{workflow_id}"),
        TaskAction::TestCase { case_id, .. } => format!("testcase:{case_id}"),
    };
    crate::webhook::fire(
        "schedule.triggered",
        json!({
            "schedule_id": task.id,
            "schedule_name": task.name,
            "action": action,
            "profile_ids": task.profile_ids,
            "started": reports.iter().filter(|r| r.started).count(),
            "already_running": reports.iter().filter(|r| r.already_running).count(),
            "failed": reports.iter().filter(|r| r.error.is_some()).count(),
        }),
    );
    // Proactive health scan after each run: new cookie-expiry / failing
    // proxy alerts are pushed through the webhook immediately.
    crate::alerts::fire_health_alerts();
    reports
}

/// Run a task right now, even when disabled, and record it.
pub async fn run_now(id: &str) -> Result<Vec<RunReport>> {
    let task = list()?
        .into_iter()
        .find(|t| t.id == id)
        .ok_or_else(|| anyhow!("no schedule `{id}`"))?;
    Ok(execute_and_mark(&task).await)
}

// ---- background loop ----

static LOOP_STARTED: std::sync::Once = std::sync::Once::new();

/// Start the scheduler tick once. Safe to call from anywhere in the app; the
/// Tauri async runtime is already up by the time profiles can run.
pub fn ensure_running() {
    LOOP_STARTED.call_once(|| {
        tauri::async_runtime::spawn(loop_fn());
    });
}

async fn loop_fn() {
    eprintln!("[scheduler] loop started");
    loop {
        tokio::time::sleep(std::time::Duration::from_secs(2)).await;
        // Supervisor pattern: each tick runs in its own task. A panic inside
        // the tick surfaces as a JoinError instead of unwinding through and
        // killing the loop itself; the loop just starts the next tick, so the
        // scheduler self-heals instead of dying silently.
        if let Err(e) = tokio::spawn(tick()).await {
            if e.is_panic() {
                eprintln!("[scheduler] tick panicked: {e}");
                crate::log::write_json(
                    "error",
                    "scheduler",
                    "tick panicked; supervisor continues",
                    Some(serde_json::json!({ "error": e.to_string() })),
                );
                // Back off so a deterministically panicking tick cannot spin.
                tokio::time::sleep(std::time::Duration::from_secs(15)).await;
            } else {
                eprintln!("[scheduler] tick cancelled: {e}");
            }
        }
    }
}

async fn tick() {
    let tasks = match list() {
        Ok(t) => t,
        Err(e) => {
            eprintln!("[scheduler] list failed: {e}");
            return;
        }
    };
    let now = chrono::Local::now();
    for task in tasks {
        if is_due(&task, &now) {
            eprintln!(
                "[scheduler] firing {name} ({id})",
                name = task.name,
                id = task.id
            );
            execute_and_mark(&task).await;
        }
    }
    // Autonomous weekly 养号 report (Settings → report_schedule). Fires
    // at most once per week and re-arms on restart.
    crate::alerts::maybe_fire_scheduled_report(&now);
}

#[cfg(test)]
mod tests {
    use super::*;

    fn scope(platforms: &[&str], statuses: &[&str], tags: &[&str]) -> AccountScope {
        AccountScope {
            platforms: platforms.iter().map(|s| s.to_string()).collect(),
            statuses: statuses.iter().map(|s| s.to_string()).collect(),
            tags: tags.iter().map(|s| s.to_string()).collect(),
        }
    }

    fn tags(v: &[&str]) -> Vec<String> {
        v.iter().map(|s| s.to_string()).collect()
    }

    #[test]
    fn empty_scope_matches_everything() {
        let s = AccountScope::default();
        assert!(s.matches("facebook", "stable", &tags(&["a", "b"])));
        assert!(s.matches("other", "new", &[]));
    }

    #[test]
    fn platform_scope_filters() {
        let s = scope(&["facebook"], &[], &[]);
        assert!(s.matches("facebook", "new", &[]));
        assert!(!s.matches("google", "new", &[]));
    }

    #[test]
    fn status_scope_filters() {
        let s = scope(&[], &["stable", "warming"], &[]);
        assert!(s.matches("tiktok", "stable", &[]));
        assert!(!s.matches("tiktok", "banned", &[]));
        assert!(!s.matches("tiktok", "new", &[]));
    }

    #[test]
    fn tag_scope_matches_any() {
        let s = scope(&[], &[], &["high-priority"]);
        assert!(s.matches("amazon", "new", &tags(&["low", "high-priority"])));
        assert!(!s.matches("amazon", "new", &tags(&["low"])));
    }

    #[test]
    fn combined_scope_requires_all_dimensions() {
        let s = scope(&["facebook"], &["stable"], &["spring-2026"]);
        assert!(s.matches("facebook", "stable", &tags(&["spring-2026"])));
        assert!(!s.matches("facebook", "risk", &tags(&["spring-2026"])));
        assert!(!s.matches("google", "stable", &tags(&["spring-2026"])));
        assert!(!s.matches("facebook", "stable", &tags(&[])));
    }
}
