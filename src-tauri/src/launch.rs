use crate::{
    bookmarks, cookies, extensions,
    process::{self, Tracker},
    profile, proxy, settings, store,
};
use anyhow::{Context, Result};
use std::path::{Path, PathBuf};
use std::process::Stdio;

/// Launch result: OS pid plus CDP endpoint when remote-debugging is on.
/// `chain_port` is the loopback SOCKS5 bridge port when the launch applied a
/// chained proxy (Settings network env -> bound proxy), None otherwise.
pub struct LaunchOutcome {
    pub pid: u32,
    pub cdp: Option<process::CdpInfo>,
    pub chain_port: Option<u16>,
}

/// True when `host` is a loopback literal or `localhost` — an address that only
/// means "this machine", so a remote proxy hop can never dial it.
fn is_loopback_host(host: &str) -> bool {
    let h = host.trim().trim_start_matches('[').trim_end_matches(']');
    if h.eq_ignore_ascii_case("localhost") {
        return true;
    }
    if let Ok(ip) = h.parse::<std::net::Ipv4Addr>() {
        return ip.is_loopback();
    }
    if let Ok(ip) = h.parse::<std::net::Ipv6Addr>() {
        return ip.is_loopback();
    }
    false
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

/// Per-launch overrides for `launch_profile_*`. `None` = use the global
/// setting (the dashboard preference), so ordinary callers stay untouched.
#[derive(Debug, Clone, Copy, Default)]
pub struct LaunchOptions {
    /// Override the startup first-screen dashboard for this launch only.
    /// `Some(false)` skips the dashboard (and session-restore suppression);
    /// handy for API/robot callers that want the engine's own welcome page or
    /// a restored session instead.
    pub first_screen: Option<bool>,
}

pub async fn launch_profile(
    profile_id: &str,
    enable_cdp: bool,
    headless: bool,
) -> Result<LaunchOutcome> {
    launch_profile_opts(profile_id, enable_cdp, headless, LaunchOptions::default()).await
}

/// As `launch_profile`, but with per-launch overrides.
pub async fn launch_profile_opts(
    profile_id: &str,
    enable_cdp: bool,
    headless: bool,
    opts: LaunchOptions,
) -> Result<LaunchOutcome> {
    launch_profile_synced_inner(profile_id, enable_cdp, headless, None, 0, "", opts).await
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
        LaunchOptions::default(),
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
    opts: LaunchOptions,
) -> Result<LaunchOutcome> {
    // Double-launch guard: two engines on one user-data-dir corrupt each
    // other's session state, and the tracker would mis-attribute exits. The
    // Tauri command layer checks this too; the inner entry point is the last
    // line of defence for API/scheduler callers. (track() additionally kills
    // a duplicate that races through this check.)
    if crate::is_profile_running(profile_id) {
        anyhow::bail!("profile {profile_id} is already running");
    }
    // Read the profile first: it may pin a specific engine.
    let stored = profile::load_raw(profile_id)?;
    let bin = resolve_binary_for(stored.meta.engine_id.as_deref())?;
    // Startup first screen is a window-level preference; when on, headed
    // launches open the local environment dashboard as the first tab (and skip
    // session restore so the dashboard is what the user actually sees).
    let first_screen_on = opts
        .first_screen
        .unwrap_or_else(|| settings::load().map(|st| st.first_screen_enabled).unwrap_or(true));
    let udd = profile::user_data_dir(profile_id)?;

    // Stored proxy by id, else ephemeral inline (quick profiles, not in store).
    let bound_proxy: Option<proxy::ProxyEntry> = stored
        .meta
        .proxy_id
        .as_deref()
        .and_then(|pid| proxy::get(pid).ok().flatten())
        .or_else(|| stored.meta.inline_proxy.clone());

    // Profile-level network environment overrides the global Settings -> Network
    // for this window: "system" = the OS proxy, "custom" = network_proxy,
    // "direct" = local. None = follow the global setting.
    let profile_network = stored.meta.network.clone();

    // ---- chain forwarder first (fast, loopback bind) ------------------------
    // The exit IP of a chained launch is the far end of the whole chain, so the
    // shared geo probe below must go through the loopback hop. `use_upstream`
    // with a "local (direct)" network env means no prepend — the chain degrades
    // to a single hop to the bound proxy.
    let mut chain_applied = false;
    let mut chain_port: Option<u16> = None;
    if let Some(p) = bound_proxy.as_ref() {
        // SS is relayed natively by `ss.rs` (single hop); chaining an upstream in
        // front of it is not supported yet, so skip the chain path entirely.
        let skip_chain = p.kind == proxy::ProxyKind::Ss;
        // Chain when the entry asks for a prepend OR this profile pins its own
        // network environment — the profile-level choice wins over the per-entry
        // toggle, so an API/UI window configured with "system proxy" always goes
        // through the OS proxy (chained before the bound proxy when one exists).
        let upstream = if !skip_chain && (p.use_upstream || profile_network.is_some()) {
            match settings::load() {
                Ok(st) => match profile_network.as_deref().unwrap_or(st.network_mode.as_str()) {
                    "custom" => stored
                        .meta
                        .network_proxy
                        .clone()
                        .or_else(|| st.network_proxy.clone()),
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
            // A loopback bound is a proxy client running on THIS machine. The
            // prepend hop runs somewhere else, so asking it to CONNECT
            // 127.0.0.1:<port> makes the far side dial its own loopback — every
            // connection comes back as SOCKS5 rep=0x4 (host unreachable) and the
            // window looks dead. Skip the chain rather than build a forwarder
            // that can never work.
            if is_loopback_host(&p.host) {
                eprintln!(
                    "[launcher] chain skipped: bound {}:{} is a loopback address a remote prepend cannot reach — using single hop",
                    p.host, p.port
                );
            } else {
                match crate::chain::start_or_reuse(&up, p).await {
                    Ok(port) => {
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
        }
    }

    // Settings are read once and reused for chain/network decisions and the
    // first screen, so repeated file loads never stack up on launch.
    let s = settings::load()?;

    // ---- native Shadowsocks relay -------------------------------------------
    // Chromium cannot speak SS, so a bound `ss` proxy is bridged through a
    // loopback SOCKS5 relay served by `ss.rs`. When the relay is up, the browser
    // is pointed at 127.0.0.1:<port> exactly like a chain hop. There is no SS
    // UDP relay yet, so QUIC stays off for these launches.
    let mut ss_port: Option<u16> = None;
    if let Some(p) = bound_proxy.as_ref() {
        if p.kind == proxy::ProxyKind::Ss {
            match proxy::ss_server_from_entry(p) {
                Ok(srv) => match crate::ss::start_or_reuse(&srv).await {
                    Ok(port) => {
                        eprintln!(
                            "[launcher] ss relay up: browser -> socks5 127.0.0.1:{port} -> ss {}:{} ({})",
                            p.host, p.port, p.cipher
                        );
                        ss_port = Some(port);
                    }
                    Err(e) => {
                        eprintln!("[launcher] ss relay failed ({e}); launch will have no proxy");
                    }
                },
                Err(e) => {
                    eprintln!("[launcher] ss proxy unusable ({e}); launch will have no proxy");
                }
            }
        }
    }

    // ---- parallel network probes --------------------------------------------
    // Live UDP capability and the single exit-IP geo run side by side. The geo
    // result is shared by the WebRTC spoof, the fingerprint "auto" fields and
    // the startup dashboard — three stacked HTTP probes (previously up to ~24 s
    // worst case) collapse into one that overlaps the UDP probe.
    let udp_fut = async {
        // UDP capability gates QUIC. TTL cache answers instantly on repeat
        // launches; a live probe runs once per proxy per TTL window. A dead
        // relay is remembered briefly so it can't stall every startup.
        if let Some(p) = bound_proxy.as_ref() {
            match proxy::probe_udp_cached(p).await {
                Some(true) => {
                    eprintln!("[launcher] UDP relay OK for proxy {} (cached or live)", p.host);
                    true
                }
                Some(false) => {
                    let cached = proxy::latest_test(&p.id).and_then(|x| x.udp_ms).is_some();
                    eprintln!(
                        "[launcher] UDP relay known-off for proxy {}; using cached={cached}",
                        p.host
                    );
                    cached
                }
                None => false,
            }
        } else {
            false
        }
    };
    let geo_fut = resolve_exit_geo(bound_proxy.as_ref(), chain_port, &s);
    let (proxy_udp_ok, exit_geo) = tokio::join!(udp_fut, geo_fut);

    // Strip `_meta` wrapper and resolve "auto" sentinels before serialising —
    // the geo is already resolved above, so this is pure local munging.
    let mut raw = stored.config.clone();
    raw.remove("_meta");
    resolve_auto_fields(&mut raw, exit_geo.as_ref(), bound_proxy.is_some());
    let json = serde_json::to_string(&raw).context("serialize profile")?;

    // Pass fingerprint by file path — inline JSON overflows Windows' 32767-char CreateProcess limit.
    let fp_file = udd.join("fingerprint.json");
    std::fs::write(&fp_file, &json).context("write fingerprint.json")?;

    // Pre-warm Widevine CDM to avoid first-DRM-page component-updater stall.
    // The cache is seeded out-of-band (copied from a real Chrome), so a missing
    // dir is a deployment state, not a per-launch event — print it once per run
    // instead of once per profile (614 identical lines had piled up in one log).
    if let Err(e) = install_widevine(&udd) {
        static WIDEVINE_NOTICE: std::sync::Once = std::sync::Once::new();
        WIDEVINE_NOTICE.call_once(|| {
            eprintln!(
                "[launcher] widevine pre-warm unavailable ({e}) — DRM pages will use the \
                 component updater instead; further launches stay quiet"
            );
        });
    }

    let mut cmd = tokio::process::Command::new(&bin);
    cmd.arg(format!("--fingerprint-profile={}", fp_file.display()));
    cmd.arg(format!("--user-data-dir={}", udd.display()));

    // Project shared HTTP cache: account-agnostic public assets (CDN JS/CSS)
    // live in a per-project disk cache split into live-sized shards, so every
    // fresh temporary profile under one project re-uses them instead of
    // re-downloading per launch. Only the HTTP body cache is shared; cookies,
    // login state and localStorage stay inside each profile's own user-data-dir.
    if let Some(pid) = stored.meta.project_id.as_deref() {
        if let Some((dir, bytes)) = crate::projects::launch_cache_args(pid, profile_id) {
            cmd.arg(format!("--disk-cache-dir={}", dir.display()));
            cmd.arg(format!("--disk-cache-size={bytes}"));
            eprintln!(
                "[launcher] project {pid}: shared disk cache -> {} ({bytes} bytes)",
                dir.display()
            );
        }
    }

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

    // The engine's own background fetches. A user-data-dir built from scratch
    // holds no CRX cache, so anything force-installed through a machine-level
    // registry entry (Google\Chrome\Extensions) is pulled from the store again
    // on every launch — one third-party extension alone measures ~21-27 MiB.
    // The switch stops the fetch, not the install: the extension still unpacks
    // from the CRX file already on disk.
    if s.trim_background_traffic {
        cmd.arg("--disable-background-networking");
    }
    // Heavier hammer, off by default: it also drops the component-update
    // registration, which is how the Widevine CDM reaches the renderer — DRM
    // pages then report the key system as unsupported.
    if s.disable_component_update {
        cmd.arg("--disable-component-update");
    }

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

    // WebGPU：真实 Windows/macOS Chrome 恒有 `navigator.gpu`，缺了就是一行
    // JS 探针即中的破绽。旧逻辑是「档案没写 `webgpu` 字段就禁用」，等于让
    // 几乎所有档案默认带上这个破绽。现在改成**只有显式写了 `webgpu: false`
    // 才禁用**；字段缺失一律按「有 WebGPU」处理。
    let webgpu_disabled = raw
        .get("webgpu")
        .and_then(|v| v.as_bool())
        .map(|on| !on)
        .unwrap_or(false);
    if webgpu_disabled {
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
    if let Some(p) = bound_proxy.as_ref() {
        if p.kind == proxy::ProxyKind::Ss {
            // SS is bridged through the loopback relay; point Chromium there.
            if let Some(port) = ss_port {
                cmd.arg(format!("--proxy-server=socks5://127.0.0.1:{port}"));
                cmd.arg("--disable-quic");
            } else {
                eprintln!("[launcher] ss relay unavailable; launching without proxy");
            }
        } else if chain_applied {
            if let Some(port) = chain_port {
                cmd.arg(format!("--proxy-server=socks5://127.0.0.1:{port}"));
                // Chained launch has no UDP relay (CONNECT only): force QUIC off.
                cmd.arg("--disable-quic");
            }
        } else {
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
        // No proxy bound to the profile: apply the network environment — the
        // profile's own choice wins, otherwise Settings -> Network. A bound
        // proxy always wins.
        let mode = profile_network.as_deref().unwrap_or(s.network_mode.as_str());
        match mode {
            "custom" => {
                let up = stored.meta.network_proxy.clone().or_else(|| s.network_proxy.clone());
                if let Some(up) = up {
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
        }
    }
    // WebRTC IP policy: block / tcp_only / auto (auto = relay if UDP, else tcp_only).
    let webrtc_mode = raw
        .get("webrtc")
        .and_then(|v| v.as_str())
        .unwrap_or("auto");
    // Live geo for ICE-candidate spoofing — resolved in parallel above (through
    // the loopback forwarder in chain mode; the cached snapshot on failure).
    let proxy_public_ip: Option<String> = if chain_applied || bound_proxy.is_some() {
        exit_geo
            .as_ref()
            .map(|g| g.ip.clone())
            .filter(|ip| !ip.is_empty())
            .or_else(|| {
                bound_proxy
                    .as_ref()
                    // Usable snapshot, not merely the newest one: a failed probe
                    // ends up in history with an empty ip and would give the
                    // WebRTC spoof nothing at all.
                    .and_then(|p| proxy::latest_geo_test(&p.id))
                    .and_then(|snap| {
                        if snap.ip.is_empty() { None } else { Some(snap.ip.clone()) }
                    })
            })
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
            } else {
                // Proxy bound: never let WebRTC touch the host network. A green
                // SOCKS5 UDP probe is not enough to trust the relay — most
                // residential proxies relay UDP unreliably, and when the relay
                // stalls Chromium silently falls back to direct UDP, stamping
                // the host's real public IP into ICE candidates (exactly the
                // leak the user saw: exit 14.227.x while WebRTC leaked
                // 42.113.240.143). Auto + proxy is therefore always hardened to
                // TCP-only and the proxy exit IP is spoofed into srflx slots.
                cmd.arg("--force-webrtc-ip-handling-policy=disable_non_proxied_udp");
                cmd.arg("--shardx-webrtc-policy=tcp_only");
                if let Some(ip) = proxy_public_ip.as_deref() {
                    cmd.arg(format!("--shardx-webrtc-public-ip={ip}"));
                }
                eprintln!("[launcher] WebRTC auto -> TCP-only (proxy bound; real IP never in ICE)");
            }
        }
    }

    // Screen resolution mode: presence-only switch to use host monitor.
    if s.screen_resolution_mode.as_deref() == Some("real") {
        cmd.arg("--shardx-real-screen");
    }

    // Startup first screen: bake the window's network/system environment, exit
    // IP and bound account cookies into a local HTML dashboard and open it as
    // the first tab — also for headless/API launches, so the engine's own
    // chrome://shardx/ welcome page never takes over. Only domains + counts
    // are embedded, never values.
    let mut first_screen_url: Option<String> = None;
    if first_screen_on {
        match build_first_screen(
            profile_id,
            &udd,
            &stored,
            bound_proxy.as_ref(),
            chain_applied,
            upstream_applied.as_deref(),
            &s,
            exit_geo,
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

    // CDP: port=0 makes Chrome pick a free port and write DevToolsActivePort.
    // `--remote-allow-origins` is deliberately NOT passed: Chromium then
    // rejects every WebSocket connection carrying an Origin header (i.e. any
    // browser page on this machine), while plain local tools (the Rust CDP
    // client, MCP/SDK connectOverCDP) connect without one and stay allowed.
    // A malicious web page can therefore never drive this profile's debug
    // socket, even if it managed to learn the random port.
    if enable_cdp {
        let _ = std::fs::remove_file(udd.join("DevToolsActivePort"));
        cmd.arg("--remote-debugging-port=0");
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

    // Snapshot what the post-CDP wiring needs *before* the match: a late backfill
    // runs inside a 'static task, so it cannot borrow `raw`/`stored`.
    let ua_override = crate::fetch_intercept::build_ua_override(&raw);
    let save_data = stored.meta.save_data.clone();

    let cdp = if enable_cdp {
        match read_devtools_endpoint(&udd, profile_id, CDP_WAIT_TIMEOUT).await {
            Some(c) => {
                wire_cdp(profile_id, c.clone(), save_data, ua_override).await;
                Some(c)
            }
            None => {
                // The engine is up but slow. Answering 200 with `cdp: null` used
                // to be terminal — nothing ever filled the field in, so the
                // client had no way back through the API. Arm a background
                // backfill first: if the file shows up, `/running` gains `cdp`
                // on its own and `cdp_min` works again.
                eprintln!(
                    "[launcher] CDP: DevToolsActivePort not found within timeout ({}s) — \
                     backfilling for {}s; /running fills in `cdp` when it appears",
                    CDP_WAIT_TIMEOUT.as_secs(),
                    CDP_BACKFILL_TIMEOUT.as_secs(),
                );
                let backfill_profile = profile_id.to_string();
                let backfill_udd = udd.clone();
                crate::spawn::detach(async move {
                    match read_devtools_endpoint(
                        &backfill_udd,
                        &backfill_profile,
                        CDP_BACKFILL_TIMEOUT,
                    )
                    .await
                    {
                        Some(c) => {
                            eprintln!(
                                "[launcher] CDP backfilled for {backfill_profile}: \
                                 DevToolsActivePort appeared late"
                            );
                            wire_cdp(&backfill_profile, c, save_data, ua_override).await;
                        }
                        None => eprintln!(
                            "[launcher] CDP backfill gave up for {backfill_profile}: \
                             DevToolsActivePort never appeared"
                        ),
                    }
                });
                None
            }
        }
    } else {
        None
    };

    if let Some(port) = chain_port {
        // Let /running report the bridge this profile is parked on.
        crate::chain::note_port(profile_id, port);
    }
    Ok(LaunchOutcome { pid, cdp, chain_port })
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
    upstream_applied: Option<&str>,
    s: &settings::Settings,
    exit_geo: Option<proxy::GeoInfo>,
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
    // `exit_geo` is the single egress probe shared with the fingerprint "auto"
    // fields and the WebRTC spoof, resolved in parallel before the spawn:
    // chain exit -> bound proxy -> settings network env -> direct, falling back
    // to the cached snapshot when the live probe failed.
    let mut geo = serde_json::Map::new();
    if let Some(g) = exit_geo {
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
        geo.insert("fraud_score".into(), serde_json::json!(g.fraud_score));
        geo.insert("risk".into(), serde_json::json!(g.risk));
    }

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
            "engine_version": crate::runtime::chromium_version(),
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
  .hint { color: #6b7488; font-size: 12px; margin-top: 6px; font-style: italic; }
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
  var hasVerdict = false;
  if (g.proxy === false) { addChip(flags, "住宅 IP", "ok"); hasVerdict = true; }
  if (g.is_hosting) { addChip(flags, "机房 · Hosting", "warn"); hasVerdict = true; }
  if (g.is_vpn) { addChip(flags, "VPN", "warn"); hasVerdict = true; }
  if (g.is_tor) { addChip(flags, "TOR", "warn"); hasVerdict = true; }
  if (g.proxy === true && !g.is_hosting && !g.is_vpn && !g.is_tor) {
    addChip(flags, "代理 IP", "warn"); hasVerdict = true;
  }
  if (g.proxy_type && g.proxy_type !== "none") {
    var t = g.proxy_type;
    var name = t === "hosting" ? "IDC" : t === "vpn" ? "VPN" : t === "tor" ? "TOR" : t;
    addChip(flags, "类型: " + name, "warn"); hasVerdict = true;
  }
  if (typeof g.fraud_score === "number" && g.fraud_score >= 0) {
    addChip(flags, "欺诈分 " + g.fraud_score, g.fraud_score >= 40 ? "warn" : "ok");
    hasVerdict = true;
  }
  if (g.risk && g.risk !== "unknown") {
    addChip(flags, "风险 " + riskText(g.risk), g.risk === "low" ? "ok" : "warn");
  }
  if (!hasVerdict) {
    var hint = document.createElement("div");
    hint.className = "hint";
    hint.textContent = "当前地理源未提供 IP 类型判定 · 切换 ipwho.is 或配置 IPQualityScore 可显示 住宅/机房/VPN";
    flags.parentNode.insertBefore(hint, flags);
  }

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
  function riskText(r) {
    if (r === "low") return "低";
    if (r === "medium") return "中";
    if (r === "high") return "高";
    return r || "";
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

/// How long `/start` blocks waiting for `DevToolsActivePort` before answering
/// without CDP.
///
/// The engine normally writes the file in 1–3s. A loaded host — dozens of
/// profiles launched back-to-back, each with fingerprint injection, HAR capture
/// and disk cache — measured 30s+ before the file appeared (2026-10-27, PID
/// 65076 wrote it 24s after `/start`). The old hard-coded 60×100ms = 6s window
/// turned "slow" into "permanently broken": `/start` answered 200 with
/// `cdp: null`, nothing ever backfilled it, and every later call came back 500
/// "already running", so the batch died with no way back through the API.
const CDP_WAIT_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(60);
/// Once `/start` has already answered, keep watching this much longer in the
/// background; if the file finally shows up, backfill the tracker so `/running`
/// and `cdp_min` recover on their own.
const CDP_BACKFILL_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(180);

/// Poll `<udd>/DevToolsActivePort`; line 1 = port, line 2 = ws path.
///
/// Bails out early when the engine is no longer tracked (it crashed, or the
/// user closed the window): sitting on the full budget for a dead process would
/// only delay the next profile in a batch. Progress is logged every 10s so a
/// slow launch leaves a breadcrumb in `launcher-stderr.log` instead of a single
/// "not found within timeout" line and no clue how long it actually waited.
async fn read_devtools_endpoint(
    udd: &Path,
    profile_id: &str,
    budget: std::time::Duration,
) -> Option<process::CdpInfo> {
    let file = udd.join("DevToolsActivePort");
    let started = std::time::Instant::now();
    let mut next_alive_check = std::time::Duration::from_secs(1);
    let mut next_log = std::time::Duration::from_secs(10);
    while started.elapsed() < budget {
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
        let waited = started.elapsed();
        if waited >= next_alive_check {
            next_alive_check = waited + std::time::Duration::from_secs(1);
            if !crate::is_profile_running(profile_id) {
                eprintln!(
                    "[launcher] CDP: engine for {profile_id} is gone after {}ms; stop waiting",
                    waited.as_millis()
                );
                return None;
            }
        }
        if waited >= next_log {
            next_log = waited + std::time::Duration::from_secs(10);
            eprintln!(
                "[launcher] CDP: still waiting for DevToolsActivePort of {profile_id} ({}s)",
                waited.as_secs()
            );
        }
        tokio::time::sleep(std::time::Duration::from_millis(100)).await;
    }
    None
}

/// Everything that has to happen the moment a CDP endpoint exists: record it on
/// the tracker, replay engine init scripts, and make sure the cache / observer /
/// packet workers are attached *before* automation opens its first tab (a tab
/// that opens earlier escapes cache and statistics).
///
/// Extracted so the late-backfill path runs the exact same sequence instead of a
/// partial copy that silently loses the interception workers.
async fn wire_cdp(
    profile_id: &str,
    cdp: process::CdpInfo,
    save_data: Option<String>,
    ua_override: Option<serde_json::Value>,
) {
    eprintln!("[launcher] CDP ready for {profile_id}: {}", cdp.web_socket_debugger_url);
    // Engine launch success telemetry (C4), paired with engine_exit.
    crate::log::engine_launched(profile_id);
    Tracker::shared().set_cdp(profile_id, cdp);
    match save_data.as_deref() {
        Some(m) => {
            let _ = crate::fetch_intercept::set_save_data(profile_id, m);
        }
        None => {
            let _ = crate::fetch_intercept::set_save_data(profile_id, "off");
        }
    }
    // Push the resolved UA/UA-CH snapshot (the very JSON written to
    // fingerprint.json) into the interception worker, which replays it onto
    // every page session. The engine applies the same file on its own; this is
    // the belt to that suspender — if the engine forgets the network layer,
    // HTTP still matches.
    crate::fetch_intercept::set_ua_override(profile_id, ua_override);
    crate::fetch_intercept::maybe_spawn_worker(profile_id);
    if let Err(e) = crate::fetch_intercept::wait_worker_ready(
        profile_id,
        std::time::Duration::from_secs(5),
    )
    .await
    {
        eprintln!("[launcher] cache worker not ready for {profile_id}: {e}");
    }
    // Lightweight traffic observer (started by `set_cdp` above). Same race as
    // the cache worker: automation navigates as soon as /start returns, so wait
    // for its auto-attach or the first requests escape the statistics.
    if let Err(e) = crate::traffic_stats::wait_worker_ready(
        profile_id,
        std::time::Duration::from_secs(5),
    )
    .await
    {
        eprintln!("[launcher] traffic observer not ready for {profile_id}: {e}");
    }
    let replay_profile = profile_id.to_string();
    crate::spawn::detach(async move {
        // Protocol-level Fetch interception worker (方案B): rules live in
        // backend memory, so re-spawn on every fresh launch.
        crate::packet_capture::maybe_spawn_worker(&replay_profile);
        for _ in 0..10 {
            match crate::cdp_min::replay_init_scripts(&replay_profile).await {
                Ok(n) => {
                    if n > 0 {
                        eprintln!("[launcher] replayed {n} engine-init script(s) for {replay_profile}");
                    }
                    return;
                }
                Err(_) => tokio::time::sleep(std::time::Duration::from_millis(300)).await,
            }
        }
    });
}

/// Resolve "auto" sentinels in profile JSON from an already-resolved exit geo
/// (live → cached → country tag, computed once by `resolve_exit_geo`).
fn resolve_auto_fields(
    cfg: &mut serde_json::Map<String, serde_json::Value>,
    geo: Option<&proxy::GeoInfo>,
    warn_on_host_fallback: bool,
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
        "[launcher] resolving auto fields (tz={} lang={} geo={})",
        want_tz_auto, want_lang_auto, want_geo_auto,
    );

    // Geo was resolved in parallel before the launch (live → cached → country
    // tag); here we only turn it into concrete tz/locale/lat/lng.
    let source = if geo.is_some() { "shared-exit-geo" } else { "host" };
    let host_warn = || {
        if warn_on_host_fallback {
            eprintln!(
                "[launcher] WARNING: proxy is bound but every geo source failed; \
                 using the LAUNCHER HOST's TZ/locale.  This will leak your real \
                 timezone — re-test the proxy or set the timezone manually."
            );
        }
    };

    // ---- concrete tz/locale/lat/lng ----
    let (resolved_tz, resolved_locale, resolved_lat, resolved_lng) = match geo {
        Some(g) => {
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

/// Resolve the exit IP/geo the window will egress through — ONE HTTP probe
/// shared by the WebRTC spoof, the fingerprint "auto" fields and the startup
/// dashboard (previously three stacked probes). Probe order: chain loopback hop
/// → bound proxy → settings custom/system network env → direct. On a live-probe
/// failure it falls back to the bound proxy's cached snapshot, then its country
/// tag.
async fn resolve_exit_geo(
    bound_proxy: Option<&proxy::ProxyEntry>,
    chain_port: Option<u16>,
    s: &settings::Settings,
) -> Option<proxy::GeoInfo> {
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
        cipher: String::new(),
        use_upstream: false,
        source_id: String::new(),
    });
    let custom_entry = if bound_proxy.is_none() && s.network_mode == "custom" {
        s.network_proxy.as_ref().map(|u| proxy::ProxyEntry {
            id: String::new(),
            name: String::new(),
            kind: match u.kind.as_str() {
                "http" => proxy::ProxyKind::Http,
                "https" => proxy::ProxyKind::Https,
                _ => proxy::ProxyKind::Socks5,
            },
            host: u.host.clone(),
            port: u.port,
            username: u.username.clone(),
            password: u.password.clone(),
            country: String::new(),
            notes: String::new(),
            cipher: String::new(),
            use_upstream: false,
            source_id: String::new(),
        })
    } else {
        None
    };
    let system_entry = if bound_proxy.is_none() && s.network_mode == "system" {
        settings::system_proxy()
            .filter(|raw| !raw.trim().is_empty())
            .and_then(|raw| proxy::from_system(&raw))
    } else {
        None
    };
    let entry = chain_entry
        .as_ref()
        .or(bound_proxy)
        .or(custom_entry.as_ref())
        .or(system_entry.as_ref());
    let label = entry
        .map(|e| format!("{}:{}", e.host, e.port))
        .unwrap_or_else(|| "direct".into());

    // 1) A fresh in-memory TTL hit answers instantly -- no disk, no network.
    if let Some(g) = proxy::geo_cache_hit(entry) {
        eprintln!("[launcher] exit geo via {label} (cached): {}", g.ip);
        return Some(g);
    }

    // Offline fallback sources: the bound proxy's last *usable* test snapshot,
    // then its country tag. These need no network, so a slow/blocked proxy no
    // longer stalls the whole window.
    //
    // `latest_geo_test` (not `latest_test`): the newest history entry is often a
    // failed probe with an empty country/timezone. Taking it would make the
    // launcher think a fallback exists, then give up and fall back to the host's
    // real timezone — see `resolve_auto_fields`.
    let snapshot = bound_proxy
        .and_then(|p| if p.id.is_empty() { None } else { Some(p.id.clone()) })
        .and_then(|id| proxy::latest_geo_test(&id));
    let country_tag = bound_proxy.map(|p| p.country.clone()).filter(|c| !c.is_empty());

    if snapshot.as_ref().is_some() || country_tag.is_some() {
        // 2) Give the live probe a short budget so healthy, fast proxies still
        //    show the real IP while dead/slow ones launch without the wait.
        //    On timeout the probe keeps running in the background and warms
        //    the TTL cache for the next launch.
        match tokio::time::timeout(
            std::time::Duration::from_millis(1000),
            proxy::geo_check_via_cached(entry, None),
        )
        .await
        {
            Ok(Ok(g)) => {
                eprintln!("[launcher] exit geo via {label}: {}", g.ip);
                return Some(g);
            }
            Ok(Err(e)) => {
                eprintln!("[launcher] exit geo via {label} failed ({e}); using offline fallback");
            }
            Err(_) => {
                eprintln!("[launcher] exit geo via {label} slow (>1s); warming in background");
                let entry_owned = entry.cloned();
                let label_owned = label.clone();
                tokio::spawn(async move {
                    if let Ok(g) = proxy::geo_check_via_cached(entry_owned.as_ref(), None).await {
                        eprintln!("[launcher] background exit geo via {label_owned}: {}", g.ip);
                    }
                });
            }
        }
        if let Some(geo) = snapshot.as_ref().and_then(|s| geo_from_snapshot(s)) {
            eprintln!("[launcher] exit geo via {label} (cached snapshot)");
            return Some(geo);
        }
        if let Some(cc) = country_tag {
            eprintln!("[launcher] exit geo via {label} (country tag {cc})");
            return Some(proxy::GeoInfo {
                country_code: cc,
                ..Default::default()
            });
        }
    }

    // 3) No offline fallback (direct link or untagged proxy): await the live
    //    probe -- these are fast in practice.
    match proxy::geo_check_via_cached(entry, None).await {
        Ok(g) => {
            eprintln!("[launcher] exit geo via {label}: {}", g.ip);
            Some(g)
        }
        Err(e) => {
            eprintln!("[launcher] exit geo via {label} failed: {e} -- no fallback");
            None
        }
    }
}

/// Build a `GeoInfo` from the bound proxy's last successful test snapshot
/// (None when the snapshot carries no usable location data).
fn geo_from_snapshot(snap: &proxy::TestSnapshot) -> Option<proxy::GeoInfo> {
    if snap.country_code.is_empty() && snap.timezone.is_empty() {
        return None;
    }
    Some(proxy::GeoInfo {
        ip: snap.ip.clone(),
        country: snap.country.clone(),
        country_code: snap.country_code.clone(),
        region: snap.region.clone(),
        city: snap.city.clone(),
        isp: snap.isp.clone(),
        timezone: snap.timezone.clone(),
        latitude: snap.latitude,
        longitude: snap.longitude,
        provider: snap.provider.clone(),
        proxy_type: snap.proxy_type.clone(),
        is_vpn: snap.is_vpn,
        is_tor: snap.is_tor,
        is_hosting: snap.is_hosting,
        fraud_score: snap.fraud_score,
        risk: snap.risk.clone(),
        ..Default::default()
    })
}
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
