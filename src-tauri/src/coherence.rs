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
        .and_then(proxy::latest_geo_test)
        .or_else(|| {
            stored
                .meta
                .inline_proxy
                .as_ref()
                .map(|p| p.id.as_str())
                .filter(|id| !id.is_empty())
                .and_then(proxy::latest_geo_test)
        })
        .map(|snap| snap.ip)
        .filter(|ip| !ip.is_empty());

    let mut live_checked = false;
    if process::Tracker::shared().cdp(profile_id).is_some() {
        live_checked = true;
        match detect::run(profile_id).await {
            Ok(mut actual) => {
                // Wire-level probe: Sec-CH-UA-* headers never reach JS, so the
                // renderer snapshot alone cannot prove HTTP consistency.
                match detect::probe_http_headers(profile_id).await {
                    Ok(h) => {
                        if let Some(obj) = actual.as_object_mut() {
                            obj.insert("httpHeaders".into(), h);
                        }
                    }
                    Err(e) => {
                        issues.push(CoherenceIssue::info(
                            "httpHeaders",
                            format!("HTTP 头实测不可用（{e}）——本次只校验 JS 侧，服务端视角未验证"),
                            None,
                            None,
                        ));
                    }
                }
                issues.extend(check_live(&cfg, &actual, proxy_bound, proxy_exit_ip.as_deref()));
                // 反检测专项：内部一致 ≠ 不会被风控识别（WebGPU / 软件渲染 /
                // UA 与内核版本 / 信号线被掐，四条盲区）。
                issues.extend(check_anti_detection(&cfg, &actual, profile_id));
            }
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
    // maxTouchPoints / hardwareConcurrency / deviceMemory are JSON *numbers* in
    // the config. Reading them through `str_at` (which only accepts strings)
    // silently yielded None, so these three checks never fired. `num_at` fixes
    // that — the 88 illegal deviceMemory values in the library prove it mattered.
    let mtp = num_at(nav, "max_touch_points").unwrap_or(0.0) as u64;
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
    if let Some(hc) = num_at(nav, "hardware_concurrency").map(|v| v as u64) {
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
    // Device memory — error level. Chrome rounds the real RAM up to the nearest
    // power of two and caps it at 8 GiB, so a genuine browser can only ever
    // report 0.25 / 0.5 / 1 / 2 / 4 / 8. Anything else (16, 32) is a value no
    // stock Chrome produces — the cheapest "tampered" tell a script can read.
    if let Some(dm) = num_at(nav, "device_memory") {
        const OK: [f64; 6] = [0.25, 0.5, 1.0, 2.0, 4.0, 8.0];
        if !OK.iter().any(|x| (x - dm).abs() < 1e-6) {
            out.push(CoherenceIssue::error(
                "device_memory",
                &format!("deviceMemory={dm} 不是 Chrome 规定的取值（0.25/0.5/1/2/4/8 GB，真实内存向上取到 2 的幂并封顶 8），可直接判定伪造"),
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
    if !platform.is_empty() {
        if let Some(why) = webgl_family_mismatch(&platform, gl_renderer, gl_vendor) {
            out.push(CoherenceIssue::error(
                "webgl.renderer",
                format!(
                    "WebGL 渲染器/厂商 {gl_renderer} 与平台 {platform} 跨族：{why}——JS 一行代码就能读出来，必被抓"
                ),
                Some(platform_gpu_hint(&platform).to_string()),
                Some(gl_renderer.to_string()),
            ));
        }
    }

    out
}

/// Marker substrings that identify a GPU vendor family inside an ANGLE string.
/// Matching is case-insensitive on the renderer + vendor concatenation.
struct GpuMarks {
    /// Strings that only appear on that platform family.
    exclusive: &'static [&'static str],
    /// Strings that must never appear on that platform family.
    forbidden: &'static [&'static str],
}

fn gpu_marks(platform: &str) -> Option<GpuMarks> {
    match normalize_plat(platform) {
        "macos" => Some(GpuMarks {
            exclusive: &["apple m", "angle metal renderer", "apple gpu"],
            forbidden: &[
                "direct3d",
                "nvidia",
                "geforce",
                "quadro",
                "radeon",
                "amd ",
                "intel(r)",
                "mesa",
                "llvmpipe",
                "microsoft basic render",
            ],
        }),
        "windows" => Some(GpuMarks {
            exclusive: &["direct3d", "d3d11", "angle (nvidia", "angle (amd", "angle (intel"],
            forbidden: &["angle metal renderer", "apple m1", "apple m2", "apple m3", "apple m4", "apple gpu", "llvmpipe"],
        }),
        "linux" => Some(GpuMarks {
            exclusive: &["mesa", "llvmpipe", "angle (nvidia", "angle (amd", "angle (intel"],
            forbidden: &["direct3d", "angle metal renderer", "apple m1", "apple m2", "apple m3", "apple m4", "apple gpu"],
        }),
        "android" => Some(GpuMarks {
            exclusive: &["adreno", "mali", "powervr", "angle (qualcomm", "angle (arm"],
            forbidden: &["direct3d", "angle metal renderer", "apple m1", "apple m2", "apple m3", "apple m4"],
        }),
        "ios" => Some(GpuMarks {
            exclusive: &["apple"],
            forbidden: &["direct3d", "nvidia", "geforce", "radeon", "adreno", "mali", "mesa"],
        }),
        _ => None,
    }
}

/// Why `renderer`/`vendor` cannot belong to `platform`, if they cannot.
/// Returns None when the pair is plausible (or when the platform is unknown).
pub fn webgl_family_mismatch(platform: &str, renderer: &str, vendor: &str) -> Option<String> {
    let marks = gpu_marks(platform)?;
    let hay = format!("{} {}", renderer, vendor).to_lowercase();
    if hay.trim().is_empty() {
        return None;
    }
    for bad in marks.forbidden {
        if hay.contains(bad) {
            return Some(format!("出现 {platform} 上不存在的 {bad:?} 标记"));
        }
    }
    // A non-empty renderer must carry at least one family marker; engines and
    // presets all do. A marker-free string is a generic/unknown GPU, not a leak.
    if !marks.exclusive.iter().any(|m| hay.contains(m)) {
        return None;
    }
    None
}

/// Human-readable "what GPU should this platform report" hint for the UI.
fn platform_gpu_hint(platform: &str) -> &'static str {
    match normalize_plat(platform) {
        "macos" => "Apple M* / ANGLE Metal Renderer",
        "windows" => "NVIDIA / AMD / Intel + Direct3D11",
        "linux" => "Mesa / llvmpipe / NVIDIA / AMD",
        "android" => "Adreno / Mali / PowerVR",
        "ios" => "Apple GPU",
        _ => "该平台的真实 GPU",
    }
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
    let cfg_hc = num_at(nav, "hardware_concurrency");
    let live_hc = num_at(a, "hardwareConcurrency");
    if let (Some(c), Some(l)) = (cfg_hc, live_hc) {
        if c != l {
            out.push(CoherenceIssue::info(
                "hardware_concurrency.live",
                format!("配置 CPU 核数 {c}，浏览器实际暴露 {l}"),
                Some(c.to_string()),
                Some(l.to_string()),
            ));
        }
    }

    // Device memory, live: the value the page can read right now vs the profile.
    // A mismatch means the engine never shaded deviceMemory, so the host's real
    // RAM capacity leaks. (Value legality is already covered by check_static.)
    if let (Some(c), Some(l)) = (num_at(nav, "device_memory"), num_at(a, "deviceMemory")) {
        if c != l {
            out.push(CoherenceIssue::error(
                "device_memory.live",
                &format!("配置 deviceMemory={c}，浏览器实际暴露 {l}（引擎未按配置遮蔽，真实内存容量因此泄漏）"),
                Some(c.to_string()),
                Some(l.to_string()),
            ));
        }
    }

    // Wire-level first: what the HTTP request itself carries. This is the only
    // layer a server sees before any JS runs, so it outranks everything below.
    check_wire_headers(cfg, a, &mut out);

    // UA Client Hints — the JS mirror of the Sec-CH-UA-* request headers.
    // This is the highest-value live check: a site sees the headers even when
    // every JS value looks right, so platform/brands/version must line up.
    check_client_hints(cfg, a, &mut out);

    // WebGL — what a page actually reads via WEBGL_debug_renderer_info.
    check_webgl_live(cfg, a, &mut out);

    // Fonts — a macOS profile on a Windows host still exposes Segoe UI etc.
    check_fonts_live(cfg, a, &mut out);

    // WebRTC — ICE candidates expose the public srflx IP the browser really
    // egresses from. With a proxy bound, any public IP other than the proxy's
    // exit IP is the host's real IP leaking (the classic WebRTC leak).
    if let Some(w) = a.and_then(|x| x.get("webrtc")).and_then(|v| v.as_object()) {
        check_webrtc(w, proxy_bound, proxy_exit_ip, &mut out);
    }

    out
}

/// Font families that only a real install of that platform exposes.
/// Deliberately narrow: Arial / Helvetica / Times / Verdana ship everywhere, so
/// they prove nothing. Only fonts a site can use to tell the OS apart belong here.
const MAC_ONLY_FONTS: &[&str] = &["PingFang SC", "SF Pro Display", "Monaco", "Menlo"];
const WIN_ONLY_FONTS: &[&str] = &[
    "Segoe UI",
    "Segoe UI Emoji",
    "Microsoft YaHei",
    "SimSun",
    "Consolas",
    "Cambria",
    "Palatino Linotype",
];
const LINUX_ONLY_FONTS: &[&str] = &["Ubuntu", "Noto Sans"];

/// Does the platform string name a mobile OS? Phones are excluded from the
/// desktop font cross-check (their font tables are engine-synthesised).
fn ua_ch_platform(platform: &str) -> &'static str {
    match normalize_plat(platform) {
        "macos" => "macOS",
        "windows" => "Windows",
        "linux" => "Linux",
        "android" => "Android",
        "ios" => "iOS",
        _ => "",
    }
}

/// HTTP-layer comparison: the headers the engine really puts on the wire
/// (`detect::probe_http_headers`, reflected by the launcher's echo endpoint)
/// against the values the profile claims.
///
/// A site reads these before it reads anything else, so a mismatch here is a
/// hard tell even when every JS-visible value looks perfect.
fn check_wire_headers(
    cfg: &Map<String, Value>,
    a: Option<&Map<String, Value>>,
    out: &mut Vec<CoherenceIssue>,
) {
    let Some(a) = a else { return };
    let Some(h) = a
        .get("httpHeaders")
        .and_then(|v| v.get("headers"))
        .and_then(|v| v.as_object())
    else {
        return;
    };
    let hdr = |k: &str| h.get(k).and_then(|v| v.as_str()).unwrap_or("");
    let nav = cfg.get("navigator").and_then(|v| v.as_object());
    let ch = cfg.get("client_hints").and_then(|v| v.as_object());

    // --- User-Agent: the strongest single wire value
    let cfg_ua = str_at(nav, "user_agent").unwrap_or("");
    let wire_ua = hdr("user-agent");
    if !cfg_ua.is_empty() && !wire_ua.is_empty() && norm_gl(wire_ua) != norm_gl(cfg_ua) {
        out.push(CoherenceIssue::error(
            "user_agent.wire",
            format!("HTTP 请求头 User-Agent 是 {wire_ua}，配置是 {cfg_ua}——net 层没吃到配置，第一个请求就暴露"),
            Some(cfg_ua.to_string()),
            Some(wire_ua.to_string()),
        ));
    }

    // --- Sec-CH-UA-Platform: low entropy, sent on every secure origin
    let cfg_platform = str_at(nav, "platform").unwrap_or("");
    let wire_plat = unquote(hdr("sec-ch-ua-platform"));
    let want_plat = ua_ch_platform(cfg_platform);
    if wire_plat.is_empty() {
        out.push(CoherenceIssue::info(
            "client_hints.platform.wire",
            "本次探测没拿到 Sec-CH-UA-Platform（探测页不是安全上下文，或引擎根本没发这个头）——建议用抓包复核一次",
            Some(format!("\"{want_plat}\"")),
            None,
        ));
    } else if !want_plat.is_empty() && !wire_plat.eq_ignore_ascii_case(want_plat) {
        out.push(CoherenceIssue::error(
            "client_hints.platform.wire",
            format!(
                "HTTP 头 Sec-CH-UA-Platform=\"{wire_plat}\"，配置平台 {cfg_platform} 要求 \"{want_plat}\"——服务端一比就知道平台是假的"
            ),
            Some(format!("\"{want_plat}\"")),
            Some(format!("\"{wire_plat}\"")),
        ));
    }

    // --- Sec-CH-UA: the advertised major must be the pinned one
    let wire_ua_ch = hdr("sec-ch-ua");
    if let Some(bv) = ch
        .and_then(|c| c.get("brand_version"))
        .and_then(|v| v.as_str())
        .filter(|s| !s.is_empty())
    {
        if !wire_ua_ch.is_empty() && !wire_ua_ch.contains(&format!("v=\"{bv}\"")) {
            out.push(CoherenceIssue::error(
                "client_hints.brands.wire",
                format!("HTTP 头 Sec-CH-UA 是 {wire_ua_ch}，里面没有 v=\"{bv}\"——服务端看到的版本与配置不一致"),
                Some(format!("含 v=\"{bv}\"")),
                Some(wire_ua_ch.to_string()),
            ));
        }
    }

    // --- Sec-CH-UA-Platform-Version
    let cfg_pv = ch
        .and_then(|c| c.get("platform_version"))
        .and_then(|v| v.as_str())
        .filter(|s| !s.is_empty());
    let wire_pv = unquote(hdr("sec-ch-ua-platform-version"));
    if let Some(c) = cfg_pv {
        if !wire_pv.is_empty() && c != wire_pv {
            out.push(CoherenceIssue::error(
                "client_hints.platform_version.wire",
                format!("HTTP 头 Sec-CH-UA-Platform-Version=\"{wire_pv}\"，配置是 {c}"),
                Some(format!("\"{c}\"")),
                Some(format!("\"{wire_pv}\"")),
            ));
        }
    }

    // --- Accept-Language first entry vs navigator.language
    let cfg_lang = str_at(nav, "language");
    let wire_al = hdr("accept-language");
    if let Some(lang) = cfg_lang {
        if !wire_al.is_empty() {
            let first = wire_al
                .split(',')
                .next()
                .unwrap_or("")
                .split(';')
                .next()
                .unwrap_or("")
                .trim();
            if !first.is_empty() && first != lang {
                out.push(CoherenceIssue::warning(
                    "accept_language.wire",
                    format!("HTTP 头 Accept-Language 首选 {first}，配置 navigator.language 是 {lang}"),
                    Some(lang.to_string()),
                    Some(first.to_string()),
                ));
            }
        }
    }
}

/// Strip the quoting Client Hints use around values (`"macOS"` → `macOS`).
fn unquote(s: &str) -> &str {
    s.trim().trim_matches('"')
}

/// GREASE brands are the deliberate decoys real Chrome ships in Sec-CH-UA
/// ("Not?A_Brand", "Not.A/Brand", …) — never a real product name.
fn is_grease_brand(b: &str) -> bool {
    b.starts_with("Not") || b.contains("Brand")
}

/// Compare the UA Client Hints the browser actually serves against the config.
/// Everything here is also visible to a server as Sec-CH-UA-* request headers,
/// so a mismatch is a direct tell, not a JS-only artefact.
fn check_client_hints(
    cfg: &Map<String, Value>,
    a: Option<&Map<String, Value>>,
    out: &mut Vec<CoherenceIssue>,
) {
    let Some(a) = a else { return };
    let nav = cfg.get("navigator").and_then(|v| v.as_object());
    let ch = cfg.get("client_hints").and_then(|v| v.as_object());

    // --- platform: navigator.userAgentData.platform mirrors Sec-CH-UA-Platform
    let cfg_platform = str_at(nav, "platform").unwrap_or("");
    let live_platform = a
        .get("uaClientHints")
        .and_then(|v| v.get("platform"))
        .and_then(|v| v.as_str())
        .filter(|s| !s.is_empty());
    if !cfg_platform.is_empty() {
        if let Some(lp) = live_platform {
            let want = ua_ch_platform(cfg_platform);
            if !want.is_empty() && !lp.eq_ignore_ascii_case(want) {
                out.push(CoherenceIssue::error(
                    "client_hints.platform.live",
                    format!(
                        "配置平台 {cfg_platform} 对应 UA-CH platform={want}，浏览器实际报 {lp}——服务端读 Sec-CH-UA-Platform 一眼看穿"
                    ),
                    Some(want.to_string()),
                    Some(lp.to_string()),
                ));
            }
        }
    }

    // --- brands: the version advertised in Sec-CH-UA must be the pinned one
    let brands: Vec<(String, String)> = a
        .get("uaClientHints")
        .and_then(|v| v.get("brands"))
        .and_then(|v| v.as_array())
        .map(|arr| {
            arr.iter()
                .filter_map(|b| {
                    Some((
                        b.get("brand")?.as_str()?.to_string(),
                        b.get("version")?.as_str()?.to_string(),
                    ))
                })
                .collect()
        })
        .unwrap_or_default();
    if !brands.is_empty() {
        if let Some(bv) = ch
            .and_then(|c| c.get("brand_version"))
            .and_then(|v| v.as_str())
            .filter(|s| !s.is_empty())
        {
            let pinned = brands
                .iter()
                .any(|(b, v)| v == bv && !is_grease_brand(b));
            if !pinned {
                let list = brands
                    .iter()
                    .map(|(b, v)| format!("{b}/{v}"))
                    .collect::<Vec<_>>()
                    .join(", ");
                out.push(CoherenceIssue::error(
                    "client_hints.brands.live",
                    format!("配置 brand_version={bv}，浏览器 Sec-CH-UA 实际报 [{list}]——版本号对不上"),
                    Some(format!("含 Google Chrome/{bv}")),
                    Some(list),
                ));
            }
        }
        if !brands.iter().any(|(b, _)| is_grease_brand(b)) {
            out.push(CoherenceIssue::warning(
                "client_hints.grease.live",
                "Sec-CH-UA 品牌列表里没有 GREASE 品牌——真实 Chrome 必带一个（Not?A_Brand 之类）",
                Some("一个 GREASE 品牌".to_string()),
                None,
            ));
        }
    }

    // --- mobile
    let cfg_mobile = ch.and_then(|c| c.get("mobile")).and_then(|v| v.as_bool());
    let live_mobile = a
        .get("uaClientHints")
        .and_then(|v| v.get("mobile"))
        .and_then(|v| v.as_bool());
    if let (Some(c), Some(l)) = (cfg_mobile, live_mobile) {
        if c != l {
            out.push(CoherenceIssue::error(
                "client_hints.mobile.live",
                format!("配置 mobile={c}，浏览器 userAgentData.mobile={l}——Sec-CH-UA-Mobile 会跟着错"),
                Some(c.to_string()),
                Some(l.to_string()),
            ));
        }
    }

    // --- high entropy (platformVersion / architecture / bitness).
    // Only fetchable from a secure origin; absent means "not asked", not "wrong".
    let high = a.get("uaClientHintsHigh").and_then(|v| v.as_object());
    let pairs: [(&str, &str, &str); 3] = [
        ("platformVersion", "platform_version", "Sec-CH-UA-Platform-Version"),
        ("architecture", "architecture", "Sec-CH-UA-Arch"),
        ("bitness", "bitness", "Sec-CH-UA-Bitness"),
    ];
    for (live_key, cfg_key, header) in pairs {
        let c = ch
            .and_then(|c| c.get(cfg_key))
            .and_then(|v| v.as_str())
            .filter(|s| !s.is_empty());
        let l = high
            .and_then(|h| h.get(live_key))
            .and_then(|v| v.as_str())
            .filter(|s| !s.is_empty());
        if let (Some(c), Some(l)) = (c, l) {
            if c != l {
                out.push(CoherenceIssue::error(
                    &format!("client_hints.{cfg_key}.live"),
                    format!("配置 {cfg_key}={c}，浏览器实际报 {l}——{header} 头不一致"),
                    Some(c.to_string()),
                    Some(l.to_string()),
                ));
            }
        }
    }
}

/// WebGL: what a page reads from WEBGL_debug_renderer_info vs what the profile
/// pins. A macOS profile still reporting the host's GPU is the classic leak.
fn check_webgl_live(
    cfg: &Map<String, Value>,
    a: Option<&Map<String, Value>>,
    out: &mut Vec<CoherenceIssue>,
) {
    let Some(a) = a else { return };
    let Some(cfg_gl) = cfg.get("webgl").and_then(|v| v.as_object()) else { return };
    let Some(live) = a.get("webgl").and_then(|v| v.as_object()) else { return };
    if live.get("error").is_some() {
        return;
    }
    for (cfg_key, live_key, label) in [
        ("renderer", "renderer", "渲染器"),
        ("vendor", "vendor", "厂商"),
    ] {
        let want = cfg_gl.get(cfg_key).and_then(|v| v.as_str()).unwrap_or("");
        let got = live.get(live_key).and_then(|v| v.as_str()).unwrap_or("");
        if want.is_empty() || got.is_empty() {
            continue;
        }
        if norm_gl(want) != norm_gl(got) {
            out.push(CoherenceIssue::error(
                &format!("webgl.{cfg_key}.live"),
                format!("配置 WebGL {label} {want}，浏览器实际报 {got}——WebGL 伪造没生效"),
                Some(want.to_string()),
                Some(got.to_string()),
            ));
        }
    }
}

/// Fonts: a site enumerates the font table with CSS/canvas probes. A macOS
/// profile on a Windows host still exposes Segoe UI / SimSun, which no macOS
/// machine ever has — the strongest single tell after UA-CH.
fn check_fonts_live(
    cfg: &Map<String, Value>,
    a: Option<&Map<String, Value>>,
    out: &mut Vec<CoherenceIssue>,
) {
    let Some(a) = a else { return };
    let platform = str_at(cfg.get("navigator").and_then(|v| v.as_object()), "platform").unwrap_or("");
    let (own, foreign): (&[&str], &[&str]) = match normalize_plat(platform) {
        "macos" => (MAC_ONLY_FONTS, WIN_ONLY_FONTS),
        "windows" => (WIN_ONLY_FONTS, MAC_ONLY_FONTS),
        "linux" => (LINUX_ONLY_FONTS, &[]),
        // Phones synthesise their font tables in-engine; a desktop probe list
        // says nothing useful there.
        _ => return,
    };
    let fonts: Vec<String> = a
        .get("fonts")
        .and_then(|v| v.as_array())
        .map(|arr| arr.iter().filter_map(|v| v.as_str()).map(|s| s.to_string()).collect())
        .unwrap_or_default();
    if fonts.is_empty() {
        return;
    }
    let has = |name: &str| fonts.iter().any(|f| f.eq_ignore_ascii_case(name));

    let leaked: Vec<&str> = if normalize_plat(platform) == "linux" {
        // Linux desktops occasionally carry MS fonts, so only report the pair
        // that no Linux box has together (macOS + Windows proprietary).
        let mut v: Vec<&str> = MAC_ONLY_FONTS.iter().copied().filter(|n| has(n)).collect();
        v.extend(WIN_ONLY_FONTS.iter().copied().filter(|n| has(n)));
        v
    } else {
        foreign.iter().copied().filter(|n| has(n)).collect()
    };
    if !leaked.is_empty() {
        out.push(CoherenceIssue::error(
            "fonts.live",
            format!(
                "平台 {platform} 的档案却探测到其它系统专有字体 [{}]——字体表没跟平台走，CSS 探测即可识别",
                leaked.join(", ")
            ),
            Some(format!("不含 {} 专有字体", own_or_foreign_hint(&platform))),
            Some(leaked.join(", ")),
        ));
    } else if !own.is_empty() && !own.iter().any(|n| has(n)) {
        out.push(CoherenceIssue::warning(
            "fonts.live",
            format!(
                "平台 {platform} 的档案却没探测到任何该平台专有字体（{}）——可能字体表被过度清洗或探测被拦",
                own.join(", ")
            ),
            Some(own.join(", ")),
            None,
        ));
    }
}

// ---------------------------------------------------------------------------
// Anti-detection: the checks a self-consistent fingerprint still fails
// ---------------------------------------------------------------------------

/// 反检测专项检查。
///
/// 现有自检验的是**内部一致性**（"JS 说的和配置写的是否一致"），所以一份
/// 自洽的档案照样会被风控识别 —— 2026-10-26 的评估里，六个主因有四个正好
/// 落在自检的盲区。这一组专门补那四个盲区：
///
/// 1. `webgpu.present` — 真实 Windows/macOS Chrome 恒有 `navigator.gpu`，
///    缺失是一行 JS 探针即中的破绽。
/// 2. `webgl.software_renderer` — SwiftShader / llvmpipe 等软件渲染等于自曝
///    "这台机器没有 GPU"，与桌面档案的画像自相矛盾。
/// 3. `browser.version.engine` — UA 声明的 Chrome 主版本必须等于引擎实际
///    版本；不等就说明 UA 是假的（内核升级后最容易单边漂移）。
/// 4. `net_rules.signal_block` — 网络规则掐断了 OpenAI 的 Statsig / AB /
///    遥测三条信号线，服务端因此收不到任何行为事件。
pub fn check_anti_detection(
    cfg: &Map<String, Value>,
    actual: &Value,
    profile_id: &str,
) -> Vec<CoherenceIssue> {
    let mut out = Vec::new();
    let a = actual.as_object();
    check_webgpu_live(cfg, a, &mut out);
    check_software_renderer(a, &mut out);
    check_engine_version_match(cfg, &mut out);
    check_signal_rules(profile_id, &mut out);
    out
}

/// WebGPU 存在性。旧版启动逻辑在档案没写 `webgpu` 字段时就加
/// `--disable-features=WebGPU`，等于默认给所有档案留一个「这台机器没有
/// WebGPU」的破绽，一行 JS 探针即可命中。
fn check_webgpu_live(
    cfg: &Map<String, Value>,
    a: Option<&Map<String, Value>>,
    out: &mut Vec<CoherenceIssue>,
) {
    let Some(a) = a else { return };
    // `navigator.gpu` 是 [SecureContext] 属性：data:/about: 页面里本来就不
    // 存在，在那里判定等于误报。只在安全上下文下判。
    let secure = a
        .get("context")
        .and_then(|c| c.get("secure"))
        .and_then(|v| v.as_bool())
        .unwrap_or(false);
    if !secure {
        return;
    }
    let Some(gpu) = a.get("webgpu").and_then(|v| v.as_object()) else { return };
    if gpu.get("error").is_some() {
        return;
    }
    if gpu.get("present").and_then(|v| v.as_bool()).unwrap_or(false) {
        return;
    }
    // 档案显式声明 webgpu=false 才允许没有（少数平台确实没有）。
    if cfg.get("webgpu").and_then(|v| v.as_bool()) == Some(false) {
        return;
    }
    let platform = str_at(cfg.get("navigator").and_then(|v| v.as_object()), "platform").unwrap_or("桌面");
    out.push(CoherenceIssue::error(
        "webgpu.present",
        format!("档案平台是 {platform}，真实浏览器该平台恒有 navigator.gpu，但实测探测不到——启动参数禁用了 WebGPU，一行 JS 探针即可识别"),
        Some("navigator.gpu 存在".to_string()),
        Some("navigator.gpu 缺失".to_string()),
    ));
}

/// WebGL 是不是软件渲染。桌面档案内核目录里带着 `vk_swiftshader.dll`，
/// WebGPU 一被禁，WebGL 就可能回落到 SwiftShader —— 那等于自曝无 GPU。
fn check_software_renderer(
    a: Option<&Map<String, Value>>,
    out: &mut Vec<CoherenceIssue>,
) {
    let Some(a) = a else { return };
    let Some(webgl) = a.get("webgl").and_then(|v| v.as_object()) else { return };
    if webgl.get("error").is_some() {
        return;
    }
    if !webgl.get("software").and_then(|v| v.as_bool()).unwrap_or(false) {
        return;
    }
    let renderer = webgl.get("renderer").and_then(|v| v.as_str()).unwrap_or("(未知)");
    out.push(CoherenceIssue::error(
        "webgl.software_renderer",
        format!("WebGL 渲染器是 {renderer}（软件渲染）——等于自曝这台机器没有 GPU，与桌面档案的平台族伪装自相矛盾"),
        Some("硬件 GPU 渲染器".to_string()),
        Some(renderer.to_string()),
    ));
}

/// UA 声明的 Chrome 主版本必须与引擎实际版本一致。内核升级后如果档案还写着
/// 旧版本号，请求头里的 `Sec-CH-UA` 与 TLS 指纹 / HTTP2 行为就会对不上 ——
/// 服务端一眼就能看出「UA 是假的」，这正是 UA 双写（内核伪装 + CDP override）
/// 最脆的地方。
fn check_engine_version_match(
    cfg: &Map<String, Value>,
    out: &mut Vec<CoherenceIssue>,
) {
    let ua = str_at(cfg.get("navigator").and_then(|v| v.as_object()), "user_agent").unwrap_or("");
    let Some(major) = ua
        .split("Chrome/")
        .nth(1)
        .and_then(|v| v.split('.').next())
        .map(|v| v.to_string())
    else {
        return;
    };
    let engine = crate::runtime::chromium_version();
    let Some(engine_major) = engine.split('.').next().map(|v| v.to_string()) else { return };
    if engine_major.is_empty() || major == engine_major {
        return;
    }
    out.push(CoherenceIssue::error(
        "browser.version.engine",
        format!("档案 UA 声明 Chrome/{major}，但引擎实际是 {engine}——UA 与内核版本不一致，Sec-CH-UA 与 TLS/HTTP2 指纹会对不上"),
        Some(format!("Chrome/{engine_major}")),
        Some(format!("Chrome/{major}")),
    ));
}

/// 网络规则是否掐断了 OpenAI 的风控信号线。
fn check_signal_rules(profile_id: &str, out: &mut Vec<CoherenceIssue>) {
    let blocked = crate::fetch_intercept::blocked_signal_domains(profile_id);
    if blocked.is_empty() {
        return;
    }
    out.push(CoherenceIssue::error(
        "net_rules.signal_block",
        format!("网络规则掐断了 OpenAI 的信号线 [{}]——服务端收不到这个客户端的任何行为事件（Statsig 上报 / AB 分流 / 遥测），账号画像全空；真人 100% 会发这些请求", blocked.join(", ")),
        Some("不拦截风控信号线".to_string()),
        Some(blocked.join(", ")),
    ));
}

/// Which platform's proprietary fonts must be absent, for the issue's
/// "expected" column.
fn own_or_foreign_hint(platform: &str) -> &'static str {
    match normalize_plat(platform) {
        "macos" => "Windows",
        "windows" => "macOS",
        "linux" => "macOS / Windows",
        _ => "其它系统",
    }
}

/// Normalise an ANGLE renderer/vendor string for comparison: case and runs of
/// whitespace are noise, the token sequence is what matters.
fn norm_gl(s: &str) -> String {
    s.to_lowercase()
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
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

/// Read a numeric field (JSON number, not a numeric *string*). The config
/// stores hardware values as numbers, which `str_at` — string-only — would
/// drop on the floor.
fn num_at(obj: Option<&Map<String, Value>>, key: &str) -> Option<f64> {
    obj.and_then(|o| o.get(key))
        .and_then(|v| v.as_f64().or_else(|| v.as_u64().map(|n| n as f64)))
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
