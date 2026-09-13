//! Fingerprint coherence check (P1-4).
//!
//! Two layers:
//! 1. Static self-consistency of a stored FingerprintConfig — the fields the
//!    engine bakes must not contradict each other (UA vs Client Hints version,
//!    platform vs UA segment, timezone vs language region, screen sanity, …).
//! 2. Live comparison when the profile is running: what the browser actually
//!    exposes (via CDP) vs what the config says, to catch leaks — the classic
//!    tell that a fingerprint did not apply or a value was left on "real".
//!
//! Output is a score (0..100) plus a flat list of issues the UI renders as a
//! checklist; the API exposes the same result over `/profiles/:id/fingerprint/coherence`.

use anyhow::{Context, Result};
use serde::Serialize;
use serde_json::{Map, Value};

use crate::{detect, process, profile, proxy};

/// Severity string is kept stable for the UI: "info" | "warning" | "error".
#[derive(Debug, Clone, Serialize)]
pub struct CoherenceIssue {
    pub field: String,
    pub severity: String,
    pub message: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub expected: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub actual: Option<String>,
}

impl CoherenceIssue {
    fn error(field: &str, msg: impl Into<String>, expected: Option<String>, actual: Option<String>) -> Self {
        Self { field: field.into(), severity: "error".into(), message: msg.into(), expected, actual }
    }
    fn warning(field: &str, msg: impl Into<String>, expected: Option<String>, actual: Option<String>) -> Self {
        Self { field: field.into(), severity: "warning".into(), message: msg.into(), expected, actual }
    }
    fn info(field: &str, msg: impl Into<String>, expected: Option<String>, actual: Option<String>) -> Self {
        Self { field: field.into(), severity: "info".into(), message: msg.into(), expected, actual }
    }
}

#[derive(Debug, Clone, Serialize)]
pub struct CoherenceReport {
    /// 100 = clean; errors cost 20, warnings 6, infos 1.
    pub score: u32,
    /// Whether a live (running-browser) comparison ran.
    pub live_checked: bool,
    pub issues: Vec<CoherenceIssue>,
}

/// Full check for one profile: static + live when a browser is attached.
pub async fn run_for(profile_id: &str) -> Result<CoherenceReport> {
    let stored =
        profile::load_raw(profile_id).with_context(|| format!("load profile {profile_id}"))?;
    let mut cfg = stored.config.clone();
    cfg.remove("_meta");

    let mut issues = check_static(&cfg);

    // Proxy context for the WebRTC leak check: whether a proxy is bound and
    // its last known exit IP (from the proxy test history), so a mismatched
    // public srflx address can be flagged as the host's real IP leaking.
    let proxy_bound = stored.meta.proxy_id.as_deref().is_some_and(|id| !id.is_empty())
        || stored.meta.inline_proxy.is_some();
    let proxy_exit_ip: Option<String> = stored
        .meta
        .proxy_id
        .as_deref()
        .filter(|id| !id.is_empty())
        .and_then(proxy::latest_test)
        .or_else(|| {
            stored
                .meta
                .inline_proxy
                .as_ref()
                .map(|p| p.id.as_str())
                .filter(|id| !id.is_empty())
                .and_then(proxy::latest_test)
        })
        .map(|snap| snap.ip)
        .filter(|ip| !ip.is_empty());

    let mut live_checked = false;
    if process::Tracker::shared().cdp(profile_id).is_some() {
        live_checked = true;
        match detect::run(profile_id).await {
            Ok(actual) => issues.extend(check_live(&cfg, &actual, proxy_bound, proxy_exit_ip.as_deref())),
            Err(e) => issues.push(CoherenceIssue::info(
                "live",
                format!("正在运行但无法读取浏览器实际指纹：{e}"),
                None,
                None,
            )),
        }
    }
    Ok(CoherenceReport { score: score(&issues), live_checked, issues })
}

/// Weighted 0..100 score. Errors dominate so one hard contradiction is visible.
pub fn score(issues: &[CoherenceIssue]) -> u32 {
    let mut s = 100i32;
    for i in issues {
        match i.severity.as_str() {
            "error" => s -= 20,
            "warning" => s -= 6,
            _ => s -= 1,
        }
    }
    s.clamp(0, 100) as u32
}

// ---------------------------------------------------------------------------
// Static self-consistency
// ---------------------------------------------------------------------------

