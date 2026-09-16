import { create } from "zustand";
import { open, save as saveDialog } from "@tauri-apps/plugin-dialog";
import { openPath } from "@tauri-apps/plugin-opener";
import { toast } from "../../../shared/lib/toast";
import { confirmModal } from "../../../shared/lib/confirm";
import { clip } from "../../../shared/lib/clipboard";
import { readTextFile } from "../../../shared/lib/utils";
import { storeBus } from "../../../shared/lib/storeBus";
import { reportOnboardingProfileCreated } from "../../../shared/lib/onboarding";
import { proxyList, type ProxyEntry } from "../../proxy";
import { fingerprintList, fingerprintNew, type FingerprintEntry } from "../../fingerprint";
import type { ProfileMeta, ProfileForm } from "../model/types";
import {
  profileList, profileGet, profileSave, profileDelete, profileClone,
  profileSetPin, profileSetFolder, profileBindProxy, profileImport,
  profileCreateFromTemplate, processList, processKill, launch, syncLaunch,
  folderDelete, cookiesExportToFile, cookiesImport,
  profileExport, profileImportFile,
  batchLaunch, batchStop, type BatchLaunchOptions,
} from "../model/api";
import { defaultForm, fromStored, toStored } from "../model/form";

const FOLDERS_KEY = "forxybrowser-folders";

/** Monotonic counter for expand(): only the newest click may paint the draft. */
let expandSeq = 0;

/** storeBus listeners are registered once per session, not once per init(). */
let profileBusWired = false;

const loadFolderRegistry = (): string[] => {
  try { return JSON.parse(localStorage.getItem(FOLDERS_KEY) || "[]"); }
  catch { return []; }
};

export type QuickEditTarget = { kind: "proxy" | "notes"; profile: ProfileMeta };
export type FolderModalTarget = { profileId: string | null };
/** Cookie editor target — account cookies bound to this profile's window. */
export type CookieEditorTarget = { profile: ProfileMeta };
/** Cookies robot settings dialog target. */
export type RobotDialogTarget = { profile: ProfileMeta };

/** Narrows the list beyond the folder tab and the search box. */
export type ProfileFilters = {
  status: "all" | "running" | "idle";
  /** Country code of the bound proxy, or "" for any. */
  country: string;
  /** "bound" = has a proxy, "direct" = none. */
  proxy: "all" | "bound" | "direct";
};

export const emptyFilters = (): ProfileFilters => ({ status: "all", country: "", proxy: "all" });

