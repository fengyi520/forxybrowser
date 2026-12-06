export type Settings = {
  browser_path: string | null;
  theme: string;
  /** UI language: "zh" (default) or "en". */
  language?: string;
  /**
   * Set once the stored language has been carried over to the Chinese default.
   * Files written by older builds lack it: their "en" was that build's default,
   * not a choice. Round-trips with the rest of the settings; never set by hand.
   */
  language_migrated?: boolean;
  geo_checker?: string | null;
  /** Optional IPQualityScore key; when present, proxy tests enrich the geo result with fraud_score + vpn/tor/hosting flags. */
  ip_quality_key?: string | null;
  screen_resolution_mode?: string | null;
  api_enabled?: boolean;
  api_port?: number;
  /** Lifetime (seconds) of bearer tokens minted by api_info / api_regenerate_token / mcp_install. */
  api_token_ttl?: number;
  /** Opt-in: allow captured packet data to be sent to the AI gateway. */
  ai_packet_analysis?: boolean;
  api_secret?: string;
  /** Shard Helper: offer to fill forms a generated identity fits. */
  helper_enabled?: boolean;
  /** Which field kinds it reacts to. Empty means all of them. */
  helper_triggers?: string[];
  /** Profile's camera is the app's virtual camera rather than the machine's. */
  camera_enabled?: boolean;
  /** Hide to the tray on close instead of quitting. */
  minimize_to_tray?: boolean;
  /** Appended to every launch, one per line. Applied last, so a repeat wins. */
  extra_args?: string;
  /** Keep the engine's own background fetches (extension auto-updates) off the wire. */
  trim_background_traffic?: boolean;
  /** Also skip component-update checks/downloads. Costs the Widevine CDM, i.e. DRM playback. */
  disable_component_update?: boolean;
  /** Network environment for windows with no proxy of their own. */
  network_mode?: string;
  /** The custom upstream proxy, used when network_mode === "custom". */
  network_proxy?: {
    kind: string;
    host: string;
    port: number;
    username: string;
    password: string;
  } | null;
  /** API request logging (JSONL under <config_root>/api_logs). */
  api_log_enabled?: boolean;
  /** Show the environment dashboard (network/system/accounts/IP) as the first tab. */
  first_screen_enabled?: boolean;
  /** Whether the three-step first-run onboarding has been completed. */
  onboarding_done?: boolean;
  /** OpenAI-compatible gateway: upstream LLM + master switch. */
  ai_gateway?: {
    enabled: boolean;
    base_url: string;
    api_key: string;
    model: string;
  } | null;
  /** Preferences for the built-in AI Agent (language, verbosity, confirmations). */
  agent_prefs?: AgentPrefs | null;
  /** Webhook event notification for automation dashboards. */
  webhook?: WebhookSettings | null;
  /** Backup / sync directory where .fxprofile archives are exported on demand. */
  sync_backup_dir?: string | null;
  /** Autonomous weekly report schedule (Proactive reports). */
  report_schedule?: ReportSchedule | null;
  /** SMS verification-code center (接码中心) provider connection. */
  sms_prefs?: SmsPrefs | null;
};

/** Connection + behaviour for the SMS verification-code center (5sim). */
export type SmsPrefs = {
  /** Provider slug ("5sim" today). */
  provider: string;
  /** Provider API root; defaults to https://5sim.net/v1. */
  base_url: string;
  /** Provider API key (vault-sealed with the rest of settings.json). */
  api_key: string;
  /** How often active orders are re-polled, ms. */
  poll_interval_ms: number;
  /** How long a rented number stays "active" locally, seconds. */
  expiry_secs: number;
};

/** Outbound webhook configuration (snake_case matches the Rust side). */
export type WebhookSettings = {
  enabled: boolean;
  /** Delivery channel: "generic" | "wecom_group" | "serverchan" | "pushplus". */
  channel: string;
  /** Generic/WeCom target URL; also carries the Server酱 key / Pushplus token for legacy configs. */
  url: string;
  /** Optional HMAC-SHA256 signing secret, sent as `X-Forxy-Signature` (generic only). */
  secret: string;
  /** Server酱 SendKey (channel = "serverchan"). */
  serverchan_key: string;
  /** pushplus.plus token (channel = "pushplus"). */
  pushplus_token: string;
  /** WeCom group robot webhook URL (channel = "wecom_group"). */
  wecom_url: string;
  /** Subscribed events; empty = all events. */
  events: string[];
  /** Request timeout in milliseconds. */
  timeout_ms: number;
};

