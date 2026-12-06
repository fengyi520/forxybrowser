import { invoke } from "@tauri-apps/api/core";
import type { ProfileMeta } from "./types";

export const profileList = () => invoke<ProfileMeta[]>("profile_list");
export const profileGet = (id: string) => invoke<any>("profile_get", { id });
export const profileSave = (payload: any) => invoke<ProfileMeta>("profile_save", { payload });
export const profileDelete = (id: string) => invoke("profile_delete", { id });
export const profileClone = (id: string) => invoke<ProfileMeta>("profile_clone", { id });
export const profileSetPin = (id: string, pinned: boolean) => invoke("profile_set_pin", { id, pinned });
export const profileSetFolder = (id: string, folder: string) => invoke("profile_set_folder", { id, folder });
export const profileBindProxy = (profileId: string, proxyId: string | null) => invoke("profile_bind_proxy", { profileId, proxyId });
export const profileImport = (payloads: any[]) => invoke<number>("profile_import", { payloads });
export const profileCreateFromTemplate = (templateId: string) => invoke<ProfileMeta>("profile_create_from_template", { templateId });
export type RunningProfile = {
  profile_id: string;
  pid: number;
  uptime_ms: number;
  cdp?: {
    port: number;
    http_url: string;
    web_socket_debugger_url: string;
  } | null;
};
export const processList = () => invoke<RunningProfile[]>("process_list");
export const processKill = (profileId: string) => invoke<boolean>("process_kill", { profileId });
export const launch = (profileId: string) => invoke<number>("launch", { profileId });

// ---- Batch launch / stop (throttled, UI-facing) ----

export type BatchLaunchOptions = {
  /** Launch windows without showing them. */
  headless?: boolean;
  /** How many launches may run at once (1..=8; default 2). */
  concurrency?: number;
  /** Extra delay between launch attempts in ms (default 800). */
  stagger_ms?: number;
  /** Extra attempts per failed profile (default 1 -> up to 2 tries). */
  retries?: number;
};

export type BatchStartItem = {
  profile_id: string;
  pid: number;
  headless: boolean;
  attempts: number;
};
export type BatchFailItem = { profile_id: string; error: string; attempts: number };
export type BatchLaunchResult = {
  started: BatchStartItem[];
  failed: BatchFailItem[];
  started_count: number;
  failed_count: number;
  requested_count: number;
  concurrency: number;
  stagger_ms: number;
  retries: number;
};

export const batchLaunch = (profileIds: string[], options: BatchLaunchOptions = {}) =>
  invoke<BatchLaunchResult>("batch_launch", {
    profileIds,
    headless: options.headless ?? false,
    concurrency: options.concurrency,
    staggerMs: options.stagger_ms,
    retries: options.retries,
  });

export type BatchStopResult = {
  stopped: { profile_id: string; stopped: boolean; error?: string }[];
  not_running: { profile_id: string; stopped: boolean }[];
  stopped_count: number;
  not_running_count: number;
};

export const batchStop = (profileIds: string[]) =>
  invoke<BatchStopResult>("batch_stop", { profileIds });

/** A group of profiles that mirror each other's input. Returns the group name. */
export const syncLaunch = (profileIds: string[], group?: string) =>
  invoke<string>("sync_launch", { profileIds, group });

export type SyncMember = { profile: string; excluded: boolean; driving: boolean };
export type SyncStatus = { group: string; members: SyncMember[]; paused: boolean };
export type SyncLayout = "row" | "grid" | "cascade";

export const syncStatus = (group: string) => invoke<SyncStatus>("sync_status", { group });
export const syncGroups = () => invoke<SyncStatus[]>("sync_groups");
export const syncSetPaused = (group: string, paused: boolean) =>
  invoke<void>("sync_set_paused", { group, paused });
export const syncArrange = (group: string, layout: SyncLayout) =>
  invoke<void>("sync_arrange", { group, layout });
export const syncStop = (group: string) => invoke<void>("sync_stop", { group });
export const syncSetExcluded = (group: string, profile: string, excluded: boolean) =>
  invoke<void>("sync_set_excluded", { group, profile, excluded });
export const syncSetTabs = (group: string, enabled: boolean) =>
  invoke<void>("sync_set_tabs", { group, enabled });
export const syncTabsEnabled = (group: string) => invoke<boolean>("sync_tabs_enabled", { group });
export const syncClosePanel = () => invoke<void>("sync_close_panel");

