import { invoke } from "@tauri-apps/api/core";
import type {
  GlobalCacheEntry,
  Project,
  ProjectCacheFiles,
  ProjectCacheStats,
  ProjectHealthSnapshot,
  ProjectStats,
} from "./types";
import type { ProfileMeta } from "../../profile/model/types";

/** Compact project list for the UI cards. */
export const projectsList = () => invoke<Project[]>("projects_list");

/** Full list enriched with live stats (cache MB, running profiles, effective shards). */
export const projectsStats = () => invoke<ProjectStats[]>("projects_stats");

/** Global public-asset cache stats (cross-project shared, whitelisted static CDN assets). */
export const projectsCacheStats = () => invoke<ProjectCacheStats>("projects_cache_stats");

/** 只重置项目的流量统计（累计 + 最近一次运行快照），不动磁盘缓存。 */
export const projectTrafficStatsReset = (id: string) =>
  invoke<{ ok: boolean; removed_files: number }>("project_traffic_stats_reset", { id });

/** Drop the global public-asset cache (frees disk; project caches untouched). */
export const projectsCacheClear = () => invoke<{ ok: boolean; freed_bytes: number }>("projects_cache_clear");

/** 清空单个项目的共享 HTTP 缓存（每个 shard）。运行中拒绝；同时重置该项目的
 *  累计命中统计。 */
export const projectsCacheClearProject = (id: string) =>
  invoke<{ ok: boolean; freed_bytes: number }>("projects_cache_clear_project", { id });

/** 项目共享缓存文件级列表（Chromium blockfile：shard/path/bytes/modified）。 */
export const projectsCacheFiles = (id: string) =>
  invoke<ProjectCacheFiles>("projects_cache_files", { id });

/** 全局公共缓存条目（URL 级，meta only）。`q` = 大小写不敏感子串过滤。 */
export const projectsCacheEntries = (q: string | null) =>
  invoke<{ count: number; entries: GlobalCacheEntry[] }>("projects_cache_entries", { q });

export const projectsGet = (id: string) => invoke<Project | null>("projects_get", { id });
/** Latest project health snapshot (never-run -> { checked: false }). */
export const projectsHealth = (projectId: string) =>
  invoke<ProjectHealthSnapshot>("projects_health", { projectId });

/** Run a live fingerprint-consistency check across the project's running
 *  profiles and store the snapshot. */
export const projectsHealthCheck = (projectId: string) =>
  invoke<ProjectHealthSnapshot>("projects_health_check", { projectId });


/** Create (id = "") or update a project; clamps concurrency 1..64, budget 32..4096. */
export const projectsSave = (entry: Project) => invoke<Project>("projects_save", { entry });

/** Delete a project together with its shared cache. Refused while a profile is running. */
export const projectsDelete = (id: string) => invoke<void>("projects_delete", { id });
/** 项目级模板: clone a tuned project into N new projects (config only, no
 *  disk cache). `cloneProfiles` additionally re-clones the source project's
 *  profiles into every new project. Count clamps 1..=50; TTL 0 = keep forever. */
export const projectsClone = (
  id: string,
  count: number,
  namePrefix: string | null,
  ttlSeconds: number | null,
  cloneProfiles: boolean,
) => invoke<Project[]>("projects_clone", { id, count, namePrefix, ttlSeconds, cloneProfiles });

/** Add N fresh profiles to a project: bound template fingerprint (or fresh
 *  random when unbound) + project data-saver default. Count clamps 1..100. */
export const profileCreateInProject = (
  projectId: string,
  count: number,
  namePrefix: string | null,
) => invoke<ProfileMeta[]>("profile_create_in_project", { projectId, count, namePrefix });

/** Bind/unbind a profile to a project (null clears). */
export const profileSetProject = (profileId: string, projectId: string | null) =>
  invoke<void>("profile_set_project", { profileId, projectId });
