//! Agent tool implementations: page-automation primitives, account-pool
//! helpers, an in-tool documentation index and a health report. Kept out of
//! openai_api.rs (the dispatcher) so each tool body stays small and testable.

use anyhow::{anyhow, Result};
use serde_json::{json, Value};

use crate::{accounts, cdp_min, proxy};

// ---- page automation primitives ----

pub async fn wait_for_element(profile_id: &str, selector: &str, state: &str, timeout_ms: u64) -> Result<Value> {
    cdp_min::wait_for_element(profile_id, selector, state, timeout_ms).await.map_err(|e| anyhow!(e.to_string()))
}

pub async fn list_tabs(profile_id: &str) -> Result<Value> {
    cdp_min::list_tabs(profile_id).await.map_err(|e| anyhow!(e.to_string()))
}

pub async fn switch_tab(profile_id: &str, target_id: &str) -> Result<Value> {
    cdp_min::switch_tab(profile_id, target_id).await.map_err(|e| anyhow!(e.to_string()))
}

pub async fn close_tab(profile_id: &str, target_id: &str) -> Result<Value> {
    cdp_min::close_tab(profile_id, target_id).await.map_err(|e| anyhow!(e.to_string()))
}

pub async fn scroll(profile_id: &str, amount: i64, to: &str) -> Result<Value> {
    cdp_min::scroll(profile_id, amount, to).await.map_err(|e| anyhow!(e.to_string()))
}

pub async fn extract_table(profile_id: &str, selector: &str, format: &str) -> Result<Value> {
    cdp_min::extract_table(profile_id, selector, format).await.map_err(|e| anyhow!(e.to_string()))
}

pub async fn handle_dialog(profile_id: &str, accept: bool, prompt_text: &str) -> Result<Value> {
    cdp_min::handle_dialog(profile_id, accept, prompt_text).await.map_err(|e| anyhow!(e.to_string()))
}

// ---- engine-level init-script injection (引擎级注入) tools ----

/// Install a script at engine level: it runs on the current document right
/// away and on every future document (navigations included). Registered
/// scripts are replayed when the profile is relaunched within this session.
pub async fn inject_init_script(profile_id: &str, source: &str) -> Result<Value> {
    cdp_min::inject_init_script(profile_id, source).await.map_err(|e| anyhow!(e.to_string()))
}

/// List the init scripts currently registered for a profile (index + preview).
pub fn list_init_scripts(profile_id: &str) -> Result<Value> {
    cdp_min::list_init_scripts(profile_id).map_err(|e| anyhow!(e.to_string()))
}

/// Stop injecting the script at `index` on future documents / next launches.
pub fn remove_init_script(profile_id: &str, index: usize) -> Result<Value> {
    cdp_min::remove_init_script(profile_id, index).map_err(|e| anyhow!(e.to_string()))
}

/// Add or replace a protocol-level network interception rule for a profile.
/// Rules live in backend memory (like init scripts) and are re-applied on the
/// next launch while this backend process is alive. Rule shape:
/// { id, url (glob with *), method?, block?, request?{url,method,headers,post_data},
///   response?{status,headers,content_type,body,mock,mock_status} }.
/// block aborts the request, response.mock short-circuits without a network
/// call, request edits rewrite the outgoing request, and response fields
/// rewrite the real response body/status/headers.
pub fn set_network_rule(profile_id: &str, rule: &Value) -> Result<Value> {
    let rule: crate::fetch_intercept::NetRule = serde_json::from_value(rule.clone())
        .map_err(|e| anyhow!("invalid network rule: {e}"))?;
    crate::fetch_intercept::set_rule(profile_id, &rule)
}

/// List the network interception rules currently active for a profile.
pub fn list_network_rules(profile_id: &str) -> Result<Value> {
    crate::fetch_intercept::list_rules(profile_id)
}

