import { create } from "zustand";
import type { MailMessage, MailStats, MailTest, Mailbox } from "../model/types";
import { emptyMailbox, type MailProvider } from "../model/types";
import {
  mailBatchTest,
  mailCreateTemp,
  mailDelete,
  mailList,
  mailMessageBody,
  mailMessages,
  mailPoolAllocate,
  mailPoolRelease,
  mailPoolReleaseAll,
  mailSave,
  mailSetManualCode,
  mailStats,
  mailTest,
} from "../model/api";
import { toast } from "../../../shared/lib/toast";
import { confirmModal } from "../../../shared/lib/confirm";
import { storeBus } from "../../../shared/lib/storeBus";

const EMPTY_STATS: MailStats = {
  total: 0,
  available: 0,
  in_use: 0,
  disabled: 0,
  error: 0,
  by_provider: [],
};

export type MailStore = {
  status: "idle" | "loading" | "ready" | "error";
  error: string | null;
  mailboxes: Mailbox[];
  stats: MailStats;
  search: string;
  providerFilter: MailProvider | "all";
  statusFilter: string;
  selected: string[];

  editing: Mailbox | null;
  /** The mailbox whose messages are open. */
  viewing: Mailbox | null;
  messages: MailMessage[];
  messagesLoading: boolean;
  messagesError: string;
  /** Full body of the message being read, keyed by message id. */
  bodies: Record<string, string>;
  testing: Record<string, MailTest>;
  /** Draft for the manual-code dialog. */
  manualCodeFor: Mailbox | null;

  init: () => Promise<void>;
  reload: () => Promise<void>;
  refreshStats: () => Promise<void>;
  setSearch: (q: string) => void;
  setProviderFilter: (p: MailProvider | "all") => void;
  setStatusFilter: (s: string) => void;

  setEditing: (m: Mailbox | null) => void;
  setManualCodeFor: (m: Mailbox | null) => void;
  toggleSelected: (id: string) => void;
  setSelected: (ids: string[]) => void;

  save: (m: Mailbox) => Promise<boolean>;
  remove: (id: string) => Promise<void>;
  test: (id: string) => Promise<void>;
  testAll: () => Promise<void>;
  createTemp: (name: string, baseUrl: string) => Promise<void>;

  openMessages: (m: Mailbox) => Promise<void>;
  closeMessages: () => void;
  loadBody: (messageId: string) => Promise<void>;

  allocate: (id: string) => Promise<void>;
  release: (id: string) => Promise<void>;
  releaseAll: () => Promise<void>;
  submitManualCode: (id: string, code: string, note: string) => Promise<void>;

  /**
   * NOTE: no filtered/computed getters belong on this store. A selector like
   * `useMail((s) => s.visible())` returns a fresh array per call, and zustand
   * v5 pipes selectors through `useSyncExternalStore`, whose `getSnapshot`
   * must be cached — a new reference every call reads as a changed snapshot and
   * React re-renders until it throws #185 (Maximum update depth exceeded).
   * Select the raw fields and go through `filterMailboxes` in a `useMemo`.
   */
  accountName: (id: string | null) => string;
};

