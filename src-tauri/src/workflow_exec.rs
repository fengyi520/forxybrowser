// RPA workflow executor (工作流执行引擎).
//
// Walks the graph from the trigger, running one node at a time and selecting
// the next edge from the port the node reported. The three things a flat step
// list cannot do are the reason this exists:
//
//   * **Branches.** `if` and `element_exists` report `true` or `false`; the
//     executor follows the matching edge. A node that fails prefers its
//     `failure` edge over stopping the run.
//   * **Loops.** `loop_data` / `loop_times` / `loop_elements` / `while` push a
//     frame and jump into their `body` edge. When a chain runs out of outgoing
//     edges the executor resumes the innermost frame — so the body needs no
//     "jump back" edge, and a loop reads like a loop on the canvas.
//   * **State that outlives one step.** Variables persist across the run, so a
//     code fetched from a mailbox on node 4 is still there on node 30.
//
// Two guard rails matter for an unattended run: a global step ceiling and a
// per-loop iteration cap. Both turn "the graph loops forever" into a failed run
// with a reason, instead of a job that never finishes.
//
// Runs execute detached (one per profile) and publish progress as `workflow-run`
// events; the finished record is appended to `workflow_runs.json`. Only the
// newest runs are kept, because the history is for "what did the last batch
// do", not for archival.

use anyhow::{Context, Result};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};

use crate::store;
use crate::workflow::{self, Node, Port, Workflow};

/// Hard ceiling on nodes visited in one run. A graph with a `while` loop that
/// never converges would otherwise run until the app is closed.
const MAX_STEPS: usize = 20_000;
/// Default per-loop iteration cap when a loop node leaves `max` empty.
const DEFAULT_LOOP_MAX: usize = 1_000;
/// How many finished runs to keep on disk.
const HISTORY_LIMIT: usize = 500;

// ---- records ----

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RunStatus {
    Running,
    Success,
    Failed,
    Cancelled,
}

impl Default for RunStatus {
    fn default() -> Self {
        RunStatus::Running
    }
}

impl RunStatus {
    pub fn as_str(&self) -> &'static str {
        match self {
            RunStatus::Running => "running",
            RunStatus::Success => "success",
            RunStatus::Failed => "failed",
            RunStatus::Cancelled => "cancelled",
        }
    }
}

/// One node's turn in a run: what went in, what came out, how long it took.
#[derive(Debug, Clone, Serialize, Deserialize, Default)]
#[serde(default)]
pub struct NodeRun {
    pub node_id: String,
    pub title: String,
    pub kind: String,
    /// "ok" | "failed" | "skipped"
    pub status: String,
    /// Which output port the run left through.
    pub port: String,
    pub started_at: String,
    pub duration_ms: u64,
    /// Params after variable substitution (secrets masked).
    pub input: Value,
    pub output: Value,
    pub error: String,
    pub url: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
#[serde(default)]
pub struct RunRecord {
    pub id: String,
    pub workflow_id: String,
    pub workflow_name: String,
    pub version: u32,
    pub profile_id: Option<String>,
    /// "manual" | "schedule" | "workflow" | "agent"
    pub trigger: String,
    pub status: RunStatus,
    pub started_at: String,
    pub finished_at: Option<String>,
    pub duration_ms: u64,
    pub steps: Vec<NodeRun>,
    pub error: String,
    pub failed_node_id: String,
    /// Final variable values, secrets masked.
    pub variables: serde_json::Map<String, Value>,
    pub log: Vec<String>,
    /// Rows collected into the default table.
    pub rows: usize,
}

/// Live progress for one running run.
#[derive(Debug, Clone, Serialize, Deserialize, Default)]
pub struct RunState {
    pub run_id: String,
    pub workflow_id: String,
    pub workflow_name: String,
    pub profile_id: Option<String>,
    pub status: String,
    pub node_id: String,
    pub node_title: String,
    pub step_index: usize,
    pub step_total: usize,
    pub started_at: String,
    pub error: String,
    pub log: Vec<String>,
    pub paused: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
pub struct RunFilter {
    pub workflow_id: String,
    pub profile_id: String,
    pub status: String,
    pub limit: usize,
}

#[derive(Debug, Default, Serialize, Deserialize)]
struct RunStore {
    #[serde(default)]
    runs: Vec<RunRecord>,
}

pub fn history_path() -> Result<PathBuf> {
    Ok(store::config_root()?.join("workflow_runs.json"))
}

fn load_history() -> Result<RunStore> {
    let p = history_path()?;
    if !p.exists() {
        return Ok(RunStore::default());
    }
    let body = crate::vault::read_text(&p)
        .or_else(|_| std::fs::read_to_string(&p))
        .unwrap_or_default();
    store::parse_json_or_backup(&p, &body)
}

fn save_history(s: &RunStore) -> Result<()> {
    let body = serde_json::to_string_pretty(s)?;
    crate::vault::write_text(&history_path()?, &body)?;
    Ok(())
}

/// Newest first, filtered.
pub fn history(filter: RunFilter) -> Vec<RunRecord> {
    let mut runs = load_history().map(|s| s.runs).unwrap_or_default();
    runs.retain(|r| {
        (filter.workflow_id.is_empty() || r.workflow_id == filter.workflow_id)
            && (filter.profile_id.is_empty()
                || r.profile_id.as_deref() == Some(filter.profile_id.as_str()))
            && (filter.status.is_empty() || r.status.as_str() == filter.status)
    });
    runs.sort_by(|a, b| b.started_at.cmp(&a.started_at));
    runs.truncate(filter.limit.clamp(1, HISTORY_LIMIT));
    runs
}

pub fn get_run(run_id: &str) -> Option<RunRecord> {
    load_history()
        .ok()?
        .runs
        .into_iter()
        .find(|r| r.id == run_id)
}

pub fn clear_history(workflow_id: &str) -> Result<usize> {
    let mut st = load_history()?;
    let before = st.runs.len();
    if workflow_id.is_empty() {
        st.runs.clear();
    } else {
        st.runs.retain(|r| r.workflow_id != workflow_id);
    }
    let removed = before - st.runs.len();
    if removed > 0 {
        save_history(&st)?;
    }
    Ok(removed)
}

fn push_run(rec: RunRecord) -> Result<()> {
    let mut st = load_history()?;
    st.runs.push(rec);
    if st.runs.len() > HISTORY_LIMIT {
        // Oldest first, so trim from the front after a stable sort.
        st.runs.sort_by(|a, b| a.started_at.cmp(&b.started_at));
        let drop = st.runs.len() - HISTORY_LIMIT;
        st.runs.drain(..drop);
    }
    save_history(&st)
}

// ---- live runs ----

struct RunControl {
    cancel: AtomicBool,
    pause: AtomicBool,
    state: Mutex<RunState>,
}

impl RunControl {
    fn new(state: RunState) -> Arc<Self> {
        Arc::new(Self {
            cancel: AtomicBool::new(false),
            pause: AtomicBool::new(false),
            state: Mutex::new(state),
        })
    }

    fn set(&self, f: impl FnOnce(&mut RunState)) {
        if let Ok(mut g) = self.state.lock() {
            f(&mut g);
        }
    }

    fn snapshot(&self) -> RunState {
        self.state
            .lock()
            .map(|g| g.clone())
            .unwrap_or_default()
    }
}

/// run_id → control, plus the reverse index so a profile cannot run two
/// workflows at once (the same rule `scripts.rs` applies to scripts).
fn registry() -> &'static Mutex<HashMap<String, Arc<RunControl>>> {
    static R: std::sync::OnceLock<Mutex<HashMap<String, Arc<RunControl>>>> =
        std::sync::OnceLock::new();
    R.get_or_init(|| Mutex::new(HashMap::new()))
}

/// Live state for every run in flight.
pub fn running() -> Vec<RunState> {
    registry()
        .lock()
        .map(|g| g.values().map(|c| c.snapshot()).collect())
        .unwrap_or_default()
}

pub fn state_of(run_id: &str) -> Option<RunState> {
    registry()
        .lock()
        .ok()?
        .get(run_id)
        .map(|c| c.snapshot())
}

/// The run currently driving a profile, if any.
pub fn run_for_profile(profile_id: &str) -> Option<RunState> {
    running()
        .into_iter()
        .find(|s| s.profile_id.as_deref() == Some(profile_id))
}

pub fn cancel(run_id: &str) -> Result<()> {
    let g = registry().lock().unwrap_or_else(|p| p.into_inner());
    let Some(ctl) = g.get(run_id) else {
        anyhow::bail!("run not found or already finished: {run_id}");
    };
    ctl.cancel.store(true, Ordering::SeqCst);
    // A paused run has to be un-paused to notice the cancellation.
    ctl.pause.store(false, Ordering::SeqCst);
    Ok(())
}

pub fn set_paused(run_id: &str, paused: bool) -> Result<()> {
    let g = registry().lock().unwrap_or_else(|p| p.into_inner());
    let Some(ctl) = g.get(run_id) else {
        anyhow::bail!("run not found or already finished: {run_id}");
    };
    ctl.pause.store(paused, Ordering::SeqCst);
    ctl.set(|s| s.paused = paused);
    Ok(())
}

fn emit(state: &RunState) {
    use tauri::Emitter;
    if let Some(w) = crate::main_window() {
        let _ = w.emit("workflow-run", state);
    }
}

// ---- start ----

/// Start a workflow. Returns the run id immediately; the run proceeds detached.
///
/// `profile_id` may be empty, in which case the trigger node's `profile_id`
/// param decides, and a workflow with neither is refused — a browser flow with
/// no browser is not something to fail halfway through.
pub fn start(
    workflow_id: &str,
    profile_id: Option<String>,
    trigger: &str,
) -> Result<String> {
    let Some(wf) = workflow::get(workflow_id)? else {
        anyhow::bail!("workflow not found: {workflow_id}");
    };
    if wf.nodes.is_empty() {
        anyhow::bail!("`{}` has no nodes to run", wf.name);
    }
    let v = workflow::validate(&wf);
    if !v.ok {
        let first = v
            .issues
            .iter()
            .find(|i| i.severity == "error")
            .map(|i| {
                if i.node_title.is_empty() {
                    i.message.clone()
                } else {
                    format!("{}: {}", i.node_title, i.message)
                }
            })
            .unwrap_or_else(|| "validation failed".into());
        anyhow::bail!("`{}` cannot run — {first}", wf.name);
    }

    let resolved_profile = resolve_profile(&wf, profile_id)?;
    if let Some(pid) = resolved_profile.as_deref() {
        if let Some(existing) = run_for_profile(pid) {
            anyhow::bail!(
                "{} is already running `{}` ({}); stop it first",
                pid,
                existing.workflow_name,
                existing.run_id
            );
        }
    }

    let run_id = uuid::Uuid::new_v4().simple().to_string();
    let state = RunState {
        run_id: run_id.clone(),
        workflow_id: wf.id.clone(),
        workflow_name: wf.name.clone(),
        profile_id: resolved_profile.clone(),
        status: "running".into(),
        started_at: chrono::Utc::now().to_rfc3339(),
        step_total: wf.nodes.len(),
        ..Default::default()
    };
    let ctl = RunControl::new(state.clone());
    registry()
        .lock()
        .unwrap_or_else(|p| p.into_inner())
        .insert(run_id.clone(), ctl.clone());
    emit(&state);

    let trigger = trigger.to_string();
    let task_run_id = run_id.clone();
    crate::spawn::detach(async move {
        let outcome = execute(wf, task_run_id.clone(), resolved_profile, trigger, ctl.clone()).await;
        if let Err(e) = outcome {
            let msg = format!("{e:#}");
            eprintln!("[workflow] run {task_run_id} aborted: {msg}");
            ctl.set(|s| {
                s.status = "failed".into();
                s.error = msg;
            });
        }
        let final_state = ctl.snapshot();
        emit(&final_state);
        registry()
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .remove(&task_run_id);
    });
    Ok(run_id)
}

/// Which environment a run should drive.
fn resolve_profile(_wf: &Workflow, requested: Option<String>) -> Result<Option<String>> {
    let requested = requested.filter(|s| !s.trim().is_empty());
    if let Some(pid) = requested {
        if crate::profile::load_raw(&pid).is_err() {
            anyhow::bail!("environment not found: {pid}");
        }
        return Ok(Some(pid));
    }
    // No environment asked for: the run still starts. The browser nodes will
    // reject a missing CDP session with a clear message, which is better than
    // refusing to run a workflow that only calls an API and sends a mail.
    Ok(None)
}

// ---- the walk ----

struct LoopFrame {
    node_id: String,
    /// Row-per-iteration payload. A `while` frame carries counters only: its
    /// condition, not the list, decides when to stop.
    items: Vec<Value>,
    index: usize,
    item_var: String,
    index_var: String,
    max: usize,
    /// `while` only: re-evaluated before every iteration.
    condition: Option<(String, String, String)>,
}

/// Everything a single run carries while it walks the graph.
struct Exec {
    wf: Workflow,
    run_id: String,
    profile_id: Option<String>,
    trigger: String,
    vars: serde_json::Map<String, Value>,
    log: Vec<String>,
    steps: Vec<NodeRun>,
    loops: Vec<LoopFrame>,
    visited: usize,
    ctl: Arc<RunControl>,
    /// The mailbox this run rented, when it did — the default for later nodes.
    rented_mailbox: Option<String>,
    /// Result of the last node, exposed to `{{last}}` for quick debugging.
    last_output: Value,
}

/// A node's verdict: which port to leave by, plus the output to record.
struct NodeOutcome {
    port: Port,
    output: Value,
    /// Node-level failure detail, recorded but not necessarily fatal — a
    /// `failure` edge turns it into a branch.
    error: String,
}

impl NodeOutcome {
    fn ok(output: Value) -> Self {
        Self {
            port: Port::Out,
            output,
            error: String::new(),
        }
    }

    fn branch(port: Port, output: Value) -> Self {
        Self {
            port,
            output,
            error: String::new(),
        }
    }

    fn failed(msg: impl Into<String>) -> Self {
        Self {
            port: Port::Failure,
            output: Value::Null,
            error: msg.into(),
        }
    }
}

impl Exec {
    fn resolved(&self, template: &str) -> String {
        substitute(template, &self.vars)
    }

