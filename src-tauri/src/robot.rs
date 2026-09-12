//! Cookies robot: a background automation that browses the web inside a
//! profile's own environment (its fingerprint, proxy and bound cookies) to
//! build up a browsing history for a fresh window. This lowers the chance
//! that a site flags the window as newly-created / anomalous.
//!
//! The robot is a per-profile tokio task driven through CDP; it can run
//! headless, skip images/videos, vary its scroll pauses (scroll speed), stay
//! on each page for a configurable dwell time, and close the window when done.

use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::Mutex;
use std::sync::atomic::{AtomicU64, Ordering};

use anyhow::{anyhow, Context, Result};
use serde::{Deserialize, Serialize};
use serde_json::json;

use crate::{cdp_min, cookies, launch, process::Tracker, profile};

/// Default seed sites — mainstream portals where an occasional visit looks
/// perfectly normal and cheap to load.
const DEFAULT_URLS: &[&str] = &[
    "https://www.google.com/",
    "https://www.bing.com/",
    "https://www.wikipedia.org/",
    "https://news.ycombinator.com/",
    "https://www.reddit.com/",
    "https://www.amazon.com/",
    "https://www.youtube.com/",
];

/// Per-profile robot settings (stored under <udd>/robot.json).
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct RobotConfig {
    /// Start the robot automatically the next time this profile launches.
    pub enabled: bool,
    /// Browsing speed 1..=10 — larger = bigger scroll steps + shorter pauses.
    pub scroll_speed: u32,
    /// How long to stay on each page, in milliseconds.
    pub dwell_ms: u64,
    /// Block image requests while browsing.
    pub no_images: bool,
    /// Block video requests while browsing.
    pub no_videos: bool,
    /// Close the window (kill the process) when the session finishes.
    pub close_after: bool,
    /// Launch the browser headless for the robot run.
    pub headless: bool,
    /// Pages to visit; empty = the built-in seed list.
    pub urls: Vec<String>,
}

impl Default for RobotConfig {
    fn default() -> Self {
        Self {
            enabled: false,
            scroll_speed: 5,
            dwell_ms: 4_000,
            no_images: false,
            no_videos: false,
            close_after: true,
            headless: false,
            urls: Vec::new(),
        }
    }
}

fn config_path(profile_id: &str) -> Result<PathBuf> {
    Ok(profile::user_data_dir(profile_id)?.join("robot.json"))
}

pub fn load(profile_id: &str) -> Result<RobotConfig> {
    let path = config_path(profile_id)?;
    if !path.exists() {
        return Ok(RobotConfig::default());
    }
    let body = std::fs::read_to_string(&path)
        .with_context(|| format!("read {}", path.display()))?;
    serde_json::from_str(&body).context("parse robot.json")
}

pub fn save(profile_id: &str, cfg: &RobotConfig) -> Result<()> {
    let path = config_path(profile_id)?;
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent).ok();
    }
    std::fs::write(&path, serde_json::to_string_pretty(cfg)?)?;
    Ok(())
}

// ---- live robot registry (one task per profile) ----

static ROBOTS: std::sync::LazyLock<Mutex<HashMap<String, tokio::task::AbortHandle>>> =
    std::sync::LazyLock::new(|| Mutex::new(HashMap::new()));

pub fn is_running(profile_id: &str) -> bool {
    ROBOTS.lock().map(|g| g.contains_key(profile_id)).unwrap_or(false)
}

pub fn running_ids() -> Vec<String> {
    ROBOTS.lock().map(|g| g.keys().cloned().collect()).unwrap_or_default()
}

/// Abort the robot task; returns whether one was running.
pub fn stop(profile_id: &str) -> bool {
    let handle = ROBOTS.lock().ok().and_then(|mut g| g.remove(profile_id));
    if let Some(h) = handle {
        h.abort();
        true
    } else {
        false
    }
}

