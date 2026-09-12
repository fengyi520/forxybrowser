use crate::{
    bookmarks, cookies, extensions,
    process::{self, Tracker},
    profile, proxy, settings, store,
};
use anyhow::{Context, Result};
use std::path::{Path, PathBuf};
use std::process::Stdio;

/// Launch result: OS pid plus CDP endpoint when remote-debugging is on.
pub struct LaunchOutcome {
    pub pid: u32,
    pub cdp: Option<process::CdpInfo>,
}

/// Resolve the ShardX executable from settings, runtime cache, or dev guess.
pub fn resolve_binary() -> Result<PathBuf> {
    if let Some(p) = settings::load()?.browser_path {
        let pb = PathBuf::from(p);
        if pb.exists() {
            return Ok(pb);
        }
    }
    if let Ok(pb) = crate::runtime::binary_path() {
        if pb.exists() {
            return Ok(pb);
        }
    }
    #[cfg(target_os = "macos")]
    let guess = "/Applications/ShardX.app/Contents/MacOS/ShardX";
    #[cfg(target_os = "windows")]
    let guess = "C:\\Program Files\\forxybrowser\\chrome.exe";
    #[cfg(target_os = "linux")]
    let guess = "/opt/forxybrowser/chrome";
    let pb = PathBuf::from(guess);
    if pb.exists() {
        return Ok(pb);
    }
    anyhow::bail!("Browser engine not installed yet — open Engines to download, or configure Browser path manually")
}

/// Resolve the engine this profile launches with: the profile's pinned engine
/// when it is installed, otherwise the global default chain (`resolve_binary`).
pub fn resolve_binary_for(engine_id: Option<&str>) -> Result<PathBuf> {
    if let Some(id) = engine_id {
        if let Some(spec) = crate::runtime::spec_by_id(id) {
            if let Ok(pb) = crate::runtime::engine_binary(&spec) {
                if pb.exists() {
                    return Ok(pb);
                }
            }
        }
    }
    resolve_binary()
}

pub async fn launch_profile(
    profile_id: &str,
    enable_cdp: bool,
    headless: bool,
) -> Result<LaunchOutcome> {
    launch_profile_synced(profile_id, enable_cdp, headless, None, 0, "").await
}

/// As `launch_profile`, but joins the browser to a synchronisation group:
/// every profile launched under the same `sync_group` mirrors input.
pub async fn launch_profile_synced(
    profile_id: &str,
    enable_cdp: bool,
    headless: bool,
    sync_group: Option<&str>,
    bus_port: u16,
    bus_token: &str,
) -> Result<LaunchOutcome> {
    let outcome = launch_profile_synced_inner(
        profile_id,
        enable_cdp,
        headless,
        sync_group,
        bus_port,
        bus_token,
    )
    .await;
    match &outcome {
        Ok(_) => crate::webhook::fire(
            "profile.launched",
            serde_json::json!({
                "profile_id": profile_id,
                "headless": headless,
                "sync_group": sync_group.map(|g| g.to_string()),
            }),
        ),
        Err(e) => crate::webhook::fire(
            "profile.launch_failed",
            serde_json::json!({
                "profile_id": profile_id,
                "headless": headless,
                "error": e.to_string(),
            }),
        ),
    }
    outcome
}