pub fn check_static(cfg: &Map<String, Value>) -> Vec<CoherenceIssue> {
    let mut out = Vec::new();
    let nav = cfg.get("navigator").and_then(|v| v.as_object());
    let ch = cfg.get("client_hints").and_then(|v| v.as_object());
    let screen = cfg.get("screen").and_then(|v| v.as_object());
    let webgl = cfg.get("webgl").and_then(|v| v.as_object());

    let ua = str_at(nav, "user_agent").unwrap_or("");
    let platform = str_at(nav, "platform").unwrap_or("");
    let platform_value = str_at(nav, "platform_value").unwrap_or("");
    let language = str_at(nav, "language");
    let accept_language = str_at(nav, "accept_language");
    let timezone = cfg
        .get("timezone")
        .and_then(|v| v.as_str())
        .filter(|t| !t.is_empty() && t != &"auto");

    // ---- UA Chrome major vs Client Hints brand version ----
    let ua_major = ua
        .split("Chrome/")
        .nth(1)
        .and_then(|s| s.split('.').next())
        .and_then(|s| s.parse::<u64>().ok());
    if let Some(major) = ua_major {
        if let Some(bv) = ch.and_then(|c| c.get("brand_version")).and_then(|v| v.as_str()) {
            if let Ok(bm) = bv.trim().parse::<u64>() {
                if bm != major {
                    out.push(CoherenceIssue::error(
                        "client_hints.brand_version",
                        format!("UA 报 Chrome/{major}，但 Client Hints brand_version 是 {bm}——网站可直接看出两处版本不一致"),
                        Some(format!("Chrome/{major}")),
                        Some(format!("brand_version={bm}")),
                    ));
                }
            }
        }
        if let Some(bfv) = ch.and_then(|c| c.get("brand_full_version")).and_then(|v| v.as_str()) {
            if let Some(bm) = bfv.split('.').next().and_then(|s| s.parse::<u64>().ok()) {
                if bm != major {
                    out.push(CoherenceIssue::error(
                        "client_hints.brand_full_version",
                        format!("UA 报 Chrome/{major}，但 brand_full_version 是 {bfv}——两处主版本不一致"),
                        Some(format!("Chrome/{major}")),
                        Some(bfv.to_string()),
                    ));
                }
            }
        }
    }

    // ---- UA platform segment vs navigator.platform / platform_value ----
    let ua_seg = ua_segment(ua);
    if let Some(seg) = ua_seg {
        if !platform.is_empty() && !platform_matches(&platform, seg) {
            out.push(CoherenceIssue::error(
                "navigator.platform",
                format!("UA 平台段是 {seg}，但 navigator.platform 是 {platform}——自相矛盾"),
                Some(seg.to_string()),
                Some(platform.to_string()),
            ));
        }
        if !platform_value.is_empty() && !platform_value_matches(&platform_value, seg) {
            out.push(CoherenceIssue::warning(
                "navigator.platform_value",
                format!("UA 平台段是 {seg}，但 platform_value 是 {platform_value}——容易被精确比对抓出"),
                Some(seg.to_string()),
                Some(platform_value.to_string()),
            ));
        }
    }

    // ---- platform_version: navigator vs client_hints ----
    let nav_pv = str_at(nav, "platform_version");
    let ch_pv = ch.and_then(|c| c.get("platform_version")).and_then(|v| v.as_str());
    if let (Some(a), Some(b)) = (nav_pv, ch_pv) {
        if a != b {
            out.push(CoherenceIssue::warning(
                "platform_version",
                format!("navigator.platform_version 是 {a}，client_hints.platform_version 是 {b}，两处不一致"),
                Some(a.to_string()),
                Some(b.to_string()),
            ));
        }
    }

    // ---- mobile vs maxTouchPoints ----
    let mobile = ch.and_then(|c| c.get("mobile")).and_then(|v| v.as_bool());
    let mtp = str_at(nav, "max_touch_points")
        .and_then(|s| s.parse::<u64>().ok())
        .unwrap_or(0);
    if let Some(m) = mobile {
        if m && mtp == 0 {
            out.push(CoherenceIssue::warning(
                "max_touch_points",
                "配置为移动端（mobile=true）但 maxTouchPoints=0——移动设备必然支持触摸",
                Some(">0（如 5/10）".to_string()),
                Some("0".to_string()),
            ));
        }
        if !m && mtp > 12 {
            out.push(CoherenceIssue::warning(
                "max_touch_points",
                format!("桌面端（mobile=false）却声明 maxTouchPoints={mtp}，超出常见桌面触屏范围"),
                Some("0 / 1 / 5 / 10".to_string()),
                Some(mtp.to_string()),
            ));
        }
    }

    // ---- hardwareConcurrency / deviceMemory sanity ----
    if let Some(hc) = str_at(nav, "hardware_concurrency").and_then(|s| s.parse::<u64>().ok()) {
        if hc == 0 {
            out.push(CoherenceIssue::error(
                "hardware_concurrency",
                "hardwareConcurrency=0 非法",
                Some("1..=64".to_string()),
                Some(hc.to_string()),
            ));
        } else if hc > 64 {
            out.push(CoherenceIssue::warning(
                "hardware_concurrency",
                format!("hardwareConcurrency={hc} 偏高，数据中心机器特征明显"),
                Some("1..=64".to_string()),
                Some(hc.to_string()),
            ));
        }
    }
    if let Some(dm) = str_at(nav, "device_memory").and_then(|s| s.parse::<f64>().ok()) {
        const OK: [f64; 6] = [0.25, 0.5, 1.0, 2.0, 4.0, 8.0];
        if !OK.iter().any(|x| (x - dm).abs() < 1e-6) {
            out.push(CoherenceIssue::warning(
                "device_memory",
                format!("deviceMemory={dm} 不是 Chrome 规定的取值（0.25/0.5/1/2/4/8 GB），可能被识别为伪造"),
                Some("0.25 / 0.5 / 1 / 2 / 4 / 8".to_string()),
                Some(dm.to_string()),
            ));
        }
    }

    // ---- screen sanity ----
    // Phones legitimately render below 800x600 — only flag desktop claims.
    let mobile_vp = mobile.unwrap_or(false)
        || platform.eq_ignore_ascii_case("android")
        || platform.eq_ignore_ascii_case("ios");
    let sw = screen.and_then(|s| s.get("width")).and_then(|v| v.as_u64());
    let sh = screen.and_then(|s| s.get("height")).and_then(|v| v.as_u64());
    match (sw, sh) {
        (Some(w), Some(h)) if w == 0 || h == 0 => {
            out.push(CoherenceIssue::error(
                "screen",
                "屏幕尺寸为 0，非法",
                None,
                Some(format!("{w}x{h}")),
            ));
        }
        (Some(w), Some(h)) if !mobile_vp && (w < 800 || h < 600) => {
            out.push(CoherenceIssue::info(
                "screen",
                format!("屏幕分辨率 {w}x{h} 偏小，若非故意设置容易显得异常"),
                Some("≥800x600".to_string()),
                Some(format!("{w}x{h}")),
            ));
        }
        _ => {}
    }
    if let Some(cd) = screen.and_then(|s| s.get("color_depth")).and_then(|v| v.as_u64()) {
        if cd != 24 && cd != 32 {
            out.push(CoherenceIssue::warning(
                "screen.color_depth",
                format!("colorDepth={cd} 非常见取值（24/32）"),
                Some("24/32".to_string()),
                Some(cd.to_string()),
            ));
        }
    }

    // ---- timezone vs language region ----
    if let (Some(tz), Some(lang)) = (timezone, language) {
        match (tz_region(tz), lang_region(lang)) {
            (Some(tr), Some(lr)) if tr != lr => {
                out.push(CoherenceIssue::warning(
                    "timezone",
                    format!("时区 {tz}（{tr}）与语言 {lang}（{lr}）地区不一致——IP/时区/语言三者关联时容易判异常"),
                    Some(format!("{lang}（{lr}）")),
                    Some(format!("{tz}（{tr}）")),
                ));
            }
            _ => {}
        }
    }

    // ---- accept_language first entry vs language ----
    if let (Some(lang), Some(acc)) = (language, accept_language) {
        if let Some(first) = acc.split(',').next().map(|s| s.trim()).filter(|s| !s.is_empty()) {
            if first != lang {
                out.push(CoherenceIssue::warning(
                    "navigator.accept_language",
                    format!("accept-language 首选 {first} 与 navigator.language {lang} 不一致"),
                    Some(lang.to_string()),
                    Some(first.to_string()),
                ));
            }
        }
    }

    // ---- WebGL renderer/vendor vs platform (obvious contradictions only) ----
    let gl_renderer = webgl
        .and_then(|g| g.get("renderer_masked").or_else(|| g.get("renderer")))
        .and_then(|v| v.as_str())
        .unwrap_or("");
    let gl_vendor = webgl
        .and_then(|g| g.get("vendor_masked").or_else(|| g.get("vendor")))
        .and_then(|v| v.as_str())
        .unwrap_or("");
    let plat_l = platform.to_lowercase();
    if !platform.is_empty() {
        let gl_l = gl_renderer.to_lowercase();
        if gl_l.contains("apple") && !plat_l.contains("mac") {
            out.push(CoherenceIssue::warning(
                "webgl.renderer",
                format!("WebGL 渲染器 {gl_renderer} 属于 Apple，但平台是 {platform}"),
                Some(platform.to_string()),
                Some(gl_renderer.to_string()),
            ));
        } else if gl_l.contains("microsoft") && !plat_l.contains("win") {
            out.push(CoherenceIssue::warning(
                "webgl.renderer",
                format!("WebGL 渲染器 {gl_renderer} 属于 Microsoft，但平台是 {platform}"),
                Some(platform.to_string()),
                Some(gl_renderer.to_string()),
            ));
        }
        let gv_l = gl_vendor.to_lowercase();
        if gv_l.contains("apple") && !plat_l.contains("mac") {
            out.push(CoherenceIssue::warning(
                "webgl.vendor",
                format!("WebGL 厂商 {gl_vendor} 属于 Apple，但平台是 {platform}"),
                Some(platform.to_string()),
                Some(gl_vendor.to_string()),
            ));
        }
    }

    out
}

