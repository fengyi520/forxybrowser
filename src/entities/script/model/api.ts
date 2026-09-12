import { invoke } from "@tauri-apps/api/core";
import type { RecordingInfo, RunState, Script, ScriptInput, Step } from "./types";

/** All saved scripts. */
export const scriptsList = () => invoke<Script[]>("scripts_list");

/** Create (id = "" / null) or update (id = script id) one script. */
export const scriptSave = (input: ScriptInput, id?: string | null) =>
  invoke<Script>("script_save", { input, id: id ?? null });

export const scriptDelete = (id: string) => invoke<boolean>("script_delete", { id });

/** Start a script on one profile. Returns whether it started (false = already running). */
export const scriptRun = (profileId: string, scriptId: string, headless: boolean = false) =>
  invoke<boolean>("script_run", { profileId, scriptId, headless });

/** Abort the running script on one profile. */
export const scriptStop = (profileId: string) => invoke<boolean>("script_stop", { profileId });

/** Latest run state for a profile, or null when it never ran. */
export const scriptStatus = (profileId: string) => invoke<RunState | null>("script_status", { profileId });

/** Profile ids with a script currently running. */
export const scriptRunning = () => invoke<string[]>("script_running");

/** Start the visual recorder on a live profile (launches a headed window if needed). */
export const scriptRecordStart = (profileId: string) => invoke<void>("script_record_start", { profileId });

/** Stop the recorder and return the captured steps. */
export const scriptRecordStop = (profileId: string) => invoke<Step[]>("script_record_stop", { profileId });

/** Recorder progress while the session is live. */
export const scriptRecordStatus = (profileId: string) =>
  invoke<RecordingInfo | null>("script_record_status", { profileId });

/** Run one step against a running profile (editor "test" button). */
export const scriptTestStep = (profileId: string, step: Step) =>
  invoke<{ ok: boolean }>("script_test_step", { profileId, step });