export type ProfileStore = {
  status: "idle" | "loading" | "ready" | "error";
  error: string | null;

  profiles: ProfileMeta[];
  proxies: ProxyEntry[];
  fingerprints: FingerprintEntry[];

  /// Value = epoch ms at which the engine was first observed running. Used both
  /// as a truthy flag (any number = running) and as the anchor for the ticking
  /// uptime display in the Status column.
  running: Record<string, number>;
  /// Profiles whose `launch()` call is in-flight (pre-flight probes can be slow).
  startBusy: Set<string>;
  selected: Set<string>;

  // UI state lives in the store so feature buttons stay prop-free.
  search: string;
  folder: string;
  expanded: string | null;
  draft: ProfileForm | null;
  /// Empty folders persist here until a profile lands in them.
  folderRegistry: string[];
  folderModal: FolderModalTarget | null;
  /// Folder name currently highlighted as a drag-and-drop target ("__all__"
  /// for the All tab). Cleared in dragleave/drop.
  dropTarget: string | null;
  templatePickerOpen: boolean;
  quickEdit: QuickEditTarget | null;
  cookieEditor: CookieEditorTarget | null;
  robotDialog: RobotDialogTarget | null;
  filters: ProfileFilters;
  /// Row the last plain click landed on; a shift-click selects the run from it.
  anchorId: string | null;

  init: () => Promise<void>;
  reload: () => Promise<void>;
  startProcessPolling: () => () => void;

  setSearch: (q: string) => void;
  setFolder: (f: string) => void;
  setDraft: (draft: ProfileForm | null) => void;
  setDropTarget: (target: string | null) => void;
  setTemplatePickerOpen: (open: boolean) => void;
  setQuickEdit: (target: QuickEditTarget | null) => void;
  setCookieEditor: (target: CookieEditorTarget | null) => void;
  setRobotDialog: (target: RobotDialogTarget | null) => void;
  setFolderModal: (target: FolderModalTarget | null) => void;
  setFilters: (f: Partial<ProfileFilters>) => void;
  clearFilters: () => void;

  rememberFolder: (f: string) => void;
  forgetFolder: (f: string) => void;

  selectProfiles: (isChecked: boolean, profiles: ProfileMeta[]) => void;
  toggleSelect: (id: string) => void;
  /** Shift-click: selects every row between the anchor and `id`. */
  selectRangeTo: (id: string) => void;
  clearSelected: () => void;

  expand: (id: string) => Promise<void>;
  newProfile: () => Promise<void>;
  cancelEdit: () => void;
  saveDraft: () => Promise<void>;

  startStop: (p: ProfileMeta) => Promise<void>;
  remove: (id: string) => Promise<void>;
  cloneProfile: (id: string) => Promise<void>;
  togglePin: (p: ProfileMeta) => Promise<void>;
  exportCookies: (p: ProfileMeta) => Promise<void>;
  importCookies: (p: ProfileMeta) => Promise<void>;

  setProfileFolder: (id: string, f: string) => Promise<void>;
  deleteFolder: (f: string) => Promise<void>;
  createFromTemplate: (tplId: string) => Promise<void>;

  bulkLaunch: (opts?: BatchLaunchOptions) => Promise<void>;
  /** Launches the selection as one synchronised group. */
  bulkLaunchSynced: () => Promise<void>;
  /** Group currently being synchronised, or null. */
  syncGroup: string | null;
  bulkStop: () => Promise<void>;
  bulkDelete: () => Promise<void>;
  bulkExport: () => Promise<void>;
  bulkImport: () => Promise<void>;
  /**
   * Export the selection as portable `.fxprofile` archives (profile config +
   * user-data + decrypted cookies). Picks one folder, one file per profile.
   */
  exportFxProfiles: () => Promise<void>;
  /** Import `.fxprofile` archive files picked from disk (multi-select). */
  importFxProfiles: () => Promise<void>;
};

