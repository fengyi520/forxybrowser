import { create } from "zustand";
import type { ProfileMeta } from "../../profile/model/types";
import { profileList } from "../../profile/model/api";
import type { RunState, Script, ScriptInput } from "../model/types";
import {
  scriptDelete,
  scriptRun,
  scriptRunning,
  scriptsList,
  scriptSave,
  scriptStatus,
  scriptStop,
} from "../model/api";
import { toast } from "../../../shared/lib/toast";
import { confirmModal } from "../../../shared/lib/confirm";
import { storeBus } from "../../../shared/lib/storeBus";

export type ScriptStore = {
  status: "idle" | "loading" | "ready" | "error";
  error: string | null;
  scripts: Script[];
  profiles: ProfileMeta[];
  /** Latest run state per profile (refreshed by `refreshRunning`). */
  runningById: Record<string, RunState>;
  /** Open script editor, or null. */
  editing: Script | null;
  /** Open the record dialog. */
  recordingOpen: boolean;
  /** Open the run dialog for this script. */
  runOpen: Script | null;
  /** Search query from the page topbar. */
  search: string;
  setSearch: (q: string) => void;

  init: () => Promise<void>;
  reload: () => Promise<void>;
  setEditing: (s: Script | null) => void;
  setRecordingOpen: (open: boolean) => void;
  setRunOpen: (s: Script | null) => void;

  /** Returns the saved script (with id) or null on error. */
  save: (input: ScriptInput, id?: string | null) => Promise<Script | null>;
  remove: (s: Script) => Promise<void>;
  run: (script: Script, profileId: string, headless: boolean) => Promise<boolean>;
  stopRun: (profileId: string) => Promise<void>;
  /** Pull `script_running` + per-profile `script_status` into `runningById`. */
  refreshRunning: () => Promise<void>;

  profileName: (id: string | null) => string;
};

export const useScripts = create<ScriptStore>((set, get) => ({
  status: "idle",
  error: null,
  scripts: [],
  profiles: [],
  runningById: {},
  editing: null,
  recordingOpen: false,
  runOpen: null,
  search: "",

  init: async () => {
    set({ status: "loading", error: null });
    try {
      const [scripts, profiles] = await Promise.all([scriptsList(), profileList()]);
      set({ scripts, profiles, status: "ready" });
    } catch (e) {
      set({ status: "error", error: String(e) });
    }
  },

  reload: async () => {
    try {
      const [scripts, profiles] = await Promise.all([scriptsList(), profileList()]);
      set({ scripts, profiles, status: "ready" });
    } catch (e) {
      toast.err(String(e));
    }
  },

  setEditing: (editing) => set({ editing }),
  setRecordingOpen: (recordingOpen) => set({ recordingOpen }),
  setRunOpen: (runOpen) => set({ runOpen }),
  setSearch: (search) => set({ search }),

  save: async (input, id) => {
    try {
      const saved = await scriptSave(input, id);
      toast.ok(id ? "Script saved" : "Script created");
      storeBus.emit("scripts");
      get().reload();
      set({ editing: null });
      return saved;
    } catch (e) {
      toast.err(String(e));
      return null;
    }
  },

  remove: async (s) => {
    if ((await confirmModal({ title: "Delete script", message: `Delete "${s.name}"?`, danger: true })) !== true) return;
    try {
      await scriptDelete(s.id);
      storeBus.emit("scripts");
      get().reload();
      toast.ok("Script deleted");
    } catch (e) {
      toast.err(String(e));
    }
  },

  run: async (script, profileId, headless) => {
    try {
      const started = await scriptRun(profileId, script.id, headless);
      if (started) toast.ok(`Script started on ${get().profileName(profileId)}`);
      else toast.err("That profile already has a script running");
      storeBus.emit("scripts");
      get().reload();
      get().refreshRunning();
      return started;
    } catch (e) {
      toast.err(String(e));
      return false;
    }
  },

  stopRun: async (profileId) => {
    try {
      await scriptStop(profileId);
      toast.ok("Script stopped");
      get().refreshRunning();
      get().reload();
    } catch (e) {
      toast.err(String(e));
    }
  },

  refreshRunning: async () => {
    try {
      const ids = await scriptRunning();
      const states: Record<string, RunState> = {};
      await Promise.all(
        ids.map(async (pid) => {
          const st = await scriptStatus(pid);
          if (st) states[pid] = st;
        }),
      );
      set({ runningById: states });
    } catch (e) {
      // polling failures are transient; keep last known state
    }
  },

  profileName: (id) => (id ? get().profiles.find((p) => p.id === id)?.name ?? id : "—"),
}));