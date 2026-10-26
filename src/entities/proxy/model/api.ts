import { invoke } from "@tauri-apps/api/core";
import type { ProxyEntry, ProxyTestSnapshot, UpstreamProxy, ChainTestOutcome } from "./types";

export const proxyList = () => invoke<ProxyEntry[]>("proxy_list");
export const proxySave = (entry: ProxyEntry) => invoke<ProxyEntry>("proxy_save", { entry });

/** A blank entry for the "new proxy" dialog. */
export const emptyProxy = (): ProxyEntry => ({
  id: "",
  name: "",
  kind: "socks5",
  host: "",
  port: 1080,
  username: "",
  password: "",
  country: "",
  notes: "",
  use_upstream: false,
  source_id: "",
});
export const proxyDelete = (id: string) => invoke("proxy_delete", { id });
export const proxyFullTest = (entry: ProxyEntry) => invoke<ProxyTestSnapshot>("proxy_full_test", { entry });
/** Chain test: Settings → Network environment first, then this proxy, then the target. */
export const proxyFullTestChain = (entry: ProxyEntry, upstream: UpstreamProxy) =>
  invoke<ProxyTestSnapshot>("proxy_full_test_chain", { entry, upstream });
/** Link-layer chain diagnostic: hop1 (Settings env -> proxy), hop2 (proxy ->
 *  target) and the full chain with exit geo. Errors carry the reason (link
 *  off, or no upstream configured). */
export const proxyChainTest = (entry: ProxyEntry) =>
  invoke<ChainTestOutcome>("proxy_chain_test", { entry });
export const proxyLastTest = (id: string) => invoke<ProxyTestSnapshot | null>("proxy_last_test", { id });
export const proxyHistory = (id: string) => invoke<ProxyTestSnapshot[]>("proxy_history", { id });
export const proxyBulkParse = (text: string, kind: ProxyEntry["kind"]) => invoke<ProxyEntry[]>("proxy_bulk_parse", { text, kind });
export const proxyAiParse = (text: string) => invoke<ProxyEntry[]>("proxy_ai_parse", { text });
export const proxyBulkSave = (entries: any[]) => invoke<number>("proxy_bulk_save", { entries });
export const proxyBulkImport = (text: string, kind: string) => invoke<number>("proxy_bulk_import", { text, kind });
