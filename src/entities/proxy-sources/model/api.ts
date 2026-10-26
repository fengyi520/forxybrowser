import { invoke } from "@tauri-apps/api/core";
import type {
  BatchOutcome,
  HealthConfig,
  HealthRecord,
  HealthStats,
  PreviewResult,
  RefreshSummary,
  SubFormat,
  Subscription,
} from "./types";

// ---- subscriptions ----

export const proxySubList = () => invoke<Subscription[]>("proxy_sub_list");

export const proxySubSave = (sub: Subscription) => invoke<Subscription>("proxy_sub_save", { sub });

/** Delete a source **and** the proxies it owns; returns how many went with it. */
export const proxySubDelete = (id: string) => invoke<number>("proxy_sub_delete", { id });

export const proxySubOwnedCount = (id: string) => invoke<number>("proxy_sub_owned_count", { id });

/** Fetch + reconcile one source. */
export const proxySubRefresh = (id: string) => invoke<RefreshSummary>("proxy_sub_refresh", { id });

export const proxySubRefreshAll = () => invoke<RefreshSummary[]>("proxy_sub_refresh_all");

/** Read a body without saving anything. */
export const proxySubPreview = (body: string, format: SubFormat) =>
  invoke<PreviewResult>("proxy_sub_preview", { body, format });

/** Probe a URL's body and preview it in one step. */
export const proxySubFetchPreview = (url: string, format: SubFormat, userAgent: string) =>
  invoke<PreviewResult>("proxy_sub_fetch_preview", { url, format, userAgent });

// ---- health ----

export const proxyHealthStats = () => invoke<HealthStats>("proxy_health_stats");

export const proxyHealthRecords = () => invoke<HealthRecord[]>("proxy_health_records");

export const proxyHealthConfigGet = () => invoke<HealthConfig>("proxy_health_config_get");

export const proxyHealthConfigSet = (cfg: HealthConfig) =>
  invoke<HealthConfig>("proxy_health_config_set", { cfg });

/** Probe everything now instead of waiting for the next sweep. */
export const proxyHealthSweep = () => invoke<number>("proxy_health_sweep");

/** Probe an explicit selection in parallel; streams `proxy-health-batch`. */
export const proxyHealthBatch = (ids: string[]) =>
  invoke<BatchOutcome>("proxy_health_batch", { ids });

/** Clear one node's verdict and probe it again. */
export const proxyHealthRetry = (id: string) => invoke<HealthRecord>("proxy_health_retry", { id });
