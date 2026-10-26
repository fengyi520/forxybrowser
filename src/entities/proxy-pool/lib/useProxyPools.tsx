import { create } from "zustand";
import type { AssignOutcome, PoolMember, PoolStats, ProxyPoolEntry } from "../model/types";
import {
  proxyPoolAssign,
  proxyPoolClearFailures,
  proxyPoolDelete,
  proxyPoolInspect,
  proxyPoolList,
  proxyPoolMarkFailure,
  proxyPoolPrune,
  proxyPoolResolve,
  proxyPoolSave,
  proxyPoolUnbind,
} from "../model/api";
import { proxyList } from "../../proxy/model/api";
import type { ProxyEntry } from "../../proxy/model/types";
import { toast } from "../../../shared/lib/toast";
import { confirmModal } from "../../../shared/lib/confirm";
import { storeBus } from "../../../shared/lib/storeBus";

export type ProxyPoolStore = {
  status: "idle" | "loading" | "ready" | "error";
  error: string | null;
  pools: ProxyPoolEntry[];
  proxies: ProxyEntry[];
  search: string;
  editing: ProxyPoolEntry | null;
  previewOpen: boolean;
  previewPool: ProxyPoolEntry | null;
  previewProxy: ProxyEntry | null;
  previewLoading: boolean;
  /** Member breakdown per pool id, filled on demand by `inspectPool`. */
  members: Record<string, PoolMember[]>;
  poolStats: Record<string, PoolStats>;
  /** The pool whose "assign to environments" dialog is open. */
  assigning: ProxyPoolEntry | null;
  assignOutcome: AssignOutcome | null;
  assignBusy: boolean;

  init: () => Promise<void>;
  reload: () => Promise<void>;
  setSearch: (q: string) => void;
  setEditing: (p: ProxyPoolEntry | null) => void;
  setPreviewOpen: (pool: ProxyPoolEntry | null) => void;
  refreshPreview: () => Promise<void>;
  markFailure: (proxyId: string) => Promise<void>;
  inspectPool: (id: string) => Promise<void>;
  clearFailures: (id: string) => Promise<void>;
  prune: (id: string) => Promise<void>;
  setAssigning: (pool: ProxyPoolEntry | null) => void;
  assign: (poolId: string, profileIds: string[]) => Promise<void>;
  unbind: (profileIds: string[]) => Promise<void>;

  save: (entry: ProxyPoolEntry) => Promise<void>;
  remove: (id: string) => Promise<void>;
  proxyName: (id: string) => string;
};

export const useProxyPools = create<ProxyPoolStore>((set, get) => ({
  status: "idle",
  error: null,
  pools: [],
  proxies: [],
  search: "",
  editing: null,
  previewOpen: false,
  previewPool: null,
  previewProxy: null,
  previewLoading: false,
  members: {},
  poolStats: {},
  assigning: null,
  assignOutcome: null,
  assignBusy: false,

  init: async () => {
    set({ status: "loading", error: null });
    try {
      const [pools, proxies] = await Promise.all([proxyPoolList(), proxyList()]);
      set({ pools, proxies, status: "ready" });
    } catch (e) {
      set({ status: "error", error: String(e) });
    }
  },

  reload: async () => {
    try {
      const [pools, proxies] = await Promise.all([proxyPoolList(), proxyList()]);
      set({ pools, proxies, status: "ready" });
    } catch (e) {
      toast.err(String(e));
    }
  },

  setSearch: (search) => set({ search }),
  setEditing: (editing) => set({ editing }),

  setPreviewOpen: (previewPool) => {
    set({ previewOpen: !!previewPool, previewPool, previewProxy: null });
    if (previewPool) void get().refreshPreview();
  },

  refreshPreview: async () => {
    const { previewPool } = get();
    if (!previewPool) return;
    set({ previewLoading: true });
    try {
      const proxy = await proxyPoolResolve(previewPool.id);
      set({ previewProxy: proxy });
    } catch (e) {
      toast.err(String(e));
    } finally {
      set({ previewLoading: false });
    }
  },

  inspectPool: async (id) => {
    try {
      const [members, stats] = await proxyPoolInspect(id);
      set((s) => ({
        members: { ...s.members, [id]: members },
        poolStats: { ...s.poolStats, [id]: stats },
      }));
    } catch (e) {
      toast.err(String(e));
    }
  },

  clearFailures: async (id) => {
    try {
      await proxyPoolClearFailures(id);
      toast.ok("Rotation starts clean again");
      await get().refreshPreview();
    } catch (e) {
      toast.err(String(e));
    }
  },

  prune: async (id) => {
    try {
      const dropped = await proxyPoolPrune(id);
      toast.ok(dropped.length ? `Dropped ${dropped.length} deleted proxy(ies)` : "Nothing to drop");
      await get().reload();
      await get().inspectPool(id);
    } catch (e) {
      toast.err(String(e));
    }
  },

  setAssigning: (assigning) => set({ assigning, assignOutcome: null }),

  assign: async (poolId, profileIds) => {
    set({ assignBusy: true, assignOutcome: null });
    try {
      const outcome = await proxyPoolAssign(poolId, profileIds);
      set({ assignOutcome: outcome });
      if (outcome.skipped === 0) {
        toast.ok(`Bound ${outcome.assigned} environment(s)`);
      } else {
        // Parked members are the usual reason a pool comes up short, so the
        // message says so rather than just reporting a smaller number.
        toast.err(`Bound ${outcome.assigned}, skipped ${outcome.skipped} — parked nodes are not handed out`);
      }
      await get().reload();
      await get().inspectPool(poolId);
    } catch (e) {
      toast.err(String(e));
    } finally {
      set({ assignBusy: false });
    }
  },

  unbind: async (profileIds) => {
    try {
      const n = await proxyPoolUnbind(profileIds);
      toast.ok(`Cleared ${n} binding(s)`);
      await get().reload();
    } catch (e) {
      toast.err(String(e));
    }
  },

  markFailure: async (proxyId) => {
    const { previewPool } = get();
    if (!previewPool) return;
    try {
      await proxyPoolMarkFailure(previewPool.id, proxyId);
      toast.ok("Proxy marked failed — next pick skips it");
      await get().refreshPreview();
    } catch (e) {
      toast.err(String(e));
    }
  },

  save: async (entry) => {
    try {
      await proxyPoolSave(entry);
      toast.ok(entry.id ? "Proxy pool saved" : "Proxy pool added");
      storeBus.emit("proxies");
      get().reload();
      set({ editing: null });
    } catch (e) {
      toast.err(String(e));
    }
  },

  remove: async (id) => {
    if ((await confirmModal({ title: "Delete proxy pool", message: "Delete this proxy pool?", danger: true })) !== true) return;
    try {
      await proxyPoolDelete(id);
      get().reload();
      toast.ok("Proxy pool deleted");
    } catch (e) {
      toast.err(String(e));
    }
  },

  proxyName: (id) => {
    const p = get().proxies.find((x) => x.id === id);
    return p ? (p.name || `${p.host}:${p.port}`) : "—";
  },
}));
