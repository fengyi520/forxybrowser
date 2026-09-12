/// Automation script engine (自动化脚本引擎) — mirrors `src-tauri/src/scripts.rs`.
/// Step discriminant is serde `tag = "type"` + `rename_all = "snake_case"` on the
/// Rust side, so every variant is `{ type: "...", ...fields }`.

export type Step =
  | { type: "navigate"; url: string }
  | { type: "open_tab"; url: string }
  | { type: "click"; selector: string; index: number }
  | { type: "fill"; selector: string; value: string }
  | { type: "press"; selector: string; key: string }
  | { type: "wait_ms"; ms: number }
  | { type: "wait_visible"; selector: string; timeout_ms: number }
  | { type: "scroll"; y: number }
  | { type: "eval"; expression: string };

export type StepType = Step["type"];

/** Step kinds in editor order (wizard for "add step"). */
export const STEP_TYPES: StepType[] = [
  "navigate",
  "open_tab",
  "click",
  "fill",
  "press",
  "wait_ms",
  "wait_visible",
  "scroll",
  "eval",
];

/** Blank default values for a newly-added step of the given kind. */
export function emptyStep(type: StepType = "navigate"): Step {
  switch (type) {
    case "navigate": return { type: "navigate", url: "https://" };
    case "open_tab": return { type: "open_tab", url: "https://" };
    case "click": return { type: "click", selector: "", index: 0 };
    case "fill": return { type: "fill", selector: "", value: "" };
    case "press": return { type: "press", selector: "", key: "Enter" };
    case "wait_ms": return { type: "wait_ms", ms: 1000 };
    case "wait_visible": return { type: "wait_visible", selector: "", timeout_ms: 10_000 };
    case "scroll": return { type: "scroll", y: 0 };
    case "eval": return { type: "eval", expression: "" };
  }
}

/** Short human description of a step (mirrors `Step::describe`). */
export function describeStep(s: Step): string {
  switch (s.type) {
    case "navigate": return `Navigate to ${s.url}`;
    case "open_tab": return `Open tab ${s.url}`;
    case "click": return s.index === 0 ? `Click ${s.selector}` : `Click ${s.selector} [${s.index}]`;
    case "fill": return `Fill ${s.selector} = ${s.value}`;
    case "press": return `Press ${s.key} on ${s.selector}`;
    case "wait_ms": return `Wait ${s.ms} ms`;
    case "wait_visible": return `Wait for ${s.selector}`;
    case "scroll": return `Scroll to y=${s.y}`;
    case "eval": return `Run JS: ${s.expression}`;
  }
}

/** One saved script (scripts.json entry). snake_case fields = Rust `Script`. */
export type Script = {
  id: string;
  name: string;
  description: string;
  steps: Step[];
  /** UTC RFC3339. */
  created_at: string;
  /** UTC RFC3339. */
  updated_at: string;
  run_count: number;
  last_run_at: string | null;
  last_run_result: string | null;
};

/** User-editable payload for create / update (`script_save`). */
export type ScriptInput = {
  id: string;
  name: string;
  description: string;
  steps: Step[];
};

/** Blank script for the "new script" dialog (empty id = create). */
export const emptyScript = (): Script => ({
  id: "",
  name: "",
  description: "",
  steps: [],
  created_at: "",
  updated_at: "",
  run_count: 0,
  last_run_at: null,
  last_run_result: null,
});

/** Live/finished run state for one profile (`script_status`). */
export type RunState = {
  script_id: string;
  profile_id: string;
  running: boolean;
  step_index: number;
  step_total: number;
  step_desc: string;
  error: string | null;
  started_at: string;
};

/** Recorder progress for one profile (`script_record_status`). */
export type RecordingInfo = {
  profile_id: string;
  recording: boolean;
  step_count: number;
  started_at: string;
};