/// Start the robot for a profile. Returns Ok(false) if it is already running.
pub fn start(profile_id: &str) -> Result<bool> {
    let cfg = load(profile_id)?;
    {
        let mut g = ROBOTS.lock().map_err(|_| anyhow!("robot registry poisoned"))?;
        if g.contains_key(profile_id) {
            return Ok(false);
        }
        let handle = tokio::spawn(run(profile_id.to_string(), cfg));
        g.insert(profile_id.to_string(), handle.abort_handle());
    }
    Ok(true)
}

// ---- tiny deterministic PRNG (no new dependency, thread-safe) ----

static RNG_STATE: AtomicU64 = AtomicU64::new(0x9E37_79B9_7F4A_7C15);

fn next_rand() -> u64 {
    let mut x = RNG_STATE.load(Ordering::Relaxed);
    x ^= x << 13;
    x ^= x >> 7;
    x ^= x << 17;
    RNG_STATE.store(x, Ordering::Relaxed);
    x
}

// ---- the robot loop ----

async fn run(profile_id: String, cfg: RobotConfig) {
    eprintln!("[robot] {profile_id}: starting (speed={}, dwell={}ms)", cfg.scroll_speed, cfg.dwell_ms);
    crate::webhook::fire(
        "robot.started",
        json!({
            "profile_id": profile_id,
            "speed": cfg.scroll_speed,
            "dwell_ms": cfg.dwell_ms,
            "headless": cfg.headless,
            "close_after": cfg.close_after,
        }),
    );
    let urls: Vec<String> = if cfg.urls.is_empty() {
        DEFAULT_URLS.iter().map(|s| s.to_string()).collect()
    } else {
        cfg.urls.clone()
    };

    // Ensure a browser is up. CDP is always on these days, but launch with the
    // configured headless flag when the profile isn't running yet.
    if Tracker::shared().cdp(&profile_id).is_none() {
        if Tracker::shared().running().iter().any(|r| r.profile_id == profile_id) {
            eprintln!("[robot] {profile_id}: running headed but no CDP — cannot drive it");
            crate::webhook::fire("robot.failed", json!({ "profile_id": profile_id, "reason": "no_cdp_on_headed" }));
            finish(&profile_id);
            return;
        }
        if let Err(e) = launch::launch_profile_synced(&profile_id, true, cfg.headless, None, 0, "").await {
            eprintln!("[robot] {profile_id}: launch failed: {e}");
            crate::webhook::fire("robot.failed", json!({ "profile_id": profile_id, "reason": "launch_failed", "error": e.to_string() }));
            finish(&profile_id);
            return;
        }
    }

    // The launch path waits for DevToolsActivePort; a few extra ticks for safety.
    let mut ready = Tracker::shared().cdp(&profile_id).is_some();
    for _ in 0..20 {
        if ready {
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(300)).await;
        ready = Tracker::shared().cdp(&profile_id).is_some();
    }
    if !ready {
        eprintln!("[robot] {profile_id}: CDP never came up");
        crate::webhook::fire("robot.failed", json!({ "profile_id": profile_id, "reason": "cdp_timeout" }));
        finish(&profile_id);
        return;
    }

    // Bind the account cookies so the fresh window starts logged-in (this also
    // resurrects session cookies, which Chromium drops on process exit).
    match cookies::account_list(&profile_id) {
        Ok(list) if !list.is_empty() => {
            match cdp_min::network_set_cookies(&profile_id, &list).await {
                Ok(n) => eprintln!("[robot] {profile_id}: bound {n} account cookies"),
                Err(e) => eprintln!("[robot] {profile_id}: cookie bind failed: {e}"),
            }
        }
        _ => eprintln!("[robot] {profile_id}: no account cookies to bind"),
    }

    if let Err(e) = browse_session(&profile_id, &cfg, &urls).await {
        eprintln!("[robot] {profile_id}: browsing aborted: {e}");
    }

    if is_running(&profile_id) && cfg.close_after {
        eprintln!("[robot] {profile_id}: session finished, closing window");
        let _ = Tracker::shared().kill(&profile_id).await;
    }
    finish(&profile_id);
    crate::webhook::fire(
        "robot.finished",
        json!({
            "profile_id": profile_id,
            "close_after": cfg.close_after,
        }),
    );
    eprintln!("[robot] {profile_id}: done");
}

