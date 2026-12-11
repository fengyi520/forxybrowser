// forxybrowser — Tauri backend.
#![recursion_limit = "512"]
// `cargo check --all-targets` 会把 lib 当成 test 二进制再编一遍（`[lib] test = false`
// 只挡运行、不挡类型检查）。该 target 在本仓库的 Windows 上永远跑不起来（comctl32 v5
// 缺 TaskDialogIndirect），而 test 模式下 `pub` 不再算可达 → 会刷出 ~460 条 "never used"。
// 只静音 dead_code：unused_imports / unused_variables 这类真问题仍然会报。
#![cfg_attr(test, allow(dead_code))]

mod profile_icon;
mod api_keys;
/// pub：集成测试（tests/backup_stores.rs）跑全量备份/恢复的跨机迁移，因为
/// 该模块自带的单元测试在 Windows 上挂不上（见 Cargo.toml `[lib] test = false`）。
pub mod backup;
mod api;
mod bookmarks;
mod chain;
pub mod ss;
/// Minimal browser-level CDP client with a per-profile connection pool.
/// `pub` so the integration tests can drive it against a loopback CDP server
/// (`set_cdp_endpoint_for_test`) — `#[cfg(test)]` items are invisible there.
pub mod cdp_min;
/// 可复用的 CDP 连接层（长连接 + 可从任意处调用的句柄）。
pub mod cdp_conn;
mod captcha;
/// Local checkbox-style captcha helper (shadow-DOM/iframe geometry + template
/// matching + trusted CDP clicks). Clean-room, no third-party template bytes.
pub mod captcha_local;
pub mod coherence;
mod cookie_formats;
/// pub：集成测试（tests/packet_cookies.rs）要构造 `Cookie` 验证「按抓包域名
/// 导 Cookie」的域名匹配规则，直接对着真实的 `Cookie` 结构测才有意义。
pub mod cookies;
/// pub：集成测试（tests/new_tab_live.rs）要在真机上跑一遍完整的指纹采集脚本
/// （`detect::run`）—— 指纹检测页转不转圈，取决于它能否及时带着结果回来。
pub mod detect;
mod extensions;
pub mod fetch_intercept;
pub mod packet_capture;
/// 按抓包范围导出 Cookie：抓包记录决定域名，环境的 Cookies 库给值。
pub mod packet_cookies;
pub mod packet_decode;
pub mod packet_compare;
pub mod packet_diff;
pub mod packet_findings;
pub mod packet_views;
/// P0 数据面：抓包记录的主存储与索引。`packet_capture` 通过它持有记录，
/// 并 re-export `PacketRecord` / `PacketSummary` / `PacketQuery` 以保持
/// 既有的 `crate::packet_capture::*` 引用路径不变。
pub mod packet_store;
/// 独立、只记录 URL/缓存状态/响应字节的轻量流量观察器；与抓包记录生命周期分离。
pub mod traffic_stats;
pub mod test_case;
/// pub：集成测试（tests/coherence.rs）覆盖脱敏与非图片内容的摘要口径；
/// lib 单测在 Windows 上挂不上（`[lib] test = false`），约定走 tests/。
pub mod packet_ai;
/// pub：集成测试（tests/）要覆盖模板保存 / 导出 cURL 与 Python / 从抓包记录建模板。
pub mod packet_replay;
mod fingerprints;
/// pub：集成测试（tests/traffic_stats_live.rs）要让**应用自己的启动路径**起一个
/// 临时窗口来验证轻量流量观察者会自动跟上它 —— 直接调 `launch_profile_opts`，
/// 而不是另写一条假的启动流程，否则测的不是真东西。
pub mod launch;
mod log;
mod mcp_setup;
mod migrate;
mod openai_api;
mod process;
pub mod profile;
mod profile_pack;
pub mod proxy;
mod robot;
mod scripts;
mod runtime;
/// pub：集成测试要验 `TaskAction` 的线格式（REST / MCP 直接把这串 JSON 交给
/// `TaskInput`，前端的 `kind` 判别式必须与 Rust 侧一致）。
pub mod scheduler;
/// pub：集成测试（tests/agent_sessions.rs）用真实会话文件跑增删改查，
/// 因为该模块没有单元测试入口（见 Cargo.toml `[lib] test = false`）。
pub mod sessions;
/// pub：集成测试（tests/settings_language.rs）用临时配置根验证 UI 语言的
/// 一次性迁移；lib 单测挂不上（`[lib] test = false`），约定走 tests/。
pub mod settings;
/// pub：集成测试（tests/update_route.rs）验证更新流量走系统代理还是直连的
/// 判定；lib 单测挂不上（`[lib] test = false`），约定走 tests/。
pub mod update_route;
mod spawn;
mod accounts;
mod sms;
mod agent_script;
mod agent_tools;
mod agent_docs;
mod alerts;
/// pub：集成测试（tests/coherence.rs）直接覆盖内容块清洗、压缩视图与会话落盘
/// 的纯函数；lib 单测在 Windows 上挂不上（`[lib] test = false`），约定走 tests/。
pub mod agent_media;
mod fingerprint_templates;
mod projects;
mod project_health;
/// pub：集成测试（tests/coherence.rs）直接覆盖落盘判定（字体扩展名兜底）、
/// 白名单读写与诊断缓冲；lib 单测在 Windows 上挂不上（`[lib] test = false`），
/// 约定走 tests/。
pub mod public_cache;
/// pub：集成测试（tests/coherence.rs）直接覆盖命中统计的落盘/合并逻辑；
/// lib 单测在 Windows 上挂不上（`[lib] test = false`），约定走 tests/。
pub mod http_cache_stats;
mod ui_replay;
pub mod proxy_pool;
/// Proxy subscriptions + the durable health verdict behind pool rotation.
/// pub so integration tests can drive the reconciler without a network.
pub mod proxy_sub;
pub mod proxy_health;
/// Mailbox pool + the minimal IMAP client behind it (邮箱池). pub for the
/// integration tests that cover code extraction and allocation.
pub mod mail;
pub mod mail_imap;
/// RPA workflow graph + its executor (工作流编排). pub so the integration
/// tests can drive the walker without going through a Tauri command.
pub mod workflow;
pub mod workflow_exec;
mod store;
/// 供集成测试临时重指 data_root（store 模块私有，见 tests/coherence.rs）。
#[doc(hidden)]
pub use store::set_data_root;
/// Test-only override of the config root (where net-rules.json lives).
pub use store::set_config_root_for_test;
mod sync_bus;
/// pub：真机集成测试要组一个同步组、验证镜像标签页从主文档起就在抓包范围内。
pub mod sync_tabs;
mod trash;
mod vault;
mod webhook;

use serde_json::{json, Value};

/// App handle set in `run()` setup; lets the axum API reach a webview window.
static APP_HANDLE: std::sync::OnceLock<tauri::AppHandle> = std::sync::OnceLock::new();

pub fn app_handle() -> Option<&'static tauri::AppHandle> {
    APP_HANDLE.get()
}

/// 尽早初始化可观测性日志（stderr 重定向 + panic hook）。必须在任何
/// eprintln!/Tauri 启动之前调用（bin "main" 的第一行）。
pub fn init_logging() {
    crate::log::init();
}

/// Launcher's own webview window (for monitor queries); None when headless.
pub fn main_window() -> Option<tauri::WebviewWindow> {
    use tauri::Manager;
    let app = APP_HANDLE.get()?;
    app.get_webview_window("main")
        .or_else(|| app.webview_windows().into_values().next())
}

/// Tell any open UI window that the on-disk store changed out-of-band — i.e. a
/// profile/proxy created or removed through the automation API or MCP, which
/// writes straight to disk without the React state ever knowing.  The view
/// listens for `store-changed` and reloads, so the new items appear without an
/// app restart.  `kind` ("profiles" | "proxies") is informational; the UI
/// reloads both lists regardless.  No-op when headless (no window).
pub fn notify_store_changed(kind: &str) {
    use tauri::Emitter;
    if let Some(w) = main_window() {
        let _ = w.emit("store-changed", kind);
    }
}

// ---- MCP server download ----

/// Download MCP server source into `<dir>/mcp`; user manages registration.
#[tauri::command]
async fn mcp_download(dir: String) -> Result<String, String> {
    mcp_setup::download_mcp(std::path::Path::new(&dir))
        .await
        .map(|p| p.display().to_string())
        .map_err(|e| e.to_string())
}



/// Install the MCP server the app ships with, and hand back a ready-to-paste
/// client config. No network involved: the server comes from the installer's
/// own resources, and the config already carries this install's API URL and
/// Bearer token, so there is nothing left to fill in by hand.
#[tauri::command]
fn mcp_install(app: tauri::AppHandle) -> Result<Value, String> {
    let dir = store::config_root().map_err(|e| e.to_string())?;
    let path = mcp_setup::install_builtin(&app, &dir).map_err(|e| e.to_string())?;
    let s = settings::ensure_secret().map_err(|e| e.to_string())?;
    let token = api::long_lived_token(&s.api_secret, s.api_token_ttl)?;

    // MCP clients want a plain path; a Windows one arrives with backslashes.
    let entry = path.join("index.js").display().to_string().replace('\\', "/");
    let config = serde_json::json!({
        "mcpServers": {
            "forxybrowser": {
                "command": "node",
                "args": [entry],
                "env": {
                    "FORXY_API": format!("http://127.0.0.1:{}", s.api_port),
                    "FORXY_TOKEN": token,
                }
            }
        }
    });

    Ok(serde_json::json!({
        "path": path.display().to_string(),
        "config": serde_json::to_string_pretty(&config).unwrap_or_default(),
    }))
}

// ---- Profiles ----

#[tauri::command]
fn profile_list() -> Result<Vec<profile::ProfileMeta>, String> {
    profile::list_all().map_err(|e| e.to_string())
}

#[tauri::command]
fn profile_get(id: String) -> Result<Value, String> {
    let mut stored = profile::load_raw(&id).map_err(|e| e.to_string())?;
    // Backfill gpu_preset_id for legacy profiles by matching webgl.renderer.
    if stored.meta.gpu_preset_id.is_none() {
        if let Some(gid) = infer_gpu_preset_id(&stored.config) {
            stored.meta.gpu_preset_id = Some(gid);
            let _ = profile::save_raw(&mut stored);
        }
    }
    serde_json::to_value(stored).map_err(|e| e.to_string())
}

/// Recover library fingerprint id by matching webgl.renderer (+ screen if ambiguous).
fn infer_gpu_preset_id(config: &serde_json::Map<String, Value>) -> Option<String> {
    let renderer = config.get("webgl")?.get("renderer")?.as_str()?;
    let scr = config.get("screen");
    let sw = scr.and_then(|s| s.get("width")).and_then(|v| v.as_i64());
    let sh = scr.and_then(|s| s.get("height")).and_then(|v| v.as_i64());

    let entries = fingerprints::list_all().ok()?;
    let mut renderer_match: Option<String> = None;
    for e in &entries {
        let er = e
            .payload
            .get("webgl")
            .and_then(|w| w.get("renderer"))
            .and_then(|v| v.as_str());
        if er != Some(renderer) {
            continue;
        }
        let es = e.payload.get("screen");
        let ew = es.and_then(|s| s.get("width")).and_then(|v| v.as_i64());
        let eh = es.and_then(|s| s.get("height")).and_then(|v| v.as_i64());
        if sw.is_some() && ew == sw && eh == sh {
            return Some(e.id.clone());
        }
        renderer_match.get_or_insert_with(|| e.id.clone());
    }
    renderer_match
}

// ---- Realistic Sec-CH-UA-Platform-Version pools (spread per profile) ----

// macOS Sonoma 14.x, Sequoia 15.x, Tahoe 26.x.
const MACOS_PLATFORM_VERSIONS: &[&str] = &[
    "14.6.1", "14.7", "14.7.1", "14.7.2",
    "15.4", "15.4.1", "15.5", "15.6", "15.6.1", "15.7",
    "26.0", "26.0.1", "26.1",
];

// Win 10 21H1+ ("10.0.0"), Win 11 21H2..25H2 ("13"–"17"); weighted to 22H2/23H2/24H2.
const WINDOWS_PLATFORM_VERSIONS: &[&str] = &[
    "10.0.0",
    "13.0.0",
    "14.0.0", "14.0.0", "14.0.0",
    "15.0.0", "15.0.0", "15.0.0", "15.0.0",
    "16.0.0", "16.0.0", "16.0.0",
    "17.0.0",
];

// LTS kernels + current mainline.
const LINUX_PLATFORM_VERSIONS: &[&str] = &[
    "5.15.0", "6.1.0", "6.5.0",
    "6.6.0", "6.8.0", "6.10.0", "6.11.0", "6.12.0",
    "6.14.0", "6.15.0", "6.16.0",
];

// Mobile: Android reports the real Sec-CH-UA-Platform-Version ("14.0.0"),
// iOS Safari reports e.g. "17.0.0" — weighted to current releases.
const ANDROID_PLATFORM_VERSIONS: &[&str] = &[
    "12.0.0", "13.0.0",
    "14.0.0", "14.0.0", "14.0.0",
    "15.0.0",
];
const IOS_PLATFORM_VERSIONS: &[&str] = &[
    "16.0.0", "16.4.0",
    "17.0.0", "17.4.0", "17.5.0",
    "18.0.0",
];

/// Write a random platform_version into navigator + client_hints; unknown platforms left alone.
pub(crate) fn randomize_platform_version(payload: &mut serde_json::Map<String, Value>) {
    let platform = payload
        .get("navigator")
        .and_then(|n| n.get("platform"))
        .and_then(|v| v.as_str())
        .unwrap_or("");
    let pool: &[&str] = match platform {
        "macOS"   => MACOS_PLATFORM_VERSIONS,
        "Windows" => WINDOWS_PLATFORM_VERSIONS,
        "Linux"   => LINUX_PLATFORM_VERSIONS,
        "Android" => ANDROID_PLATFORM_VERSIONS,
        "iOS"     => IOS_PLATFORM_VERSIONS,
        _         => return,
    };
    let pick_idx = (uuid::Uuid::new_v4().as_bytes()[0] as usize) % pool.len();
    let version = pool[pick_idx].to_string();

    if let Some(nav) = payload.get_mut("navigator").and_then(|v| v.as_object_mut()) {
        nav.insert("platform_version".into(), Value::String(version.clone()));
    }
    if let Some(ch) = payload.get_mut("client_hints").and_then(|v| v.as_object_mut()) {
        ch.insert("platform_version".into(), Value::String(version));
    }
}

/// Realistic (hardware_concurrency, deviceMemory) combos per Mac model id.
fn mac_hw_configs(model: &str) -> Option<&'static [(u32, u32)]> {
    Some(match model {
        "mac-m1-air13" | "mac-m1-mbp13" | "mac-m1-imac24" => &[(8, 8), (8, 16)],
        "mac-m1-pro-mbp14" | "mac-m1-pro-mbp16" => &[(8, 16), (10, 16), (10, 32)],
        "mac-m1-max-mbp14" | "mac-m1-max-mbp16" => &[(10, 32)],
        "mac-m2-air13" | "mac-m2-air15" | "mac-m2-mbp13" => &[(8, 8), (8, 16)],
        "mac-m2-pro-mbp14" | "mac-m2-pro-mbp16" => &[(10, 16), (12, 16), (12, 32)],
        "mac-m2-max-mbp14" | "mac-m2-max-mbp16" => &[(12, 32)],
        "mac-m3-air13" | "mac-m3-air15" | "mac-m3-mbp14" | "mac-m3-imac24" => {
            &[(8, 8), (8, 16)]
        }
        "mac-m3-pro-mbp14" | "mac-m3-pro-mbp16" => &[(11, 16), (12, 16), (12, 32)],
        "mac-m3-max-mbp14" | "mac-m3-max-mbp16" => &[(14, 32), (16, 32)],
        "mac-m4-air13" | "mac-m4-air15" | "mac-m4-mbp14" | "mac-m4-imac24" => {
            &[(10, 16), (10, 32)]
        }
        "mac-m4-pro-mbp14" | "mac-m4-pro-mbp16" => &[(12, 16), (14, 16), (14, 32)],
        "mac-m4-max-mbp14" | "mac-m4-max-mbp16" => &[(14, 32), (16, 32)],
        "mac-m5-mbp14" => &[(10, 16), (10, 32)],
        _ => return None,
    })
}

/// Host logical CPU count (counts SMT threads); fallback 8.
fn host_logical_cores() -> u32 {
    std::thread::available_parallelism()
        .map(|n| n.get() as u32)
        .unwrap_or(8)
}

/// Host physical RAM in GiB, best-effort per OS.
fn host_ram_gb() -> Option<u32> {
    #[cfg(target_os = "macos")]
    {
        let out = std::process::Command::new("sysctl")
            .args(["-n", "hw.memsize"])
            .output()
            .ok()?;
        let bytes: u64 = String::from_utf8_lossy(&out.stdout).trim().parse().ok()?;
        return Some((bytes / (1024 * 1024 * 1024)) as u32);
    }
    #[cfg(target_os = "linux")]
    {
        let s = std::fs::read_to_string("/proc/meminfo").ok()?;
        let kb: u64 = s
            .lines()
            .find(|l| l.starts_with("MemTotal:"))?
            .split_whitespace()
            .nth(1)?
            .parse()
            .ok()?;
        return Some((kb / (1024 * 1024)) as u32);
    }
    #[cfg(target_os = "windows")]
    {
        // GlobalMemoryStatusEx instead of `wmic`: wmic is deprecated and
        // removed on Windows 11 24H2+, which silently degraded every
        // deviceMemory to the 16 GB fallback. windows-sys is already a
        // dependency (vault.rs DPAPI).
        use windows_sys::Win32::System::SystemInformation::{GlobalMemoryStatusEx, MEMORYSTATUSEX};
        unsafe {
            let mut status = MEMORYSTATUSEX {
                dwLength: std::mem::size_of::<MEMORYSTATUSEX>() as u32,
                dwMemoryLoad: 0,
                ullTotalPhys: 0,
                ullAvailPhys: 0,
                ullTotalPageFile: 0,
                ullAvailPageFile: 0,
                ullTotalVirtual: 0,
                ullAvailVirtual: 0,
                ullAvailExtendedVirtual: 0,
            };
            if GlobalMemoryStatusEx(&mut status) != 0 && status.ullTotalPhys > 0 {
                return Some((status.ullTotalPhys / (1024 * 1024 * 1024)) as u32);
            }
        }
        return None;
    }
    #[allow(unreachable_code)]
    None
}

/// Physical RAM rounded to Chrome's {8,16,32} deviceMemory bucket; unknown → 16.
fn host_ram_bucket_gb() -> u32 {
    match host_ram_gb() {
        Some(gb) if gb >= 32 => 32,
        Some(gb) if gb >= 16 => 16,
        Some(_) => 8,
        None => 16,
    }
}

/// Pick (hardware_concurrency, device_memory): Mac → curated table, Win/Linux → host-bracketed.
pub(crate) fn randomize_hardware(payload: &mut serde_json::Map<String, Value>) {
    let model = payload
        .get("_meta")
        .and_then(|m| m.get("gpu_preset_id"))
        .and_then(|v| v.as_str())
        .unwrap_or("");
    let platform = payload
        .get("navigator")
        .and_then(|n| n.get("platform"))
        .and_then(|v| v.as_str())
        .unwrap_or("");
    let pick8 = || uuid::Uuid::new_v4().as_bytes()[0] as usize;

    // Mobile devices keep phone-class hardware: never resolve through the
    // desktop model table or the host PC's cores/RAM.
    if platform == "Android" || platform == "iOS" {
        let cores = if platform == "Android" {
            [4u32, 6, 8][pick8() % 3]
        } else {
            [4u32, 5, 6][pick8() % 3]
        };
        let mem = [4u32, 8][pick8() % 2];
        if let Some(nav) = payload.get_mut("navigator").and_then(|v| v.as_object_mut()) {
            nav.insert("hardware_concurrency".into(), Value::from(cores));
            nav.insert(
                "device_memory".into(),
                Value::from(chrome_device_memory(mem)),
            );
        }
        return;
    }

    let (cores, mem): (u32, u32) = if let Some(pool) = mac_hw_configs(model) {
        pool[pick8() % pool.len()]
    } else if platform == "Windows" || platform == "Linux" {
        let c = host_logical_cores();
        // Real x86 logical-core counts (SMT + Intel hybrid); bracket host within [C-4, C+2].
        const X86_CORES: [u32; 9] = [4, 6, 8, 12, 16, 20, 24, 28, 32];
        let lo = c.saturating_sub(4);
        let hi = c + 2;
        let cand: Vec<u32> = X86_CORES
            .into_iter()
            .filter(|&n| n >= lo && n <= hi)
            .collect();
        let cores = if cand.is_empty() {
            X86_CORES
                .into_iter()
                .min_by_key(|&n| (n as i64 - c as i64).abs())
                .unwrap()
        } else {
            cand[pick8() % cand.len()]
        };
        // deviceMemory: Chrome reports the real RAM rounded UP to the nearest
        // power of two, hard-capped at 8 — so 8/16/32 GB machines all report 8.
        // The profile has to mirror that view: claiming 16 or 32 is a value
        // stock Chrome can never produce, i.e. an instant "tampered" flag.
        let mem = host_ram_bucket_gb();
        (cores, mem)
    } else {
        return;
    };

    if let Some(nav) = payload.get_mut("navigator").and_then(|v| v.as_object_mut()) {
        nav.insert("hardware_concurrency".into(), Value::from(cores));
        nav.insert(
            "device_memory".into(),
            Value::from(chrome_device_memory(mem)),
        );
    }
}

/// Chrome quantises `navigator.deviceMemory`: the real RAM is rounded UP to the
/// nearest power of two and hard-capped at 8 GiB. Stock Chrome can therefore
/// only ever report 0.25 / 0.5 / 1 / 2 / 4 / 8 — a profile claiming 16 or 32 is
/// a value the browser never produces, i.e. an instant "tampered" signal.
fn chrome_device_memory(gb: u32) -> u32 {
    let mut v = 1u32;
    while v < gb && v < 8 {
        v *= 2;
    }
    v.min(8)
}

/// True when the config emulates a phone/tablet: client_hints.mobile, a
/// mobile navigator.platform, or physical touch points > 0.
fn payload_is_mobile(payload: &serde_json::Map<String, Value>) -> bool {
    if payload
        .get("client_hints")
        .and_then(|c| c.get("mobile"))
        .and_then(|v| v.as_bool())
        == Some(true)
    {
        return true;
    }
    if let Some(plat) = payload
        .get("navigator")
        .and_then(|n| n.get("platform"))
        .and_then(|v| v.as_str())
    {
        if plat.eq_ignore_ascii_case("android") || plat.eq_ignore_ascii_case("ios") {
            return true;
        }
    }
    payload
        .get("navigator")
        .and_then(|n| n.get("max_touch_points"))
        .and_then(|v| v.as_i64())
        .unwrap_or(0)
        > 0
}

/// Clamp profile.screen to the real display when it's smaller than the FP claim.
/// On Win/Linux always use the real display (presets rarely match user monitors).
fn clamp_screen_to_real_display(
    window: &tauri::WebviewWindow,
    payload: &mut serde_json::Map<String, Value>,
) {
    // Mobile profiles keep their phone-sized viewport; clamping to the host
    // monitor would turn a 390x844 phone into a desktop panel.
    if payload_is_mobile(payload) {
        eprintln!("[launcher] display: mobile fingerprint — screen clamp skipped");
        return;
    }
    let Some(monitor) = window
        .primary_monitor()
        .ok()
        .flatten()
        .or_else(|| window.current_monitor().ok().flatten())
    else {
        eprintln!("[launcher] display: no monitor info — screen clamp skipped");
        return;
    };
    let scale = monitor.scale_factor();
    if scale <= 0.0 {
        eprintln!("[launcher] display: bad scale_factor {scale} — screen clamp skipped");
        return;
    }
    let phys = monitor.size();
    let real_w = (phys.width as f64 / scale).round() as i64;
    let real_h = (phys.height as f64 / scale).round() as i64;
    eprintln!(
        "[launcher] display: name={:?} physical={}x{} scale={} -> logical={}x{}",
        monitor.name(), phys.width, phys.height, scale, real_w, real_h
    );
    if real_w <= 0 || real_h <= 0 {
        return;
    }

    let Some(scr) = payload.get("screen").and_then(|v| v.as_object()) else {
        eprintln!("[launcher] display: profile has no `screen` block — clamp skipped");
        return;
    };
    let fp_w = scr.get("width").and_then(|v| v.as_i64()).unwrap_or(0);
    let fp_h = scr.get("height").and_then(|v| v.as_i64()).unwrap_or(0);
    eprintln!("[launcher] display: fingerprint screen={fp_w}x{fp_h}");
    if fp_w <= 0 || fp_h <= 0 {
        return;
    }
    // macOS keeps curated FP unless real display smaller; Win/Linux always uses real.
    if cfg!(target_os = "macos") {
        if real_w >= fp_w && real_h >= fp_h {
            eprintln!(
                "[launcher] display: real {real_w}x{real_h} >= fp {fp_w}x{fp_h} — keeping FP screen (macOS)"
            );
            return;
        }
    }

    // Preserve FP menubar/dock insets for avail_*.
    let fp_avail_w = scr.get("avail_width").and_then(|v| v.as_i64()).unwrap_or(fp_w);
    let fp_avail_h = scr.get("avail_height").and_then(|v| v.as_i64()).unwrap_or(fp_h);
    let chrome_w = (fp_w - fp_avail_w).max(0);
    let chrome_h = (fp_h - fp_avail_h).max(0);
    let avail_w = (real_w - chrome_w).max(1);
    let avail_h = (real_h - chrome_h).max(1);

    if let Some(scr_mut) = payload.get_mut("screen").and_then(|v| v.as_object_mut()) {
        scr_mut.insert("width".into(), Value::from(real_w));
        scr_mut.insert("height".into(), Value::from(real_h));
        scr_mut.insert("avail_width".into(), Value::from(avail_w));
        scr_mut.insert("avail_height".into(), Value::from(avail_h));
        scr_mut.insert("device_pixel_ratio".into(), Value::from(scale));
    }
    // Keep window inside the avail area.
    if let Some(win) = payload.get_mut("window").and_then(|v| v.as_object_mut()) {
        win.insert("outer_width".into(), Value::from(avail_w));
        win.insert("inner_width".into(), Value::from(avail_w));
        let outer_h = (avail_h - 1).max(1);
        win.insert("outer_height".into(), Value::from(outer_h));
        win.insert("inner_height".into(), Value::from((outer_h - 87).max(1)));
    }
    eprintln!(
        "[launcher] display: CLAMPED screen to real {real_w}x{real_h} \
         (avail {avail_w}x{avail_h}, dpr {scale}) — FP claimed {fp_w}x{fp_h}"
    );
}

