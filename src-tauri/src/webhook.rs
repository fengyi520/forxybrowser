//! Webhook event notifications.
//!
//! A tiny outbound HTTP webhook: whenever something notable happens (a profile
//! launched/failed/exited, the cookies robot started/finished/failed, an engine
//! finished installing), the launcher POSTs one JSON envelope to a user
//! configured URL. Useful for account-farming automation — watch launch health
//! and robot outcomes from a server-side dashboard instead of parsing logs.
//!
//! Design:
//! - Fire-and-forget: `fire()` reads settings once, spawns a background task,
//!   and never blocks or fails the caller.
//! - One retry, then gives up. Failures are logged, never retried forever.
//! - Optional HMAC-SHA256 signature in `X-Forxy-Signature` so a receiver can
//!   verify the payload came from this launcher (secret shared out-of-band).

use anyhow::Result;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};

use crate::settings;

/// All event names this launcher can emit. Kept in one place so the settings
/// UI and the API docs can enumerate them. (Not referenced by Rust internals
/// yet — the UI enumerates from this list when rendering the checklist.)
#[allow(dead_code)]
pub const EVENT_NAMES: &[&str] = &[
    "profile.launched",
    "profile.launch_failed",
    "profile.exited",
    "robot.started",
    "robot.finished",
    "robot.failed",
    "schedule.triggered",
    "engine.install_done",
    "engine.install_failed",
    "account.cookie_expired",
    "proxy.failing",
    "report.weekly",
];

/// Per-events subscription; empty = all events.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct WebhookSettings {
    pub enabled: bool,
    pub url: String,
    /// Optional HMAC-SHA256 signing secret; sent as `X-Forxy-Signature`.
    pub secret: String,
    /// Subscribed event names; empty = subscribe to everything.
    pub events: Vec<String>,
    /// Request timeout in milliseconds (min 500).
    pub timeout_ms: u64,
}

impl Default for WebhookSettings {
    fn default() -> Self {
        Self {
            enabled: false,
            url: String::new(),
            secret: String::new(),
            events: Vec::new(),
            timeout_ms: 5_000,
        }
    }
}

/// Whether `event` is subscribed by this webhook config (empty list = all).
pub fn subscribed(event: &str, cfg: &WebhookSettings) -> bool {
    cfg.events.is_empty() || cfg.events.iter().any(|e| e == event)
}

/// Send one event. Non-blocking: spawns a background POST with a single retry.
/// Missing/disabled webhook config is silently skipped. `details` is the
/// per-event payload (profile_id, error, engine id, …).
pub fn fire(event: &str, details: Value) {
    let Ok(s) = settings::load() else { return };
    let Some(cfg) = s.webhook else { return };
    if !cfg.enabled || cfg.url.trim().is_empty() || !subscribed(event, &cfg) {
        return;
    }
    let envelope = json!({
        "event": event,
        "at": iso_now(),
        "app_version": env!("CARGO_PKG_VERSION"),
        "details": details,
    });
    let body = match serde_json::to_vec(&envelope) {
        Ok(b) => b,
        Err(e) => {
            eprintln!("[webhook] {event}: serialize failed: {e}");
            return;
        }
    };
    let url = cfg.url.trim().to_string();
    let secret = cfg.secret.clone();
    let timeout_ms = cfg.timeout_ms.max(500);
    let event = event.to_string();

    tokio::spawn(async move {
        let client = match reqwest::Client::builder()
            .timeout(std::time::Duration::from_millis(timeout_ms))
            .build()
        {
            Ok(c) => c,
            Err(e) => {
                eprintln!("[webhook] {event}: client build failed: {e}");
                return;
            }
        };
        let signature = sign(&secret, &body);
        for attempt in 0..2u32 {
            let mut req = client.post(&url).header("Content-Type", "application/json");
            if let Some(h) = signature.as_deref() {
                req = req.header("X-Forxy-Signature", h);
            }
            match req.body(body.clone()).send().await {
                Ok(r) if r.status().is_success() => {
                    if attempt > 0 {
                        eprintln!("[webhook] {event} -> {url} ok on retry");
                    }
                    return;
                }
                Ok(r) => eprintln!("[webhook] {event} -> {url} HTTP {}", r.status()),
                Err(e) => eprintln!("[webhook] {event} -> {url} failed: {e}"),
            }
            if attempt == 0 {
                tokio::time::sleep(std::time::Duration::from_millis(400)).await;
            }
        }
    });
}

/// Send a real POST with the given config right now and report the outcome —
/// used by the settings "Test" button and the `/webhooks/test` API.
pub async fn test(cfg: &WebhookSettings, event: &str) -> Result<Value> {
    let url = cfg.url.trim();
    anyhow::ensure!(!url.is_empty(), "webhook URL is empty");
    let envelope = json!({
        "event": event,
        "at": iso_now(),
        "app_version": env!("CARGO_PKG_VERSION"),
        "details": { "test": true, "message": "forxybrowser webhook test" },
    });
    let body = serde_json::to_vec(&envelope)?;
    let client = reqwest::Client::builder()
        .timeout(std::time::Duration::from_millis(cfg.timeout_ms.max(500)))
        .build()?;
    let mut req = client.post(url).header("Content-Type", "application/json");
    if let Some(h) = sign(&cfg.secret, &body) {
        req = req.header("X-Forxy-Signature", h);
    }
    let resp = req.body(body).send().await?;
    let status = resp.status().as_u16();
    let text = resp.text().await.unwrap_or_default();
    Ok(json!({
        "status": status,
        "ok": (200..300).contains(&status),
        "body": text.chars().take(600).collect::<String>(),
    }))
}

/// HMAC-SHA256 hex signature; None when no secret is configured.
fn sign(secret: &str, body: &[u8]) -> Option<String> {
    if secret.trim().is_empty() {
        return None;
    }
    use hmac::{Hmac, Mac};
    use sha2::Sha256;
    type HmacSha256 = Hmac<Sha256>;
    let mut mac = HmacSha256::new_from_slice(secret.trim().as_bytes()).ok()?;
    mac.update(body);
    let code = mac.finalize().into_bytes();
    let mut out = String::with_capacity(code.len() * 2);
    for b in code {
        use std::fmt::Write;
        let _ = write!(out, "{b:02x}");
    }
    Some(out)
}

/// RFC3339-ish UTC timestamp (no chrono dependency).
fn iso_now() -> String {
    let secs = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0);
    let days = secs / 86400;
    let rem = secs % 86400;
    let (hh, mm, ss) = (rem / 3600, (rem % 3600) / 60, rem % 60);
    // Howard Hinnant's civil_from_days.
    let z = days as i64 + 719468;
    let era = if z >= 0 { z } else { z - 146096 } / 146097;
    let doe = z - era * 146097;
    let yoe = (doe - doe / 1460 + doe / 36524 - doe / 146096) / 365;
    let y = yoe + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = (doy - (153 * mp + 2) / 5 + 1) as u32;
    let mo = if mp < 10 { mp + 3 } else { mp - 9 } as u32;
    let yr = if mo <= 2 { y + 1 } else { y } as u32;
    format!("{yr:04}-{mo:02}-{d:02}T{hh:02}:{mm:02}:{ss:02}Z")
}
