/// Project — mirrors `src-tauri/src/projects.rs` (the Project + stats shapes
/// returned by `projects_list` / `projects_stats`).

/** Project-level data-saver (省流) default applied to new profiles. */
export type ProjectSaveData = "off" | "images" | "images_video" | "images_video_font";

export type Project = {
  id: string;
  name: string;
  notes: string;
  /** Bound fingerprint template id; null = unbound (each profile keeps a fresh random fingerprint). */
  fingerprint_template_id: string | null;
  /** Project-level data-saver default applied to new profiles. */
  save_data: ProjectSaveData | null;
  /** Planned max concurrency; effective shard count adapts live. */
  max_concurrency: number;
  /** Total cache budget in MB, split across effective shards. */
  cache_budget_mb: number;
  /** Auto-delete TTL in seconds since last use; null/0 = keep forever.
   *  API/Agent auto-created projects default to 1800 (30 min) and are swept
   *  (with their cache) when idle past the TTL. */
  ttl_seconds?: number | null;
  /** Last time the project was used (created profile / bound / launched). UTC RFC3339. */
  last_touched_at?: string;
  /** UTC RFC3339. */
  created_at: string;
  updated_at: string;
};

/** Per-scope (one project / the "unassigned" bucket) slice of the counters:
 *  same taxonomy as the global stats, attributed to the project the profile
 *  belonged to when the event happened. */
export type ProjectCacheScopeStats = {
  hits: number;
  misses: number;
  hit_rate: number;
  saved_bytes: number;
  saved_mb: number;
  stored: number;
  /** Same event taxonomy as the global `events` ("reject:*", "capture:*"). */
  events?: Record<string, number>;
};

/** 项目共享 HTTP 缓存（Chromium `--disk-cache-dir`）真实命中统计的一个口径：
 *  `session` = 本应用进程内未 flush 的计数；`total` = 落盘累计（重启保留）。 */
export type ProjectHttpCacheScope = {
  /** 磁盘缓存命中（真正省下载的命中，CDP fromDiskCache）。 */
  hits: number;
  /** 内存缓存命中（Chromium 进程内，CDP cachedTime / requestServedFromCache）。 */
  mem_hits: number;
  /** 未命中（真实网络下载）。 */
  misses: number;
  /** 启动器全局公共缓存直接 fulfill 的命中（白名单静态资源，未走网络）。 */
  public_hits: number;
  hit_rate: number;
  saved_bytes: number;
  saved_mb: number;
  /** 实际消耗的网络流量（CDP `Network.loadingFinished.encodedDataLength`
   *  累加；公共缓存 fulfill 的请求无网络传输，不计入）。 */
  net_bytes: number;
  net_mb: number;
  /** `net_bytes` 按 CDP resourceType 的分解（字节）。静态大头能靠缓存压，
   *  动态大头只能靠少请求 —— 决定下一步往哪优化就看这里。 */
  net_by_type: Record<string, number>;
  /** 同上，MB（2 位小数）。 */
  net_by_type_mb: Record<string, number>;
  /** 完全没有缓存时需要多少流量 = net_bytes + saved_bytes。 */
  would_be_bytes: number;
  would_be_mb: number;
  /** saved_bytes / would_be_bytes，0..1。 */
  saved_ratio: number;
};

/** 合并视图（total + session）+ 各口径明细。backend `http_cache_stats.rs`。 */
export type ProjectHttpCacheStats = {
  /** 本应用进程内未 flush 的会话口径（正在跑的窗口）。 */
  session: ProjectHttpCacheScope;
  /** 最近一次运行结束时的快照（窗口关掉后仍可看「本次运行」）。 */
  last_run?: (ProjectHttpCacheScope & { ended_at?: string }) | null;
  /** 「本次运行」的便捷视图：session 有数据则 session，否则 last_run
   *  （后者自带 `ended_at`，窗口已关闭时也能看到本次运行的时间与流量）。 */
  current: ProjectHttpCacheScope & { ended_at?: string };
  /** 累计口径（落盘，重启保留）。 */
  total: ProjectHttpCacheScope;
  hits: number;
  mem_hits: number;
  misses: number;
  public_hits: number;
  hit_rate: number;
  saved_bytes: number;
  saved_mb: number;
  net_bytes: number;
  net_mb: number;
  /** 合并口径的流量构成（字节 / MB），键 = CDP resourceType。 */
  net_by_type: Record<string, number>;
  net_by_type_mb: Record<string, number>;
  would_be_mb: number;
  saved_ratio: number;
};