#[tauri::command]
fn profile_save(
    window: tauri::WebviewWindow,
    payload: Value,
) -> Result<profile::ProfileMeta, String> {
    // UI saves enrich new profiles; the API persists verbatim.
    save_profile_core(Some(&window), payload, true)
}

/// Enrich a new profile in place: platform_version, hardware, screen clamp.
pub fn enrich_new_config(
    window: Option<&tauri::WebviewWindow>,
    obj: &mut serde_json::Map<String, Value>,
) {
    randomize_platform_version(obj);
    randomize_hardware(obj);
    if let Some(w) = window {
        clamp_screen_to_real_display(w, obj);
    }
}

/// Core of `profile_save` callable without Tauri context; `enrich=false` stores verbatim.
pub fn save_profile_core(
    window: Option<&tauri::WebviewWindow>,
    payload: Value,
    enrich: bool,
) -> Result<profile::ProfileMeta, String> {
    let mut payload = payload;

    let is_new = payload
        .get("_meta")
        .and_then(|m| m.get("id"))
        .and_then(|v| v.as_str())
        .map(|s| s.is_empty())
        .unwrap_or(true);
    if is_new && enrich {
        if let Some(obj) = payload.as_object_mut() {
            enrich_new_config(window, obj);
        }
    }

    let mut stored: profile::StoredProfile =
        serde_json::from_value(payload).map_err(|e| e.to_string())?;
    profile::save_raw(&mut stored).map_err(|e| e.to_string())?;
    // Hot-apply the data-saver (省流) mode to a live interception
    // worker (no-op when the profile is stopped — launch re-applies it).
    let _ = crate::fetch_intercept::set_save_data(
        &stored.meta.id,
        stored.meta.save_data.as_deref().unwrap_or("off"),
    );
    let name = stored
        .config
        .get("name")
        .and_then(|v| v.as_str())
        .unwrap_or("(unnamed)")
        .to_string();
    let notes = stored
        .config
        .get("notes")
        .and_then(|v| v.as_str())
        .unwrap_or("")
        .to_string();
    Ok(profile::ProfileMeta {
        id: stored.meta.id,
        name,
        notes,
        proxy_id: stored.meta.proxy_id,
        engine_id: stored.meta.engine_id,
        last_launched_at: stored.meta.last_launched_at,
        created_at: stored.meta.created_at,
        pinned: stored.meta.pinned,
        folder: stored.meta.folder,
        total_runtime_ms: stored.meta.total_runtime_ms,
        color: stored.meta.color,
        extensions: stored.meta.extensions,
        quick_code: stored.meta.quick_code,
        network: stored.meta.network,
        network_proxy: stored.meta.network_proxy,
        save_data: stored.meta.save_data,
        project_id: stored.meta.project_id,
    })
}

/// Into the trash for a week; only the files carrying the account are kept.
#[tauri::command]
fn profile_delete(id: String) -> Result<(), String> {
    trash::move_to_trash(&id).map(|_| ()).map_err(|e| e.to_string())
}

// ---- Trash ----

#[tauri::command]
fn trash_list() -> Result<Vec<trash::TrashEntry>, String> {
    trash::list().map_err(|e| e.to_string())
}

#[tauri::command]
fn trash_restore(id: String) -> Result<profile::ProfileMeta, String> {
    trash::restore(&id).map_err(|e| e.to_string())
}

#[tauri::command]
fn trash_purge(id: String) -> Result<(), String> {
    trash::purge(&id).map_err(|e| e.to_string())
}

/// Empties the trash for good; returns how many went.
#[tauri::command]
fn trash_empty() -> Result<usize, String> {
    let entries = trash::list().map_err(|e| e.to_string())?;
    let n = entries.len();
    for e in entries {
        trash::purge(&e.id).map_err(|e| e.to_string())?;
    }
    Ok(n)
}

// ---- Extensions ----

#[tauri::command]
fn extension_list() -> Result<Vec<extensions::ExtensionEntry>, String> {
    extensions::list().map_err(|e| e.to_string())
}

/// Returns what went in, so one bad file in a multi-select loses only itself.
#[tauri::command]
fn extension_import(paths: Vec<String>) -> Result<Vec<extensions::ExtensionEntry>, String> {
    let mut out = Vec::new();
    let mut errs = Vec::new();
    for p in &paths {
        match extensions::import(std::path::Path::new(p)) {
            Ok(e) => out.push(e),
            Err(e) => errs.push(format!("{p}: {e}")),
        }
    }
    if out.is_empty() && !errs.is_empty() {
        return Err(errs.join("; "));
    }
    Ok(out)
}

/// Import from a Web Store link, a bare extension id, or a direct .crx / .zip
/// URL — the launcher fetches the file itself.
#[tauri::command]
async fn extension_import_url(url: String) -> Result<extensions::ExtensionEntry, String> {
    extensions::import_url(&url).await.map_err(|e| format!("{e:#}"))
}

#[tauri::command]
fn extension_delete(id: String) -> Result<(), String> {
    extensions::delete(&id).map_err(|e| e.to_string())
}

// ---- Bookmarks ----

#[tauri::command]
fn bookmark_list() -> Result<Vec<bookmarks::Bookmark>, String> {
    bookmarks::list().map_err(|e| e.to_string())
}

#[tauri::command]
fn bookmark_save(entry: bookmarks::Bookmark) -> Result<bookmarks::Bookmark, String> {
    bookmarks::save(entry).map_err(|e| e.to_string())
}

#[tauri::command]
fn bookmark_delete(id: String) -> Result<(), String> {
    bookmarks::delete(&id).map_err(|e| e.to_string())
}

// ---- Data root ----

#[derive(serde::Serialize)]
struct DataRootInfo {
    path: String,
    /// False while the data still lives in the config dir.
    custom: bool,
    migrating: bool,
}

#[tauri::command]
fn data_root_get() -> Result<DataRootInfo, String> {
    let s = settings::load().map_err(|e| e.to_string())?;
    let path = store::data_root().map_err(|e| e.to_string())?;
    Ok(DataRootInfo {
        path: path.display().to_string(),
        custom: s.data_root.is_some(),
        migrating: migrate::in_progress(),
    })
}

/// Progress goes out as `data-migration` events; nothing launches until done.
#[tauri::command]
async fn data_root_migrate(app: tauri::AppHandle, path: String) -> Result<u64, String> {
    if !process::Tracker::shared().running().is_empty() {
        return Err("close every running profile first".into());
    }
    let dst = std::path::PathBuf::from(&path);
    tauri::async_runtime::spawn_blocking(move || migrate::run(&app, &dst))
        .await
        .map_err(|e| e.to_string())?
        .map_err(|e| e.to_string())
}

#[tauri::command]
fn profile_bind_proxy(profile_id: String, proxy_id: Option<String>) -> Result<(), String> {
    let mut p = profile::load_raw(&profile_id).map_err(|e| e.to_string())?;
    p.meta.proxy_id = proxy_id;
    profile::save_raw(&mut p).map_err(|e| e.to_string())
}

#[tauri::command]
fn profile_clone(id: String) -> Result<profile::ProfileMeta, String> {
    profile::clone_profile(&id).map_err(|e| e.to_string())
}

/// Import profiles verbatim under fresh ids; returns the count.
#[tauri::command]
fn profile_import(payloads: Vec<Value>) -> Result<usize, String> {
    let mut n = 0;
    for mut payload in payloads {
        if let Some(obj) = payload.as_object_mut() {
            match obj.get_mut("_meta").and_then(|m| m.as_object_mut()) {
                Some(meta) => {
                    meta.insert("id".into(), Value::String(String::new()));
                }
                None => {
                    obj.insert("_meta".into(), serde_json::json!({ "id": "" }));
                }
            }
        }
        save_profile_core(None, payload, false)?;
        n += 1;
    }
    Ok(n)
}

// ---- Clipboard (via tauri-plugin-clipboard-manager; webview navigator.clipboard throws) ----

#[tauri::command]
fn clipboard_write(app: tauri::AppHandle, text: String) -> Result<(), String> {
    use tauri_plugin_clipboard_manager::ClipboardExt;
    app.clipboard().write_text(text).map_err(|e| e.to_string())
}

#[tauri::command]
fn clipboard_read(app: tauri::AppHandle) -> Result<String, String> {
    use tauri_plugin_clipboard_manager::ClipboardExt;
    app.clipboard().read_text().map_err(|e| e.to_string())
}

#[tauri::command]
fn profile_set_pin(id: String, pinned: bool) -> Result<(), String> {
    profile::set_pin(&id, pinned).map_err(|e| e.to_string())
}

#[tauri::command]
fn profile_set_folder(id: String, folder: String) -> Result<(), String> {
    profile::set_folder(&id, &folder).map_err(|e| e.to_string())
}

/// Rename folder (retag profiles); returns count.
#[tauri::command]
fn folder_rename(old: String, new: String) -> Result<usize, String> {
    profile::rename_folder(&old, &new).map_err(|e| e.to_string())
}

/// Delete folder; `delete_profiles` true → remove, false → unfile.
#[tauri::command]
fn folder_delete(folder: String, delete_profiles: bool) -> Result<usize, String> {
    profile::delete_folder(&folder, delete_profiles).map_err(|e| e.to_string())
}

/// Host OS in fingerprint-library vocabulary (macOS/Windows/Linux).
#[tauri::command]
fn host_platform() -> String {
    match std::env::consts::OS {
        "macos" => "macOS",
        "windows" => "Windows",
        "linux" => "Linux",
        other => other,
    }
    .to_string()
}

#[tauri::command]
fn profile_create_from_template(
    window: tauri::WebviewWindow,
    template_id: String,
) -> Result<profile::ProfileMeta, String> {
    create_from_fingerprint_core(Some(&window), &template_id)
}

/// Merge library fingerprint into fresh profile map; tz/lang/geo set to "auto" sentinel.
pub fn merge_library_fingerprint(
    template_id: &str,
) -> Result<serde_json::Map<String, Value>, String> {
    let entry = fingerprints::get(template_id)
        .map_err(|e| e.to_string())?
        .ok_or_else(|| format!("unknown fingerprint id: {template_id}"))?;

    let mut merged = serde_json::Map::new();
    merged.insert(
        "_meta".into(),
        serde_json::json!({
            "id": "",
            "proxy_id": null,
            "last_launched_at": null,
            "gpu_preset_id": entry.id,
        }),
    );
    if let Some(o) = entry.payload.as_object() {
        for (k, v) in o {
            if k == "_meta" { continue; }
            merged.insert(k.clone(), v.clone());
        }
    }

    // launch-time resolver fills tz/lang/geo from the bound proxy
    merged.insert("timezone".into(), Value::String("auto".into()));
    if let Some(nav) = merged.get_mut("navigator").and_then(|v| v.as_object_mut()) {
        nav.insert("language".into(), Value::String("auto".into()));
        nav.remove("accept_language");
        nav.remove("languages");
    }
    merged.insert("geolocation".into(), serde_json::json!({ "mode": "auto" }));
    Ok(merged)
}

/// Build + persist a profile from a library fingerprint id (UI template path).
pub(crate) fn create_from_fingerprint_core(
    window: Option<&tauri::WebviewWindow>,
    template_id: &str,
) -> Result<profile::ProfileMeta, String> {
    let merged = merge_library_fingerprint(template_id)?;
    save_profile_core(window, Value::Object(merged), true)
}

/// Template payload -> a fresh profile config map (same shape the Fingerprints
/// page saves). Noise seeds are reset to the auto sentinel so every new profile
/// re-derives its own canvas/audio/WebGL noise from its fresh id.
pub(crate) fn build_profile_from_template(
    t: &fingerprint_templates::FingerprintTemplate,
    name: Option<&str>,
) -> serde_json::Map<String, Value> {
    let mut obj = t.payload.as_object().cloned().unwrap_or_default();
    obj.remove("_meta");
    obj.insert(
        "_meta".into(),
        serde_json::json!({
            "id": "",
            "proxy_id": null,
            "last_launched_at": null,
            "engine_id": null,
            "gpu_preset_id": null,
        }),
    );
    if let Some(name) = name.filter(|n| !n.trim().is_empty()) {
        obj.insert("name".into(), Value::String(name.to_string()));
    }
    // A template keeps the source profile's noise seeds; each new profile must
    // get fresh ones instead of sharing one canvas/audio/WebGL fingerprint.
    obj.remove("noise");
    ensure_default_noise(&mut obj);
    obj
}

/// Build + persist a fresh profile from a saved fingerprint template
/// (fingerprint_templates/ -- not the built-in fingerprint library).
pub(crate) fn create_from_fingerprint_template_core(
    window: Option<&tauri::WebviewWindow>,
    template_id: &str,
) -> Result<profile::ProfileMeta, String> {
    let t = fingerprint_templates::get(template_id)
        .map_err(|e| e.to_string())?
        .ok_or_else(|| format!("unknown fingerprint template id: {template_id}"))?;
    save_profile_core(window, Value::Object(build_profile_from_template(&t, None)), true)
}

/// Batch-apply a fingerprint template: mint `count` fresh profiles, each with a
/// new id (-> unique noise seeds) and an optional name prefix + running index.
pub(crate) fn create_batch_from_fingerprint_template_core(
    window: Option<&tauri::WebviewWindow>,
    template_id: &str,
    count: u32,
    name_prefix: Option<&str>,
) -> Result<Vec<profile::ProfileMeta>, String> {
    let t = fingerprint_templates::get(template_id)
        .map_err(|e| e.to_string())?
        .ok_or_else(|| format!("unknown fingerprint template id: {template_id}"))?;
    let count = count.clamp(1, 100) as usize;
    let prefix = name_prefix
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| t.label.clone());
    let mut out = Vec::with_capacity(count);
    for i in 1..=count {
        let name = if count == 1 {
            prefix.clone()
        } else {
            format!("{prefix} {i}")
        };
        let meta = save_profile_core(
            window,
            Value::Object(build_profile_from_template(&t, Some(&name))),
            true,
        )?;
        crate::notify_store_changed("profiles");
        out.push(meta);
    }
    Ok(out)
}

/// Mint `count` fresh profiles under a project. Bound template => every
/// profile starts from the project's fingerprint template; unbound => each
/// profile gets its own fresh random fingerprint. Either way every profile is
/// stamped with the project id (its `_meta` drives the shared disk cache).
/// An optional `proxy` string is parsed, stored and bound to every profile
/// (same as the REST create path).
pub(crate) fn create_in_project_core(
    window: Option<&tauri::WebviewWindow>,
    project_id: &str,
    count: u32,
    name_prefix: Option<&str>,
    proxy: Option<&str>,
) -> Result<Vec<profile::ProfileMeta>, String> {
    // Resolve (auto-create when missing) and renew the project TTL; the
    // profile is stamped below so its launches share the project cache.
    let (resolved, created) = projects::resolve(Some(project_id), None, None)
        .map_err(|e| e.to_string())?;
    if created {
        crate::notify_store_changed("projects");
    }
    let pid = resolved.ok_or_else(|| "project id required".to_string())?;
    let project = projects::get(&pid)
        .map_err(|e| e.to_string())?
        .ok_or_else(|| format!("unknown project id: {pid}"))?;
    // Optional shared proxy for the batch: parsed + stored, then bound to
    // every newly created profile (launch re-probes UDP live anyway).
    let bound_proxy_id = match proxy.map(str::trim).filter(|s| !s.is_empty()) {
        Some(pstr) => {
            let entry = crate::proxy::parse_single(pstr)
                .ok_or_else(|| format!("unparseable proxy: {pstr}"))?;
            let stored = crate::proxy::upsert_dedup(entry).map_err(|e| e.to_string())?;
            crate::notify_store_changed("proxies");
            Some(stored.id)
        }
        None => None,
    };
    let count = count.clamp(1, 100) as usize;
    let prefix = name_prefix
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| project.name.clone());
    let mut out = Vec::with_capacity(count);
    for i in 1..=count {
        let name = if count == 1 {
            prefix.clone()
        } else {
            format!("{prefix} {i}")
        };
        let mut obj = if let Some(tid) = project.fingerprint_template_id.as_deref() {
            let t = fingerprint_templates::get(tid)
                .map_err(|e| e.to_string())?
                .ok_or_else(|| format!("unknown fingerprint template id: {tid}"))?;
            build_profile_from_template(&t, Some(&name))
        } else {
            // Unbound project: a fresh random fingerprint per profile.
            let mut cfg = crate::api::build_fresh_fingerprint(None).map_err(|e| e.to_string())?;
            cfg.insert("name".into(), Value::String(name.clone()));
            cfg.insert(
                "_meta".into(),
                json!({
                    "id": "",
                    "proxy_id": null,
                    "last_launched_at": null,
                    "engine_id": null,
                    "gpu_preset_id": null,
                }),
            );
            cfg
        };
        if let Some(m) = obj.get_mut("_meta").and_then(|v| v.as_object_mut()) {
            m.insert("project_id".into(), Value::String(pid.clone()));
            if let Some(proxy_id) = bound_proxy_id.as_ref() {
                m.insert("proxy_id".into(), Value::String(proxy_id.clone()));
            }
            // Project data-saver default only when the profile doesn't carry its own.
            if let Some(sd) = project.save_data.as_ref().filter(|s| !s.trim().is_empty()) {
                if !m.contains_key("save_data") {
                    m.insert("save_data".into(), Value::String(sd.clone()));
                }
            }
        }
        let meta = save_profile_core(window, Value::Object(obj), true)?;
        crate::notify_store_changed("profiles");
        out.push(meta);
    }
    Ok(out)
}

/// Produce uniquified fingerprint config WITHOUT persisting (API get-new-fingerprint).
pub fn build_fingerprint_config(
    window: Option<&tauri::WebviewWindow>,
    template_id: &str,
) -> Result<serde_json::Map<String, Value>, String> {
    let mut merged = merge_library_fingerprint(template_id)?;
    enrich_new_config(window, &mut merged);
    ensure_default_noise(&mut merged);
    Ok(merged)
}

/// Add the UI's default noise block (every vector present, disabled, seed 0 —
/// the sentinel `save_raw` fills per-profile) when a config carries none, so
/// API/SDK profiles match UI profiles and get a unique seed instead of none.
pub fn ensure_default_noise(cfg: &mut serde_json::Map<String, Value>) {
    if cfg.contains_key("noise") {
        return;
    }
    cfg.insert(
        "noise".into(),
        serde_json::json!({
            "canvas":       { "enabled": false, "seed": 0 },
            "webgl":        { "enabled": false, "seed": 0, "intensity": 0 },
            "audio":        { "enabled": false, "seed": 0 },
            "client_rects": { "enabled": false, "seed": 0, "max_offset": 0 },
            "sensors":      { "enabled": false, "seed": 0 },
            "fonts":        { "enabled": false, "seed": 0 }
        }),
    );
}

#[derive(serde::Serialize)]
pub struct PresetEnrichPicks {
    pub hardware_concurrency: u32,
    pub device_memory: u32,
    pub platform_version: Option<String>,
}

/// Editor preview: draw a fresh hw + platform_version triple from the same tables save uses.
#[tauri::command]
fn enrich_picks_for_preset(preset_id: String) -> Result<PresetEnrichPicks, String> {
    let entry = fingerprints::get(&preset_id)
        .map_err(|e| e.to_string())?
        .ok_or_else(|| format!("unknown fingerprint id: {preset_id}"))?;
    let platform = entry
        .payload
        .get("navigator")
        .and_then(|n| n.get("platform"))
        .and_then(|v| v.as_str())
        .unwrap_or("macOS")
        .to_string();
    let mut payload = serde_json::Map::new();
    payload.insert(
        "_meta".into(),
        serde_json::json!({ "gpu_preset_id": preset_id }),
    );
    payload.insert(
        "navigator".into(),
        serde_json::json!({ "platform": platform }),
    );
    // Mirror enrich_new_config order: platform_version first, then hardware.
    randomize_platform_version(&mut payload);
    randomize_hardware(&mut payload);
    let nav = payload
        .get("navigator")
        .and_then(|v| v.as_object())
        .ok_or("internal: navigator missing after randomize")?;
    let cores = nav
        .get("hardware_concurrency")
        .and_then(|v| v.as_u64())
        .ok_or("internal: hardware_concurrency missing")? as u32;
    let mem = nav
        .get("device_memory")
        .and_then(|v| v.as_u64())
        .ok_or("internal: device_memory missing")? as u32;
    let pv = nav
        .get("platform_version")
        .and_then(|v| v.as_str())
        .map(|s| s.to_string());
    Ok(PresetEnrichPicks {
        hardware_concurrency: cores,
        device_memory: mem,
        platform_version: pv,
    })
}

/// Editor "Randomize": draw a random library fingerprint (platform-scoped when
/// given; host OS otherwise, falling back to the whole library when the OS has
/// no entries) and return a fully enriched FingerprintConfig **with** `_meta`
/// so the UI can map it into a ProfileForm via fromStored() — nothing persists.
#[tauri::command]
fn fingerprint_new(platform: Option<String>) -> Result<serde_json::Value, String> {
    let want = platform
        .as_deref()
        .map(normalize_fingerprint_platform)
        .unwrap_or_else(host_platform);
    let all = fingerprints::list_all().map_err(|e| e.to_string())?;
    if all.is_empty() {
        return Err("fingerprint library is empty".into());
    }
    let matching: Vec<fingerprints::LibraryEntry> = all
        .iter()
        .filter(|e| e.platform.eq_ignore_ascii_case(&want))
        .cloned()
        .collect();
    let pool = if matching.is_empty() { &all } else { &matching };
    let idx = (uuid::Uuid::new_v4().as_bytes()[0] as usize) % pool.len();
    let cfg = build_fingerprint_config(main_window().as_ref(), &pool[idx].id)?;
    Ok(serde_json::Value::Object(cfg))
}

/// Normalize UI/vocabulary platform names to library vocabulary.
fn normalize_fingerprint_platform(p: &str) -> String {
    match p.trim().to_lowercase().as_str() {
        "windows" | "win" => "Windows".into(),
        "linux" => "Linux".into(),
        "mac" | "macos" | "osx" | "darwin" => "macOS".into(),
        "android" => "Android".into(),
        "ios" | "iphone" | "ipad" => "iOS".into(),
        other => other.to_string(),
    }
}

// ---- Fingerprint library ----
#[tauri::command]
fn fingerprint_list() -> Result<Vec<fingerprints::LibraryEntry>, String> {
    fingerprints::list_all().map_err(|e| e.to_string())
}

#[tauri::command]
fn fingerprint_get(id: String) -> Result<Option<fingerprints::LibraryEntry>, String> {
    fingerprints::get(&id).map_err(|e| e.to_string())
}

#[tauri::command]
fn fingerprint_import(json_text: String, id_hint: Option<String>) -> Result<fingerprints::LibraryEntry, String> {
    fingerprints::import(&json_text, id_hint).map_err(|e| e.to_string())
}

#[tauri::command]
fn fingerprint_delete(id: String) -> Result<(), String> {
    fingerprints::delete(&id).map_err(|e| e.to_string())
}

/// Path to fingerprint library dir (UI "Open library folder").
#[tauri::command]
fn fingerprint_dir() -> Result<String, String> {
    store::fingerprints_dir()
        .map(|p| p.display().to_string())
        .map_err(|e| e.to_string())
}

#[tauri::command]
fn read_text_file(path: String) -> Result<String, String> {
    // The intended use is reading a file the user just picked in the native
    // dialog (cookie JSON, fingerprint import, docs import). Constrain the
    // command to text/document files and a sane size so a compromised
    // webview cannot sweep arbitrary binaries or endless logs off disk.
    const MAX_BYTES: u64 = 16 * 1024 * 1024;
    let ext_ok = std::path::Path::new(&path)
        .extension()
        .and_then(|e| e.to_str())
        .map(|e| {
            matches!(
                e.to_ascii_lowercase().as_str(),
                "json" | "txt" | "md" | "mdx" | "markdown" | "csv"
            )
        })
        .unwrap_or(false);
    if !ext_ok {
        return Err("only .json/.txt/.md/.mdx/.markdown/.csv files can be read here".into());
    }
    let meta = std::fs::metadata(&path).map_err(|e| e.to_string())?;
    if meta.len() > MAX_BYTES {
        return Err(format!("file too large (max {} MiB)", MAX_BYTES / 1024 / 1024));
    }
    std::fs::read_to_string(&path).map_err(|e| e.to_string())
}