    /// A string param, resolved. A param the node never set falls back to the
    /// catalog's declared default, so the executor and the designer agree on
    /// what an untouched field means (`log.level` is "info", not "").
    fn param_str(&self, node: &Node, key: &str) -> String {
        let raw = match node.params.get(key) {
            Some(Value::String(s)) => s.clone(),
            Some(Value::Null) | None => field_default(&node.kind, key).unwrap_or("").to_string(),
            Some(other) => stringify(other),
        };
        self.resolved(&raw)
    }

    fn param_raw(&self, node: &Node, key: &str) -> String {
        node.params
            .get(key)
            .and_then(|v| v.as_str())
            .unwrap_or_default()
            .to_string()
    }

    fn param_num(&self, node: &Node, key: &str, default: f64) -> f64 {
        match node.params.get(key) {
            Some(Value::Number(n)) => n.as_f64().unwrap_or(default),
            // An untouched or blank field takes the catalog default when it
            // declares one, and the caller's default otherwise.
            Some(Value::String(s)) => {
                let resolved = self.resolved(s);
                let text = resolved.trim();
                if text.is_empty() {
                    field_default(&node.kind, key)
                        .and_then(|d| d.trim().parse().ok())
                        .unwrap_or(default)
                } else {
                    text.parse().unwrap_or(default)
                }
            }
            None => field_default(&node.kind, key)
                .and_then(|d| d.trim().parse().ok())
                .unwrap_or(default),
            _ => default,
        }
    }

    fn param_u64(&self, node: &Node, key: &str, default: u64) -> u64 {
        let v = self.param_num(node, key, default as f64);
        if v.is_finite() && v >= 0.0 {
            v as u64
        } else {
            default
        }
    }

    fn param_bool(&self, node: &Node, key: &str, default: bool) -> bool {
        match node.params.get(key) {
            Some(Value::Bool(b)) => *b,
            Some(Value::String(s)) => match s.trim().to_ascii_lowercase().as_str() {
                "true" | "1" | "yes" | "on" => true,
                "false" | "0" | "no" | "off" | "" => false,
                _ => default,
            },
            Some(Value::Number(n)) => n.as_f64().unwrap_or(0.0) != 0.0,
            _ => default,
        }
    }

    fn set_var(&mut self, key: &str, value: Value) {
        let key = key.trim();
        if key.is_empty() {
            return;
        }
        self.vars.insert(key.to_string(), value);
    }

    /// A variable's value, resolving `a.b[0].c` into the JSON it holds.
    fn lookup(&self, path: &str) -> Option<Value> {
        let path = path.trim();
        if path.is_empty() {
            return None;
        }
        let mut parts = path.split('.');
        let head = parts.next()?;
        let mut cur = self.vars.get(head)?.clone();
        for part in parts {
            // `items[2]` / `items` in one segment.
            let (name, indices) = split_indices(part);
            if !name.is_empty() {
                cur = cur.get(name)?.clone();
            }
            for idx in indices {
                cur = cur.get(idx)?.clone();
            }
        }
        Some(cur)
    }

    fn push_log(&mut self, line: String) {
        // Bounded: a 20 000-step run must not accumulate a log that cannot be
        // written back.
        if self.log.len() < 2_000 {
            self.log.push(line.clone());
        }
        self.ctl.set(|s| {
            if s.log.len() < 200 {
                s.log.push(line);
            }
        });
    }

    fn cancelled(&self) -> bool {
        self.ctl.cancel.load(Ordering::SeqCst)
    }

    /// Block while the run is paused, and report cancellation that arrives
    /// during the pause.
    async fn checkpoint(&self) -> bool {
        while self.ctl.pause.load(Ordering::SeqCst) {
            if self.cancelled() {
                return false;
            }
            tokio::time::sleep(std::time::Duration::from_millis(200)).await;
        }
        !self.cancelled()
    }

    fn profile(&self) -> Result<&str> {
        self.profile_id
            .as_deref()
            .context("this node needs an environment, but the run has none — set one on the trigger node")
    }
}

async fn execute(
    wf: Workflow,
    run_id: String,
    profile_id: Option<String>,
    trigger: String,
    ctl: Arc<RunControl>,
) -> Result<()> {
    let started = std::time::Instant::now();
    let started_at = chrono::Utc::now().to_rfc3339();

    let mut vars = serde_json::Map::new();
    for v in &wf.variables {
        vars.insert(v.key.clone(), v.value.clone());
    }
    vars.insert("run_id".into(), json!(run_id));
    vars.insert(
        "workflow_id".into(),
        json!(wf.id),
    );
    vars.insert("workflow_name".into(), json!(wf.name));
    if let Some(p) = &profile_id {
        vars.insert("profile_id".into(), json!(p));
    }
    vars.insert("trigger".into(), json!(trigger));

    let mut ex = Exec {
        visited: 0,
        wf,
        run_id: run_id.clone(),
        profile_id: profile_id.clone(),
        trigger,
        vars,
        log: Vec::new(),
        steps: Vec::new(),
        loops: Vec::new(),
        ctl: ctl.clone(),
        rented_mailbox: None,
        last_output: Value::Null,
    };

    crate::webhook::fire(
        "workflow.started",
        json!({
            "run_id": run_id,
            "workflow_id": ex.wf.id,
            "workflow_name": ex.wf.name,
            "profile_id": profile_id,
            "trigger": ex.trigger,
            "nodes": ex.wf.nodes.len(),
        }),
    );

    let outcome = walk(&mut ex).await;
    let duration = started.elapsed().as_millis() as u64;

    let (status, error, failed_node) = match outcome {
        Walk::Done => (RunStatus::Success, String::new(), String::new()),
        Walk::Failed { node_id, message } => (RunStatus::Failed, message, node_id),
        Walk::Cancelled => (RunStatus::Cancelled, "cancelled".into(), String::new()),
    };

    let secrets = secret_keys(&ex.wf);
    let masked = mask_vars(&ex.vars, &secrets);
    let rows = ex
        .vars
        .get("rows")
        .and_then(|v| v.as_array())
        .map(|a| a.len())
        .unwrap_or(0);

    let mut record = RunRecord {
        id: run_id.clone(),
        workflow_id: ex.wf.id.clone(),
        workflow_name: ex.wf.name.clone(),
        version: ex.wf.version,
        profile_id: profile_id.clone(),
        trigger: ex.trigger.clone(),
        status,
        started_at,
        finished_at: Some(chrono::Utc::now().to_rfc3339()),
        duration_ms: duration,
        steps: ex.steps.clone(),
        error: error.clone(),
        failed_node_id: failed_node,
        variables: masked,
        log: ex.log.clone(),
        rows,
    };

    // Scrubbed once, at the end, over the whole record: a node's recorded
    // input is a verbatim copy of its params, so masking has to happen after
    // every node has had its turn.
    scrub_record(&mut record, &secret_values(&ex.wf, &ex.vars));

    let result_label = match status {
        RunStatus::Success => "success".to_string(),
        RunStatus::Cancelled => "cancelled".to_string(),
        _ => format!("failed: {error}"),
    };
    let _ = workflow::mark_ran(&ex.wf.id, &result_label);
    if let Err(e) = push_run(record) {
        eprintln!("[workflow] could not persist run {run_id}: {e:#}");
    }
    ctl.set(|s| {
        s.status = status.as_str().into();
        s.error = error.clone();
    });
    crate::notify_store_changed("workflows");

    crate::webhook::fire(
        if status == RunStatus::Success {
            "workflow.finished"
        } else {
            "workflow.failed"
        },
        json!({
            "run_id": run_id,
            "workflow_id": ex.wf.id,
            "workflow_name": ex.wf.name,
            "profile_id": profile_id,
            "status": status.as_str(),
            "duration_ms": duration,
            "steps": ex.steps.len(),
            "error": error,
            "rows": rows,
        }),
    );

    eprintln!(
        "[workflow] {} `{}` {:?} in {duration}ms ({} steps, {rows} rows)",
        run_id,
        ex.wf.name,
        status,
        ex.steps.len()
    );
    Ok(())
}

enum Walk {
    Done,
    Failed { node_id: String, message: String },
    Cancelled,
}

async fn walk(ex: &mut Exec) -> Walk {
    let Some(entry) = ex.wf.entry() else {
        return Walk::Failed {
            node_id: String::new(),
            message: "the workflow has no entry node".into(),
        };
    };
    let mut current = entry.id.clone();

    loop {
        if !ex.checkpoint().await {
            return Walk::Cancelled;
        }
        ex.visited += 1;
        if ex.visited > MAX_STEPS {
            return Walk::Failed {
                node_id: current,
                message: format!(
                    "stopped after {MAX_STEPS} nodes — the graph looks like it loops without converging"
                ),
            };
        }

        let Some(node) = ex.wf.node(&current).cloned() else {
            return Walk::Failed {
                node_id: current.clone(),
                message: format!("edge points at a node that does not exist: {current}"),
            };
        };

        // A disabled node is a pass-through: the run continues where its `out`
        // edge leads, and the record says it was skipped.
        if node.disabled {
            let title = node_title(&node);
            ex.steps.push(NodeRun {
                node_id: node.id.clone(),
                title,
                kind: node.kind.clone(),
                status: "skipped".into(),
                ..Default::default()
            });
            match ex.advance(&node.id, Port::Out) {
                Some(next) => {
                    current = next;
                    continue;
                }
                None => match finish_chain(ex) {
                    ChainEnd::Done => return Walk::Done,
                    ChainEnd::Jump(next) => {
                        current = next;
                        continue;
                    }
                },
            }
        }

        let title = node_title(&node);
        ex.ctl.set(|s| {
            s.node_id = node.id.clone();
            s.node_title = title.clone();
            s.step_index = ex.steps.len() + 1;
        });

        let started_at = chrono::Utc::now().to_rfc3339();
        let t0 = std::time::Instant::now();
        let outcome = run_node(ex, &node).await;
        let duration_ms = t0.elapsed().as_millis() as u64;

        let url = if ex.profile_id.is_some() {
            current_url(ex).await
        } else {
            String::new()
        };
        let input = mask_value(
            &Value::Object(resolve_params(&node, &ex.vars)),
            &secret_keys(&ex.wf),
        );
        ex.last_output = outcome.output.clone();
        ex.steps.push(NodeRun {
            node_id: node.id.clone(),
            title: title.clone(),
            kind: node.kind.clone(),
            status: if outcome.error.is_empty() {
                "ok".into()
            } else {
                "failed".into()
            },
            port: outcome.port.as_str().into(),
            started_at,
            duration_ms,
            input,
            output: mask_value(&outcome.output, &secret_keys(&ex.wf)),
            error: outcome.error.clone(),
            url,
        });

        if ex.cancelled() {
            return Walk::Cancelled;
        }

        // Where to go next.
        let next = ex.advance(&node.id, outcome.port);

        // A control node that reports a branch port with nothing wired to it
        // ends the run rather than silently continuing on `out` — an unwired
        // `true` arm is a graph mistake, and guessing would hide it.
        if next.is_none() {
            if !outcome.error.is_empty() {
                // A failure with no `failure` edge stops the run: silently
                // continuing past a failed step is how a batch produces
                // plausible-looking garbage.
                return Walk::Failed {
                    node_id: node.id.clone(),
                    message: format!("{title}: {}", outcome.error),
                };
            }
            match finish_chain(ex) {
                ChainEnd::Done => return Walk::Done,
                ChainEnd::Jump(next) => {
                    current = next;
                    continue;
                }
            }
        }
        current = next.expect("checked above");
    }
}

/// A chain ran out of outgoing edges. Resume the innermost loop, or end.
///
/// This is what lets a loop body go without a "jump back" edge: reaching the
/// end of the body *is* the signal to take the next iteration.
fn finish_chain(ex: &mut Exec) -> ChainEnd {
    loop {
        let Some(idx) = ex.loops.len().checked_sub(1) else {
            return ChainEnd::Done;
        };
        let loop_id = ex.loops[idx].node_id.clone();
        let item_var = ex.loops[idx].item_var.clone();
        let index_var = ex.loops[idx].index_var.clone();
        let condition = ex.loops[idx].condition.clone();
        let max = ex.loops[idx].max;
        let index = ex.loops[idx].index + 1;
        ex.loops[idx].index = index;

        // A `while` frame re-checks its condition before every iteration, so it
        // stops before its iteration cap once the condition turns false.
        let still_true = match &condition {
            Some((left, op, right)) => {
                let l = ex.resolved(left);
                let r = ex.resolved(right);
                compare(&l, op, &r)
            }
            None => true,
        };
        if index < max && still_true {
            if condition.is_none() {
                let item = ex.loops[idx].items.get(index).cloned().unwrap_or(Value::Null);
                ex.set_var(&item_var, item);
            }
            if !index_var.is_empty() {
                ex.set_var(&index_var, json!(index));
            }
            if let Some(next) = ex.advance(&loop_id, Port::Body) {
                return ChainEnd::Jump(next);
            }
            // No `body` edge: nothing to run per iteration, so keep counting.
            continue;
        }

        let done = ex.advance(&loop_id, Port::Done);
        ex.loops.pop();
        match done {
            Some(next) => return ChainEnd::Jump(next),
            // No `done` edge: fall through to the enclosing loop.
            None => continue,
        }
    }
}

enum ChainEnd {
    Done,
    Jump(String),
}

impl Exec {
    /// The next node after `from`, leaving by `port`.
    ///
    /// The port must match exactly. In particular a failure does NOT fall back
    /// to the node's `out` edge: silently continuing past a step that failed is
    /// how a batch produces plausible-looking garbage at scale. A node that
    /// wants to continue after an error wires its own `failure` edge.
    fn advance(&self, from: &str, port: Port) -> Option<String> {
        self.wf
            .edges
            .iter()
            .find(|e| e.from == from && e.from_port == port)
            .map(|e| e.to.clone())
    }
}


fn node_title(node: &Node) -> String {
    if node.title.trim().is_empty() {
        workflow::node_label(&node.kind)
    } else {
        node.title.clone()
    }
}

async fn current_url(ex: &Exec) -> String {
    let Some(p) = ex.profile_id.as_deref() else {
        return String::new();
    };
    match crate::cdp_min::evaluate(p, "location.href").await {
        Ok(Value::String(s)) => s,
        _ => String::new(),
    }
}

// ---- variable templating ----

/// Replace `{{name}}` / `{{name.path[0]}}` with the variable's value.
///
/// An unknown name is left as written: a typo should be visible in the output
/// and in the run record, not silently become an empty string that then gets
/// typed into a form.
pub fn substitute(template: &str, vars: &serde_json::Map<String, Value>) -> String {
    if !template.contains("{{") {
        return template.to_string();
    }
    let mut out = String::with_capacity(template.len());
    let mut rest = template;
    while let Some(start) = rest.find("{{") {
        out.push_str(&rest[..start]);
        let after = &rest[start + 2..];
        let Some(end) = after.find("}}") else {
            out.push_str(&rest[start..]);
            return out;
        };
        let name = after[..end].trim();
        match lookup_in(vars, name) {
            Some(v) => out.push_str(&stringify(&v)),
            None => {
                out.push_str("{{");
                out.push_str(&after[..end]);
                out.push_str("}}");
            }
        }
        rest = &after[end + 2..];
    }
    out.push_str(rest);
    out
}

fn lookup_in(vars: &serde_json::Map<String, Value>, path: &str) -> Option<Value> {
    if path.is_empty() {
        return None;
    }
    let mut parts = path.split('.');
    let head = parts.next()?;
    let mut cur = vars.get(head)?.clone();
    for part in parts {
        let (name, indices) = split_indices(part);
        if !name.is_empty() {
            cur = cur.get(name)?.clone();
        }
        for idx in indices {
            cur = cur.get(idx)?.clone();
        }
    }
    Some(cur)
}

/// `items[2][3]` → ("items", [2, 3]).
fn split_indices(seg: &str) -> (String, Vec<usize>) {
    let Some(open) = seg.find('[') else {
        return (seg.to_string(), Vec::new());
    };
    let name = seg[..open].to_string();
    let mut indices = Vec::new();
    let mut rest = &seg[open..];
    while let Some(o) = rest.find('[') {
        let Some(c) = rest[o..].find(']') else { break };
        if let Ok(i) = rest[o + 1..o + c].trim().parse::<usize>() {
            indices.push(i);
        }
        rest = &rest[o + c + 1..];
    }
    (name, indices)
}

/// A catalog field's declared default, or None when the kind or field is
/// unknown. The palette shows these values, so the run must honour them.
fn field_default(kind: &str, key: &str) -> Option<&'static str> {
    workflow::node_spec(kind)?
        .fields
        .iter()
        .find(|f| f.key == key)
        .map(|f| f.default)
}

