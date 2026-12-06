use crate::{store, vault, webhook};
use anyhow::Result;
use serde::{Deserialize, Serialize};
use std::fs;

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
pub struct Settings {
    /// Absolute path to the ShardX executable.
    pub browser_path: Option<String>,
    /// Theme: "dark" (default) or "light".
    #[serde(default = "default_theme")]
    pub theme: String,
    /// UI language: "zh" (default) or "en".
    #[serde(default = "default_language")]
    pub language: String,
    /// Set once this file's UI language has been reconciled with the Chinese
    /// default (see `migrate_language`). Every settings file written by an
    /// older build lacks it.
    #[serde(default)]
    pub language_migrated: bool,
    /// Geo-IP checker provider used by the proxy "Test" button.
    /// One of "ip-api.com" | "ipapi.co" | "ipwho.is" | "ippure".
    #[serde(default)]
    pub geo_checker: Option<String>,
    /// "fingerprint" (use the screen from the bound fingerprint) or
    /// "real" (let ShardX use the host's real screen).
    #[serde(default)]
    pub screen_resolution_mode: Option<String>,
    /// Offer to fill fields a generated identity fits. Never applies to a
    /// synchronised launch — input is already mirrored there.
    #[serde(default = "default_true")]
    pub helper_enabled: bool,
    /// Profile's camera is ShardX's rather than the machine's. On by default:
    /// the host's real camera contradicts the fingerprint and links profiles.
    #[serde(default = "default_true")]
    pub camera_enabled: bool,
    /// Field kinds the helper reacts to, as the engine names them. Empty = all.
    #[serde(default)]
    pub helper_triggers: Vec<String>,
    /// Hide the launcher to the system tray on close instead of quitting.
    #[serde(default = "default_minimize_to_tray")]
    pub minimize_to_tray: bool,
    /// Appended to every launch, one per line. Applied last, so a repeat wins.
    #[serde(default)]
    pub extra_args: String,
    /// Keep the engine's own background fetches off the wire: extension
    /// auto-updates and the like. A fresh user-data-dir carries no CRX cache,
    /// so every extension a machine-level registry entry force-installs is
    /// re-downloaded from the store on each launch (measured ~21-27 MiB for one
    /// third-party extension). Registry installs still unpack from their local
    /// CRX file, and DRM is untouched — see `disable_component_update` for the
    /// switch that does cost a capability.
    #[serde(default = "default_true")]
    pub trim_background_traffic: bool,
    /// Also skip component-update checks and downloads. Off by default: the
    /// Widevine CDM reaches the renderer through this same registration path,
    /// so switching it off takes DRM (Netflix/Spotify) with it. Turn on for
    /// automation profiles that never play protected media and should not
    /// fetch a component payload mid-run.
    #[serde(default)]
    pub disable_component_update: bool,
    /// Where profiles, user-data, extensions and the trash live. None = the
    /// config dir. Changed through `data_root_migrate`, never by hand.
    #[serde(default)]
    pub data_root: Option<String>,

    // ---- Data assets: backup / sync directory (P3) ----
    /// Folder `.fxprofile` archives and one-file backups are written to and
    /// imported from. None = feature disabled. Never auto-syncs in the
    /// background - the operator (or an API call) triggers each transfer.
    #[serde(default)]
    pub sync_backup_dir: Option<String>,

    // ---- Local automation HTTP API (axum + JWT bearer) ----
    /// Whether the local API server listens on 127.0.0.1:`api_port`.
    #[serde(default = "default_api_enabled")]
    pub api_enabled: bool,
    /// Port the API binds on 127.0.0.1.
    #[serde(default = "default_api_port")]
    pub api_port: u16,
    /// HS256 signing key for API JWTs.  Auto-generated on first run
    /// (see `ensure_secret`); rotating it invalidates issued tokens.
    #[serde(default)]
    pub api_secret: String,
    /// Lifetime (seconds) of bearer tokens minted by `api_info` /
    /// `api_regenerate_token` / `mcp_install`. Default 30 days; changing it
    /// only affects tokens minted afterwards.
    #[serde(default = "default_api_token_ttl")]
    pub api_token_ttl: u64,

