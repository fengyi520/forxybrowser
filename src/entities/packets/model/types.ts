/** Packet-capture data shapes, mirrored from Rust packet_capture.rs. */

/** One row in the capture list (no body payload). */
export type PacketSummary = {
  id: string;
  ts: string;
  url: string;
  method: string;
  /** CDP resource type: Document / XHR / Fetch / Image / Script ... */
  type: string;
  status: number | null;
  mime_type: string | null;
  error: string | null;
  /**
   * 失败原因分类：dns | tls | timeout | blocked | refused | reset |
   * connection | protocol | unknown。
   * `error` 是 Chromium 的裸 `net::ERR_*` 字符串，这个是归类后的可读类别。
   */
  error_kind?: string | null;
  /** CDP targetId of the window/tab this request came from (multi-window capture). */
  target_id: string | null;
  /** Page title snapshot at attach time (window/tab distinguisher). */
  target_title: string | null;
  has_body: boolean;
  body_bytes: number;
  /** Wall-clock duration in ms (loadingFinished - requestWillBeSent). */
  duration_ms?: number | null;
  /** Chromium-reported protocol: "http/1.1" | "h2" | "h3". */
  protocol?: string | null;
  /** WebSocket / SSE 记录的连接 id（= CDP requestId，同 WsFrame.ws_id）。老数据没有。 */
  ws_id?: string | null;
  /**
   * 请求已发出、还没结束（响应没回来 / 长连接还开着）。收尾时同一条记录原地
   * 更新，不是新纪录 —— 界面上别把它当新行顶上去。
   */
  pending?: boolean;
};

/** HAR-shaped phase breakdown in ms; -1 = not applicable for this request. */
export type PacketTimings = {
  blocked: number;
  dns: number;
  connect: number;
  ssl: number;
  send: number;
  wait: number;
  receive: number;
};

/** Full record incl. headers + body (packet_get). */
export type PacketRecord = PacketSummary & {
  profile_id: string;
  request_headers: Record<string, string>;
  post_data: string | null;
  response_headers: Record<string, string>;
  body_text: string | null;
  response_body_b64: string | null;
  body_truncated: boolean;
  encoded_data_length: number | null;
  /** Time to first byte in ms (responseReceived - requestWillBeSent). */
  ttfb_ms?: number | null;
  timings?: PacketTimings | null;
  remote_ip?: string | null;
  remote_port?: number | null;
  /** 命中缓存（未走真实网络）。 */
  cached?: boolean;
  /** 缓存命中来源：public-cache | disk | memory | revalidated。 */
  cache_source?: string | null;
  /**
   * 请求发起者（CDP initiator，已裁剪）：type + url + 前 5 帧调用栈。
   * 回答「这个请求为什么会出现」——只有 URL 判不出是业务代码发的还是 SDK 发的。
   */
  initiator?: { type?: string; url?: string; stack?: string[] } | null;
  /**
   * 响应体没取到的原因（被浏览器淘汰 / 流式响应 / 超出缓冲）。**不是请求失败**：
   * 状态码、耗时都正常，只是正文看不了。老数据没有。
   */
  body_missing?: string | null;
};

export type PacketCaptureConfig = {
  enabled: boolean;
  body_capture: boolean;
  max_body_bytes: number;
  persist: boolean;
  filter_urls: string[];
  capture_types: string[];
  skip_data: boolean;
  /** Mask Cookie / Authorization / Set-Cookie / tokens in stored + exported headers. */
  redact_sensitive: boolean;
  buffer_size: number;
};

export type PacketCaptureStatus = {
  profile_id: string;
  config: PacketCaptureConfig;
  worker_alive: boolean;
  count: number;
  /** 被缓冲上限逐出的累计条数（「不限制」时为 0）。 */
  evicted?: number;
  /** 当前缓冲的数据来源：实时抓包，还是从 JSONL 尾部装载的历史。 */
  source?: { kind: "live" } | { kind: "persisted"; loaded: number; path: string };
  /** P5 可观测性：丢了多少从此可查（store/frames 计数、bus 丢弃、sink 失败、CDP 连接统计）。 */
  stats?: {
    store: { inserted: number; evicted: number; bytes: number };
    frames: { inserted: number; evicted: number };
    bus_dropped: number;
    sink_errors: number;
    cdp?: Record<string, number> | null;
  };
};

export type PacketListResult = {
  profile_id: string;
  count: number;
  packets: PacketSummary[];
  /** 更早的一页还有命中（P1-γ 分页游标）。 */
  has_more?: boolean;
  /** 下一页游标 = 本页最旧一条的 seq；只在 has_more 时给出。 */
  next_cursor?: number | null;
  /** 游标那条已被内存预算逐出 —— 要提示「更早的记录已被逐出」，而不是「没有更多了」。 */
  stale?: boolean;
};

/** Structured result of an AI protocol analysis (see Rust packet_ai.rs). */
export type PacketAnalysis = {
  kind?: string;
  summary?: string;
  params?: { name: string; role: string; note: string }[];
  signature?: string;
  chain?: string[];
  risks?: string[];
  replay_hints?: string[];
};

export type PacketAnalysisResult = {
  profile_id: string;
  packet_count: number;
  analysis: PacketAnalysis;
  /** Raw model output, kept so the UI can fall back to plain text. */
  raw: string;
};

/** Partial config patch accepted by packet_configure / capture endpoint. */
export type PacketCapturePatch = Partial<PacketCaptureConfig>;

/** 全量聚合的分桶维度（Rust packet_capture::aggregate 接受的 by）。 */
export type PacketAggregateBy = "host" | "method" | "type" | "status";

/** 一个聚合桶。`avg_ms` 的分母是「有 duration 的记录数」，不是桶内全部条数。 */
export type PacketAggregateBucket = {
  key: string;
  count: number;
  /** CDP 层面的网络失败（net::ERR_*），即 Rust 侧的 `error` 非空。 */
  errors: number;
  /** 界面上那个「N 个错误」 = `error` 非空 **或** status >= 400，与列表页口径一致。 */
  problems: number;
  bytes: number;
  total_ms: number;
  avg_ms: number;
  max_ms: number;
};

/** 不分桶的全量合计 —— 会话条用它，跟列表页「当前已加载一页」的 stats 不同源。 */
export type PacketAggregateTotals = {
  count: number;
  errors: number;
  problems: number;
  bytes: number;
  /** 缓存命中请求的字节（未走真实网络，公共缓存 X-Forxy-Cache: HIT 或 Chromium 磁盘/内存缓存）。 */
  cache_bytes?: number;
  /** 真实网络流量 = bytes - cache_bytes。老后端无此字段时退回 bytes。 */
  net_bytes?: number;
  total_ms: number;
  avg_ms: number;
  max_ms: number;
  /** 有 duration 的记录数（avg_ms 的分母）。 */
  timed: number;
};

export type PacketAggregateResult = {
  profile_id: string;
  by: PacketAggregateBy;
  /** = sum(buckets.count)，与 totals.count 相同。 */
  total: number;
  bucket_count: number;
  totals: PacketAggregateTotals;
  buckets: PacketAggregateBucket[];
};
