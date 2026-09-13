import { invoke } from "@tauri-apps/api/core";
import type {
  ReplayBatchResult,
  ReplayExportResult,
  ReplayOverrides,
  ReplayRunResult,
  ReplayTemplate,
  ReplayTemplateInput,
} from "./types";

/** All replay templates, newest first. */
export const replayList = () => invoke<ReplayTemplate[]>("replay_list");

/** One replay template by id. */
export const replayGet = (id: string) => invoke<ReplayTemplate>("replay_get", { id });

/** Create or update a replay template. */
export const replaySave = (input: ReplayTemplateInput) =>
  invoke<ReplayTemplate>("replay_save", { input });

export const replayDelete = (id: string) => invoke<boolean>("replay_delete", { id });

/** 抓包 → 一键存模板: import a captured packet as a new replay template. */
export const replayImportFromPacket = (profileId: string, packetId: string, name: string) =>
  invoke<ReplayTemplate>("replay_import_from_packet", { profileId, packetId, name });

/** Replay inside the profile's own page session (自带指纹/代理/登录态三件套). */
export const replayRun = (profileId: string, templateId: string, overrides?: ReplayOverrides) =>
  invoke<ReplayRunResult>("replay_run", {
    profileId,
    templateId,
    overrides: overrides ?? null,
  });

/** Batch replay over a list of variable/header overrides (多账号 / 按变量循环). */
export const replayRunBatch = (
  profileId: string,
  templateId: string,
  items: ReplayOverrides[],
  stopOnError: boolean,
) =>
  invoke<ReplayBatchResult>("replay_run_batch", {
    profileId,
    templateId,
    items,
    stopOnError,
  });

/** Ad-hoc replay without a template (same 三件套 protection). */
export const replayInline = (
  profileId: string,
  method: string,
  url: string,
  headers: Record<string, string>,
  body: string | null,
  vars: Record<string, unknown>,
  timeoutMs: number,
) =>
  invoke<ReplayRunResult>("replay_inline", {
    profileId,
    method,
    url,
    headers,
    body,
    vars,
    timeoutMs,
  });

/** Export a template as curl or Python code. */
export const replayExportCode = (templateId: string, lang: "curl" | "python") =>
  invoke<ReplayExportResult>("replay_export_code", { templateId, lang });
