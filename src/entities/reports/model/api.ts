import { invoke } from "@tauri-apps/api/core";
import type { ReportsHistory, HealthScanResult } from "./types";

/** Latest saved weekly reports, health snapshots and fired alerts (newest first). */
export const reportsHistory = (kind?: string, limit?: number) =>
  invoke<ReportsHistory>("reports_history", { kind: kind ?? "", limit: limit ?? 20 });

/** Generate + persist a weekly report right now; returns the Markdown text. */
export const reportsGenerateWeekly = () => invoke<string>("reports_generate_weekly");

/** Run a health scan now: fire proactive webhooks, persist a snapshot. */
export const reportsHealthScan = () => invoke<HealthScanResult>("reports_health_scan");
