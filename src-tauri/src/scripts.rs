//! Automation script engine (自动化脚本引擎).
//!
//! Two halves:
//!   1. A recorder that instruments a live fingerprint window over CDP,
//!      listens to real clicks / edits / navigations ("浏览器里点一遍"),
//!      and turns them into ordered, replayable steps.
//!   2. A per-profile runner that replays a saved script's steps against the
//!      profile's own environment (fingerprint + proxy + cookies), with
//!      progress reporting, stop support and webhook events.
//!
//! Scripts are user content (scripts.json, vault-encrypted like proxies.json)
//! and carry no executable payload beyond the Eval steps the user chooses to
//! add; everything else is a small closed vocabulary of browser steps.
//!
//! Storage + actor pattern mirror scheduler.rs / robot.rs: process-global
//! caches with write-through saves, per-profile tokio tasks with abort
//! handles, and fire-and-forget callers.

use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::Mutex;
use std::time::{Duration, Instant};

use anyhow::{anyhow, Context, Result};
use serde::{Deserialize, Serialize};
use serde_json::json;

use crate::{cdp_min, launch, process::Tracker, store};

// ---- step vocabulary ----

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum Step {
    /// Navigate the active tab to a URL (waits for load).
    Navigate { url: String },
    /// Open a URL in a new tab.
    OpenTab { url: String },
    /// Click the n-th element matching the selector (default 0).
    Click { selector: String, #[serde(default)] index: u32 },
    /// Set an input / textarea / select value via the native setter + events.
    Fill { selector: String, value: String },
    /// Focus the selector and dispatch a real physical key (Enter/Tab/...).
    Press { selector: String, key: String },
    /// Wait a fixed amount of time.
    WaitMs { ms: u64 },
    /// Wait until the selector matches at least one element.
    WaitVisible { selector: String, #[serde(default = "default_wait_visible_ms")] timeout_ms: u64 },
    /// Scroll the page to an absolute Y offset.
    Scroll { y: i64 },
    /// Run a raw JS expression in the page (advanced).
    Eval { expression: String },
}

fn default_wait_visible_ms() -> u64 {
    10_000
}

impl Step {
    /// Short human-readable description of a step (UI + logs).
    pub fn describe(&self) -> String {
        match self {
            Step::Navigate { url } => format!("Navigate to {url}"),
            Step::OpenTab { url } => format!("Open tab {url}"),
            Step::Click { selector, index } => {
                if *index == 0 {
                    format!("Click {selector}")
                } else {
                    format!("Click {selector} [{index}]")
                }
            }
            Step::Fill { selector, value } => format!("Fill {selector} = {value}"),
            Step::Press { selector, key } => format!("Press {key} on {selector}"),
            Step::WaitMs { ms } => format!("Wait {} ms", ms),
            Step::WaitVisible { selector, .. } => format!("Wait for {selector}"),
            Step::Scroll { y } => format!("Scroll to y={y}"),
            Step::Eval { expression } => format!("Run JS: {expression}"),
        }
    }
}

// ---- persisted model ----

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct Script {
    pub id: String,
    pub name: String,
    pub description: String,
    pub steps: Vec<Step>,
    /// UTC RFC3339.
    pub created_at: String,
    /// UTC RFC3339.
    pub updated_at: String,
    pub run_count: u64,
    pub last_run_at: Option<String>,
    pub last_run_result: Option<String>,
}

impl Default for Script {
    fn default() -> Self {
        let now = chrono::Utc::now().to_rfc3339();
        Self {
            id: String::new(),
            name: String::new(),
            description: String::new(),
            steps: Vec::new(),
            created_at: now.clone(),
            updated_at: now,
            run_count: 0,
            last_run_at: None,
            last_run_result: None,
        }
    }
}

/// User-editable payload for create / update.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct ScriptInput {
    pub id: String,
    pub name: String,
    pub description: String,
    pub steps: Vec<Step>,
}

impl Default for ScriptInput {
    fn default() -> Self {
        Self {
            id: String::new(),
            name: String::new(),
            description: String::new(),
            steps: Vec::new(),
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
pub struct ScriptStore {
    pub scripts: Vec<Script>,
}

// ---- storage ----

pub fn path() -> Result<PathBuf> {
    Ok(store::config_root()?.join("scripts.json"))
}

fn load() -> Result<ScriptStore> {
    let p = path()?;
    if !p.exists() {
        return Ok(ScriptStore::default());
    }
    let body = crate::vault::read_text(&p)
        .or_else(|_| std::fs::read_to_string(&p))
        .unwrap_or_default();
    crate::store::parse_json_or_backup(&p, &body)
}

fn save(st: &ScriptStore) -> Result<()> {
    let body = serde_json::to_string_pretty(st)?;
    crate::vault::write_text(&path()?, &body)?;
    Ok(())
}

// ---- public CRUD ----

/// All saved scripts, newest first.
pub fn list() -> Result<Vec<Script>> {
    let mut st = load()?;
    st.scripts.sort_by(|a, b| b.updated_at.cmp(&a.updated_at));
    Ok(st.scripts)
}

pub fn get(id: &str) -> Result<Script> {
    load()?
        .scripts
        .into_iter()
        .find(|s| s.id == id)
        .ok_or_else(|| anyhow!("no script `{id}`"))
}

/// Create or update a script. An empty input id creates a fresh one.
pub fn save_entry(input: ScriptInput) -> Result<Script> {
    if input.name.trim().is_empty() {
        return Err(anyhow!("script needs a name"));
    }
    let now = chrono::Utc::now().to_rfc3339();
    let mut st = load()?;
    if input.id.is_empty() {
        let script = Script {
            id: uuid::Uuid::new_v4().simple().to_string(),
            name: input.name.trim().to_string(),
            description: input.description,
            steps: input.steps,
            created_at: now.clone(),
            updated_at: now,
            run_count: 0,
            last_run_at: None,
            last_run_result: None,
        };
        st.scripts.push(script.clone());
        save(&st)?;
        return Ok(script);
    }
    let Some(existing) = st.scripts.iter_mut().find(|s| s.id == input.id) else {
        return Err(anyhow!("no script `{}`", input.id));
    };
    existing.name = input.name.trim().to_string();
    existing.description = input.description;
    existing.steps = input.steps;
    existing.updated_at = now;
    let out = existing.clone();
    save(&st)?;
    Ok(out)
}

/// Remove a script; returns whether one was removed.
pub fn delete(id: &str) -> Result<bool> {
    let mut st = load()?;
    let before = st.scripts.len();
    st.scripts.retain(|s| s.id != id);
    if st.scripts.len() == before {
        return Ok(false);
    }
    save(&st)?;
    Ok(true)
}

/// Record a run outcome onto the script (persisted, shown in the UI).
fn mark_run(script_id: &str, result: Result<String, String>) {
    let mut st = match load() {
        Ok(s) => s,
        Err(_) => return,
    };
    let Some(script) = st.scripts.iter_mut().find(|s| s.id == script_id) else {
        return;
    };
    script.run_count = script.run_count.saturating_add(1);
    script.last_run_at = Some(chrono::Utc::now().to_rfc3339());
    script.last_run_result = Some(result.unwrap_or_else(|e| e));
    let _ = save(&st);
}

// ---- step execution (shared by runner + single-step test) ----

/// Run one step against a running profile.
pub async fn run_step(profile_id: &str, step: &Step) -> Result<()> {
    match step {
        Step::Navigate { url } => {
            cdp_min::navigate(profile_id, url, true).await?;
        }
        Step::OpenTab { url } => {
            cdp_min::open_tab(profile_id, url).await?;
        }
        Step::Click { selector, index } => {
            let expr = format!(
                "(function(){{var e=document.querySelectorAll({sel})[{idx}];if(!e)return {{ok:false}};e.scrollIntoView({{block:\"center\"}});e.click();return {{ok:true}};}})()",
                sel = json!(selector),
                idx = index
            );
            exec_retry(profile_id, &expr, 3).await?;
        }
        Step::Fill { selector, value } => {
            let expr = format!(
                "(function(){{var el=document.querySelector({sel});if(!el)return {{ok:false}};var tag=el.tagName;if(tag==='SELECT'){{var hit=false;for(var i=0;i<el.options.length;i++){{if(el.options[i].value===({val})||el.options[i].text===({val})){{el.selectedIndex=i;hit=true;break;}}}}if(!hit)return {{ok:false}};el.dispatchEvent(new Event('change',{{bubbles:true}}));return {{ok:true}};}}if(tag!=='INPUT'&&tag!=='TEXTAREA')return {{ok:false}};var proto=(tag==='TEXTAREA')?HTMLTextAreaElement.prototype:HTMLInputElement.prototype;var setter=Object.getOwnPropertyDescriptor(proto,'value').set;setter.call(el,{val});el.dispatchEvent(new Event('input',{{bubbles:true}}));el.dispatchEvent(new Event('change',{{bubbles:true}}));return {{ok:true}};}})()",
                sel = json!(selector),
                val = json!(value)
            );
            exec_retry(profile_id, &expr, 3).await?;
        }
        Step::Press { selector, key } => {
            let expr = format!(
                "(function(){{var el=document.querySelector({sel});if(!el)return {{ok:false}};el.focus();return {{ok:true}};}})()",
                sel = json!(selector)
            );
            exec_retry(profile_id, &expr, 3).await?;
            let (code, vk) = key_code(key).ok_or_else(|| anyhow!("unsupported key `{key}`"))?;
            cdp_min::page_command(
                profile_id,
                "Input.dispatchKeyEvent",
                json!({ "type": "keyDown", "key": key, "code": code, "windowsVirtualKeyCode": vk, "nativeVirtualKeyCode": vk }),
            )
            .await?;
            cdp_min::page_command(
                profile_id,
                "Input.dispatchKeyEvent",
                json!({ "type": "keyUp", "key": key, "code": code, "windowsVirtualKeyCode": vk, "nativeVirtualKeyCode": vk }),
            )
            .await?;
        }
        Step::WaitMs { ms } => {
            tokio::time::sleep(Duration::from_millis((*ms).min(3_600_000))).await;
        }
        Step::WaitVisible { selector, timeout_ms } => {
            let expr = format!("!!document.querySelector({sel})", sel = json!(selector));
            let deadline = Instant::now() + Duration::from_millis((*timeout_ms).min(60_000));
            loop {
                let v = cdp_min::evaluate(profile_id, &expr).await?;
                if v.as_bool().unwrap_or(false) {
                    break;
                }
                if Instant::now() >= deadline {
                    return Err(anyhow!("timed out waiting for {selector}"));
                }
                tokio::time::sleep(Duration::from_millis(400)).await;
            }
        }
        Step::Scroll { y } => {
            let expr = format!("window.scrollTo({{top:{y},behavior:\"instant\"}});true");
            cdp_min::evaluate(profile_id, &expr).await?;
        }
        Step::Eval { expression } => {
            cdp_min::evaluate(profile_id, expression).await?;
        }
    }
    Ok(())
}

/// Evaluate a `{ok: bool}` expression, retrying a few times so freshly
/// rendered elements have a chance to appear.
async fn exec_retry(profile_id: &str, expr: &str, tries: u32) -> Result<()> {
    for i in 0..tries {
        let v = cdp_min::evaluate(profile_id, expr).await?;
        if v.get("ok").and_then(|x| x.as_bool()).unwrap_or(false) {
            return Ok(());
        }
        if i + 1 < tries {
            tokio::time::sleep(Duration::from_millis(600)).await;
        }
    }
    Err(anyhow!("element not found or not actionable"))
}

fn key_code(key: &str) -> Option<(&'static str, u32)> {
    Some(match key {
        "Enter" => ("Enter", 13),
        "Tab" => ("Tab", 9),
        "Escape" | "Esc" => ("Escape", 27),
        "Backspace" => ("Backspace", 8),
        "Delete" => ("Delete", 46),
        "Space" => ("Space", 32),
        "ArrowUp" => ("ArrowUp", 38),
        "ArrowDown" => ("ArrowDown", 40),
        "ArrowLeft" => ("ArrowLeft", 37),
        "ArrowRight" => ("ArrowRight", 39),
        _ => return None,
    })
}

/// Run a single step against a running profile (editor "test" button).
pub async fn test_step(profile_id: &str, step: &Step) -> Result<()> {
    if Tracker::shared().cdp(profile_id).is_none() {
        return Err(anyhow!("profile is not running with CDP — start it first"));
    }
    run_step(profile_id, step).await
}
// ---- runner (per-profile script replay) ----

/// Live status of one script run (polled by the UI / REST API).
#[derive(Debug, Clone, Serialize)]
pub struct RunState {
    pub script_id: String,
    pub profile_id: String,
    pub running: bool,
    pub step_index: usize,
    pub step_total: usize,
    pub step_desc: String,
    pub error: Option<String>,
    pub started_at: String,
}

static RUNS: std::sync::LazyLock<Mutex<HashMap<String, tokio::task::AbortHandle>>> = std::sync::LazyLock::new(|| Mutex::new(HashMap::new()));
static RUN_STATES: std::sync::LazyLock<Mutex<HashMap<String, RunState>>> = std::sync::LazyLock::new(|| Mutex::new(HashMap::new()));

pub fn is_running(profile_id: &str) -> bool {
    RUNS.lock().map(|g| g.contains_key(profile_id)).unwrap_or(false)
}

pub fn running_ids() -> Vec<String> {
    RUNS.lock().map(|g| g.keys().cloned().collect()).unwrap_or_default()
}

/// Latest run state for a profile (or the finished state, kept briefly).
pub fn status(profile_id: &str) -> Option<RunState> {
    RUN_STATES.lock().ok().and_then(|g| g.get(profile_id).cloned())
}

/// Abort the running script; returns whether one was running.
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

/// Start a script on one profile. Returns Ok(false) when already running.
pub fn start(profile_id: &str, script_id: &str, headless: bool) -> Result<bool> {
    let script = get(script_id)?;
    {
        let mut g = RUNS.lock().map_err(|_| anyhow!("script registry poisoned"))?;
        if g.contains_key(profile_id) {
            return Ok(false);
        }
        let pid = profile_id.to_string();
        let handle = crate::spawn::detach(run_script(pid, script, headless));
        g.insert(profile_id.to_string(), handle.abort_handle());
    }
    Ok(true)
}

fn set_state(profile_id: &str, st: RunState) {
    if let Ok(mut g) = RUN_STATES.lock() {
        g.insert(profile_id.to_string(), st);
    }
}

async fn run_script(profile_id: String, script: Script, headless: bool) {
    eprintln!("[script] {profile_id}: running `{}` ({} steps)", script.name, script.steps.len());
    set_state(
        &profile_id,
        RunState {
            script_id: script.id.clone(),
            profile_id: profile_id.clone(),
            running: true,
            step_index: 0,
            step_total: script.steps.len(),
            step_desc: "starting".into(),
            error: None,
            started_at: chrono::Utc::now().to_rfc3339(),
        },
    );
    crate::webhook::fire(
        "script.started",
        json!({
            "profile_id": profile_id,
            "script_id": script.id,
            "script_name": script.name,
            "steps": script.steps.len(),
        }),
    );

    // Ensure a browser is up. CDP is always on these days, but launch with
    // the configured headless flag when the profile isn't running yet.
    if Tracker::shared().cdp(&profile_id).is_none() {
        if Tracker::shared().running().iter().any(|r| r.profile_id == profile_id) {
            eprintln!("[script] {profile_id}: running headed but no CDP — cannot drive it");
            fail_run(&profile_id, &script, "no_cdp_on_headed");
            return;
        }
        if let Err(e) = launch::launch_profile_synced(&profile_id, true, headless, None, 0, "").await {
            eprintln!("[script] {profile_id}: launch failed: {e}");
            fail_run(&profile_id, &script, &format!("launch_failed: {e}"));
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
        eprintln!("[script] {profile_id}: CDP never came up");
        fail_run(&profile_id, &script, "cdp_timeout");
        return;
    }

    let total = script.steps.len();
    let mut ok_steps = 0usize;
    for (i, step) in script.steps.iter().enumerate() {
        if !is_running(&profile_id) {
            break; // user stopped
        }
        let desc = step.describe();
        set_state(
            &profile_id,
            RunState {
                script_id: script.id.clone(),
                profile_id: profile_id.clone(),
                running: true,
                step_index: i,
                step_total: total,
                step_desc: desc.clone(),
                error: None,
                started_at: chrono::Utc::now().to_rfc3339(),
            },
        );
        crate::webhook::fire(
            "script.step",
            json!({
                "profile_id": profile_id,
                "script_id": script.id,
                "step_index": i,
                "step_total": total,
                "step": desc,
            }),
        );
        if let Err(e) = run_step(&profile_id, step).await {
            let msg = format!("step {} ({}) failed: {e}", i + 1, desc);
            eprintln!("[script] {profile_id}: {msg}");
            fail_run(&profile_id, &script, &msg);
            return;
        }
        ok_steps += 1;
    }

    set_state(
        &profile_id,
        RunState {
            script_id: script.id.clone(),
            profile_id: profile_id.clone(),
            running: false,
            step_index: ok_steps,
            step_total: total,
            step_desc: format!("finished, {ok_steps}/{total} steps"),
            error: None,
            started_at: chrono::Utc::now().to_rfc3339(),
        },
    );
    mark_run(&script.id, Ok(format!("{ok_steps}/{total} steps")));
    crate::webhook::fire(
        "script.finished",
        json!({
            "profile_id": profile_id,
            "script_id": script.id,
            "ok_steps": ok_steps,
            "step_total": total,
        }),
    );
    finish(&profile_id);
    eprintln!("[script] {profile_id}: done ({ok_steps}/{total})");
}

fn fail_run(profile_id: &str, script: &Script, msg: &str) {
    set_state(
        profile_id,
        RunState {
            script_id: script.id.clone(),
            profile_id: profile_id.to_string(),
            running: false,
            step_index: 0,
            step_total: script.steps.len(),
            step_desc: "failed".into(),
            error: Some(msg.to_string()),
            started_at: chrono::Utc::now().to_rfc3339(),
        },
    );
    mark_run(&script.id, Err(msg.to_string()));
    crate::webhook::fire(
        "script.failed",
        json!({
            "profile_id": profile_id,
            "script_id": script.id,
            "error": msg,
        }),
    );
    finish(profile_id);
}

fn finish(profile_id: &str) {
    if let Ok(mut g) = RUNS.lock() {
        g.remove(profile_id);
    }
}

// ---- recorder (visual flow recorder) ----

/// Instrumentation source injected into the current document (and every new
/// document while recording). It gathers raw DOM events into `window.__fxRec`
/// which the Rust poll task drains and converts into `Step`s.
const INJECT_JS: &str = r##"(function(){
  try {
    if (window.__fxRec) return;
    var r = { q: [] };
    window.__fxRec = r;
    function cssEscape(s){ if (window.CSS && CSS.escape) return CSS.escape(s); return s.replace(/[^a-zA-Z0-9_-]/g, "\\$&"); }
    function sel(el){
      if (!el || el.nodeType !== 1) return "";
      if (el.id) return "#" + cssEscape(el.id);
      var parts = [];
      var node = el;
      while (node && node.nodeType === 1 && parts.length < 8) {
        var part = node.tagName.toLowerCase();
        if (node.id) { part = "#" + cssEscape(node.id); parts.unshift(part); break; }
        var cls = Array.prototype.slice.call(node.classList).slice(0, 2).map(function(c){ return "." + cssEscape(c); }).join("");
        if (cls) part += cls;
        var parent = node.parentElement;
        if (parent) {
          var same = Array.prototype.filter.call(parent.children, function(c){ return c.tagName === node.tagName; });
          if (same.length > 1) part += ":nth-of-type(" + (Array.prototype.indexOf.call(parent.children, node) + 1) + ")";
        }
        parts.unshift(part);
        node = parent;
      }
      return parts.join(" > ");
    }
    function push(t, s, extra){
      var o = { t: t };
      if (s) o.s = s;
      if (extra) { for (var k in extra) o[k] = extra[k]; }
      r.q.push(o);
    }
    document.addEventListener("click", function(ev){
      var el = ev.target;
      if (!el || !el.closest) return;
      var a = el.closest("a[href]");
      if (a) { push("click", sel(a), { href: a.href }); return; }
      var b = el.closest("button, input[type=button], input[type=submit], input[type=reset], [role=button], select, textarea, [contenteditable=true]");
      if (b) push("click", sel(b), null);
    }, true);
    document.addEventListener("change", function(ev){
      var el = ev.target;
      if (!el || !el.tagName) return;
      var tag = el.tagName.toLowerCase();
      if (tag === "input" || tag === "textarea" || tag === "select") push("fill", sel(el), { v: el.value });
    }, true);
    document.addEventListener("submit", function(ev){
      var f = ev.target;
      if (!f || !f.tagName || f.tagName.toLowerCase() !== "form") return;
      var btn = f.querySelector("button[type=submit], input[type=submit]");
      if (btn) push("click", sel(btn), null); else push("submit", sel(f), null);
    }, true);
    var lastScroll = window.scrollY || 0, scrollT = null;
    window.addEventListener("scroll", function(){
      var y = window.scrollY || document.documentElement.scrollTop || 0;
      if (Math.abs(y - lastScroll) < 120) return;
      if (scrollT) return;
      scrollT = setTimeout(function(){ scrollT = null; lastScroll = y; push("scroll", null, { y: y }); }, 400);
    }, true);
  } catch (e) {}
})()"##;

/// Poll expression: drain the event queue and return it with the current URL.
const POLL_JS: &str = r#"(function(){
  try {
    var r = window.__fxRec;
    if (!r || !r.q) return { ev: [], url: location.href };
    var ev = r.q.splice(0, r.q.length);
    return { ev: ev, url: location.href };
  } catch (e) { return { ev: [], url: location.href }; }
})()"#;

/// Info surfaced while recording (UI + REST API).
#[derive(Debug, Clone, Serialize)]
pub struct RecordingInfo {
    pub profile_id: String,
    pub recording: bool,
    pub step_count: usize,
    /// Human-readable preview of the steps captured so far (newest last) —
    /// lets the UI show a live list while recording.
    pub steps: Vec<String>,
    pub started_at: String,
}

struct Recording {
    steps: Vec<Step>,
    last_url: String,
    /// Index (into steps) of the last click/submit that may cause navigation.
    nav_culprit: Option<usize>,
    /// href recorded with each culprit click, keyed by step index.
    click_hrefs: HashMap<usize, Option<String>>,
    /// selector -> last value, to dedupe repeated change events.
    fill_values: HashMap<String, String>,
    last_scroll: Option<i64>,
    /// Polls since the culprit was set without a URL change; stale culprits
    /// are dropped so a later manual navigation is not suppressed.
    culprit_ticks: u32,
    handle: tokio::task::AbortHandle,
    started_at: String,
}

static RECORDINGS: std::sync::LazyLock<Mutex<HashMap<String, Recording>>> = std::sync::LazyLock::new(|| Mutex::new(HashMap::new()));

pub fn record_status(profile_id: &str) -> Option<RecordingInfo> {
    let g = RECORDINGS.lock().ok()?;
    let rec = g.get(profile_id)?;
    Some(RecordingInfo {
        profile_id: profile_id.to_string(),
        recording: true,
        step_count: rec.steps.len(),
        steps: rec.steps.iter().map(|s| s.describe()).collect(),
        started_at: rec.started_at.clone(),
    })
}

/// Begin recording on a live profile. Launches a headed window with CDP when
/// the profile is not running yet.
pub async fn record_start(profile_id: &str) -> Result<()> {
    if RECORDINGS.lock().map(|g| g.contains_key(profile_id)).unwrap_or(false) {
        return Ok(()); // already recording
    }
    if Tracker::shared().cdp(profile_id).is_none() {
        if Tracker::shared().running().iter().any(|r| r.profile_id == profile_id) {
            return Err(anyhow!("profile is running headed without CDP — cannot instrument it"));
        }
        launch::launch_profile_synced(profile_id, true, false, None, 0, "")
            .await
            .context("launch profile for recording")?;
        // wait for CDP
        let mut ready = false;
        for _ in 0..20 {
            if Tracker::shared().cdp(profile_id).is_some() {
                ready = true;
                break;
            }
            tokio::time::sleep(Duration::from_millis(300)).await;
        }
        if !ready {
            return Err(anyhow!("CDP never came up for recording"));
        }
    }
    // Current document + every future document while recording.
    cdp_min::evaluate(profile_id, INJECT_JS).await?;
    cdp_min::page_command(profile_id, "Page.addScriptToEvaluateOnNewDocument", json!({ "source": INJECT_JS }))
        .await?;
    let url = cdp_min::evaluate(profile_id, "location.href")
        .await?
        .as_str()
        .map(|s| s.to_string())
        .unwrap_or_default();

    let handle = tokio::spawn(record_poll(profile_id.to_string())).abort_handle();
    let mut g = RECORDINGS.lock().map_err(|_| anyhow!("recorder registry poisoned"))?;
    g.insert(
        profile_id.to_string(),
        Recording {
            steps: Vec::new(),
            last_url: url,
            nav_culprit: None,
            click_hrefs: HashMap::new(),
            fill_values: HashMap::new(),
            last_scroll: None,
            culprit_ticks: 0,
            handle,
            started_at: chrono::Utc::now().to_rfc3339(),
        },
    );
    Ok(())
}

/// Stop recording and return the generated steps, newest actions first.
pub async fn record_stop(profile_id: &str) -> Result<Vec<Step>> {
    let rec = RECORDINGS
        .lock()
        .map_err(|_| anyhow!("recorder registry poisoned"))?
        .remove(profile_id)
        .ok_or_else(|| anyhow!("no active recording for `{profile_id}`"))?;
    rec.handle.abort();
    let steps = rec.steps.clone();
    // Best-effort teardown of the current page hook.
    let _ = cdp_min::evaluate(profile_id, "try{window.__fxRec=null}catch(e){}").await;
    Ok(steps)
}

async fn record_poll(profile_id: String) {
    let mut fails = 0u32;
    loop {
        tokio::time::sleep(Duration::from_millis(300)).await;
        let gone = RECORDINGS
            .lock()
            .map(|g| !g.contains_key(&profile_id))
            .unwrap_or(true);
        if gone {
            break;
        }
        let res = cdp_min::evaluate(&profile_id, POLL_JS).await;
        let Ok(v) = res else {
            fails += 1;
            if fails > 60 {
                // Browser gone; end the session so the task does not spin.
                let _ = RECORDINGS.lock().map(|mut g| g.remove(&profile_id));
                break;
            }
            continue;
        };
        fails = 0;
        let mut g = match RECORDINGS.lock() {
            Ok(g) => g,
            Err(_) => break,
        };
        let Some(rec) = g.get_mut(&profile_id) else { break };
        let url = v
            .get("url")
            .and_then(|u| u.as_str())
            .unwrap_or("")
            .to_string();
        let events = v
            .get("ev")
            .and_then(|e| e.as_array())
            .cloned()
            .unwrap_or_default();
        for e in events {
            let t = e.get("t").and_then(|x| x.as_str()).unwrap_or("");
            match t {
                "click" => {
                    let s = e.get("s").and_then(|x| x.as_str()).unwrap_or("").to_string();
                    if s.is_empty() {
                        continue;
                    }
                    let href = e.get("href").and_then(|x| x.as_str()).map(|s| s.to_string());
                    rec.steps.push(Step::Click { selector: s, index: 0 });
                    let idx = rec.steps.len() - 1;
                    rec.nav_culprit = Some(idx);
                    rec.click_hrefs.insert(idx, href);
                }
                "fill" => {
                    let s = e.get("s").and_then(|x| x.as_str()).unwrap_or("").to_string();
                    if s.is_empty() {
                        continue;
                    }
                    let val = e.get("v").and_then(|x| x.as_str()).unwrap_or("").to_string();
                    if rec.fill_values.get(&s) == Some(&val) {
                        continue;
                    }
                    rec.fill_values.insert(s.clone(), val.clone());
                    rec.steps.push(Step::Fill { selector: s, value: val });
                    // A fill between a click and the navigation makes the
                    // click culprit stale — keep the navigation.
                    rec.nav_culprit = None;
                    rec.click_hrefs.clear();
                }
                "submit" => {
                    let s = e.get("s").and_then(|x| x.as_str()).unwrap_or("").to_string();
                    if s.is_empty() {
                        continue;
                    }
                    let expr = format!(
                        "(function(){{var f=document.querySelector({sel});return f ? (f.requestSubmit ? (f.requestSubmit(),true) : (f.submit(),true)) : false;}})()",
                        sel = json!(s)
                    );
                    rec.steps.push(Step::Eval { expression: expr });
                    let idx = rec.steps.len() - 1;
                    rec.nav_culprit = Some(idx);
                    rec.click_hrefs.clear();
                }
                "scroll" => {
                    let y = e.get("y").and_then(|x| x.as_i64()).unwrap_or(0);
                    if rec.last_scroll == Some(y) {
                        continue;
                    }
                    rec.last_scroll = Some(y);
                    rec.steps.push(Step::Scroll { y });
                }
                _ => {}
            }
        }

        // Navigation detection: the URL changed without a recent click / form
        // submit that already explains it -> record an explicit Navigate.
        if !url.is_empty() && url != rec.last_url {
            let suppress = match rec.nav_culprit {
                Some(idx) => match rec.steps.get(idx) {
                    Some(Step::Click { selector, .. }) => {
                        let href_matches = rec
                            .click_hrefs
                            .get(&idx)
                            .and_then(|h| h.clone())
                            .map(|h| h == url)
                            // Click on a non-link (button / submit) — assume
                            // it caused the navigation.
                            .unwrap_or(true);
                        href_matches && !selector.is_empty()
                    }
                    // Form submit recorded as an Eval step — it caused this.
                    Some(Step::Eval { .. }) => true,
                    _ => false,
                },
                None => false,
            };
            if !suppress {
                rec.steps.push(Step::Navigate { url: url.clone() });
            }
            rec.last_url = url;
            rec.nav_culprit = None;
            rec.click_hrefs.clear();
            rec.fill_values.clear();
            rec.culprit_ticks = 0;
        } else if rec.nav_culprit.is_some() {
            rec.culprit_ticks += 1;
            if rec.culprit_ticks > 5 {
                rec.nav_culprit = None;
                rec.click_hrefs.clear();
                rec.culprit_ticks = 0;
            }
        }
    }
}