/// The actual launch; wrapped by `launch_profile_synced` so webhook events
/// fire exactly once per attempt (success or failure).
async fn launch_profile_synced_inner(
    profile_id: &str,
    enable_cdp: bool,
    headless: bool,
    sync_group: Option<&str>,
    bus_port: u16,
    bus_token: &str,
) -> Result<LaunchOutcome> {
    // Read the profile first: it may pin a specific engine.
    let stored = profile::load_raw(profile_id)?;
    let bin = resolve_binary_for(stored.meta.engine_id.as_deref())?;
    // Startup first screen is a window-level preference; when on, headed
    // launches open the local environment dashboard as the first tab (and skip
    // session restore so the dashboard is what the user actually sees).
    let first_screen_on = settings::load()
        .map(|st| st.first_screen_enabled)
        .unwrap_or(true);
    let udd = profile::user_data_dir(profile_id)?;

    // Stored proxy by id, else ephemeral inline (quick profiles, not in store).
    let bound_proxy: Option<proxy::ProxyEntry> = stored
        .meta
        .proxy_id
        .as_deref()
        .and_then(|pid| proxy::get(pid).ok().flatten())
        .or_else(|| stored.meta.inline_proxy.clone());

    // Live UDP probe; QUIC/WebRTC gating uses current capability not stale cache.
    let proxy_udp_ok = if let Some(p) = bound_proxy.as_ref() {
        if matches!(p.kind, proxy::ProxyKind::Socks5) {
            match proxy::probe_udp(p).await {
                Ok(ms) => {
                    eprintln!("[launcher] UDP relay OK ({ms} ms) for proxy {}", p.host);
                    true
                }
                Err(e) => {
                    let cached = proxy::latest_test(&p.id).and_then(|s| s.udp_ms).is_some();
                    eprintln!(
                        "[launcher] UDP probe failed for proxy {} ({e}); using cached={cached}",
                        p.host
                    );
                    cached
                }
            }
        } else {
            false
        }
    } else {
        false
    };

    // Strip `_meta` wrapper and resolve "auto" sentinels before serialising.
    let mut raw = stored.config.clone();
    raw.remove("_meta");
    resolve_auto_fields(&mut raw, bound_proxy.as_ref()).await;
    let json = serde_json::to_string(&raw).context("serialize profile")?;

    // Pass fingerprint by file path — inline JSON overflows Windows' 32767-char CreateProcess limit.
    let fp_file = udd.join("fingerprint.json");
    std::fs::write(&fp_file, &json).context("write fingerprint.json")?;

    // Pre-warm Widevine CDM to avoid first-DRM-page component-updater stall.
    if let Err(e) = install_widevine(&udd) {
        eprintln!("[launcher] widevine pre-warm skipped: {e}");
    }

    let mut cmd = tokio::process::Command::new(&bin);
    cmd.arg(format!("--fingerprint-profile={}", fp_file.display()));
    cmd.arg(format!("--user-data-dir={}", udd.display()));

    // Per-profile window icon. A failure here is cosmetic, never fatal.
    let color = stored.meta.color.clone().filter(|c| !c.trim().is_empty());
    match crate::runtime::runtime_dir().and_then(|dir| {
        // Display name lives in the config, not in _meta; id as fallback.
        let name = stored
            .config
            .get("name")
            .and_then(|v| v.as_str())
            .filter(|s| !s.trim().is_empty())
            .unwrap_or(profile_id);
        crate::profile_icon::ensure_icon(&dir, name, color.as_deref())
    }) {
        Ok(path) => {
            cmd.arg(format!("--shardx-profile-icon={}", path.display()));
        }
        Err(e) => {
            eprintln!("[launcher] profile icon unavailable: {e:#}");
        }
    }
    // Same accent behind the profile-name pill in the omnibox, so the icon and
    // the window never disagree about a profile's colour. Left off for "auto":
    // the pill then keeps the toolbar colour, which is the browser's own
    // default and follows the theme.
    if let Some(c) = color.as_deref() {
        cmd.arg(format!("--shardx-profile-pill-color={c}"));
    }
    cmd.arg("--no-first-run");

    // Extensions from the library. Chromium loads only what
    // --disable-extensions-except allows, so the two lists have to match.
    let ext_paths: Vec<String> = stored
        .meta
        .extensions
        .iter()
        .filter_map(|id| extensions::load_path(id))
        .map(|p| p.display().to_string())
        .collect();
    if !ext_paths.is_empty() {
        let joined = ext_paths.join(",");
        cmd.arg(format!("--disable-extensions-except={joined}"));
        cmd.arg(format!("--load-extension={joined}"));
    }

    // Folder bookmarks, written before the browser reads the file.
    match bookmarks::apply_to_profile(&udd, &stored.meta.folder) {
        Ok(n) if n > 0 => eprintln!("[launcher] {n} folder bookmark(s) applied"),
        Ok(_) => {}
        Err(e) => eprintln!("[launcher] bookmarks skipped: {e}"),
    }

    // Disable WebGPU when profile omits `webgpu` (matches real Linux Chrome).
    let webgpu_present = raw
        .get("webgpu")
        .map(|v| !v.is_null())
        .unwrap_or(false);
    if !webgpu_present {
        cmd.arg("--disable-features=WebGPU");
    }

    // Interactive launches: restore previous session, suppress crash bubble.
    // CDP and session restore are orthogonal — keep restore for headed runs so
    // reopening a profile brings its tabs back. When the startup first screen
    // is on we skip restore so the environment dashboard opens fresh instead.
    if !headless && !first_screen_on {
        cmd.arg("--restore-last-session");
        cmd.arg("--hide-crash-restore-bubble");
    }

    // Proxy mode:
    // - Chain: the bound profile proxy has "use network env as prepend" on and
    //   the settings network environment resolves to a real proxy (custom/system).
    //   Browser -> loopback forwarder -> settings network env -> bound proxy -> target.
    //   Local (direct) network env means no prepend, so chain degrades to a single
    //   hop to the bound proxy.
    // - Otherwise: `--proxy-server` is the bound proxy alone.
    let mut chain_applied = false;
    let mut chain_port: Option<u16> = None;
    if let Some(p) = bound_proxy.as_ref() {
        let upstream = if p.use_upstream {
            match settings::load() {
                Ok(s) => match s.network_mode.as_str() {
                    "custom" => s.network_proxy.clone(),
                    "system" => settings::system_proxy()
                        .and_then(|raw| settings::UpstreamProxy::parse_proxy_string(&raw)),
                    _ => None, // direct (local network): no prepend hop
                },
                Err(e) => {
                    eprintln!("[launcher] settings unavailable for network mode: {e}");
                    None
                }
            }
        } else {
            None
        };
        if let Some(up) = upstream {
            match crate::chain::start_or_reuse(&up, p).await {
                Ok(port) => {
                    cmd.arg(format!("--proxy-server=socks5://127.0.0.1:{port}"));
                    // Chained launch has no UDP relay (CONNECT only): force QUIC off.
                    cmd.arg("--disable-quic");
                    eprintln!(
                        "[launcher] chained: settings network {}:{} -> {} -> target (loopback :{port})",
                        up.host, up.port, p.host
                    );
                    chain_applied = true;
                    chain_port = Some(port);
                }
                Err(e) => {
                    eprintln!(
                        "[launcher] chain forwarder failed ({e}); falling back to single hop {}",
                        p.host
                    );
                }
            }
        }
        if !chain_applied {
            cmd.arg(format!("--proxy-server={}", p.to_proxy_server_arg()));

            // QUIC: enable only when proxy UDP relay verified; rely on Alt-Svc upgrade path.
            if proxy_udp_ok {
                cmd.arg("--enable-quic");
                eprintln!(
                    "[launcher] QUIC enabled (Alt-Svc upgrade path): proxy {} UDP relay verified",
                    p.host
                );
            } else {
                cmd.arg("--disable-quic");
                eprintln!("[launcher] QUIC disabled: proxy {} has no working UDP relay", p.host);
            }
        }
    }

    // Network environment for windows with no proxy of their own:
    // direct (local network) | system (OS proxy) | custom (upstream proxy).
    let mut upstream_applied: Option<String> = None;
    if bound_proxy.is_none() {
        // No proxy bound to the profile: apply the configured network
        // environment (Settings -> Network). A bound proxy always wins.
        match settings::load() {
            Ok(s) => match s.network_mode.as_str() {
                "custom" => {
                    if let Some(up) = s.network_proxy.as_ref() {
                        let arg = up.to_proxy_server_arg();
                        cmd.arg(format!("--proxy-server={arg}"));
                        cmd.arg("--disable-quic");
                        eprintln!(
                            "[launcher] upstream proxy (custom) {}:{} applied",
                            up.host, up.port
                        );
                        upstream_applied = Some(arg);
                    }
                }
                "system" => {
                    if let Some(sp) = settings::system_proxy() {
                        cmd.arg(format!("--proxy-server={sp}"));
                        cmd.arg("--disable-quic");
                        eprintln!("[launcher] upstream proxy (system) {sp} applied");
                        upstream_applied = Some(sp);
                    } else {
                        eprintln!("[launcher] network mode=system but no OS proxy set — direct");
                    }
                }
                _ => {} // direct (local network): no proxy flag at all
            },
            Err(e) => eprintln!("[launcher] settings unavailable for network mode: {e}"),
        }
    }
    // WebRTC IP policy: block / tcp_only / auto (auto = relay if UDP, else tcp_only).
    let webrtc_mode = raw
        .get("webrtc")
        .and_then(|v| v.as_str())
        .unwrap_or("auto");
    let latest = bound_proxy
        .as_ref()
        .and_then(|p| proxy::latest_test(&p.id));
    // Live geo for ICE-candidate spoofing, cached snapshot as fallback. In
    // chain mode the exit IP is the far end of the whole chain, so probe the
    // loopback forwarder instead of the bound proxy directly.
    let proxy_public_ip: Option<String> = if chain_applied {
        match chain_port.map(|port| proxy::ProxyEntry {
            id: String::new(),
            name: String::new(),
            kind: proxy::ProxyKind::Socks5,
            host: "127.0.0.1".into(),
            port,
            username: String::new(),
            password: String::new(),
            country: String::new(),
            notes: String::new(),
            use_upstream: false,
        }) {
            Some(local) => match proxy::geo_check(&local, None).await {
                Ok(g) if !g.ip.is_empty() => Some(g.ip),
                _ => latest.as_ref().map(|s| s.ip.clone()).filter(|ip| !ip.is_empty()),
            },
            None => None,
        }
    } else if let Some(p) = bound_proxy.as_ref() {
        match proxy::geo_check(p, None).await {
            Ok(g) if !g.ip.is_empty() => Some(g.ip),
            _ => latest.as_ref().map(|s| s.ip.clone()).filter(|ip| !ip.is_empty()),
        }
    } else {
        None
    };
    match webrtc_mode {
        "block" => {
            cmd.arg("--force-webrtc-ip-handling-policy=disable_non_proxied_udp");
            cmd.arg("--shardx-webrtc-policy=block");
            eprintln!("[launcher] WebRTC blocked (servers stripped, relay-only, UDP off)");
        }
        "tcp_only" => {
            cmd.arg("--force-webrtc-ip-handling-policy=disable_non_proxied_udp");
            cmd.arg("--shardx-webrtc-policy=tcp_only");
            if let Some(ip) = proxy_public_ip.as_deref() {
                cmd.arg(format!("--shardx-webrtc-public-ip={ip}"));
            }
            eprintln!("[launcher] WebRTC: TCP-only (servers stripped, mDNS host only, UDP off)");
        }
        _ => {
            if bound_proxy.is_none() && upstream_applied.is_none() {
                // No proxy at all — let WebRTC use the host network natively
                // (real IP shows in ICE candidates, which is what the user wants
                // when they explicitly didn't bind a proxy).
                eprintln!("[launcher] WebRTC auto -> native (no proxy bound)");
            } else if chain_applied || !proxy_udp_ok {
                cmd.arg("--force-webrtc-ip-handling-policy=disable_non_proxied_udp");
                cmd.arg("--shardx-webrtc-policy=tcp_only");
                if let Some(ip) = proxy_public_ip.as_deref() {
                    cmd.arg(format!("--shardx-webrtc-public-ip={ip}"));
                }
                eprintln!("[launcher] WebRTC auto -> TCP-only (no proxied UDP available)");
            } else {
                eprintln!("[launcher] WebRTC auto -> through proxy UDP relay");
            }
        }
    }

    // Screen resolution mode: presence-only switch to use host monitor.
    let s = settings::load()?;
    if s.screen_resolution_mode.as_deref() == Some("real") {
        cmd.arg("--shardx-real-screen");
    }

    // Startup first screen: bake the window's network/system environment, exit
    // IP and bound account cookies into a local HTML dashboard and open it as
    // the first tab. Only domains + counts are embedded — never values.
    let mut first_screen_url: Option<String> = None;
    if s.first_screen_enabled && !headless {
        match build_first_screen(
            profile_id,
            &udd,
            &stored,
            bound_proxy.as_ref(),
            chain_applied,
            chain_port,
            upstream_applied.as_deref(),
            &s,
        )
        .await
        {
            Ok(url) => {
                eprintln!("[launcher] first screen: {url}");
                first_screen_url = Some(url);
            }
            Err(e) => eprintln!("[launcher] first screen skipped: {e:#}"),
        }
    }

    // The bus is the process's link to the launcher, not the group's — the page
    // helper reports over it on launches that belong to no group at all.
    if bus_port != 0 {
        cmd.arg(format!("--shardx-bus=127.0.0.1:{bus_port}"));
        cmd.arg(format!("--shardx-bus-token={bus_token}"));
        cmd.arg(format!("--shardx-sync-profile={profile_id}"));
    }
    if let Some(group) = sync_group {
        cmd.arg(format!("--shardx-sync-group={group}"));
    }
    if s.helper_enabled {
        // In a group too: the fill travels as a command, not as input, so each
        // window fills with its own generated person.
        cmd.arg("--shardx-helper");
    }
    if s.camera_enabled {
        // No value — the picture is chosen in the running browser. Without the
        // switch the machine's own camera answers.
        cmd.arg("--shardx-camera");
    }

    // CDP: port=0 makes Chrome pick free port and write DevToolsActivePort.
    if enable_cdp {
        let _ = std::fs::remove_file(udd.join("DevToolsActivePort"));
        cmd.arg("--remote-debugging-port=0");
        cmd.arg("--remote-allow-origins=*");
    }

    if headless {
        cmd.arg("--headless=new");
    }

    // Operator's own switches, last so they win a repeat.
    for a in settings::parse_extra_args(&s.extra_args) {
        cmd.arg(a);
    }

    // Startup dashboard tab, last: a bare URL is a positional argument, so
    // Chromium opens it as the active tab of the new window.
    if let Some(url) = first_screen_url {
        cmd.arg(url);
    }

    cmd.stdout(Stdio::null()).stderr(Stdio::null());
    #[cfg(target_os = "windows")]
    {
        // 0x08000000 = CREATE_NO_WINDOW — suppress the brief console flash
        // when a Tauri GUI app spawns the engine binary.
        cmd.creation_flags(0x08000000);
    }
    let child = cmd.spawn().context("spawn browser engine")?;
    let pid = Tracker::shared().track(profile_id.to_string(), child, stored.meta.temporary);

    profile::touch_launched(profile_id, None)?;

    let cdp = if enable_cdp {
        match read_devtools_endpoint(&udd).await {
            Some(c) => {
                eprintln!("[launcher] CDP ready for {profile_id}: {}", c.web_socket_debugger_url);
                Tracker::shared().set_cdp(profile_id, c.clone());
                Some(c)
            }
            None => {
                eprintln!("[launcher] CDP: DevToolsActivePort not found within timeout");
                None
            }
        }
    } else {
        None
    };

    Ok(LaunchOutcome { pid, cdp })
}

