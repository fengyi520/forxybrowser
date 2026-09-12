//! Agent script engine — the "I can run scripts" foundation.
//!
//! A JSON script is a small DAG of page steps that the agent can run against
//! one or many profiles:
//!
//! ```json
//! {
//!   "name": "daily login",
//!   "profiles": ["id1", "id2"],
//!   "retry": 2,
//!   "on_error": "continue",
//!   "steps": [
//!     { "type": "goto", "url": "https://example.com" },
//!     { "type": "wait_for", "selector": "#login", "state": "visible", "timeout_ms": 15000 },
//!     { "type": "fill", "selector": "input[name=email]", "value": "{{email}}" },
//!     { "type": "click", "selector": "button[type=submit]" },
//!     { "type": "wait_for", "selector": ".dashboard", "state": "visible", "timeout_ms": 20000 },
//!     { "type": "extract", "selector": "table", "format": "json", "save": "rows" },
//!     { "type": "evaluate", "expression": "document.title", "save": "title" },
//!     { "type": "scroll", "amount": 800 },
//!     { "type": "sleep", "ms": 2000 },
//!     { "type": "if", "condition": { "selector": ".captcha", "state": "visible" },
//!       "then": [{ "type": "click", "selector": ".captcha .close" }] },
//!     { "type": "loop", "count": 3, "steps": [{ "type": "scroll", "amount": 500 }] },
//!     { "type": "log", "text": "done {{title}}" }
//!   ]
//! }
//! ```
//!
//! Supported step `type`s: goto, wait_for, sleep, click, fill, evaluate,
//! extract, screenshot, scroll, if, loop, log.
//! `{{name}}` placeholders are substituted from values saved by `save` fields
//! and from `vars`. `retry` re-runs the whole script per profile; `on_error`:
//! "continue" keeps the rest of the steps, "abort" stops the script.

use anyhow::{anyhow, Context, Result};
use serde_json::{json, Value};
use std::collections::HashMap;

use crate::cdp_min;

/// Substitute `{{key}}` placeholders from a variable map.
fn render(template: &str, vars: &HashMap<String, Value>) -> String {
    let mut out = template.to_string();
    // Iterate from longest key so nested names don't partially match.
    let mut keys: Vec<&String> = vars.keys().collect();
    keys.sort_by_key(|k| std::cmp::Reverse(k.len()));
    for k in keys {
        let needle = format!("{{{{{k}}}}}");
        let replacement = match vars.get(k) {
            Some(Value::String(s)) => s.clone(),
            Some(v) => v.to_string(),
            None => String::new(),
        };
        out = out.replace(&needle, &replacement);
    }
    out
}

fn str_arg(step: &Value, key: &str) -> Result<String> {
    step.get(key)
        .and_then(|v| v.as_str())
        .map(|s| s.to_string())
        .ok_or_else(|| anyhow!("step missing string field `{key}`"))
}

fn clone_vars(vars: &HashMap<String, Value>) -> HashMap<String, Value> {
    vars.clone()
}

