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
    /// Delivery channel: "generic" (raw JSON envelope) | "wecom_group"
    /// (企业微信群机器人 webhook) | "serverchan" (Server酱 SendKey) |
    /// "pushplus" (pushplus.plus token). `url` is overloaded per channel:
    /// generic/wecom_group use it as the target URL, serverchan/pushplus
    /// carry their key/token instead.
    #[serde(default = "default_channel")]
    pub channel: String,
    pub url: String,
    /// Optional HMAC-SHA256 signing secret; sent as `X-Forxy-Signature`.
    /// Only meaningful for the generic channel.
    pub secret: String,
    /// Server酱 SendKey (channel == "serverchan"). Kept separate from `url`
    /// so the key never leaks into generic URL fields.
    #[serde(default)]
    pub serverchan_key: String,
    /// pushplus.plus token (channel == "pushplus").
    #[serde(default)]
    pub pushplus_token: String,
    /// WeCom group robot webhook URL (channel == "wecom_group"); `url` is
    /// also accepted for backwards compatibility.
    #[serde(default)]
    pub wecom_url: String,
    /// Subscribed event names; empty = subscribe to everything.
    pub events: Vec<String>,
    /// Request timeout in milliseconds (min 500).
    pub timeout_ms: u64,
}

impl WebhookSettings {
    /// The channel-specific destination for this config.
    pub fn target(&self) -> (String, String) {
        match self.channel.as_str() {
            "serverchan" => {
                let key = if !self.serverchan_key.trim().is_empty() {
                    self.serverchan_key.trim().to_string()
                } else {
                    self.url.trim().to_string()
                };
                if key.is_empty() {
                    (String::new(), String::new())
                } else {
                    (format!("https://sctapi.ftqq.com/{key}.send"), key)
                }
            }
            "pushplus" => {
                let token = if !self.pushplus_token.trim().is_empty() {
                    self.pushplus_token.trim().to_string()
                } else {
                    self.url.trim().to_string()
                };
                if token.is_empty() {
                    (String::new(), String::new())
                } else {
                    ("https://www.pushplus.plus/send".to_string(), token)
                }
            }
            "wecom_group" => {
                let u = if !self.wecom_url.trim().is_empty() {
                    self.wecom_url.trim()
                } else {
                    self.url.trim()
                };
                (u.to_string(), String::new())
            }
            _ => (self.url.trim().to_string(), String::new()),
        }
    }
}

fn default_channel() -> String {
    "generic".into()
}

impl Default for WebhookSettings {
    fn default() -> Self {
        Self {
            enabled: false,
            channel: default_channel(),
            url: String::new(),
            secret: String::new(),
            serverchan_key: String::new(),
            pushplus_token: String::new(),
            wecom_url: String::new(),
            events: Vec::new(),
            timeout_ms: 5_000,
        }
    }
}

/// Whether `event` is subscribed by this webhook config (empty list = all).
pub fn subscribed(event: &str, cfg: &WebhookSettings) -> bool {
    cfg.events.is_empty() || cfg.events.iter().any(|e| e == event)
}

/// Build the channel-specific HTTP request for one event: returns
/// (url, content_type, body, optional HMAC signature). Generic keeps the
/// signed JSON envelope; wecom_group sends 企业微信 text cards; serverchan
/// posts form-encoded title/desp; pushplus posts its JSON contract.
fn prepare(
    cfg: &WebhookSettings,
    event: &str,
    details: &Value,
) -> Result<(String, String, Vec<u8>, Option<String>)> {
    let now = iso_now();
    let at = &now;
    let app_version = env!("CARGO_PKG_VERSION");
    let (url, key) = cfg.target();
    anyhow::ensure!(!url.is_empty(), "webhook destination is empty");
    let pretty = serde_json::to_string_pretty(details).unwrap_or_else(|_| details.to_string());
    match cfg.channel.as_str() {
        "serverchan" => {
            let title = format!("forxybrowser · {event}");
            let desp = format!(
                "> **{event}**  {at}\n\n```json\n{pretty}\n```"
            );
            let body = format!(
                "title={}&desp={}",
                form_encode(&title),
                form_encode(&desp)
            );
            Ok((url, "application/x-www-form-urlencoded".into(), body.into_bytes(), None))
        }
        "pushplus" => {
            let title = format!("forxybrowser · {event}");
            let content = format!("{event}\n{at}\n{pretty}");
            let payload = json!({
                "token": key,
                "title": title,
                "content": content,
                "template": "markdown",
            });
            Ok((url, "application/json".into(), serde_json::to_vec(&payload)?, None))
        }
        "wecom_group" => {
            let content = format!(
                "【forxybrowser】{event}\n时间：{at}\n{pretty}"
            );
            let payload = json!({ "msgtype": "text", "text": { "content": content } });
            Ok((url, "application/json".into(), serde_json::to_vec(&payload)?, None))
        }
        _ => {
            let envelope = json!({
                "event": event,
                "at": at,
                "app_version": app_version,
                "details": details,
            });
            let body = serde_json::to_vec(&envelope)?;
            let signature = sign(&cfg.secret, &body);
            Ok((url, "application/json".into(), body, signature))
        }
    }
}

