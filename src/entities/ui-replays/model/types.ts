/// UI-level operation record & replay (UI 级操作录制回放) — mirrors
/// `src-tauri/src/ui_replay.rs`. A flow is recorded once (CDP input
/// instrumentation, reuse of the scripts visual recorder), saved as a UI
/// replay template, then replayed in every window of a project.
/// Step model is shared with scripts (`scripts::Step`).

import type { Step } from "../../script/model/types";

/** One saved UI replay template (ui_replays.json entry). */
export type UiReplay = {
  id: string;
  name: string;
  description: string;
  steps: Step[];
  /** Which profile the flow was recorded on. */
  source_profile_id: string | null;
  /** Project the flow belongs to, if any. */
  source_project_id: string | null;
  created_at: string;
  updated_at: string;
  run_count: number;
  last_run_at: string | null;
  last_run_result: string | null;
};

/** User-editable payload for create / update / record-stop. */
export type UiReplayInput = {
  id: string;
  name: string;
  description: string;
  steps: Step[];
  source_profile_id?: string | null;
  source_project_id?: string | null;
};

/** Live/finished run state for one profile (`ui_replay_status`). */
export type UiRunState = {
  replay_id: string;
  profile_id: string;
  running: boolean;
  step_index: number;
  step_total: number;
  step_desc: string;
  ok: boolean;
  error: string | null;
  started_at: string;
  finished_at: string | null;
};

/** One profile's outcome inside a batch. */
export type BatchItemResult = {
  profile_id: string;
  ok: boolean;
  error: string | null;
  started_at: string;
  finished_at: string | null;
};

/** Live batch job keyed by replay id (`ui_replay_batch_status`). */
export type BatchRun = {
  replay_id: string;
  project_id: string | null;
  running: boolean;
  done: number;
  total: number;
  ok_count: number;
  results: BatchItemResult[];
  started_at: string;
  finished_at: string | null;
  error: string | null;
};

/** Recorder progress for one profile (scripts visual recorder). */
export type RecordingInfo = {
  profile_id: string;
  recording: boolean;
  step_count: number;
  /** Human-readable preview of the captured steps (newest last). */
  steps: string[];
  started_at: string;
};