export const useProfile = create<ProfileStore>((set, get) => ({
  status: "idle",
  error: null,

  profiles: new Array<ProfileMeta>(),
  proxies: new Array<ProxyEntry>(),
  fingerprints: new Array<FingerprintEntry>(),

  running: {},
  startBusy: new Set<string>(),
  selected: new Set<string>(),

  search: "",
  folder: "all",
  expanded: null,
  draft: null,
  folderRegistry: loadFolderRegistry(),
  folderModal: null,
  dropTarget: null,
  templatePickerOpen: false,
  quickEdit: null,
  cookieEditor: null,
  robotDialog: null,
  filters: emptyFilters(),
  anchorId: null,

  init: async () => {
    if (get().status === "loading" || get().status === "ready") return;
    set({ status: "loading" });
    try {
      const [profiles, proxies, fingerprints] = await Promise.all([
        profileList(), proxyList(), fingerprintList(),
      ]);
      set({ profiles, proxies, fingerprints, status: "ready" });
      // A proxy added on the Proxies page has to reach the editor's select, and
      // a proxy bound there — by the distribute dialog — has to reach the table.
      // Wired once per session: a retry after a failed load (or two racing
      // mounts) used to stack duplicate listeners and multi-fire reload().
      if (!profileBusWired) {
        profileBusWired = true;
        storeBus.on("proxies", () => { void get().reload(); });
        storeBus.on("profiles", () => { void get().reload(); });
      }
    } catch (e) {
      set({ status: "error", error: (e as Error).message });
      toast.err(String(e));
    }
  },

  reload: async () => {
    try {
      const [profiles, proxies] = await Promise.all([profileList(), proxyList()]);
      set({ profiles, proxies });
    } catch (e) { toast.err(String(e)); }
  },

  // 2s poll for real child status; not optimistic UI state. Uptime is anchored
  // to the moment the engine actually started (now - uptime_ms), preserved
  // across polls so the displayed clock doesn't jitter. When a profile
  // transitions running → not-running, the backend has just bumped its persisted
  // total_runtime_ms — re-fetch so the Time column reflects the new total.
  startProcessPolling: () => {
    let cancelled = false;
    const tick = async () => {
      try {
        const list = await processList();
        if (cancelled) return;
        const now = Date.now();
        const prev = get().running;
        const next: Record<string, number> = {};
        for (const r of list) {
          next[r.profile_id] = prev[r.profile_id] ?? (now - r.uptime_ms);
        }
        const justExited = Object.keys(prev).some((id) => !(id in next));
        set({ running: next });
        if (justExited) get().reload();
      } catch {}
    };
    tick();
    const handle = setInterval(tick, 2000);
    return () => { cancelled = true; clearInterval(handle); };
  },

  setSearch: (search) => set({ search }),
  setFolder: (folder) => set({ folder }),
  setDraft: (draft) => set({ draft }),
  setDropTarget: (dropTarget) => set({ dropTarget }),
  setTemplatePickerOpen: (templatePickerOpen) => set({ templatePickerOpen }),
  setQuickEdit: (quickEdit) => set({ quickEdit }),
  setCookieEditor: (cookieEditor) => set({ cookieEditor }),
  setRobotDialog: (robotDialog) => set({ robotDialog }),
  setFolderModal: (folderModal) => set({ folderModal }),
  setFilters: (f) => set({ filters: { ...get().filters, ...f } }),
  clearFilters: () => set({ filters: emptyFilters() }),

  rememberFolder: (f) => {
    const next = get().folderRegistry.includes(f)
      ? get().folderRegistry
      : [...get().folderRegistry, f];
    localStorage.setItem(FOLDERS_KEY, JSON.stringify(next));
    set({ folderRegistry: next });
  },
  forgetFolder: (f) => {
    const next = get().folderRegistry.filter((x) => x !== f);
    localStorage.setItem(FOLDERS_KEY, JSON.stringify(next));
    set({ folderRegistry: next });
  },

  selectProfiles: (isChecked, profiles) => {
    const next = new Set(get().selected);
    if (isChecked) {
      for (const p of profiles) next.add(p.id);
    } else {
      for (const p of profiles) next.delete(p.id);
    }
    set({ selected: next });
  },
  toggleSelect: (id) => {
    const next = new Set(get().selected);
    if (next.has(id)) next.delete(id); else next.add(id);
    set({ selected: next, anchorId: id });
  },
  // Ordered as the table paints it. The clicked row decides the direction: a
  // ticked one clears the run, an unticked one selects it.
  selectRangeTo: (id) => {
    const order = visibleIds(get());
    const to = order.indexOf(id);
    if (to < 0) return;
    const anchor = get().anchorId;
    // Only a still-ticked anchor has a run to extend; spanning back over a
    // cleared one would put its tick straight back.
    const from = anchor && get().selected.has(anchor) ? order.indexOf(anchor) : -1;
    if (from < 0) { get().toggleSelect(id); return; }
    const [lo, hi] = from <= to ? [from, to] : [to, from];
    const removing = get().selected.has(id);
    const next = new Set(get().selected);
    for (let i = lo; i <= hi; i++) {
      if (removing) next.delete(order[i]); else next.add(order[i]);
    }
    set({ selected: next });
  },
  clearSelected: () => set({ selected: new Set<string>(), anchorId: null }),

  expand: async (id) => {
    if (get().expanded === id) { set({ expanded: null, draft: null }); return; }
    // Stale-response guard: a slow fetch for a previously clicked row must
    // not win over a later click on another row.
    const mySeq = ++expandSeq;
    try {
      const stored = await profileGet(id);
      if (mySeq !== expandSeq) return;
      set({ draft: fromStored(stored), expanded: id });
    } catch (e) {
      if (mySeq === expandSeq) toast.err(String(e));
    }
  },
  newProfile: async () => {
    // New profiles start from a freshly generated random fingerprint instead of
    // the static defaultForm(): the store already has the library, so make the
    // default action the good one — a blank form would debut with a "real"
    // host-OS default and then snap GPU on mount.
    let draft = defaultForm();
    try {
      const cfg = await fingerprintNew();
      draft = {
        ...fromStored(cfg),
        // A brand-new profile starts clean: no name, no attachments.
        name: "",
        notes: "",
        proxy_id: null,
        engine_id: null,
        color: "",
        extensions: [],
      };
    } catch {
      // Library empty/missing -> fall back to the blank form (editor snaps GPU).
    }
    set({ draft, expanded: "__new__" });
  },
  cancelEdit: () => set({ expanded: null, draft: null }),

  saveDraft: async () => {
    const { draft, fingerprints, folder } = get();
    if (!draft) return;
    try {
      const fp = fingerprints.find((g) => g.id === draft.gpu_preset_id) ?? null;
      const saved = await profileSave(toStored(draft, fp));
      await profileBindProxy(saved.id, draft.proxy_id);
      // A profile created while a folder tab is active should land in that
      // folder (otherwise it pops into "All" and the user has to drag it back).
      // `!draft.id` scopes this to creations only — edits keep their folder.
      if (!draft.id && folder && folder !== "all") {
        try { await profileSetFolder(saved.id, folder); }
        catch (e) { console.warn("auto-assign folder failed:", e); }
      }
      set({ expanded: null, draft: null });
      get().reload();
      storeBus.emit("profiles");
      // First-run hand-off: only fires when the wizard armed this creation.
      if (!draft.id) reportOnboardingProfileCreated(saved.id);
      toast.ok(draft.id ? "Profile saved" : `Created "${saved.name}"`);
    } catch (e) { toast.err(String(e)); }
  },

  // Block the Start button until launch() returns. The launch includes
  // pre-flight steps that can take real time (UDP probe, geo, Widevine
  // pre-warm); surfacing the busy state is what the user reads as "did it work?".
  startStop: async (p) => {
    if (get().running[p.id]) {
      try { await processKill(p.id); }
      catch (e) { toast.err(String(e)); }
      return;
    }
    if (get().startBusy.has(p.id)) return;
    set({ startBusy: new Set([...get().startBusy, p.id]) });
    try {
      await launch(p.id);
      // Don't optimistically flip `running`; the 2s poll picks up the new child.
    } catch (e) {
      toast.err(String(e));
    } finally {
      const n = new Set(get().startBusy);
      n.delete(p.id);
      set({ startBusy: n });
    }
  },

  remove: async (id) => {
    if ((await confirmModal({
      title: "Delete profile",
      message: "Move this profile to the trash? It can be restored there for 7 days.",
      danger: true,
    })) !== true) return;
    try {
      await profileDelete(id);
      get().reload();
      storeBus.emit("profiles");
    } catch (e) { toast.err(String(e)); }
  },

  cloneProfile: async (id) => {
    try { await profileClone(id); get().reload(); }
    catch (e) { toast.err(String(e)); }
  },

  togglePin: async (p) => {
    try { await profileSetPin(p.id, !p.pinned); get().reload(); }
    catch (e) { toast.err(String(e)); }
  },

  exportCookies: async (p) => {
    try {
      const path = await saveDialog({
        defaultPath: `${(p.name || p.id).replace(/[^\w.-]+/g, "_")}-cookies.json`,
        filters: [{ name: "JSON", extensions: ["json"] }],
      });
      if (typeof path !== "string") return; // cancelled
      const n = await cookiesExportToFile(p.id, path);
      toast.ok(`Exported ${n} cookie${n === 1 ? "" : "s"}`);
      // Open the containing folder so the user sees exactly where it went.
      const dir = path.replace(/[/\\][^/\\]*$/, "");
      try { await openPath(dir); } catch {}
    } catch (e) { toast.err(String(e)); }
  },

  importCookies: async (p) => {
    if (get().running[p.id]) { toast.err("Stop the profile before importing cookies"); return; }
    try {
      const path = await open({
        multiple: false, directory: false, title: "Select cookies JSON",
        filters: [{ name: "JSON", extensions: ["json"] }],
      });
      if (typeof path !== "string") return;
      const text = await readTextFile(path);
      const cookies = JSON.parse(text);
      if (!Array.isArray(cookies)) { toast.err("Expected a JSON array of cookies"); return; }
      const n = await cookiesImport(p.id, cookies);
      toast.ok(`Imported ${n} cookie${n === 1 ? "" : "s"}`);
    } catch (e) { toast.err(String(e)); }
  },

  setProfileFolder: async (id, f) => {
    // Dropping a profile onto the folder it already lives in is a no-op — tell
    // the user instead of silently doing nothing.
    const p = get().profiles.find((x) => x.id === id);
    if (p && p.folder === f) {
      const who = p.name || id.slice(0, 8);
      toast.info(f ? `"${who}" is already in "${f}"` : `"${who}" isn't in any folder`);
      return;
    }
    try {
      await profileSetFolder(id, f);
      if (f) get().rememberFolder(f);
      get().reload();
      storeBus.emit("profiles");
    } catch (e) { toast.err(String(e)); }
  },

  deleteFolder: async (f) => {
    const count = get().profiles.filter((p) => p.folder === f).length;
    // Three outcomes: delete profiles, unfile, cancel.
    const choice = await confirmModal({
      title: `Delete folder "${f}"`,
      message:
        count > 0
          ? `This folder has ${count} profile${count === 1 ? "" : "s"}. ` +
            `Delete them too, or keep them (they move to "All")?`
          : `Delete the empty folder "${f}"?`,
      buttons:
        count > 0
          ? [
              { label: "Cancel", value: "cancel" },
              { label: "Keep profiles", value: "keep" },
              { label: "Delete profiles", value: "delete", danger: true },
            ]
          : [
              { label: "Cancel", value: "cancel" },
              { label: "Delete", value: "keep", danger: true },
            ],
    });
    if (choice == null || choice === "cancel") return;
    const alsoDelete = choice === "delete";
    try {
      const n = await folderDelete(f, alsoDelete);
      // The folder lives in two places: profile tags (cleared by folder_delete)
      // and the localStorage registry of empty folders. Drop it from the
      // registry too, otherwise the tab lingers after every profile is gone.
      get().forgetFolder(f);
      if (get().folder === f) set({ folder: "all" });
      get().reload();
      toast.ok(
        alsoDelete
          ? `Deleted folder "${f}" + ${n} profile${n === 1 ? "" : "s"}`
          : `Removed folder "${f}" (${n} profile${n === 1 ? "" : "s"} kept)`,
      );
    } catch (e) { toast.err(String(e)); }
  },

  createFromTemplate: async (tplId) => {
    try {
      const meta = await profileCreateFromTemplate(tplId);
      set({ templatePickerOpen: false });
      get().reload();
      // First-run hand-off: only fires when the wizard armed this creation.
      reportOnboardingProfileCreated(meta.id);
      toast.ok(`Profile "${meta.name}" created`);
      // Auto-open the new profile in the editor.
      const stored = await profileGet(meta.id);
      set({ draft: fromStored(stored), expanded: meta.id });
    } catch (e) { toast.err(String(e)); }
  },

  syncGroup: null,

  bulkLaunchSynced: async () => {
    const ids = [...get().selected];
    if (ids.length < 2) return;
    // Per launch, not fixed: two fleets must not share session files.
    const group = `fleet-${Date.now().toString(36)}`;
    try {
      const name = await syncLaunch(ids, group);
      set({ syncGroup: name });
      get().clearSelected();
      toast.ok(`Synchronising ${ids.length} profiles`);
    } catch (e) {
      toast.err(String(e));
    }
  },

  bulkLaunch: async (opts) => {
    const { selected, running } = get();
    const ids = [...selected].filter((id) => !running[id]);
    if (ids.length === 0) {
      get().clearSelected();
      return;
    }
    try {
      const res = await batchLaunch(ids, opts);
      if (res.failed_count > 0) {
        const sample = res.failed.map((f) => f.profile_id).slice(0, 3).join(", ");
        toast.err(
          `Started ${res.started_count}, failed ${res.failed_count}` +
          (sample ? ` (${sample}${res.failed_count > 3 ? ", …" : ""})` : "")
        );
      } else {
        toast.ok(`Started ${res.started_count} profile${res.started_count === 1 ? "" : "s"}`);
      }
      get().reload();
      storeBus.emit("profiles");
    } catch (e) {
      toast.err(String(e));
    }
    get().clearSelected();
  },

  bulkStop: async () => {
    const ids = [...get().selected];
    if (ids.length === 0) return;
    try {
      const res = await batchStop(ids);
      if (res.stopped_count > 0) {
        toast.ok(`Stopped ${res.stopped_count} profile${res.stopped_count === 1 ? "" : "s"}`);
      }
      get().reload();
      storeBus.emit("profiles");
    } catch (e) {
      toast.err(String(e));
    }
    get().clearSelected();
  },

  bulkDelete: async () => {
    const ids = [...get().selected];
    if (ids.length === 0) return;
    if ((await confirmModal({
      title: "Delete profiles",
      message: `Move ${ids.length} profile${ids.length === 1 ? "" : "s"} to the trash? They can be restored there for 7 days.`,
      danger: true,
    })) !== true) return;
    for (const id of ids) {
      try { await profileDelete(id); } catch (e) { toast.err(String(e)); }
    }
    get().clearSelected();
    get().reload();
    storeBus.emit("profiles");
    toast.ok(`Moved ${ids.length} to the trash`);
  },

  // Dump selected profile FingerprintConfigs as a JSON array to clipboard.
  bulkExport: async () => {
    const ids = [...get().selected];
    if (ids.length === 0) return;
    try {
      const payloads = await Promise.all(ids.map((id) => profileGet(id)));
      await clip.write(JSON.stringify(payloads, null, 2));
      toast.ok(`Copied ${payloads.length} to clipboard`);
    } catch (e) { toast.err(String(e)); }
  },

  // Paste profile JSON from clipboard → fresh profiles.
  bulkImport: async () => {
    try {
      const text = await clip.read();
      if (!text.trim()) { toast.err("Clipboard is empty"); return; }
      const data = JSON.parse(text);
      const arr = Array.isArray(data) ? data : [data];
      const n = await profileImport(arr);
      get().reload();
      toast.ok(`Imported ${n} profile${n === 1 ? "" : "s"}`);
    } catch (e) { toast.err("Import failed: " + String(e)); }
  },

  // Export the selection as portable .fxprofile archives (config + user-data
  // + decrypted cookies) into one user-picked folder.
  exportFxProfiles: async () => {
    const ids = [...get().selected];
    if (ids.length === 0) { toast.err("Select at least one profile to export"); return; }
    const dir = await open({ directory: true, title: "Where should the .fxprofile archives go?" });
    if (typeof dir !== "string") return; // cancelled
    let ok = 0;
    const byId = new Map(get().profiles.map((p) => [p.id, p]));
    for (const id of ids) {
      const name = byId.get(id)?.name ?? id;
      const safe = name.replace(/[^A-Za-z0-9_-]+/g, "_");
      try {
        await profileExport(id, `${dir}\\${safe}-${id}.fxprofile`);
        ok++;
      } catch (e) { toast.err(`Export ${name}: ${String(e)}`); }
    }
    toast.ok(`Exported ${ok} of ${ids.length} profiles`);
    try { await openPath(dir); } catch {}
  },

  // Import .fxprofile archive files picked from disk.
  importFxProfiles: async () => {
    const picked = await open({
      multiple: true,
      title: "Select .fxprofile archives to import",
      filters: [
        { name: "Forxy profile archive", extensions: ["fxprofile"] },
        { name: "All files", extensions: ["*"] },
      ],
    });
    const arr = Array.isArray(picked) ? picked : picked ? [picked] : [];
    const paths = arr.filter((x): x is string => typeof x === "string");
    if (paths.length === 0) return; // cancelled
    try {
      const results = await profileImportFile(paths);
      get().reload();
      const n = results.length;
      toast.ok(`Imported ${n} profile${n === 1 ? "" : "s"} from .fxprofile`);
    } catch (e) { toast.err("Import failed: " + String(e)); }
  },
}));