/// Percent-encode one form value (used for the Server酱 title/desp fields).
fn form_encode(s: &str) -> String {
    let mut out = String::with_capacity(s.len() * 3);
    for b in s.bytes() {
        match b {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' => out.push(b as char),
            b' ' => out.push('+'),
            _ => out.push_str(&format!("%{b:02X}")),
        }
    }
    out
}

/// Send one event. Non-blocking: spawns a background POST with a single retry.
/// Missing/disabled webhook config is silently skipped. `details` is the
/// per-event payload (profile_id, error, engine id, …). The delivery channel
/// (generic / wecom_group / serverchan / pushplus) decides the body shape.
pub fn fire(event: &str, details: Value) {
    let Ok(s) = settings::load() else { return };
    let Some(cfg) = s.webhook else { return };
    if !cfg.enabled || !subscribed(event, &cfg) {
        return;
    }
    // Silently skip when the chosen channel has no destination configured yet
    // (e.g. the user picked Server酱 but never pasted a SendKey).
    let (dest, _key) = cfg.target();
    if dest.trim().is_empty() {
        return;
    }
    let (url, content_type, body, signature) = match prepare(&cfg, event, &details) {
        Ok(v) => v,
        Err(e) => {
            eprintln!("[webhook] {event}: {e}");
            return;
        }
    };
    let timeout_ms = cfg.timeout_ms.max(500);
    let event = event.to_string();
    // Endpoints embed secrets in the path (e.g. Server酱 SendKey inside
    // `https://sctapi.ftqq.com/<key>.send`) — log the host only.
    let logged_dest = redact_url(&url);

    crate::spawn::detach(async move {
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
        for attempt in 0..2u32 {
            let mut req = client.post(&url).header("Content-Type", &content_type);
            if let Some(h) = signature.as_deref() {
                req = req.header("X-Forxy-Signature", h);
            }
            match req.body(body.clone()).send().await {
                Ok(r) if r.status().is_success() => {
                    if attempt > 0 {
                        eprintln!("[webhook] {event} -> {logged_dest} ok on retry");
                    }
                    return;
                }
                Ok(r) => eprintln!("[webhook] {event} -> {logged_dest} HTTP {}", r.status()),
                Err(e) => eprintln!("[webhook] {event} -> {logged_dest} failed: {e}"),
            }
            if attempt == 0 {
                tokio::time::sleep(std::time::Duration::from_millis(400)).await;
            }
        }
    });
}

/// Host-only form of a URL for logs.
fn redact_url(url: &str) -> String {
    match url.split_once("://") {
        Some((scheme, rest)) => match rest.split(['/', '?']).next() {
            Some(host) if !host.is_empty() => format!("{scheme}://{host}/…"),
            _ => "<redacted>".into(),
        },
        None => "<redacted>".into(),
    }
}