/** One document in the Agent documentation index (builtin or user-imported). */
export type AgentDoc = {
  id: string;
  title: string;
  /** Free-form category, e.g. "启动" / "代理" / "AI 网关". */
  category: string;
  tags: string[];
  /** Plain text or Markdown body, searched as-is. */
  content: string;
  /** "builtin" | "user". */
  source: string;
  added_at: string;
};

export type AgentDocList = {
  docs: AgentDoc[];
  builtin_count: number;
  user_count: number;
};

/** Preferences for the built-in AI Agent; snake_case matches the Rust side. */
export type AgentPrefs = {
  /** "auto" (follow the user) | "zh" | "en". */
  language: string;
  /** "brief" | "normal" | "detailed". */
  verbosity: string;
  /** Ask the user before running state-changing tools (start/stop/save). */
  confirm_before_action: boolean;
  /** Require a second explicit approval for destructive tools. */
  danger_double_confirm: boolean;
  /** Cross-session memory (memory_set / memory_get / memory_profile). */
  memory_enabled: boolean;
  /** Allow proactive alerts (cookie expiry / failing proxy webhooks). */
  notifications_enabled: boolean;
};

/** Webhook test result from `webhook_test` (HTTP status + trimmed body). */
export type WebhookTestResult = {
  status: number;
  ok: boolean;
  body: string;
};

/** AI gateway probe: upstream round-trip latency + the model ids it exposes. */
export type AiGatewayTestResult = {
  latency_ms: number;
  models: string[];
};

/** All events the launcher can deliver, for the settings checklist. */
export const WEBHOOK_EVENTS: { value: string; label: string }[] = [
  { value: "profile.launched", label: "Profile launched" },
  { value: "profile.launch_failed", label: "Profile launch failed" },
  { value: "profile.exited", label: "Profile exited" },
  { value: "robot.started", label: "Cookies robot started" },
  { value: "robot.finished", label: "Cookies robot finished" },
  { value: "robot.failed", label: "Cookies robot failed" },
  { value: "schedule.triggered", label: "Scheduled task fired" },
  { value: "engine.install_done", label: "Engine install done" },
  { value: "engine.install_failed", label: "Engine install failed" },
  { value: "account.cookie_expired", label: "Account cookie expired" },
  { value: "proxy.failing", label: "Proxy failing (retries)" },
  { value: "report.weekly", label: "Weekly report" },
];

/** Where profiles, user-data, extensions and the trash live. */
export type DataRootInfo = {
  path: string;
  /** False while the data still sits in the config dir. */
  custom: boolean;
  migrating: boolean;
};

/** Progress of a data-root move, as `data-migration` events carry it. */
export type MigrationProgress = {
  phase: "scan" | "copy" | "verify" | "cleanup" | "done";
  done: number;
  total: number;
  percent: number;
  current: string;
};

/** The kinds the engine publishes, and what they are called to a person. */
export const HELPER_KINDS: { value: string; label: string }[] = [
  { value: "first_name",  label: "First name" },
  { value: "last_name",   label: "Last name" },
  { value: "full_name",   label: "Full name" },
  { value: "email",       label: "Email" },
  { value: "username",    label: "Username" },
  { value: "phone",       label: "Phone" },
  { value: "country",     label: "Country" },
  { value: "city",        label: "City" },
  { value: "postal_code", label: "Postcode" },
  { value: "street",      label: "Address" },
  { value: "birth_date",  label: "Date of birth" },
  { value: "birth_day",   label: "Birth day" },
  { value: "birth_month", label: "Birth month" },
  { value: "birth_year",  label: "Birth year" },
  { value: "gender",      label: "Gender" },
];

export type ApiInfo = {
  enabled: boolean;
  port: number;
  base_url: string;
  token: string;
  /** Token lifetime in days, as configured via api_token_ttl. */
  ttl_days: number;
};