// ---------------------------------------------------------------------------
// Live comparison: config vs what the running browser actually exposes
// ---------------------------------------------------------------------------

pub fn check_live(
    cfg: &Map<String, Value>,
    actual: &Value,
    proxy_bound: bool,
    proxy_exit_ip: Option<&str>,
) -> Vec<CoherenceIssue> {
    let mut out = Vec::new();
    let a = actual.as_object();
    let nav = cfg.get("navigator").and_then(|v| v.as_object());

    // Timezone — the highest-leak field. Config "auto" defers to proxy geo at
    // launch, so skip it here.
    let cfg_tz = cfg
        .get("timezone")
        .and_then(|v| v.as_str())
        .filter(|t| !t.is_empty() && t != &"auto");
    let live_tz = a.and_then(|x| x.get("timezone")).and_then(|v| v.as_str());
    if let (Some(c), Some(l)) = (cfg_tz, live_tz) {
        if norm_tz(c) != norm_tz(l) {
            out.push(CoherenceIssue::error(
                "timezone.live",
                format!("配置时区是 {c}，浏览器实际暴露 {l}——时区泄漏，环境指纹未生效"),
                Some(c.to_string()),
                Some(l.to_string()),
            ));
        }
    }

    // Platform normalization: config "macOS" == live "MacIntel" == live "Mac" etc.
    let cfg_plat = str_at(nav, "platform").unwrap_or("");
    let live_plat = a.and_then(|x| x.get("platform")).and_then(|v| v.as_str());
    if !cfg_plat.is_empty() {
        if let Some(lp) = live_plat {
            if !platform_matches(&cfg_plat, &normalize_plat(lp)) {
                out.push(CoherenceIssue::error(
                    "platform.live",
                    format!("配置平台是 {cfg_plat}，浏览器实际暴露 {lp}——平台泄漏"),
                    Some(cfg_plat.to_string()),
                    Some(lp.to_string()),
                ));
            }
        }
    }

    // UA — compare Chrome major, tolerate minor engine decorations.
    let cfg_ua = str_at(nav, "user_agent").unwrap_or("");
    let live_ua = a.and_then(|x| x.get("userAgent")).and_then(|v| v.as_str());
    if !cfg_ua.is_empty() {
        if let Some(lua) = live_ua {
            let chrome_major = |s: &str| {
                s.split("Chrome/")
                    .nth(1)
                    .and_then(|v| v.split('.').next())
                    .map(|v| v.to_string())
            };
            match (chrome_major(&cfg_ua), chrome_major(lua)) {
                (Some(c), Some(l)) if c != l => out.push(CoherenceIssue::error(
                    "user_agent.live",
                    format!("配置 UA 是 Chrome/{c}，浏览器实际暴露 Chrome/{l}——UA 泄漏"),
                    Some(c),
                    Some(l),
                )),
                (Some(_), Some(_)) if !same_platform_seg(&cfg_ua, lua) => {
                    out.push(CoherenceIssue::warning(
                        "user_agent.live",
                        "配置 UA 与实际 UA 的版本一致，但平台段不同",
                        Some(cfg_ua.to_string()),
                        Some(lua.to_string()),
                    ));
                }
                _ => {}
            }
        }
    }

    // Language.
    let cfg_lang = str_at(nav, "language");
    let live_lang = a.and_then(|x| x.get("language")).and_then(|v| v.as_str());
    if let (Some(c), Some(l)) = (cfg_lang, live_lang) {
        if c != l {
            out.push(CoherenceIssue::warning(
                "language.live",
                format!("配置语言是 {c}，浏览器实际暴露 {l}——语言设置未生效或泄漏"),
                Some(c.to_string()),
                Some(l.to_string()),
            ));
        }
    }

    // Screen — info level: screen_resolution_mode=real makes a mismatch normal.
    if let Some(sc) = cfg.get("screen").and_then(|v| v.as_object()) {
        if let (Some(w), Some(h)) = (
            sc.get("width").and_then(|v| v.as_u64()),
            sc.get("height").and_then(|v| v.as_u64()),
        ) {
            if let Some(live) = a.and_then(|x| x.get("screen")).and_then(|v| v.as_object()) {
                let lw = live.get("width").and_then(|v| v.as_u64());
                let lh = live.get("height").and_then(|v| v.as_u64());
                if lw != Some(w) || lh != Some(h) {
                    out.push(CoherenceIssue::info(
                        "screen.live",
                        format!("配置分辨率 {w}x{h}，浏览器实际暴露 {}x{}（屏幕模式设为“真实”时属正常）", lw.unwrap_or(0), lh.unwrap_or(0)),
                        Some(format!("{w}x{h}")),
                        Some(format!("{}x{}", lw.unwrap_or(0), lh.unwrap_or(0))),
                    ));
                }
            }
        }
    }

    // Hardware concurrency — info (engines may randomise within a range).
    let cfg_hc = str_at(nav, "hardware_concurrency");
    let live_hc = a
        .and_then(|x| x.get("hardwareConcurrency"))
        .and_then(|v| v.as_u64())
        .map(|v| v.to_string());
    if let (Some(c), Some(l)) = (cfg_hc, live_hc) {
        if c != l {
            out.push(CoherenceIssue::info(
                "hardware_concurrency.live",
                format!("配置 CPU 核数 {c}，浏览器实际暴露 {l}"),
                Some(c.to_string()),
                Some(l),
            ));
        }
    }

    // WebRTC — ICE candidates expose the public srflx IP the browser really
    // egresses from. With a proxy bound, any public IP other than the proxy's
    // exit IP is the host's real IP leaking (the classic WebRTC leak).
    if let Some(w) = a.and_then(|x| x.get("webrtc")).and_then(|v| v.as_object()) {
        check_webrtc(w, proxy_bound, proxy_exit_ip, &mut out);
    }

    out
}