/// 给内置 AI 助手读附件：图片返回 base64（前端再缩放后发给模型），文本返回内容。
/// 与 `read_text_file` 分开：那个只服务导入路径、白名单更窄；这里要覆盖图片与
/// 常见文本/代码文件，所以把尺寸卡死并只认扩展名白名单，避免变成任意文件读取
/// 的口子。
#[tauri::command]
fn read_agent_attachment(path: String) -> Result<Value, String> {
    const MAX_IMAGE_BYTES: u64 = 8 * 1024 * 1024;
    const MAX_TEXT_BYTES: u64 = 1024 * 1024;
    let p = std::path::PathBuf::from(&path);
    let meta = std::fs::metadata(&p).map_err(|e| e.to_string())?;
    if !meta.is_file() {
        return Err("附件必须是一个文件".into());
    }
    let name = p
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or("file")
        .to_string();
    let ext = p
        .extension()
        .and_then(|e| e.to_str())
        .unwrap_or("")
        .to_ascii_lowercase();

    let mime = match ext.as_str() {
        "png" => Some("image/png"),
        "jpg" | "jpeg" => Some("image/jpeg"),
        "webp" => Some("image/webp"),
        "gif" => Some("image/gif"),
        "bmp" => Some("image/bmp"),
        "avif" => Some("image/avif"),
        _ => None,
    };
    if let Some(mime) = mime {
        if meta.len() > MAX_IMAGE_BYTES {
            return Err(format!(
                "图片太大（{} MB，上限 {} MB）",
                meta.len() / 1024 / 1024,
                MAX_IMAGE_BYTES / 1024 / 1024
            ));
        }
        let bytes = std::fs::read(&p).map_err(|e| e.to_string())?;
        use base64::Engine as _;
        let b64 = base64::engine::general_purpose::STANDARD.encode(&bytes);
        return Ok(json!({
            "kind": "image", "mime": mime, "name": name,
            "bytes": bytes.len(), "base64": b64,
        }));
    }

    const TEXT_EXTS: &[&str] = &[
        "txt", "md", "markdown", "json", "csv", "log", "yaml", "yml", "toml", "ini", "cfg",
        "conf", "js", "mjs", "cjs", "ts", "tsx", "jsx", "py", "rb", "go", "rs", "java", "kt",
        "c", "h", "cpp", "hpp", "cs", "php", "sh", "ps1", "sql", "html", "htm", "css", "scss",
        "xml",
    ];
    if TEXT_EXTS.contains(&ext.as_str()) {
        if meta.len() > MAX_TEXT_BYTES {
            return Err(format!(
                "文本附件太大（{} KB，上限 {} KB）",
                meta.len() / 1024,
                MAX_TEXT_BYTES / 1024
            ));
        }
        let text = std::fs::read_to_string(&p)
            .or_else(|_| std::fs::read(&p).map(|b| String::from_utf8_lossy(&b).to_string()))
            .map_err(|e| e.to_string())?;
        return Ok(json!({
            "kind": "text", "mime": "text/plain", "name": name,
            "bytes": meta.len(), "text": text,
        }));
    }

    Err(format!(
        "不支持的文件类型 .{ext}（支持图片与常见文本/代码文件）"
    ))
}

// ---- Process tracker ----

#[tauri::command]
fn process_list() -> Vec<process::RunningProfile> {
    process::Tracker::shared().running()
}

#[tauri::command]
async fn process_kill(profile_id: String) -> Result<bool, String> {
    process::Tracker::shared()
        .kill(&profile_id)
        .await
        .map_err(|e| e.to_string())
}

// ---- Proxies ----

#[tauri::command]
fn proxy_list() -> Result<Vec<proxy::ProxyEntry>, String> {
    // Newest-first display order; internal paths still read raw on-disk order.
    let mut list = proxy::list().map_err(|e| e.to_string())?;
    list.reverse();
    Ok(list)
}

#[tauri::command]
fn proxy_save(entry: proxy::ProxyEntry) -> Result<proxy::ProxyEntry, String> {
    proxy::upsert(entry).map_err(|e| e.to_string())
}

#[tauri::command]
fn proxy_delete(id: String) -> Result<(), String> {
    proxy::delete(&id).map_err(|e| e.to_string())
}

#[tauri::command]
async fn proxy_check(entry: proxy::ProxyEntry) -> Result<u128, String> {
    proxy::probe(&entry).await.map_err(|e| e.to_string())
}

#[tauri::command]
async fn proxy_check_udp(entry: proxy::ProxyEntry) -> Result<u128, String> {
    proxy::probe_udp(&entry).await.map_err(|e| e.to_string())
}

#[tauri::command]
async fn proxy_geo(entry: proxy::ProxyEntry, provider: Option<String>) -> Result<proxy::GeoInfo, String> {
    proxy::geo_check(&entry, provider).await.map_err(|e| e.to_string())
}

#[tauri::command]
async fn proxy_full_test(entry: proxy::ProxyEntry) -> Result<proxy::TestSnapshot, String> {
    proxy::full_test(&entry).await.map_err(|e| e.to_string())
}

#[tauri::command]
async fn proxy_full_test_chain(
    entry: proxy::ProxyEntry,
    upstream: settings::UpstreamProxy,
) -> Result<proxy::TestSnapshot, String> {
    proxy::full_test_chain(&entry, &upstream)
        .await
        .map_err(|e| e.to_string())
}
/// Link-layer chain diagnostic for one proxy: hop1 (Settings network env ->
/// this proxy), hop2 (this proxy -> example.com) and the full chain with exit
/// geo, run through a temporary loopback forwarder. Mirrors
/// `POST /proxies/:id/test/chain` on the local HTTP API.
#[tauri::command]
async fn proxy_chain_test(
    entry: proxy::ProxyEntry,
) -> Result<chain::ChainTestOutcome, String> {
    if !entry.use_upstream {
        return Err(
            "this proxy has 'use network environment as upstream' off; a chained launch would not apply"
                .into(),
        );
    }
    let Some(upstream) = api::resolve_current_upstream().map_err(|e| e.to_string())? else {
        return Err(
            "no upstream network environment configured (Settings -> Network); set it to System or Custom to test a chain"
                .into(),
        );
    };
    Ok(chain::test(&upstream, &entry).await)
}

#[tauri::command]
fn proxy_history(id: String) -> Result<Vec<proxy::TestSnapshot>, String> {
    proxy::history(&id).map_err(|e| e.to_string())
}

#[tauri::command]
fn proxy_last_test(id: String) -> Option<proxy::TestSnapshot> {
    proxy::latest_test(&id)
}

#[tauri::command]
fn proxy_bulk_import(text: String, kind: String) -> Result<usize, String> {
    let default_kind = match kind.as_str() {
        "http" => proxy::ProxyKind::Http,
        "https" => proxy::ProxyKind::Https,
        _ => proxy::ProxyKind::Socks5,
    };
    let parsed = proxy::parse_bulk(&text, default_kind);
    proxy::bulk_save(parsed).map_err(|e| e.to_string())
}

/// Parse bulk-import text without saving (preview list with per-row test).
#[tauri::command]
fn proxy_bulk_parse(text: String, kind: String) -> Vec<proxy::ProxyEntry> {
    let default_kind = match kind.as_str() {
        "http" => proxy::ProxyKind::Http,
        "https" => proxy::ProxyKind::Https,
        _ => proxy::ProxyKind::Socks5,
    };
    proxy::parse_bulk(&text, default_kind)
}


/// AI-assisted recognition: free-form paste → structured proxy entries, using
/// the AI gateway configured in Settings → AI Gateway.
#[tauri::command]
async fn proxy_ai_parse(text: String) -> Result<Vec<proxy::ProxyEntry>, String> {
    proxy::ai_parse(&text).await
}
/// Persist pre-tested proxies (bulk dialog).
#[tauri::command]
fn proxy_bulk_save(entries: Vec<proxy::ProxyEntry>) -> Result<usize, String> {
    proxy::bulk_save(entries).map_err(|e| e.to_string())
}

// ---- Launcher ----

/// Launch one profile exactly like the UI Launch button: CDP on, bound
/// account cookies re-injected, cookies robot auto-start. Shared by the
/// single-launch command and the throttled batch launch below.
async fn launch_one_ui(profile_id: &str, headless: bool) -> Result<u32, String> {
    if migrate::in_progress() {
        return Err("profiles are being moved — try again when that finishes".into());
    }
    let b = bus().await?;
    let outcome = launch::launch_profile_synced(profile_id, true, headless, None, b.port, &b.token)
        .await
        .map_err(|e| e.to_string())?;

    // Re-inject the bound account cookies right after the browser is up, so
    // session cookies (which Chromium drops on exit) come back too.
    if let Ok(list) = cookies::account_list(profile_id) {
        if !list.is_empty() {
            let _ = cdp_min::network_set_cookies(profile_id, &list).await;
        }
    }

    // Cookies robot: auto-run under this window when enabled in settings.
    if let Ok(cfg) = robot::load(profile_id) {
        if cfg.enabled {
            let _ = robot::start(profile_id);
        }
    }
    Ok(outcome.pid)
}

#[tauri::command]
async fn launch(profile_id: String, headless: Option<bool>) -> Result<u32, String> {
    launch_one_ui(&profile_id, headless.unwrap_or(false)).await
}

/// Batch-launch several profiles the way the UI Launch button does, but
/// throttled: at most `concurrency` launches in flight (1..=8, default 2),
/// stagger per-slot starts by `stagger_ms` (default 800), and retry each
/// failed profile up to `retries` extra times (default 1 -> up to 2 tries).
/// One failure never aborts the rest. Mirrors the HTTP API's
/// `/profiles/batch/start` with the UI's cookie/robot behaviour on top.
#[tauri::command]
async fn batch_launch(
    profile_ids: Vec<String>,
    headless: Option<bool>,
    concurrency: Option<usize>,
    stagger_ms: Option<u64>,
    retries: Option<u32>,
) -> Result<Value, String> {
    let headless = headless.unwrap_or(false);
    let concurrency = concurrency.unwrap_or(2).clamp(1, 8);
    let stagger_ms = stagger_ms.unwrap_or(800);
    let retries = retries.unwrap_or(1).min(5);

    // Dedupe while keeping the caller's order.
    let mut seen = std::collections::HashSet::new();
    let ids: Vec<String> = profile_ids
        .into_iter()
        .filter(|id| seen.insert(id.clone()))
        .collect();

    let sem = std::sync::Arc::new(tokio::sync::Semaphore::new(concurrency));
    let mut handles = Vec::new();
    for (idx, id) in ids.into_iter().enumerate() {
        let permit = match sem.clone().acquire_owned().await {
            Ok(p) => p,
            Err(_) => break,
        };
        let slot = idx % concurrency;
        handles.push(tokio::spawn(async move {
            let _permit = permit;
            if stagger_ms > 0 && slot > 0 {
                tokio::time::sleep(std::time::Duration::from_millis(slot as u64 * stagger_ms)).await;
            }
            let mut last_err: Option<String> = None;
            for attempt in 0..=retries {
                match launch_one_ui(&id, headless).await {
                    Ok(pid) => return (id.clone(), Ok(pid), attempt),
                    Err(e) => {
                        last_err = Some(e.to_string());
                        if attempt < retries {
                            tokio::time::sleep(std::time::Duration::from_millis(stagger_ms)).await;
                        }
                    }
                }
            }
            (id.clone(), Err(last_err.unwrap_or_default()), retries)
        }));
    }
    let mut started = Vec::new();
    let mut failed = Vec::new();
    for h in handles {
        if let Ok((id, res, attempt)) = h.await {
            match res {
                Ok(pid) => started.push(serde_json::json!({
                    "profile_id": id,
                    "pid": pid,
                    "headless": headless,
                    "attempts": attempt + 1,
                })),
                Err(e) => failed.push(serde_json::json!({
                    "profile_id": id,
                    "error": e,
                    "attempts": retries + 1,
                })),
            }
        }
    }
    crate::notify_store_changed("profiles");
    Ok(serde_json::json!({
        "started": started,
        "failed": failed,
        "started_count": started.len(),
        "failed_count": failed.len(),
        "requested_count": started.len() + failed.len(),
        "concurrency": concurrency,
        "stagger_ms": stagger_ms,
        "retries": retries,
    }))
}

/// Stop several profiles in one request. Profiles that were not running are
/// reported under `not_running` rather than an error.
#[tauri::command]
async fn batch_stop(profile_ids: Vec<String>) -> Result<Value, String> {
    let tracker = crate::process::Tracker::shared();
    let mut stopped = Vec::new();
    let mut not_running = Vec::new();
    for id in profile_ids {
        match tracker.kill(&id).await {
            Ok(true) => stopped.push(serde_json::json!({ "profile_id": id, "stopped": true })),
            Ok(false) => not_running.push(serde_json::json!({ "profile_id": id, "stopped": false })),
            Err(e) => stopped.push(serde_json::json!({ "profile_id": id, "stopped": false, "error": e.to_string() })),
        }
    }
    crate::notify_store_changed("profiles");
    Ok(serde_json::json!({
        "stopped": stopped,
        "not_running": not_running,
        "stopped_count": stopped.len(),
        "not_running_count": not_running.len(),
    }))
}


/// Live fingerprint check for a running profile (browserleaks-style). Reads
/// the values straight from the engine via CDP — no host-side guessing.
#[tauri::command]
async fn fingerprint_detect(profile_id: String) -> Result<Value, String> {
    crate::detect::run(&profile_id).await.map_err(|e| e.to_string())
}

/// Fingerprint coherence check for a profile: static self-consistency of the
/// stored config + (when running) a live comparison against what the browser
/// actually exposes. Returns `{ score, live_checked, issues[] }`.
#[tauri::command]
async fn fingerprint_coherence(profile_id: String) -> Result<Value, String> {
    let report = crate::coherence::run_for(&profile_id)
        .await
        .map_err(|e| e.to_string())?;
    serde_json::to_value(report).map_err(|e| e.to_string())
}

// ---- Window synchronisation ----

/// The synchronisation bus, started lazily and shared: the port stays closed
/// for a user who never groups profiles.
static BUS: tokio::sync::OnceCell<std::sync::Arc<sync_bus::Bus>> =
    tokio::sync::OnceCell::const_new();

pub(crate) async fn bus() -> Result<std::sync::Arc<sync_bus::Bus>, String> {
    BUS.get_or_try_init(|| async {
        // Fresh per run: tells a browser this launcher started it rather than
        // anything else on the machine.
        let token = uuid::Uuid::new_v4().simple().to_string();
        sync_bus::Bus::start(token).await.map_err(|e| e.to_string())
    })
    .await
    .cloned()
}

/// Opens (or re-focuses) the floating control panel for a group. Same bundle,
/// addressed by hash — a 60px strip does not warrant its own vite entry point.
fn open_sync_panel(app: &tauri::AppHandle, group: &str) {
    use tauri::{Manager, WebviewUrl, WebviewWindowBuilder};

    if let Some(w) = app.get_webview_window("sync-panel") {
        let _ = w.set_focus();
        return;
    }
    let url = format!("index.html#/?syncPanel={group}");
    let built = WebviewWindowBuilder::new(app, "sync-panel", WebviewUrl::App(url.into()))
        .title("forxybrowser Sync")
        .inner_size(360.0, 168.0)
        .resizable(true)
        .min_inner_size(280.0, 120.0)
        .resizable(false)
        .always_on_top(true)
        .decorations(false)
        .skip_taskbar(true)
        .build();
    if let Err(e) = built {
        // Not fatal — the group is synchronising, it just has no panel.
        eprintln!("[launcher] sync panel unavailable: {e}");
    }
}

#[tauri::command]
async fn sync_launch(
    app: tauri::AppHandle,
    profile_ids: Vec<String>,
    group: Option<String>,
) -> Result<String, String> {
    if profile_ids.len() < 2 {
        return Err("a group needs at least two profiles".into());
    }
    let group = group.unwrap_or_else(|| "fleet".to_string());
    let b = bus().await?;

    let mut failed: Vec<String> = Vec::new();
    let mut members: Vec<sync_tabs::TabMember> = Vec::new();
    for id in &profile_ids {
        // CDP on: the tab mirror watches each member over its own socket.
        match launch::launch_profile_synced(
            id, true, false, Some(&group), b.port, &b.token).await {
            Ok(o) => {
                if let Some(cdp) = o.cdp {
                    members.push(sync_tabs::TabMember {
                        profile: id.clone(),
                        ws: cdp.web_socket_debugger_url,
                    });
                }
            }
            Err(e) => failed.push(format!("{id}: {e}")),
        }
    }
    if failed.len() == profile_ids.len() {
        return Err(format!("nothing launched — {}", failed.join("; ")));
    }
    // A partial launch is still a usable group; just say what did not make it.
    if !failed.is_empty() {
        eprintln!("[launcher] sync group '{group}': {} failed — {}",
                  failed.len(), failed.join("; "));
    }
    if members.len() >= 2 {
        sync_tabs::attach(&group, members);
    }
    // Building a webview window on a command/dispatch path deadlocks
    // WebView2's controller init on Windows — the shell appears but never
    // navigates (see agent_window_open). Build the panel on its own thread,
    // as the WebviewWindowBuilder docs recommend.
    let app2 = app.clone();
    let group2 = group.clone();
    std::thread::spawn(move || open_sync_panel(&app2, &group2));
    Ok(group)
}

#[tauri::command]
async fn sync_status(group: String) -> Result<sync_bus::GroupStatus, String> {
    Ok(bus().await?.status(&group))
}

/// Every live sync group — the sync page's overview.
#[tauri::command]
async fn sync_groups() -> Result<Vec<sync_bus::GroupStatus>, String> {
    Ok(bus().await?.groups())
}

/// Mirrors pages opened in any member to all others (Settings per group).
#[tauri::command]
async fn sync_set_tabs(group: String, enabled: bool) -> Result<(), String> {
    sync_tabs::set_enabled(&group, enabled);
    Ok(())
}

/// Whether the group's tab mirror is on right now.
#[tauri::command]
async fn sync_tabs_enabled(group: String) -> Result<bool, String> {
    Ok(sync_tabs::is_enabled(&group))
}

#[tauri::command]
async fn sync_set_paused(group: String, paused: bool) -> Result<(), String> {
    bus().await?.set_paused(&group, paused);
    Ok(())
}

/// Lays the group's windows out on the primary display's work area — under the
/// menu bar or behind the dock means moving them by hand anyway.
#[tauri::command]
async fn sync_arrange(
    app: tauri::AppHandle,
    group: String,
    layout: sync_bus::Layout,
) -> Result<(), String> {
    let monitor = app
        .primary_monitor()
        .map_err(|e| e.to_string())?
        .ok_or_else(|| "no display".to_string())?;
    let scale = monitor.scale_factor();
    let pos = monitor.position().to_logical::<i32>(scale);
    let size = monitor.size().to_logical::<i32>(scale);
    // Margin for the menu bar; browsers report logical pixels, as SetBounds wants.
    let top = if cfg!(target_os = "macos") { 28 } else { 0 };
    bus().await?.arrange(
        &group,
        layout,
        (pos.x, pos.y + top, size.width, size.height - top),
    );
    Ok(())
}

/// Asks every window in the group to close; the panel goes with them.
#[tauri::command]
async fn sync_stop(group: String) -> Result<(), String> {
    sync_tabs::detach(&group);
    bus().await?.stop(&group);
    Ok(())
}

/// Holds one profile out of the group — a captcha, a different password.
#[tauri::command]
async fn sync_set_excluded(
    group: String,
    profile: String,
    excluded: bool,
) -> Result<(), String> {
    bus().await?.set_excluded(&group, &profile, excluded);
    Ok(())
}

/// Every profile whose current page has something the helper could fill.
#[tauri::command]
async fn helper_profiles() -> Result<Vec<String>, String> {
    let s = settings::load().map_err(|e| e.to_string())?;
    if !s.helper_enabled {
        return Ok(Vec::new());
    }
    Ok(bus().await?.helper_profiles(&s.helper_triggers))
}

/// What the helper found in one profile.
#[tauri::command]
async fn helper_fields(profile: String) -> Result<serde_json::Value, String> {
    Ok(bus()
        .await?
        .helper_fields(&profile)
        .unwrap_or(serde_json::Value::Null))
}

/// The operator accepted the offer; nothing fills without this. In a group every
/// member fills with its own person — the command travels, the data does not.
#[tauri::command]
async fn helper_fill(profile: String) -> Result<usize, String> {
    let b = bus().await?;
    match b.group_of(&profile) {
        Some(group) => Ok(b.fill_group(&group)),
        None => {
            b.fill(&profile);
            Ok(1)
        }
    }
}

/// Temporarily make the fields the operator did NOT select read-only, so the
/// engine's human-typing fill skips them. Returns how many fields were masked.
///
/// The engine reports fields by page position (`x`/`y`), not by selector, so
/// masking goes through `elementFromPoint`. A field whose position is stale
/// (page scrolled since the report) is skipped rather than failing the batch —
/// the engine gets a chance to skip it on its own via the focus check.
#[tauri::command]
async fn helper_mask_fields(profile: String, kinds: Vec<String>) -> Result<usize, String> {
    let report = bus()
        .await?
        .helper_fields(&profile)
        .ok_or_else(|| "no helper report for this profile".to_string())?;
    let fields = report
        .get("fields")
        .and_then(|f| f.as_array())
        .cloned()
        .unwrap_or_default();

    let selected: Vec<&str> = kinds.iter().map(|s| s.as_str()).collect();
    let mask: Vec<(i64, i64, bool)> = fields
        .iter()
        .filter_map(|f| {
            let kind = f.get("kind")?.as_str()?;
            // Only mask fields the operator left unchecked.
            if selected.iter().any(|k| *k == kind) {
                return None;
            }
            let x = f.get("x")?.as_i64()?;
            let y = f.get("y")?.as_i64()?;
            Some((x, y, f.get("select").and_then(|s| s.as_bool()).unwrap_or(false)))
        })
        .collect();
    if mask.is_empty() {
        return Ok(0);
    }

    // JS puts the original readonly flag on the element itself so restore can
    // find it without a second lookup. A field we cannot resolve is counted as
    // unmasked; its value is left alone.
    let expr = format!(
        "(() => {{ const items = {}; let masked = 0; \
         for (const it of items) {{ \
           const el = document.elementFromPoint(it.x, it.y); \
           if (!el) continue; \
           const f = el.closest('input, textarea, select, [contenteditable]') || el; \
           if (!f || f.dataset.fxHelperMask === '1') continue; \
           f.dataset.fxHelperMask = '1'; \
           f.dataset.fxHelperHadRo = f.readOnly ? '1' : '0'; \
           if ('readOnly' in f) {{ try {{ f.readOnly = true; }} catch (e) {{}} }} \
           masked++; \
         }} \
         return masked; }})()",
        json!(mask.iter().map(|(x, y, _)| json!({ "x": x, "y": y })).collect::<Vec<_>>())
    );
    let v = cdp_min::evaluate(&profile, &expr)
        .await
        .map_err(|e| e.to_string())?;
    Ok(v.as_u64().unwrap_or(0) as usize)
}

/// Undo `helper_mask_fields` and read back what the engine typed. Returns one
/// `{kind, value}` per field, with `value: null` where no element could be found.
/// Read-only: the CDP call only reads DOM values and restores attributes.
#[tauri::command]
async fn helper_restore_and_read(profile: String) -> Result<Value, String> {
    let report = bus()
        .await?
        .helper_fields(&profile)
        .ok_or_else(|| "no helper report for this profile".to_string())?;
    let fields = report
        .get("fields")
        .and_then(|f| f.as_array())
        .cloned()
        .unwrap_or_default();
    let points: Vec<(String, i64, i64)> = fields
        .iter()
        .filter_map(|f| {
            Some((
                f.get("kind")?.as_str()?.to_string(),
                f.get("x")?.as_i64()?,
                f.get("y")?.as_i64()?,
            ))
        })
        .collect();

    let expr = format!(
        "(() => {{ \
           document.querySelectorAll('[data-fx-helper-mask=\"1\"]').forEach(f => {{ \
             if (f.dataset.fxHelperHadRo !== '1') {{ try {{ f.readOnly = false; }} catch (e) {{}} }} \
             delete f.dataset.fxHelperMask; delete f.dataset.fxHelperHadRo; \
           }}); \
           const out = []; \
           for (const it of {}) {{ \
             const el = document.elementFromPoint(it.x, it.y); \
             const f = el && (el.closest('input, textarea, select, [contenteditable]') || el); \
             const v = f ? (f.value !== undefined && f.value !== null ? f.value : (f.innerText || '')) : null; \
             out.push({{kind: it.kind, value: v}}); \
           }} \
           return out; }})()",
        json!(points.iter().map(|(k, x, y)| json!({ "kind": k, "x": x, "y": y })).collect::<Vec<_>>())
    );
    cdp_min::evaluate(&profile, &expr)
        .await
        .map_err(|e| e.to_string())
}