export type HelperField = { kind: string; select: boolean; x: number; y: number };
export type HelperReport = { fields: HelperField[] } | null;
export type HelperReadback = { kind: string; value: string | null };

export const helperProfiles = () => invoke<string[]>("helper_profiles");
export const helperFields = (profile: string) => invoke<HelperReport>("helper_fields", { profile });
/** Returns how many windows were told to fill — the whole group, when in one. */
export const helperFill = (profile: string) => invoke<number>("helper_fill", { profile });
/** Mask the fields the operator left unchecked; returns how many were masked. */
export const helperMaskFields = (profile: string, kinds: string[]) =>
  invoke<number>("helper_mask_fields", { profile, kinds });
/** Restore those masks and read back what got typed (CDP, read-only). */
export const helperRestoreAndRead = (profile: string) =>
  invoke<HelperReadback[]>("helper_restore_and_read", { profile });
export const helperShow = (profile: string) => invoke<void>("helper_show", { profile });
export const helperClose = () => invoke<void>("helper_close");
/** The operator closed the panel — a refusal about this page only. */
export const helperDismiss = (profile: string) => invoke<void>("helper_dismiss", { profile });
export const folderDelete = (folder: string, deleteProfiles: boolean) => invoke<number>("folder_delete", { folder, deleteProfiles });

// ---- Data assets: portable .fxprofile archive + standard cookie files ----

export type ExportManifest = import("../../settings").ExportManifest;
export type ImportResultItem = import("../../settings").ImportResultItem;

/** Pack one profile (+ user-data + decrypted cookies) into a `.fxprofile` archive. */
export const profileExport = (profileId: string, path: string) =>
  invoke<ExportManifest>("profile_export", { profileId, path });
/** Import `.fxprofile` archives (multi-select); returns one result per archive. */
export const profileImportFile = (paths: string[], nameHint?: string) =>
  invoke<ImportResultItem[]>("profile_import_file", { paths, nameHint });
/** Standard cookie file: format = "netscape" | "json". */
export const cookiesExportStandard = (profileId: string, path: string, format: string) =>
  invoke<number>("cookies_export_standard", { profileId, path, format });
export const cookiesImportStandard = (profileId: string, path: string, format: string) =>
  invoke<number>("cookies_import_standard", { profileId, path, format });

export const cookiesExportToFile = (profileId: string, path: string) => invoke<number>("cookies_export_to_file", { profileId, path });
export const cookiesImport = (profileId: string, cookies: any[]) => invoke<number>("cookies_import", { profileId, cookies });

// ---- Bound account cookies (hot-applied to a running window) ----

export type ProfileCookie = {
  domain: string;
  name: string;
  value: string;
  path: string;
  /** Unix seconds; null = session cookie. */
  expires: number | null;
  secure: boolean;
  http_only: boolean;
  /** "Strict" | "Lax" | "None" | "unspecified". */
  same_site: string | null;
};

export const cookiesList = (profileId: string) =>
  invoke<ProfileCookie[]>("cookies_list", { profileId });
export const cookiesSaveRuntime = (profileId: string, cookies: ProfileCookie[]) =>
  invoke<number>("cookies_save_runtime", { profileId, cookies });
export const cookiesDelete = (profileId: string, cookies: ProfileCookie[]) =>
  invoke<number>("cookies_delete", { profileId, cookies });

// ---- Cookies robot ----

export type RobotConfig = {
  enabled: boolean;
  scroll_speed: number;
  dwell_ms: number;
  no_images: boolean;
  no_videos: boolean;
  close_after: boolean;
  headless: boolean;
  urls: string[];
};

export const robotConfigGet = (profileId: string) =>
  invoke<RobotConfig>("robot_config_get", { profileId });
export const robotConfigSave = (profileId: string, config: RobotConfig) =>
  invoke<void>("robot_config_save", { profileId, config });
export const robotStart = (profileId: string) =>
  invoke<boolean>("robot_start", { profileId });
export const robotStop = (profileId: string) =>
  invoke<boolean>("robot_stop", { profileId });
export const robotRunning = (profileId: string) =>
  invoke<boolean>("robot_running", { profileId });
export const robotRunningAll = () =>
  invoke<string[]>("robot_running_all");
export const enrichPicksForPreset = (presetId: string) => invoke<{ hardware_concurrency?: number; device_memory?: number; platform_version?: string }>("enrich_picks_for_preset", { presetId });
export const hostPlatform = () => invoke<string>("host_platform");