/// WebRTC leak check: compare the public srflx/prflx ICE addresses the browser
/// exposed against the proxy's known exit IP. With a proxy bound, a public IP
/// that is not the exit IP means the engine fell back to unproxied UDP and the
/// host's real IP leaked into the ICE candidates.
fn check_webrtc(
    w: &Map<String, Value>,
    proxy_bound: bool,
    proxy_exit_ip: Option<&str>,
    out: &mut Vec<CoherenceIssue>,
) {
    let public_ips: Vec<String> = w
        .get("publicIps")
        .and_then(|v| v.as_array())
        .map(|arr| {
            arr.iter()
                .filter_map(|v| v.as_str().map(|s| s.to_string()))
                .collect()
        })
        .unwrap_or_default();
    let joined = public_ips.join(", ");

    if public_ips.is_empty() {
        out.push(CoherenceIssue::info(
            "webrtc.live",
            "WebRTC 未暴露公网 IP（候选为 mDNS/私有地址，或被中继/策略隐藏）",
            None,
            None,
        ));
        return;
    }
    if !proxy_bound {
        out.push(CoherenceIssue::info(
            "webrtc.live",
            format!("未绑定代理，WebRTC ICE 直接暴露主机公网 IP：{joined}（预期行为）"),
            None,
            Some(joined),
        ));
        return;
    }
    match proxy_exit_ip {
        Some(expected) if !expected.is_empty() => {
            let leaked: Vec<&str> = public_ips
                .iter()
                .filter(|ip| ip.as_str() != expected)
                .map(|s| s.as_str())
                .collect();
            if leaked.is_empty() {
                out.push(CoherenceIssue::info(
                    "webrtc.live",
                    format!("WebRTC ICE 公网 IP {joined} 与代理出口一致，无泄露"),
                    Some(expected.to_string()),
                    Some(joined),
                ));
            } else {
                out.push(CoherenceIssue::error(
                    "webrtc.live",
                    format!(
                        "WebRTC 泄露：ICE 候选暴露公网 IP {}（代理出口应为 {expected}，不一致即宿主真实 IP 泄漏）",
                        leaked.join(", ")
                    ),
                    Some(expected.to_string()),
                    Some(leaked.join(", ")),
                ));
            }
        }
        _ => {
            out.push(CoherenceIssue::warning(
                "webrtc.live",
                format!("检测到 WebRTC 公网候选 {joined}，但拿不到该代理的出口 IP 快照，无法确认是否泄露"),
                None,
                Some(joined),
            ));
        }
    }
}