/// Opens the helper panel for one profile, pinned to the bottom-right of the
/// primary display. Centred it covered whatever the operator was reading.
fn open_helper_panel(app: &tauri::AppHandle, profile: &str) {
    use tauri::{Manager, WebviewUrl, WebviewWindowBuilder};
    if let Some(w) = app.get_webview_window("helper-panel") {
        // Show only: focusing here would steal the keyboard mid-form.
        let _ = w.show();
        return;
    }
    let (x, y) = app
        .primary_monitor()
        .ok()
        .flatten()
        .map(|m| {
            let scale = m.scale_factor();
            let p = m.position().to_logical::<i32>(scale);
            let s = m.size().to_logical::<i32>(scale);
            // 16px margin plus room for the taskbar.
            (
                (p.x + s.width.saturating_sub(316)) as f64,
                (p.y + s.height.saturating_sub(214)) as f64,
            )
        })
        .unwrap_or((0.0, 0.0));
    let url = format!("index.html#/?helperPanel={profile}");
    if let Err(e) = WebviewWindowBuilder::new(app, "helper-panel", WebviewUrl::App(url.into()))
        .title("Shard Helper")
        .inner_size(300.0, 150.0)
        .position(x, y)
        .resizable(false)
        .always_on_top(true)
        .decorations(false)
        .skip_taskbar(true)
        // Unfocused: it appears mid-form, and stealing the keyboard then is
        // worse than not appearing.
        .focused(false)
        .build()
    {
        eprintln!("[launcher] helper panel unavailable: {e}");
    }
}

#[tauri::command]
fn helper_show(app: tauri::AppHandle, profile: String) -> Result<(), String> {
    // Same separate-thread requirement as the other runtime-built windows:
    // building on the command path deadlocks WebView2's controller init.
    std::thread::spawn(move || open_helper_panel(&app, &profile));
    Ok(())
}

#[tauri::command]
fn helper_close(app: tauri::AppHandle) -> Result<(), String> {
    use tauri::Manager;
    if let Some(w) = app.get_webview_window("helper-panel") {
        let _ = w.close();
    }
    Ok(())
}

/// The operator closed the panel themselves — a refusal about this page.
/// `helper_close` is the other case: the page moved on, which silences nothing.
#[tauri::command]
async fn helper_dismiss(app: tauri::AppHandle, profile: String) -> Result<(), String> {
    use tauri::Manager;
    bus().await?.helper_dismiss(&profile);
    if let Some(w) = app.get_webview_window("helper-panel") {
        let _ = w.close();
    }
    Ok(())
}

/// Closes the floating panel; the panel calls it once the group is empty.
#[tauri::command]
fn sync_close_panel(app: tauri::AppHandle) -> Result<(), String> {
    use tauri::Manager;
    if let Some(w) = app.get_webview_window("sync-panel") {
        let _ = w.close();
    }
    Ok(())
}

// ---- Floating tool windows (AI assistant, packet capture) ---- //

/// Bring up (or re-focus) the AI assistant as a floating window.
///
/// Same bundle, addressed by hash — like the sync and helper panels, no
/// separate vite entry point is needed. Sized to be usable as a real chat
/// panel rather than a strip, and resizable because a conversation needs the
/// room. `always_on_top` is left off: unlike the sync/helper strips, this one
/// is where the user *works*, and a window that hides the browser they are
/// asking about is worse than one they have to click back to.
fn open_agent_window(app: &tauri::AppHandle) {
    use tauri::{Manager, WebviewUrl, WebviewWindowBuilder};

    if let Some(w) = app.get_webview_window("agent-window") {
        let _ = w.show();
        let _ = w.set_focus();
        return;
    }
    if let Err(e) = WebviewWindowBuilder::new(
        app,
        "agent-window",
        WebviewUrl::App("index.html#/?panel=agent".into()),
    )
    .title("forxybrowser AI Assistant")
    .inner_size(420.0, 660.0)
    .min_inner_size(320.0, 420.0)
    .resizable(true)
    .skip_taskbar(false)
    .build()
    {
        eprintln!("[launcher] agent window unavailable: {e}");
    }
}

/// Bring up (or re-focus) the packet console as a floating window.
///
/// `always_on_top` here, unlike the agent window: capture is something you
/// watch *while* driving the page you are capturing, so it has to stay
/// visible when the browser takes focus. Sized wide — a packet list with
/// method, URL, status and size does not read in a narrow column.
fn open_packets_window(app: &tauri::AppHandle) {
    use tauri::{Manager, WebviewUrl, WebviewWindowBuilder};

    if let Some(w) = app.get_webview_window("packets-window") {
        let _ = w.show();
        let _ = w.set_focus();
        return;
    }
    if let Err(e) = WebviewWindowBuilder::new(
        app,
        "packets-window",
        WebviewUrl::App("index.html#/?panel=packets".into()),
    )
    .title("forxybrowser Packet Console")
    .inner_size(960.0, 620.0)
    .min_inner_size(560.0, 360.0)
    .resizable(true)
    .always_on_top(true)
    .skip_taskbar(false)
    .build()
    {
        eprintln!("[launcher] packets window unavailable: {e}");
    }
}

/// Windows: building a webview window on a command/dispatch path — sync
/// command, async command, or dispatched back via `run_on_main_thread` —
/// deadlocks WebView2's controller init: the window shell appears but never
/// navigates (a blank black/white surface, no DOM, and it resists closing).
/// Every runtime-built window in this app goes through `std::thread::spawn`,
/// the remaining documented pattern (see WebviewWindowBuilder's known issues:
/// "use async commands and separate threads when creating windows").
#[tauri::command]
fn agent_window_open(app: tauri::AppHandle) -> Result<(), String> {
    std::thread::spawn(move || open_agent_window(&app));
    Ok(())
}

#[tauri::command]
fn packets_window_open(app: tauri::AppHandle) -> Result<(), String> {
    std::thread::spawn(move || open_packets_window(&app));
    Ok(())
}

/// Close a floating tool window by role. One command rather than one per
/// window: the labels are an implementation detail of this module, and the
/// front end only ever needs to say "close the thing I am".
#[tauri::command]
fn tool_window_close(app: tauri::AppHandle, window: String) -> Result<(), String> {
    use tauri::Manager;
    let label = match window.as_str() {
        "agent" => "agent-window",
        "packets" => "packets-window",
        other => return Err(format!("unknown tool window: {other}")),
    };
    if let Some(w) = app.get_webview_window(label) {
        let _ = w.close();
    }
    Ok(())
}

/// Pin (always-on-top) or unpin a floating tool window by role. The choice
/// itself is persisted by the front end (localStorage) so it survives
/// reopening; this command only applies it to the live window.
#[tauri::command]
fn tool_window_pin(app: tauri::AppHandle, window: String, pin: bool) -> Result<(), String> {
    use tauri::Manager;
    let label = match window.as_str() {
        "agent" => "agent-window",
        "packets" => "packets-window",
        other => return Err(format!("unknown tool window: {other}")),
    };
    if let Some(w) = app.get_webview_window(label) {
        w.set_always_on_top(pin).map_err(|e| e.to_string())?;
    }
    Ok(())
}

// ---- Cookies ----

/// True if profile has a running browser process.
pub fn is_profile_running(profile_id: &str) -> bool {
    process::Tracker::shared()
        .running()
        .iter()
        .any(|r| r.profile_id == profile_id)
}

#[tauri::command]
fn cookies_export(profile_id: String) -> Result<Vec<cookies::Cookie>, String> {
    cookies::export(&profile_id).map_err(|e| e.to_string())
}

/// Export cookies to a user-picked path; returns count written.
#[tauri::command]
fn cookies_export_to_file(profile_id: String, path: String) -> Result<usize, String> {
    let cookies = cookies::export(&profile_id).map_err(|e| e.to_string())?;
    let json = serde_json::to_string_pretty(&cookies).map_err(|e| e.to_string())?;
    std::fs::write(&path, json).map_err(|e| e.to_string())?;
    Ok(cookies.len())
}

#[tauri::command]
fn cookies_import(profile_id: String, cookies: Vec<cookies::Cookie>) -> Result<usize, String> {
    // Running browser would clobber the import on exit.
    if is_profile_running(&profile_id) {
        return Err("stop the profile before importing cookies".into());
    }
    cookies::import(&profile_id, &cookies).map_err(|e| e.to_string())
}

/// Live view of a profile's cookies: the running browser when it is up,
/// otherwise the bound account snapshot (seeded from the Chromium DB on first
/// read).
#[tauri::command]
async fn cookies_list(profile_id: String) -> Result<Vec<cookies::Cookie>, String> {
    if is_profile_running(&profile_id) {
        match cdp_min::network_get_cookies(&profile_id).await {
            Ok(list) => Ok(list),
            // A browser launched by an older build without CDP: fall back to
            // the snapshot instead of failing the editor.
            Err(_) => cookies::account_list(&profile_id).map_err(|e| e.to_string()),
        }
    } else {
        cookies::account_list(&profile_id).map_err(|e| e.to_string())
    }
}

/// Save the bound account cookies for a profile. Always persists the snapshot
/// (authoritative); while the window is running it hot-applies through CDP so
/// the change shows immediately, and when stopped it mirrors into the Chromium
/// DB so a plain launch picks the same set up.
#[tauri::command]
async fn cookies_save_runtime(
    profile_id: String,
    cookies: Vec<cookies::Cookie>,
) -> Result<usize, String> {
    let n = cookies::account_save(&profile_id, &cookies).map_err(|e| e.to_string())?;
    if is_profile_running(&profile_id) {
        cdp_min::network_set_cookies(&profile_id, &cookies)
            .await
            .map_err(|e| e.to_string())?;
    } else {
        cookies::replace(&profile_id, &cookies).map_err(|e| e.to_string())?;
    }
    Ok(n)
}

/// Remove cookies from the bound list and, when running, from the live window.
#[tauri::command]
async fn cookies_delete(
    profile_id: String,
    cookies: Vec<cookies::Cookie>,
) -> Result<usize, String> {
    let current = cookies::account_list(&profile_id).unwrap_or_default();
    let removed: Vec<cookies::Cookie> = cookies
        .iter()
        .filter(|del| {
            current.iter().any(|c| {
                c.name == del.name && c.domain == del.domain && c.path == del.path
            })
        })
        .cloned()
        .collect();
    let keep: Vec<cookies::Cookie> = current
        .into_iter()
        .filter(|c| {
            !cookies.iter().any(|del| {
                del.name == c.name && del.domain == c.domain && del.path == c.path
            })
        })
        .collect();
    cookies::account_save(&profile_id, &keep).map_err(|e| e.to_string())?;
    if is_profile_running(&profile_id) {
        cdp_min::network_delete_cookies(&profile_id, &removed)
            .await
            .map_err(|e| e.to_string())?;
    } else {
        cookies::replace(&profile_id, &keep).map_err(|e| e.to_string())?;
    }
    Ok(removed.len())
}

// ---- Data assets: full-profile export/import, one-file backup, sync dir ----

/// Export one profile to a `.fxprofile` archive at `path`.
#[tauri::command]
fn profile_export(profile_id: String, path: String) -> Result<profile_pack::ExportManifest, String> {
    profile_pack::export_profile(&profile_id, std::path::Path::new(&path)).map_err(|e| format!("{e:#}"))
}

/// Import `.fxprofile` archives; returns one result per archive.
#[tauri::command]
fn profile_import_file(paths: Vec<String>, name_hint: Option<String>) -> Result<Vec<profile_pack::ImportResult>, String> {
    let mut out = Vec::new();
    let mut errs = Vec::new();
    for p in &paths {
        match profile_pack::import_profile(std::path::Path::new(p), name_hint.as_deref()) {
            Ok(r) => out.push(r),
            Err(e) => errs.push(format!("{p}: {e}")),
        }
    }
    if out.is_empty() && !errs.is_empty() {
        return Err(errs.join("; "));
    }
    crate::notify_store_changed("profiles");
    Ok(out)
}

/// One-file whole-data backup to `path`.
#[tauri::command]
fn backup_create(path: String) -> Result<backup::BackupManifest, String> {
    backup::backup_all(std::path::Path::new(&path)).map_err(|e| format!("{e:#}"))
}

/// Restore from a one-file backup created by `backup_create`.
#[tauri::command]
fn backup_restore(path: String) -> Result<backup::RestoreReport, String> {
    backup::restore_backup(std::path::Path::new(&path)).map_err(|e| format!("{e:#}"))
}

/// Export cookies to a standard file: `format` = "netscape" | "json".
#[tauri::command]
fn cookies_export_standard(profile_id: String, path: String, format: String) -> Result<usize, String> {
    let cookies = cookies::export(&profile_id).map_err(|e| e.to_string())?;
    let body = match format.to_ascii_lowercase().as_str() {
        "netscape" => cookie_formats::to_netscape(&cookies),
        "json" | "jar" => cookie_formats::to_json_jar(&cookies),
        other => return Err(format!("unknown format `{other}` (use netscape|json)")),
    };
    std::fs::write(&path, body).map_err(|e| e.to_string())?;
    Ok(cookies.len())
}

/// Import cookies from a standard file: `format` = "netscape" | "json".
#[tauri::command]
fn cookies_import_standard(profile_id: String, path: String, format: String) -> Result<usize, String> {
    let body = std::fs::read_to_string(&path).map_err(|e| e.to_string())?;
    let cookies = match format.to_ascii_lowercase().as_str() {
        "netscape" => cookie_formats::from_netscape(&body),
        "json" | "jar" => cookie_formats::from_json_jar(&body).map_err(|e| e.to_string())?,
        other => return Err(format!("unknown format `{other}` (use netscape|json)")),
    };
    if is_profile_running(&profile_id) {
        return Err("stop the profile before importing cookies".into());
    }
    let n = cookies::import(&profile_id, &cookies).map_err(|e| e.to_string())?;
    let _ = cookies::account_save(&profile_id, &cookies);
    Ok(n)
}

/// The configured backup / sync directory (None = disabled).
#[tauri::command]
fn sync_dir_get() -> Result<Option<String>, String> {
    let s = settings::load().map_err(|e| e.to_string())?;
    Ok(s.sync_backup_dir)
}

/// Set (or clear, when None) the backup / sync directory.
#[tauri::command]
fn sync_dir_set(path: Option<String>) -> Result<(), String> {
    settings::update(|s| {
        s.sync_backup_dir = path;
        Ok(())
    })
    .map_err(|e| e.to_string())
}

#[derive(serde::Serialize)]
struct SyncArchiveInfo {
    name: String,
    path: String,
    size_bytes: u64,
    modified_ms: u64,
}

/// List `.fxprofile` archives waiting in the sync directory for import.
#[tauri::command]
fn sync_dir_scan() -> Result<Vec<SyncArchiveInfo>, String> {
    let s = settings::load().map_err(|e| e.to_string())?;
    let Some(dir) = s.sync_backup_dir else { return Ok(Vec::new()) };
    let dir = std::path::PathBuf::from(&dir);
    let mut out = Vec::new();
    for p in profile_pack::list_archives(&dir).map_err(|e| e.to_string())? {
        let md = std::fs::metadata(&p).map_err(|e| e.to_string())?;
        let modified_ms = md
            .modified()
            .ok()
            .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
            .map(|d| d.as_millis() as u64)
            .unwrap_or(0);
        out.push(SyncArchiveInfo {
            name: p.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default(),
            path: p.display().to_string(),
            size_bytes: md.len(),
            modified_ms,
        });
    }
    Ok(out)
}

/// Export one or more profiles into the configured sync directory as
/// `.fxprofile` archives. Empty list = every profile. Returns manifests.
#[tauri::command]
fn backup_to_sync_dir(profile_ids: Vec<String>) -> Result<Vec<profile_pack::ExportManifest>, String> {
    let s = settings::load().map_err(|e| e.to_string())?;
    let dir = s
        .sync_backup_dir
        .ok_or_else(|| "no sync directory configured".to_string())?;
    let dir = std::path::PathBuf::from(&dir);
    std::fs::create_dir_all(&dir).map_err(|e| e.to_string())?;
    let ids: Vec<String> = if profile_ids.is_empty() {
        profile::list_all().map_err(|e| e.to_string())?.into_iter().map(|p| p.id).collect()
    } else {
        profile_ids
    };
    let mut out = Vec::new();
    for id in ids {
        let name = profile::load_raw(&id)
            .ok()
            .and_then(|p| p.config.get("name").and_then(|v| v.as_str()).map(|s| s.to_string()))
            .unwrap_or_else(|| id.clone());
        let safe_name: String = name
            .chars()
            .map(|c| if c.is_ascii_alphanumeric() || c == '-' || c == '_' { c } else { '_' })
            .collect();
        let dest = dir.join(format!("{safe_name}-{id}.{}", profile_pack::PACKAGE_EXT));
        match profile_pack::export_profile(&id, &dest) {
            Ok(m) => out.push(m),
            Err(e) => return Err(format!("{id}: {e}")),
        }
    }
    Ok(out)
}

/// Import every archive currently in the sync directory; returns results.
#[tauri::command]
fn sync_dir_import() -> Result<Vec<profile_pack::ImportResult>, String> {
    let s = settings::load().map_err(|e| e.to_string())?;
    let dir = s
        .sync_backup_dir
        .ok_or_else(|| "no sync directory configured".to_string())?;
    let paths = profile_pack::list_archives(std::path::Path::new(&dir)).map_err(|e| e.to_string())?;
    let mut out = Vec::new();
    for p in paths {
        match profile_pack::import_profile(&p, None) {
            Ok(r) => out.push(r),
            Err(e) => out.push(profile_pack::ImportResult {
                // Skip failures loudly but keep going.
                profile: profile::ProfileMeta {
                    id: String::new(),
                    name: format!("failed: {e}"),
                    notes: String::new(),
                    proxy_id: None,
                    engine_id: None,
                    last_launched_at: None,
                    created_at: None,
                    pinned: false,
                    folder: String::new(),
                    total_runtime_ms: 0,
                    color: None,
                    extensions: Vec::new(),
                    quick_code: None,
                    network: None,
                    network_proxy: None,
                    save_data: None,
                    project_id: None,
                },
                re_ided: false,
                cookie_count: 0,
                file_count: 0,
            }),
        }
    }
    crate::notify_store_changed("profiles");
    Ok(out)
}
// ---- Cookies robot ----

#[tauri::command]
fn robot_config_get(profile_id: String) -> Result<robot::RobotConfig, String> {
    robot::load(&profile_id).map_err(|e| e.to_string())
}

#[tauri::command]
fn robot_config_save(profile_id: String, config: robot::RobotConfig) -> Result<(), String> {
    robot::save(&profile_id, &config).map_err(|e| e.to_string())
}

/// Start the browsing robot now for this profile. Idempotent.
#[tauri::command]
fn robot_start(profile_id: String) -> Result<bool, String> {
    robot::start(&profile_id).map_err(|e| e.to_string())
}

#[tauri::command]
fn robot_stop(profile_id: String) -> Result<bool, String> {
    Ok(robot::stop(&profile_id))
}

#[tauri::command]
fn robot_running(profile_id: String) -> Result<bool, String> {
    Ok(robot::is_running(&profile_id))
}

#[tauri::command]
fn robot_running_all() -> Result<Vec<String>, String> {
    Ok(robot::running_ids())
}

// ---- Scheduled tasks (定时任务养号) ----

/// All saved schedules (including per-run stats).
#[tauri::command]
fn schedules_list() -> Result<Vec<scheduler::ScheduledTask>, String> {
    scheduler::list().map_err(|e| e.to_string())
}

/// Create (id = None) or update (id = Some) a schedule.
#[tauri::command]
fn schedule_save(
    input: scheduler::TaskInput,
    id: Option<String>,
) -> Result<scheduler::ScheduledTask, String> {
    let task = scheduler::upsert(input, id.as_deref()).map_err(|e| e.to_string())?;
    crate::notify_store_changed("schedules");
    Ok(task)
}

#[tauri::command]
fn schedule_delete(id: String) -> Result<bool, String> {
    let removed = scheduler::delete(&id).map_err(|e| e.to_string())?;
    crate::notify_store_changed("schedules");
    Ok(removed)
}

/// Run a schedule right now (even when disabled), record it, return per-profile outcomes.
#[tauri::command]
async fn schedule_run_now(id: String) -> Result<Vec<Value>, String> {
    let reports = scheduler::run_now(&id).await.map_err(|e| e.to_string())?;
    crate::notify_store_changed("schedules");
    Ok(reports
        .into_iter()
        .map(|r| {
            serde_json::json!({
                "profile_id": r.profile_id,
                "started": r.started,
                "already_running": r.already_running,
                "error": r.error,
            })
        })
        .collect())
}

// ---- AI Agent (in-app chat) ----

/// One non-streaming turn of the built-in chat agent. `messages` is the chat
/// history; the gateway tool loop runs server-side and only the final
/// assistant text is returned.
#[tauri::command]
async fn agent_chat(
    messages: Vec<Value>,
    session_id: Option<String>,
) -> Result<Value, String> {
    crate::openai_api::agent_turn(messages, session_id).await
}

/// Streaming chat turn: content deltas are pushed over `on_event` as
/// `StreamEvent::token` so the UI can render a typewriter effect, and the
/// command resolves with the final assistant content.
#[tauri::command]
async fn agent_chat_stream(
    messages: Vec<Value>,
    session_id: Option<String>,
    on_event: tauri::ipc::Channel<crate::openai_api::StreamEvent>,
) -> Result<Value, String> {
    crate::openai_api::agent_turn_stream(messages, session_id, |ev| {
        let _ = on_event.send(ev);
    })
    .await
}

/// Whether the AI gateway upstream is configured/enabled, so the Agent page
/// can show a "go configure" state instead of a dead chat box.
#[tauri::command]
fn agent_config() -> Result<Value, String> {
    Ok(crate::openai_api::gateway_status())
}

/// Probe the AI gateway upstream from the settings page: connection latency
/// plus the model ids its `/models` endpoint exposes. Empty `base_url` /
/// `api_key` fall back to the saved settings; the page passes what the user
/// typed so the probe reflects the form, not the last auto-save.
#[tauri::command]
async fn ai_gateway_test(
    base_url: Option<String>,
    api_key: Option<String>,
) -> Result<crate::openai_api::GatewayTestResult, String> {
    crate::openai_api::gateway_test(base_url, api_key).await
}

/// Resolve a pending destructive-op confirmation raised by the Agent tool
/// loop (the UI renders it with the global ConfirmHost modal). On `ok=true`
/// the parked tool runs and its result is returned; on decline/failure a
/// small envelope says so. `executed=false` means no matching pending request.
#[tauri::command]
async fn agent_confirm(token: String, ok: bool) -> Result<Value, String> {
    crate::openai_api::resolve_confirm(&token, ok).await
}

/// Run the proactive health scan right now: refresh cookie status, flag
/// failing proxies and fire webhook alerts for new/changed issues. Returns
/// the scan summary so the Agent can paste it into the chat or the user can
/// check it from the API.
#[tauri::command]
fn agent_health_check() -> Result<Value, String> {
    Ok(crate::alerts::fire_health_alerts())
}

/// Generate the weekly 养号 report, push it through the webhook
/// (`report.weekly`) and return the Markdown text for the chat.
#[tauri::command]
fn agent_weekly_report() -> Result<String, String> {
    crate::alerts::weekly_report()
}

/// History for the Reports page: saved weekly reports, health snapshots and
/// the fired alert log, newest first. `kind` filters ("weekly" | "health" |
/// "fired"), `limit` caps each list.
#[tauri::command]
fn reports_history(kind: Option<String>, limit: Option<usize>) -> Result<serde_json::Value, String> {
    crate::alerts::report_history(kind, limit.unwrap_or(20))
}

/// Generate + persist the weekly report right now (Reports page button). Same
/// output as the Agent's `agent_weekly_report`; returns the Markdown text.
#[tauri::command]
fn reports_generate_weekly() -> Result<String, String> {
    crate::alerts::weekly_report()
}

/// Run a proactive health scan right now: fire cookie/proxy alert webhooks,
/// persist a full snapshot and return it for the Reports page.
#[tauri::command]
fn reports_health_scan() -> Result<serde_json::Value, String> {
    crate::alerts::health_scan_and_snapshot()
}

// ---- Multi-session (item 6) ---- \
/// List all saved Agent chat sessions (newest first) with their metadata.
#[tauri::command]
fn agent_sessions() -> Result<serde_json::Value, String> {
    let list = crate::sessions::list().map_err(|e| e.to_string())?;
    Ok(serde_json::json!({ "sessions": list }))
}

/// Create a new Agent chat session. `name` and `scope` are optional; scope
/// isolates context (e.g. a profile id or account group).
#[tauri::command]
fn agent_session_create(
    name: Option<String>,
    scope: Option<String>,
) -> Result<serde_json::Value, String> {
    let s = crate::sessions::create(
        name.as_deref().unwrap_or(""),
        scope.as_deref().unwrap_or(""),
    )
    .map_err(|e| e.to_string())?;
    Ok(serde_json::json!({ "session": s }))
}

/// Rename a saved Agent chat session.
#[tauri::command]
fn agent_session_rename(session_id: String, name: String) -> Result<serde_json::Value, String> {
    let s = crate::sessions::rename(&session_id, &name).map_err(|e| e.to_string())?;
    Ok(serde_json::json!({ "session": s }))
}

/// Permanently delete a saved Agent chat session.
#[tauri::command]
fn agent_session_delete(session_id: String) -> Result<serde_json::Value, String> {
    let removed = crate::sessions::delete(&session_id).map_err(|e| e.to_string())?;
    Ok(serde_json::json!({ "deleted": removed }))
}

/// Read a saved session's message history so the UI can restore it.
#[tauri::command]
fn agent_session_messages(session_id: String) -> Result<serde_json::Value, String> {
    match crate::sessions::get(&session_id).map_err(|e| e.to_string())? {
        Some(s) => Ok(serde_json::json!({
            "session": {
                "id": s.id,
                "name": s.name,
                "scope": s.scope,
                "messages": s.messages,
            }
        })),
        None => Err(format!("session not found: {session_id}")),
    }
}

