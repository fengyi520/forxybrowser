//! Proactive alerts (item 4): cookie-expiry / failing-proxy notifications and
//! a weekly 养号 report, delivered through the existing webhook system with
//! per-session de-duplication — an alert fires when it appears or when its
//! severity changes, not on every scan.

use serde_json::{json, Value};
use std::collections::HashMap;
use std::sync::{Mutex, OnceLock};

use crate::{accounts, proxy, scheduler, webhook};

static LAST_ALERT: OnceLock<Mutex<HashMap<String, String>>> = OnceLock::new();

fn last_alert() -> &'static Mutex<HashMap<String, String>> {
    LAST_ALERT.get_or_init(|| Mutex::new(HashMap::new()))
}

/// Scan every account + proxy and fire webhook events for alerts that are new
/// or whose severity changed. Dedup lives for the app session, so a full app
/// restart re-arms the alerts once. Respects the Agent preference
/// `notifications_enabled`. Never blocks: webhook::fire is fire-and-forget.
pub fn fire_health_alerts() -> Value {
    let enabled = crate::settings::AgentPrefs::current().notifications_enabled;
    if !enabled {
        return json!({ "ok": true, "fired": 0, "skipped": "notifications disabled" });
    }
    let report = crate::agent_tools::health_report()
        .unwrap_or_else(|e| json!({ "alerts": [], "ok": false, "error": e.to_string() }));
    let alerts = report
        .get("alerts")
        .and_then(|a| a.as_array())
        .cloned()
        .unwrap_or_default();
    let mut fired = 0usize;
    {
        let mut last = last_alert().lock().unwrap_or_else(|p| p.into_inner());
        for a in &alerts {
            let kind = a.get("kind").and_then(|k| k.as_str()).unwrap_or("");
            let key = match kind {
                "cookie" => {
                    let id = a.get("account_id").and_then(|v| v.as_str()).unwrap_or("");
                    if id.is_empty() { continue; }
                    format!("cookie:{id}")
                }
                "proxy" => {
                    let id = a.get("proxy_id").and_then(|v| v.as_str()).unwrap_or("");
                    if id.is_empty() { continue; }
                    format!("proxy:{id}")
                }
                _ => continue,
            };
            let sev = a
                .get("severity")
                .and_then(|s| s.as_str())
                .unwrap_or("warning")
                .to_string();
            if last.get(&key) == Some(&sev) {
                continue; // already reported at this severity
            }
            last.insert(key, sev.clone());
            let event = if kind == "cookie" {
                "account.cookie_expired"
            } else {
                "proxy.failing"
            };
            webhook::fire(event, a.clone());
            fired += 1;
        }
    }
    json!({
        "ok": report.get("ok").cloned().unwrap_or(json!(false)),
        "fired": fired,
        "alerts_total": alerts.len(),
    })
}

/// Human date "2026-09-12" in local time (no chrono offset dependency).
fn date_str() -> String {
    chrono::Local::now().format("%Y-%m-%d").to_string()
}

/// Build a weekly 养号 report over accounts / proxies / schedules / running
/// windows, push it through the webhook (`report.weekly`) and return the text
/// so the Agent can also paste it into the chat.
pub fn weekly_report() -> Result<String, String> {
    let accounts_all = accounts::list().map_err(|e| e.to_string())?;
    let stats = accounts::stats().map_err(|e| e.to_string())?;
    let proxies = proxy::list().map_err(|e| e.to_string())?;
    let schedules = scheduler::list().map_err(|e| e.to_string())?;
    let running = crate::process::Tracker::shared().running();

    let mut failing = Vec::new();
    for p in &proxies {
        let failed = proxy::latest_test(&p.id)
            .map(|lt| lt.ip.trim().is_empty() || lt.tcp_ms.is_none())
            .unwrap_or(false);
        if failed {
            failing.push(p);
        }
    }

    let total = stats.get("total").and_then(|v| v.as_u64()).unwrap_or(0);
    let bound = stats.get("bound_profiles").and_then(|v| v.as_u64()).unwrap_or(0);
    let cookie_ok = stats.get("cookie_ok").and_then(|v| v.as_u64()).unwrap_or(0);
    let mut lines: Vec<String> = Vec::new();
    lines.push(format!("# 养号周报 ({})", date_str()));
    lines.push(String::new());
    lines.push(format!(
        "- 账号总数: {}    绑定浏览器: {}    Cookie 正常: {}",
        total, bound, cookie_ok
    ));
    if let Some(by_status) = stats.get("by_status").and_then(|v| v.as_object()) {
        let mut parts: Vec<String> = by_status
            .iter()
            .map(|(k, v)| format!("{k}={}", v.as_u64().unwrap_or(0)))
            .collect();
        parts.sort();
        lines.push(format!("- 状态分布: {}", parts.join("  ")));
    }
    if let Some(by_platform) = stats.get("by_platform").and_then(|v| v.as_object()) {
        let mut parts: Vec<String> = by_platform
            .iter()
            .map(|(k, v)| format!("{k}={}", v.as_u64().unwrap_or(0)))
            .collect();
        parts.sort();
        lines.push(format!("- 平台分布: {}", parts.join("  ")));
    }
    lines.push(format!(
        "- 代理总数: {}    最近测试失败: {}    定时任务: {}    运行中窗口: {}",
        proxies.len(),
        failing.len(),
        schedules.len(),
        running.len(),
    ));
    if !failing.is_empty() {
        lines.push(String::new());
        lines.push("## ⚠️ 需要关注的代理".into());
        for p in &failing {
            lines.push(format!(
                "- {} ({}://{}:{})",
                p.name, p.kind, p.host, p.port
            ));
        }
    }
    let empty_cookies: Vec<_> = accounts_all
        .iter()
        .filter(|a| a.cookie_status.as_deref() == Some("empty"))
        .collect();
    if !empty_cookies.is_empty() {
        lines.push(String::new());
        lines.push("## ⚠️ Cookie 为空的账号".into());
        for a in empty_cookies {
            lines.push(format!(
                "- [{}] {} ({}，profile {})",
                a.platform,
                a.account_name,
                a.status,
                a.profile_id.clone().unwrap_or_else(|| "-".into())
            ));
        }
    }
    let text = lines.join("\n");

    if crate::settings::AgentPrefs::current().notifications_enabled {
        webhook::fire(
            "report.weekly",
            json!({
                "generated_at": chrono::Utc::now().to_rfc3339(),
                "markdown": text,
                "summary": format!(
                    "accounts={total} cookie_ok={cookie_ok} failing_proxies={}",
                    failing.len()
                ),
            }),
        );
    }
    Ok(text)
}
