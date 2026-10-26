export type ProxyEntry = {
  id: string;
  name: string;
  kind: "socks5" | "http" | "https";
  host: string;
  port: number;
  username: string;
  password: string;
  country: string;
  notes: string;
  /// Chain: use Settings → Network environment as a prepend hop before this proxy.
  use_upstream: boolean;
  /// Owning subscription source, when a source imported this node; empty for
  /// hand-added entries. Only that source's refresh may retire the node.
  source_id: string;
};

export type UpstreamProxy = {
  kind: string;
  host: string;
  port: number;
  username: string;
  password: string;
};

export type ProxyTestSnapshot = {
  first_seen: string;
  last_seen: string;
  ip: string;
  country_code: string;
  country: string;
  region: string;
  city: string;
  isp: string;
  timezone: string;
  latitude: number;
  longitude: number;
  tcp_ms: number | null;
  udp_ms: number | null;
  udp_error: string | null;
  provider: string;
  // ---- IP purity / fraud risk (Rust proxy::TestSnapshot) ----
  proxy_type?: string | null;
  is_vpn?: boolean | null;
  is_tor?: boolean | null;
  is_hosting?: boolean | null;
  fraud_score?: number | null;
  /** "low" | "medium" | "high" | "unknown". */
  risk?: string;
};

export type BulkRowState = {
  entry: ProxyEntry;
  selected: boolean;
  status: "idle" | "testing" | "ok" | "fail";
  tcp_ms?: number | null;
  udp_ms?: number | null;
  country?: string;
  error?: string;
};

// ---- chained link test (链式代理链路测试) ----

/** One hop of the chain (Settings env -> bound proxy, or bound -> target). */
export type ChainHopProbe = {
  ok: boolean;
  ms?: number | null;
  error?: string | null;
};

/** Exit geo reported through the whole chain (subset of proxy::GeoInfo). */
export type ChainExitGeo = {
  ip?: string;
  country?: string;
  country_code?: string;
  region?: string;
  city?: string;
  isp?: string;
  timezone?: string;
  latitude?: number;
  longitude?: number;
  provider?: string;
  proxy?: boolean | null;
  proxy_type?: string | null;
};

/** Full-chain probe: connectivity + exit location via a temporary forwarder. */
export type ChainProbe = ChainHopProbe & {
  geo?: ChainExitGeo | null;
};

/** `proxy_chain_test` result: hop1, hop2 and the whole chain. */
export type ChainTestOutcome = {
  hop1: ChainHopProbe;
  hop2: ChainHopProbe;
  chain: ChainProbe;
};