// ---- Settings ----

#[tauri::command]
fn settings_get() -> Result<settings::Settings, String> {
    settings::load().map_err(|e| e.to_string())
}

/// Send a real webhook POST with the given config and report the outcome —
/// powers the settings "Test" button (no API server round-trip needed).
#[tauri::command]
async fn webhook_test(cfg: webhook::WebhookSettings, event: String) -> Result<Value, String> {
    crate::webhook::test(&cfg, &event).await.map_err(|e| e.to_string())
}

/// The OS-level proxy right now (Settings → Network shows it live).
#[tauri::command]
fn system_proxy_detect() -> Option<String> {
    settings::system_proxy()
}

/// The exit IP/location the world sees when traffic leaves the OS proxy.
/// Fails when no OS proxy is configured or the geo provider is unreachable.
#[tauri::command]
async fn system_proxy_geo() -> Result<proxy::GeoInfo, String> {
    let raw = settings::system_proxy()
        .filter(|s| !s.trim().is_empty())
        .ok_or_else(|| "No OS proxy detected right now".to_string())?;
    let entry = proxy::from_system(&raw)
        .ok_or_else(|| format!("Could not parse OS proxy: {raw}"))?;
    proxy::geo_check(&entry, None).await.map_err(|e| e.to_string())
}

/// Current egress IP environment over the direct connection, probed via
/// IPPure (my.ippure.com/v1/info) — no key needed, ASN + location included.
#[tauri::command]
async fn ip_env_probe() -> Result<proxy::GeoInfo, String> {
    proxy::geo_check_via(None, Some("ippure".into()))
        .await
        .map_err(|e| e.to_string())
}

#[tauri::command]
fn settings_save(mut value: settings::Settings) -> Result<(), String> {
    // Lock spans load→merge→save so a concurrent engine pick / agent-tool
    // write cannot be reverted by this form's snapshot.
    let _g = settings::io_lock();
    // Whatever language the form saves is what the UI showed or the user just
    // picked — never the leftover older builds wrote — so mark it as past the
    // legacy migration even if a client did not round-trip the flag. Without
    // this an English picked on purpose would be undone on the next load.
    value.language_migrated = true;
    // Owned by the migration, not the form — which round-trips the whole struct
    // and would reset it while the data sits on another disk.
    if let Ok(cur) = settings::load() {
        value.data_root = cur.data_root;
        if value.api_secret.is_empty() {
            value.api_secret = cur.api_secret;
        }
        // The gateway key round-trips masked in the UI: empty means "keep".
        if let Some(gw) = value.ai_gateway.as_mut() {
            if gw.api_key.is_empty() {
                if let Some(cur_gw) = cur.ai_gateway.as_ref() {
                    gw.api_key = cur_gw.api_key.clone();
                }
            }
        }
        // Same contract for the SMS centre key: the form is the only place it
        // is entered, it round-trips masked, and an empty box means "keep".
        // Without this an empty field (or any auto-save while it is empty)
        // would erase the stored 5sim key.
        if let Some(sms) = value.sms_prefs.as_mut() {
            if sms.api_key.is_empty() {
                if let Some(cur_sms) = cur.sms_prefs.as_ref() {
                    sms.api_key = cur_sms.api_key.clone();
                }
            }
        }
        // The selected launch engine is managed on the Engines page; the
        // settings form does not carry it, so keep whatever is picked.
        if value.engine_id.is_none() {
            value.engine_id = cur.engine_id.clone();
        }
    }
    // Live-swap the API log runtime switch so the very next request honours
    // the new choice — no app restart needed.
    crate::api::set_log_enabled(value.api_log_enabled);
    settings::save(&value).map_err(|e| e.to_string())
}

// ---- Agent documentation index (文档索引导入) ----

/// All documents: builtin knowledge docs + user-imported ones. The list is
/// rebuilt from disk on every call, so imports show up immediately.
#[tauri::command]
fn docs_list() -> Result<Value, String> {
    let docs = crate::agent_docs::list().map_err(|e| e.to_string())?;
    let builtin = docs.iter().filter(|d| d.source == "builtin").count();
    Ok(serde_json::json!({
        "docs": docs,
        "builtin_count": builtin,
        "user_count": docs.len() - builtin,
    }))
}

/// Create or update an imported document. id empty/omitted creates a new
/// entry; builtin documents are read-only.
#[tauri::command]
fn docs_add(
    title: String,
    category: String,
    tags: Vec<String>,
    content: String,
    id: Option<String>,
) -> Result<Value, String> {
    let doc = crate::agent_docs::save_entry(
        id.as_deref().unwrap_or(""),
        &title,
        &category,
        &tags,
        &content,
    )
    .map_err(|e| e.to_string())?;
    serde_json::to_value(&doc).map_err(|e| e.to_string())
}

/// Remove an imported document by id (builtin docs are read-only).
#[tauri::command]
fn docs_remove(id: String) -> Result<bool, String> {
    crate::agent_docs::remove(&id).map_err(|e| e.to_string())
}
#[derive(serde::Serialize)]
struct NetworkHop {
    kind: String,
    label: String,
    detail: Option<String>,
}

#[derive(serde::Serialize)]
struct NetworkChain {
    hops: Vec<NetworkHop>,
    /// Configuration-level caveat: e.g. mode says system/custom but no proxy
    /// is actually configured, so windows connect directly.
    note: Option<String>,
    /// Fixed hint about how profile-bound proxies reshape the chain.
    bound_note: Option<String>,
}

/// The path browser traffic takes for windows with no proxy of their own,
/// derived from the current network settings plus the live OS proxy state.
#[tauri::command]
fn network_chain() -> NetworkChain {
    let s = settings::load().ok();
    let mode = s
        .as_ref()
        .map(|x| x.network_mode.as_str())
        .unwrap_or("direct");
    let mut hops = vec![NetworkHop {
        kind: "local".into(),
        label: "Local network".into(),
        detail: None,
    }];
    let mut note: Option<String> = None;
    match mode {
        "system" => match settings::system_proxy() {
            Some(sp) => hops.push(NetworkHop {
                kind: "system_proxy".into(),
                label: "System proxy".into(),
                detail: Some(sp),
            }),
            None => {
                note = Some(
                    "No OS proxy detected right now \u{2014} windows will connect directly.".into(),
                )
            }
        },
        "custom" => match s.as_ref().and_then(|x| x.network_proxy.as_ref()) {
            Some(up) => hops.push(NetworkHop {
                kind: "browser_proxy".into(),
                label: "Browser proxy".into(),
                detail: Some(up.to_proxy_server_arg()),
            }),
            None => {
                note = Some(
                    "Custom proxy is not configured yet \u{2014} windows connect directly.".into(),
                )
            }
        },
        _ => {}
    }
    hops.push(NetworkHop {
        kind: "target".into(),
        label: "Target site".into(),
        detail: None,
    });
    let bound_note = Some(
        "Profiles with a bound proxy take over: Local network \u{2192} Browser proxy \u{2192} Target site; with chaining, the network environment becomes a hop before it."
            .into(),
    );
    NetworkChain {
        hops,
        note,
        bound_note,
    }
}

// ---- engine-level network interception & injection UI (方案B/方案A 前端) ----

/// List protocol-level interception rules for a profile (mirrors REST
/// GET /profiles/:id/net-rules). Rules live in backend memory and are
/// re-applied when the profile launches, so the profile may be stopped.
#[tauri::command]
fn net_rules_list(profile_id: String) -> Result<Value, String> {
    crate::fetch_intercept::list_rules(&profile_id).map_err(|e| e.to_string())
}

/// Upsert one protocol-level interception rule (REST PUT /profiles/:id/net-rules).
#[tauri::command]
fn net_rule_set(profile_id: String, rule: Value) -> Result<Value, String> {
    let rule: crate::fetch_intercept::NetRule =
        serde_json::from_value(rule).map_err(|e| format!("invalid network rule: {e}"))?;
    crate::fetch_intercept::set_rule(&profile_id, &rule).map_err(|e| e.to_string())
}

/// Remove one rule by id and refresh the worker (REST DELETE /net-rules/:rule_id).
#[tauri::command]
fn net_rule_remove(profile_id: String, rule_id: String) -> Result<Value, String> {
    crate::fetch_intercept::remove_rule(&profile_id, &rule_id).map_err(|e| e.to_string())
}

/// Clear every rule for a profile and stop its worker (REST DELETE /net-rules).
#[tauri::command]
fn net_rules_clear(profile_id: String) -> Result<Value, String> {
    crate::fetch_intercept::clear_rules(&profile_id).map_err(|e| e.to_string())
}

/// All saved rule sets (REST GET /net-rule-sets). Rule sets persist to
/// `<config_root>/net-rules.json` and can be applied to any profile.
#[tauri::command]
fn net_rule_sets() -> Result<Value, String> {
    crate::fetch_intercept::list_rule_sets().map_err(|e| e.to_string())
}

/// Save (or replace) a named rule set (REST POST /net-rule-sets).
#[tauri::command]
fn net_rule_set_save(name: String, rules: Value) -> Result<Value, String> {
    let rules: Vec<crate::fetch_intercept::NetRule> =
        serde_json::from_value(rules).map_err(|e| format!("invalid rule set: {e}"))?;
    crate::fetch_intercept::save_rule_set(&name, rules).map_err(|e| e.to_string())
}

/// Delete a saved rule set (REST DELETE /net-rule-sets/:name).
#[tauri::command]
fn net_rule_set_delete(name: String) -> Result<Value, String> {
    crate::fetch_intercept::delete_rule_set(&name).map_err(|e| e.to_string())
}

/// Copy a saved rule set onto a profile, replacing its current rules
/// (REST POST /profiles/:id/net-rules/apply-set).
#[tauri::command]
fn net_rule_set_apply(profile_id: String, name: String) -> Result<Value, String> {
    crate::fetch_intercept::apply_rule_set(&profile_id, &name).map_err(|e| e.to_string())
}

/// 只重置一个项目的流量统计（累计 + 最近一次运行快照），不动缓存。
#[tauri::command]
fn project_traffic_stats_reset(id: String) -> Result<Value, String> {
    Ok(crate::http_cache_stats::reset_stats(&id))
}

/// 当前全局公共缓存白名单：手填/默认列表 + 自动学习到的目录 + 学习开关。
#[tauri::command]
fn cache_whitelist_list() -> Result<Value, String> {
    Ok(json!({
        "prefixes": crate::public_cache::whitelist_prefixes(),
        "defaults": crate::public_cache::DEFAULT_WHITELIST_PREFIXES,
        "learned_prefixes": crate::public_cache::learned_prefixes(),
        "auto_learn": crate::public_cache::auto_learn_enabled(),
        "enabled": crate::public_cache::cache_enabled(),
        "scope": crate::public_cache::cache_scope(),
    }))
}

/// 打开/关闭白名单自动学习（已学到的条目仍然生效）。
#[tauri::command]
fn cache_whitelist_auto_learn(enabled: bool) -> Result<Value, String> {
    crate::public_cache::set_auto_learn(enabled).map_err(|e| e.to_string())
}

/// 打开/关闭公共缓存总开关。关掉之后既不缓存也不回放，CDP 侧一个 pattern
/// 都不挂，静态资源恢复 Chromium 的并发预取与 HTTP 缓存查找。
#[tauri::command]
fn cache_whitelist_enabled(enabled: bool) -> Result<Value, String> {
    let out = crate::public_cache::set_cache_enabled(enabled).map_err(|e| e.to_string())?;
    crate::fetch_intercept::refresh_all_workers();
    Ok(out)
}

/// 切换公共缓存作用域。`profile` = 同一个 profile 内复用、跨 profile 隔离
/// （ChatGPT 的 bundle 按 AB 实验组编译、hash 编码实验版本，跨账号复用等于
/// 把不同账号聚成同一个簇）；`global` = 回到跨 profile 共享。
#[tauri::command]
fn cache_whitelist_scope(scope: String) -> Result<Value, String> {
    let out = crate::public_cache::set_cache_scope(&scope).map_err(|e| e.to_string())?;
    crate::fetch_intercept::refresh_all_workers();
    Ok(out)
}

/// 一键解除所有 profile 上「掐断 OpenAI 风控信号线」的拦截（Statsig 事件
/// 上报 / A-B 实验分流 / 遥测 / sentinel）。这类规则省下的流量只有几 KB，
/// 代价是服务端完全看不到这个客户端的行为事件。
#[tauri::command]
fn net_rules_unblock_signals() -> Result<Value, String> {
    crate::fetch_intercept::unblock_signal_domains_all().map_err(|e| e.to_string())
}

/// 忘掉一条自动学习到的前缀（手填列表不动）。
#[tauri::command]
fn cache_whitelist_forget(prefix: String) -> Result<Value, String> {
    let out = crate::public_cache::forget_learned(&prefix).map_err(|e| e.to_string())?;
    crate::fetch_intercept::refresh_all_workers();
    Ok(out)
}

/// 清空全部自动学习到的前缀。
#[tauri::command]
fn cache_whitelist_clear_learned() -> Result<Value, String> {
    let out = crate::public_cache::clear_learned().map_err(|e| e.to_string())?;
    crate::fetch_intercept::refresh_all_workers();
    Ok(out)
}

/// 整体设置全局公共缓存白名单（校验 + 持久化 + 刷新运行中的 worker）。
#[tauri::command]
fn cache_whitelist_set(prefixes: Vec<String>) -> Result<Value, String> {
    let out = crate::public_cache::set_whitelist(prefixes).map_err(|e| e.to_string())?;
    crate::fetch_intercept::refresh_all_workers();
    Ok(out)
}

/// 恢复默认白名单。
#[tauri::command]
fn cache_whitelist_reset() -> Result<Value, String> {
    let out = crate::public_cache::reset_whitelist().map_err(|e| e.to_string())?;
    crate::fetch_intercept::refresh_all_workers();
    Ok(out)
}

/// Current network shaping for a profile (REST GET /profiles/:id/throttle).
#[tauri::command]
fn net_throttle_get(profile_id: String) -> Result<Value, String> {
    Ok(json!({
        "profile_id": profile_id,
        "throttle": crate::fetch_intercept::throttle_of(&profile_id),
    }))
}

/// Set or clear network shaping (latency / bandwidth cap / offline), injecting
/// slow-network conditions into a live browser (REST PUT /profiles/:id/throttle).
#[tauri::command]
fn net_throttle_set(profile_id: String, throttle: Value) -> Result<Value, String> {
    let th: Option<crate::fetch_intercept::Throttle> = if throttle.is_null() {
        None
    } else {
        Some(serde_json::from_value(throttle).map_err(|e| format!("invalid throttle: {e}"))?)
    };
    crate::fetch_intercept::set_throttle(&profile_id, th).map_err(|e| e.to_string())
}

// ---- HAR baseline diff (接口契约回归) ----

/// Snapshot the profile's current capture as a named baseline
/// (REST POST /profiles/:id/har-baselines).
#[tauri::command]
fn har_baseline_create(profile_id: String, name: String) -> Result<Value, String> {
    crate::packet_diff::create_baseline(&profile_id, &name).map_err(|e| e.to_string())
}

/// List saved baselines for a profile (REST GET /profiles/:id/har-baselines).
#[tauri::command]
fn har_baselines_list(profile_id: String) -> Result<Value, String> {
    crate::packet_diff::list_baselines(&profile_id).map_err(|e| e.to_string())
}

/// Diff the profile's current capture against a baseline
/// (REST GET /profiles/:id/har-baselines/:name/diff).
#[tauri::command]
fn har_baseline_diff(profile_id: String, name: String) -> Result<Value, String> {
    crate::packet_diff::diff(&profile_id, &name).map_err(|e| e.to_string())
}

/// Delete a baseline (REST DELETE /profiles/:id/har-baselines/:name).
#[tauri::command]
fn har_baseline_delete(profile_id: String, name: String) -> Result<Value, String> {
    crate::packet_diff::delete_baseline(&profile_id, &name).map_err(|e| e.to_string())
}

/// Comparable summary of one saved capture archive
/// (REST GET /packet-archives/:name/snapshot).
#[tauri::command]
fn packet_archive_snapshot(name: String) -> Result<Value, String> {
    let s = crate::packet_compare::snapshot(&name).map_err(|e| e.to_string())?;
    Ok(serde_json::to_value(s).unwrap_or(Value::Null))
}

/// Compare two capture archives request by request: added / removed endpoints,
/// status changes, latency regressions, response-body growth
/// (REST GET /packet-compares?baseline=&current=).
///
/// Complements the HAR baseline diff (that one compares *contracts*, this one
/// compares *runtime behaviour*).
#[tauri::command]
fn packet_compare_archives(baseline: String, current: String) -> Result<Value, String> {
    crate::packet_compare::compare_archives(&baseline, &current).map_err(|e| e.to_string())
}

// ---- 自动异常发现（断言之外的雷达） ----

/// Scan the current capture buffer for anomalies (5xx / failed requests /
/// new domains / latency regressions / request spikes) without building a
/// test case first (REST GET /profiles/:id/packet-findings).
///
/// `baseline` 给一个归档名才做相对判断（新域名 / 延迟劣化 / 请求尖峰）；
/// 不给就只报绝对信号。
#[tauri::command]
async fn packet_findings(
    profile_id: String,
    limit: Option<usize>,
    baseline: Option<String>,
) -> Result<Value, String> {
    crate::packet_findings::scan(&profile_id, limit.unwrap_or(500), baseline.as_deref())
        .map_err(|e| e.to_string())
}

// ---- 保存的搜索视图 ----

/// All saved capture views (REST GET /packet-views).
#[tauri::command]
fn packet_views_list() -> Result<Value, String> {
    crate::packet_views::list_json().map_err(|e| e.to_string())
}

/// Save a capture view (a reusable set of search filters)
/// (REST POST /packet-views).
#[tauri::command]
fn packet_views_save(name: String, query: crate::packet_store::PacketQuery) -> Result<Value, String> {
    let v = crate::packet_views::save_view(&name, query).map_err(|e| e.to_string())?;
    Ok(serde_json::to_value(v).unwrap_or(Value::Null))
}

/// Delete a capture view (REST DELETE /packet-views/:id).
#[tauri::command]
fn packet_views_delete(id: String) -> Result<Value, String> {
    let removed = crate::packet_views::delete(&id).map_err(|e| e.to_string())?;
    Ok(serde_json::json!({ "ok": true, "removed": removed }))
}

// ---- test cases (用例与断言) ----

/// All saved test cases (REST GET /test-cases).
#[tauri::command]
fn test_cases_list() -> Result<Value, String> {
    let cases = crate::test_case::list().map_err(|e| e.to_string())?;
    Ok(json!({ "count": cases.len(), "cases": cases }))
}

/// Create or update a test case (REST POST /test-cases).
#[tauri::command]
fn test_case_save(input: Value) -> Result<Value, String> {
    let input: crate::test_case::CaseInput =
        serde_json::from_value(input).map_err(|e| format!("invalid test case: {e}"))?;
    crate::test_case::save(input)
        .map(|c| json!(c))
        .map_err(|e| e.to_string())
}

/// Delete a test case (REST DELETE /test-cases/:id).
#[tauri::command]
fn test_case_delete(id: String) -> Result<Value, String> {
    crate::test_case::delete(&id).map_err(|e| e.to_string())
}

/// Assertion kinds the runner understands, for the editor's picker.
#[tauri::command]
fn test_case_kinds() -> Result<Value, String> {
    Ok(crate::test_case::kinds())
}

/// Run a case against a profile: set up environment, observe, assert, restore
/// (REST POST /profiles/:id/test-cases/:case_id/run).
#[tauri::command]
async fn test_case_run(profile_id: String, case_id: String) -> Result<Value, String> {
    crate::test_case::run(&profile_id, &case_id)
        .await
        .map_err(|e| e.to_string())
}

/// Run one case across several environments and compare the outcomes
/// (REST POST /test-cases/:case_id/run-matrix).
#[tauri::command]
async fn test_case_run_matrix(
    case_id: String,
    profile_ids: Vec<String>,
    timeout_ms: Option<u64>,
) -> Result<Value, String> {
    crate::test_case::run_matrix(
        &case_id,
        &crate::test_case::MatrixInput {
            profile_ids,
            timeout_ms,
        },
    )
    .await
    .map_err(|e| e.to_string())
}

/// Run a case once per variable combination (assertions may reference
/// `{{name}}`).
///
/// Orthogonal to the environment matrix: the matrix changes *where* the case
/// runs, variable sets change *what* it runs against.
#[tauri::command]
async fn test_case_run_vars(
    profile_id: String,
    case_id: String,
    var_sets: Option<Vec<std::collections::BTreeMap<String, String>>>,
    timeout_ms: Option<u64>,
) -> Result<Value, String> {
    crate::test_case::run_vars(&profile_id, &case_id, var_sets.as_ref(), timeout_ms)
        .await
        .map_err(|e| e.to_string())
}

/// Save a self-contained HTML report for a case (last run, optionally with a
/// matrix result) and return the file path (REST GET /test-cases/:id/report).
#[tauri::command]
fn test_case_report(case_id: String, matrix: Option<Value>) -> Result<Value, String> {
    crate::test_case::save_report(&case_id, matrix.as_ref()).map_err(|e| e.to_string())
}

// ---- interactive breakpoints ----

/// 断点规则（带命中数）+ 待决请求（REST GET /profiles/:id/breakpoint）。
#[tauri::command]
fn breakpoint_get(profile_id: String) -> Result<Value, String> {
    let rules = crate::fetch_intercept::list_breakpoint_rules(&profile_id);
    let holds = crate::fetch_intercept::list_holds(&profile_id);
    Ok(json!({
        "profile_id": profile_id,
        "rules": rules["rules"],
        "holds": holds["holds"],
        "count": holds["count"],
    }))
}

/// 整表替换断点规则（REST PUT /profiles/:id/breakpoint）。
#[tauri::command]
fn breakpoint_set_rules(profile_id: String, rules: Value) -> Result<Value, String> {
    let rules: Vec<crate::fetch_intercept::BreakpointRule> =
        serde_json::from_value(rules).map_err(|e| format!("invalid breakpoint rules: {e}"))?;
    crate::fetch_intercept::set_breakpoint_rules(&profile_id, rules).map_err(|e| e.to_string())
}

/// 新增 / 替换一条断点规则（REST POST /profiles/:id/breakpoint/rules）。
#[tauri::command]
fn breakpoint_upsert_rule(profile_id: String, rule: Value) -> Result<Value, String> {
    let rule: crate::fetch_intercept::BreakpointRule =
        serde_json::from_value(rule).map_err(|e| format!("invalid breakpoint rule: {e}"))?;
    crate::fetch_intercept::upsert_breakpoint_rule(&profile_id, rule).map_err(|e| e.to_string())
}

/// 删除一条断点规则（REST DELETE /profiles/:id/breakpoint/rules/:rule_id）。
#[tauri::command]
fn breakpoint_delete_rule(profile_id: String, rule_id: String) -> Result<Value, String> {
    crate::fetch_intercept::delete_breakpoint_rule(&profile_id, &rule_id).map_err(|e| e.to_string())
}

/// 清零命中计数（REST POST /profiles/:id/breakpoint/reset-hits）。
#[tauri::command]
fn breakpoint_reset_hits(profile_id: String, rule_id: Option<String>) -> Result<Value, String> {
    crate::fetch_intercept::reset_breakpoint_hits(&profile_id, rule_id).map_err(|e| e.to_string())
}

/// 试匹配：干跑一次规则表（REST POST /profiles/:id/breakpoint/test）。
#[tauri::command]
fn breakpoint_test(
    profile_id: String,
    url: String,
    method: Option<String>,
    resource_type: Option<String>,
    status: Option<u16>,
) -> Result<Value, String> {
    crate::fetch_intercept::bp_test(
        &profile_id,
        &url,
        method.as_deref().unwrap_or("GET"),
        resource_type.as_deref().unwrap_or(""),
        status,
    )
    .map_err(|e| e.to_string())
}

/// Release a parked request, optionally with edits (REST POST .../continue).
#[tauri::command]
fn breakpoint_continue(
    profile_id: String,
    key: String,
    url: Option<String>,
    method: Option<String>,
    headers: Option<std::collections::BTreeMap<String, String>>,
    post_data: Option<String>,
) -> Result<Value, String> {
    crate::fetch_intercept::bp_continue(&profile_id, &key, url, method, headers, post_data)
        .map_err(|e| e.to_string())
}

/// 响应侧放行（只能改状态码 + 响应头）(REST POST .../continue-response)。
#[tauri::command]
fn breakpoint_continue_response(
    profile_id: String,
    key: String,
    status: Option<u16>,
    headers: Option<std::collections::BTreeMap<String, String>>,
) -> Result<Value, String> {
    crate::fetch_intercept::bp_continue_response(&profile_id, &key, status, headers)
        .map_err(|e| e.to_string())
}

/// 响应侧整体伪造 (REST POST .../fulfill)。
#[tauri::command]
fn breakpoint_fulfill(
    profile_id: String,
    key: String,
    status: Option<u16>,
    headers: Option<std::collections::BTreeMap<String, String>>,
    body: String,
    mime: Option<String>,
) -> Result<Value, String> {
    crate::fetch_intercept::bp_fulfill(&profile_id, &key, status, headers, body, mime)
        .map_err(|e| e.to_string())
}

/// Fail a parked request (REST POST .../fail).
#[tauri::command]
fn breakpoint_fail(profile_id: String, key: String, reason: Option<String>) -> Result<Value, String> {
    crate::fetch_intercept::bp_fail(&profile_id, &key, reason).map_err(|e| e.to_string())
}

