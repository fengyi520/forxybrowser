/// RPA workflow domain model — mirrors `src-tauri/src/workflow.rs`.
///
/// A workflow is a directed graph: nodes joined by typed edges. The ports are
/// what make it more than a step list — `true`/`false` split a condition,
/// `body`/`done` bracket a loop, and `failure` turns a node's error into a
/// branch instead of a dead end.

export type Port = "out" | "success" | "failure" | "true" | "false" | "body" | "done";

/** Ports that always leave by their own edge (no `out` fallback). */
export const BRANCH_PORTS: Port[] = ["true", "false", "body", "done"];

export type Node = {
  id: string;
  /** Catalog id, e.g. `click`, `if`, `wait_email_code`. */
  kind: string;
  /** Empty means "use the catalog label". */
  title: string;
  x: number;
  y: number;
  params: Record<string, unknown>;
  /** Kept on the canvas but skipped by the run. */
  disabled: boolean;
  note: string;
};

export type Edge = {
  id: string;
  from: string;
  from_port: Port;
  to: string;
};

export type Variable = {
  key: string;
  value: unknown;
  secret: boolean;
  note: string;
};

export type WorkflowStatus = "draft" | "published";

export type WorkflowVersion = {
  id: string;
  label: string;
  note: string;
  status: WorkflowStatus;
  nodes: Node[];
  edges: Edge[];
  variables: Variable[];
  node_count: number;
  edge_count: number;
  created_at: string;
};

export type Workflow = {
  id: string;
  name: string;
  description: string;
  nodes: Node[];
  edges: Edge[];
  variables: Variable[];
  tags: string[];
  status: WorkflowStatus;
  version: number;
  versions: WorkflowVersion[];
  run_count: number;
  last_run_at: string | null;
  last_run_result: string;
  created_at: string;
  updated_at: string;
};

// ---- catalog ----

export type FieldKind =
  | "text"
  | "number"
  | "bool"
  | "select"
  | "textarea"
  | "json"
  | "selector"
  | "variable"
  | "profile"
  | "mailbox"
  | "proxy"
  | "workflow";

export type FieldSpec = {
  key: string;
  label: string;
  kind: FieldKind;
  required: boolean;
  placeholder: string;
  options: string[];
  help: string;
  default: string;
};

export type NodeSpec = {
  kind: string;
  label: string;
  group: string;
  summary: string;
  /** Output ports this kind exposes; drives the canvas handles and the edges. */
  outputs: Port[];
  fields: FieldSpec[];
  is_entry: boolean;
};

export type NodeCatalog = {
  groups: string[];
  nodes: NodeSpec[];
};

// ---- validation ----

export type ValidationIssue = {
  severity: "error" | "warning" | "info";
  /** Stable identifier the UI renders in the user's language. */
  code?: string;
  /** Positional arguments for `code` (`{0}`, `{1}`, …). */
  params?: string[];
  node_id: string;
  node_title: string;
  /** English rendering, for logs and callers without a translator. */
  message: string;
};

export type Validation = {
  ok: boolean;
  errors: number;
  warnings: number;
  issues: ValidationIssue[];
};

// ---- runs ----

export type RunStatus = "running" | "success" | "failed" | "cancelled";

export type NodeRun = {
  node_id: string;
  title: string;
  kind: string;
  status: "ok" | "failed" | "skipped";
  port: string;
  started_at: string;
  duration_ms: number;
  input: unknown;
  output: unknown;
  error: string;
  url: string;
};

export type RunRecord = {
  id: string;
  workflow_id: string;
  workflow_name: string;
  version: number;
  profile_id: string | null;
  trigger: string;
  status: RunStatus;
  started_at: string;
  finished_at: string | null;
  duration_ms: number;
  steps: NodeRun[];
  error: string;
  failed_node_id: string;
  variables: Record<string, unknown>;
  log: string[];
  rows: number;
};

export type RunState = {
  run_id: string;
  workflow_id: string;
  workflow_name: string;
  profile_id: string | null;
  status: string;
  node_id: string;
  node_title: string;
  step_index: number;
  step_total: number;
  started_at: string;
  error: string;
  log: string[];
  paused: boolean;
};

export type RunFilter = {
  workflow_id: string;
  profile_id: string;
  status: string;
  limit: number;
};

export type WorkflowExport = {
  format: string;
  version: number;
  name: string;
  description: string;
  tags: string[];
  nodes: Node[];
  edges: Edge[];
  variables: Variable[];
};

export const EXPORT_FORMAT = "forxybrowser.workflow";

export const RUN_STATUS_COLOR: Record<RunStatus, "primary" | "success" | "error" | "gray"> = {
  running: "primary",
  success: "success",
  failed: "error",
  cancelled: "gray",
};

// ---- helpers ----

export const newNode = (kind: string, x: number, y: number, params: Record<string, unknown> = {}): Node => ({
  id: `n${Math.random().toString(36).slice(2, 10)}`,
  kind,
  title: "",
  x,
  y,
  params,
  disabled: false,
  note: "",
});

export const newEdge = (from: string, fromPort: Port, to: string): Edge => ({
  id: `e${Math.random().toString(36).slice(2, 10)}`,
  from,
  from_port: fromPort,
  to,
});

export const emptyWorkflow = (): Workflow => ({
  id: "",
  name: "",
  description: "",
  nodes: [],
  edges: [],
  variables: [],
  tags: [],
  status: "draft",
  version: 1,
  versions: [],
  run_count: 0,
  last_run_at: null,
  last_run_result: "",
  created_at: "",
  updated_at: "",
});

/// A workflow that already has its trigger, so a new canvas is not empty.
export const emptyWorkflowWithTrigger = (): Workflow => {
  const wf = emptyWorkflow();
  wf.nodes = [newNode("trigger", 120, 160, { mode: "manual" })];
  return wf;
};

/** Edges leaving one node, by port. */
export function edgesFrom(wf: { edges: Edge[] }, nodeId: string): Edge[] {
  return wf.edges.filter((e) => e.from === nodeId);
}

/** The node a run starts at: the trigger, else the only node with no incoming edge. */
export function entryNode(wf: { nodes: Node[]; edges: Edge[] }): Node | undefined {
  const trigger = wf.nodes.find((n) => n.kind === "trigger");
  if (trigger) return trigger;
  const incoming = new Set(wf.edges.map((e) => e.to));
  return wf.nodes.find((n) => !incoming.has(n.id)) ?? wf.nodes[0];
}