/// End the run: remove the registry entry (the task itself).
fn finish(profile_id: &str) {
    if let Ok(mut g) = ROBOTS.lock() {
        g.remove(profile_id);
    }
}

async fn browse_session(profile_id: &str, cfg: &RobotConfig, urls: &[String]) -> Result<()> {
    let blocked = blocked_urls(cfg);
    for url in urls {
        if !is_running(profile_id) {
            break; // user stopped
        }
        eprintln!("[robot] {profile_id}: visiting {url}");
        let _ = cdp_min::navigate(profile_id, url, false).await;
        // Let the load begin before we start blocking media.
        if !chunked_sleep(profile_id, 700 + next_rand() % 900).await {
            break;
        }
        if !blocked.is_empty() {
            // Per-page target: enable Network and block matching requests.
            let _ = cdp_min::page_command(profile_id, "Network.enable", json!({})).await;
            let _ = cdp_min::page_command(
                profile_id,
                "Network.setBlockedURLs",
                json!({ "urls": blocked }),
            )
            .await;
        }

        // Stay on the page for the configured dwell, acting human between ticks.
        let started = tokio::time::Instant::now();
        while started.elapsed().as_millis() < cfg.dwell_ms as u128 {
            if !is_running(profile_id) {
                return Ok(());
            }
            human_tick(profile_id, cfg).await;
            if !chunked_sleep(profile_id, pause_for(cfg)).await {
                return Ok(());
            }
        }
    }
    Ok(())
}

fn blocked_urls(cfg: &RobotConfig) -> Vec<String> {
    let mut out = Vec::new();
    if cfg.no_images {
        out.extend(
            [
                "*://*/*.png", "*://*/*.jpg", "*://*/*.jpeg", "*://*/*.gif",
                "*://*/*.webp", "*://*/*.avif", "*://*/*.svg", "*://*/*.ico",
                "*://*/*.bmp", "*://*/*.tiff",
            ]
            .iter()
            .map(|s| s.to_string()),
        );
    }
    if cfg.no_videos {
        out.extend(
            [
                "*://*/*.mp4", "*://*/*.webm", "*://*/*.ogv", "*://*/*.mov",
                "*://*/*.m4v", "*://*/*.m3u8", "*://*/*.ts",
            ]
            .iter()
            .map(|s| s.to_string()),
        );
    }
    out
}

/// One human-ish interaction: move the cursor, wheel-scroll.
async fn human_tick(profile_id: &str, cfg: &RobotConfig) {
    let (mx, my): (u32, u32) = (20 + (next_rand() % 1200) as u32, 20 + (next_rand() % 700) as u32);
    let _ = cdp_min::page_command(
        profile_id,
        "Input.dispatchMouseEvent",
        json!({ "type": "mouseMoved", "x": mx, "y": my }),
    )
    .await;
    let base = 150 + (cfg.scroll_speed as i64) * 90;
    let delta = base + (next_rand() % 300) as i64;
    let (wx, wy): (u32, u32) = (400 + (next_rand() % 300) as u32, 300 + (next_rand() % 200) as u32);
    let _ = cdp_min::page_command(
        profile_id,
        "Input.dispatchMouseEvent",
        json!({
            "type": "mouseWheel",
            "x": wx,
            "y": wy,
            "deltaX": 0,
            "deltaY": delta,
        }),
    )
    .await;
}

/// Pause length between human ticks; fast speed → short pauses.
fn pause_for(cfg: &RobotConfig) -> u64 {
    let base = 1600u64.saturating_sub((cfg.scroll_speed as u64).saturating_mul(125));
    base.max(300) + next_rand() % 400
}

/// Sleep in <=200ms chunks so a user stop lands almost immediately.
async fn chunked_sleep(profile_id: &str, ms: u64) -> bool {
    let mut remaining = ms;
    while remaining > 0 {
        if !is_running(profile_id) {
            return false;
        }
        let step = remaining.min(200);
        tokio::time::sleep(std::time::Duration::from_millis(step)).await;
        remaining -= step;
    }
    is_running(profile_id)
}