/// Release every parked request unchanged (REST POST .../continue-all).
#[tauri::command]
fn breakpoint_continue_all(profile_id: String) -> Result<Value, String> {
    crate::fetch_intercept::bp_continue_all(&profile_id).map_err(|e| e.to_string())
}

// ---- HAR import & session archives ----

/// Import a HAR document into the profile's capture buffer
/// (REST POST /profiles/:id/packets/import-har).
#[tauri::command]
fn packet_import_har(profile_id: String, har: Value) -> Result<Value, String> {
    crate::packet_capture::import_har(&profile_id, &har).map_err(|e| e.to_string())
}

/// Save the current capture as a named archive (REST POST /profiles/:id/packet-archives).
#[tauri::command]
fn packet_archive_save(profile_id: String, name: String) -> Result<Value, String> {
    crate::packet_capture::archive_save(&profile_id, &name).map_err(|e| e.to_string())
}

/// List saved archives (REST GET /packet-archives).
#[tauri::command]
fn packet_archive_list() -> Result<Value, String> {
    crate::packet_capture::archive_list().map_err(|e| e.to_string())
}

/// Load an archive into the profile's buffer, replacing it
/// (REST POST /profiles/:id/packet-archives/:name/load).
#[tauri::command]
fn packet_archive_load(profile_id: String, name: String) -> Result<Value, String> {
    crate::packet_capture::archive_load(&profile_id, &name).map_err(|e| e.to_string())
}

/// Delete an archive (REST DELETE /packet-archives/:name).
#[tauri::command]
fn packet_archive_delete(name: String) -> Result<Value, String> {
    crate::packet_capture::archive_delete(&name).map_err(|e| e.to_string())
}

/// List engine-level init scripts for a profile (REST GET /init-scripts).
#[tauri::command]
fn init_scripts_list(profile_id: String) -> Result<Value, String> {
    crate::cdp_min::list_init_scripts(&profile_id).map_err(|e| e.to_string())
}

/// Engine-level injection: runs now and on every future document; requires a
/// RUNNING profile with CDP (REST POST /init-scripts).
#[tauri::command]
async fn init_script_inject(profile_id: String, source: String) -> Result<Value, String> {
    crate::cdp_min::inject_init_script(&profile_id, &source)
        .await
        .map_err(|e| e.to_string())
}

/// Stop injecting the init script at `index` (REST DELETE /init-scripts/:index).
#[tauri::command]
fn init_script_remove(profile_id: String, index: usize) -> Result<Value, String> {
    crate::cdp_min::remove_init_script(&profile_id, index).map_err(|e| e.to_string())
}

// ---- packet capture (抓包面板) ----

/// Capture targets for the packet console dropdown: profile ids with
/// in-memory records or persisted JSONL, newest first. Includes API /
/// temporary profiles that the profiles list hides (and profiles already
/// deleted on close — their captures survive until the launcher restarts).
#[tauri::command]
fn packet_targets() -> Result<Vec<String>, String> {
    Ok(crate::packet_capture::capture_targets())
}

/// Running and recently observed profiles for the lightweight traffic panel.
#[tauri::command]
fn traffic_stats_targets() -> Result<Vec<String>, String> {
    Ok(crate::traffic_stats::capture_targets())
}

#[tauri::command]
fn traffic_stats_status(profile_id: String) -> Value {
    crate::traffic_stats::status(&profile_id)
}

#[tauri::command]
fn traffic_stats_start(profile_id: String) -> Result<Value, String> {
    crate::traffic_stats::start(&profile_id).map_err(|e| e.to_string())
}

#[tauri::command]
fn traffic_stats_stop(profile_id: String) -> Value {
    crate::traffic_stats::stop(&profile_id)
}

#[tauri::command]
fn traffic_stats_start_all() -> Value {
    crate::traffic_stats::start_all()
}

#[tauri::command]
fn traffic_stats_stop_all() -> Value {
    crate::traffic_stats::stop_all()
}

#[tauri::command]
fn traffic_stats_clear(profile_id: String) -> Value {
    crate::traffic_stats::clear(&profile_id)
}

/// Capture status for a profile (worker alive, ring buffer size, config).
/// Mirrors REST GET /profiles/:id/packets/status.
#[tauri::command]
fn packet_status(profile_id: String) -> Result<Value, String> {
    Ok(crate::packet_capture::status(&profile_id))
}

/// Apply a partial capture-config patch and restart the worker (REST
/// POST /profiles/:id/packets/capture). Accepts any subset of
/// { enabled, body_capture, max_body_bytes, persist, filter_urls,
///   capture_types, skip_data, buffer_size }.
#[tauri::command]
fn packet_configure(profile_id: String, patch: Value) -> Result<Value, String> {
    let patch: crate::packet_capture::PacketCapturePatch =
        serde_json::from_value(patch).map_err(|e| format!("invalid capture config: {e}"))?;
    crate::packet_capture::configure(&profile_id, &patch).map_err(|e| e.to_string())
}

/// List captured packets, newest first, with optional filters (REST
/// GET /profiles/:id/packets). `kind` maps to the record's resource type.
#[tauri::command]
fn packet_list(profile_id: String, query: Option<crate::packet_capture::PacketQuery>) -> Result<Value, String> {
    let q = query.unwrap_or_default();
    Ok(crate::packet_capture::list_query(&profile_id, &q))
}

/// One full capture record incl. headers + body (REST GET /profiles/:id/packets/:pid).
#[tauri::command]
fn packet_get(profile_id: String, id: String) -> Result<Value, String> {
    crate::packet_capture::get(&profile_id, &id).map_err(|e| e.to_string())
}

/// P3：本地结构化解码一条记录的响应体（REST
/// GET /profiles/:id/packets/:pid/decoded）。纯本地，不联网。
#[tauri::command]
fn packet_decode(profile_id: String, id: String) -> Result<Value, String> {
    crate::packet_capture::decode(&profile_id, &id).map_err(|e| e.to_string())
}

/// P4：全量口径的流量聚合（REST GET /profiles/:id/packets/aggregate?by=host）。
#[tauri::command]
fn packet_aggregate(profile_id: String, by: String) -> Result<Value, String> {
    crate::packet_capture::aggregate(&profile_id, &by).map_err(|e| e.to_string())
}

/// AI protocol analysis of one or more captured packets (REST
/// POST /profiles/:id/packets/analyze). Requires the opt-in setting.
#[tauri::command]
async fn packet_analyze(
    profile_id: String,
    packet_ids: Vec<String>,
    question: Option<String>,
) -> Result<Value, String> {
    crate::packet_ai::analyze(
        &profile_id,
        &crate::packet_ai::AnalyzeInput { packet_ids, question },
    )
    .await
    .map_err(|e| e.to_string())
}

/// Empty the in-memory buffer and delete the profile's JSONL (REST
/// DELETE /profiles/:id/packets).
#[tauri::command]
fn packet_clear(profile_id: String) -> Result<Value, String> {
    Ok(crate::packet_capture::clear(&profile_id))
}

/// Captured WebSocket / SSE frames, oldest first
/// (REST GET /profiles/:id/ws-frames).
///
/// 参数收敛成 `FrameQuery`（与 `packet_list` 一致）：REST 与 Tauri 两个入口
/// 共用同一个结构，`before_seq` / `limit` / `ws_id` / `direction` / `url` 的
/// 字段名不可能漂移。
#[tauri::command]
fn packet_frames(
    profile_id: String,
    query: Option<crate::packet_capture::FrameQuery>,
) -> Result<Value, String> {
    Ok(crate::packet_capture::list_frames(
        &profile_id,
        &query.unwrap_or_default(),
    ))
}

/// Load the tail of the profile's persisted JSONL into the in-memory buffer so
/// history is searchable like live traffic (REST
/// POST /profiles/:id/packets/load-persisted).
#[tauri::command]
fn packet_load_persisted(profile_id: String, limit: Option<usize>) -> Result<Value, String> {
    crate::packet_capture::load_persisted(&profile_id, limit).map_err(|e| format!("{e:#}"))
}

/// Drop every captured frame (REST DELETE /profiles/:id/ws-frames).
#[tauri::command]
fn packet_frames_clear(profile_id: String) -> Result<Value, String> {
    Ok(crate::packet_capture::clear_frames(&profile_id))
}

/// Export captured packets to a HAR 1.2 document (REST
/// GET /profiles/:id/packets/export.har). Returns pretty-printed JSON.
#[tauri::command]
fn packet_export_har(profile_id: String) -> Result<String, String> {
    let har = crate::packet_capture::export_har(&profile_id).map_err(|e| e.to_string())?;
    serde_json::to_string_pretty(&har).map_err(|e| e.to_string())
}

/// Write a HAR 1.2 export of the captured packets to an absolute path picked
/// by the user (mirrors cookies_export_to_file); returns bytes written.
#[tauri::command]
fn packet_export_har_to_file(profile_id: String, path: String) -> Result<usize, String> {
    let har = crate::packet_capture::export_har(&profile_id).map_err(|e| e.to_string())?;
    let text = serde_json::to_string_pretty(&har).map_err(|e| e.to_string())?;
    let p = std::path::Path::new(&path);
    if let Some(parent) = p.parent() {
        let _ = std::fs::create_dir_all(parent);
    }
    std::fs::write(p, text.as_bytes()).map_err(|e| format!("write {path}: {e}"))?;
    Ok(text.len())
}

/// 多格式导出（har / jsonl / csv / urls），按口径（全部 / 当前筛选 / 仅选中）
/// 流式写到用户选定的路径。REST 走 `POST /profiles/:id/packets/export`。
///
/// 为什么不是「每格式一个命令」：真正会出错的是口径、脱敏、体量这三件事，
/// 所以它们是参数；格式只是最后那个 `match`。
///
/// `async`：几百 MB 的导出要写一阵，同步命令跑在主线程上会把界面冻住。
#[tauri::command]
#[allow(clippy::too_many_arguments)]
async fn packet_export(
    profile_id: String,
    path: String,
    format: String,
    scope: String,
    query: Option<Value>,
    ids: Option<Vec<String>>,
    bodies: Option<bool>,
    redact: Option<bool>,
    dedupe: Option<bool>,
) -> Result<Value, String> {
    let q: Option<crate::packet_capture::PacketQuery> = match query {
        Some(v) if !v.is_null() => {
            Some(serde_json::from_value(v).map_err(|e| format!("invalid query: {e}"))?)
        }
        _ => None,
    };
    let opts = crate::packet_capture::ExportOptions {
        bodies: bodies.unwrap_or(true),
        redact: redact.unwrap_or(true),
        dedupe: dedupe.unwrap_or(false),
    };
    crate::packet_capture::export_to_file(
        &profile_id,
        &path,
        &format,
        &scope,
        q.as_ref(),
        ids.as_deref(),
        &opts,
    )
    .map_err(|e| e.to_string())
}

/// 导出前的体量预估：与 `packet_export` 同口径、同序列化，只累计字节数不落盘。
/// 界面上的「约 N MB」以前是前端拿传输字节乘系数估的，与实际写出体积差十几倍。
///
/// `async`：大缓冲区要把每条记录都过一遍，别在主线程上做。
#[tauri::command]
#[allow(clippy::too_many_arguments)]
async fn packet_export_estimate(
    profile_id: String,
    format: String,
    scope: String,
    query: Option<Value>,
    ids: Option<Vec<String>>,
    bodies: Option<bool>,
    redact: Option<bool>,
    dedupe: Option<bool>,
) -> Result<Value, String> {
    let q: Option<crate::packet_capture::PacketQuery> = match query {
        Some(v) if !v.is_null() => {
            Some(serde_json::from_value(v).map_err(|e| format!("invalid query: {e}"))?)
        }
        _ => None,
    };
    let opts = crate::packet_capture::ExportOptions {
        bodies: bodies.unwrap_or(true),
        redact: redact.unwrap_or(true),
        dedupe: dedupe.unwrap_or(false),
    };
    crate::packet_capture::estimate_export(
        &profile_id,
        &format,
        &scope,
        q.as_ref(),
        ids.as_deref(),
        &opts,
    )
    .map_err(|e| e.to_string())
}

/// 按抓包范围导出 Cookie（`json` / `netscape` / `header`）。
///
/// 范围口径与 `packet_export` 完全一致（全部 / 当前筛选 / 仅选中），但**值的
/// 来源不同**：这里读的是该环境的 Cookies 库（解密后的全量快照，带
/// domain/path/expires/httpOnly/sameSite），不是抓包记录里的 `Cookie` 头。
/// 后者在采集期就可能被 `redact_sensitive` 遮成 `********`，而且只有「那一次
/// 请求发出去的那几个」，拿不到完整 Cookie。
///
/// `async`：解密整库 + SQLite 读盘，别占主线程。
#[tauri::command]
#[allow(clippy::too_many_arguments)]
async fn packet_export_cookies(
    profile_id: String,
    path: String,
    format: String,
    scope: String,
    query: Option<Value>,
    ids: Option<Vec<String>>,
) -> Result<Value, String> {
    let q: Option<crate::packet_capture::PacketQuery> = match query {
        Some(v) if !v.is_null() => {
            Some(serde_json::from_value(v).map_err(|e| format!("invalid query: {e}"))?)
        }
        _ => None,
    };
    crate::packet_cookies::export_to_file(
        &profile_id,
        &path,
        &format,
        &scope,
        q.as_ref(),
        ids.as_deref(),
    )
    .map_err(|e| e.to_string())
}

/// Generic UTF-8 text file write for frontend exports (accounts CSV/JSON,
/// replay code, import template CSV, …). The Tauri WebView silently drops
/// blob anchor downloads (`<a download>`), so every export must go through
/// a save dialog + this command instead. Returns bytes written.
#[tauri::command]
fn write_text_file(path: String, contents: String) -> Result<usize, String> {
    let p = std::path::Path::new(&path);
    if let Some(parent) = p.parent() {
        let _ = std::fs::create_dir_all(parent);
    }
    std::fs::write(p, contents.as_bytes()).map_err(|e| format!("write {path}: {e}"))?;
    Ok(contents.len())
}

// ---- Protocol replay (协议重放器) ----

/// All replay templates, newest first (REST GET /replays).
#[tauri::command]
fn replay_list() -> Result<Vec<crate::packet_replay::ReplayTemplate>, String> {
    crate::packet_replay::list().map_err(|e| e.to_string())
}

/// One replay template by id (REST GET /replays/:id).
#[tauri::command]
fn replay_get(id: String) -> Result<crate::packet_replay::ReplayTemplate, String> {
    crate::packet_replay::get(&id).map_err(|e| e.to_string())
}

/// Create or update a replay template (REST POST/PUT /replays).
#[tauri::command]
fn replay_save(input: crate::packet_replay::ReplayTemplateInput) -> Result<crate::packet_replay::ReplayTemplate, String> {
    crate::packet_replay::save_entry(input).map_err(|e| e.to_string())
}

/// Delete a replay template (REST DELETE /replays/:id).
#[tauri::command]
fn replay_delete(id: String) -> Result<bool, String> {
    crate::packet_replay::delete(&id).map_err(|e| e.to_string())
}

/// 抓包 → 一键存模板: import a captured packet as a new replay template.
#[tauri::command]
fn replay_import_from_packet(profile_id: String, packet_id: String, name: String) -> Result<crate::packet_replay::ReplayTemplate, String> {
    crate::packet_replay::from_packet(&profile_id, &packet_id, &name).map_err(|e| e.to_string())
}

/// Replay a template inside the profile's own page session. The request
/// leaves through the environment's real Chromium network stack, so TLS/JA3
/// fingerprint, proxy, header order and the profile's cookie jar are all the
/// profile's own (指纹/代理/登录态三件套).
#[tauri::command]
async fn replay_run(profile_id: String, template_id: String, overrides: Option<crate::packet_replay::ReplayOverrides>) -> Result<Value, String> {
    let overrides = overrides.unwrap_or_default();
    crate::packet_replay::run(&profile_id, &template_id, &overrides)
        .await
        .map_err(|e| e.to_string())
}

/// Batch replay over a list of variable/header overrides (多账号 / 按变量循环).
#[tauri::command]
async fn replay_run_batch(
    profile_id: String,
    template_id: String,
    items: Vec<crate::packet_replay::ReplayOverrides>,
    stop_on_error: bool,
) -> Result<Value, String> {
    crate::packet_replay::run_batch(&profile_id, &template_id, items, stop_on_error)
        .await
        .map_err(|e| e.to_string())
}

/// Ad-hoc replay without a template (agent / MCP quick path), same
/// 三件套 protection as template replay.
#[tauri::command]
async fn replay_inline(
    profile_id: String,
    method: String,
    url: String,
    headers: Option<std::collections::BTreeMap<String, String>>,
    body: Option<String>,
    vars: Option<std::collections::BTreeMap<String, Value>>,
    timeout_ms: Option<u64>,
) -> Result<Value, String> {
    crate::packet_replay::replay_inline(
        &profile_id,
        &method,
        &url,
        headers.unwrap_or_default(),
        body,
        vars.unwrap_or_default(),
        timeout_ms.unwrap_or(30_000),
    )
    .await
    .map_err(|e| e.to_string())
}

/// Export a template as curl or Python code (投喂开发者).
#[tauri::command]
fn replay_export_code(template_id: String, lang: String) -> Result<String, String> {
    crate::packet_replay::export_code(&template_id, &lang).map_err(|e| e.to_string())
}
// ---- Automation API ----

/// API connection info: base URL + permanent Bearer JWT (no raw key exposed).
#[tauri::command]
fn api_info() -> Result<Value, String> {
    let s = settings::ensure_secret().map_err(|e| e.to_string())?;
    let token = api::long_lived_token(&s.api_secret, s.api_token_ttl)?;
    Ok(serde_json::json!({
        "enabled": s.api_enabled,
        "port": s.api_port,
        "base_url": format!("http://127.0.0.1:{}", s.api_port),
        "token": token,
        "ttl_days": ((s.api_token_ttl + 86_399) / 86_400).max(1),
    }))
}

/// Rotate API secret; live-swap on running server invalidates prior tokens.
#[tauri::command]
fn api_regenerate_token() -> Result<Value, String> {
    let s = settings::update(|s| {
        s.api_secret = format!(
            "{}{}",
            uuid::Uuid::new_v4().simple(),
            uuid::Uuid::new_v4().simple()
        );
        Ok(s.clone())
    })
    .map_err(|e| e.to_string())?;
    api::set_secret(&s.api_secret);
    let token = api::long_lived_token(&s.api_secret, s.api_token_ttl)?;
    Ok(serde_json::json!({
        "enabled": s.api_enabled,
        "port": s.api_port,
        "base_url": format!("http://127.0.0.1:{}", s.api_port),
        "token": token,
        "ttl_days": ((s.api_token_ttl + 86_399) / 86_400).max(1),
    }))
}
// ---- API Key 管理 (long-lived scoped keys) ----

/// All stored keys, client-facing shape (no hash, no secret).
#[tauri::command]
fn api_keys_list() -> Result<Vec<Value>, String> {
    let keys = api_keys::list().map_err(|e| e.to_string())?;
    Ok(keys.iter().map(api_keys::public_view).collect())
}

/// Create a key; the reply carries the single-use plaintext secret.
#[tauri::command]
fn api_keys_create(
    name: String,
    permissions: Vec<String>,
    project_id: Option<String>,
    expires_in_secs: Option<u64>,
) -> Result<Value, String> {
    let (key, secret) = api_keys::create(api_keys::CreateReq {
        name,
        permissions,
        project_id,
        expires_in_secs,
    })
    .map_err(|e| e.to_string())?;
    let mut view = api_keys::public_view(&key);
    if let Value::Object(m) = &mut view {
        m.insert("secret".into(), Value::String(secret));
    }
    Ok(view)
}

/// Patch mutable fields. Tauri passes `undefined` as the outer `None` (leave
/// untouched) and an explicit JSON `null` as `Some(Value::Null)` (clear), so
/// both directions are expressible from the UI.
#[tauri::command]
fn api_keys_update(
    id: String,
    name: Option<String>,
    permissions: Option<Vec<String>>,
    project_id: Option<Value>,
    expires_at: Option<Value>,
    enabled: Option<bool>,
) -> Result<Value, String> {
    let project_id = project_id.map(|v| match v {
        Value::Null => None,
        Value::String(s) => Some(s),
        other => Some(other.to_string()),
    });
    let expires_at = expires_at.map(|v| match v {
        Value::Null => None,
        Value::Number(n) => n.as_u64(),
        Value::String(s) => s.parse::<u64>().ok(),
        _ => None,
    });
    let key = api_keys::update(&id, name, permissions, project_id, expires_at, enabled)
        .map_err(|e| e.to_string())?;
    Ok(api_keys::public_view(&key))
}

/// Delete a key row (stops working immediately).
#[tauri::command]
fn api_keys_delete(id: String) -> Result<bool, String> {
    api_keys::delete(&id).map_err(|e| e.to_string())
}

/// Rotate the secret of an existing key; keeps id/name/scope. Returns the row
/// plus the single-use plaintext secret.
#[tauri::command]
fn api_keys_rotate(id: String) -> Result<Value, String> {
    let (key, secret) = api_keys::rotate(&id).map_err(|e| e.to_string())?;
    let mut view = api_keys::public_view(&key);
    if let Value::Object(m) = &mut view {
        m.insert("secret".into(), Value::String(secret));
    }
    Ok(view)
}

#[cfg_attr(mobile, tauri::mobile_entry_point)]
/// Bring the main window back from the tray / minimized state and focus it.
fn show_main_window(app: &tauri::AppHandle) {
    use tauri::Manager;
    if let Some(w) = app.get_webview_window("main") {
        let _ = w.show();
        let _ = w.unminimize();
        let _ = w.set_focus();
    }
}


// ---- Accounts (账号池) ----

#[tauri::command]
fn accounts_list() -> Result<Vec<accounts::AccountEntry>, String> {
    accounts::list().map_err(|e| e.to_string())
}

#[tauri::command]
fn account_save(entry: accounts::AccountEntry) -> Result<accounts::AccountEntry, String> {
    let out = accounts::save_entry(entry).map_err(|e| e.to_string())?;
    crate::notify_store_changed("accounts");
    Ok(out)
}

#[tauri::command]
fn account_delete(id: String) -> Result<(), String> {
    accounts::delete(&id).map_err(|e| e.to_string())?;
    crate::notify_store_changed("accounts");
    Ok(())
}

/// Register an account straight from an existing profile (carries over its
/// proxy and takes a first cookie snapshot).
#[tauri::command]
fn account_import_from_profile(
    profile_id: String,
    platform: Option<String>,
) -> Result<accounts::AccountEntry, String> {
    let out = accounts::import_from_profile(&profile_id, platform.as_deref())
        .map_err(|e| e.to_string())?;
    crate::notify_store_changed("accounts");
    Ok(out)
}

/// Cheap login-state signal: count the bound profile's cookies and mark
/// ok / empty / no_profile.
#[tauri::command]
fn account_check_cookies(id: String) -> Result<accounts::AccountEntry, String> {
    accounts::check_cookies(&id).map_err(|e| e.to_string())
}

#[tauri::command]
fn accounts_batch_set_status(
    current_status: Option<String>,
    platform: Option<String>,
    new_status: String,
) -> Result<usize, String> {
    let n = accounts::batch_set_status(
        current_status.as_deref(),
        platform.as_deref(),
        &new_status,
    )
    .map_err(|e| e.to_string())?;
    crate::notify_store_changed("accounts");
    Ok(n)
}

#[tauri::command]
fn accounts_stats() -> Result<serde_json::Value, String> {
    accounts::stats().map_err(|e| e.to_string())
}

// ---- SMS verification-code center (接码中心) ----

#[tauri::command]
fn sms_settings_get() -> Result<settings::SmsPrefs, String> {
    sms::settings_get().map_err(|e| e.to_string())
}

#[tauri::command]
fn sms_settings_set(prefs: settings::SmsPrefs) -> Result<settings::SmsPrefs, String> {
    sms::settings_set(prefs).map_err(|e| e.to_string())
}

#[tauri::command]
async fn sms_profile() -> Result<serde_json::Value, String> {
    sms::profile().await.map_err(|e| e.to_string())
}

#[tauri::command]
async fn sms_prices(country: String, product: String) -> Result<serde_json::Value, String> {
    sms::prices(&country, &product).await.map_err(|e| e.to_string())
}

#[tauri::command]
async fn sms_order(country: String, operator: String, product: String) -> Result<sms::SmsOrder, String> {
    sms::order(&country, &operator, &product).await.map_err(|e| e.to_string())
}

#[tauri::command]
async fn sms_check(id: String) -> Result<sms::SmsOrder, String> {
    sms::check(&id).await.map_err(|e| e.to_string())
}

#[tauri::command]
async fn sms_finish(id: String) -> Result<sms::SmsOrder, String> {
    sms::finish(&id).await.map_err(|e| e.to_string())
}

#[tauri::command]
async fn sms_cancel(id: String) -> Result<sms::SmsOrder, String> {
    sms::cancel(&id).await.map_err(|e| e.to_string())
}

#[tauri::command]
fn sms_history() -> Result<Vec<sms::SmsOrder>, String> {
    sms::history().map_err(|e| e.to_string())
}

#[tauri::command]
async fn sms_countries() -> Result<Vec<sms::SmsCountry>, String> {
    sms::countries().await.map_err(|e| e.to_string())
}

#[tauri::command]
async fn sms_products(country: String, operator: String) -> Result<Vec<sms::SmsProduct>, String> {
    sms::products(&country, &operator).await.map_err(|e| e.to_string())
}

