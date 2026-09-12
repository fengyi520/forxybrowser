import { invoke } from "@tauri-apps/api/core";
import type { ProxyPoolEntry } from "./types";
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