async fn run_step(
    profile_id: &str,
    step: &Value,
    vars: &mut HashMap<String, Value>,
) -> Result<Value> {
    let stype = step.get("type").and_then(|v| v.as_str()).unwrap_or("");
    match stype {
        "goto" => {
            let url = render(&str_arg(step, "url")?, vars);
            Ok(cdp_min::navigate(profile_id, &url, true).await?)
        }
        "wait_for" => {
            let selector = render(&str_arg(step, "selector")?, vars);
            let state = step
                .get("state")
                .and_then(|v| v.as_str())
                .unwrap_or("visible");
            let timeout_ms = step
                .get("timeout_ms")
                .and_then(|v| v.as_u64())
                .unwrap_or(15_000);
            let res = cdp_min::wait_for_element(profile_id, &selector, state, timeout_ms).await?;
            if res.get("ok").and_then(|v| v.as_bool()) != Some(true) {
                return Err(anyhow!(
                    "wait_for {state} timed out on {selector} after {timeout_ms}ms"
                ));
            }
            Ok(res)
        }
        "sleep" => {
            let ms = step.get("ms").and_then(|v| v.as_u64()).unwrap_or(1000);
            tokio::time::sleep(std::time::Duration::from_millis(ms)).await;
            Ok(json!({ "slept_ms": ms }))
        }
        "click" => {
            let selector = render(&str_arg(step, "selector")?, vars);
            Ok(cdp_min::click(profile_id, &selector).await?)
        }
        "fill" => {
            let selector = render(&str_arg(step, "selector")?, vars);
            let value = render(&str_arg(step, "value")?, vars);
            Ok(cdp_min::fill(profile_id, &selector, &value).await?)
        }
        "evaluate" => {
            let expression = render(&str_arg(step, "expression")?, vars);
            let value = cdp_min::evaluate(profile_id, &expression).await?;
            if let Some(name) = step.get("save").and_then(|v| v.as_str()) {
                vars.insert(name.to_string(), value.clone());
            }
            Ok(json!({ "value": value }))
        }
        "extract" => {
            let selector = render(&str_arg(step, "selector")?, vars);
            let format = step
                .get("format")
                .and_then(|v| v.as_str())
                .unwrap_or("json");
            let res = cdp_min::extract_table(profile_id, &selector, format).await?;
            if let Some(name) = step.get("save").and_then(|v| v.as_str()) {
                vars.insert(name.to_string(), res.clone());
            }
            Ok(res)
        }
        "screenshot" => {
            // Reuse the agent screenshot path: capture via CDP and store to a
            // temp file, returning the absolute path.
            let res = cdp_min::page_command(
                profile_id,
                "Page.captureScreenshot",
                json!({ "format": "jpeg", "quality": 60 }),
            )
            .await
            .context("screenshot failed")?;
            let data = res
                .pointer("/result/data")
                .and_then(|v| v.as_str())
                .unwrap_or("")
                .to_string();
            if data.is_empty() {
                return Err(anyhow!("screenshot returned no data"));
            }
            use base64::Engine as _;
            let bytes = base64::engine::general_purpose::STANDARD
                .decode(&data)
                .context("decode screenshot")?;
            let dir = std::env::temp_dir().join("forxybrowser-agent");
            let _ = std::fs::create_dir_all(&dir);
            let path = dir.join(format!(
                "shot-{profile_id}-{}.jpg",
                chrono::Utc::now().timestamp()
            ));
            std::fs::write(&path, &bytes).context("write screenshot")?;
            let out = json!({ "bytes": bytes.len(), "path": path.display().to_string() });
            if let Some(name) = step.get("save").and_then(|v| v.as_str()) {
                vars.insert(name.to_string(), out.clone());
            }
            Ok(out)
        }
        "scroll" => {
            let amount = step.get("amount").and_then(|v| v.as_i64()).unwrap_or(500);
            let to = step.get("to").and_then(|v| v.as_str()).unwrap_or("");
            Ok(cdp_min::scroll(profile_id, amount, to).await?)
        }
        "log" => {
            let text = render(&str_arg(step, "text")?, vars);
            Ok(json!({ "log": text }))
        }
        "if" => {
            let cond = step
                .get("condition")
                .cloned()
                .ok_or_else(|| anyhow!("if step needs a condition"))?;
            let matched = eval_condition(profile_id, &cond, vars).await?;
            let branch = if matched {
                step.get("then").cloned().unwrap_or(json!([]))
            } else {
                step.get("else").cloned().unwrap_or(json!([]))
            };
            Box::pin(run_steps(profile_id, &branch, vars)).await
        }
        "loop" => {
            let count = step.get("count").and_then(|v| v.as_u64()).unwrap_or(1);
            let body = step.get("steps").cloned().unwrap_or(json!([]));
            let mut results = Vec::new();
            for i in 0..count {
                let mut iter_vars = clone_vars(vars);
                iter_vars.insert("i".to_string(), json!(i));
                let r = Box::pin(run_steps(profile_id, &body, &mut iter_vars)).await?;
                results.push(r);
            }
            Ok(json!({ "loop": count, "iterations": results }))
        }
        _ => Err(anyhow!("unknown step type: {stype}")),
    }
}

async fn eval_condition(
    profile_id: &str,
    cond: &Value,
    vars: &HashMap<String, Value>,
) -> Result<bool> {
    let mut vars = clone_vars(vars);
    if let Some(expr) = cond.get("expression").and_then(|v| v.as_str()) {
        let rendered = render(expr, &vars);
        let v = cdp_min::evaluate(profile_id, &rendered).await?;
        if let Some(eq) = cond.get("equals").and_then(|v| v.as_str()) {
            return Ok(render(eq, &vars) == v.as_str().unwrap_or(""));
        }
        return Ok(truthy(&v));
    }
    if let Some(selector) = cond.get("selector").and_then(|v| v.as_str()) {
        let selector = render(selector, &mut vars);
        let state = cond.get("state").and_then(|v| v.as_str()).unwrap_or("visible");
        let res = cdp_min::wait_for_element(profile_id, &selector, state, 1500).await?;
        return Ok(res.get("ok").and_then(|v| v.as_bool()).unwrap_or(false));
    }
    Ok(false)
}

