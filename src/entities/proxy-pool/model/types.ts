/// Proxy pool domain model — mirrors `src-tauri/src/proxy_pool.rs`.
///
/// A pool is an ordered/random/country-filtered view over existing proxies;
/// the runtime cursor (round-robin index + recently failed ids) lives in the
/// backend process and resets with the app.

export type PoolStrategy =
  | { type: "round_robin" }
  | { type: "random" }
  | { type: "country"; country: string };

export const POOL_STRATEGY_TYPES = ["round_robin", "random", "country"] as const;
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
