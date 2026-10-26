import { invoke } from "@tauri-apps/api/core";
import type {
  NodeCatalog,
  RunFilter,
  RunRecord,
  RunState,
  Validation,
  Workflow,
  WorkflowExport,
} from "./types";

export const workflowList = () => invoke<Workflow[]>("workflow_list");

export const workflowGet = (id: string) => invoke<Workflow | null>("workflow_get", { id });

/** Create or update (empty id = create). An edit snapshots the previous graph. */
export const workflowSave = (wf: Workflow) => invoke<Workflow>("workflow_save", { wf });

export const workflowDelete = (id: string) => invoke<void>("workflow_delete", { id });

export const workflowDuplicate = (id: string) => invoke<Workflow>("workflow_duplicate", { id });

/** Every node kind this build can run, with the fields the inspector renders. */
export const workflowNodeCatalog = () => invoke<NodeCatalog>("workflow_node_catalog");

export const workflowValidate = (id: string) => invoke<Validation>("workflow_validate", { id });

export const workflowVersionPush = (id: string, label: string, note: string) =>
  invoke<Workflow>("workflow_version_push", { id, label, note });

export const workflowVersionRestore = (id: string, versionId: string) =>
  invoke<Workflow>("workflow_version_restore", { id, versionId });

export const workflowVersionDelete = (id: string, versionId: string) =>
  invoke<Workflow>("workflow_version_delete", { id, versionId });

export const workflowExportData = (id: string) => invoke<WorkflowExport>("workflow_export", { id });

export const workflowImportData = (data: WorkflowExport, rename?: string) =>
  invoke<Workflow>("workflow_import", { data, rename: rename ?? null });

// ---- runs ----

/** Start a run; progress arrives as `workflow-run` events. */
export const workflowRun = (id: string, profileId?: string, trigger?: string) =>
  invoke<string>("workflow_run", {
    id,
    profileId: profileId || null,
    trigger: trigger ?? "manual",
  });

export const workflowRunStop = (runId: string) => invoke<void>("workflow_run_stop", { runId });

export const workflowRunPause = (runId: string, paused: boolean) =>
  invoke<void>("workflow_run_pause", { runId, paused });

/** Every run currently in flight. */
export const workflowRunning = () => invoke<RunState[]>("workflow_running");

export const workflowRunState = (runId: string) => invoke<RunState | null>("workflow_run_state", { runId });

export const workflowRunHistory = (filter: Partial<RunFilter>) =>
  invoke<RunRecord[]>("workflow_run_history", {
    filter: {
      workflow_id: filter.workflow_id ?? "",
      profile_id: filter.profile_id ?? "",
      status: filter.status ?? "",
      limit: filter.limit ?? 50,
    },
  });

export const workflowRunGet = (runId: string) => invoke<RunRecord | null>("workflow_run_get", { runId });

export const workflowRunClear = (workflowId: string) =>
  invoke<number>("workflow_run_clear", { workflowId });