/// A value as the text a node would type: strings verbatim, everything else
/// compact JSON.
fn stringify(v: &Value) -> String {
    match v {
        Value::Null => String::new(),
        Value::String(s) => s.clone(),
        Value::Bool(b) => b.to_string(),
        Value::Number(n) => n.to_string(),
        other => serde_json::to_string(other).unwrap_or_default(),
    }
}

// ---- secret masking ----

/// Keys the run record must not write in the clear: anything the author flagged
/// as a secret, plus anything whose name says so.
fn secret_keys(wf: &Workflow) -> std::collections::HashSet<String> {
    let mut out: std::collections::HashSet<String> = wf
        .variables
        .iter()
        .filter(|v| v.secret)
        .map(|v| v.key.clone())
        .collect();
    for v in &wf.variables {
        if looks_secret(&v.key) {
            out.insert(v.key.clone());
        }
    }
    out
}

fn looks_secret(key: &str) -> bool {
    let k = key.to_ascii_lowercase();
    ["password", "passwd", "secret", "token", "api_key", "apikey", "credential", "auth"]
        .iter()
        .any(|needle| k.contains(needle))
}

fn mask_vars(
    vars: &serde_json::Map<String, Value>,
    secrets: &std::collections::HashSet<String>,
) -> serde_json::Map<String, Value> {
    vars.iter()
        .map(|(k, v)| {
            if secrets.contains(k) || looks_secret(k) {
                (k.clone(), json!("***"))
            } else {
                (k.clone(), v.clone())
            }
        })
        .collect()
}

/// The *text* of every secret value the run holds.
///
/// Masking by key name covers `{"password": "x"}`. It does not cover
/// `{"key": "api_token", "value": "x"}`, which is exactly how a `set_variable`
/// node records what it assigned — the secret sits under a param called
/// `value`, next to a param that merely *names* it. Collecting the values
/// themselves and redacting them wherever they appear closes that hole, and
/// also covers a secret that a `log` node printed.
fn secret_values(wf: &Workflow, vars: &serde_json::Map<String, Value>) -> Vec<String> {
    let flagged = secret_keys(wf);
    let mut out: Vec<String> = Vec::new();
    for (k, v) in vars {
        if !flagged.contains(k) && !looks_secret(k) {
            continue;
        }
        if let Value::String(text) = v {
            // Short values would redact half the record; a real credential is
            // never two characters.
            if text.chars().count() >= 4 && !out.contains(text) {
                out.push(text.clone());
            }
        }
    }
    out
}

fn scrub_text(text: &str, secrets: &[String]) -> String {
    let mut out = text.to_string();
    for secret in secrets {
        if out.contains(secret.as_str()) {
            out = out.replace(secret.as_str(), "***");
        }
    }
    out
}

/// Redact secret values inside an arbitrary JSON payload by round-tripping it
/// through its serialised form. Applied to what a node recorded, because a
/// node's `input` is a verbatim copy of the params it ran with.
fn scrub_json(value: &Value, secrets: &[String]) -> Value {
    if secrets.is_empty() {
        return value.clone();
    }
    match serde_json::to_string(value) {
        Ok(text) => serde_json::from_str(&scrub_text(&text, secrets)).unwrap_or_else(|_| value.clone()),
        Err(_) => value.clone(),
    }
}

/// Final pass over a finished record. Everything a user can read goes through
/// here, so a new node kind cannot accidentally ship a credential to the UI.
fn scrub_record(rec: &mut RunRecord, secrets: &[String]) {
    if secrets.is_empty() {
        return;
    }
    for step in rec.steps.iter_mut() {
        step.input = scrub_json(&step.input, secrets);
        step.output = scrub_json(&step.output, secrets);
        step.error = scrub_text(&step.error, secrets);
        step.url = scrub_text(&step.url, secrets);
    }
    for line in rec.log.iter_mut() {
        *line = scrub_text(line, secrets);
    }
    rec.error = scrub_text(&rec.error, secrets);
    let scrubbed = scrub_json(&Value::Object(rec.variables.clone()), secrets);
    if let Value::Object(map) = scrubbed {
        rec.variables = map;
    }
}

/// Mask a node's recorded input/output. A password typed into a form is in the
/// params, so the whole value is scanned for secret-looking keys.
fn mask_value(v: &Value, secrets: &std::collections::HashSet<String>) -> Value {
    match v {
        Value::Object(map) => Value::Object(
            map.iter()
                .map(|(k, val)| {
                    if secrets.contains(k) || looks_secret(k) {
                        (k.clone(), json!("***"))
                    } else {
                        (k.clone(), mask_value(val, secrets))
                    }
                })
                .collect(),
        ),
        Value::Array(arr) => Value::Array(arr.iter().map(|x| mask_value(x, secrets)).collect()),
        other => {
            // A long opaque string is likely a token; keep the record readable
            // rather than storing what looks like a credential in the clear.
            if let Value::String(s) = other {
                if s.len() > 120 {
                    return json!(format!("{}… ({} chars)", &s[..40], s.len()));
                }
            }
            other.clone()
        }
    }
}

fn resolve_params(node: &Node, vars: &serde_json::Map<String, Value>) -> serde_json::Map<String, Value> {
    node.params
        .iter()
        .map(|(k, v)| {
            let resolved = match v {
                Value::String(s) => Value::String(substitute(s, vars)),
                other => other.clone(),
            };
            (k.clone(), resolved)
        })
        .collect()
}

// ---- node dispatch ----