    // ---- 养号 / observability ----
    /// Write every local API request as a JSONL line under <config_root>/api_logs.
    #[serde(default = "default_true")]
    pub api_log_enabled: bool,
    /// Show the forxybrowser first screen (network/system/accounts/IP) when a
    /// profile window starts.
    #[serde(default = "default_true")]
    pub first_screen_enabled: bool,
    /// Whether the three-step first-run onboarding has been completed.
    /// New installs set this to false; existing settings files that predate
    /// the field deserialize as true so long-time users are not interrupted.
    #[serde(default = "default_true")]
    pub onboarding_done: bool,
    /// Optional IPQualityScore key; when present, proxy tests enrich the geo
    /// result with fraud_score + vpn/tor/hosting flags.
    #[serde(default)]
    pub ip_quality_key: String,

    // ---- Network (upstream / prepend proxy) ----
    /// Network environment for windows that have no proxy of their own:
    /// "direct" (local network) | "system" (follow the OS proxy) |
    /// "custom" (use `network_proxy`). A profile-bound proxy always wins.
    #[serde(default = "default_network_mode")]
    pub network_mode: String,
    /// The custom upstream proxy, used when `network_mode` == "custom".
    #[serde(default)]
    pub network_proxy: Option<UpstreamProxy>,
    /// Browser engine new windows launch with (Engines page). None = platform
    /// default; a pick that is not installed falls back to the default.
    #[serde(default)]
    pub engine_id: Option<String>,

    // ---- OpenAI-compatible gateway (/v1/chat/completions) ----
    /// When set, the local API serves an OpenAI-compatible endpoint whose
    /// built-in tools drive profiles and a CDP browser. The upstream is any
    /// chat-completions provider (OpenAI, a relay, a local LLM).
    #[serde(default)]
    pub ai_gateway: Option<AiGateway>,

    /// Opt-in for sending captured request/response data to the AI gateway for
    /// protocol analysis (抓包 → AI 分析). Off by default: enabling it means
    /// packet payloads leave this machine, so it must be a deliberate choice.
    #[serde(default)]
    pub ai_packet_analysis: bool,

    // ---- Outbound webhook notifications ----
    /// POST JSON envelopes to a URL when profiles launch/fail/exit, the
    /// cookies robot runs, or an engine finishes installing. Full payload
    /// shape in `webhook.rs`.
    #[serde(default)]
    pub webhook: Option<webhook::WebhookSettings>,

    /// Cross-session memory for the AI Agent: free-form key → value notes
    /// (profile aliases, preferences, research notes). Persisted so the Agent
    /// remembers facts across app restarts.
    #[serde(default)]
    pub agent_memory: Option<serde_json::Map<String, serde_json::Value>>,

    /// Preferences for the built-in AI Agent (reply language, verbosity,
    /// confirmations, memory, proactive notifications). Injected into the
    /// system prompt and the confirmation flow by openai_api.rs.
    #[serde(default)]
    pub agent_prefs: Option<AgentPrefs>,

    // ---- Proactive reports (weekly 养号 report) ----
    /// When enabled with a weekday + local "HH:MM", the app generates and
    /// pushes the weekly report by itself (in addition to the Agent's
    /// on-demand `weekly_report` tool). Weekday: 1 = Monday … 7 = Sunday.
    #[serde(default)]
    pub report_schedule: Option<ReportSchedule>,

    // ---- SMS verification-code center (接码中心) ----
    /// Provider connection for renting phone numbers and polling SMS.
    /// Absent = defaults (5sim.net, no key, poll every 3s, 10min expiry).
    #[serde(default)]
    pub sms_prefs: Option<SmsPrefs>,
}

/// Connection + behaviour for the SMS verification-code center.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct SmsPrefs {
    /// Provider name shown in the UI ("5sim" today, extensible later).
    pub provider: String,
    /// API root; defaults to https://5sim.net/v1.
    pub base_url: String,
    /// Provider API key (stored inside the vault-sealed settings.json).
    pub api_key: String,
    /// How often active orders are re-polled, in milliseconds.
    pub poll_interval_ms: u64,
    /// How long a rented number stays "active" locally, in seconds.
    pub expiry_secs: u64,
}

impl Default for SmsPrefs {
    fn default() -> Self {
        Self {
            provider: "5sim".to_string(),
            base_url: crate::sms::DEFAULT_BASE_URL.to_string(),
            api_key: String::new(),
            poll_interval_ms: 3_000,
            expiry_secs: 600,
        }
    }
}

/// Upstream LLM for the OpenAI-compatible gateway.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AiGateway {
    /// Master switch; `false` makes /v1/* answer 404. Default on.
    #[serde(default = "default_true")]
    pub enabled: bool,
    /// "https://api.openai.com/v1" or any relay speaking the same protocol.
    /// The gateway appends "/chat/completions".
    pub base_url: String,
    /// The upstream API key.
    #[serde(default)]
    pub api_key: String,
    /// Model id passed through to the upstream.
    pub model: String,
}

