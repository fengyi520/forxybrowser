import { create } from "zustand";
import { listen } from "@tauri-apps/api/event";
import type {
  BatchItem,
  HealthConfig,
  HealthRecord,
  HealthStats,
  PreviewResult,
  SubFormat,
  Subscription,
} from "../model/types";
import { defaultHealthConfig } from "../model/types";
import {
  proxyHealthBatch,
  proxyHealthConfigGet,
  proxyHealthConfigSet,
  proxyHealthRecords,
  proxyHealthRetry,
  proxyHealthStats,
  proxyHealthSweep,
  proxySubDelete,
  proxySubFetchPreview,
  proxySubList,
  proxySubPreview,
  proxySubRefresh,
  proxySubSave,
} from "../model/api";
import { proxyList } from "../../proxy/model/api";
import type { ProxyEntry } from "../../proxy/model/types";
import { toast } from "../../../shared/lib/toast";
import { confirmModal } from "../../../shared/lib/confirm";
import { storeBus } from "../../../shared/lib/storeBus";

const EMPTY_STATS: HealthStats = {
  total: 0,
  healthy: 0,
  failing: 0,
  isolated: 0,
  unknown: 0,
  last_sweep_at: null,
};

export type ProxySourcesStore = {
  status: "idle" | "loading" | "ready" | "error";
  error: string | null;
  subs: Subscription[];
  health: HealthRecord[];
  healthStats: HealthStats;
  config: HealthConfig;
  proxies: ProxyEntry[];
  search: string;
  /** Subscription rows that have not finished a refresh yet. */
  refreshing: Record<string, boolean>;

  /** Preview dialog state. */
  preview: PreviewResult | null;
  previewOpen: boolean;
  previewLoading: boolean;
  previewError: string;

  /** Batch-test progress, streamed from the backend. */
  batch: { done: number; total: number; ok: number; failed: number } | null;
  batchItems: BatchItem[];

  editing: Subscription | null;

  init: () => Promise<void>;
  reload: () => Promise<void>;
  setSearch: (q: string) => void;
  setEditing: (s: Subscription | null) => void;

  save: (sub: Subscription) => Promise<void>;
  remove: (id: string) => Promise<void>;
  refresh: (id: string) => Promise<void>;
  refreshAll: () => Promise<void>;

  previewBody: (body: string, format: SubFormat) => Promise<void>;
  previewUrl: (url: string, format: SubFormat, userAgent: string) => Promise<void>;
  closePreview: () => void;

  sweep: () => Promise<void>;
  retry: (proxyId: string) => Promise<void>;
  testSelection: (ids: string[]) => Promise<void>;
  saveConfig: (cfg: HealthConfig) => Promise<void>;

  healthFor: (proxyId: string) => HealthRecord | undefined;
  proxyName: (proxyId: string) => string;
  installEvents: () => () => void;
};