async fn run_node(ex: &mut Exec, node: &Node) -> NodeOutcome {
    match node.kind.as_str() {
        // ---- trigger / common ----
        "trigger" => NodeOutcome::ok(json!({ "started": true, "mode": ex.param_str(node, "mode") })),
        "delay" => {
            let ms = ex.param_u64(node, "ms", 1000);
            let jitter = ex.param_u64(node, "jitter_ms", 0);
            let extra = if jitter > 0 {
                (uuid::Uuid::new_v4().as_u128() % (jitter as u128 + 1)) as u64
            } else {
                0
            };
            sleep_interruptible(ex, ms + extra).await;
            NodeOutcome::ok(json!({ "waited_ms": ms + extra }))
        }
        "http_request" => node_http(ex, node).await,
        "set_variable" => {
            let key = ex.param_str(node, "key");
            if key.is_empty() {
                return NodeOutcome::failed("no variable name given");
            }
            let value = ex.param_str(node, "value");
            let op = ex.param_str(node, "op");
            let current = ex.vars.get(&key).cloned().unwrap_or(Value::Null);
            let out = match op.as_str() {
                "append" => Value::String(format!("{}{}", stringify(&current), value)),
                "prepend" => Value::String(format!("{value}{}", stringify(&current))),
                "add" => {
                    let a = current
                        .as_f64()
                        .unwrap_or_else(|| stringify(&current).trim().parse().unwrap_or(0.0));
                    let b = value.trim().parse::<f64>().unwrap_or(0.0);
                    let sum = a + b;
                    // A counter that has gone 0 → 6 must read "6", not "6.0":
                    // it is substituted straight into text and selectors.
                    if sum.fract() == 0.0 && sum.abs() < 9e15 {
                        json!(sum as i64)
                    } else {
                        json!(sum)
                    }
                }
                "trim" => Value::String(value.trim().to_string()),
                "lowercase" => Value::String(value.to_lowercase()),
                "uppercase" => Value::String(value.to_uppercase()),
                _ => Value::String(value),
            };
            ex.set_var(&key, out.clone());
            NodeOutcome::ok(json!({ "key": key, "value": mask_short(&out) }))
        }
        "random" => {
            let kind = ex.param_str(node, "kind");
            let save = ex.param_str(node, "save");
            let value = match kind.as_str() {
                "uuid" => Value::String(uuid::Uuid::new_v4().to_string()),
                "string" => {
                    let len = ex.param_u64(node, "length", 8).clamp(1, 256) as usize;
                    Value::String(random_string(len))
                }
                "pick" => {
                    let opts: Vec<String> = ex
                        .param_str(node, "options")
                        .lines()
                        .map(|l| l.trim().to_string())
                        .filter(|l| !l.is_empty())
                        .collect();
                    if opts.is_empty() {
                        return NodeOutcome::failed("no options to pick from");
                    }
                    let i = (uuid::Uuid::new_v4().as_u128() % opts.len() as u128) as usize;
                    Value::String(opts[i].clone())
                }
                _ => {
                    let min = ex.param_num(node, "min", 0.0);
                    let max = ex.param_num(node, "max", 999_999.0);
                    let len = ex.param_u64(node, "length", 0);
                    if len > 0 && min == 0.0 && max == 999_999.0 {
                        Value::String(random_digits(len.clamp(1, 64) as usize))
                    } else {
                        let lo = min.min(max);
                        let hi = max.max(min);
                        let span = (hi - lo).max(0.0);
                        let r = (uuid::Uuid::new_v4().as_u128() % 1_000_000) as f64 / 1_000_000.0;
                        json!((lo + span * r).floor() as i64)
                    }
                }
            };
            if save.is_empty() {
                return NodeOutcome::failed("no variable to save into");
            }
            ex.set_var(&save, value.clone());
            NodeOutcome::ok(json!({ "value": mask_short(&value) }))
        }
        "log" => {
            let level = ex.param_str(node, "level");
            let msg = ex.param_str(node, "message");
            ex.push_log(if level == "info" {
                msg.clone()
            } else {
                format!("[{level}] {msg}")
            });
            NodeOutcome::ok(json!({ "message": msg }))
        }
        "comment" => NodeOutcome::ok(Value::Null),
        "clipboard_read" => {
            let save = ex.param_str(node, "save");
            if save.is_empty() {
                return NodeOutcome::failed("no variable to save into");
            }
            match read_clipboard() {
                Ok(text) => {
                    ex.set_var(&save, json!(text));
                    NodeOutcome::ok(json!({ "chars": text.chars().count() }))
                }
                Err(e) => NodeOutcome::failed(format!("clipboard read failed: {e:#}")),
            }
        }
        "clipboard_write" => {
            let value = ex.param_str(node, "value");
            match write_clipboard(&value) {
                Ok(()) => NodeOutcome::ok(json!({ "chars": value.chars().count() })),
                Err(e) => NodeOutcome::failed(format!("clipboard write failed: {e:#}")),
            }
        }
        "notify" => {
            let title = ex.param_str(node, "title");
            let message = ex.param_str(node, "message");
            let level = ex.param_str(node, "level");
            let payload = json!({
                "run_id": ex.run_id,
                "workflow_id": ex.wf.id,
                "title": title,
                "message": message,
                "level": level,
            });
            crate::webhook::fire("workflow.notify", payload.clone());
            // Also push it at the window, so a run nobody is watching still
            // surfaces where the user is looking.
            use tauri::Emitter;
            if let Some(w) = crate::main_window() {
                let _ = w.emit("workflow-notify", payload);
            }
            NodeOutcome::ok(json!({ "title": title }))
        }
        "stop" => {
            let result = ex.param_str(node, "result");
            let message = ex.param_str(node, "message");
            if result == "failure" {
                NodeOutcome::failed(if message.is_empty() {
                    "stopped by the workflow".into()
                } else {
                    message
                })
            } else {
                NodeOutcome::ok(json!({ "stopped": true, "message": message }))
            }
        }
        "export_data" => node_export(ex, node).await,

        // ---- browser ----
        "browser_launch" => node_launch(ex, node).await,
        "navigate" => {
            let url = ex.param_str(node, "url");
            if url.is_empty() {
                return NodeOutcome::failed("no URL given");
            }
            let pid = match ex.profile() {
                Ok(p) => p.to_string(),
                Err(e) => return NodeOutcome::failed(format!("{e:#}")),
            };
            match crate::cdp_min::navigate(&pid, &url, true).await {
                Ok(_) => {
                    let settle = ex.param_u64(node, "wait_ms", 500);
                    if settle > 0 {
                        sleep_interruptible(ex, settle).await;
                    }
                    NodeOutcome::ok(json!({ "url": url }))
                }
                Err(e) => NodeOutcome::failed(format!("{e:#}")),
            }
        }
        "new_tab" => {
            let url = {
                let u = ex.param_str(node, "url");
                if u.is_empty() { "about:blank".to_string() } else { u }
            };
            let pid = match ex.profile() {
                Ok(p) => p.to_string(),
                Err(e) => return NodeOutcome::failed(format!("{e:#}")),
            };
            match crate::cdp_min::open_tab(&pid, &url).await {
                Ok(v) => NodeOutcome::ok(v),
                Err(e) => NodeOutcome::failed(format!("{e:#}")),
            }
        }
        "close_tab" => {
            let pid = match ex.profile() {
                Ok(p) => p.to_string(),
                Err(e) => return NodeOutcome::failed(format!("{e:#}")),
            };
            let tabs = match crate::cdp_min::list_tabs(&pid).await {
                Ok(t) => t,
                Err(e) => return NodeOutcome::failed(format!("{e:#}")),
            };
            let active = tabs
                .get("active")
                .and_then(|a| a.as_str())
                .unwrap_or_default()
                .to_string();
            if active.is_empty() {
                return NodeOutcome::failed("no active tab to close");
            }
            // Closing the last tab closes the window; open a replacement first.
            if ex.param_bool(node, "keep_window", false) {
                let _ = crate::cdp_min::open_tab(&pid, "about:blank").await;
            }
            match crate::cdp_min::close_tab(&pid, &active).await {
                Ok(v) => NodeOutcome::ok(v),
                Err(e) => NodeOutcome::failed(format!("{e:#}")),
            }
        }
        "switch_tab" => {
            let idx = ex.param_u64(node, "index", 0) as usize;
            let pid = match ex.profile() {
                Ok(p) => p.to_string(),
                Err(e) => return NodeOutcome::failed(format!("{e:#}")),
            };
            let tabs = match crate::cdp_min::list_tabs(&pid).await {
                Ok(t) => t,
                Err(e) => return NodeOutcome::failed(format!("{e:#}")),
            };
            let ids: Vec<String> = tabs
                .get("tabs")
                .and_then(|t| t.as_array())
                .map(|a| {
                    a.iter()
                        .filter_map(|t| t.get("id").and_then(|i| i.as_str()).map(|s| s.to_string()))
                        .collect()
                })
                .unwrap_or_default();
            let Some(target) = ids.get(idx) else {
                return NodeOutcome::failed(format!(
                    "tab {idx} does not exist ({} open)",
                    ids.len()
                ));
            };
            match crate::cdp_min::switch_tab(&pid, target).await {
                Ok(v) => NodeOutcome::ok(v),
                Err(e) => NodeOutcome::failed(format!("{e:#}")),
            }
        }
        "go_back" | "go_forward" => {
            let pid = match ex.profile() {
                Ok(p) => p.to_string(),
                Err(e) => return NodeOutcome::failed(format!("{e:#}")),
            };
            let delta = if node.kind == "go_back" { -1 } else { 1 };
            match crate::cdp_min::evaluate(&pid, &format!("history.go({delta}); true")).await {
                Ok(_) => {
                    sleep_interruptible(ex, 800).await;
                    NodeOutcome::ok(json!({ "moved": delta }))
                }
                Err(e) => NodeOutcome::failed(format!("{e:#}")),
            }
        }
        "reload" => {
            let pid = match ex.profile() {
                Ok(p) => p.to_string(),
                Err(e) => return NodeOutcome::failed(format!("{e:#}")),
            };
            match crate::cdp_min::page_command(&pid, "Page.reload", json!({})).await {
                Ok(_) => {
                    sleep_interruptible(ex, 1000).await;
                    NodeOutcome::ok(json!({ "reloaded": true }))
                }
                Err(e) => NodeOutcome::failed(format!("{e:#}")),
            }
        }
        "get_url" => {
            let save = ex.param_str(node, "save");
            let pid = match ex.profile() {
                Ok(p) => p.to_string(),
                Err(e) => return NodeOutcome::failed(format!("{e:#}")),
            };
            match crate::cdp_min::evaluate(&pid, "location.href").await {
                Ok(Value::String(url)) => {
                    if !save.is_empty() {
                        ex.set_var(&save, json!(url));
                    }
                    NodeOutcome::ok(json!({ "url": url }))
                }
                Ok(v) => NodeOutcome::ok(json!({ "url": v })),
                Err(e) => NodeOutcome::failed(format!("{e:#}")),
            }
        }
        "screenshot" => node_screenshot(ex, node).await,
        "clear_cookies" => {
            let pid = match ex.profile() {
                Ok(p) => p.to_string(),
                Err(e) => return NodeOutcome::failed(format!("{e:#}")),
            };
            match crate::cdp_min::network_clear_cookies(&pid).await {
                Ok(()) => NodeOutcome::ok(json!({ "cleared": true })),
                Err(e) => NodeOutcome::failed(format!("{e:#}")),
            }
        }

        // ---- page ----
        "click" => node_click(ex, node).await,
        "fill" => node_fill(ex, node).await,
        "select_option" => node_select(ex, node).await,
        "set_checked" => node_set_checked(ex, node).await,
        "press_key" => node_press_key(ex, node).await,
        "hover" => node_hover(ex, node).await,
        "scroll" => node_scroll(ex, node).await,
        "wait_element" => node_wait_element(ex, node).await,
        "wait_url" => node_wait_url(ex, node).await,
        "get_text" => node_get_text(ex, node).await,
        "evaluate_js" => node_evaluate(ex, node).await,
        "upload_file" => node_upload(ex, node).await,
        "extract_list" => node_extract_list(ex, node).await,
        "extract_table" => node_extract_table(ex, node).await,
        "handle_dialog" => {
            let pid = match ex.profile() {
                Ok(p) => p.to_string(),
                Err(e) => return NodeOutcome::failed(format!("{e:#}")),
            };
            let accept = ex.param_str(node, "action") != "dismiss";
            let text = ex.param_str(node, "prompt_text");
            match crate::cdp_min::handle_dialog(&pid, accept, &text).await {
                Ok(v) => NodeOutcome::ok(v),
                Err(e) => NodeOutcome::failed(format!("{e:#}")),
            }
        }

        // ---- control ----
        "if" => {
            let left = ex.param_str(node, "left");
            let op = ex.param_str(node, "op");
            let right = ex.param_str(node, "right");
            let pass = compare(&left, &op, &right);
            NodeOutcome::branch(
                if pass { Port::True } else { Port::False },
                json!({ "result": pass, "left": left, "op": op, "right": right }),
            )
        }
        "element_exists" => {
            let selector = ex.param_str(node, "selector");
            if selector.is_empty() {
                return NodeOutcome::failed("no selector given");
            }
            let pid = match ex.profile() {
                Ok(p) => p.to_string(),
                Err(e) => return NodeOutcome::failed(format!("{e:#}")),
            };
            let timeout = ex.param_u64(node, "timeout_ms", 0);
            let (found, detail) = if timeout > 0 {
                match crate::cdp_min::wait_for_element(&pid, &selector, "present", timeout).await {
                    Ok(v) => (
                        v.get("ok").and_then(|b| b.as_bool()).unwrap_or(false),
                        v,
                    ),
                    Err(e) => return NodeOutcome::failed(format!("{e:#}")),
                }
            } else {
                let expr = format!(
                    "(() => {{ const el = document.querySelector({sel}); \
                     return {{ present: !!el }}; }})()",
                    sel = json!(selector)
                );
                match crate::cdp_min::evaluate(&pid, &expr).await {
                    Ok(v) => (
                        v.get("present").and_then(|b| b.as_bool()).unwrap_or(false),
                        v,
                    ),
                    Err(e) => return NodeOutcome::failed(format!("{e:#}")),
                }
            };
            NodeOutcome::branch(
                if found { Port::True } else { Port::False },
                json!({ "found": found, "detail": detail }),
            )
        }
        "loop_data" => node_loop_data(ex, node),
        "loop_times" => node_loop_times(ex, node),
        "while" => node_while(ex, node),
        "loop_elements" => node_loop_elements(ex, node).await,
        "break" => {
            let action = ex.param_str(node, "action");
            if ex.loops.is_empty() {
                return NodeOutcome::failed("`break` outside a loop");
            }
            if action == "continue" {
                // Rewind the frame so the end-of-body logic advances it.
                if let Some(last) = ex.loops.last_mut() {
                    last.index = last.index.saturating_sub(1);
                }
            } else {
                ex.loops.pop();
            }
            // Hand control to the end-of-chain logic: no edge from here.
            NodeOutcome::ok(json!({ "action": action, "loops_left": ex.loops.len() }))
        }
        "wait_run" => node_wait_run(ex, node).await,

        // ---- data ----
        "push_row" => node_push_row(ex, node),
        "clear_data" => {
            let table = {
                let t = ex.param_str(node, "table");
                if t.is_empty() { "rows".to_string() } else { t }
            };
            let had = ex
                .vars
                .get(&table)
                .and_then(|v| v.as_array())
                .map(|a| a.len())
                .unwrap_or(0);
            ex.set_var(&table, json!([]));
            NodeOutcome::ok(json!({ "cleared": had }))
        }
        "regex_extract" => node_regex(ex, node),
        "json_path" => node_json_path(ex, node),
        "slice" => node_slice(ex, node),
        "sort_data" => node_sort(ex, node),
        "data_mode" => node_data_mode(ex, node),

        // ---- mailbox / verification ----
        "mail_allocate" => node_mail_allocate(ex, node).await,
        "wait_email_code" => node_wait_email_code(ex, node).await,
        "mail_read" => node_mail_read(ex, node).await,
        "mail_release" => node_mail_release(ex, node),
        "sms_code" => node_sms_code(ex, node).await,
        "captcha_solve" => node_captcha(ex, node).await,

        other => NodeOutcome::failed(format!("this build has no implementation for `{other}`")),
    }
}

/// Sleep, but in slices so a cancel during a long `delay` is noticed.
async fn sleep_interruptible(ex: &Exec, ms: u64) {
    let deadline = std::time::Instant::now() + std::time::Duration::from_millis(ms);
    while std::time::Instant::now() < deadline {
        if ex.cancelled() {
            return;
        }
        while ex.ctl.pause.load(Ordering::SeqCst) {
            tokio::time::sleep(std::time::Duration::from_millis(200)).await;
            if ex.cancelled() {
                return;
            }
        }
        let left = deadline.saturating_duration_since(std::time::Instant::now());
        tokio::time::sleep(left.min(std::time::Duration::from_millis(200))).await;
    }
}

fn mask_short(v: &Value) -> Value {
    if let Value::String(s) = v {
        if s.len() > 120 {
            return json!(format!("{}… ({} chars)", &s[..40], s.len()));
        }
    }
    v.clone()
}

fn random_digits(len: usize) -> String {
    let mut out = String::with_capacity(len);
    let mut n = uuid::Uuid::new_v4().as_u128();
    for _ in 0..len {
        out.push(char::from_digit((n % 10) as u32, 10).unwrap_or('0'));
        n /= 10;
        if n == 0 {
            n = uuid::Uuid::new_v4().as_u128();
        }
    }
    out
}

fn random_string(len: usize) -> String {
    const ALPHABET: &[u8] = b"abcdefghijklmnopqrstuvwxyzABCDEFGHIJKLMNOPQRSTUVWXYZ0123456789";
    let mut out = String::with_capacity(len);
    let mut n = uuid::Uuid::new_v4().as_u128();
    for _ in 0..len {
        out.push(ALPHABET[(n % ALPHABET.len() as u128) as usize] as char);
        n /= ALPHABET.len() as u128;
        if n == 0 {
            n = uuid::Uuid::new_v4().as_u128();
        }
    }
    out
}

// ---- conditions ----

/// Compare two already-substituted strings.
///
/// Numeric comparison is attempted when both sides look numeric, so `"10" > "9"`
/// is true rather than a lexicographic surprise; everything else falls back to
/// string semantics.
pub fn compare(left: &str, op: &str, right: &str) -> bool {
    let l = left.trim();
    let r = right.trim();
    let num = || {
        let a = l.parse::<f64>().ok();
        let b = r.parse::<f64>().ok();
        match (a, b) {
            (Some(a), Some(b)) => Some((a, b)),
            _ => None,
        }
    };
    let truthy = |s: &str| {
        !matches!(
            s.trim().to_ascii_lowercase().as_str(),
            "" | "false" | "0" | "null" | "undefined" | "no"
        )
    };
    match op {
        "equals" | "" => l == r,
        "not_equals" => l != r,
        "contains" => l.contains(r),
        "not_contains" => !l.contains(r),
        "starts_with" => l.starts_with(r),
        "ends_with" => l.ends_with(r),
        "matches" => regex::Regex::new(r)
            .map(|re| re.is_match(l))
            .unwrap_or(false),
        "gt" => num().map(|(a, b)| a > b).unwrap_or_else(|| l > r),
        "gte" => num().map(|(a, b)| a >= b).unwrap_or_else(|| l >= r),
        "lt" => num().map(|(a, b)| a < b).unwrap_or_else(|| l < r),
        "lte" => num().map(|(a, b)| a <= b).unwrap_or_else(|| l <= r),
        "is_empty" => l.is_empty(),
        "not_empty" => !l.is_empty(),
        "is_true" => truthy(l),
        "is_false" => !truthy(l),
        _ => false,
    }
}

// ---- loop nodes ----

fn node_loop_data(ex: &mut Exec, node: &Node) -> NodeOutcome {
    let source = ex.param_str(node, "source");
    let items = match parse_items(&source) {
        Ok(v) => v,
        Err(e) => return NodeOutcome::failed(e),
    };
    let max = ex.param_u64(node, "max", DEFAULT_LOOP_MAX as u64) as usize;
    let items: Vec<Value> = items.into_iter().take(max.max(1)).collect();
    start_loop(ex, node, items, None)
}

