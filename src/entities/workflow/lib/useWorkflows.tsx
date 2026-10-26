import { create } from "zustand";
import { listen } from "@tauri-apps/api/event";
import type {
  Edge,
  Node,
  NodeCatalog,
  Port,
  RunRecord,
  RunState,
  Validation,
  Workflow,
} from "../model/types";
import { emptyWorkflowWithTrigger, newNode } from "../model/types";
import {
  workflowDelete,
  workflowDuplicate,
  workflowGet,
  workflowImportData,
  workflowList,
  workflowNodeCatalog,
  workflowRun,
  workflowRunClear,
  workflowRunGet,
  workflowRunHistory,
  workflowRunPause,
  workflowRunStop,
  workflowRunning,
  workflowSave,
  workflowValidate,
  workflowVersionDelete,
  workflowVersionPush,
  workflowVersionRestore,
} from "../model/api";
import { toast } from "../../../shared/lib/toast";
import { confirmModal } from "../../../shared/lib/confirm";
import { storeBus } from "../../../shared/lib/storeBus";

export type WorkflowStore = {
  status: "idle" | "loading" | "ready" | "error";
  error: string | null;
  workflows: Workflow[];
  catalog: NodeCatalog;
  search: string;

  /** The graph open in the designer, if any. */
  openId: string | null;
  draft: Workflow | null;
  /** True while the draft has edits that are not on disk. */
  dirty: boolean;
  selectedNodeIds: string[];
  /** Node id whose inspector is showing. */
  inspectId: string | null;
  validation: Validation | null;

  runs: Record<string, RunState>;
  history: RunRecord[];
  historyLoading: boolean;
  /** The run whose detail panel is open. */
  inspectRunId: string | null;

  init: () => Promise<void>;
  reload: () => Promise<void>;
  setSearch: (q: string) => void;

  open: (id: string) => Promise<void>;
  newWorkflow: () => void;
  closeDesigner: () => void;
  patchDraft: (p: Partial<Workflow>) => void;

  addNode: (kind: string, x: number, y: number) => void;
  updateNode: (id: string, p: Partial<Node>) => void;
  moveNode: (id: string, x: number, y: number) => void;
  removeNodes: (ids: string[]) => void;
  selectNodes: (ids: string[]) => void;
  setInspect: (id: string | null) => void;

  connect: (from: string, port: Port, to: string) => void;
  removeEdge: (id: string) => void;
  /** Replace the single edge leaving a port (dragging a new one over it). */
  retarget: (edgeId: string, to: string) => void;

  saveDraft: () => Promise<void>;
  validateDraft: () => Promise<void>;
  duplicate: (id: string) => Promise<void>;
  remove: (id: string) => Promise<void>;
  importData: (json: string, rename?: string) => Promise<void>;
  exportData: (id: string) => Promise<string>;

  versionPush: (label: string, note: string) => Promise<void>;
  versionRestore: (versionId: string) => Promise<void>;
  versionDelete: (versionId: string) => Promise<void>;

  run: (id: string, profileId?: string) => Promise<void>;
  stop: (runId: string) => Promise<void>;
  pause: (runId: string, paused: boolean) => Promise<void>;
  loadHistory: (workflowId?: string) => Promise<void>;
  setInspectRun: (runId: string | null) => void;
  clearHistory: (workflowId: string) => Promise<void>;

  specFor: (kind: string) => NodeCatalog["nodes"][number] | undefined;
  nodeById: (id: string) => Node | undefined;
  installEvents: () => () => void;
};