export const useProxySources = create<ProxySourcesStore>((set, get) => ({
  status: "idle",
  error: null,
  subs: [],
  health: [],
  healthStats: EMPTY_STATS,
  config: defaultHealthConfig(),
  proxies: [],
  search: "",
  refreshing: {},

  preview: null,
  previewOpen: false,
  previewLoading: false,
  previewError: "",

  batch: null,
  batchItems: [],

  editing: null,

  init: async () => {
    set({ status: "loading", error: null });
    try {
      const [subs, health, healthStats, config, proxies] = await Promise.all([
        proxySubList(),
        proxyHealthRecords(),
        proxyHealthStats(),
        proxyHealthConfigGet(),
        proxyList(),
      ]);
      set({ subs, health, healthStats, config, proxies, status: "ready" });
    } catch (e) {
      set({ status: "error", error: String(e) });
    }
  },

  reload: async () => {
    try {
      const [subs, health, healthStats, proxies] = await Promise.all([
        proxySubList(),
        proxyHealthRecords(),
        proxyHealthStats(),
        proxyList(),
      ]);
      set({ subs, health, healthStats, proxies, status: "ready" });
    } catch (e) {
      toast.err(String(e));
    }
  },

  setSearch: (search) => set({ search }),
  setEditing: (editing) => set({ editing }),

  save: async (sub) => {
    try {
      await proxySubSave(sub);
      toast.ok(sub.id ? "Source saved" : "Source added");
      storeBus.emit("proxies");
      await get().reload();
      set({ editing: null });
    } catch (e) {
      toast.err(String(e));
    }
  },

  remove: async (id) => {
    const sub = get().subs.find((s) => s.id === id);
    const owned = get().proxies.filter((p) => p.source_id === id).length;
    const answer = await confirmModal({
      title: "Delete source",
      message:
        owned > 0
          ? `Delete "${sub?.name ?? id}" and the ${owned} proxy(ies) it owns? Anything hand-added, or owned by another source, is left alone.`
          : `Delete "${sub?.name ?? id}"?`,
      danger: true,
    });
    if (answer !== true) return;
    try {
      const n = await proxySubDelete(id);
      toast.ok(n > 0 ? `Source deleted, ${n} proxy(ies) retired` : "Source deleted");
      storeBus.emit("proxies");
      await get().reload();
    } catch (e) {
      toast.err(String(e));
    }
  },

  refresh: async (id) => {
    set((s) => ({ refreshing: { ...s.refreshing, [id]: true } }));
    try {
      const summary = await proxySubRefresh(id);
      if (summary.error) {
        toast.err(`${summary.name}: ${summary.error}`);
      } else {
        toast.ok(
          `${summary.name}: +${summary.added} ~${summary.updated} −${summary.removed}` +
            (summary.skipped > 0 ? `, ${summary.skipped} unsupported` : ""),
        );
      }
      storeBus.emit("proxies");
      await get().reload();
    } catch (e) {
      toast.err(String(e));
    } finally {
      set((s) => {
        const next = { ...s.refreshing };
        delete next[id];
        return { refreshing: next };
      });
    }
  },

  refreshAll: async () => {
    const todo = get().subs.filter((s) => s.enabled);
    if (todo.length === 0) {
      toast.err("No enabled sources to refresh");
      return;
    }
    for (const sub of todo) {
      await get().refresh(sub.id);
    }
  },

  previewBody: async (body, format) => {
    set({ previewLoading: true, previewError: "", preview: null });
    try {
      set({ preview: await proxySubPreview(body, format) });
    } catch (e) {
      set({ previewError: String(e) });
    } finally {
      set({ previewLoading: false });
    }
  },

  previewUrl: async (url, format, userAgent) => {
    if (!url.trim()) {
      set({ previewError: "Enter a URL to check." });
      return;
    }
    set({ previewLoading: true, previewError: "", preview: null });
    try {
      set({ preview: await proxySubFetchPreview(url, format, userAgent) });
    } catch (e) {
      set({ previewError: String(e) });
    } finally {
      set({ previewLoading: false });
    }
  },

  closePreview: () => set({ preview: null, previewOpen: false, previewError: "" }),

  sweep: async () => {
    try {
      const n = await proxyHealthSweep();
      toast.ok(`Probed ${n} prox${n === 1 ? "y" : "ies"}`);
      await get().reload();
    } catch (e) {
      toast.err(String(e));
    }
  },

  retry: async (proxyId) => {
    try {
      const rec = await proxyHealthRetry(proxyId);
      if (rec.state === "healthy") toast.ok(`${get().proxyName(proxyId)} answered in ${rec.latency_ms ?? "?"} ms`);
      else toast.err(`${get().proxyName(proxyId)}: ${rec.last_error || rec.state}`);
      await get().reload();
    } catch (e) {
      toast.err(String(e));
    }
  },

  testSelection: async (ids) => {
    if (ids.length === 0) {
      toast.err("Select at least one proxy");
      return;
    }
    set({ batch: { done: 0, total: ids.length, ok: 0, failed: 0 }, batchItems: [] });
    try {
      const outcome = await proxyHealthBatch(ids);
      set({
        batch: { done: outcome.done, total: outcome.total, ok: outcome.ok, failed: outcome.failed },
        batchItems: outcome.items,
      });
      if (outcome.failed === 0) toast.ok(`All ${outcome.ok} answered`);
      else toast.err(`${outcome.failed} of ${outcome.total} failed`);
      await get().reload();
    } catch (e) {
      toast.err(String(e));
      set({ batch: null });
    }
  },

  saveConfig: async (cfg) => {
    try {
      set({ config: await proxyHealthConfigSet(cfg) });
      toast.ok("Monitor settings saved");
    } catch (e) {
      toast.err(String(e));
    }
  },

  healthFor: (proxyId) => get().health.find((h) => h.proxy_id === proxyId),

  proxyName: (proxyId) => {
    const p = get().proxies.find((x) => x.id === proxyId);
    return p ? p.name || `${p.host}:${p.port}` : "—";
  },

  /// Live batch progress and the summary the background sweep publishes.
  installEvents: () => {
    const unlisten: Array<() => void> = [];
    void listen<{ done: number; total: number; ok: number; failed: number; items: BatchItem[] }>(
      "proxy-health-batch",
      (e) => {
        const p = e.payload;
        set((s) => ({
          batch: { done: p.done, total: p.total, ok: p.ok, failed: p.failed },
          batchItems: [...s.batchItems, ...(p.items ?? [])],
        }));
      },
    ).then((un) => unlisten.push(un));
    void listen<HealthStats>("proxy-health", (e) => {
      set({ healthStats: e.payload });
      // The sweep changed verdicts, so the records are stale too.
      void proxyHealthRecords().then((health) => set({ health }));
    }).then((un) => unlisten.push(un));
    return () => unlisten.forEach((f) => f());
  },
}));