#[tauri::command]
fn sms_delete(id: String) -> Result<(), String> {
    sms::delete(&id).map_err(|e| e.to_string())?;
    crate::notify_store_changed("sms");
    Ok(())
}

// ---- Captcha pipeline (验证码闭环 · 打码平台) ----

#[tauri::command]
fn captcha_providers() -> Result<Vec<captcha::ProviderInfo>, String> {
    Ok(captcha::provider_infos())
}

#[tauri::command]
fn captcha_prefs_get() -> Result<captcha::CaptchaPrefsView, String> {
    captcha::prefs_view().map_err(|e| e.to_string())
}

#[tauri::command]
fn captcha_prefs_set(
    input: captcha::CaptchaPrefsInput,
) -> Result<captcha::CaptchaPrefsView, String> {
    captcha::update_prefs(input).map_err(|e| e.to_string())
}

#[tauri::command]
async fn captcha_solve(task: captcha::CaptchaTask) -> Result<captcha::CaptchaResult, String> {
    captcha::solve(&task).await.map_err(|e| e.to_string())
}

#[tauri::command]
async fn captcha_test(
    provider_id: String,
    task: captcha::CaptchaTask,
) -> Result<captcha::CaptchaResult, String> {
    captcha::test(&provider_id, &task).await.map_err(|e| e.to_string())
}

// ---- Local captcha checkbox helper (本地勾选助手) ----

#[tauri::command]
async fn captcha_local_click(
    req: captcha_local::LocalClickRequest,
) -> Result<captcha_local::LocalClickOutcome, String> {
    captcha_local::click(req).await.map_err(|e| e.to_string())
}

#[tauri::command]
async fn captcha_local_template_create(
    req: captcha_local::TemplateCreateRequest,
) -> Result<serde_json::Value, String> {
    captcha_local::create_template(req).await.map_err(|e| e.to_string())
}

#[tauri::command]
fn captcha_local_templates() -> Result<Vec<serde_json::Value>, String> {
    captcha_local::list_templates().map_err(|e| e.to_string())
}

// ---- Automation scripts (自动化脚本引擎) ----

#[tauri::command]
fn scripts_list() -> Result<Vec<scripts::Script>, String> {
    scripts::list().map_err(|e| e.to_string())
}

/// Create (id = None) or update (id = Some) a script.
#[tauri::command]
fn script_save(
    input: scripts::ScriptInput,
    id: Option<String>,
) -> Result<scripts::Script, String> {
    let mut input = input;
    if let Some(id) = id {
        if !id.is_empty() {
            input.id = id;
        }
    }
    let script = scripts::save_entry(input).map_err(|e| e.to_string())?;
    crate::notify_store_changed("scripts");
    Ok(script)
}

#[tauri::command]
fn script_delete(id: String) -> Result<bool, String> {
    let removed = scripts::delete(&id).map_err(|e| e.to_string())?;
    crate::notify_store_changed("scripts");
    Ok(removed)
}

/// Start a script on one profile. Returns whether it started.
#[tauri::command]
fn script_run(profile_id: String, script_id: String, headless: Option<bool>) -> Result<bool, String> {
    scripts::start(&profile_id, &script_id, headless.unwrap_or(false)).map_err(|e| e.to_string())
}

#[tauri::command]
fn script_stop(profile_id: String) -> Result<bool, String> {
    Ok(scripts::stop(&profile_id))
}

#[tauri::command]
fn script_status(profile_id: String) -> Result<Option<scripts::RunState>, String> {
    Ok(scripts::status(&profile_id))
}

#[tauri::command]
fn script_running() -> Result<Vec<String>, String> {
    Ok(scripts::running_ids())
}

/// Start the visual recorder on a profile.
#[tauri::command]
async fn script_record_start(profile_id: String) -> Result<(), String> {
    scripts::record_start(&profile_id).await.map_err(|e| e.to_string())
}

/// Stop the recorder and return the generated steps.
#[tauri::command]
async fn script_record_stop(profile_id: String) -> Result<Vec<scripts::Step>, String> {
    scripts::record_stop(&profile_id).await.map_err(|e| e.to_string())
}

#[tauri::command]
fn script_record_status(profile_id: String) -> Result<Option<scripts::RecordingInfo>, String> {
    Ok(scripts::record_status(&profile_id))
}

/// Run one step against a running profile (editor "test" button).
#[tauri::command]
async fn script_test_step(profile_id: String, step: scripts::Step) -> Result<serde_json::Value, String> {
    scripts::test_step(&profile_id, &step).await.map_err(|e| e.to_string())?;
    Ok(serde_json::json!({ "ok": true }))
}
// ---- Fingerprint templates (指纹模板库) ----

#[tauri::command]
fn fingerprint_template_list() -> Result<Vec<serde_json::Value>, String> {
    fingerprint_templates::summary_list().map_err(|e| e.to_string())
}

#[tauri::command]
fn fingerprint_template_save(
    entry: fingerprint_templates::FingerprintTemplate,
) -> Result<fingerprint_templates::FingerprintTemplate, String> {
    fingerprint_templates::save_entry(entry).map_err(|e| e.to_string())
}

/// Save a profile's tuned fingerprint as a reusable template.
#[tauri::command]
fn fingerprint_template_save_from_profile(
    profile_id: String,
    label: String,
    notes: Option<String>,
) -> Result<fingerprint_templates::FingerprintTemplate, String> {
    fingerprint_templates::save_from_profile(&profile_id, &label, notes.as_deref().unwrap_or(""))
        .map_err(|e| e.to_string())
}

#[tauri::command]
fn fingerprint_template_delete(id: String) -> Result<(), String> {
    fingerprint_templates::delete(&id).map_err(|e| e.to_string())
}

/// Build a fresh profile from a saved fingerprint template.
#[tauri::command]
fn profile_create_from_fingerprint_template(
    template_id: String,
) -> Result<profile::ProfileMeta, String> {
    create_from_fingerprint_template_core(None, &template_id)
}

/// Batch-apply a saved fingerprint template to N fresh profiles.
#[tauri::command]
fn profile_create_batch_from_fingerprint_template(
    template_id: String,
    count: u32,
    name_prefix: Option<String>,
) -> Result<Vec<profile::ProfileMeta>, String> {
    create_batch_from_fingerprint_template_core(
        None,
        &template_id,
        count,
        name_prefix.as_deref(),
    )
}

// ---- Projects (项目：共享缓存 + 绑指纹模板) ----

/// Compact project list for the UI cards.
#[tauri::command]
fn projects_list() -> Result<Vec<serde_json::Value>, String> {
    projects::summary_list().map_err(|e| e.to_string())
}

/// Full project list enriched with live stats (cache size, running profiles,
/// effective shard count) so the UI can show capacity adapting to concurrency.
#[tauri::command]
fn projects_stats() -> Result<Vec<serde_json::Value>, String> {
    let list = projects::list().map_err(|e| e.to_string())?;
    Ok(list
        .into_iter()
        .map(|p| {
            let cache_mb = projects::cache_bytes(&p.id) as f64 / (1024.0 * 1024.0);
            // 项目共享 HTTP 缓存的真实命中统计（CDP fromDiskCache 归因）：
            // 本会话（内存）+ 累计（文件）合并视图。
            let http_cache = http_cache_stats::project_stats(&p.id);
            json!({
                "id": p.id,
                "name": p.name,
                "notes": p.notes,
                "fingerprint_template_id": p.fingerprint_template_id,
                "save_data": p.save_data,
                "max_concurrency": p.max_concurrency,
                "cache_budget_mb": p.cache_budget_mb,
                "cache_mb": (cache_mb * 100.0).round() / 100.0,
                "http_cache": http_cache,
                "running": projects::running_count(&p.id),
                "profiles": projects::profile_count(&p.id),
                "effective_shards": projects::effective_shards(&p.id),
                "ttl_seconds": p.ttl_seconds,
                "last_touched_at": p.last_touched_at,
                "created_at": p.created_at,
                "updated_at": p.updated_at,
            })
        })
        .collect())
}

#[tauri::command]
fn projects_get(id: String) -> Result<Option<projects::Project>, String> {
    projects::get(&id).map_err(|e| e.to_string())
}

#[tauri::command]
fn projects_save(entry: projects::Project) -> Result<projects::Project, String> {
    let out = projects::save_entry(entry).map_err(|e| e.to_string())?;
    crate::notify_store_changed("projects");
    Ok(out)
}

#[tauri::command]
fn projects_delete(id: String) -> Result<(), String> {
    projects::delete(&id).map_err(|e| e.to_string())?;
    crate::notify_store_changed("projects");
    // Detaching may have re-tagged profiles under the deleted project.
    crate::notify_store_changed("profiles");
    Ok(())
}

/// Global public-asset cache stats: cross-project shared disk cache for
/// whitelisted public CDN static resources (hits/misses/saved bytes/disk size).
#[tauri::command]
fn projects_cache_stats() -> Result<serde_json::Value, String> {
    Ok(public_cache::stats())
}

/// Drop the entire global public-asset cache (frees disk; does not touch any
/// project cache). Returns the freed byte count.
#[tauri::command]
fn projects_cache_clear() -> Result<serde_json::Value, String> {
    let freed = public_cache::clear().map_err(|e| e.to_string())?;
    public_cache::reset_counters();
    Ok(serde_json::json!({ "ok": true, "freed_bytes": freed }))
}

/// Wipe one project's shared HTTP cache (every shard). Refused while any
/// profile of the project is running; resets the cumulative hit-rate stats.
#[tauri::command]
fn projects_cache_clear_project(id: String) -> Result<serde_json::Value, String> {
    let freed = projects::clear_cache(&id).map_err(|e| e.to_string())?;
    Ok(serde_json::json!({ "ok": true, "freed_bytes": freed }))
}

/// File-level view of a project's shared HTTP cache (Chromium blockfile:
/// shard / path / bytes / modified — entry URLs are not recoverable here).
#[tauri::command]
fn projects_cache_files(id: String) -> Result<serde_json::Value, String> {
    projects::cache_files(&id).map_err(|e| e.to_string())
}

/// URL-level listing of the global public-asset cache (meta only). `q`
/// filters by case-insensitive URL substring.
#[tauri::command]
fn projects_cache_entries(q: Option<String>) -> Result<serde_json::Value, String> {
    let entries = public_cache::entries(q.as_deref().map(str::trim).filter(|s| !s.is_empty()))
        .map_err(|e| e.to_string())?;
    Ok(serde_json::json!({ "count": entries.len(), "entries": entries }))
}

/// Bind/unbind a profile to a project (None clears). The profile's next launch
/// then shares the project cache directory.
#[tauri::command]
fn profile_set_project(profile_id: String, project_id: Option<String>) -> Result<(), String> {
    let (resolved, created) = projects::resolve(project_id.as_deref(), None, None)
        .map_err(|e| e.to_string())?;
    if created {
        crate::notify_store_changed("projects");
    }
    profile::set_project(&profile_id, resolved.as_deref()).map_err(|e| e.to_string())?;
    crate::notify_store_changed("profiles");
    Ok(())
}

/// One-step "add N fresh profiles to a project": applies the bound fingerprint
/// template (or a fresh random fingerprint when unbound) + project data-saver.
#[tauri::command]
fn profile_create_in_project(
    project_id: String,
    count: u32,
    name_prefix: Option<String>,
) -> Result<Vec<profile::ProfileMeta>, String> {
    create_in_project_core(None, &project_id, count, name_prefix.as_deref(), None)
}
/// 项目模板克隆: 把一个调好的项目 (指纹模板 + 省流默认 + 并发/缓存预算 + TTL,
/// 可选连同其 profiles) 复制成 N 个新项目; 缓存目录不复制, 各克隆从空缓存起步.
#[tauri::command]
fn projects_clone(
    id: String,
    count: Option<u32>,
    name_prefix: Option<String>,
    ttl_seconds: Option<u64>,
    clone_profiles: Option<bool>,
) -> Result<Vec<projects::Project>, String> {
    let out = projects::clone_project(
        &id,
        name_prefix.as_deref(),
        count.unwrap_or(1),
        ttl_seconds,
        clone_profiles.unwrap_or(false),
    )
    .map_err(|e| e.to_string())?;
    crate::notify_store_changed("projects");
    if clone_profiles.unwrap_or(false) {
        crate::notify_store_changed("profiles");
    }
    Ok(out)
}
/// 项目健康分快照 (最近一次指纹一致性巡检)。
#[tauri::command]
fn projects_health(project_id: String) -> Result<serde_json::Value, String> {
    Ok(crate::project_health::get_snapshot(&project_id).unwrap_or_else(|| {
        serde_json::json!({"project_id": project_id, "checked": false})
    }))
}

/// 对项目内正在运行的 profile 实时跑一次指纹一致性巡检并更新快照。
#[tauri::command]
async fn projects_health_check(project_id: String) -> Result<serde_json::Value, String> {
    crate::project_health::run_check(&project_id)
        .await
        .map_err(|e| e.to_string())
}

// ---- UI-level replay (UI 级操作录制回放) ----
// Record a login / signup flow once (CDP input instrumentation), save it as a
// reusable UI replay, then replay the identical steps in every window of a
// project — batch registration / account warming with the shared cache
// hitting on every run.

/// All saved UI replays, newest first.
#[tauri::command]
fn ui_replays_list() -> Result<Vec<serde_json::Value>, String> {
    crate::ui_replay::list()
        .map(|v| v.iter().map(|r| crate::ui_replay::as_value(r)).collect())
        .map_err(|e| e.to_string())
}

/// Create or update a UI replay (empty id = new).
#[tauri::command]
fn ui_replays_save(input: ui_replay::UiReplayInput) -> Result<ui_replay::UiReplay, String> {
    let out = crate::ui_replay::save_entry(input).map_err(|e| e.to_string())?;
    crate::notify_store_changed("ui_replays");
    Ok(out)
}

#[tauri::command]
fn ui_replays_delete(id: String) -> Result<bool, String> {
    let removed = crate::ui_replay::delete(&id).map_err(|e| e.to_string())?;
    if removed {
        crate::notify_store_changed("ui_replays");
    }
    Ok(removed)
}

/// Start recording a flow on a live profile (launches a headed CDP window
/// when the profile is not running yet).
#[tauri::command]
async fn ui_replay_record_start(profile_id: String) -> Result<(), String> {
    crate::ui_replay::record_start(&profile_id)
        .await
        .map_err(|e| e.to_string())
}

/// Recording session status for a profile (null = not recording).
#[tauri::command]
fn ui_replay_record_status(profile_id: String) -> Result<Option<serde_json::Value>, String> {
    Ok(crate::ui_replay::record_status(&profile_id)
        .map(|i| serde_json::to_value(i).unwrap_or_default()))
}

/// Stop recording and save the captured flow as a reusable UI replay.
#[tauri::command]
async fn ui_replay_record_stop(
    profile_id: String,
    name: String,
    description: Option<String>,
    project_id: Option<String>,
) -> Result<ui_replay::UiReplay, String> {
    let out = crate::ui_replay::record_stop(
        &profile_id,
        &name,
        description.as_deref().unwrap_or(""),
        project_id.as_deref(),
    )
    .await
    .map_err(|e| e.to_string())?;
    crate::notify_store_changed("ui_replays");
    Ok(out)
}

/// Replay a saved UI flow on one profile (starts an async run, poll status).
#[tauri::command]
fn ui_replay_run(
    profile_id: String,
    replay_id: String,
    headless: Option<bool>,
) -> Result<bool, String> {
    crate::ui_replay::start(&profile_id, &replay_id, headless.unwrap_or(false))
        .map_err(|e| e.to_string())
}

/// Latest run state for a profile (finished state kept briefly).
#[tauri::command]
fn ui_replay_status(profile_id: String) -> Result<Option<ui_replay::UiRunState>, String> {
    Ok(crate::ui_replay::status(&profile_id))
}

#[tauri::command]
fn ui_replay_stop(profile_id: String) -> Result<bool, String> {
    Ok(crate::ui_replay::stop(&profile_id))
}

/// Replay across an explicit profile list, capped by `concurrency` (1..16).
#[tauri::command]
fn ui_replay_batch(
    replay_id: String,
    profiles: Vec<String>,
    concurrency: Option<usize>,
) -> Result<ui_replay::BatchRun, String> {
    crate::ui_replay::start_batch(&replay_id, None, profiles, concurrency.unwrap_or(2))
        .map_err(|e| e.to_string())
}

/// Live batch state for a replay id (finished state kept briefly).
#[tauri::command]
fn ui_replay_batch_status(replay_id: String) -> Result<Option<ui_replay::BatchRun>, String> {
    Ok(crate::ui_replay::batch_status(&replay_id))
}

#[tauri::command]
fn ui_replay_batch_stop(replay_id: String) -> Result<bool, String> {
    Ok(crate::ui_replay::stop_batch(&replay_id))
}

/// Replay across every profile of a project (batch registration / 养号).
#[tauri::command]
fn ui_replay_project(
    project_id: String,
    replay_id: String,
    concurrency: Option<usize>,
) -> Result<ui_replay::BatchRun, String> {
    crate::ui_replay::start_project(&project_id, &replay_id, concurrency.unwrap_or(2))
        .map_err(|e| e.to_string())
}

// ---- Proxy pools (代理池) ----

#[tauri::command]
fn proxy_pool_list() -> Result<Vec<proxy_pool::ProxyPoolEntry>, String> {
    proxy_pool::list().map_err(|e| e.to_string())
}

#[tauri::command]
fn proxy_pool_save(
    entry: proxy_pool::ProxyPoolEntry,
) -> Result<proxy_pool::ProxyPoolEntry, String> {
    let out = proxy_pool::save_entry(entry).map_err(|e| e.to_string())?;
    crate::notify_store_changed("proxy_pool");
    Ok(out)
}

#[tauri::command]
fn proxy_pool_delete(id: String) -> Result<(), String> {
    proxy_pool::delete(&id).map_err(|e| e.to_string())?;
    crate::notify_store_changed("proxy_pool");
    Ok(())
}

/// Next proxy id per the pool's rotation strategy.
#[tauri::command]
fn proxy_pool_next(id: String) -> Result<Option<String>, String> {
    proxy_pool::next(&id).map_err(|e| e.to_string())
}

/// Next pick resolved to a full proxy entry (for UI preview / auto bind).
#[tauri::command]
fn proxy_pool_resolve(id: String) -> Result<Option<proxy::ProxyEntry>, String> {
    proxy_pool::resolve(&id).map_err(|e| e.to_string())
}

/// Record a failed pick so rotation skips that proxy for a while.
#[tauri::command]
fn proxy_pool_mark_failure(id: String, proxy_id: String) -> Result<(), String> {
    proxy_pool::mark_failure(&id, &proxy_id).map_err(|e| e.to_string())
}

/// Per-member breakdown + counters for a pool's detail panel.
#[tauri::command]
fn proxy_pool_inspect(
    id: String,
) -> Result<(Vec<proxy_pool::PoolMember>, proxy_pool::PoolStats), String> {
    proxy_pool::inspect(&id).map_err(|e| e.to_string())
}

/// Start every pool over from a clean failure history.
#[tauri::command]
fn proxy_pool_clear_failures(id: String) -> Result<(), String> {
    proxy_pool::clear_failures(&id).map_err(|e| e.to_string())
}

/// Drop members whose proxy was deleted, so the pool stops counting a ghost.
#[tauri::command]
fn proxy_pool_prune(id: String) -> Result<Vec<String>, String> {
    let dropped = proxy_pool::prune_missing(&id).map_err(|e| e.to_string())?;
    crate::notify_store_changed("proxy_pool");
    Ok(dropped)
}

/// Hand out one exit per profile — N profiles land on N pool members.
#[tauri::command]
fn proxy_pool_assign(id: String, profile_ids: Vec<String>) -> Result<proxy_pool::AssignOutcome, String> {
    let out = proxy_pool::assign(&id, &profile_ids).map_err(|e| e.to_string())?;
    crate::notify_store_changed("profiles");
    Ok(out)
}

#[tauri::command]
fn proxy_pool_unbind(profile_ids: Vec<String>) -> Result<usize, String> {
    let n = proxy_pool::unbind(&profile_ids).map_err(|e| e.to_string())?;
    crate::notify_store_changed("profiles");
    Ok(n)
}

#[tauri::command]
fn proxy_pool_export(id: String) -> Result<proxy_pool::PoolExport, String> {
    proxy_pool::export(&id).map_err(|e| e.to_string())
}

#[tauri::command]
fn proxy_pool_import(
    data: proxy_pool::PoolExport,
) -> Result<(proxy_pool::ProxyPoolEntry, usize), String> {
    let out = proxy_pool::import(data).map_err(|e| e.to_string())?;
    crate::notify_store_changed("proxies");
    crate::notify_store_changed("proxy_pool");
    Ok(out)
}

// ---- Proxy subscriptions (代理订阅源) ----

#[tauri::command]
fn proxy_sub_list() -> Result<Vec<proxy_sub::Subscription>, String> {
    proxy_sub::list().map_err(|e| e.to_string())
}

#[tauri::command]
fn proxy_sub_save(sub: proxy_sub::Subscription) -> Result<proxy_sub::Subscription, String> {
    let out = proxy_sub::save_entry(sub).map_err(|e| e.to_string())?;
    crate::notify_store_changed("proxies");
    Ok(out)
}

/// Delete a source **and** the proxies it owns; returns how many went with it.
#[tauri::command]
fn proxy_sub_delete(id: String) -> Result<usize, String> {
    let n = proxy_sub::delete(&id).map_err(|e| e.to_string())?;
    crate::notify_store_changed("proxies");
    return Ok(n);
}

#[tauri::command]
fn proxy_sub_owned_count(id: String) -> Result<usize, String> {
    Ok(proxy_sub::owned_count(&id))
}

/// Fetch + reconcile one source. `format` on the record decides the reader.
#[tauri::command]
async fn proxy_sub_refresh(id: String) -> Result<proxy_sub::RefreshSummary, String> {
    let out = proxy_sub::refresh(&id).await.map_err(|e| e.to_string())?;
    crate::notify_store_changed("proxies");
    Ok(out)
}

#[tauri::command]
async fn proxy_sub_refresh_all() -> Result<Vec<proxy_sub::RefreshSummary>, String> {
    let out = proxy_sub::refresh_due().await;
    crate::notify_store_changed("proxies");
    Ok(out)
}

/// Read a body without saving anything: powers the import preview, including
/// how many nodes each protocol contributed and which ones cannot be used.
#[tauri::command]
fn proxy_sub_preview(
    body: String,
    format: proxy_sub::SubFormat,
) -> Result<proxy_sub::PreviewResult, String> {
    Ok(proxy_sub::preview(&body, format))
}

/// Probe a URL's body and preview it in one step (the "paste a URL" flow).
#[tauri::command]
async fn proxy_sub_fetch_preview(
    url: String,
    format: proxy_sub::SubFormat,
    user_agent: String,
) -> Result<proxy_sub::PreviewResult, String> {
    proxy_sub::fetch_preview(&url, format, &user_agent)
        .await
        .map_err(|e| e.to_string())
}

// ---- Proxy health (代理健康巡检) ----

#[tauri::command]
fn proxy_health_stats() -> proxy_health::HealthStats {
    proxy_health::stats()
}

#[tauri::command]
fn proxy_health_records() -> Vec<proxy_health::HealthRecord> {
    proxy_health::records()
}

#[tauri::command]
fn proxy_health_config_get() -> proxy_health::HealthConfig {
    proxy_health::config()
}

#[tauri::command]
fn proxy_health_config_set(cfg: proxy_health::HealthConfig) -> Result<proxy_health::HealthConfig, String> {
    proxy_health::set_config(cfg).map_err(|e| e.to_string())
}

/// Probe everything now instead of waiting for the next sweep.
#[tauri::command]
async fn proxy_health_sweep() -> Result<usize, String> {
    let n = proxy_health::sweep().await;
    crate::notify_store_changed("proxies");
    Ok(n)
}

/// Probe an explicit selection in parallel; streams `proxy-health-batch`.
#[tauri::command]
async fn proxy_health_batch(ids: Vec<String>) -> Result<proxy_health::BatchOutcome, String> {
    let out = proxy_health::batch_test(ids).await;
    crate::notify_store_changed("proxies");
    Ok(out)
}

/// Clear one node's verdict and probe it again (the "un-park" action).
#[tauri::command]
async fn proxy_health_retry(id: String) -> Result<proxy_health::HealthRecord, String> {
    proxy_health::reset(&id).map_err(|e| e.to_string())?;
    let entry = proxy::get(&id).map_err(|e| e.to_string())?;
    let Some(entry) = entry else {
        return Err("proxy no longer exists".into());
    };
    let outcome = match proxy::probe(&entry).await {
        Ok(ms) => Ok(ms),
        Err(e) => Err(format!("{e:#}")),
    };
    let rec = proxy_health::record_result(&id, outcome).map_err(|e| e.to_string())?;
    crate::notify_store_changed("proxies");
    Ok(rec)
}

// ---- Mailboxes (邮箱池) ----

#[tauri::command]
fn mail_list() -> Result<Vec<mail::Mailbox>, String> {
    mail::list().map_err(|e| e.to_string())
}

#[tauri::command]
fn mail_save(mbox: mail::Mailbox) -> Result<mail::Mailbox, String> {
    let out = mail::save_entry(mbox).map_err(|e| e.to_string())?;
    crate::notify_store_changed("mail");
    Ok(out)
}

#[tauri::command]
fn mail_delete(id: String) -> Result<(), String> {
    mail::delete(&id).map_err(|e| e.to_string())?;
    crate::notify_store_changed("mail");
    Ok(())
}