/// Bake a static HTML dashboard for the profile window's first tab: software
/// name/version, network environment, exit IP, host system and bound account
/// cookies (domains + counts only, never values). Returns a `data:` URL so the
/// address bar never shows the on-disk `file:///C:/...` path (it reads like a
/// built-in page); falls back to a `file://` URL when the base64 payload would
/// exceed the Windows command-line limit. The page is self-contained and
/// offline, so it cannot leak the automation port while a window is open in
/// front of a user.
async fn build_first_screen(
    profile_id: &str,
    udd: &Path,
    stored: &profile::StoredProfile,
    bound_proxy: Option<&proxy::ProxyEntry>,
    chain_applied: bool,
    chain_port: Option<u16>,
    upstream_applied: Option<&str>,
    s: &settings::Settings,
) -> Result<String> {
    // ---- network environment label ----
    let (net_label, net_detail): (String, String) = if let Some(p) = bound_proxy {
        if chain_applied {
            (
                "chain".into(),
                format!("settings network -> {}", p.to_proxy_server_arg()),
            )
        } else {
            ("proxy".into(), p.to_proxy_server_arg())
        }
    } else if let Some(up) = upstream_applied {
        ("custom".into(), up.to_string())
    } else {
        match s.network_mode.as_str() {
            "system" => (
                "system".into(),
                settings::system_proxy().unwrap_or_else(|| "OS proxy: none".into()),
            ),
            "custom" => (
                "custom".into(),
                s.network_proxy
                    .as_ref()
                    .map(|u| u.to_proxy_server_arg())
                    .unwrap_or_else(|| "custom (not configured)".into()),
            ),
            _ => ("direct".into(), "Local network (direct)".into()),
        }
    };

    // ---- exit IP & geo (chain exit -> bound proxy -> host network) ----
    let mut geo = serde_json::Map::new();
    let chain_entry = chain_port.map(|port| proxy::ProxyEntry {
        id: String::new(),
        name: String::new(),
        kind: proxy::ProxyKind::Socks5,
        host: "127.0.0.1".into(),
        port,
        username: String::new(),
        password: String::new(),
        country: String::new(),
        notes: String::new(),
        use_upstream: false,
    });
    let geo_result: Option<anyhow::Result<proxy::GeoInfo>> = if chain_applied {
        match chain_entry.as_ref() {
            Some(entry) => Some(proxy::geo_check(entry, None).await),
            None => None,
        }
    } else if let Some(p) = bound_proxy {
        Some(proxy::geo_check(p, None).await)
    } else {
        Some(proxy::geo_check_via(None, None).await)
    };
    if let Some(Ok(g)) = geo_result {
        geo.insert("ip".into(), serde_json::json!(g.ip));
        geo.insert("country".into(), serde_json::json!(g.country));
        geo.insert("region".into(), serde_json::json!(g.region));
        geo.insert("city".into(), serde_json::json!(g.city));
        geo.insert("isp".into(), serde_json::json!(g.isp));
        geo.insert("timezone".into(), serde_json::json!(g.timezone));
        geo.insert("provider".into(), serde_json::json!(g.provider));
        geo.insert("proxy".into(), serde_json::json!(g.proxy));
        geo.insert("proxy_type".into(), serde_json::json!(g.proxy_type));
        geo.insert("is_vpn".into(), serde_json::json!(g.is_vpn));
        geo.insert("is_tor".into(), serde_json::json!(g.is_tor));
        geo.insert("is_hosting".into(), serde_json::json!(g.is_hosting));
    }

    // ---- bound accounts: domains + cookie counts, never values ----
    let mut accounts: Vec<serde_json::Value> = Vec::new();
    let mut total_cookies = 0usize;
    if let Ok(cookie_list) = cookies::account_list(profile_id) {
        let mut counts: std::collections::BTreeMap<String, usize> =
            std::collections::BTreeMap::new();
        for c in &cookie_list {
            *counts.entry(c.domain.clone()).or_insert(0) += 1;
            total_cookies += 1;
        }
        for (domain, count) in counts {
            accounts.push(serde_json::json!({ "domain": domain, "count": count }));
        }
    }

    // ---- host system ----
    let host = std::env::var("COMPUTERNAME")
        .or_else(|_| std::env::var("HOSTNAME"))
        .unwrap_or_else(|_| "unknown".into());
    let profile_name = stored
        .config
        .get("name")
        .and_then(|v| v.as_str())
        .filter(|t| !t.trim().is_empty())
        .unwrap_or(profile_id);
    let now_secs = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0);

    let data = serde_json::json!({
        "app_name": "forxybrowser",
        "app_version": env!("CARGO_PKG_VERSION"),
        "profile_name": profile_name,
        "generated_at": now_secs,
        "network": { "label": net_label, "detail": net_detail },
        "geo": geo,
        "system": {
            "os": std::env::consts::OS,
            "arch": std::env::consts::ARCH,
            "host": host,
            "engine_version": crate::runtime::CHROMIUM_VERSION,
        },
        "accounts": accounts,
        "accounts_total_cookies": total_cookies,
    });

    // `</` inside a string would close the script tag; JSON escaping makes it
    // `<\/` which JSON and JS both parse back to `</`.
    let json = serde_json::to_string(&data)
        .context("serialize first screen data")?
        .replace("</", "<\\/");
    let html = FIRST_SCREEN_HTML.replace("__DATA_JSON__", &json);

    // Serve the dashboard from a `data:` URL so the address bar never shows
    // the on-disk `file:///C:/...` path — it reads like a built-in page. The
    // page is UTF-8 + base64, self-contained, and runs its inline JS (verified
    // against the ShardX engine). Fall back to the local HTML file only when
    // the encoded URL would exceed the Windows command-line limit.
    use base64::{engine::general_purpose::STANDARD, Engine as _};
    let data_url = format!(
        "data:text/html;charset=utf-8;base64,{}",
        STANDARD.encode(html.as_bytes())
    );
    if data_url.len() <= FIRST_SCREEN_DATA_URL_MAX {
        return Ok(data_url);
    }
    eprintln!(
        "[launcher] first screen data URL too long ({} chars) — falling back to file URL",
        data_url.len()
    );
    let html_path = udd.join("first-screen.html");
    std::fs::write(&html_path, html).context("write first screen html")?;
    let url = url::Url::from_file_path(&html_path)
        .map_err(|_| anyhow::anyhow!("first screen file URL"))?
        .to_string();
    Ok(url)
}