// ---------------------------------------------------------------------------
// small helpers
// ---------------------------------------------------------------------------

fn str_at<'a>(obj: Option<&'a Map<String, Value>>, key: &str) -> Option<&'a str> {
    obj.and_then(|o| o.get(key)).and_then(|v| v.as_str())
}

/// First token of the UA parentshesised platform segment
/// ("Windows NT 10.0; Win64; x64" → "Windows NT 10.0").
fn ua_segment(ua: &str) -> Option<&str> {
    let open = ua.find('(')?;
    let close = ua[open..].find(')')? + open;
    let inner = &ua[open + 1..close];
    let parts: Vec<&str> = inner.split(';').map(|s| s.trim()).collect();
    let first = parts.first().copied().unwrap_or(inner);
    // Android Chrome UAs open with "Linux; Android <N>; <model>" — the
    // platform-defining token is "Android <N>", not the generic "Linux".
    if first.eq_ignore_ascii_case("linux") {
        if let Some(android) = parts.iter().find(|p| p.to_lowercase().starts_with("android")) {
            return Some(android);
        }
    }
    Some(first)
}

pub fn normalize_plat(p: &str) -> &str {
    let l = p.to_lowercase();
    if l.contains("win") {
        "windows"
    } else if l.contains("mac") || l.contains("darwin") {
        "macos"
    } else if l.contains("linux") {
        "linux"
    } else if l.contains("android") {
        "android"
    } else if l.contains("iphone") || l.contains("ipad") || l.contains("ios") {
        "ios"
    } else {
        p
    }
}

