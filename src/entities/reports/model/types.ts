/** Saved report artifacts + fired-alert log, mirrored from Rust alerts.rs. */

/** One persisted weekly report (<config_root>/reports/weekly-<ts>.json). */
export type WeeklyReport = {
  /** File stem, e.g. "weekly-20260913-093000". */
  id: string;
  generated_at: string;
  /** Markdown body (Chinese, produced by the launcher). */
  markdown: string;
  /** One-line summary, e.g. "accounts=3 cookie_ok=2 failing_proxies=1". */
  summary: string;
};

/** One persisted health snapshot (<config_root>/reports/health-<ts>.json). */
export type HealthReport = {
  id: string;
  checked_at: string;
  accounts_ok: number;
  accounts_total: number;
  proxy_failing: number;
  alerts: HealthAlert[];
};

export type HealthAlert = {
  kind: "cookie" | "proxy";
  severity: "ok" | "info" | "warning" | "error";
  detail: string;
  /** cookie alerts */
  account_id?: string;
  account_name?: string;
  platform?: string;
  status?: string;
  /** proxy alerts */
  proxy_id?: string;
  name?: string;
};

/** One line in reports/fired.jsonl: a proactive alert webhook actually sent. */
export type FiredAlert = {
  at: string;
  event: string;
  details: Record<string, unknown>;
};

/** `reports_history` → { weekly, health, fired } — newest first. */
export type ReportsHistory = {
  weekly: WeeklyReport[];
  health: HealthReport[];
  fired: FiredAlert[];
};

/** Result of an on-demand health scan (reports_health_scan). */
export type HealthScanResult = {
  saved_id: string;
  report: HealthReport;
  fired_summary: FiredAlert[];
};
