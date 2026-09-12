import { create } from "zustand";
import type { ProxyPoolEntry } from "../model/types";
import { proxyPoolDelete, proxyPoolList, proxyPoolMarkFailure, proxyPoolResolve, proxyPoolSave } from "../model/api";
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

  init: () => Promise<void>;
  reload: () => Promise<void>;
  setSearch: (q: string) => void;
  setEditing: (p: ProxyPoolEntry | null) => void;
  setPreviewOpen: (pool: ProxyPoolEntry | null) => void;
  refreshPreview: () => Promise<void>;
  markFailure: (proxyId: string) => Promise<void>;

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
