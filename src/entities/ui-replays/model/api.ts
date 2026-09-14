import { invoke } from "@tauri-apps/api/core";
import type { BatchRun, RecordingInfo, UiReplay, UiReplayInput, UiRunState } from "./types";

/** All saved UI replays, newest first. */
export const uiReplaysList = () => invoke<UiReplay[]>("ui_replays_list");

/** Create (id = "") or update one UI replay. */
export const uiReplaySave = (input: UiReplayInput) => invoke<UiReplay>("ui_replays_save", { input });

export const uiReplayDelete = (id: string) => invoke<boolean>("ui_replays_delete", { id });

/** Start the visual recorder on a live profile (launches a headed window if needed). */
export const uiReplayRecordStart = (profileId: string) =>
  invoke<void>("ui_replay_record_start", { profileId });

/** Recording session status for a profile (null = not recording). */
export const uiReplayRecordStatus = (profileId: string) =>
  invoke<RecordingInfo | null>("ui_replay_record_status", { profileId });

/** Stop recording and save the captured flow as a reusable UI replay. */
export const uiReplayRecordStop = (
  profileId: string,
  name: string,
  description: string,
  projectId: string | null,
) =>
  invoke<UiReplay>("ui_replay_record_stop", {
    profileId,
    name,
    description,
    projectId,
  });

/** Replay a saved UI flow on one profile (async run; poll status). */
export const uiReplayRun = (profileId: string, replayId: string, headless = false) =>
  invoke<boolean>("ui_replay_run", { profileId, replayId, headless });

/** Latest run state for a profile, or null when it never ran. */
export const uiReplayStatus = (profileId: string) => invoke<UiRunState | null>("ui_replay_status", { profileId });

/** Abort the running UI replay on one profile. */
export const uiReplayStop = (profileId: string) => invoke<boolean>("ui_replay_stop", { profileId });

/** Replay across an explicit profile list, capped by `concurrency`. */
export const uiReplayBatch = (replayId: string, profiles: string[], concurrency: number) =>
  invoke<BatchRun>("ui_replay_batch", { replayId, profiles, concurrency });

/** Live batch state for a replay id. */
export const uiReplayBatchStatus = (replayId: string) => invoke<BatchRun | null>("ui_replay_batch_status", { replayId });

/** Abort the running batch for a replay id. */
export const uiReplayBatchStop = (replayId: string) => invoke<boolean>("ui_replay_batch_stop", { replayId });

/** Replay across every profile of a project (批量注册 / 养号). */
export const uiReplayProject = (projectId: string, replayId: string, concurrency: number) =>
  invoke<BatchRun>("ui_replay_project", { projectId, replayId, concurrency });

/** Re-export the shared step vocabulary for the UI. */
export { describeStep } from "../../script/model/types";
export type { Step } from "../../script/model/types";