/// The ids in the order the table paints them — a range covers what is visible.
function visibleIds(s: ProfileStore): string[] {
  return applyProfileFilters(
    s.profiles, s.proxies, s.search, s.folder, s.filters, s.running,
  ).map((p) => p.id);
}

/// Shared with `useVisibleProfiles` so the rows on screen and the rows a range
/// covers cannot drift apart.
export function applyProfileFilters(
  profiles: ProfileMeta[],
  proxies: ProxyEntry[],
  search: string,
  folder: string,
  filters: ProfileFilters,
  running: Record<string, number> = {},
): ProfileMeta[] {
  const q = search.trim().toLowerCase();
  const byId = new Map(proxies.map((p) => [p.id, p]));
  return profiles.filter((p) => {
    if (folder !== "all" && p.folder !== folder) return false;
    if (q && !p.name.toLowerCase().includes(q) && !p.notes.toLowerCase().includes(q)) return false;
    if (filters.proxy === "bound" && !p.proxy_id) return false;
    if (filters.proxy === "direct" && p.proxy_id) return false;
    if (filters.country) {
      const cc = p.proxy_id ? byId.get(p.proxy_id)?.country ?? "" : "";
      if (cc.toUpperCase() !== filters.country.toUpperCase()) return false;
    }
    if (filters.status !== "all") {
      const isRunning = !!running[p.id];
      if ((filters.status === "running") !== isRunning) return false;
    }
    return true;
  });
}
