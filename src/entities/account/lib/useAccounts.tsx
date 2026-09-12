import { create } from "zustand";
import type { AccountEntry, AccountStats, BatchCookieCheckResult } from "../model/types";
import {
  accountCheckCookies,
  accountDelete,
  accountImportFromProfile,
  accountSave,
  accountsBatchSetStatus,
  accountsList,
  accountsStats,
} from "../model/api";
import { profileList } from "../../profile/model/api";
import { proxyList } from "../../proxy/model/api";
import type { ProfileMeta } from "../../profile/model/types";
import type { ProxyEntry } from "../../proxy/model/types";
import { toast } from "../../../shared/lib/toast";
import { confirmModal } from "../../../shared/lib/confirm";
import { storeBus } from "../../../shared/lib/storeBus";

export type AccountStatusFilter = AccountEntry["status"] | "all";

export function filterAccounts(accounts: AccountEntry[], status: AccountStatusFilter, platform: string, search: string): AccountEntry[] {
  const q = search.trim().toLowerCase();
  return accounts.filter((a) => {
    if (status !== "all" && a.status !== status) return false;
    if (platform !== "all" && a.platform !== platform) return false;
    if (!q) return true;
    return (
      a.account_name.toLowerCase().includes(q) ||
      a.platform.toLowerCase().includes(q) ||
      a.tags.some((tag) => tag.toLowerCase().includes(q)) ||
      a.notes.toLowerCase().includes(q)
    );
  });
}

/** Distinct platforms present in the current account list, for the filter dropdown. */
export function accountPlatforms(accounts: AccountEntry[]): string[] {
  const seen = new Map<string, boolean>();
  for (const a of accounts) seen.set(a.platform, true);
  return [...seen.keys()].sort();
}

export type AccountStore = {
  status: "idle" | "loading" | "ready" | "error";
  error: string | null;
  accounts: AccountEntry[];
  stats: AccountStats | null;
  profiles: ProfileMeta[];
  proxies: ProxyEntry[];

  statusFilter: AccountStatusFilter;
  platformFilter: string;
  search: string;
  selected: Set<string>;
  editing: AccountEntry | null;
  importOpen: boolean;
  batchOpen: boolean;
  cookieCheckOpen: boolean;
  batchProxyOpen: boolean;
  exportOpen: boolean;

  init: () => Promise<void>;
  reload: () => Promise<void>;
  setStatusFilter: (s: AccountStatusFilter) => void;
  setPlatformFilter: (p: string) => void;
  setSearch: (q: string) => void;
  select: (id: string, checked: boolean) => void;
  clearSelected: () => void;
  setEditing: (a: AccountEntry | null) => void;
  setImportOpen: (open: boolean) => void;
  setBatchOpen: (open: boolean) => void;
  setCookieCheckOpen: (open: boolean) => void;
  setBatchProxyOpen: (open: boolean) => void;
  setExportOpen: (open: boolean) => void;

  save: (entry: AccountEntry) => Promise<void>;
  remove: (id: string) => Promise<void>;
  removeSelected: () => Promise<void>;
  importFromProfile: (profileId: string, platform: string) => Promise<void>;
  checkCookies: (id: string) => Promise<void>;
  batchSetStatus: (newStatus: AccountEntry["status"]) => Promise<number>;
  batchCheckCookies: (onProgress?: (done: number, total: number) => void) => Promise<BatchCookieCheckResult>;
  markVerification: (ids: string[]) => Promise<number>;
  batchSetProxy: (proxyId: string) => Promise<number>;

  profileName: (id: string | null) => string;
  proxyName: (id: string | null) => string;
};