fn truthy(v: &Value) -> bool {
    match v {
        Value::Bool(b) => *b,
        Value::Number(n) => n.as_f64().map(|f| f != 0.0).unwrap_or(false),
        Value::String(s) => !s.is_empty() && s != "false" && s != "0",
        Value::Null => false,
        _ => true,
    }
}

async fn run_steps(
    profile_id: &str,
    steps: &Value,
    vars: &mut HashMap<String, Value>,
) -> Result<Value> {
    let array = steps
        .as_array()
        .ok_or_else(|| anyhow!("steps must be an array"))?;
    let mut logs = Vec::new();
    for (i, step) in array.iter().enumerate() {
        let stype = step.get("type").and_then(|v| v.as_str()).unwrap_or("?");
        let started = std::time::Instant::now();
        match run_step(profile_id, step, vars).await {
            Ok(out) => logs.push(json!({
                "step": i,
                "type": stype,
                "ok": true,
                "ms": started.elapsed().as_millis() as u64,
                "result": out,
            })),
            Err(e) => {
                let log = json!({
                    "step": i,
                    "type": stype,
                    "ok": false,
                    "ms": started.elapsed().as_millis() as u64,
                    "error": e.to_string(),
                });
                logs.push(log);
                return Err(anyhow!("step {i} ({stype}) failed: {e}"));
            }
        }
    }
    Ok(json!({ "steps": logs, "count": logs.len() }))
}

/// Run a whole script. Returns per-profile summaries.
pub async fn run_script(script: &Value, extra_vars: &HashMap<String, Value>) -> Result<Value> {
    let name = script.get("name").and_then(|v| v.as_str()).unwrap_or("script");
    let profiles: Vec<String> = script
        .get("profiles")
        .and_then(|v| v.as_array())
        .map(|a| a.iter().filter_map(|x| x.as_str().map(String::from)).collect())
        .unwrap_or_default();
    if profiles.is_empty() {
        return Err(anyhow!("script needs a non-empty profiles array"));
    }
    let retry: usize = script.get("retry").and_then(|v| v.as_u64()).unwrap_or(0) as usize;
    let on_error = script.get("on_error").and_then(|v| v.as_str()).unwrap_or("continue");
    let steps = script.get("steps").cloned().unwrap_or(json!([]));
    let global_vars = script.get("vars").cloned().unwrap_or(json!({}));

    let mut profile_results = Vec::new();
    let mut failures = Vec::new();
    for pid in &profiles {
        let mut vars = HashMap::new();
        for (k, v) in extra_vars {
            vars.insert(k.clone(), v.clone());
        }
        if let Some(obj) = global_vars.as_object() {
            for (k, v) in obj {
                vars.insert(k.clone(), v.clone());
            }
        }
        vars.insert("profile_id".to_string(), json!(pid));
        let mut last_err: Option<String> = None;
        let mut attempts = 0usize;
        loop {
            attempts += 1;
            match run_steps(pid, &steps, &mut vars).await {
                Ok(summary) => {
                    profile_results.push(json!({
                        "profile_id": pid,
                        "ok": true,
                        "attempts": attempts,
                        "vars": vars,
                        "summary": summary,
                    }));
                    break;
                }
                Err(e) => {
                    last_err = Some(e.to_string());
                    if attempts > retry {
                        failures.push(pid.clone());
                        profile_results.push(json!({
                            "profile_id": pid,
                            "ok": false,
                            "attempts": attempts,
                            "error": last_err.clone().unwrap_or_default(),
                        }));
                        if on_error == "abort" {
                            return Ok(json!({
                                "name": name,
                                "ok": false,
                                "aborted": true,
                                "profiles": profile_results,
                                "failed": failures,
                            }));
                        }
                        break;
                    }
                }
            }
        }
    }
    Ok(json!({
        "name": name,
        "ok": failures.is_empty(),
        "profiles": profile_results,
        "failed": failures,
    }))
}
