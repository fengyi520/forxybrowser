import { invoke } from "@tauri-apps/api/core";
import type { RobotConfig, RunReport, ScheduledTask, TaskInput } from "./types";

/** All saved schedules (including per-run stats). */
export const schedulesList = () => invoke<ScheduledTask[]>("schedules_list");

/** Create (no id) or update (id) a schedule. */
export const scheduleSave = (input: TaskInput, id?: string) =>
  invoke<ScheduledTask>("schedule_save", { input, id });

export const scheduleDelete = (id: string) => invoke<boolean>("schedule_delete", { id });

/** Run a schedule right now (even when disabled); returns per-profile outcomes. */
export const scheduleRunNow = (id: string) => invoke<RunReport[]>("schedule_run_now", { id });

/** The account cookies-robot config for one profile (used only for display). */
export const robotConfigGet = (profileId: string) =>
  invoke<RobotConfig>("robot_config_get", { profileId });