fn node_loop_times(ex: &mut Exec, node: &Node) -> NodeOutcome {
    let times = ex
        .param_u64(node, "times", 1)
        .clamp(1, DEFAULT_LOOP_MAX as u64) as usize;
    let items: Vec<Value> = (0..times).map(|i| json!(i)).collect();
    start_loop(ex, node, items, None)
}

fn node_while(ex: &mut Exec, node: &Node) -> NodeOutcome {
    let left = ex.param_raw(node, "left");
    let op = ex.param_str(node, "op");
    let right = ex.param_raw(node, "right");
    // Each iteration is a counter slot; `finish_chain` re-checks the condition
    // before consuming the next one, so the loop stops as soon as it is false.
    let max = ex
        .param_u64(node, "max", DEFAULT_LOOP_MAX as u64)
        .clamp(1, DEFAULT_LOOP_MAX as u64) as usize;
    let items: Vec<Value> = (0..max).map(|i| json!(i)).collect();
    start_loop(ex, node, items, Some((left, op, right)))
}

async fn node_loop_elements(ex: &mut Exec, node: &Node) -> NodeOutcome {
    let selector = ex.param_str(node, "selector");
    if selector.is_empty() {
        return NodeOutcome::failed("no selector given");
    }
    let pid = match ex.profile() {
        Ok(p) => p.to_string(),
        Err(e) => return NodeOutcome::failed(format!("{e:#}")),
    };
    let expr = format!(
        "document.querySelectorAll({sel}).length",
        sel = json!(selector)
    );
    let count = match crate::cdp_min::evaluate(&pid, &expr).await {
        Ok(Value::Number(n)) => n.as_u64().unwrap_or(0) as usize,
        Ok(_) => 0,
        Err(e) => return NodeOutcome::failed(format!("{e:#}")),
    };
    let max = ex.param_u64(node, "max", 500) as usize;
    let items: Vec<Value> = (0..count.min(max.max(1))).map(|i| json!(i)).collect();
    start_loop(ex, node, items, None)
}

/// Push a frame and jump into the body.
///
/// An empty set (or a `while` whose condition is already false) leaves through
/// `done` without running the body at all — that arm is the only sane place to
/// continue from.
fn start_loop(
    ex: &mut Exec,
    node: &Node,
    items: Vec<Value>,
    condition: Option<(String, String, String)>,
) -> NodeOutcome {
    // A `while` is checked before its first iteration.
    if let Some((left, op, right)) = &condition {
        let l = ex.resolved(left);
        let r = ex.resolved(right);
        if !compare(&l, op, &r) {
            return NodeOutcome::branch(Port::Done, json!({ "iterations": 0 }));
        }
    }
    if items.is_empty() {
        return NodeOutcome::branch(Port::Done, json!({ "iterations": 0 }));
    }

    let item_var = {
        let v = ex.param_str(node, "item_var");
        if v.is_empty() { "item".to_string() } else { v }
    };
    let index_var = ex.param_str(node, "index_var");
    let max = items.len();

    if condition.is_none() {
        ex.set_var(&item_var, items[0].clone());
    }
    if !index_var.is_empty() {
        ex.set_var(&index_var, json!(0));
    }
    ex.loops.push(LoopFrame {
        node_id: node.id.clone(),
        items,
        index: 0,
        item_var,
        index_var,
        max,
        condition,
    });
    NodeOutcome::branch(Port::Body, json!({ "iterations": max }))
}

// ---- data nodes ----

fn parse_items(raw: &str) -> Result<Vec<Value>, String> {
    let t = raw.trim();
    if t.is_empty() {
        return Err("no data to loop over".into());
    }
    if let Ok(v) = serde_json::from_str::<Value>(t) {
        return match v {
            Value::Array(a) => Ok(a),
            Value::Object(o) => {
                // A row object loops over its entries, which is what a user
                // picking "loop over {{resp.json}}" usually means.
                Ok(o.into_iter().map(|(k, v)| json!({ "key": k, "value": v })).collect())
            }
            other => Ok(vec![other]),
        };
    }
    // Newline-separated: the shape a textarea collects.
    let lines: Vec<Value> = t
        .lines()
        .map(|l| l.trim())
        .filter(|l| !l.is_empty())
        .map(|l| json!(l))
        .collect();
    if lines.is_empty() {
        Err("no data to loop over".into())
    } else {
        Ok(lines)
    }
}

fn node_push_row(ex: &mut Exec, node: &Node) -> NodeOutcome {
    let raw = ex.param_str(node, "fields");
    let table = {
        let t = ex.param_str(node, "table");
        if t.is_empty() { "rows".to_string() } else { t }
    };
    let value: Value = match serde_json::from_str(&raw) {
        Ok(v) => v,
        Err(e) => return NodeOutcome::failed(format!("fields is not valid JSON: {e}")),
    };
    let Value::Object(row) = value else {
        return NodeOutcome::failed("fields must be a JSON object");
    };
    let mut arr = ex
        .vars
        .get(&table)
        .and_then(|v| v.as_array())
        .cloned()
        .unwrap_or_default();
    arr.push(Value::Object(row));
    let len = arr.len();
    ex.set_var(&table, json!(arr));
    NodeOutcome::ok(json!({ "table": table, "rows": len }))
}

fn node_regex(ex: &mut Exec, node: &Node) -> NodeOutcome {
    let input = ex.param_str(node, "input");
    let pattern = ex.param_raw(node, "pattern");
    let group = ex.param_u64(node, "group", 1) as usize;
    let save = ex.param_str(node, "save");
    let all = ex.param_bool(node, "all", false);
    if pattern.is_empty() {
        return NodeOutcome::failed("no pattern given");
    }
    let re = match regex::Regex::new(&pattern) {
        Ok(re) => re,
        Err(e) => return NodeOutcome::failed(format!("bad regex: {e}")),
    };
    let pick = |c: &regex::Captures| -> String {
        c.get(group)
            .or_else(|| c.get(0))
            .map(|m| m.as_str().to_string())
            .unwrap_or_default()
    };
    let value = if all {
        json!(re
            .captures_iter(&input)
            .map(|c| pick(&c))
            .collect::<Vec<_>>())
    } else {
        match re.captures(&input) {
            Some(c) => Value::String(pick(&c)),
            None => {
                return NodeOutcome::failed(format!(
                    "pattern did not match ({} chars of input)",
                    input.chars().count()
                ))
            }
        }
    };
    if !save.is_empty() {
        ex.set_var(&save, value.clone());
    }
    NodeOutcome::ok(json!({ "value": mask_short(&value) }))
}

fn node_json_path(ex: &mut Exec, node: &Node) -> NodeOutcome {
    let input = ex.param_str(node, "input");
    let path = ex.param_str(node, "path");
    let save = ex.param_str(node, "save");
    let root: Value = match serde_json::from_str(&input) {
        Ok(v) => v,
        Err(e) => return NodeOutcome::failed(format!("input is not JSON: {e}")),
    };
    let mut cur = root;
    for seg in path.split('.').filter(|s| !s.is_empty()) {
        let (name, indices) = split_indices(seg);
        if !name.is_empty() {
            match cur.get(&name) {
                Some(v) => cur = v.clone(),
                None => return NodeOutcome::failed(format!("`{name}` not found in the JSON")),
            }
        }
        for i in indices {
            match cur.get(i) {
                Some(v) => cur = v.clone(),
                None => return NodeOutcome::failed(format!("index {i} out of range")),
            }
        }
    }
    if !save.is_empty() {
        ex.set_var(&save, cur.clone());
    }
    NodeOutcome::ok(json!({ "value": mask_short(&cur) }))
}

fn node_slice(ex: &mut Exec, node: &Node) -> NodeOutcome {
    let input = ex.param_str(node, "input");
    let start = ex.param_num(node, "start", 0.0) as i64;
    let length = ex.param_num(node, "length", 0.0) as i64;
    let save = ex.param_str(node, "save");
    let chars: Vec<char> = input.chars().collect();
    let len = chars.len() as i64;
    let from = if start < 0 { (len + start).max(0) } else { start.min(len) } as usize;
    let to = if length <= 0 {
        chars.len()
    } else {
        (from + length as usize).min(chars.len())
    };
    let out: String = chars[from..to].iter().collect();
    if !save.is_empty() {
        ex.set_var(&save, json!(out));
    }
    NodeOutcome::ok(json!({ "value": out, "from": from, "to": to }))
}

fn node_sort(ex: &mut Exec, node: &Node) -> NodeOutcome {
    let table = {
        let t = ex.param_str(node, "table");
        if t.is_empty() { "rows".to_string() } else { t }
    };
    let key = ex.param_str(node, "key");
    let desc = ex.param_str(node, "order") == "desc";
    let mut arr = ex
        .vars
        .get(&table)
        .and_then(|v| v.as_array())
        .cloned()
        .unwrap_or_default();
    if arr.is_empty() {
        return NodeOutcome::failed(format!("table `{table}` is empty"));
    }
    let get = |v: &Value| -> String {
        if key.is_empty() {
            stringify(v)
        } else {
            v.get(&key).map(stringify).unwrap_or_default()
        }
    };
    arr.sort_by(|a, b| {
        let (x, y) = (get(a), get(b));
        // Numeric when both sides are numbers, so 10 sorts after 9.
        match (x.parse::<f64>(), y.parse::<f64>()) {
            (Ok(a), Ok(b)) => a.partial_cmp(&b).unwrap_or(std::cmp::Ordering::Equal),
            _ => x.cmp(&y),
        }
    });
    if desc {
        arr.reverse();
    }
    let n = arr.len();
    ex.set_var(&table, json!(arr));
    NodeOutcome::ok(json!({ "rows": n, "key": key, "order": if desc { "desc" } else { "asc" } }))
}

fn node_data_mode(ex: &mut Exec, node: &Node) -> NodeOutcome {
    let mode = ex.param_str(node, "mode");
    let input = ex.param_str(node, "input");
    let save = ex.param_str(node, "save");
    let delimiter = {
        let d = ex.param_str(node, "delimiter");
        if d.is_empty() { ",".to_string() } else { d }
    };
    let value = match mode.as_str() {
        "json" => match serde_json::from_str::<Value>(&input) {
            Ok(v) => v,
            Err(e) => return NodeOutcome::failed(format!("not valid JSON: {e}")),
        },
        "lines" => json!(input
            .lines()
            .map(|l| l.trim())
            .filter(|l| !l.is_empty())
            .collect::<Vec<_>>()),
        "csv" => {
            let mut lines = input.lines().filter(|l| !l.trim().is_empty());
            let Some(header) = lines.next() else {
                return NodeOutcome::failed("no CSV content");
            };
            let keys: Vec<String> = header
                .split(&delimiter)
                .map(|k| k.trim().trim_matches('"').to_string())
                .collect();
            let rows: Vec<Value> = lines
                .map(|line| {
                    let cells: Vec<&str> = line.split(&delimiter).collect();
                    let mut obj = serde_json::Map::new();
                    for (i, k) in keys.iter().enumerate() {
                        obj.insert(
                            k.clone(),
                            json!(cells.get(i).unwrap_or(&"").trim().trim_matches('"')),
                        );
                    }
                    Value::Object(obj)
                })
                .collect();
            json!(rows)
        }
        _ => Value::String(input),
    };
    if !save.is_empty() {
        ex.set_var(&save, value.clone());
    }
    let size = match &value {
        Value::Array(a) => a.len(),
        Value::String(s) => s.chars().count(),
        _ => 1,
    };
    NodeOutcome::ok(json!({ "mode": mode, "size": size }))
}

// ---- file / clipboard ----

fn exports_dir() -> Result<PathBuf> {
    let dir = store::data_root()?.join("workflow-exports");
    std::fs::create_dir_all(&dir)?;
    Ok(dir)
}

fn shots_dir() -> Result<PathBuf> {
    let dir = store::data_root()?.join("workflow-shots");
    std::fs::create_dir_all(&dir)?;
    Ok(dir)
}

fn stamped(name: &str) -> String {
    let stamp = chrono::Local::now().format("%Y%m%d-%H%M%S");
    format!("{stamp}-{name}")
}

async fn node_export(ex: &mut Exec, node: &Node) -> NodeOutcome {
    let format = ex.param_str(node, "format");
    let filename = ex.param_str(node, "filename");
    if filename.is_empty() {
        return NodeOutcome::failed("no file name given");
    }
    // A workflow must not be able to write anywhere: the directory is fixed and
    // only the leaf name is taken from the node.
    let leaf = filename
        .rsplit(['/', '\\'])
        .next()
        .unwrap_or("export")
        .to_string();
    let rows = ex
        .vars
        .get("rows")
        .and_then(|v| v.as_array())
        .cloned()
        .unwrap_or_default();
    if rows.is_empty() {
        return NodeOutcome::failed("no rows collected; nothing to export");
    }
    let columns: Vec<String> = {
        let raw = ex.param_str(node, "columns");
        if raw.trim().is_empty() {
            rows.iter()
                .filter_map(|r| r.as_object())
                .flat_map(|o| o.keys().cloned())
                .collect::<std::collections::BTreeSet<_>>()
                .into_iter()
                .collect()
        } else {
            raw.split(',').map(|c| c.trim().to_string()).filter(|c| !c.is_empty()).collect()
        }
    };
    let body = match format.as_str() {
        "csv" => {
            let mut out = String::new();
            out.push_str(&columns.join(","));
            out.push('\n');
            for row in &rows {
                let cells: Vec<String> = columns
                    .iter()
                    .map(|c| csv_cell(&row.get(c).map(stringify).unwrap_or_default()))
                    .collect();
                out.push_str(&cells.join(","));
                out.push('\n');
            }
            out
        }
        "txt" => rows
            .iter()
            .map(stringify)
            .collect::<Vec<_>>()
            .join("\n"),
        _ => match serde_json::to_string_pretty(&rows) {
            Ok(s) => s,
            Err(e) => return NodeOutcome::failed(format!("could not serialise rows: {e}")),
        },
    };
    let dir = match exports_dir() {
        Ok(d) => d,
        Err(e) => return NodeOutcome::failed(format!("{e:#}")),
    };
    let path = dir.join(stamped(&leaf));
    if let Err(e) = std::fs::write(&path, body.as_bytes()) {
        return NodeOutcome::failed(format!("could not write {}: {e}", path.display()));
    }
    NodeOutcome::ok(json!({
        "path": path.display().to_string(),
        "rows": rows.len(),
        "bytes": body.len(),
    }))
}