/** Where the bundled MCP server landed, and a config to paste into a client. */
export type McpInstall = {
  path: string;
  /** Pretty-printed JSON: the `mcpServers` block, token and URL already filled in. */
  config: string;
};

/** Exit IP/location of the OS proxy, mirrored from Rust proxy::GeoInfo. */
export type SystemProxyGeo = {
  ip: string;
  country: string;
  country_code: string;
  region: string;
  city: string;
  isp: string;
  timezone: string;
  latitude: number;
  longitude: number;
  provider: string;
  proxy?: boolean | null;
  proxy_type?: string | null;
  is_vpn?: boolean | null;
  is_tor?: boolean | null;
  is_hosting?: boolean | null;
  fraud_score?: number | null;
  risk?: string;
};


/** Autonomous weekly report schedule. Matches Rust settings::ReportSchedule. */
export type ReportSchedule = {
  enabled: boolean;
  /** 1=Monday … 7=Sunday. */
  weekday: number;
  /** "HH:MM" 24h, e.g. "09:00". */
  time: string;
};

// ---- API Key 管理 (long-lived scoped keys) ----

/** One stored API key row — client-facing shape: no hash, no secret. */
export type ApiKey = {
  id: string;
  name: string;
  /** First 8 chars of the secret, display only ("fx_ab12..."). */
  key_prefix: string;
  /** ["read"] = read-only; ["read","write"] = full access. */
  permissions: string[];
  /** Bound project id; the key may only touch that project's profiles. */
  project_id: string | null;
  /** Unix seconds after which the key stops working; null = never. */
  expires_at: number | null;
  enabled: boolean;
  created_at: number;
  last_used_at: number | null;
};

/** Creation/rotation reply: the row plus the single-use plaintext secret. */
export type ApiKeyWithSecret = ApiKey & { secret: string };

/** Patch payload. `undefined` keeps the current value; `null` clears. */
export type ApiKeyPatch = {
  name?: string;
  permissions?: string[];
  project_id?: string | null;
  expires_at?: number | null;
  enabled?: boolean;
};

/** Relative lifetime option for a new key, in whole seconds. */
export const API_KEY_LIFETIMES: { value: number | null; label: string }[] = [
  { value: null, label: "Never expires" },
  { value: 3600, label: "1 hour" },
  { value: 86_400, label: "1 day" },
  { value: 604_800, label: "7 days" },
  { value: 2_592_000, label: "30 days" },
  { value: 31_536_000, label: "1 year" },
];


// ---- Data assets: portable profile archives, one-file backup, sync dir ---- 

/** What an exported `.fxprofile` archive contains (mirrors Rust profile_pack::ExportManifest). */
export type ExportManifest = {
  package: string;
  version: number;
  /** `@<unix_secs>` export time (project convention). */
  exported_at: string;
  /** The profile id the archive was made from. */
  source_id: string;
  name: string;
  folder: string;
  cookie_count: number;
  file_count: number;
  size_bytes: number;
};

/** Result of importing one `.fxprofile` archive. */
export type ImportResultItem = {
  profile: {
    id: string;
    name: string;
    folder: string;
  };
  /** True when the source id was already taken and a fresh copy was created. */
  re_ided: boolean;
  cookie_count: number;
  file_count: number;
};

/** What a one-file whole-data backup contains (mirrors Rust backup::BackupManifest). */
export type BackupManifest = {
  package: string;
  version: number;
  created_at: string;
  profile_count: number;
  cookie_count: number;
  fingerprint_count: number;
  config_files: string[];
  size_bytes: number;
};

/** Safe restore outcome — local state is never overwritten. */
export type RestoreReport = {
  restored_profiles: number;
  restored_userdata_files: number;
  restored_cookies: number;
  restored_fingerprints: number;
  restored_config: string[];
  skipped_profiles: string[];
  skipped_config: string[];
};

/** One `.fxprofile` archive waiting in the sync directory. */
export type SyncArchiveInfo = {
  name: string;
  path: string;
  size_bytes: number;
  modified_ms: number;
};