/// Preferences for the built-in AI Agent.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct AgentPrefs {
    /// Reply language: "auto" (follow the user), "zh", or "en".
    #[serde(default = "default_agent_pref_lang")]
    pub language: String,
    /// Detail level of replies: "brief" | "normal" | "detailed".
    #[serde(default = "default_agent_pref_verbosity")]
    pub verbosity: String,
    /// Ask the user before running state-changing tools (start/stop/save).
    #[serde(default = "default_true")]
    pub confirm_before_action: bool,
    /// Require a second explicit approval for destructive tools.
    #[serde(default = "default_true")]
    pub danger_double_confirm: bool,
    /// Cross-session memory (memory_set / memory_get / memory_profile).
    #[serde(default = "default_true")]
    pub memory_enabled: bool,
    /// Allow proactive alerts (cookie expiry / failing proxy webhooks).
    #[serde(default = "default_true")]
    pub notifications_enabled: bool,
}

impl Default for AgentPrefs {
    fn default() -> Self {
        Self {
            language: default_agent_pref_lang(),
            verbosity: default_agent_pref_verbosity(),
            confirm_before_action: default_true(),
            danger_double_confirm: default_true(),
            memory_enabled: default_true(),
            notifications_enabled: default_true(),
        }
    }
}

impl AgentPrefs {
    /// Load the persisted preferences, falling back to safe defaults.
    pub fn current() -> AgentPrefs {
        load().ok().and_then(|s| s.agent_prefs).unwrap_or_default()
    }
}


/// When the app should generate + push the weekly report on its own.
#[derive(Debug, Clone, Serialize, Deserialize, Default)]
pub struct ReportSchedule {
    /// Master switch: false disables the autonomous weekly report.
    #[serde(default = "default_true")]
    pub enabled: bool,
    /// 1 = Monday … 7 = Sunday (ISO weekday).
    #[serde(default)]
    pub weekday: u32,
    /// Local wall-clock "HH:MM" (24h).
    #[serde(default = "default_report_time")]
    pub time: String,
}

fn default_report_time() -> String {
    "09:00".into()
}

impl ReportSchedule {
    /// Parse the configured time into (hour, minute); None when malformed so
    /// the scheduler simply skips this week instead of erroring forever.
    pub fn parsed_time(&self) -> Option<(u32, u32)> {
        let mut it = self.time.split(':');
        let h = it.next()?.trim().parse::<u32>().ok()?;
        let m = it.next()?.trim().parse::<u32>().ok()?;
        (h <= 23 && m <= 59).then_some((h, m))
    }
}

fn default_agent_pref_lang() -> String {

    "auto".into()
}

fn default_agent_pref_verbosity() -> String {
    "normal".into()
}

/// The prepend (upstream) proxy configured in Settings → Network.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct UpstreamProxy {
    /// "socks5" | "http" | "https".
    #[serde(default = "default_upstream_kind")]
    pub kind: String,
    pub host: String,
    pub port: u16,
    #[serde(default)]
    pub username: String,
    #[serde(default)]
    pub password: String,
}

impl UpstreamProxy {
    /// Build the value of `--proxy-server=`, same shape as ProxyEntry's.
    pub fn to_proxy_server_arg(&self) -> String {
        let host_port = format!("{}:{}", self.host, self.port);
        let scheme = match self.kind.as_str() {
            "http" => "http",
            "https" => "https",
            _ => "socks5",
        };
        if self.username.is_empty() && self.password.is_empty() {
            format!("{scheme}://{host_port}")
        } else {
            let user = url::form_urlencoded::byte_serialize(self.username.as_bytes())
                .collect::<String>();
            let pass = url::form_urlencoded::byte_serialize(self.password.as_bytes())
                .collect::<String>();
            format!("{scheme}://{user}:{pass}@{host_port}")
        }
    }