/** Global public-asset cache (cross-project shared). Whitelisted public CDN
 *  static resources (e.g. chatgpt.com/cdn/ JS/CSS) are cached once and reused
 *  by every profile/project — no refetch per temporary profile. Counters reset
 *  on app restart; disk size and whitelist are live. */
export type ProjectCacheStats = {
  /** Times a cached asset was served without a download. */
  hits: number;
  /** Times an eligible asset was not in the cache (first fetch). */
  misses: number;
  /** hits / (hits + misses), 0..1. */
  hit_rate: number;
  /** Bytes saved by serving from cache (sum of cached body sizes). */
  saved_bytes: number;
  /** saved_bytes in MB (2 decimals). */
  saved_mb: number;
  /** Successful write-backs into the cache. */
  stored: number;
  /** On-disk size of the global cache in bytes. */
  cache_size_bytes: number;
  /** On-disk size in MB (2 decimals). */
  cache_size_mb: number;
  /** Whitelisted URL prefixes eligible for caching. */
  whitelist_prefixes: string[];
  /** Diagnostic counters since app start: rejection reasons
   *  ("reject:set-cookie", "reject:content-type", …) and capture-stage
   *  traces ("capture:reached" proves the response stage fires). Empty
   *  until something notable happens — a healthy run only shows
   *  "capture:reached" alongside stored > 0. */
  events?: Record<string, number>;
  /** 最近若干条带 URL 的诊断事件（环形，最新在前，上限 40 条）。
   *  `events` 只回答「死在哪一类」，这里回答「是哪一条 URL」——
   *  例如 content-type 拒绝的具体 URL（`cdn.openai.com` 的字体曾经
   *  整批卡在这里）。 */
  recent_events?: GlobalCacheRecentEvent[];
  /** Per-project attribution of the counters (key = project id;
   *  "unassigned" = profiles without a project or with a deleted one).
   *  Same entry can be stored by one project and hit by another — this
   *  reflects who caused each event. */
  by_project?: Record<string, ProjectCacheScopeStats>;
};

/** 全局公共缓存的一条带 URL 诊断事件。 */
export type GlobalCacheRecentEvent = {
  ts: string;
  /** 与 stats().events 同名的键，例如 "reject:content-type"。 */
  event: string;
  url: string;
  project?: string | null;
  profile: string;
};

/** Project + live stats (cache usage, running profiles, effective shards).
 *  `projects_stats` is the shape the UI cards consume; the shard count and
 *  per-shard capacity adapt in real time to how many profiles are running. */
export type ProjectStats = Project & {
  /** Current on-disk shared-cache usage in MB. */
  cache_mb: number;
  /** Real hit-rate stats of the shared HTTP cache (merged total+session view). */
  http_cache?: ProjectHttpCacheStats;
  /** Profiles of this project running right now. */
  running: number;
  /** Persisted profiles assigned to this project. */
  profiles: number;
  /** Shards in effect right now: clamp(running, 1, max_concurrency). */
  effective_shards: number;
};

/** 全局公共缓存的单条条目（meta，不含 body）。 */
export type GlobalCacheEntry = {
  key: string;
  url: string;
  status: number;
  bytes: number;
  fetched_at: number;
  expires_at: number;
  expired: boolean;
};

/** 项目共享缓存的一个文件（Chromium blockfile 格式，无 URL 可恢复）。 */
export type ProjectCacheFile = {
  shard: string;
  path: string;
  bytes: number;
  modified?: number;
};

/** `projects_cache_files` 的返回。 */
export type ProjectCacheFiles = {
  files: ProjectCacheFile[];
  count: number;
  total_bytes: number;
  total_mb: number;
};

/** One fingerprint key that drifted from the project baseline. */
export type ProjectHealthDiff = {
  key: string;
  expected: string;
  actual: string;
};

/** Per-profile row inside a project health snapshot. */
export type ProjectHealthProfile = {
  profile_id: string;
  score: number;
  keys_checked: number;
  diff_count: number;
  diffs: ProjectHealthDiff[];
};

/** Project health snapshot (指纹一致性巡检结果). `checked: false` = never run. */
export type ProjectHealthSnapshot = {
  project_id: string;
  /** Present only when a snapshot exists. */
  checked: boolean;
  checked_at?: string;
  running?: number;
  checked_count?: number;
  /** 0-100 average consistency across the project's running profiles. */
  score?: number | null;
  /** Keys that are non-uniform across the checked set (the drift hotspots). */
  divergent_keys?: string[];
  profiles?: ProjectHealthProfile[];
  errors?: { profile_id: string; error: string }[];
};