/// Send a real POST with the given config right now and report the outcome —
/// used by the settings "Test" button and the `/webhooks/test` API.
pub async fn test(cfg: &WebhookSettings, event: &str) -> Result<Value> {
    let details = json!({ "test": true, "message": "forxybrowser webhook test" });
    let (url, content_type, body, signature) = prepare(cfg, event, &details)?;
    let client = reqwest::Client::builder()
        .timeout(std::time::Duration::from_millis(cfg.timeout_ms.max(500)))
        .build()?;
    let mut req = client.post(&url).header("Content-Type", &content_type);
    if let Some(h) = signature.as_deref() {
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


#[cfg(test)]
mod tests {
    use super::*;

    fn base(channel: &str) -> WebhookSettings {
        WebhookSettings {
            enabled: true,
            channel: channel.into(),
            url: "https://example.com/hooks/fx".into(),
            secret: "s3cret".into(),
            serverchan_key: "SCT123".into(),
            pushplus_token: "pp-token".into(),
            wecom_url: "https://qyapi.weixin.qq.com/cgi-bin/webhook/send?key=abc".into(),
            events: Vec::new(),
            timeout_ms: 5_000,
        }
    }

    #[test]
    fn generic_keeps_json_envelope_and_signature() {
        let cfg = base("generic");
        let (url, ct, body, sig) = prepare(&cfg, "profile.launched", &json!({"profile_id": "p1"}))
            .expect("generic prepare");
        assert_eq!(url, "https://example.com/hooks/fx");
        assert_eq!(ct, "application/json");
        assert!(sig.is_some(), "generic keeps HMAC signature");
        let v: Value = serde_json::from_slice(&body).expect("envelope json");
        assert_eq!(v["event"], "profile.launched");
        assert_eq!(v["details"]["profile_id"], "p1");
    }

    #[test]
    fn serverchan_builds_form_and_real_url() {
        let cfg = base("serverchan");
        let (url, ct, body, sig) = prepare(&cfg, "robot.failed", &json!({"error": "boom"}))
            .expect("serverchan prepare");
        assert_eq!(url, "https://sctapi.ftqq.com/SCT123.send");
        assert_eq!(ct, "application/x-www-form-urlencoded");
        assert!(sig.is_none());
        let text = String::from_utf8(body).expect("utf8");
        assert!(text.starts_with("title="), "starts with title=: {text}");
        assert!(text.contains("desp="), "contains desp=");
    }

    #[test]
    fn pushplus_builds_json_contract() {
        let cfg = base("pushplus");
        let (url, ct, body, sig) = prepare(&cfg, "proxy.failing", &json!({"id": "px"}))
            .expect("pushplus prepare");
        assert_eq!(url, "https://www.pushplus.plus/send");
        assert_eq!(ct, "application/json");
        assert!(sig.is_none());
        let v: Value = serde_json::from_slice(&body).expect("json");
        assert_eq!(v["token"], "pp-token");
        assert_eq!(v["template"], "markdown");
        assert!(v["title"].as_str().unwrap().contains("proxy.failing"));
    }

    #[test]
    fn wecom_group_builds_text_card() {
        let cfg = base("wecom_group");
        let (url, ct, body, sig) = prepare(&cfg, "account.cookie_expired", &json!({"account": "a1"}))
            .expect("wecom prepare");
        assert_eq!(url, "https://qyapi.weixin.qq.com/cgi-bin/webhook/send?key=abc");
        assert_eq!(ct, "application/json");
        assert!(sig.is_none());
        let v: Value = serde_json::from_slice(&body).expect("json");
        assert_eq!(v["msgtype"], "text");
        assert!(v["text"]["content"].as_str().unwrap().contains("account.cookie_expired"));
    }

    #[test]
    fn legacy_channel_empty_target_is_rejected() {
        let cfg = WebhookSettings {
            enabled: true,
            channel: "serverchan".into(),
            url: String::new(),
            serverchan_key: String::new(),
            ..base("generic")
        };
        let res = prepare(&cfg, "robot.started", &json!({}));
        assert!(res.is_err(), "empty key should fail");

        // Same story for pushplus: a half-configured channel must be rejected,
        // not silently sent to a token-less /send endpoint.
        let cfg = WebhookSettings {
            enabled: true,
            channel: "pushplus".into(),
            url: String::new(),
            pushplus_token: String::new(),
            ..base("generic")
        };
        let res = prepare(&cfg, "robot.started", &json!({}));
        assert!(res.is_err(), "empty token should fail");
    }

    #[test]
    fn form_encode_percent_encodes_non_ascii() {
        assert_eq!(form_encode("proxy.failing 时间"), "proxy.failing+%E6%97%B6%E9%97%B4");
    }
}
