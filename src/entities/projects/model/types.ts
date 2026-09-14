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
};

/** Project + live stats (cache usage, running profiles, effective shards).
 *  `projects_stats` is the shape the UI cards consume; the shard count and
 *  per-shard capacity adapt in real time to how many profiles are running. */
export type ProjectStats = Project & {
  /** Current on-disk shared-cache usage in MB. */
  cache_mb: number;
  /** Profiles of this project running right now. */
  running: number;
  /** Persisted profiles assigned to this project. */
  profiles: number;
  /** Shards in effect right now: clamp(running, 1, max_concurrency). */
  effective_shards: number;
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