    /// Parse a `--proxy-server` style string into a struct: accepts
    /// "host:port", "http://host:port", "socks5://user:pass@host:port", and the
    /// Windows Internet Settings forms ("http=host:port;https=host:port").
    /// Falls back to HTTP when no scheme is given.
    pub fn parse_proxy_string(raw: &str) -> Option<UpstreamProxy> {
        let raw = raw.trim();
        if raw.is_empty() {
            return None;
        }
        // Windows Internet Settings can be "http=host:port;https=host:port".
        let mut s = raw.to_string();
        if raw.contains('=') && !raw.contains("://") {
            let mut chosen: Option<String> = None;
            for part in raw.split(';') {
                if let Some((k, v)) = part.split_once('=') {
                    if matches!(k.trim(), "https" | "http" | "socks" | "socks5") && v.trim().contains(':') {
                        chosen = Some(v.trim().to_string());
                    }
                }
            }
            s = chosen?;
        }
        let (kind, host_port) = if let Some(r) = s.strip_prefix("socks5://") {
            ("socks5", r)
        } else if let Some(r) = s.strip_prefix("socks4://") {
            ("socks5", r)
        } else if let Some(r) = s.strip_prefix("http://") {
            ("http", r)
        } else if let Some(r) = s.strip_prefix("https://") {
            ("https", r)
        } else {
            ("http", s.as_str())
        };
        let (auth, hp) = match host_port.rsplit_once('@') {
            Some((a, h)) => (a.to_string(), h),
            None => (String::new(), host_port),
        };
        let (username, password) = match auth.split_once(':') {
            Some((u, pw)) => (u.to_string(), pw.to_string()),
            None => (auth.clone(), String::new()),
        };
        let (host, port_s) = hp.rsplit_once(':')?;
        let port: u16 = port_s.parse().ok()?;
        if host.trim().is_empty() {
            return None;
        }
        Some(UpstreamProxy {
            kind: kind.into(),
            host: host.trim().to_string(),
            port,
            username,
            password,
        })
    }
}

fn default_network_mode() -> String {
    "direct".into()
}

fn default_upstream_kind() -> String {
    "socks5".into()
}

fn default_true() -> bool {
    true
}

/// The OS proxy (Windows Internet Settings), if enabled — read on demand.
pub fn system_proxy() -> Option<String> {
    #[cfg(target_os = "windows")]
    {
        return read_windows_proxy();
    }
    #[cfg(not(target_os = "windows"))]
    {
        // macOS/Linux honour the environment, like Chromium's default does.
        for k in ["HTTPS_PROXY", "https_proxy", "HTTP_PROXY", "http_proxy"] {
            if let Ok(v) = std::env::var(k) {
                if !v.trim().is_empty() {
                    return Some(v.trim().to_string());
                }
            }
        }
        None
    }
}

#[cfg(target_os = "windows")]
fn read_windows_proxy() -> Option<String> {
    use std::os::windows::process::CommandExt;
    // `reg query` over an extra crate: one read per launch needs no dependency.
    // CREATE_NO_WINDOW (0x08000000) stops the console-subsystem reg.exe from
    // flashing a window each time BrowsersPage / Network settings re-read the OS proxy.
    let out = std::process::Command::new("reg")
        .args([
            "query",
            r"HKCU\Software\Microsoft\Windows\CurrentVersion\Internet Settings",
            "/v",
            "ProxyEnable",
        ])
        .creation_flags(0x08000000)
        .output()
        .ok()?;
    if !out.status.success() {
        return None;
    }
    let text = String::from_utf8_lossy(&out.stdout);
    // "0x1" means on.
    if !text.contains("0x1") {
        return None;
    }
    let out = std::process::Command::new("reg")
        .args([
            "query",
            r"HKCU\Software\Microsoft\Windows\CurrentVersion\Internet Settings",
            "/v",
            "ProxyServer",
        ])
        .creation_flags(0x08000000)
        .output()
        .ok()?;
    if !out.status.success() {
        return None;
    }
    let text = String::from_utf8_lossy(&out.stdout);
    // Last token on the REG_SZ line is the value: "host:port" or "http=...;https=...".
    for line in text.lines() {
        if line.contains("ProxyServer") && line.contains("REG_SZ") {
            let val = line.split_whitespace().last()?.to_string();
            if !val.is_empty() {
                return Some(val);
            }
        }
    }
    None
}

fn default_theme() -> String {
    "dark".into()
}

fn default_language() -> String {
    "zh".into()
}

/// Carry a settings file over to the Chinese UI default. Older builds
/// defaulted the language to English and saved that default into every
/// settings file: any settings change round-trips the whole struct, and so
/// does finishing onboarding. So a stored "en" is that leftover, not a
/// choice, until the file says otherwise — and after that an "en" picked on
/// purpose is kept, because by then the flag is set.
///
/// Applied on every load and persisted by the next save, so it is idempotent
/// whether or not anything was written back yet.
fn migrate_language(s: &mut Settings) {
    if s.language_migrated {
        return;
    }
    s.language_migrated = true;
    if s.language == "en" {
        s.language = default_language();
    }
}

