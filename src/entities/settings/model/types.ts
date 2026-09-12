export type Settings = {
  browser_path: string | null;
  theme: string;
  /** UI language: "en" (default) or "zh". */
  language?: string;
  geo_checker?: string | null;
  screen_resolution_mode?: string | null;
  api_enabled?: boolean;
  api_port?: number;
  api_secret?: string;
  /** Shard Helper: offer to fill forms a generated identity fits. */
  helper_enabled?: boolean;
  /** Which field kinds it reacts to. Empty means all of them. */
  helper_triggers?: string[];
  /** Profile's camera is ShardX's rather than the machine's. */
  camera_enabled?: boolean;
  /** Hide to the tray on close instead of quitting. */
  minimize_to_tray?: boolean;
  /** Appended to every launch, one per line. Applied last, so a repeat wins. */
  extra_args?: string;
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
  /** OpenAI-compatible gateway: upstream LLM + master switch. */
  ai_gateway?: {
    enabled: boolean;
    base_url: string;
    api_key: string;
    model: string;
  } | null;
};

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
};

/** Where the bundled MCP server landed, and a config to paste into a client. */
export type McpInstall = {
  path: string;
  /** Pretty-printed JSON: the `mcpServers` block, token and URL already filled in. */
  config: string;
};
