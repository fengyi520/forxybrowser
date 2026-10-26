/// Proxy pool domain model — mirrors `src-tauri/src/proxy_pool.rs`.
///
/// A pool is an ordered/random/country-filtered view over existing proxies;
/// the runtime cursor (round-robin index + recently failed ids) lives in the
/// backend process and resets with the app.

export type PoolStrategy =
  | { type: "round_robin" }
  | { type: "random" }
  | { type: "fastest" }
  | { type: "country"; country: string };

export const POOL_STRATEGY_TYPES = ["round_robin", "random", "fastest", "country"] as const;
export type PoolStrategyType = (typeof POOL_STRATEGY_TYPES)[number];

export type ProxyPoolEntry = {
  id: string;
  name: string;
  proxy_ids: string[];
  strategy: PoolStrategy;
  /** Skip a proxy after it fails a connectivity check until the pool rolls past it again. */
  rotate_on_failure: boolean;
  notes: string;
};

/** A blank entry for the "new pool" dialog (empty id = create). */
export const emptyProxyPool = (): ProxyPoolEntry => ({
  id: "",
  name: "",
  proxy_ids: [],
  strategy: { type: "round_robin" },
  rotate_on_failure: true,
  notes: "",
});

/** Human label for the strategy used in the table + editor. */
export function strategyType(s: PoolStrategy): PoolStrategyType {
  return s.type;
}

export function strategyCountry(s: PoolStrategy): string {
  return s.type === "country" ? (s.country || "").trim().toUpperCase() : "";
}

// ---- pool inspection (mirrors proxy_pool::{PoolMember, PoolStats}) ----

export type PoolMember = {
  proxy_id: string;
  name: string;
  /** `host:port`, or empty when the proxy was deleted while still listed. */
  endpoint: string;
  country: string;
  /** True for a dangling member the pool should drop. */
  missing: boolean;
  isolated: boolean;
  health: string;
  latency_ms: number | null;
  last_error: string;
  /** Whether the pool would hand this member out right now. */
  eligible: boolean;
};

export type PoolStats = {
  total: number;
  eligible: number;
  isolated: number;
  missing: number;
  countries: string[];
  avg_latency_ms: number | null;
};

export type AssignOutcome = {
  assigned: number;
  skipped: number;
  errors: string[];
  bindings: [string, string][];
};