export const useWorkflows = create<WorkflowStore>((set, get) => ({
  status: "idle",
  error: null,
  workflows: [],
  catalog: { groups: [], nodes: [] },
  search: "",

  openId: null,
  draft: null,
  dirty: false,
  selectedNodeIds: [],
  inspectId: null,
  validation: null,

  runs: {},
  history: [],
  historyLoading: false,
  inspectRunId: null,

  init: async () => {
    set({ status: "loading", error: null });
    try {
      const [workflows, catalog, running] = await Promise.all([
        workflowList(),
        workflowNodeCatalog(),
        workflowRunning(),
      ]);
      set({
        workflows,
        catalog,
        runs: Object.fromEntries(running.map((r) => [r.run_id, r])),
        status: "ready",
      });
    } catch (e) {
      set({ status: "error", error: String(e) });
    }
  },

  reload: async () => {
    try {
      const workflows = await workflowList();
      set({ workflows, status: "ready" });
      const openId = get().openId;
      // A save elsewhere (a schedule edit) can change the open record; refresh
      // the draft only when it is not dirty, so a live edit is never clobbered.
      if (openId && !get().dirty) {
        const fresh = workflows.find((w) => w.id === openId);
        if (fresh) set({ draft: fresh });
      }
    } catch (e) {
      toast.err(String(e));
    }
  },

  setSearch: (search) => set({ search }),

  open: async (id) => {
    try {
      const wf = await workflowGet(id);
      if (!wf) {
        toast.err("Workflow not found");
        return;
      }
      set({
        openId: id,
        draft: wf,
        dirty: false,
        selectedNodeIds: [],
        inspectId: null,
        validation: null,
      });
      await get().loadHistory(id);
    } catch (e) {
      toast.err(String(e));
    }
  },

  newWorkflow: () => {
    set({
      openId: null,
      draft: emptyWorkflowWithTrigger(),
      dirty: true,
      selectedNodeIds: [],
      inspectId: null,
      validation: null,
    });
  },

  closeDesigner: () => {
    set({ openId: null, draft: null, dirty: false, selectedNodeIds: [], inspectId: null, validation: null });
  },

  patchDraft: (p) => set((s) => (s.draft ? { draft: { ...s.draft, ...p }, dirty: true } : {})),

  addNode: (kind, x, y) =>
    set((s) => {
      if (!s.draft) return {};
      const spec = s.catalog.nodes.find((n) => n.kind === kind);
      // Seed the params from the catalog defaults, so an untouched field means
      // the same thing to the executor as it does to the inspector.
      const params: Record<string, unknown> = {};
      for (const field of spec?.fields ?? []) {
        if (field.kind === "bool") params[field.key] = false;
        else if (field.default !== "") params[field.key] = field.default;
      }
      const node = newNode(kind, x, y, params);
      return {
        draft: { ...s.draft, nodes: [...s.draft.nodes, node] },
        dirty: true,
        selectedNodeIds: [node.id],
        inspectId: node.id,
      };
    }),

  updateNode: (id, p) =>
    set((s) => {
      if (!s.draft) return {};
      return {
        draft: {
          ...s.draft,
          nodes: s.draft.nodes.map((n) => (n.id === id ? { ...n, ...p } : n)),
        },
        dirty: true,
      };
    }),

  moveNode: (id, x, y) =>
    set((s) => {
      if (!s.draft) return {};
      return {
        draft: {
          ...s.draft,
          nodes: s.draft.nodes.map((n) => (n.id === id ? { ...n, x, y } : n)),
        },
        dirty: true,
      };
    }),

  removeNodes: (ids) =>
    set((s) => {
      if (!s.draft) return {};
      const gone = new Set(ids);
      return {
        draft: {
          ...s.draft,
          nodes: s.draft.nodes.filter((n) => !gone.has(n.id)),
          // Edges die with their endpoints; leaving them would make the graph
          // invalid the moment they were saved.
          edges: s.draft.edges.filter((e) => !gone.has(e.from) && !gone.has(e.to)),
        },
        dirty: true,
        selectedNodeIds: [],
        inspectId: s.inspectId && gone.has(s.inspectId) ? null : s.inspectId,
      };
    }),

  selectNodes: (selectedNodeIds) => set({ selectedNodeIds }),
  setInspect: (inspectId) => set({ inspectId }),

  connect: (from, port, to) =>
    set((s) => {
      if (!s.draft) return {};
      if (from === to) return {};
      // A port carries one edge: dragging a second one replaces the first,
      // which is what a condition's `true`/`false` arms mean.
      const edges = s.draft.edges.filter((e) => !(e.from === from && e.from_port === port));
      const edge: Edge = {
        id: `e${Math.random().toString(36).slice(2, 10)}`,
        from,
        from_port: port,
        to,
      };
      return { draft: { ...s.draft, edges: [...edges, edge] }, dirty: true };
    }),

  removeEdge: (id) =>
    set((s) => {
      if (!s.draft) return {};
      return { draft: { ...s.draft, edges: s.draft.edges.filter((e) => e.id !== id) }, dirty: true };
    }),

  retarget: (edgeId, to) =>
    set((s) => {
      if (!s.draft) return {};
      return {
        draft: {
          ...s.draft,
          edges: s.draft.edges.map((e) => (e.id === edgeId ? { ...e, to } : e)),
        },
        dirty: true,
      };
    }),

  saveDraft: async () => {
    const draft = get().draft;
    if (!draft) return;
    if (!draft.name.trim()) {
      toast.err("Give the workflow a name");
      return;
    }
    try {
      const saved = await workflowSave(draft);
      set({ draft: saved, openId: saved.id, dirty: false });
      toast.ok(`Saved${saved.version > 1 ? ` (v${saved.version})` : ""}`);
      storeBus.emit("workflows");
      await get().reload();
      await get().validateDraft();
    } catch (e) {
      toast.err(String(e));
    }
  },

  validateDraft: async () => {
    const { openId, dirty } = get();
    // Validation reads the saved record, so an unsaved edit cannot be checked.
    if (!openId || dirty) {
      set({ validation: null });
      return;
    }
    try {
      set({ validation: await workflowValidate(openId) });
    } catch {
      set({ validation: null });
    }
  },

  duplicate: async (id) => {
    try {
      const copy = await workflowDuplicate(id);
      toast.ok(`Created "${copy.name}"`);
      await get().reload();
    } catch (e) {
      toast.err(String(e));
    }
  },

  remove: async (id) => {
    const wf = get().workflows.find((w) => w.id === id);
    const answer = await confirmModal({
      title: "Delete workflow",
      message: `Delete "${wf?.name ?? id}"? Its run history is removed too.`,
      danger: true,
    });
    if (answer !== true) return;
    try {
      await workflowDelete(id);
      if (get().openId === id) get().closeDesigner();
      toast.ok("Workflow deleted");
      await get().reload();
    } catch (e) {
      toast.err(String(e));
    }
  },

  importData: async (json, rename) => {
    let parsed: unknown;
    try {
      parsed = JSON.parse(json);
    } catch (e) {
      toast.err(`That file is not valid JSON: ${e}`);
      return;
    }
    try {
      const wf = await workflowImportData(parsed as never, rename);
      toast.ok(`Imported "${wf.name}"`);
      await get().reload();
      await get().open(wf.id);
    } catch (e) {
      toast.err(String(e));
    }
  },

  exportData: async (id) => {
    const wf = get().workflows.find((w) => w.id === id) ?? get().draft;
    if (!wf) return "";
    // Built here rather than round-tripping: the export shape is a subset of
    // the record, and the designer may hold edits the server has not seen.
    return JSON.stringify(
      {
        format: "forxybrowser.workflow",
        version: 1,
        name: wf.name,
        description: wf.description,
        tags: wf.tags,
        nodes: wf.nodes,
        edges: wf.edges,
        variables: wf.variables,
      },
      null,
      2,
    );
  },

  versionPush: async (label, note) => {
    const id = get().openId;
    if (!id) {
      toast.err("Save the workflow first");
      return;
    }
    try {
      const wf = await workflowVersionPush(id, label, note);
      set({ draft: wf, dirty: false });
      toast.ok("Checkpoint saved");
    } catch (e) {
      toast.err(String(e));
    }
  },

  versionRestore: async (versionId) => {
    const id = get().openId;
    if (!id) return;
    const answer = await confirmModal({
      title: "Restore version",
      message: "Replace the current graph with this version? The replaced graph is snapshotted first.",
      danger: true,
    });
    if (answer !== true) return;
    try {
      const wf = await workflowVersionRestore(id, versionId);
      set({ draft: wf, dirty: false, selectedNodeIds: [], inspectId: null });
      toast.ok("Version restored");
    } catch (e) {
      toast.err(String(e));
    }
  },

  versionDelete: async (versionId) => {
    const id = get().openId;
    if (!id) return;
    try {
      const wf = await workflowVersionDelete(id, versionId);
      set({ draft: wf });
    } catch (e) {
      toast.err(String(e));
    }
  },

  run: async (id, profileId) => {
    try {
      const runId = await workflowRun(id, profileId, "manual");
      toast.ok("Run started");
      const state = await workflowRunning();
      set((s) => ({
        runs: { ...s.runs, ...Object.fromEntries(state.map((r) => [r.run_id, r])) },
      }));
      if (!state.some((r) => r.run_id === runId)) {
        // Finished before the first poll: pick it up from the history instead.
        await get().loadHistory(id);
      }
    } catch (e) {
      toast.err(String(e));
    }
  },

  stop: async (runId) => {
    try {
      await workflowRunStop(runId);
      toast.ok("Stopping…");
    } catch (e) {
      toast.err(String(e));
    }
  },

  pause: async (runId, paused) => {
    try {
      await workflowRunPause(runId, paused);
    } catch (e) {
      toast.err(String(e));
    }
  },

  loadHistory: async (workflowId) => {
    set({ historyLoading: true });
    try {
      const history = await workflowRunHistory({ workflow_id: workflowId ?? "", limit: 50 });
      set({ history, historyLoading: false });
    } catch (e) {
      set({ historyLoading: false });
      toast.err(String(e));
    }
  },

  setInspectRun: (inspectRunId) => set({ inspectRunId }),

  clearHistory: async (workflowId) => {
    const answer = await confirmModal({
      title: "Clear run history",
      message: "Delete the stored run records? The workflows themselves are untouched.",
      danger: true,
    });
    if (answer !== true) return;
    try {
      const n = await workflowRunClear(workflowId);
      toast.ok(`Removed ${n} run record(s)`);
      await get().loadHistory(workflowId);
    } catch (e) {
      toast.err(String(e));
    }
  },

  specFor: (kind) => get().catalog.nodes.find((n) => n.kind === kind),

  nodeById: (id) => get().draft?.nodes.find((n) => n.id === id),

  /// Live run progress. One listener for the whole app: runs keep going while
  /// the user is on another page, and the list page shows them there.
  installEvents: () => {
    const unlisten: Array<() => void> = [];
    void listen<RunState>("workflow-run", (e) => {
      const state = e.payload;
      set((s) => {
        const runs = { ...s.runs };
        if (state.status === "running") {
          runs[state.run_id] = state;
        } else {
          delete runs[state.run_id];
        }
        return { runs };
      });
      if (state.status !== "running") {
        // Settled: pull the record so the history and the workflow's counters
        // reflect it, and open it if the user was watching this run.
        void get().reload();
        void get().loadHistory(get().openId ?? undefined);
        if (get().inspectRunId === state.run_id) {
          void workflowRunGet(state.run_id).then((rec) => {
            if (rec) set({ history: [rec, ...get().history.filter((h) => h.id !== rec.id)] });
          });
        }
      }
    }).then((un) => unlisten.push(un));
    return () => unlisten.forEach((f) => f());
  },
}));