/// Max safe length for the first-screen `data:` URL passed as a positional
/// command-line argument on Windows (CreateProcess limit is 32767 chars; keep
/// headroom for the user's own extra-args switches).
const FIRST_SCREEN_DATA_URL_MAX: usize = 28_000;

/// Self-contained environment dashboard; `__DATA_JSON__` is replaced with the
/// serialised data object by `build_first_screen`. No remote assets, so it
/// renders identically on a fresh `file://` tab, online or not.
const FIRST_SCREEN_HTML: &str = r#"<!doctype html>
<html lang="zh-CN">
<head>
<meta charset="utf-8" />
<meta name="viewport" content="width=device-width, initial-scale=1" />
<title>forxybrowser — 环境检测</title>
<style>
  :root { color-scheme: dark; }
  * { box-sizing: border-box; }
  body { margin: 0; min-height: 100vh; background: #0f1115; color: #e6e9ef;
         font: 14px/1.55 system-ui, "Segoe UI", "Microsoft YaHei", sans-serif;
         display: flex; align-items: center; justify-content: center; padding: 24px; }
  .card { width: 100%; max-width: 760px; background: #171a21; border: 1px solid #262b36;
          border-radius: 14px; padding: 28px 30px; box-shadow: 0 12px 40px rgba(0,0,0,.35); }
  header { display: flex; align-items: baseline; justify-content: space-between; gap: 12px;
           border-bottom: 1px solid #262b36; padding-bottom: 14px; margin-bottom: 18px;
           flex-wrap: wrap; }
  h1 { font-size: 20px; margin: 0; color: #f2f5fa; }
  h1 small { color: #8b93a7; font-weight: 500; margin-left: 8px; }
  .sub { color: #8b93a7; font-size: 13px; }
  .grid { display: grid; grid-template-columns: repeat(2, minmax(0,1fr)); gap: 12px; }
  .b { background: #1d212b; border: 1px solid #262b36; border-radius: 10px; padding: 14px 16px; }
  .b h2 { margin: 0 0 8px; font-size: 12px; text-transform: uppercase; letter-spacing: .06em; color: #8b93a7; }
  .b .v { font-size: 16px; font-weight: 600; word-break: break-all; }
  .b .d { color: #aab2c4; margin-top: 4px; font-size: 13px; word-break: break-all; }
  .chip { display: inline-block; background: #232838; border: 1px solid #333a4a;
          border-radius: 999px; padding: 2px 10px; font-size: 12px; margin: 2px 4px 2px 0; color: #c8d0e0; }
  .warn { color: #ffb454; }
  .ok { color: #6fdc8c; }
  .badge { padding: 3px 10px; border-radius: 999px; font-size: 12px; font-weight: 600; }
  .badge.proxy { background: #3a2f14; color: #ffd479; }
  .badge.direct { background: #123522; color: #6fdc8c; }
  .badge.chain { background: #2a2440; color: #c3b4ff; }
  .badge.custom, .badge.system { background: #20304a; color: #8fc4ff; }
  footer { display: flex; align-items: center; justify-content: space-between; gap: 12px;
           margin-top: 16px; padding-top: 14px; border-top: 1px solid #262b36;
           color: #8b93a7; font-size: 12px; flex-wrap: wrap; }
  button { border: 0; border-radius: 8px; padding: 9px 16px; font-size: 13px; font-weight: 600;
           cursor: pointer; background: #2f6fed; color: #fff; }
  button:hover { background: #3b7cf8; }
  .mono { font-family: "Cascadia Code", Consolas, monospace; }
  .row { display: flex; flex-wrap: wrap; align-items: center; gap: 6px; }
  @media (max-width: 640px) { .grid { grid-template-columns: 1fr; } }
</style>
</head>
<body>
<div class="card">
  <header>
    <h1><span id="app-name-label">forxybrowser</span> <small id="app-version"></small></h1>
    <span class="sub" id="profile-name"></span>
  </header>
  <div class="grid">
    <div class="b">
      <h2>网络环境 Network</h2>
      <div class="row"><span id="net-badge" class="badge direct"></span></div>
      <div class="v mono" id="net-detail"></div>
    </div>
    <div class="b">
      <h2>出口 IP · IP Geo</h2>
      <div class="v mono" id="geo-ip"></div>
      <div class="d" id="geo-place"></div>
      <div class="d" id="geo-isp"></div>
      <div class="row" id="geo-flags" style="margin-top:6px"></div>
    </div>
    <div class="b">
      <h2>系统环境 System</h2>
      <div class="v" id="sys-os"></div>
      <div class="d" id="sys-host"></div>
      <div class="d" id="sys-engine"></div>
    </div>
    <div class="b">
      <h2>已绑定账号 Accounts</h2>
      <div class="v" id="acct-total"></div>
      <div class="row" id="acct-chips" style="margin-top:6px"></div>
    </div>
  </div>
  <footer>
    <span id="foot-note">启动时生成的环境快照 · 不含 Cookie 值</span>
    <button onclick="continueBrowsing()">进入浏览器 →</button>
  </footer>
</div>
<script>
window.__FIRST_SCREEN__ = __DATA_JSON__;

(function () {
  var D = window.__FIRST_SCREEN__ || {};
  var $ = function (id) { return document.getElementById(id); };
  $("app-name-label").textContent = D.app_name || "forxybrowser";
  $("app-version").textContent = "v" + (D.app_version || "");
  $("profile-name").textContent = "环境 · " + (D.profile_name || "");

  var net = D.network || {};
  var badge = $("net-badge");
  badge.textContent = netText(net.label);
  badge.className = "badge " + (net.label || "direct");
  $("net-detail").textContent = net.detail || "—";

  var g = D.geo || {};
  $("geo-ip").textContent = g.ip || "查询失败 / 未检测";
  var place = [];
  if (g.country) place.push(g.country);
  if (g.region) place.push(g.region);
  if (g.city) place.push(g.city);
  $("geo-place").textContent = place.join(" · ") || "";
  $("geo-isp").textContent = g.isp ? ("ISP: " + g.isp) : "";
  var flags = $("geo-flags");
  if (g.is_vpn) addChip(flags, "VPN", "warn");
  if (g.is_tor) addChip(flags, "TOR", "warn");
  if (g.is_hosting) addChip(flags, "HOSTING", "warn");
  if (g.proxy_type && g.proxy_type !== "none") addChip(flags, "proxy: " + g.proxy_type, "warn");

  var sys = D.system || {};
  $("sys-os").textContent = (sys.os || "unknown") + " · " + (sys.arch || "");
  $("sys-host").textContent = "主机: " + (sys.host || "unknown");
  $("sys-engine").textContent = "引擎: Chromium " + (sys.engine_version || "");

  var accounts = D.accounts || [];
  $("acct-total").textContent =
    (D.accounts_total_cookies || 0) + " 个 Cookie · " + accounts.length + " 个域名";
  var chips = $("acct-chips");
  accounts.forEach(function (a) {
    addChip(chips, a.domain + " · " + a.count);
  });

  function addChip(parent, text, cls) {
    var s = document.createElement("span");
    s.className = "chip" + (cls ? " " + cls : "");
    s.textContent = text;
    parent.appendChild(s);
  }
  function netText(label) {
    if (label === "proxy") return "配置文件代理";
    if (label === "chain") return "链式代理";
    if (label === "system") return "系统代理";
    if (label === "custom") return "自定义代理";
    return "本地直连";
  }
})();

function continueBrowsing() {
  // Enter the browser proper; the default search page is a neutral start.
  try { window.location.href = "https://www.google.com"; } catch (e) {}
}
</script>
</body>
</html>
"#;

/// Poll `<udd>/DevToolsActivePort` for ~6s; line 1 = port, line 2 = ws path.
async fn read_devtools_endpoint(udd: &Path) -> Option<process::CdpInfo> {
    let file = udd.join("DevToolsActivePort");
    for _ in 0..60 {
        if let Ok(txt) = std::fs::read_to_string(&file) {
            let mut lines = txt.lines();
            if let (Some(port_s), Some(path)) = (lines.next(), lines.next()) {
                if let Ok(port) = port_s.trim().parse::<u16>() {
                    return Some(process::CdpInfo {
                        port,
                        http_url: format!("http://127.0.0.1:{port}"),
                        web_socket_debugger_url: format!(
                            "ws://127.0.0.1:{port}{}",
                            path.trim()
                        ),
                    });
                }
            }
        }
        tokio::time::sleep(std::time::Duration::from_millis(100)).await;
    }
    None
}

/// Resolve "auto" sentinels in profile JSON; with proxy: live → cached → country tag → host warn.
async fn resolve_auto_fields(
    cfg: &mut serde_json::Map<String, serde_json::Value>,
    proxy_opt: Option<&proxy::ProxyEntry>,
) {
    let want_tz_auto = cfg.get("timezone").and_then(|v| v.as_str()) == Some("auto");
    let want_lang_auto = cfg
        .get("navigator")
        .and_then(|n| n.get("language"))
        .and_then(|v| v.as_str())
        == Some("auto");
    let want_geo_auto = matches!(
        cfg.get("geolocation").and_then(|g| g.get("mode")).and_then(|v| v.as_str()),
        Some("auto")
    );

    if !(want_tz_auto || want_lang_auto || want_geo_auto) {
        return;
    }

    eprintln!(
        "[launcher] resolving auto fields (tz={} lang={} geo={} proxy={})",
        want_tz_auto,
        want_lang_auto,
        want_geo_auto,
        proxy_opt.map(|p| format!("{}:{}", p.host, p.port)).unwrap_or_else(|| "(direct)".into()),
    );

    // ---- geo source ----
    let mut source = "";
    let geo: Option<proxy::GeoInfo> = match proxy_opt {
        Some(p) => {
            match proxy::geo_check_via(Some(p), None).await {
                Ok(g) => { source = "proxy-live"; Some(g) }
                Err(e) => {
                    eprintln!("[launcher] proxy geo failed: {e} — falling back to cached snapshot");
                    if let Some(snap) = proxy::latest_test(&p.id) {
                        if !snap.country_code.is_empty() || !snap.timezone.is_empty() {
                            source = "cached-snapshot";
                            Some(proxy::GeoInfo {
                                ip: snap.ip,
                                country: snap.country,
                                country_code: snap.country_code,
                                region: snap.region,
                                city: snap.city,
                                isp: snap.isp,
                                timezone: snap.timezone,
                                latitude: snap.latitude,
                                longitude: snap.longitude,
                                provider: snap.provider,
                                ..Default::default()
                            })
                        } else { None }
                    } else { None }
                    .or_else(|| {
                        if !p.country.is_empty() {
                            source = "country-tag";
                            Some(proxy::GeoInfo {
                                ip: String::new(),
                                country: String::new(),
                                country_code: p.country.clone(),
                                region: String::new(),
                                city: String::new(),
                                isp: String::new(),
                                timezone: String::new(),
                                latitude: 0.0,
                                longitude: 0.0,
                                provider: String::new(),
                                ..Default::default()
                            })
                        } else { None }
                    })
                }
            }
        }
        None => {
            match proxy::geo_check_via(None, None).await {
                Ok(g) => { source = "direct-live"; Some(g) }
                Err(e) => {
                    eprintln!("[launcher] direct geo failed: {e} — falling back to host TZ/locale");
                    None
                }
            }
        }
    };

    let host_warn = || {
        if proxy_opt.is_some() {
            eprintln!(
                "[launcher] WARNING: proxy is bound but every geo source failed; \
                 using the LAUNCHER HOST's TZ/locale.  This will leak your real \
                 timezone — re-test the proxy or set the timezone manually."
            );
        }
    };

    // ---- concrete tz/locale/lat/lng ----
    let (resolved_tz, resolved_locale, resolved_lat, resolved_lng) = match geo {
        Some(ref g) => {
            let tz = if !g.timezone.is_empty() {
                g.timezone.clone()
            } else {
                proxy::country_to_timezone(&g.country_code).to_string()
            };
            let locale = proxy::country_to_locale(&g.country_code).to_string();
            let lat = if g.latitude != 0.0 { Some(g.latitude) } else { None };
            let lng = if g.longitude != 0.0 { Some(g.longitude) } else { None };
            (tz, locale, lat, lng)
        }
        None => {
            host_warn();
            (
                host_timezone().unwrap_or_else(|| "UTC".into()),
                host_locale().unwrap_or_else(|| "en-US".into()),
                None,
                None,
            )
        }
    };

    eprintln!(
        "[launcher] resolved tz={resolved_tz} locale={resolved_locale} (source={source})"
    );

    if want_tz_auto {
        cfg.insert("timezone".into(), serde_json::Value::String(resolved_tz.clone()));
    }

    if want_lang_auto {
        let base = resolved_locale.split('-').next().unwrap_or(&resolved_locale).to_string();
        let accept = if resolved_locale == "en-US" {
            "en-US,en;q=0.9".to_string()
        } else {
            format!("{resolved_locale},{base};q=0.9,en-US;q=0.8,en;q=0.7")
        };
        let languages = if resolved_locale == "en-US" {
            vec![
                serde_json::Value::String("en-US".into()),
                serde_json::Value::String("en".into()),
            ]
        } else {
            vec![
                serde_json::Value::String(resolved_locale.clone()),
                serde_json::Value::String(base),
                serde_json::Value::String("en-US".into()),
                serde_json::Value::String("en".into()),
            ]
        };
        if let Some(nav) = cfg.get_mut("navigator").and_then(|v| v.as_object_mut()) {
            nav.insert("language".into(), serde_json::Value::String(resolved_locale.clone()));
            nav.insert("accept_language".into(), serde_json::Value::String(accept));
            nav.insert("languages".into(), serde_json::Value::Array(languages));
        }
        // Always overwrite icu_locale so it matches resolved navigator.language.
        cfg.insert("icu_locale".into(), serde_json::Value::String(resolved_locale));
    }

    if want_geo_auto {
        if let (Some(lat), Some(lng)) = (resolved_lat, resolved_lng) {
            cfg.insert(
                "geolocation".into(),
                serde_json::json!({
                    "mode": "manual",
                    "latitude": lat,
                    "longitude": lng,
                    "accuracy": 50.0,
                }),
            );
        } else {
            cfg.remove("geolocation");
        }
    }
}

/// Copy cached Widevine CDM into `<udd>/WidevineCdm/<version>/` (versioned layout
/// required by Chromium's DefaultComponentInstaller). No-op if cache absent.
fn install_widevine(udd: &Path) -> Result<()> {
    let src = store::widevine_cache_dir()?;
    if !src.exists() {
        anyhow::bail!("cache dir absent ({})", src.display());
    }
    let manifest_path = src.join("manifest.json");
    if !manifest_path.exists() {
        anyhow::bail!("cache missing manifest.json — re-seed from a real Chrome");
    }
    let manifest_text = std::fs::read_to_string(&manifest_path)?;
    let manifest: serde_json::Value = serde_json::from_str(&manifest_text)
        .context("parse widevine manifest.json")?;
    let version = manifest
        .get("version")
        .and_then(|v| v.as_str())
        .ok_or_else(|| anyhow::anyhow!("widevine manifest missing `version`"))?;

    let widevine_root = udd.join("WidevineCdm");
    let versioned = widevine_root.join(version);
    if versioned.exists() {
        return Ok(());
    }
    // Clean up any stale flat layout from older launcher versions.
    let flat_manifest = widevine_root.join("manifest.json");
    if flat_manifest.exists() {
        for stray in ["manifest.json", "LICENSE", "_platform_specific"] {
            let p = widevine_root.join(stray);
            if p.is_dir() {
                let _ = std::fs::remove_dir_all(&p);
            } else if p.exists() {
                let _ = std::fs::remove_file(&p);
            }
        }
    }
    copy_dir_recursive(&src, &versioned).with_context(|| {
        format!("copy {} → {}", src.display(), versioned.display())
    })?;
    // Chromium reads this single-line marker on startup.
    std::fs::write(
        widevine_root.join("latest-component-updated-version"),
        version,
    )?;
    eprintln!("[launcher] widevine pre-warmed: {}", versioned.display());
    Ok(())
}

fn copy_dir_recursive(src: &Path, dst: &Path) -> Result<()> {
    std::fs::create_dir_all(dst)?;
    for entry in std::fs::read_dir(src)? {
        let entry = entry?;
        let from = entry.path();
        let to = dst.join(entry.file_name());
        let ty = entry.file_type()?;
        if ty.is_dir() {
            copy_dir_recursive(&from, &to)?;
        } else if ty.is_symlink() {
            // Resolve symlinks so dst tree stays portable across hosts.
            let target = std::fs::read_link(&from)?;
            let resolved = if target.is_absolute() { target } else { from.parent().unwrap().join(target) };
            if resolved.is_dir() {
                copy_dir_recursive(&resolved, &to)?;
            } else {
                std::fs::copy(&resolved, &to)?;
            }
        } else {
            std::fs::copy(&from, &to)?;
        }
    }
    Ok(())
}

/// Read host TZ from /etc/localtime symlink, fall back to $TZ.
fn host_timezone() -> Option<String> {
    if let Ok(target) = std::fs::read_link("/etc/localtime") {
        let path = target.to_string_lossy().into_owned();
        for prefix in ["/usr/share/zoneinfo/", "/var/db/timezone/zoneinfo/"] {
            if let Some(tz) = path.strip_prefix(prefix) {
                return Some(tz.to_string());
            }
        }
    }
    std::env::var("TZ").ok().filter(|s| !s.is_empty())
}

/// Extract BCP-47 locale from $LANG/$LC_ALL ("en_US.UTF-8" → "en-US").
fn host_locale() -> Option<String> {
    for var in ["LANG", "LC_ALL", "LC_MESSAGES"] {
        if let Ok(v) = std::env::var(var) {
            let stripped = v.split('.').next().unwrap_or("").replace('_', "-");
            if stripped.contains('-') {
                return Some(stripped);
            }
        }
    }
    None
}