/// Remove one network interception rule by id.
pub fn remove_network_rule(profile_id: &str, id: &str) -> Result<Value> {
    crate::fetch_intercept::remove_rule(profile_id, id)
}

/// Remove every network interception rule for a profile and stop its worker.
pub fn clear_network_rules(profile_id: &str) -> Result<Value> {
    crate::fetch_intercept::clear_rules(profile_id)
}

// ---- data-saver (省流) mode tools ----

/// Set a profile's data-saver (省流) mode and persist it to disk.
/// mode: "off" | "images" | "images_video" | "images_video_font".
/// images blocks Image/Imageset; +video also blocks Media; +font also blocks
/// Font. Scripts/Styles/XHR/Fetch/Document/WebSocket are never touched.
pub fn set_save_data_mode(profile_id: &str, mode: &str) -> Result<Value> {
    let mut stored = crate::profile::load_raw(profile_id)?;
    let m = mode.trim();
    if !matches!(m, "off" | "" | "images" | "images_video" | "images_video_font") {
        return Err(anyhow!("invalid save-data mode: {mode}"));
    }
    let resolved = if m.is_empty() { "off" } else { m };
    stored.meta.save_data = if resolved == "off" { None } else { Some(resolved.to_string()) };
    crate::profile::save_raw(&mut stored)?;
    let out = crate::fetch_intercept::set_save_data(profile_id, resolved)?;
    let mut v = out;
    if let Some(obj) = v.as_object_mut() {
        obj.insert("blocked_types".into(), json!(save_data_blocked_types(resolved)));
    }
    Ok(v)
}

/// Current data-saver mode for a profile (live backend state, persisted).
pub fn get_save_data_mode(profile_id: &str) -> Result<Value> {
    let mode = crate::fetch_intercept::save_data_mode(profile_id)
        .unwrap_or_else(|| "off".to_string());
    Ok(json!({
        "profile_id": profile_id,
        "save_data": mode,
        "blocked_types": save_data_blocked_types(&mode),
    }))
}

fn save_data_blocked_types(mode: &str) -> Vec<&'static str> {
    match mode {
        "images" => vec!["Image", "Imageset"],
        "images_video" => vec!["Image", "Imageset", "Media"],
        "images_video_font" => vec!["Image", "Imageset", "Media", "Font"],
        _ => vec![],
    }
}

// ---- account pool (账号池) tools ----

/// Query / filter accounts. Filters are optional and combinable.
pub fn accounts_list(platform: Option<&str>, status: Option<&str>, tag: Option<&str>) -> Result<Value> {
    let list = accounts::list().map_err(|e| anyhow!(e.to_string()))?;
    let items: Vec<Value> = list
        .into_iter()
        .filter(|a| {
            if let Some(p) = platform {
                if !p.is_empty() && a.platform != p {
                    return false;
                }
            }
            if let Some(s) = status {
                if !s.is_empty() && a.status != s {
                    return false;
                }
            }
            if let Some(t) = tag {
                if !t.is_empty() && !a.tags.iter().any(|x| x == t) {
                    return false;
                }
            }
            true
        })
        .map(account_to_json)
        .collect();
    Ok(json!({ "accounts": items, "count": items.len() }))
}

fn account_to_json(a: accounts::AccountEntry) -> Value {
    json!({
        "id": a.id,
        "platform": a.platform,
        "account_name": a.account_name,
        "profile_id": a.profile_id,
        "proxy_id": a.proxy_id,
        "status": a.status,
        "tags": a.tags,
        "notes": a.notes,
        "registered_at": a.registered_at,
        "created_at": a.created_at,
        "updated_at": a.updated_at,
        "cookie_status": a.cookie_status,
        "cookie_checked_at": a.cookie_checked_at,
    })
}

pub fn account_stats() -> Result<Value> {
    accounts::stats().map_err(|e| anyhow!(e.to_string()))
}