/// Does `platform` look like it belongs to normalized family `fam`? `fam` may
/// be a normalized name or a raw UA segment ("Windows NT 10.0", "Macintosh", …).
pub fn platform_matches(platform: &str, fam: &str) -> bool {
    let pl = normalize_plat(platform);
    let fl = fam.to_lowercase();
    if fl.contains("win") {
        pl == "windows"
    } else if fl.contains("mac") {
        pl == "macos"
    } else if fl.contains("linux") {
        pl == "linux"
    } else if fl.contains("android") {
        pl == "android"
    } else if fl.contains("iphone") || fl.contains("ipad") || fl.contains("ios") {
        pl == "ios"
    } else {
        pl == fam
    }
}

/// platform_value ("Win64", "Linux x86_64", "MacIntel") vs a UA segment.
pub fn platform_value_matches(value: &str, seg: &str) -> bool {
    let vl = value.to_lowercase();
    let sl = seg.to_lowercase();
    if sl.contains("windows") || sl.contains("win") {
        vl.contains("win")
    } else if sl.contains("mac") {
        vl.contains("mac")
    } else if sl.contains("linux") {
        vl.contains("linux")
    } else if sl.contains("android") {
        // Real Android platformValue is "Linux armv81" — accept either.
        vl.contains("android") || vl.contains("linux")
    } else if sl.contains("iphone") || sl.contains("ios") {
        vl.contains("iphone") || vl.contains("ios")
    } else {
        vl.contains(&sl)
    }
}