fn csv_cell(s: &str) -> String {
    if s.contains(',') || s.contains('"') || s.contains('\n') {
        format!("\"{}\"", s.replace('"', "\"\""))
    } else {
        s.to_string()
    }
}

async fn node_screenshot(ex: &mut Exec, node: &Node) -> NodeOutcome {
    let pid = match ex.profile() {
        Ok(p) => p.to_string(),
        Err(e) => return NodeOutcome::failed(format!("{e:#}")),
    };
    let full = ex.param_bool(node, "full_page", false);
    let params = if full {
        json!({ "captureBeyondViewport": true })
    } else {
        json!({})
    };
    let res = match crate::cdp_min::page_command(&pid, "Page.captureScreenshot", params).await {
        Ok(v) => v,
        Err(e) => return NodeOutcome::failed(format!("{e:#}")),
    };
    let Some(b64) = res
        .pointer("/result/data")
        .or_else(|| res.get("data"))
        .and_then(|d| d.as_str())
    else {
        return NodeOutcome::failed("the browser returned no image data");
    };
    use base64::Engine as _;
    let bytes = match base64::engine::general_purpose::STANDARD.decode(b64) {
        Ok(b) => b,
        Err(e) => return NodeOutcome::failed(format!("undecodable screenshot: {e}")),
    };
    let name = {
        let n = ex.param_str(node, "filename");
        if n.is_empty() { "shot.png".to_string() } else { n }
    };
    let leaf = name.rsplit(['/', '\\']).next().unwrap_or("shot.png");
    let dir = match shots_dir() {
        Ok(d) => d,
        Err(e) => return NodeOutcome::failed(format!("{e:#}")),
    };
    let path = dir.join(stamped(leaf));
    if let Err(e) = std::fs::write(&path, &bytes) {
        return NodeOutcome::failed(format!("could not write {}: {e}", path.display()));
    }
    NodeOutcome::ok(json!({
        "path": path.display().to_string(),
        "bytes": bytes.len(),
    }))
}

fn read_clipboard() -> Result<String> {
    use tauri_plugin_clipboard_manager::ClipboardExt;
    let app = crate::APP_HANDLE
        .get()
        .context("the app is not fully started yet")?;
    app.clipboard()
        .read_text()
        .context("nothing readable on the clipboard")
}

fn write_clipboard(text: &str) -> Result<()> {
    use tauri_plugin_clipboard_manager::ClipboardExt;
    let app = crate::APP_HANDLE
        .get()
        .context("the app is not fully started yet")?;
    app.clipboard().write_text(text.to_string())?;
    Ok(())
}

// ---- browser nodes needing launch ----

async fn node_launch(ex: &mut Exec, node: &Node) -> NodeOutcome {
    let wanted = {
        let p = ex.param_str(node, "profile_id");
        if p.is_empty() {
            ex.profile_id.clone().unwrap_or_default()
        } else {
            p
        }
    };
    if wanted.is_empty() {
        return NodeOutcome::failed("no environment to launch");
    }
    let pid = if ex.param_str(node, "profile_id").is_empty() {
        ex.profile_id.clone().unwrap_or_default()
    } else {
        ex.profile_id = Some(wanted.clone());
        wanted.clone()
    };
    let headless = ex.param_bool(node, "headless", false);

    // Already up and drivable: reuse it. Re-launching would throw away the
    // session the earlier nodes built.
    if crate::process::Tracker::shared().cdp(&pid).is_some() {
        return NodeOutcome::ok(json!({ "profile_id": pid, "reused": true }));
    }
    if let Err(e) = crate::launch::launch_profile_synced(&pid, true, headless, None, 0, "").await {
        return NodeOutcome::failed(format!("launch failed: {e}"));
    }
    let timeout = ex.param_u64(node, "timeout_ms", 60_000);
    let deadline = std::time::Instant::now() + std::time::Duration::from_millis(timeout);
    while std::time::Instant::now() < deadline {
        if crate::process::Tracker::shared().cdp(&pid).is_some() {
            return NodeOutcome::ok(json!({ "profile_id": pid, "reused": false }));
        }
        if ex.cancelled() {
            return NodeOutcome::failed("cancelled while waiting for the browser");
        }
        tokio::time::sleep(std::time::Duration::from_millis(300)).await;
    }
    NodeOutcome::failed(format!("the browser did not expose CDP within {timeout}ms"))
}

// ---- page nodes ----

async fn node_click(ex: &mut Exec, node: &Node) -> NodeOutcome {
    let pid = match ex.profile() {
        Ok(p) => p.to_string(),
        Err(e) => return NodeOutcome::failed(format!("{e:#}")),
    };
    let selector = ex.param_str(node, "selector");
    if selector.is_empty() {
        return NodeOutcome::failed("no selector given");
    }
    let index = ex.param_u64(node, "index", 0) as usize;
    let dispatch = ex.param_bool(node, "trigger_event", false);
    let result = if index == 0 && !dispatch {
        crate::cdp_min::click(&pid, &selector).await
    } else {
        // Index other than the first, or an explicit event dispatch: do it in
        // the page, since `cdp_min::click` targets the first match with a real
        // pointer.
        let expr = format!(
            "(() => {{ const els = [...document.querySelectorAll({sel})]; \
             const el = els[{idx}]; \
             if (!el) return {{ ok: false, error: 'not found', count: els.length }}; \
             el.scrollIntoView({{ block: 'center' }}); \
             if ({dispatch}) {{ \
               el.dispatchEvent(new MouseEvent('mousedown', {{bubbles:true}})); \
               el.dispatchEvent(new MouseEvent('mouseup', {{bubbles:true}})); \
             }} \
             el.click(); return {{ ok: true, count: els.length }}; }})()",
            sel = json!(selector),
            idx = index,
            dispatch = dispatch
        );
        crate::cdp_min::evaluate(&pid, &expr).await
    };
    match result {
        Ok(v) => {
            if v.get("ok").and_then(|b| b.as_bool()) == Some(false) {
                return NodeOutcome::failed(format!(
                    "no element matched {} (index {index})",
                    selector
                ));
            }
            let wait = ex.param_u64(node, "wait_ms", 300);
            if wait > 0 {
                sleep_interruptible(ex, wait).await;
            }
            NodeOutcome::ok(v)
        }
        Err(e) => NodeOutcome::failed(format!("{e:#}")),
    }
}

async fn node_fill(ex: &mut Exec, node: &Node) -> NodeOutcome {
    let pid = match ex.profile() {
        Ok(p) => p.to_string(),
        Err(e) => return NodeOutcome::failed(format!("{e:#}")),
    };
    let selector = ex.param_str(node, "selector");
    if selector.is_empty() {
        return NodeOutcome::failed("no selector given");
    }
    let value = ex.param_str(node, "value");
    let clear = ex.param_bool(node, "clear_first", false);
    let delay = ex.param_u64(node, "delay_ms", 30);

    if delay == 0 {
        // Paste-style: one shot, no keystrokes.
        let expr = format!(
            "(() => {{ const el = document.querySelector({sel}); \
             if (!el) return {{ ok: false, error: 'not found' }}; \
             el.focus(); \
             if ({clear}) {{ el.value = ''; }} \
             el.value = {val}; \
             el.dispatchEvent(new Event('input', {{ bubbles: true }})); \
             el.dispatchEvent(new Event('change', {{ bubbles: true }})); \
             return {{ ok: true }}; }})()",
            sel = json!(selector),
            clear = clear,
            val = json!(value)
        );
        return match crate::cdp_min::evaluate(&pid, &expr).await {
            Ok(v) if v.get("ok").and_then(|b| b.as_bool()) == Some(false) => {
                NodeOutcome::failed(format!("no element matched {selector}"))
            }
            Ok(v) => NodeOutcome::ok(v),
            Err(e) => NodeOutcome::failed(format!("{e:#}")),
        };
    }

    // Typing rhythm: focus + clear through the page, then real key events, so
    // inputs that react to keydown/keyup see them.
    let prep = format!(
        "(() => {{ const el = document.querySelector({sel}); \
         if (!el) return {{ ok: false, error: 'not found' }}; \
         el.focus(); \
         if ({clear}) {{ el.value = ''; el.dispatchEvent(new Event('input', {{bubbles:true}})); }} \
         return {{ ok: true }}; }})()",
        sel = json!(selector),
        clear = clear
    );
    match crate::cdp_min::evaluate(&pid, &prep).await {
        Ok(v) if v.get("ok").and_then(|b| b.as_bool()) == Some(false) => {
            return NodeOutcome::failed(format!("no element matched {selector}"))
        }
        Ok(_) => {}
        Err(e) => return NodeOutcome::failed(format!("{e:#}")),
    }
    for ch in value.chars() {
        let key = ch.to_string();
        let code = key_char_code(ch);
        if let Err(e) = crate::cdp_min::page_command(
            &pid,
            "Input.insertText",
            json!({ "text": key }),
        )
        .await
        {
            return NodeOutcome::failed(format!("typing failed: {e:#}"));
        }
        // `insertText` does not fire key events; a widget watching keydown
        // (autocomplete, "enabled when you type") needs the dispatch too.
        let _ = crate::cdp_min::page_command(
            &pid,
            "Input.dispatchKeyEvent",
            json!({
                "type": "keydown",
                "text": key,
                "key": key,
                "code": code,
                "windowsVirtualKeyCode": ch as u32,
            }),
        )
        .await;
        let _ = crate::cdp_min::page_command(
            &pid,
            "Input.dispatchKeyEvent",
            json!({
                "type": "keyup",
                "key": key,
                "code": code,
                "windowsVirtualKeyCode": ch as u32,
            }),
        )
        .await;
        if delay > 0 {
            sleep_interruptible(ex, delay).await;
        }
    }
    NodeOutcome::ok(json!({ "chars": value.chars().count() }))
}

fn key_char_code(ch: char) -> String {
    if ch.is_ascii_alphabetic() {
        format!("Key{}", ch.to_ascii_uppercase())
    } else if ch.is_ascii_digit() {
        format!("Digit{ch}")
    } else {
        match ch {
            ' ' => "Space".into(),
            '@' => "Digit2".into(),
            '.' => "Period".into(),
            '-' => "Minus".into(),
            '_' => "Minus".into(),
            ':' => "Semicolon".into(),
            '/' => "Slash".into(),
            _ => String::new(),
        }
    }
}

async fn node_select(ex: &mut Exec, node: &Node) -> NodeOutcome {
    let pid = match ex.profile() {
        Ok(p) => p.to_string(),
        Err(e) => return NodeOutcome::failed(format!("{e:#}")),
    };
    let selector = ex.param_str(node, "selector");
    let value = ex.param_str(node, "value");
    if selector.is_empty() || value.is_empty() {
        return NodeOutcome::failed("both a selector and a value are required");
    }
    let expr = format!(
        "(() => {{ const el = document.querySelector({sel}); \
         if (!el) return {{ ok: false, error: 'not found' }}; \
         const want = {val}; \
         let hit = null; \
         for (const o of el.options || []) {{ \
           if (o.value === want) {{ hit = o; break; }} \
         }} \
         if (!hit) {{ for (const o of el.options || []) {{ \
           if ((o.textContent || '').trim() === want) {{ hit = o; break; }} \
         }} }} \
         if (!hit) return {{ ok: false, error: 'no matching option', options: (el.options||[]).length }}; \
         el.value = hit.value; \
         el.dispatchEvent(new Event('input', {{ bubbles: true }})); \
         el.dispatchEvent(new Event('change', {{ bubbles: true }})); \
         return {{ ok: true, value: hit.value }}; }})()",
        sel = json!(selector),
        val = json!(value)
    );
    match crate::cdp_min::evaluate(&pid, &expr).await {
        Ok(v) if v.get("ok").and_then(|b| b.as_bool()) == Some(false) => NodeOutcome::failed(
            v.get("error")
                .and_then(|e| e.as_str())
                .unwrap_or("selection failed")
                .to_string(),
        ),
        Ok(v) => NodeOutcome::ok(v),
        Err(e) => NodeOutcome::failed(format!("{e:#}")),
    }
}

async fn node_set_checked(ex: &mut Exec, node: &Node) -> NodeOutcome {
    let pid = match ex.profile() {
        Ok(p) => p.to_string(),
        Err(e) => return NodeOutcome::failed(format!("{e:#}")),
    };
    let selector = ex.param_str(node, "selector");
    let want = ex.param_str(node, "state") != "uncheck";
    let expr = format!(
        "(() => {{ const el = document.querySelector({sel}); \
         if (!el) return {{ ok: false, error: 'not found' }}; \
         const want = {want}; \
         el.scrollIntoView({{ block: 'center' }}); \
         if (el.checked !== want) el.click(); \
         return {{ ok: true, checked: el.checked }}; }})()",
        sel = json!(selector),
        want = want
    );
    match crate::cdp_min::evaluate(&pid, &expr).await {
        Ok(v) if v.get("ok").and_then(|b| b.as_bool()) == Some(false) => {
            NodeOutcome::failed(format!("no element matched {selector}"))
        }
        Ok(v) => NodeOutcome::ok(v),
        Err(e) => NodeOutcome::failed(format!("{e:#}")),
    }
}

