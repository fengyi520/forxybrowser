export type TrafficStatsUrl = {
  url: string;
  method: string;
  requests: number;
  cache_hits: number;
  network_responses: number;
  unknown_cache_state: number;
  failed_requests: number;
  response_bytes: number;
  estimated_cached_bytes: number;
  request_body_bytes_estimate: number;
  request_body_size_unknown_requests: number;
  resource_types: Record<string, number>;
  statuses: Record<string, number>;
};

export type TrafficStatsTotals = {
  requests: number;
  completed_responses: number;
  failed_requests: number;
  cache_hits: number;
  network_responses: number;
  unknown_cache_state: number;
  /** Browser-reported response bytes only; excludes request upload and tunnel overhead. */
  response_bytes: number;
  /** Content-Length-based estimate for confirmed cache hits; not proxy billing. */
  estimated_cached_bytes: number;
  /** Request Content-Length sum only; excludes headers and tunnel overhead. */
  request_body_bytes_estimate: number;
  /** Body-bearing requests for which CDP exposed no Content-Length. */
  request_body_size_unknown_requests: number;
  omitted_url_requests: number;
};

export type TrafficStatsSnapshot = {
  profile_id: string;
  profile_running: boolean;
  worker_alive: boolean;
  /** Auto-capture is enabled for all current and future profiles in this app session. */
  auto_capture_all: boolean;
  started_at: string | null;
  totals: TrafficStatsTotals;
  urls: TrafficStatsUrl[];
};

export type TrafficStatsStartAllResult = {
  auto_capture_all: boolean;
  started: string[];
  errors: string[];
};