/// Compare only the platform segments of two UAs.
fn same_platform_seg(a: &str, b: &str) -> bool {
    match (ua_segment(a), ua_segment(b)) {
        (Some(x), Some(y)) => platform_matches(y, x),
        _ => false,
    }
}

/// Common timezone → ISO country code map. Unknown timezones return None so the
/// region-cross-check simply skips (no false positives on exotic TZs).
fn tz_region(tz: &str) -> Option<&str> {
    const MAP: &[(&str, &str)] = &[
        ("Europe/London", "GB"),
        ("Europe/Paris", "FR"),
        ("Europe/Berlin", "DE"),
        ("Europe/Madrid", "ES"),
        ("Europe/Rome", "IT"),
        ("Europe/Amsterdam", "NL"),
        ("Europe/Brussels", "BE"),
        ("Europe/Vienna", "AT"),
        ("Europe/Zurich", "CH"),
        ("Europe/Warsaw", "PL"),
        ("Europe/Prague", "CZ"),
        ("Europe/Stockholm", "SE"),
        ("Europe/Oslo", "NO"),
        ("Europe/Copenhagen", "DK"),
        ("Europe/Helsinki", "FI"),
        ("Europe/Dublin", "IE"),
        ("Europe/Lisbon", "PT"),
        ("Europe/Athens", "GR"),
        ("Europe/Bucharest", "RO"),
        ("Europe/Budapest", "HU"),
        ("Europe/Kyiv", "UA"),
        ("Europe/Istanbul", "TR"),
        ("Europe/Moscow", "RU"),
        ("Asia/Shanghai", "CN"),
        ("Asia/Hong_Kong", "HK"),
        ("Asia/Taipei", "TW"),
        ("Asia/Tokyo", "JP"),
        ("Asia/Seoul", "KR"),
        ("Asia/Singapore", "SG"),
        ("Asia/Bangkok", "TH"),
        ("Asia/Kuala_Lumpur", "MY"),
        ("Asia/Jakarta", "ID"),
        ("Asia/Manila", "PH"),
        ("Asia/Ho_Chi_Minh", "VN"),
        ("Asia/Kolkata", "IN"),
        ("Asia/Dubai", "AE"),
        ("Asia/Riyadh", "SA"),
        ("Asia/Jerusalem", "IL"),
        ("Australia/Sydney", "AU"),
        ("Australia/Melbourne", "AU"),
        ("Australia/Brisbane", "AU"),
        ("Australia/Perth", "AU"),
        ("Pacific/Auckland", "NZ"),
        ("America/New_York", "US"),
        ("America/Chicago", "US"),
        ("America/Denver", "US"),
        ("America/Los_Angeles", "US"),
        ("America/Phoenix", "US"),
        ("America/Toronto", "CA"),
        ("America/Vancouver", "CA"),
        ("America/Montreal", "CA"),
        ("America/Mexico_City", "MX"),
        ("America/Bogota", "CO"),
        ("America/Lima", "PE"),
        ("America/Santiago", "CL"),
        ("America/Buenos_Aires", "AR"),
        ("America/Sao_Paulo", "BR"),
        ("America/Caracas", "VE"),
        ("Africa/Cairo", "EG"),
        ("Africa/Johannesburg", "ZA"),
        ("Africa/Lagos", "NG"),
        ("Africa/Nairobi", "KE"),
    ];
    MAP.iter().find(|(k, _)| k == &tz).map(|(_, c)| *c)
}

/// "pl-PL" -> "PL"; "en-US" -> "US"; "pt-BR" -> "BR".
fn lang_region(lang: &str) -> Option<&str> {
    let mut it = lang.split(['-', '_']);
    it.next()?; // language code
    it.next()
        .filter(|r| r.len() >= 2 && r.chars().all(|c| c.is_ascii_alphabetic()))
}

/// Normalise a timezone string for comparison (trim + strip trailing slash).
fn norm_tz(t: &str) -> &str {
    t.trim().trim_end_matches('/')
}
