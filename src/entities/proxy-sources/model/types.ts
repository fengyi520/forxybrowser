/// Proxy subscription + health domain model — mirrors `src-tauri/src/proxy_sub.rs`
/// and `src-tauri/src/proxy_health.rs`.
///
/// A subscription is a URL (or a pasted body) that yields proxy nodes. The
/// health monitor is the durable verdict on those nodes: it parks one that has
/// failed `isolate_after` checks in a row, and pool rotation skips parked nodes
/// entirely.

export type SubFormat = "auto" | "plain" | "base64" | "clash" | "share";

export const SUB_FORMATS: SubFormat[] = ["auto", "plain", "base64", "clash", "share"];

export const SUB_FORMAT_LABELS: Record<SubFormat, string> = {
  auto: "Detect automatically",
  plain: "Plain lines",
  base64: "Base64 blob",
  clash: "Clash / mihomo YAML",
  share: "Share links",
};

/** A node that was understood but cannot be launched, with the reason. */
export type SkippedNode = {
  /** Protocol as written upstream: "vmess", "ss", "hysteria2", … */
  scheme: string;
  name: string;
  /** "unsupported" | "malformed" | "unmatched" — what the UI translates. */
  code?: string;
  params?: string[];
  /** English rendering, for logs and callers without a translator. */
  reason: string;
};

export type Subscription = {
  id: string;
  name: string;
  /** Empty when the nodes were pasted rather than fetched. */
  url: string;
  /** Cached body; the source of truth when `url` is empty. */
  body: string;
  format: SubFormat;
  enabled: boolean;
  /** Seconds between automatic refreshes; 0 = refresh by hand only. */
  interval_secs: number;
  user_agent: string;
  last_refresh_at: string | null;
  /** "never" | "ok" | "error" */
  last_status: string;
  last_error: string;
  last_added: number;
  last_updated: number;
  last_removed: number;
  node_count: number;
  usable_count: number;
  skipped: SkippedNode[];
  created_at: string;
};

/** What one refresh changed. */
export type RefreshSummary = {
  source_id: string;
  name: string;
  added: number;
  updated: number;
  removed: number;
  usable: number;
  skipped: number;
  skipped_by_scheme: [string, number][];
  error: string | null;
};

/** One parsed node, flattened for display. Never carries a password. */
export type PreviewSample = {
  name: string;
  kind: string;
  host: string;
  port: number;
  username: string;
  country: string;
};

export type PreviewResult = {
  /** The reader that was actually used, after auto-detection. */
  format: SubFormat;
  usable: number;
  skipped: number;
  skipped_by_scheme: [string, number][];
  samples: PreviewSample[];
  skipped_samples: SkippedNode[];
  error: string | null;
};

export type HealthState = "unknown" | "healthy" | "failing" | "isolated";

export const HEALTH_STATES: HealthState[] = ["unknown", "healthy", "failing", "isolated"];

export const HEALTH_LABELS: Record<HealthState, string> = {
  unknown: "Never checked",
  healthy: "Healthy",
  failing: "Failing",
  isolated: "Parked",
};

export type HealthRecord = {
  proxy_id: string;
  state: HealthState;
  consecutive_failures: number;
  consecutive_ok: number;
  checks: number;
  failures: number;
  last_check_at: string | null;
  last_ok_at: string | null;
  last_error: string;
  latency_ms: number | null;
  isolated_at: string | null;
};

export type HealthConfig = {
  enabled: boolean;
  /** Seconds between sweeps. */
  interval_secs: number;
  /** Per-probe ceiling. */
  timeout_secs: number;
  /** Consecutive failures before a node is parked. */
  isolate_after: number;
  /** Consecutive successes needed to clear a parked node. */
  recover_after: number;
  concurrency: number;
  /** Probe parked nodes only every Nth sweep. */
  isolated_every: number;
  skip_ids: string[];
};

export type HealthStats = {
  total: number;
  healthy: number;
  failing: number;
  isolated: number;
  unknown: number;
  last_sweep_at: string | null;
};

export type BatchItem = {
  proxy_id: string;
  name: string;
  ok: boolean;
  latency_ms: number | null;
  error: string;
};

export type BatchOutcome = {
  done: number;
  total: number;
  ok: number;
  failed: number;
  items: BatchItem[];
};

/** A blank subscription for the "new source" dialog (empty id = create). */
export const emptySubscription = (): Subscription => ({
  id: "",
  name: "",
  url: "",
  body: "",
  format: "auto",
  enabled: true,
  interval_secs: 0,
  user_agent: "",
  last_refresh_at: null,
  last_status: "never",
  last_error: "",
  last_added: 0,
  last_updated: 0,
  last_removed: 0,
  node_count: 0,
  usable_count: 0,
  skipped: [],
  created_at: "",
});

export const defaultHealthConfig = (): HealthConfig => ({
  enabled: true,
  interval_secs: 300,
  // 15s floor matches the backend's MIN_PROBE_SECS: residential exits need
  // 8–24 s just to dial, so 12 s reported live nodes as dead.
  timeout_secs: 15,
  isolate_after: 3,
  recover_after: 1,
  concurrency: 8,
  isolated_every: 6,
  skip_ids: [],
});
