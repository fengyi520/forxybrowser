export type Theme = "dark" | "light";
export type Section =
  | "browsers"
  | "runtime"
  | "accounts"
  | "proxies"
  | "proxy-pool"
  | "proxy-sources"
  | "engines"
  | "scripts"
  | "fingerprint-check"
  | "fingerprints"
  | "fingerprint-templates"
  | "extensions"
  | "bookmarks"
  | "schedules"
  | "reports"
  | "sync"
  | "network-hooks"
  | "test-cases"
  | "packets"
  | "replays"
  | "ui-replays"
  | "sms"
  | "email"
  | "workflows"
  | "trash"
  | "api"
  | "projects"
  | "settings";

export type ToastItem = { id: number; kind: "ok" | "err" | "info"; text: string };

export type ConfirmButton = { label: string; value: any; danger?: boolean; primary?: boolean };
export type ConfirmReq = {
  title?: string;
  message: string;
  buttons: ConfirmButton[];
  resolve: (v: any) => void;
};

export type ContextItem = { label: string; onClick: () => void; danger?: boolean; sep?: boolean };

export type OsPlatform = "macOS" | "Windows" | "Linux";

export type IconProps = { size?: number; className?: string };

export type FieldProps = {
  label: string;
  value: string;
  onChange: (v: string) => void;
  type?: string;
  placeholder?: string;
  mono?: boolean;
};

export type CSOption<T> = { value: T; label: string };

export type RtSpec = {
  browser: { key: string; label: string };
  widevine: { key: string; label: string } | null;
};
export type RtStatus = {
  installed: boolean;
  binary_path: string | null;
  installed_browser_etag: string | null;
  remote_browser_etag: string | null;
  update_available: boolean;
  spec: RtSpec | null;
  fingerprints_installed: boolean;
  /** The published engine wants a newer launcher; no engine update is offered. */
  needs_newer_launcher: boolean;
  min_launcher_version: string | null;
  launcher_version: string;
};
export type RtProgress = {
  label: string;
  phase: "download" | "extract" | "retry" | "local";
  received: number;
  total: number;
  percent: number;
  /** present when phase === "retry" */
  attempt?: number;
  max?: number;
};
export type RtEngineStatus = {
  id: string;
  label: string;
  archive_key: string;
  installed: boolean;
  binary_path: string | null;
  installed_etag: string | null;
  remote_etag: string | null;
  update_available: boolean;
  installed_version: string | null;
  remote_version: string | null;
  engine_build: string | null;
  needs_newer_launcher: boolean;
  /** True when this engine is the one new windows launch with. */
  current: boolean;
};
export type RtUpdate = {
  current: string;
  latest: string | null;
  update_available: boolean;
  release_url: string | null;
};
/** Progress of `launcher_update_apply`, emitted as `launcher:update`. */
export type LauncherUpdateProgress = {
  phase: "download" | "install";
  received: number;
  total: number | null;
};

/** One hop of the network chain shown on the Browsers page. */
export type NetworkHop = {
  kind: "local" | "system_proxy" | "browser_proxy" | "target" | string;
  /** English label; translated client-side via `t()`. */
  label: string;
  detail: string | null;
};

/** The path browser traffic takes, derived from current network settings. */
export type NetworkChain = {
  hops: NetworkHop[];
  /** Configuration caveat (e.g. mode says proxy but none configured). */
  note: string | null;
  /** Fixed hint about profile-bound proxies reshaping the chain. */
  bound_note: string | null;
};