async fn node_press_key(ex: &mut Exec, node: &Node) -> NodeOutcome {
    let pid = match ex.profile() {
        Ok(p) => p.to_string(),
        Err(e) => return NodeOutcome::failed(format!("{e:#}")),
    };
    let selector = ex.param_str(node, "selector");
    if !selector.is_empty() {
        let expr = format!(
            "(() => {{ const el = document.querySelector({sel}); \
             if (!el) return {{ ok: false }}; el.focus(); return {{ ok: true }}; }})()",
            sel = json!(selector)
        );
        match crate::cdp_min::evaluate(&pid, &expr).await {
            Ok(v) if v.get("ok").and_then(|b| b.as_bool()) == Some(false) => {
                return NodeOutcome::failed(format!("no element matched {selector}"))
            }
            Ok(_) => {}
            Err(e) => return NodeOutcome::failed(format!("{e:#}")),
        }
    }
    let key = ex.param_str(node, "key");
    let (vk, code) = virtual_key(&key);
    let base = json!({
        "key": key,
        "code": code,
        "windowsVirtualKeyCode": vk,
        "nativeVirtualKeyCode": vk,
    });
    let mut down = base.clone();
    down["type"] = json!("keyDown");
    let mut up = base;
    up["type"] = json!("keyUp");
    if let Err(e) = crate::cdp_min::page_command(&pid, "Input.dispatchKeyEvent", down).await {
        return NodeOutcome::failed(format!("{e:#}"));
    }
    if let Err(e) = crate::cdp_min::page_command(&pid, "Input.dispatchKeyEvent", up).await {
        return NodeOutcome::failed(format!("{e:#}"));
    }
    NodeOutcome::ok(json!({ "key": key }))
}

fn virtual_key(key: &str) -> (u32, String) {
    match key {
        "Enter" => (13, "Enter".into()),
        "Tab" => (9, "Tab".into()),
        "Escape" => (27, "Escape".into()),
        "Backspace" => (8, "Backspace".into()),
        "Delete" => (46, "Delete".into()),
        "Space" => (32, "Space".into()),
        "ArrowUp" => (38, "ArrowUp".into()),
        "ArrowDown" => (40, "ArrowDown".into()),
        "ArrowLeft" => (37, "ArrowLeft".into()),
        "ArrowRight" => (39, "ArrowRight".into()),
        "PageUp" => (33, "PageUp".into()),
        "PageDown" => (34, "PageDown".into()),
        "Home" => (36, "Home".into()),
        "End" => (35, "End".into()),
        other => {
            let ch = other.chars().next().unwrap_or(' ');
            (ch as u32, key_char_code(ch))
        }
    }
}

async fn node_hover(ex: &mut Exec, node: &Node) -> NodeOutcome {
    let pid = match ex.profile() {
        Ok(p) => p.to_string(),
        Err(e) => return NodeOutcome::failed(format!("{e:#}")),
    };
    let selector = ex.param_str(node, "selector");
    if selector.is_empty() {
        return NodeOutcome::failed("no selector given");
    }
    let expr = format!(
        "(() => {{ const el = document.querySelector({sel}); \
         if (!el) return {{ ok: false }}; \
         el.scrollIntoView({{ block: 'center' }}); \
         const r = el.getBoundingClientRect(); \
         return {{ ok: true, x: r.left + r.width/2, y: r.top + r.height/2 }}; }})()",
        sel = json!(selector)
    );
    let pos = match crate::cdp_min::evaluate(&pid, &expr).await {
        Ok(v) if v.get("ok").and_then(|b| b.as_bool()) == Some(true) => v,
        Ok(_) => return NodeOutcome::failed(format!("no element matched {selector}")),
        Err(e) => return NodeOutcome::failed(format!("{e:#}")),
    };
    let x = pos.get("x").and_then(|n| n.as_f64()).unwrap_or(0.0);
    let y = pos.get("y").and_then(|n| n.as_f64()).unwrap_or(0.0);
    if let Err(e) = crate::cdp_min::page_command(
        &pid,
        "Input.dispatchMouseEvent",
        json!({ "type": "mouseMoved", "x": x, "y": y }),
    )
    .await
    {
        return NodeOutcome::failed(format!("{e:#}"));
    }
    let wait = ex.param_u64(node, "wait_ms", 300);
    if wait > 0 {
        sleep_interruptible(ex, wait).await;
    }
    NodeOutcome::ok(json!({ "x": x, "y": y }))
}

async fn node_scroll(ex: &mut Exec, node: &Node) -> NodeOutcome {
    let pid = match ex.profile() {
        Ok(p) => p.to_string(),
        Err(e) => return NodeOutcome::failed(format!("{e:#}")),
    };
    let mode = ex.param_str(node, "mode");
    let selector = ex.param_str(node, "selector");
    match mode.as_str() {
        "element" => {
            if selector.is_empty() {
                return NodeOutcome::failed("element mode needs a selector");
            }
            let expr = format!(
                "(() => {{ const el = document.querySelector({sel}); \
                 if (!el) return {{ ok: false }}; \
                 el.scrollIntoView({{ block: 'center' }}); return {{ ok: true }}; }})()",
                sel = json!(selector)
            );
            match crate::cdp_min::evaluate(&pid, &expr).await {
                Ok(v) if v.get("ok").and_then(|b| b.as_bool()) == Some(false) => {
                    NodeOutcome::failed(format!("no element matched {selector}"))
                }
                Ok(v) => NodeOutcome::ok(v),
                Err(e) => NodeOutcome::failed(format!("{e:#}")),
            }
        }
        "top" | "bottom" => match crate::cdp_min::scroll(&pid, 0, mode.as_str()).await {
            Ok(v) => NodeOutcome::ok(v),
            Err(e) => NodeOutcome::failed(format!("{e:#}")),
        },
        _ => {
            let y = ex.param_num(node, "y", 600.0) as i64;
            match crate::cdp_min::scroll(&pid, y, "").await {
                Ok(v) => NodeOutcome::ok(v),
                Err(e) => NodeOutcome::failed(format!("{e:#}")),
            }
        }
    }
}

async fn node_wait_element(ex: &mut Exec, node: &Node) -> NodeOutcome {
    let pid = match ex.profile() {
        Ok(p) => p.to_string(),
        Err(e) => return NodeOutcome::failed(format!("{e:#}")),
    };
    let selector = ex.param_str(node, "selector");
    if selector.is_empty() {
        return NodeOutcome::failed("no selector given");
    }
    let state = ex.param_str(node, "state");
    let timeout = ex.param_u64(node, "timeout_ms", 15_000).max(1);
    match crate::cdp_min::wait_for_element(&pid, &selector, &state, timeout).await {
        Ok(v) if v.get("ok").and_then(|b| b.as_bool()) == Some(true) => NodeOutcome::ok(v),
        Ok(_) => NodeOutcome::failed(format!(
            "`{selector}` did not become {state} within {timeout}ms"
        )),
        Err(e) => NodeOutcome::failed(format!("{e:#}")),
    }
}

async fn node_wait_url(ex: &mut Exec, node: &Node) -> NodeOutcome {
    let pid = match ex.profile() {
        Ok(p) => p.to_string(),
        Err(e) => return NodeOutcome::failed(format!("{e:#}")),
    };
    let needle = ex.param_str(node, "contains");
    if needle.is_empty() {
        return NodeOutcome::failed("no URL fragment given");
    }
    let timeout = ex.param_u64(node, "timeout_ms", 30_000);
    let deadline = std::time::Instant::now() + std::time::Duration::from_millis(timeout);
    loop {
        if ex.cancelled() {
            return NodeOutcome::failed("cancelled while waiting for the URL");
        }
        let url = match crate::cdp_min::evaluate(&pid, "location.href").await {
            Ok(Value::String(s)) => s,
            Ok(_) => String::new(),
            Err(e) => return NodeOutcome::failed(format!("{e:#}")),
        };
        if url.contains(&needle) {
            return NodeOutcome::ok(json!({ "url": url }));
        }
        if std::time::Instant::now() >= deadline {
            return NodeOutcome::failed(format!(
                "the URL never contained `{needle}` within {timeout}ms (last: {url})"
            ));
        }
        tokio::time::sleep(std::time::Duration::from_millis(250)).await;
    }
}

async fn node_get_text(ex: &mut Exec, node: &Node) -> NodeOutcome {
    let pid = match ex.profile() {
        Ok(p) => p.to_string(),
        Err(e) => return NodeOutcome::failed(format!("{e:#}")),
    };
    let selector = ex.param_str(node, "selector");
    let save = ex.param_str(node, "save");
    let mode = ex.param_str(node, "mode");
    let attribute = ex.param_str(node, "attribute");
    let all = ex.param_bool(node, "all", false);
    if selector.is_empty() {
        return NodeOutcome::failed("no selector given");
    }
    if mode == "attribute" && attribute.is_empty() {
        return NodeOutcome::failed("attribute mode needs an attribute name");
    }

    // One reader per mode; `attribute` is the only parametrised one.
    let pick = match mode.as_str() {
        "innerText" => "return el.innerText || '';".to_string(),
        "html" => "return el.innerHTML || '';".to_string(),
        "value" => "return el.value !== undefined ? el.value : '';".to_string(),
        "href" => "return el.href || el.getAttribute('href') || '';".to_string(),
        "src" => "return el.src || el.getAttribute('src') || '';".to_string(),
        "attribute" => format!(
            "return el.getAttribute({attr}) || '';",
            attr = json!(attribute)
        ),
        // `text` (the default) is the trimmed visible text.
        _ => "return (el.innerText || el.textContent || '').trim();".to_string(),
    };
    let expr = format!(
        "(() => {{ const els = [...document.querySelectorAll({sel})]; \
           const pick = (el) => {{ {pick} }}; {body} }})()",
        sel = json!(selector),
        pick = pick,
        body = if all {
            "return { ok: true, values: els.map(pick) };"
        } else {
            "if (!els.length) return { ok: false }; return { ok: true, value: pick(els[0]) };"
        }
    );

    match crate::cdp_min::evaluate(&pid, &expr).await {
        Ok(v) if v.get("ok").and_then(|b| b.as_bool()) == Some(false) => {
            NodeOutcome::failed(format!("no element matched {selector}"))
        }
        Ok(v) => {
            let value = if all {
                v.get("values").cloned().unwrap_or(Value::Null)
            } else {
                v.get("value").cloned().unwrap_or(Value::Null)
            };
            if !save.is_empty() {
                ex.set_var(&save, value.clone());
            }
            NodeOutcome::ok(json!({ "value": mask_short(&value) }))
        }
        Err(e) => NodeOutcome::failed(format!("{e:#}")),
    }
}

async fn node_evaluate(ex: &mut Exec, node: &Node) -> NodeOutcome {
    let pid = match ex.profile() {
        Ok(p) => p.to_string(),
        Err(e) => return NodeOutcome::failed(format!("{e:#}")),
    };
    let expression = ex.param_str(node, "expression");
    let save = ex.param_str(node, "save");
    if expression.trim().is_empty() {
        return NodeOutcome::failed("no expression given");
    }
    match crate::cdp_min::evaluate(&pid, &expression).await {
        Ok(v) => {
            if !save.is_empty() {
                ex.set_var(&save, v.clone());
            }
            NodeOutcome::ok(json!({ "value": mask_short(&v) }))
        }
        Err(e) => NodeOutcome::failed(format!("{e:#}")),
    }
}

async fn node_upload(ex: &mut Exec, node: &Node) -> NodeOutcome {
    let pid = match ex.profile() {
        Ok(p) => p.to_string(),
        Err(e) => return NodeOutcome::failed(format!("{e:#}")),
    };
    let selector = ex.param_str(node, "selector");
    let path = ex.param_str(node, "path");
    if selector.is_empty() || path.is_empty() {
        return NodeOutcome::failed("both a selector and a file path are required");
    }
    if !std::path::Path::new(&path).is_file() {
        return NodeOutcome::failed(format!("no such file: {path}"));
    }
    // `DOM.setFileInputFiles` needs a node id, not a selector.
    let doc = match crate::cdp_min::page_command(&pid, "DOM.getDocument", json!({})).await {
        Ok(v) => v,
        Err(e) => return NodeOutcome::failed(format!("{e:#}")),
    };
    let root = doc
        .pointer("/result/root/nodeId")
        .or_else(|| doc.pointer("/root/nodeId"))
        .and_then(|n| n.as_i64());
    let Some(root) = root else {
        return NodeOutcome::failed("could not resolve the document root");
    };
    let q = match crate::cdp_min::page_command(
        &pid,
        "DOM.querySelector",
        json!({ "nodeId": root, "selector": selector }),
    )
    .await
    {
        Ok(v) => v,
        Err(e) => return NodeOutcome::failed(format!("{e:#}")),
    };
    let node_id = q
        .pointer("/result/nodeId")
        .or_else(|| q.pointer("/nodeId"))
        .and_then(|n| n.as_i64())
        .unwrap_or(0);
    if node_id == 0 {
        return NodeOutcome::failed(format!("no element matched {selector}"));
    }
    match crate::cdp_min::page_command(
        &pid,
        "DOM.setFileInputFiles",
        json!({ "nodeId": node_id, "files": [path] }),
    )
    .await
    {
        Ok(_) => NodeOutcome::ok(json!({ "file": path })),
        Err(e) => NodeOutcome::failed(format!("{e:#}")),
    }
}

async fn node_extract_list(ex: &mut Exec, node: &Node) -> NodeOutcome {
    let pid = match ex.profile() {
        Ok(p) => p.to_string(),
        Err(e) => return NodeOutcome::failed(format!("{e:#}")),
    };
    let container = ex.param_str(node, "container");
    let fields_raw = ex.param_str(node, "fields");
    let save = ex.param_str(node, "save");
    let limit = ex.param_u64(node, "limit", 0);
    let attribute = ex.param_str(node, "attribute");
    if container.is_empty() {
        return NodeOutcome::failed("no item selector given");
    }
    let fields: serde_json::Map<String, Value> = match serde_json::from_str(&fields_raw) {
        Ok(Value::Object(o)) => o,
        Ok(_) => return NodeOutcome::failed("fields must be a JSON object"),
        Err(e) => return NodeOutcome::failed(format!("fields is not valid JSON: {e}")),
    };
    if fields.is_empty() {
        return NodeOutcome::failed("fields is empty");
    }
    // The whole extraction runs in the page: one round trip regardless of how
    // many items there are.
    let expr = format!(
        "(() => {{ \
           const fields = {fields}; \
           const attr = {attr}; \
           const items = [...document.querySelectorAll({container})]; \
           const limit = {limit}; \
           const out = items.map((el) => {{ \
             const row = {{}}; \
             for (const [key, sel] of Object.entries(fields)) {{ \
               const target = sel ? el.querySelector(sel) : el; \
               if (!target) {{ row[key] = null; continue; }} \
               row[key] = attr ? target.getAttribute(attr) : (target.innerText || target.textContent || '').trim(); \
             }} \
             return row; \
           }}); \
           return {{ ok: true, rows: limit > 0 ? out.slice(0, limit) : out }}; \
         }})()",
        fields = json!(fields),
        attr = json!(attribute),
        container = json!(container),
        limit = limit
    );
    match crate::cdp_min::evaluate(&pid, &expr).await {
        Ok(v) => {
            let rows = v.get("rows").cloned().unwrap_or(json!([]));
            let n = rows.as_array().map(|a| a.len()).unwrap_or(0);
            if !save.is_empty() {
                ex.set_var(&save, rows.clone());
            }
            NodeOutcome::ok(json!({ "rows": n, "sample": rows.as_array().and_then(|a| a.first()).cloned() }))
        }
        Err(e) => NodeOutcome::failed(format!("{e:#}")),
    }
}