#[tauri::command]
fn mail_stats() -> mail::MailStats {
    mail::stats()
}

/// Newest messages in a mailbox (empty for a manual one).
#[tauri::command]
async fn mail_messages(id: String, limit: Option<usize>) -> Result<Vec<mail::MailMessage>, String> {
    let out = mail::messages(&id, limit.unwrap_or(25))
        .await
        .map_err(|e| e.to_string())?;
    crate::notify_store_changed("mail");
    Ok(out)
}

/// Full text of one message, for the detail view.
#[tauri::command]
async fn mail_message_body(id: String, message_id: String) -> Result<String, String> {
    mail::body_text(&id, &message_id)
        .await
        .map_err(|e| e.to_string())
}

/// Most recent verification code this mailbox has seen, filtered as asked.
#[tauri::command]
async fn mail_find_code(id: String, query: mail::FindCode) -> Result<Option<mail::FoundCode>, String> {
    let out = mail::find_code(&id, query).await.map_err(|e| e.to_string())?;
    if out.is_some() {
        crate::notify_store_changed("mail");
    }
    Ok(out)
}

/// Poll until a code arrives or the deadline passes — the call a workflow's
/// "wait for email code" node makes.
#[tauri::command]
async fn mail_wait_code(
    id: String,
    query: mail::FindCode,
    timeout_secs: Option<u64>,
    interval_ms: Option<u64>,
) -> Result<mail::FoundCode, String> {
    let out = mail::wait_code(
        &id,
        query,
        timeout_secs.unwrap_or(120),
        interval_ms.unwrap_or(3000),
    )
    .await
    .map_err(|e| e.to_string())?;
    crate::notify_store_changed("mail");
    Ok(out)
}

/// Record a code that was read by hand, so a manual mailbox behaves like a
/// polled one in the run log.
#[tauri::command]
fn mail_set_manual_code(id: String, code: String, note: String) -> Result<mail::Mailbox, String> {
    let out = mail::set_manual_code(&id, &code, &note).map_err(|e| e.to_string())?;
    crate::notify_store_changed("mail");
    Ok(out)
}

/// Probe a saved mailbox's provider configuration.
#[tauri::command]
async fn mail_test(id: String) -> Result<mail::MailTest, String> {
    let out = mail::test(&id).await;
    crate::notify_store_changed("mail");
    Ok(out)
}

/// Probe an unsaved configuration (the editor's Test button before saving).
#[tauri::command]
async fn mail_test_draft(mbox: mail::Mailbox) -> Result<mail::MailTest, String> {
    Ok(mail::test_draft(mbox).await)
}

/// Mint a disposable address and add it to the pool.
#[tauri::command]
async fn mail_create_temp(
    name: String,
    base_url: String,
    password: String,
) -> Result<mail::Mailbox, String> {
    let out = mail::create_temp(&name, &base_url, &password)
        .await
        .map_err(|e| e.to_string())?;
    crate::notify_store_changed("mail");
    Ok(out)
}

#[tauri::command]
fn mail_imap_presets() -> Vec<mail::ImapPreset> {
    mail::imap_presets()
}

// ---- Mailbox pool allocation ----

/// Rent a mailbox for an account/profile pair.
#[tauri::command]
fn mail_pool_allocate(
    mailbox_id: Option<String>,
    account_id: Option<String>,
    profile_id: Option<String>,
) -> Result<mail::Mailbox, String> {
    let out = mail::allocate(
        mailbox_id.as_deref(),
        account_id.as_deref(),
        profile_id.as_deref(),
    )
    .map_err(|e| e.to_string())?;
    crate::notify_store_changed("mail");
    Ok(out)
}

#[tauri::command]
fn mail_pool_release(id: String) -> Result<mail::Mailbox, String> {
    let out = mail::release(&id).map_err(|e| e.to_string())?;
    crate::notify_store_changed("mail");
    Ok(out)
}

#[tauri::command]
fn mail_pool_release_all() -> Result<usize, String> {
    let n = mail::release_all().map_err(|e| e.to_string())?;
    crate::notify_store_changed("mail");
    Ok(n)
}

/// Release everything an account holds — the "this run is over" hook.
#[tauri::command]
fn mail_pool_release_account(account_id: String) -> Result<usize, String> {
    let n = mail::release_account(&account_id).map_err(|e| e.to_string())?;
    crate::notify_store_changed("mail");
    Ok(n)
}

// ---- Workflows (RPA 编排) ----

#[tauri::command]
fn workflow_list() -> Result<Vec<workflow::Workflow>, String> {
    workflow::list().map_err(|e| e.to_string())
}

#[tauri::command]
fn workflow_get(id: String) -> Result<Option<workflow::Workflow>, String> {
    workflow::get(&id).map_err(|e| e.to_string())
}

#[tauri::command]
fn workflow_save(wf: workflow::Workflow) -> Result<workflow::Workflow, String> {
    let out = workflow::save_entry(wf).map_err(|e| e.to_string())?;
    crate::notify_store_changed("workflows");
    Ok(out)
}

#[tauri::command]
fn workflow_delete(id: String) -> Result<(), String> {
    workflow::delete(&id).map_err(|e| e.to_string())?;
    crate::notify_store_changed("workflows");
    Ok(())
}

#[tauri::command]
fn workflow_duplicate(id: String) -> Result<workflow::Workflow, String> {
    let out = workflow::duplicate(&id).map_err(|e| e.to_string())?;
    crate::notify_store_changed("workflows");
    Ok(out)
}

/// The node palette: every kind this build can actually run, with the fields
/// the inspector renders and the output ports the canvas draws.
#[tauri::command]
fn workflow_node_catalog() -> serde_json::Value {
    serde_json::json!({
        "groups": workflow::catalog_groups(),
        "nodes": workflow::NODE_CATALOG,
    })
}

/// Problems in a saved graph — what the designer's panel shows.
#[tauri::command]
fn workflow_validate(id: String) -> Result<workflow::Validation, String> {
    let wf = workflow::get(&id)
        .map_err(|e| e.to_string())?
        .ok_or_else(|| format!("workflow not found: {id}"))?;
    Ok(workflow::validate(&wf))
}

#[tauri::command]
fn workflow_version_push(id: String, label: String, note: String) -> Result<workflow::Workflow, String> {
    let out = workflow::push_version(&id, &label, &note).map_err(|e| e.to_string())?;
    crate::notify_store_changed("workflows");
    Ok(out)
}

#[tauri::command]
fn workflow_version_restore(id: String, version_id: String) -> Result<workflow::Workflow, String> {
    let out = workflow::restore_version(&id, &version_id).map_err(|e| e.to_string())?;
    crate::notify_store_changed("workflows");
    Ok(out)
}

#[tauri::command]
fn workflow_version_delete(id: String, version_id: String) -> Result<workflow::Workflow, String> {
    let out = workflow::delete_version(&id, &version_id).map_err(|e| e.to_string())?;
    crate::notify_store_changed("workflows");
    Ok(out)
}

#[tauri::command]
fn workflow_export(id: String) -> Result<workflow::WorkflowExport, String> {
    workflow::export(&id).map_err(|e| e.to_string())
}

#[tauri::command]
fn workflow_import(
    data: workflow::WorkflowExport,
    rename: Option<String>,
) -> Result<workflow::Workflow, String> {
    let out = workflow::import(data, rename).map_err(|e| e.to_string())?;
    crate::notify_store_changed("workflows");
    Ok(out)
}

// ---- Workflow runs ----

/// Start a run. Returns the run id at once; progress arrives as
/// `workflow-run` events.
#[tauri::command]
fn workflow_run(
    id: String,
    profile_id: Option<String>,
    trigger: Option<String>,
) -> Result<String, String> {
    workflow_exec::start(&id, profile_id, trigger.as_deref().unwrap_or("manual"))
        .map_err(|e| format!("{e:#}"))
}

#[tauri::command]
fn workflow_run_stop(run_id: String) -> Result<(), String> {
    workflow_exec::cancel(&run_id).map_err(|e| e.to_string())
}

#[tauri::command]
fn workflow_run_pause(run_id: String, paused: bool) -> Result<(), String> {
    workflow_exec::set_paused(&run_id, paused).map_err(|e| e.to_string())
}

/// Every run currently in flight.
#[tauri::command]
fn workflow_running() -> Vec<workflow_exec::RunState> {
    workflow_exec::running()
}

#[tauri::command]
fn workflow_run_state(run_id: String) -> Option<workflow_exec::RunState> {
    workflow_exec::state_of(&run_id)
}

#[tauri::command]
fn workflow_run_history(filter: workflow_exec::RunFilter) -> Vec<workflow_exec::RunRecord> {
    workflow_exec::history(filter)
}

#[tauri::command]
fn workflow_run_get(run_id: String) -> Option<workflow_exec::RunRecord> {
    workflow_exec::get_run(&run_id)
}

#[tauri::command]
fn workflow_run_clear(workflow_id: String) -> Result<usize, String> {
    workflow_exec::clear_history(&workflow_id).map_err(|e| e.to_string())
}

/// Test every mailbox in the pool, for the batch "test all" action.
#[tauri::command]
async fn mail_batch_test() -> Result<Vec<mail::MailTest>, String> {
    let boxes = mail::list().map_err(|e| e.to_string())?;
    use futures_util::stream::StreamExt;
    let out: Vec<mail::MailTest> =
        futures_util::stream::iter(boxes.into_iter().map(|m| async move { mail::test(&m.id).await }))
            .buffer_unordered(4)
            .collect()
            .await;
    crate::notify_store_changed("mail");
    Ok(out)
}

#[cfg(not(test))]
pub fn run() {
    tauri::Builder::default()
        // Must be the first plugin: a second launch focuses the running window.
        .plugin(tauri_plugin_single_instance::init(|app, _argv, _cwd| {
            show_main_window(app);
        }))
        .plugin(tauri_plugin_opener::init())
        .plugin(tauri_plugin_dialog::init())
        .plugin(tauri_plugin_clipboard_manager::init())
        // Config + signature check for the in-app update; the command the UI
        // calls is ours (`runtime::launcher_update_apply`).
        .plugin(tauri_plugin_updater::Builder::new().build())
        .on_window_event(|window, event| {
            if let tauri::WindowEvent::CloseRequested { api, .. } = event {
                let to_tray = settings::load().map(|s| s.minimize_to_tray).unwrap_or(true);
                if window.label() == "main" && to_tray {
                    api.prevent_close();
                    let _ = window.hide();
                }
            }
        })
        .invoke_handler(tauri::generate_handler![
            sync_launch,
            sync_status,
            sync_set_paused,
            sync_arrange,
            sync_stop,
            sync_set_excluded,
            sync_close_panel,
            agent_window_open,
            packets_window_open,
            tool_window_close,
            tool_window_pin,
            helper_profiles,
            helper_fields,
            helper_fill,
            helper_mask_fields,
            helper_restore_and_read,
            helper_show,
            helper_close,
            helper_dismiss,
            profile_list,
            profile_get,
            profile_save,
            profile_delete,
            trash_list,
            trash_restore,
            trash_purge,
            trash_empty,
            extension_list,
            extension_import,
            extension_import_url,
            extension_delete,
            bookmark_list,
            bookmark_save,
            bookmark_delete,
            data_root_get,
            data_root_migrate,
            profile_bind_proxy,
            profile_clone,
            profile_import,
            clipboard_write,
            clipboard_read,
            profile_set_pin,
            profile_set_folder,
            folder_rename,
            folder_delete,
            host_platform,
            profile_create_from_template,
            enrich_picks_for_preset,
            fingerprint_new,
            fingerprint_list,
            fingerprint_get,
            fingerprint_import,
            fingerprint_delete,
            fingerprint_dir,
            read_text_file,
            read_agent_attachment,
            process_list,
            process_kill,
            proxy_list,
            proxy_save,
            proxy_delete,
            proxy_check,
            proxy_check_udp,
            proxy_geo,
            proxy_full_test,
            proxy_full_test_chain,
            proxy_chain_test,
            proxy_history,
            proxy_last_test,
            proxy_bulk_import,
            proxy_bulk_parse,
            proxy_ai_parse,
            proxy_bulk_save,
            launch,
            batch_launch,
            batch_stop,
            fingerprint_detect,
            fingerprint_coherence,
            settings_get,
            settings_save,
            docs_list,
            docs_add,
            docs_remove,
            agent_chat,
            agent_chat_stream,
            agent_config,
            ai_gateway_test,
            agent_confirm,
            agent_health_check,
            agent_weekly_report,
            reports_history,
            reports_generate_weekly,
            reports_health_scan,
            agent_sessions,
            agent_session_create,
            agent_session_rename,
            agent_session_delete,
            agent_session_messages,
            webhook_test,
            system_proxy_detect,
            system_proxy_geo,
            ip_env_probe,
            network_chain,
            net_rules_list,
            net_rule_set,
            net_rule_remove,
            net_rules_clear,
            net_rule_sets,
            net_rule_set_save,
            net_rule_set_delete,
            net_rule_set_apply,
            cache_whitelist_list,
            cache_whitelist_set,
            cache_whitelist_reset,
            cache_whitelist_auto_learn,
            cache_whitelist_enabled,
            cache_whitelist_scope,
            net_rules_unblock_signals,
            project_traffic_stats_reset,
            cache_whitelist_forget,
            cache_whitelist_clear_learned,
            net_throttle_get,
            net_throttle_set,
            har_baseline_create,
            har_baselines_list,
            har_baseline_diff,
            har_baseline_delete,
            packet_archive_snapshot,
            packet_compare_archives,
            packet_findings,
            packet_views_list,
            packet_views_save,
            packet_views_delete,
            test_cases_list,
            test_case_save,
            test_case_delete,
            test_case_kinds,
            test_case_run,
            test_case_run_matrix,
            test_case_run_vars,
            test_case_report,
            breakpoint_get,
            breakpoint_set_rules,
            breakpoint_upsert_rule,
            breakpoint_delete_rule,
            breakpoint_reset_hits,
            breakpoint_test,
            breakpoint_continue,
            breakpoint_continue_response,
            breakpoint_fulfill,
            breakpoint_fail,
            breakpoint_continue_all,
            packet_import_har,
            packet_archive_save,
            packet_archive_list,
            packet_archive_load,
            packet_archive_delete,
            init_scripts_list,
            init_script_inject,
            init_script_remove,
            packet_targets,
            traffic_stats_targets,
            traffic_stats_status,
            traffic_stats_start,
            traffic_stats_stop,
            traffic_stats_start_all,
            traffic_stats_stop_all,
            traffic_stats_clear,
            packet_status,
            packet_configure,
            packet_list,
            packet_get,
            packet_decode,
            packet_aggregate,
            packet_clear,
            packet_load_persisted,
            packet_frames,
            packet_frames_clear,
            packet_analyze,
            packet_export_har,
            packet_export_har_to_file,
            packet_export,
            packet_export_estimate,
            packet_export_cookies,
            write_text_file,
            replay_list,
            replay_get,
            replay_save,
            replay_delete,
            replay_import_from_packet,
            replay_run,
            replay_run_batch,
            replay_inline,
            replay_export_code,
            sync_groups,
            sync_set_tabs,
            sync_tabs_enabled,
            api_info,
            api_regenerate_token,
            api_keys_list,
            api_keys_create,
            api_keys_update,
            api_keys_delete,
            api_keys_rotate,
            cookies_export,
            cookies_export_to_file,
            cookies_import,
            cookies_list,
            cookies_save_runtime,
            cookies_delete,
            cookies_export_standard,
            cookies_import_standard,
            profile_export,
            profile_import_file,
            backup_create,
            backup_restore,
            sync_dir_get,
            sync_dir_set,
            sync_dir_scan,
            sync_dir_import,
            backup_to_sync_dir,
            robot_config_get,
            schedules_list,
            schedule_save,
            schedule_delete,
            schedule_run_now,
            robot_config_save,
            robot_start,
            robot_stop,
            robot_running,
            robot_running_all,
            scripts_list,
            script_save,
            script_delete,
            script_run,
            script_stop,
            script_status,
            script_running,
            script_record_start,
            script_record_stop,
            script_record_status,
            script_test_step,
            mcp_download,
            mcp_install,
            runtime::runtime_engines,
            runtime::runtime_set_engine,
            runtime::runtime_status,
            runtime::runtime_uninstall,
            runtime::runtime_install,
            runtime::launcher_update_check,
            runtime::launcher_update_apply,
            accounts_list,
            account_save,
            account_delete,
            account_import_from_profile,
            account_check_cookies,
            accounts_batch_set_status,
            accounts_stats,
            fingerprint_template_list,
            fingerprint_template_save,
            fingerprint_template_save_from_profile,
            fingerprint_template_delete,
            profile_create_from_fingerprint_template,
            profile_create_batch_from_fingerprint_template,
            projects_list,
            projects_stats,
            projects_get,
            projects_save,
            projects_delete,
            projects_clone,
            projects_cache_stats,
            projects_health,
            projects_health_check,
            ui_replays_list,
            ui_replays_save,
            ui_replays_delete,
            ui_replay_record_start,
            ui_replay_record_status,
            ui_replay_record_stop,
            ui_replay_run,
            ui_replay_status,
            ui_replay_stop,
            ui_replay_batch,
            ui_replay_batch_status,
            ui_replay_batch_stop,
            ui_replay_project,
            projects_cache_clear,
            projects_cache_clear_project,
            projects_cache_files,
            projects_cache_entries,
            profile_set_project,
            profile_create_in_project,
            proxy_pool_list,
            proxy_pool_save,
            proxy_pool_delete,
            proxy_pool_next,
            proxy_pool_resolve,
            proxy_pool_mark_failure,
            proxy_pool_inspect,
            proxy_pool_clear_failures,
            proxy_pool_prune,
            proxy_pool_assign,
            proxy_pool_unbind,
            proxy_pool_export,
            proxy_pool_import,
            proxy_sub_list,
            proxy_sub_save,
            proxy_sub_delete,
            proxy_sub_owned_count,
            proxy_sub_refresh,
            proxy_sub_refresh_all,
            proxy_sub_preview,
            proxy_sub_fetch_preview,
            proxy_health_stats,
            proxy_health_records,
            proxy_health_config_get,
            proxy_health_config_set,
            proxy_health_sweep,
            proxy_health_batch,
            proxy_health_retry,
            mail_list,
            mail_save,
            mail_delete,
            mail_stats,
            mail_messages,
            mail_message_body,
            mail_find_code,
            mail_wait_code,
            mail_set_manual_code,
            mail_test,
            mail_test_draft,
            mail_create_temp,
            mail_imap_presets,
            mail_pool_allocate,
            mail_pool_release,
            mail_pool_release_all,
            mail_pool_release_account,
            mail_batch_test,
            workflow_list,
            workflow_get,
            workflow_save,
            workflow_delete,
            workflow_duplicate,
            workflow_node_catalog,
            workflow_validate,
            workflow_version_push,
            workflow_version_restore,
            workflow_version_delete,
            workflow_export,
            workflow_import,
            workflow_run,
            workflow_run_stop,
            workflow_run_pause,
            workflow_running,
            workflow_run_state,
            workflow_run_history,
            workflow_run_get,
            workflow_run_clear,
            sms_settings_get,
            sms_settings_set,
            sms_profile,
            sms_prices,
            sms_order,
            sms_check,
            sms_finish,
            sms_cancel,
            sms_history,
            sms_countries,
            sms_products,
            captcha_providers,
            captcha_prefs_get,
            captcha_prefs_set,
            captcha_solve,
            captcha_test,
            captcha_local_click,
            captcha_local_template_create,
            captcha_local_templates,
    sms_delete,
            log::frontend_error,
            log::export_diagnostics,
        ])
        .setup(|app| {
            // Observable logging: idempotent, also triggered from bin main.
            crate::log::init();
            let _ = APP_HANDLE.set(app.handle().clone());

            // Carry over anything left in the pre-rebrand config dir before a
            // single command can read those folders. Idempotent, and skips
            // anything the user already has here. Two cheap stat calls.
            store::adopt_legacy_dir();

            // Point the heavy directories wherever the operator moved them,
            // before anything reads a profile (a single small JSON read).
            if let Ok(s) = settings::load() {
                if let Some(root) = s.data_root.as_deref().filter(|r| !r.is_empty()) {
                    store::set_data_root(Some(std::path::PathBuf::from(root)));
                }
            }

            {
                use tauri::menu::{Menu, MenuItem};
                use tauri::tray::{MouseButton, MouseButtonState, TrayIconBuilder, TrayIconEvent};
                let show = MenuItem::with_id(app, "tray_show", "Show Launcher", true, None::<&str>)?;
                let quit = MenuItem::with_id(app, "tray_quit", "Quit", true, None::<&str>)?;
                let menu = Menu::with_items(app, &[&show, &quit])?;
                if let Some(icon) = app.default_window_icon().cloned() {
                    TrayIconBuilder::with_id("main")
                        .icon(icon)
                        .tooltip("forxybrowser")
                        .menu(&menu)
                        .show_menu_on_left_click(false)
                        .on_menu_event(|app, e| match e.id.as_ref() {
                            "tray_show" => show_main_window(app),
                            "tray_quit" => app.exit(0),
                            _ => {}
                        })
                        .on_tray_icon_event(|tray, e| {
                            if let TrayIconEvent::Click {
                                button: MouseButton::Left,
                                button_state: MouseButtonState::Up,
                                ..
                            } = e
                            {
                                show_main_window(tray.app_handle());
                            }
                        })
                        .build(app)?;
                }
            }

            // Win/Linux: strip native caption since macOS-only titleBarStyle:Overlay leaves it.
            #[cfg(not(target_os = "macos"))]
            {
                use tauri::Manager;
                if let Some(w) = app.get_webview_window("main") {
                    let _ = w.set_decorations(false);
                }
            }

            // Startup maintenance that never needs to block the first frame:
            // vault migration, trash/temp sweep, and reaping engine processes
            // orphaned by a previous crash or forced exit. All of it is
            // idempotent (marker / short-circuit guarded) and runs on a
            // background thread while the UI paints. The orphan sweep only
            // touches chrome.exe whose parent process is already dead, so it
            // can never collide with a profile the user launches meanwhile.
            tauri::async_runtime::spawn_blocking(|| {
                let _sealed = vault::migrate_all();
                match trash::purge_expired() {
                    Ok(n) if n > 0 => eprintln!("[launcher] trash: {n} expired profile(s) removed"),
                    Ok(_) => {}
                    Err(e) => eprintln!("[launcher] trash sweep failed: {e}"),
                }
                match profile::purge_temporary() {
                    Ok(n) if n > 0 => eprintln!("[launcher] purged {n} stale temporary profile(s)"),
                    Ok(_) => {}
                    Err(e) => eprintln!("[launcher] temporary purge failed: {e}"),
                }
                let orphaned = process::sweep_orphaned_engines();
                if orphaned > 0 {
                    eprintln!("[launcher] reaped {orphaned} orphaned engine process tree(s)");
                }
            });

            // Migrate already-created profiles' UA + client_hints to the
            // current engine version (independent of the fingerprint seed).
            tauri::async_runtime::spawn(async {
                runtime::ensure_profiles_migrated().await;
            });

            // Scheduled tasks (定时任务养号) run regardless of the API toggle.
            scheduler::ensure_running();

            // Proxy health monitor: periodic probe sweep + subscription
            // refresh. Shares the scheduler's supervisor pattern so a
            // panicking sweep cannot take the loop down.
            proxy_health::ensure_running();

            // Auto-project TTL reaper: API/Agent-auto-created projects are
            // removed (together with their shared cache) once they sit idle
            // for their TTL, unless a profile is still running.
            tauri::async_runtime::spawn_blocking(|| loop {
                std::thread::sleep(std::time::Duration::from_secs(60));
                match projects::sweep_expired() {
                    Ok(ids) if !ids.is_empty() => {
                        eprintln!("[launcher] projects: TTL reaped {}", ids.join(", "));
                        crate::notify_store_changed("projects");
                        crate::notify_store_changed("profiles");
                    }
                    Ok(_) => {}
                    Err(e) => eprintln!("[launcher] project TTL sweep failed: {e}"),
                }
                match public_cache::sweep_expired() {
                    Ok(n) if n > 0 => eprintln!("[launcher] global cache swept {n} expired entries"),
                    Ok(_) => {}
                    Err(e) => eprintln!("[launcher] global cache sweep failed: {e}"),
                }
            });

            // Proactive health scan: after the UI has painted, fire
            // cookie/proxy alerts once so a broken session surfaces even
            // without a schedule running.
            tauri::async_runtime::spawn(async move {
                tokio::time::sleep(std::time::Duration::from_secs(6)).await;
                eprintln!("[alerts] startup scan: {}", crate::alerts::fire_health_alerts());
            });

            // API task on the shared tokio runtime.
            match settings::ensure_secret() {
                Ok(s) if s.api_enabled => {
                    let (secret, port) = (s.api_secret.clone(), s.api_port);
                    tauri::async_runtime::spawn(async move {
                        api::serve(secret, port).await;
                    });
                }
                Ok(_) => eprintln!("[launcher] automation API disabled in settings"),
                Err(e) => eprintln!("[launcher] API secret init failed: {e}"),
            }
            Ok(())
        })
        .build(tauri::generate_context!())
        .expect("error while building tauri application")
        .run(|_app, event| {
            // Normal exit: close every engine this process still owns so
            // profile windows never survive the launcher as orphans.
            if let tauri::RunEvent::Exit = event {
                process::kill_all_sync();
            }
        });
}