export const useMail = create<MailStore>((set, get) => ({
  status: "idle",
  error: null,
  mailboxes: [],
  stats: EMPTY_STATS,
  search: "",
  providerFilter: "all",
  statusFilter: "",
  selected: [],

  editing: null,
  viewing: null,
  messages: [],
  messagesLoading: false,
  messagesError: "",
  bodies: {},
  testing: {},
  manualCodeFor: null,

  init: async () => {
    set({ status: "loading", error: null });
    try {
      const [mailboxes, stats] = await Promise.all([mailList(), mailStats()]);
      set({ mailboxes, stats, status: "ready" });
    } catch (e) {
      set({ status: "error", error: String(e) });
    }
  },

  reload: async () => {
    try {
      const [mailboxes, stats] = await Promise.all([mailList(), mailStats()]);
      set({ mailboxes, stats, status: "ready" });
    } catch (e) {
      toast.err(String(e));
    }
  },

  refreshStats: async () => {
    try {
      set({ stats: await mailStats() });
    } catch {
      /* the stats strip is not worth a toast */
    }
  },

  setSearch: (search) => set({ search }),
  setProviderFilter: (providerFilter) => set({ providerFilter }),
  setStatusFilter: (statusFilter) => set({ statusFilter }),
  setEditing: (editing) => set({ editing }),
  setManualCodeFor: (manualCodeFor) => set({ manualCodeFor }),

  toggleSelected: (id) =>
    set((s) => ({
      selected: s.selected.includes(id)
        ? s.selected.filter((x) => x !== id)
        : [...s.selected, id],
    })),
  setSelected: (selected) => set({ selected }),

  save: async (mbox) => {
    try {
      await mailSave(mbox);
      toast.ok(mbox.id ? "Mailbox saved" : "Mailbox added");
      storeBus.emit("mail");
      await get().reload();
      set({ editing: null });
      return true;
    } catch (e) {
      toast.err(String(e));
      return false;
    }
  },

  remove: async (id) => {
    const box = get().mailboxes.find((m) => m.id === id);
    const held = box?.status === "in_use";
    const answer = await confirmModal({
      title: "Remove mailbox",
      message: held
        ? `${box?.address ?? "This mailbox"} is in use by a running flow. Remove it anyway?`
        : `Remove ${box?.address ?? "this mailbox"} from the pool?`,
      danger: true,
    });
    if (answer !== true) return;
    try {
      await mailDelete(id);
      toast.ok("Mailbox removed");
      await get().reload();
    } catch (e) {
      toast.err(String(e));
    }
  },

  test: async (id) => {
    set((s) => ({ testing: { ...s.testing, [id]: undefined as unknown as MailTest } }));
    try {
      const result = await mailTest(id);
      set((s) => ({ testing: { ...s.testing, [id]: result } }));
      if (result.ok) {
        toast.ok(`${result.address}: ${result.message_count} message(s), ${result.took_ms} ms`);
      } else {
        toast.err(`${result.address}: ${result.error}`);
      }
      await get().reload();
    } catch (e) {
      toast.err(String(e));
    }
  },

  testAll: async () => {
    const boxes = get().mailboxes.filter((m) => m.provider !== "manual");
    if (boxes.length === 0) {
      toast.err("No mailboxes to test");
      return;
    }
    try {
      const results = await mailBatchTest();
      const byId = new Map<string, MailTest>();
      // `mail_batch_test` answers in completion order, so match by address.
      for (const r of results) {
        const box = boxes.find((m) => m.address === r.address);
        if (box) byId.set(box.id, r);
      }
      set((s) => ({ testing: { ...s.testing, ...Object.fromEntries(byId) } }));
      const ok = results.filter((r) => r.ok).length;
      if (ok === results.length) toast.ok(`All ${ok} mailboxes answered`);
      else toast.err(`${results.length - ok} of ${results.length} mailboxes failed`);
      await get().reload();
    } catch (e) {
      toast.err(String(e));
    }
  },

  createTemp: async (name, baseUrl) => {
    try {
      const box = await mailCreateTemp(name, baseUrl, "");
      toast.ok(`Created ${box.address}`);
      await get().reload();
    } catch (e) {
      toast.err(String(e));
    }
  },

  openMessages: async (m) => {
    set({ viewing: m, messages: [], messagesError: "", bodies: {} });
    if (m.provider === "manual") return;
    set({ messagesLoading: true });
    try {
      set({ messages: await mailMessages(m.id, 25) });
    } catch (e) {
      set({ messagesError: String(e) });
    } finally {
      set({ messagesLoading: false });
    }
  },

  closeMessages: () => set({ viewing: null, messages: [], bodies: {}, messagesError: "" }),

  loadBody: async (messageId) => {
    const viewing = get().viewing;
    if (!viewing || get().bodies[messageId] !== undefined) return;
    try {
      const text = await mailMessageBody(viewing.id, messageId);
      set((s) => ({ bodies: { ...s.bodies, [messageId]: text } }));
    } catch (e) {
      set((s) => ({ bodies: { ...s.bodies, [messageId]: `Could not read this message: ${e}` } }));
    }
  },

  allocate: async (id) => {
    try {
      const box = await mailPoolAllocate(id);
      toast.ok(`Rented ${box.address}`);
      await get().reload();
    } catch (e) {
      toast.err(String(e));
    }
  },

  release: async (id) => {
    try {
      await mailPoolRelease(id);
      toast.ok("Mailbox returned to the pool");
      await get().reload();
    } catch (e) {
      toast.err(String(e));
    }
  },

  releaseAll: async () => {
    const held = get().mailboxes.filter((m) => m.status === "in_use").length;
    if (held === 0) {
      toast.ok("Nothing is currently rented");
      return;
    }
    const answer = await confirmModal({
      title: "Return every mailbox",
      message: `Return all ${held} rented mailbox(es) to the pool? Running flows will lose their address.`,
      danger: true,
    });
    if (answer !== true) return;
    try {
      const n = await mailPoolReleaseAll();
      toast.ok(`Returned ${n} mailbox(es)`);
      await get().reload();
    } catch (e) {
      toast.err(String(e));
    }
  },

  submitManualCode: async (id, code, note) => {
    try {
      await mailSetManualCode(id, code, note);
      toast.ok("Code recorded");
      set({ manualCodeFor: null });
      await get().reload();
    } catch (e) {
      toast.err(String(e));
    }
  },

  accountName: (id) => {
    if (!id) return "";
    return id;
  },
}));

/** A blank mailbox for a provider, wired to the store's editor. */
export const newMailbox = emptyMailbox;