fn default_minimize_to_tray() -> bool {
    true
}

fn default_api_enabled() -> bool {
    true
}

fn default_api_port() -> u16 {
    // forxybrowser: 40325 与 BifrostBrowser 的本地 API 冲突，默认 40326
    40326
}

fn default_api_token_ttl() -> u64 {
    30 * 24 * 60 * 60 // 30 days
}

/// Serializes load→mutate→save sequences on settings.json. Concurrent
/// writers (the UI settings form, engine install/remove callbacks, agent
/// tools, SMS prefs) each did unlocked load-modify-save, so a writer working
/// from a stale snapshot could revert another writer's field.
static SETTINGS_IO: std::sync::Mutex<()> = std::sync::Mutex::new(());

/// Hold this across bespoke merge sequences (e.g. the UI settings_save, which
/// needs the stored copy for its "empty means keep" contract).
pub fn io_lock() -> std::sync::MutexGuard<'static, ()> {
    SETTINGS_IO.lock().unwrap_or_else(|p| p.into_inner())
}

/// Locked load→mutate→save for simple field updates; the closure mutates the
/// freshly-loaded settings and the result is persisted atomically.
pub fn update<T>(f: impl FnOnce(&mut Settings) -> Result<T>) -> Result<T> {
    let _g = io_lock();
    let mut s = load()?;
    let out = f(&mut s)?;
    save(&s)?;
    Ok(out)
}

pub fn load() -> Result<Settings> {
    let path = store::settings_path()?;
    if !path.exists() {
        return Ok(Settings {
            browser_path: None,
            theme: default_theme(),
            language: default_language(),
            language_migrated: true,
            geo_checker: Some("ip-api.com".into()),
            screen_resolution_mode: Some("fingerprint".into()),
            helper_enabled: default_true(),
            camera_enabled: default_true(),
            helper_triggers: Vec::new(),
            minimize_to_tray: default_minimize_to_tray(),
            extra_args: String::new(),
            trim_background_traffic: default_true(),
            disable_component_update: false,
            data_root: None,
            api_enabled: default_api_enabled(),
            api_port: default_api_port(),
            api_secret: String::new(),
            api_token_ttl: default_api_token_ttl(),
            api_log_enabled: default_true(),
            first_screen_enabled: default_true(),
            onboarding_done: false,
            ip_quality_key: String::new(),
            network_mode: default_network_mode(),
            network_proxy: None,
            engine_id: None,
            ai_gateway: None,
            ai_packet_analysis: false,
            webhook: None,
            agent_memory: None,
            agent_prefs: None,
            report_schedule: None,
            sms_prefs: None,
            sync_backup_dir: None,
        });
    }
    let body = vault::read_text(&path).or_else(|_| fs::read_to_string(&path)).unwrap_or_default();
    let mut s: Settings = store::parse_json_or_backup(&path, &body)?;
    migrate_language(&mut s);
    Ok(s)
}

/// Load settings, generating + persisting the API JWT secret if it's
/// still empty.  Call once at startup before the server reads it.
pub fn ensure_secret() -> Result<Settings> {
    let mut s = load()?;
    if s.api_secret.is_empty() {
        s.api_secret = format!(
            "{}{}",
            uuid::Uuid::new_v4().simple(),
            uuid::Uuid::new_v4().simple()
        );
        save(&s)?;
    }
    Ok(s)
}

/// Split into switches on whitespace; quoted runs survive.
pub fn parse_extra_args(raw: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut cur = String::new();
    let mut quote: Option<char> = None;
    for ch in raw.chars() {
        match (quote, ch) {
            (Some(q), c) if c == q => quote = None,
            (Some(_), c) => cur.push(c),
            (None, c @ ('"' | '\'')) => quote = Some(c),
            (None, c) if c.is_whitespace() => {
                if !cur.is_empty() {
                    out.push(std::mem::take(&mut cur));
                }
            }
            (None, c) => cur.push(c),
        }
    }
    if !cur.is_empty() {
        out.push(cur);
    }
    out
}

pub fn save(s: &Settings) -> Result<()> {
    let body = serde_json::to_string_pretty(s)?;
    vault::write_text(&store::settings_path()?, &body)
}

