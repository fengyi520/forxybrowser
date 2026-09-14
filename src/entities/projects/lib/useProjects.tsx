import { create } from "zustand";
import type { Project, ProjectHealthSnapshot, ProjectStats } from "../model/types";
import {
  profileCreateInProject,
  projectsClone,
  projectsDelete,
  projectsHealth,
  projectsHealthCheck,
  projectsSave,
  projectsStats,
} from "../model/api";
import { fingerprintTemplateList } from "../../fingerprint-template/model/api";
import type { FingerprintTemplateSummary } from "../../fingerprint-template/model/types";
import { translate } from "../../../shared/i18n";
import { toast } from "../../../shared/lib/toast";
import { confirmModal } from "../../../shared/lib/confirm";
import { storeBus } from "../../../shared/lib/storeBus";

/** Backend defaults (src-tauri/src/projects.rs). */
const DEFAULT_MAX_CONCURRENCY = 8;
const DEFAULT_CACHE_BUDGET_MB = 1024;

export function newProjectDraft(): Project {
  return {
    id: "",
    name: "",
    notes: "",
    fingerprint_template_id: null,
    save_data: null,
    max_concurrency: DEFAULT_MAX_CONCURRENCY,
    cache_budget_mb: DEFAULT_CACHE_BUDGET_MB,
    ttl_seconds: null,
    created_at: "",
    updated_at: "",
  };
}

export type ProjectStore = {
  status: "idle" | "loading" | "ready" | "error";
  error: string | null;
  /** Stats-enriched project list (the shape the cards render). */
  projects: ProjectStats[];
  /** Fingerprint templates available for binding. */
  templates: FingerprintTemplateSummary[];

  /** Editor state: null = closed, id === "" = create, else edit. */
  editor: Project | null;
  setEditor: (p: Project | null) => void;
  /** Batch "create profiles" dialog target. */
  batch: ProjectStats | null;
  setBatch: (p: ProjectStats | null) => void;
  /** Clone (project template) dialog target. */
  cloneDlg: ProjectStats | null;
  setCloneDlg: (p: ProjectStats | null) => void;
  /** Project health (指纹一致性巡检) dialog target. */
  healthDlg: ProjectStats | null;
  setHealthDlg: (p: ProjectStats | null) => void;
  /** Health snapshots keyed by project id. */
  health: Record<string, ProjectHealthSnapshot>;
  /** True while a health snapshot is being fetched (dialog skeleton). */
  healthLoading: boolean;
  /** projectId -> fingerprint-check currently in flight. */
  checkHealthRunning: Record<string, boolean>;
  loadHealth: (projectId: string) => Promise<void>;
  checkHealth: (projectId: string) => Promise<void>;
  /** Quiet 30s sweep that refreshes every project's health snapshot. */
  startHealthPolling: () => () => void;
  /** Replay-in-project (UI 回放) dialog target. */
  replayDlg: ProjectStats | null;
  setReplayDlg: (p: ProjectStats | null) => void;

  init: () => Promise<void>;
  reload: () => Promise<void>;
  /** Poll live stats (cache MB / running / effective shards) every 3s.
   *  Returns a cleanup; the page calls it while mounted. */
  startStatsPolling: () => () => void;
  save: (entry: Project) => Promise<void>;
  remove: (id: string) => Promise<void>;
  createProfiles: (
    projectId: string,
    count: number,
    namePrefix: string,
  ) => Promise<boolean>;
  cloneProject: (
    projectId: string,
    count: number,
    namePrefix: string,
    ttlMinutes: string,
    cloneProfiles: boolean,
  ) => Promise<boolean>;
};