export const useAccounts = create<AccountStore>((set, get) => ({
  status: "idle",
  error: null,
  accounts: [],
  stats: null,
  profiles: [],
  proxies: [],

  statusFilter: "all",
  platformFilter: "all",
  search: "",
  selected: new Set<string>(),
  editing: null,
  importOpen: false,
  batchOpen: false,
  cookieCheckOpen: false,
  batchProxyOpen: false,
  exportOpen: false,

  init: async () => {
    set({ status: "loading", error: null });
    try {
      const [accounts, stats, profiles, proxies] = await Promise.all([
        accountsList(),
        accountsStats(),
        profileList(),
        proxyList(),
      ]);
      set({ accounts, stats, profiles, proxies, status: "ready" });
    } catch (e) {
      set({ status: "error", error: String(e) });
    }
  },

  reload: async () => {
    try {
      const [accounts, stats, profiles, proxies] = await Promise.all([
        accountsList(),
        accountsStats(),
        profileList(),
        proxyList(),
      ]);
      set({ accounts, stats, profiles, proxies, status: "ready" });
    } catch (e) {
      toast.err(String(e));
    }
  },

  setStatusFilter: (statusFilter) => set({ statusFilter }),
  setPlatformFilter: (platformFilter) => set({ platformFilter }),
  setSearch: (search) => set({ search }),

  select: (id, checked) => {
    const next = new Set(get().selected);
    if (checked) next.add(id);
    else next.delete(id);
    set({ selected: next });
  },
  clearSelected: () => set({ selected: new Set<string>() }),
  setEditing: (editing) => set({ editing }),
  setImportOpen: (importOpen) => set({ importOpen }),
  setBatchOpen: (batchOpen) => set({ batchOpen }),
  setCookieCheckOpen: (cookieCheckOpen) => set({ cookieCheckOpen }),
  setBatchProxyOpen: (batchProxyOpen) => set({ batchProxyOpen }),
  setExportOpen: (exportOpen) => set({ exportOpen }),

  save: async (entry) => {
    try {
      const saved = await accountSave(entry);
      toast.ok(entry.id ? "Account saved" : "Account added");
      storeBus.emit("accounts");
      get().reload();
      set({ editing: null });
      void saved;
    } catch (e) {
      toast.err(String(e));
    }
  },

  remove: async (id) => {
    if ((await confirmModal({ title: "Delete account", message: "Delete this account?", danger: true })) !== true) return;
    try {
      await accountDelete(id);
      storeBus.emit("accounts");
      get().reload();
      toast.ok("Account deleted");
    } catch (e) {
      toast.err(String(e));
    }
  },

  removeSelected: async () => {
    const { selected } = get();
    const ids = [...selected];
    if (ids.length === 0) return;
    if ((await confirmModal({ title: "Delete accounts", message: `Delete ${ids.length} account${ids.length === 1 ? "" : "s"}?`, danger: true })) !== true) return;
    for (const id of ids) {
      try {
        await accountDelete(id);
      } catch (e) {
        toast.err(String(e));
      }
    }
    set({ selected: new Set<string>() });
    storeBus.emit("accounts");
    get().reload();
    toast.ok(`Deleted ${ids.length}`);
  },

  importFromProfile: async (profileId, platform) => {
    try {
      await accountImportFromProfile(profileId, platform || null);
      toast.ok("Account registered from profile");
      storeBus.emit("accounts");
      get().reload();
      set({ importOpen: false });
    } catch (e) {
      toast.err(String(e));
    }
  },

  checkCookies: async (id) => {
    try {
      await accountCheckCookies(id);
      toast.ok("Cookie check done");
      get().reload();
    } catch (e) {
      toast.err(String(e));
    }
  },

  batchSetStatus: async (newStatus) => {
    const { statusFilter, platformFilter } = get();
    try {
      const n = await accountsBatchSetStatus(
        newStatus,
        statusFilter === "all" ? null : statusFilter,
        platformFilter === "all" ? null : platformFilter,
      );
      storeBus.emit("accounts");
      get().reload();
      set({ batchOpen: false, selected: new Set<string>() });
      toast.ok(`Updated ${n} account${n === 1 ? "" : "s"}`);
      return n;
    } catch (e) {
      toast.err(String(e));
      return 0;
    }
  },

  batchCheckCookies: async (onProgress) => {
    const candidates = get().accounts.filter((a) => a.profile_id);
    const result: BatchCookieCheckResult = { checked: 0, ok: 0, empty: [], noProfile: [], errors: 0 };
    let done = 0;
    const total = candidates.length;
    for (const a of candidates) {
      try {
        const updated = await accountCheckCookies(a.id);
        result.checked += 1;
        if (updated.cookie_status === "empty") result.empty.push(updated);
        else if (updated.cookie_status === "no_profile") result.noProfile.push(updated);
        else result.ok += 1;
      } catch (e) {
        result.errors += 1;
      }
      done += 1;
      onProgress?.(done, total);
    }
    storeBus.emit("accounts");
    await get().reload();
    return result;
  },

  markVerification: async (ids) => {
    const accounts = get().accounts;
    let n = 0;
    for (const id of ids) {
      const a = accounts.find((x) => x.id === id);
      if (!a || a.status === "verification") continue;
      try {
        await accountSave({ ...a, status: "verification" });
        n += 1;
      } catch (e) {
        toast.err(String(e));
      }
    }
    storeBus.emit("accounts");
    await get().reload();
    return n;
  },

  batchSetProxy: async (proxyId) => {
    const { selected, accounts } = get();
    const ids = [...selected];
    let n = 0;
    for (const id of ids) {
      const a = accounts.find((x) => x.id === id);
      if (!a) continue;
      try {
        await accountSave({ ...a, proxy_id: proxyId || null });
        n += 1;
      } catch (e) {
        toast.err(String(e));
      }
    }
    set({ selected: new Set<string>() });
    storeBus.emit("accounts");
    await get().reload();
    return n;
  },

  profileName: (id) => get().profiles.find((p) => p.id === id)?.name ?? "—",
  proxyName: (id) => {
    if (!id) return "—";
    const p = get().proxies.find((x) => x.id === id);
    return p ? (p.name || `${p.host}:${p.port}`) : "—";
  },
}));