/// Batch register / update accounts from a JSON list. Each entry may set
/// platform, account_name, profile_id/proxy_id, status, tags, notes.
pub fn account_batch_save(entries: &Value) -> Result<Value> {
    let arr = entries
        .as_array()
        .ok_or_else(|| anyhow!("accounts must be an array"))?;
    let mut saved = Vec::new();
    for e in arr {
        let mut entry = accounts::AccountEntry::default();
        if let Some(id) = e.get("id").and_then(|v| v.as_str()) {
            if let Ok(Some(existing)) = accounts::get(id) {
                entry = existing;
            } else {
                entry.id = id.to_string();
            }
        }
        if let Some(p) = e.get("platform").and_then(|v| v.as_str()) {
            entry.platform = p.to_string();
        }
        if let Some(n) = e.get("account_name").and_then(|v| v.as_str()) {
            entry.account_name = n.to_string();
        }
        if let Some(p) = e.get("profile_id").and_then(|v| v.as_str()) {
            entry.profile_id = Some(p.to_string());
        }
        if let Some(p) = e.get("proxy_id").and_then(|v| v.as_str()) {
            entry.proxy_id = Some(p.to_string());
        }
        if let Some(s) = e.get("status").and_then(|v| v.as_str()) {
            entry.status = s.to_string();
        }
        if let Some(t) = e.get("tags").and_then(|v| v.as_array()) {
            entry.tags = t.iter().filter_map(|x| x.as_str().map(String::from)).collect();
        }
        if let Some(n) = e.get("notes").and_then(|v| v.as_str()) {
            entry.notes = n.to_string();
        }
        if let Some(r) = e.get("registered_at").and_then(|v| v.as_str()) {
            entry.registered_at = Some(r.to_string());
        }
        let out = accounts::save_entry(entry).map_err(|e| anyhow!(e.to_string()))?;
        crate::notify_store_changed("accounts");
        saved.push(account_to_json(out));
    }
    Ok(json!({ "saved_count": saved.len(), "saved": saved }))
}

// ---- documentation index (文档索引) ----

/// In-tool docs: what each tool does plus the most common errors and how to
/// recover — so the model can hand the user an exact next step instead of
/// guessing. Keep this modest; the real docs live in the app's patch log.
pub fn tool_index() -> Value {
    json!({
        "description": "Built-in index of agent abilities and common error remedies. Use this first when the user hits a startup / proxy / cookie failure.",
        "common_errors": [
            {
                "error": "i/o error: 另一个程序正在使用此文件 / os error 32 (engine extract)",
                "cause": "The engine zip is still locked, usually because another launch or installer is active, or an antivirus is scanning it.",
                "fix": "Close other running browser windows, wait, then re-try. Check Engines page; if stuck, re-download the engine there."
            },
            {
                "error": "profile is not running with CDP",
                "cause": "Page tools (navigate/click/fill/wait_for/extract) require a running browser.",
                "fix": "start_profile first, then show list_running to confirm CDP is available."
            },
            {
                "error": "proxy test failed / connection refused",
                "cause": "Proxy offline, wrong auth, or the port is blocked.",
                "fix": "test_proxy on the id; check host:port:user:pass format; try http vs socks5."
            },
            {
                "error": "wait_for timed out; element not found",
                "cause": "Selector changed or the page needs more time / a different frame.",
                "fix": "Increase timeout_ms, use get_content to inspect the DOM, or re-check selector."
            },
            {
                "error": "upstream request failed / 401 / 403",
                "cause": "AI gateway base_url, api_key or model are wrong or the provider is down.",
                "fix": "Check Settings → AI Gateway; verify the model id and that the API key has quota."
            },
            {
                "error": "cookie_status = empty / login expired",
                "cause": "The profile has no stored cookies for the account domain.",
                "fix": "Open the profile, log in manually, save cookies; or set_cookies + account check."
            },
            {
                "error": "batch_stop / stop_all awaiting confirmation",
                "cause": "Destructive actions park until the user confirms in the UI.",
                "fix": "Tell the user to click the confirm dialog in the app, then re-check list_running."
            }
        ],
        "tool_categories": {
            "profiles": ["list_profiles", "create_profile", "start_profile", "stop_profile", "profile_info", "create_custom_profile"],
            "page_automation": ["navigate", "get_content", "evaluate", "click", "fill", "wait_for_element", "list_tabs", "switch_tab", "close_tab", "scroll", "extract_table", "handle_dialog", "capture_screenshot", "run_script"],
            "cookies": ["list_cookies", "set_cookies", "clone_cookies", "export_cookies_to_file", "import_cookies_from_file", "batch_export_cookies"],
            "replay": ["replay_list", "replay_run"],
            "accounts": ["accounts_list", "account_stats", "account_batch_save", "account_import_from_profile", "account_check_cookies", "account_batch_set_status"],
            "proxies": ["list_proxies", "test_proxy", "best_proxy"],
            "schedules": ["list_schedules", "create_schedule", "delete_schedule", "run_schedule_now"],
            "fleet": ["list_running", "batch_start", "batch_stop", "stop_all", "sync_windows", "sync_launch_group", "sync_stop_group", "sync_arrange_group"],
            "audit": ["audit_profile", "fix_fingerprint", "export_audit_report", "diagnose_startup", "daily_report", "health_report"],
            "memory": ["memory_set", "memory_get", "memory_profile"],
            "extensions": ["list_extensions", "install_extension", "delete_extension"]
        }
    })
}