export const useProjects = create<ProjectStore>((set, get) => ({
  status: "idle",
  error: null,
  projects: [],
  templates: [],

  editor: null,
  setEditor: (editor) => set({ editor }),
  batch: null,
  setBatch: (batch) => set({ batch }),
  healthDlg: null,
  setHealthDlg: (healthDlg) => set({ healthDlg }),
  health: {},
  healthLoading: false,
  checkHealthRunning: {},
  replayDlg: null,
  setReplayDlg: (replayDlg) => set({ replayDlg }),
  cloneDlg: null,
  setCloneDlg: (cloneDlg) => set({ cloneDlg }),

  init: async () => {
    set({ status: "loading", error: null });
    try {
      const [projects, templates] = await Promise.all([
        projectsStats(),
        fingerprintTemplateList(),
      ]);
      set({ projects, templates, status: "ready" });
    } catch (e) {
      set({ status: "error", error: String(e) });
    }
  },

  reload: async () => {
    try {
      const [projects, templates] = await Promise.all([
        projectsStats(),
        fingerprintTemplateList(),
      ]);
      set({ projects, templates, status: "ready" });
    } catch (e) {
      toast.err(String(e));
    }
  },

  startStatsPolling: () => {
    let cancelled = false;
    const tick = async () => {
      try {
        const projects = await projectsStats();
        if (!cancelled) set({ projects, status: "ready" });
      } catch {
        // transient poll failure — keep the last known list
      }
    };
    tick();
    const handle = setInterval(tick, 3000);
    return () => {
      cancelled = true;
      clearInterval(handle);
    };
  },

  save: async (entry) => {
    try {
      await projectsSave(entry);
      toast.ok(entry.id ? translate("Project saved") : translate("Project created"));
      set({ editor: null });
      get().reload();
    } catch (e) {
      toast.err(String(e));
    }
  },

  remove: async (id) => {
    const project = get().projects.find((p) => p.id === id);
    const name = project?.name || id;
    const confirmed = await confirmModal({
      title: translate("Delete project"),
      message: translate('Delete project "{name}" together with its shared cache? This cannot be undone.', { name }),
      danger: true,
    });
    if (confirmed !== true) return;
    try {
      await projectsDelete(id);
      get().reload();
      toast.ok(translate("Project deleted"));
    } catch (e) {
      toast.err(String(e));
    }
  },

  createProfiles: async (projectId, count, namePrefix) => {
    const n = Math.max(1, Math.min(100, Math.floor(count) || 1));
    try {
      await profileCreateInProject(projectId, n, namePrefix.trim() || null);
      storeBus.emit("profiles");
      toast.ok(translate("Profiles created: {n}", { n }));
      set({ batch: null });
      get().reload();
      return true;
    } catch (e) {
      toast.err(String(e));
      return false;
    }
  },

  cloneProject: async (projectId, count, namePrefix, ttlMinutes, cloneProfiles) => {
    const n = Math.max(1, Math.min(50, Math.floor(count) || 1));
    const t = ttlMinutes.trim();
    const ttlSeconds =
      t === "" ? null : Number(t) <= 0 ? 0 : Math.max(1, Math.round(Number(t) * 60));
    try {
      await projectsClone(projectId, n, namePrefix.trim() || null, ttlSeconds, cloneProfiles);
      if (cloneProfiles) storeBus.emit("profiles");
      toast.ok(translate("Projects cloned: {n}", { n }));
      set({ cloneDlg: null });
      get().reload();
      return true;
    } catch (e) {
      toast.err(String(e));
      return false;
    }
  },

  loadHealth: async (projectId) => {
    set({ healthLoading: true });
    try {
      const snap = await projectsHealth(projectId);
      set((st) => ({ health: { ...st.health, [projectId]: snap }, healthLoading: false }));
    } catch (e) {
      toast.err(String(e));
      set({ healthLoading: false });
    }
  },

  checkHealth: async (projectId) => {
    set((st) => ({ checkHealthRunning: { ...st.checkHealthRunning, [projectId]: true } }));
    try {
      const snap = await projectsHealthCheck(projectId);
      set((st) => ({
        health: { ...st.health, [projectId]: snap },
        checkHealthRunning: { ...st.checkHealthRunning, [projectId]: false },
      }));
      toast.ok(translate("Health check done"));
    } catch (e) {
      toast.err(String(e));
      set((st) => ({ checkHealthRunning: { ...st.checkHealthRunning, [projectId]: false } }));
    }
  },

  startHealthPolling: () => {
    let cancelled = false;
    const tick = async () => {
      const ids = get().projects.map((p) => p.id);
      if (ids.length === 0) return;
      try {
        const snaps = await Promise.all(
          ids.map((id) => projectsHealth(id).catch(() => null)),
        );
        if (cancelled) return;
        set((st) => {
          const health = { ...st.health };
          snaps.forEach((snap, i) => {
            if (snap) health[ids[i]] = snap;
          });
          return { health };
        });
      } catch {
        // transient poll failure — keep the last known snapshots
      }
    };
    void tick();
    const handle = setInterval(() => void tick(), 30000);
    return () => {
      cancelled = true;
      clearInterval(handle);
    };
  },
}));