async fn node_extract_table(ex: &mut Exec, node: &Node) -> NodeOutcome {
    let pid = match ex.profile() {
        Ok(p) => p.to_string(),
        Err(e) => return NodeOutcome::failed(format!("{e:#}")),
    };
    let selector = ex.param_str(node, "selector");
    let save = ex.param_str(node, "save");
    let header_row = ex.param_bool(node, "header_row", true);
    let format = if header_row { "json" } else { "rows" };
    let v = match crate::cdp_min::extract_table(&pid, &selector, format).await {
        Ok(v) => v,
        Err(e) => return NodeOutcome::failed(format!("{e:#}")),
    };
    let rows = v.get("rows").cloned().unwrap_or_else(|| v.clone());
    let n = rows.as_array().map(|a| a.len()).unwrap_or(0);
    if n == 0 {
        return NodeOutcome::failed(format!("no rows found in `{selector}`"));
    }
    if !save.is_empty() {
        ex.set_var(&save, rows.clone());
    }
    NodeOutcome::ok(json!({ "rows": n }))
}

// ---- mailbox nodes ----

async fn node_mail_allocate(ex: &mut Exec, node: &Node) -> NodeOutcome {
    let wanted = ex.param_str(node, "mailbox_id");
    let account = ex.param_str(node, "account_id");
    let profile = ex.param_str(node, "profile_id");
    let save = {
        let s = ex.param_str(node, "save");
        if s.is_empty() { "mailbox_id".to_string() } else { s }
    };
    let mailbox_param = wanted.trim().to_string();
    let result = crate::mail::allocate(
        if mailbox_param.is_empty() { None } else { Some(mailbox_param.as_str()) },
        if account.is_empty() { None } else { Some(account.as_str()) },
        if profile.is_empty() { None } else { Some(profile.as_str()) },
    );
    match result {
        Ok(mbox) => {
            ex.rented_mailbox = Some(mbox.id.clone());
            ex.set_var(&save, json!(mbox.id.clone()));
            ex.set_var("mailbox_address", json!(mbox.address.clone()));
            NodeOutcome::ok(json!({
                "mailbox_id": mbox.id,
                "address": mbox.address,
                "provider": mbox.provider.as_str(),
            }))
        }
        Err(e) => NodeOutcome::failed(format!("{e:#}")),
    }
}

/// The mailbox a code node should read: the node's param, else the one this run
/// rented, else the variable `mailbox_id`.
fn resolve_mailbox(ex: &Exec, node: &Node) -> Option<String> {
    let p = ex.param_str(node, "mailbox_id");
    if !p.trim().is_empty() {
        return Some(p.trim().to_string());
    }
    if let Some(m) = &ex.rented_mailbox {
        return Some(m.clone());
    }
    ex.lookup("mailbox_id")
        .and_then(|v| v.as_str().map(|s| s.to_string()))
}

async fn node_wait_email_code(ex: &mut Exec, node: &Node) -> NodeOutcome {
    let Some(mailbox) = resolve_mailbox(ex, node) else {
        return NodeOutcome::failed("no mailbox: rent one first, or set `mailbox_id`");
    };
    let save = {
        let s = ex.param_str(node, "save");
        if s.is_empty() { "code".to_string() } else { s }
    };
    let query = crate::mail::FindCode {
        subject_filter: ex.param_str(node, "subject"),
        from_filter: ex.param_str(node, "from"),
        // Only mail that arrived after this node started counts, so a rerun
        // does not pick up the previous run's code.
        since: Some(chrono::Utc::now().to_rfc3339()),
        pattern: ex.param_str(node, "pattern"),
    };
    let timeout = ex.param_u64(node, "timeout_secs", 120);
    match crate::mail::wait_code(&mailbox, query, timeout, 3000).await {
        Ok(found) => {
            ex.set_var(&save, json!(found.code.clone()));
            ex.set_var("mail_subject", json!(found.message.subject.clone()));
            NodeOutcome::ok(json!({
                "code": found.code,
                "subject": found.message.subject,
                "from": found.message.from,
            }))
        }
        Err(e) => NodeOutcome::failed(format!("{e:#}")),
    }
}

async fn node_mail_read(ex: &mut Exec, node: &Node) -> NodeOutcome {
    let Some(mailbox) = resolve_mailbox(ex, node) else {
        return NodeOutcome::failed("no mailbox: rent one first, or set `mailbox_id`");
    };
    let save = ex.param_str(node, "save");
    let save_subject = ex.param_str(node, "save_subject");
    let msgs = match crate::mail::messages(&mailbox, 1).await {
        Ok(m) => m,
        Err(e) => return NodeOutcome::failed(format!("{e:#}")),
    };
    let Some(latest) = msgs.into_iter().next() else {
        return NodeOutcome::failed("that mailbox has no messages");
    };
    let body = crate::mail::body_text(&mailbox, &latest.id)
        .await
        .unwrap_or_else(|_| latest.intro.clone());
    if !save.is_empty() {
        ex.set_var(&save, json!(body));
    }
    if !save_subject.is_empty() {
        ex.set_var(&save_subject, json!(latest.subject));
    }
    NodeOutcome::ok(json!({
        "subject": latest.subject,
        "from": latest.from,
        "chars": body.chars().count(),
    }))
}

fn node_mail_release(ex: &mut Exec, node: &Node) -> NodeOutcome {
    let Some(mailbox) = resolve_mailbox(ex, node) else {
        return NodeOutcome::failed("no mailbox to return");
    };
    match crate::mail::release(&mailbox) {
        Ok(_) => {
            if ex.rented_mailbox.as_deref() == Some(mailbox.as_str()) {
                ex.rented_mailbox = None;
            }
            NodeOutcome::ok(json!({ "released": mailbox }))
        }
        Err(e) => NodeOutcome::failed(format!("{e:#}")),
    }
}

async fn node_sms_code(ex: &mut Exec, node: &Node) -> NodeOutcome {
    let order_id = ex.param_str(node, "order_id");
    let save = {
        let s = ex.param_str(node, "save");
        if s.is_empty() { "code".to_string() } else { s }
    };
    let timeout = ex.param_u64(node, "timeout_secs", 180);
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(timeout);
    let wanted = if order_id.is_empty() {
        None
    } else {
        Some(order_id.clone())
    };
    let mut last_error = String::new();
    loop {
        if ex.cancelled() {
            return NodeOutcome::failed("cancelled while waiting for the SMS code");
        }
        match crate::sms::check_for_code(wanted.as_deref()).await {
            Ok(Some((order, code))) => {
                ex.set_var(&save, json!(code.clone()));
                return NodeOutcome::ok(json!({ "code": code, "order_id": order }));
            }
            Ok(None) => {}
            Err(e) => last_error = format!("{e:#}"),
        }
        if std::time::Instant::now() >= deadline {
            let detail = if last_error.is_empty() {
                String::new()
            } else {
                format!(" (last provider error: {last_error})")
            };
            return NodeOutcome::failed(format!(
                "no SMS code arrived within {timeout}s{detail}"
            ));
        }
        tokio::time::sleep(std::time::Duration::from_millis(3000)).await;
    }
}

async fn node_captcha(ex: &mut Exec, node: &Node) -> NodeOutcome {
    let pid = ex.profile_id.clone();
    let kind = ex.param_str(node, "kind");
    let site_key = ex.param_str(node, "site_key");
    let save = {
        let s = ex.param_str(node, "save");
        if s.is_empty() { "captcha".to_string() } else { s }
    };
    let page_url = {
        let u = ex.param_str(node, "page_url");
        if !u.is_empty() {
            u
        } else if let Some(p) = pid.as_deref() {
            match crate::cdp_min::evaluate(p, "location.href").await {
                Ok(Value::String(s)) => s,
                _ => String::new(),
            }
        } else {
            String::new()
        }
    };
    if page_url.is_empty() {
        return NodeOutcome::failed("no page URL: set one, or run this with a browser");
    }
    if crate::captcha::CaptchaKind::parse(&kind).is_none() {
        return NodeOutcome::failed(format!("unknown captcha kind `{kind}`"));
    }
    let task = crate::captcha::CaptchaTask {
        kind,
        image: None,
        site_key: (!site_key.is_empty()).then_some(site_key),
        page_url: Some(page_url),
        text_instructions: None,
        min_score: None,
    };
    match crate::captcha::solve(&task).await {
        Ok(res) => {
            ex.set_var(&save, json!(res.value.clone()));
            NodeOutcome::ok(json!({
                "token": mask_short(&json!(res.value)),
                "source": res.source,
                "took_ms": res.took_ms,
            }))
        }
        Err(e) => NodeOutcome::failed(format!("{e:#}")),
    }
}

async fn node_wait_run(ex: &mut Exec, node: &Node) -> NodeOutcome {
    let child = ex.param_str(node, "workflow_id");
    if child.is_empty() {
        return NodeOutcome::failed("no workflow chosen");
    }
    let profile = ex.profile_id.clone();
    let fail_if_child_fails = ex.param_bool(node, "fail_if_child_fails", false);
    let run_id = match start(&child, profile, "workflow") {
        Ok(id) => id,
        Err(e) => return NodeOutcome::failed(format!("{e:#}")),
    };
    // Poll the registry: the child runs detached so the UI can watch it too.
    loop {
        if ex.cancelled() {
            let _ = cancel(&run_id);
            return NodeOutcome::failed("cancelled while waiting for a sub-workflow");
        }
        match state_of(&run_id) {
            Some(s) if s.status == "running" => {
                tokio::time::sleep(std::time::Duration::from_millis(400)).await;
            }
            Some(s) => {
                let ok = s.status == "success";
                if ok || !fail_if_child_fails {
                    return NodeOutcome::ok(json!({ "run_id": run_id, "status": s.status }));
                }
                return NodeOutcome::failed(format!("sub-workflow {}", s.status));
            }
            // Already finished and evicted: read the record instead.
            None => {
                let rec = get_run(&run_id);
                let status = rec
                    .as_ref()
                    .map(|r| r.status.as_str().to_string())
                    .unwrap_or_else(|| "unknown".into());
                if status == "success" || !fail_if_child_fails {
                    return NodeOutcome::ok(json!({ "run_id": run_id, "status": status }));
                }
                return NodeOutcome::failed(format!("sub-workflow {status}"));
            }
        }
    }
}

async fn node_http(ex: &mut Exec, node: &Node) -> NodeOutcome {
    let method = ex.param_str(node, "method");
    let url = ex.param_str(node, "url");
    if url.is_empty() {
        return NodeOutcome::failed("no URL given");
    }
    let headers_raw = ex.param_raw(node, "headers");
    let headers: Value = if headers_raw.trim().is_empty() {
        json!({})
    } else {
        match serde_json::from_str(&headers_raw) {
            Ok(v) => v,
            Err(e) => return NodeOutcome::failed(format!("headers is not valid JSON: {e}")),
        }
    };
    let body = ex.param_str(node, "body");
    let save = ex.param_str(node, "save");
    let expect = ex.param_u64(node, "expect_status", 200);
    let timeout = ex.param_u64(node, "timeout_ms", 30_000);

    // The request runs inside the page, so it inherits the profile's cookies
    // and its bound proxy — an API call from Rust would bypass both, which is
    // the opposite of what an account workflow wants.
    let script = format!(
        "(async () => {{ \
           try {{ \
             const ctl = new AbortController(); \
             const timer = setTimeout(() => ctl.abort(), {timeout}); \
             const init = {{ method: {method}, headers: {headers}, signal: ctl.signal }}; \
             const body = {body}; \
             if (body) init.body = body; \
             const r = await fetch({url}, init); \
             clearTimeout(timer); \
             const text = await r.text(); \
             return {{ ok: true, status: r.status, body: text }}; \
           }} catch (e) {{ \
             return {{ ok: false, error: String(e && e.message || e) }}; \
           }} \
         }})()",
        timeout = timeout,
        method = json!(if method.is_empty() { "GET" } else { method.as_str() }),
        headers = headers,
        body = json!(body),
        url = json!(url),
    );

    let pid = match ex.profile() {
        Ok(p) => p.to_string(),
        Err(e) => {
            return NodeOutcome::failed(format!(
                "{e:#} (an HTTP node runs inside a page, to keep the profile's cookies and proxy)"
            ))
        }
    };
    let res = match crate::cdp_min::evaluate(&pid, &script).await {
        Ok(v) => v,
        Err(e) => return NodeOutcome::failed(format!("{e:#}")),
    };
    if res.get("ok").and_then(|b| b.as_bool()) == Some(false) {
        return NodeOutcome::failed(
            res.get("error")
                .and_then(|e| e.as_str())
                .unwrap_or("the request failed")
                .to_string(),
        );
    }
    let status = res.get("status").and_then(|s| s.as_i64()).unwrap_or(0);
    let text = res
        .get("body")
        .and_then(|b| b.as_str())
        .unwrap_or_default()
        .to_string();
    let parsed: Value = serde_json::from_str(&text).unwrap_or(Value::Null);

    if !save.is_empty() {
        ex.set_var(
            &save,
            json!({ "status": status, "body": text, "json": parsed }),
        );
    }
    if expect > 0 && status as u64 != expect {
        return NodeOutcome::failed(format!("the API answered HTTP {status}, expected {expect}"));
    }
    NodeOutcome::ok(json!({
        "status": status,
        "bytes": text.len(),
        "json_preview": if parsed.is_null() { Value::Null } else { mask_short(&parsed) },
    }))
}