// ---- health report (主动报告与通知) ----

/// Scan every account + proxy for signs of trouble: expired/empty cookies and
/// proxies that keep failing. This powers proactive 养号 alerts.
pub fn health_report() -> Result<Value> {
    let mut alerts: Vec<Value> = Vec::new();
    let mut ok = 0usize;

    let all = accounts::list().map_err(|e| anyhow!(e.to_string()))?;
    for a in &all {
        let mut entry = a.clone();
        // Refresh cookie status so the report reflects reality.
        if entry.profile_id.is_some() {
            if let Ok(checked) = accounts::check_cookies(&entry.id) {
                entry = checked;
            }
        }
        let status = entry.cookie_status.as_deref().unwrap_or("never_checked");
        let severity = match status {
            "empty" => "warning",
            "no_profile" => "info",
            "never_checked" => "info",
            _ => "ok",
        };
        if severity != "ok" {
            alerts.push(json!({
                "kind": "cookie",
                "account_id": entry.id,
                "account_name": entry.account_name,
                "platform": entry.platform,
                // Auto-flagged status so the receiver knows the account was
                // promoted to `verification` by the expiry scan.
                "status": entry.status,
                "severity": severity,
                "detail": format!("cookie_status: {status}"),
            }));
        } else {
            ok += 1;
        }
    }

    // Proxies: flag ones whose latest test shows a TCP failure (no exit IP).
    let proxies = proxy::list().map_err(|e| anyhow!(e.to_string()))?;
    for p in proxies {
        let failed = proxy::latest_test(&p.id)
            .map(|lt| lt.ip.trim().is_empty() || lt.tcp_ms.is_none())
            .unwrap_or(false);
        if failed {
            alerts.push(json!({
                "kind": "proxy",
                "proxy_id": p.id,
                "name": p.name,
                "severity": "error",
                "detail": "latest test failed (no exit IP or TCP timed out)",
            }));
        }
    }
    let proxy_failing = alerts.iter().filter(|a| a.get("kind").and_then(|k| k.as_str()) == Some("proxy")).count();

    Ok(json!({
        "checked_at": chrono::Utc::now().to_rfc3339(),
        "accounts_ok": ok,
        "accounts_total": all.len(),
        "proxy_failing": proxy_failing,
        "alerts": alerts,
        "ok": alerts.is_empty(),
    }))
}

