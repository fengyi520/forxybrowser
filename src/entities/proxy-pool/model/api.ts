import { invoke } from "@tauri-apps/api/core";
import type { AssignOutcome, PoolMember, PoolStats, ProxyPoolEntry } from "./types";
import type { ProxyEntry } from "../../proxy/model/types";

export const proxyPoolList = () => invoke<ProxyPoolEntry[]>("proxy_pool_list");

/** Create or update a pool (empty id = create). Refuses pools with no proxies. */
export const proxyPoolSave = (entry: ProxyPoolEntry) => invoke<ProxyPoolEntry>("proxy_pool_save", { entry });

export const proxyPoolDelete = (id: string) => invoke<void>("proxy_pool_delete", { id });

/** Next proxy id per the pool's rotation strategy (round-robin cursor advances). */
export const proxyPoolNext = (id: string) => invoke<string | null>("proxy_pool_next", { id });

/** Next pick resolved to a full proxy entry (for the rotation preview). */
export const proxyPoolResolve = (id: string) => invoke<ProxyEntry | null>("proxy_pool_resolve", { id });

/** Record a failed pick so rotation skips that proxy for a while. */
export const proxyPoolMarkFailure = (id: string, proxyId: string) =>
  invoke<void>("proxy_pool_mark_failure", { id, proxyId });

/** Per-member breakdown + counters for a pool's detail panel. */
export const proxyPoolInspect = (id: string) =>
  invoke<[PoolMember[], PoolStats]>("proxy_pool_inspect", { id });

/** Start every pool over from a clean failure history. */
export const proxyPoolClearFailures = (id: string) =>
  invoke<void>("proxy_pool_clear_failures", { id });

/** Drop members whose proxy was deleted. Returns the ids that went. */
export const proxyPoolPrune = (id: string) => invoke<string[]>("proxy_pool_prune", { id });

/** Hand out one exit per profile — N profiles land on N pool members. */
export const proxyPoolAssign = (id: string, profileIds: string[]) =>
  invoke<AssignOutcome>("proxy_pool_assign", { id, profileIds });

export const proxyPoolUnbind = (profileIds: string[]) =>
  invoke<number>("proxy_pool_unbind", { profileIds });

export const proxyPoolExportData = (id: string) =>
  invoke<Record<string, unknown>>("proxy_pool_export", { id });

export const proxyPoolImportData = (data: Record<string, unknown>) =>
  invoke<[ProxyPoolEntry, number]>("proxy_pool_import", { data });
