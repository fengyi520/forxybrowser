import { invoke } from "@tauri-apps/api/core";
import type {
  PacketAggregateBy,
  PacketAggregateResult,
  PacketAnalysisResult,
  PacketCapturePatch,
  PacketCaptureStatus,
  PacketListResult,
  PacketRecord,
} from "./types";

/** Profile ids with capture data (newest first): includes API/temporary
 *  and already-deleted profiles that the regular profiles list hides. */
export const packetTargets = () => invoke<string[]>("packet_targets");

export const packetStatus = (profileId: string) =>
  invoke<PacketCaptureStatus>("packet_status", { profileId });

export const packetConfigure = (profileId: string, patch: PacketCapturePatch) =>
  invoke<PacketCaptureStatus>("packet_configure", { profileId, patch });

/** Structured capture query, evaluated server-side (full-text needs bodies). */
export type PacketQuery = {
  limit?: number;
  url?: string;
  /** "404" exact | "4xx" class | "error" | ">=500" | "<300" */
  status?: string;
  method?: string;
  type?: string;
  /** Full-text over URL, headers and bodies; whitespace = AND terms. */
  q?: string;
  /** Targeted substring search, separate from full-text keywords. */
  body?: string;
  request_body?: string;
  response_body?: string;
  header?: string;
  domain?: string;
  mime?: string;
  min_size?: number;
  slower_than?: number;
  /** 分页游标：只取 seq 小于它的记录（用上一页返回的 next_cursor）。 */
  before_seq?: number;
};

export const packetList = (profileId: string, query: PacketQuery = {}) =>
  invoke<PacketListResult>("packet_list", { profileId, query });

/** 帧列表的查询条件（与 Rust `FrameQuery` 一一对应）。 */
export type FrameQuery = {
  limit?: number;
  /** 只取 seq 小于它的帧 —— 「加载更早」的游标。 */
  before_seq?: number;
  ws_id?: string;
  direction?: "send" | "recv" | "lifecycle";
  url?: string;
};

export type FrameListResult = {
  profile_id: string;
  count: number;
  /** 游标窗口内忽略 limit 的命中数（不带游标时就是全集总数）。 */
  total: number;
  frames: WsFrame[];
  has_more?: boolean;
  next_cursor?: number | null;
  stale?: boolean;
};

export const packetGet = (profileId: string, id: string) =>
  invoke<PacketRecord>("packet_get", { profileId, id });

/** P3 本地结构化解码结果：payload 字段随 decoder 而异（sse/json/msgpack/grpc/
 *  base64-text），用索引签名接住。 */
export type PacketDecodeResult = {
  decoded: boolean;
  packet_id: string;
  decoder?: "sse" | "json" | "msgpack" | "grpc" | "base64-text";
  note?: string;
} & Record<string, unknown>;

/** 本地解码一条记录的响应体（不联网、不走 AI）。 */
export const packetDecode = (profileId: string, id: string) =>
  invoke<PacketDecodeResult>("packet_decode", { profileId, id });

/** 全量聚合（P4 已落地、此前前端未接）：按 host|method|type|status 分桶，
 *  口径覆盖整个缓冲区，与列表页「当前已加载一页」的 stats 不同源。
 *  `totals` 是同一套口径的全局合计，会话条用它。 */
export const packetAggregate = (profileId: string, by: PacketAggregateBy = "host") =>
  invoke<PacketAggregateResult>("packet_aggregate", { profileId, by });

export const packetClear = (profileId: string) =>
  invoke<{ ok: boolean; profile_id: string; removed: number }>("packet_clear", { profileId });

/** Captured WebSocket / SSE frames, oldest first (see Rust WsFrame). */
export type WsFrame = {
  id: string;
  ts: string;
  ws_id: string;
  url: string;
  direction: "send" | "recv" | "lifecycle";
  kind: "text" | "binary" | "ping" | "pong" | "sse" | "open" | "close" | "error";
  opcode?: number | null;
  payload: string;
  len: number;
  truncated: boolean;
  target_id?: string | null;
  target_title?: string | null;
};

export const packetFrames = (profileId: string, query: FrameQuery = {}) =>
  invoke<FrameListResult>("packet_frames", { profileId, query });

export const packetFramesClear = (profileId: string) =>
  invoke<{ ok: boolean; removed: number }>("packet_frames_clear", { profileId });

// ---- interactive breakpoints (断点) ----

/// 暂停点。`request` = 请求发出前（可改 URL / 方法 / 头 / 体）；
/// `response` = 响应回来后 —— **只能改状态码和响应头**，Chromium 152 起
/// `Fetch.continueResponse` 不收 body，要改 body 只能整体伪造。
export type BreakpointStage = "request" | "response";

export type BreakpointRule = {
  id: string;
  name: string;
  enabled: boolean;
  /** URL glob；空 / "*" = 拦全部 */
  url: string;
  method: string;
  /** CDP resourceType 白名单，按原样大小写（"XHR"/"Fetch"…）；空 = 不限 */
  resource_types: string[];
  /** 状态码条件，只在 stage=response 有意义：">=400" / "4xx" / "404" / "error" */
  status: string;
  stage: BreakpointStage;
  /** 命中上限，0 = 不限。到顶后规则自动停用（不删除，计数留着） */
  hits_limit: number;
};

/// 规则 + 运行时状态（命中数 / 是否已停用）。
export type BreakpointRuleView = BreakpointRule & {
  hits: number;
  exhausted: boolean;
  active: boolean;
};

export type BreakpointHold = {
  key: string;
  request_id: string;
  session: string;
  url: string;
  method: string;
  resource_type?: string | null;
  headers: Record<string, string>;
  /** 响应侧暂停时的状态码 */
  status?: number | null;
  /** 响应侧暂停时的响应头 */
  response_headers?: { name: string; value: string }[] | null;
  post_data?: string | null;
  rule_id: string;
  rule_name: string;
  stage: BreakpointStage;
  held_at: string;
};

export const breakpointGet = (profileId: string) =>
  invoke<{ profile_id: string; rules: BreakpointRuleView[]; count: number; holds: BreakpointHold[] }>(
    "breakpoint_get",
    { profileId },
  );

export const breakpointSetRules = (profileId: string, rules: BreakpointRule[]) =>
  invoke<{ ok: boolean; rules: BreakpointRuleView[] }>("breakpoint_set_rules", { profileId, rules });

export const breakpointUpsertRule = (profileId: string, rule: BreakpointRule) =>
  invoke<{ ok: boolean; rules: BreakpointRuleView[] }>("breakpoint_upsert_rule", { profileId, rule });

export const breakpointDeleteRule = (profileId: string, ruleId: string) =>
  invoke<{ ok: boolean; rules: BreakpointRuleView[] }>("breakpoint_delete_rule", { profileId, ruleId });

/// 清零命中计数（`ruleId` 省略 = 全部）。停用的规则会被重新激活。
export const breakpointResetHits = (profileId: string, ruleId?: string) =>
  invoke<{ ok: boolean; rules: BreakpointRuleView[] }>("breakpoint_reset_hits", {
    profileId,
    ruleId: ruleId ?? null,
  });

/// 试匹配：拿一条「假想请求」干跑规则表，回答「会不会停、停在哪条」。不计数。
export const breakpointTest = (
  profileId: string,
  url: string,
  method = "GET",
  resourceType = "",
  status?: number,
) =>
  invoke<{
    matched: { rule_id: string; rule_name: string; stage: BreakpointStage } | null;
    stage: BreakpointStage;
  }>("breakpoint_test", { profileId, url, method, resourceType, status: status ?? null });

export const breakpointContinue = (
  profileId: string,
  key: string,
  edits?: { url?: string; method?: string; headers?: Record<string, string>; post_data?: string },
) =>
  invoke<{ ok: boolean; queued: number }>("breakpoint_continue", {
    profileId,
    key,
    url: edits?.url ?? null,
    method: edits?.method ?? null,
    headers: edits?.headers ?? null,
    postData: edits?.post_data ?? null,
  });

/// 响应侧放行（只能改状态码 + 响应头）。
export const breakpointContinueResponse = (
  profileId: string,
  key: string,
  status?: number,
  headers?: Record<string, string>,
) =>
  invoke<{ ok: boolean; queued: number }>("breakpoint_continue_response", {
    profileId,
    key,
    status: status ?? null,
    headers: headers ?? null,
  });

/// 响应侧整体伪造：不发真实请求，直接编一个响应（响应侧唯一能改 body 的路子）。
export const breakpointFulfill = (
  profileId: string,
  key: string,
  body: string,
  status = 200,
  headers?: Record<string, string>,
  mime?: string,
) =>
  invoke<{ ok: boolean; queued: number }>("breakpoint_fulfill", {
    profileId,
    key,
    status,
    headers: headers ?? null,
    body,
    mime: mime ?? null,
  });

export const breakpointFail = (profileId: string, key: string, reason?: string) =>
  invoke<{ ok: boolean; queued: number }>("breakpoint_fail", {
    profileId,
    key,
    reason: reason ?? null,
  });

export const breakpointContinueAll = (profileId: string) =>
  invoke<{ ok: boolean; released: number }>("breakpoint_continue_all", { profileId });

// ---- HAR import & session archives ----

export const packetImportHar = (profileId: string, har: unknown) =>
  invoke<{ ok: boolean; imported: number }>("packet_import_har", { profileId, har });

export type TailLoadResult = {
  ok: boolean;
  profile_id: string;
  requested: number;
  scanned_lines: number;
  loaded: number;
  frames_loaded: number;
  in_store: number;
  evicted: number;
  path: string;
};

/** 把磁盘上落盘的 JSONL 尾部装载进内存缓冲：历史流量从此和实时抓包共用同一份
 *  存储与索引（可搜索、可 diff、可 AI 分析）。 */
export const packetLoadPersisted = (profileId: string, limit?: number) =>
  invoke<TailLoadResult>("packet_load_persisted", { profileId, limit: limit ?? null });

export const packetArchiveSave = (profileId: string, name: string) =>
  invoke<{ ok: boolean; records: number; frames: number }>("packet_archive_save", { profileId, name });

export const packetArchiveList = () =>
  invoke<{ count: number; archives: { name: string; size_bytes: number; modified: number | null }[] }>(
    "packet_archive_list",
  );

export const packetArchiveLoad = (profileId: string, name: string) =>
  invoke<{ ok: boolean }>("packet_archive_load", { profileId, name });

export const packetArchiveDelete = (name: string) =>
  invoke<{ ok: boolean; removed: boolean }>("packet_archive_delete", { name });

// ---- 两次抓包运行对比 ----

/** 一条接口在对比中的身份 + 表现。 */
export type ComparedEntry = {
  key: string;
  method: string;
  url: string;
  status: number | null;
  duration_ms: number | null;
  body_bytes: number;
  hits: number;
};

/** 一处差异。 */
export type CaptureDifference = {
  kind:
    | "added"
    | "removed"
    | "status_changed"
    | "latency_regressed"
    | "latency_improved"
    | "body_grown"
    | "body_shrunk";
  key: string;
  detail: string;
  from: number | null;
  to: number | null;
};

export type CaptureComparison = {
  baseline_name: string;
  current_name: string;
  baseline_count: number;
  current_count: number;
  differences: CaptureDifference[];
  identical: boolean;
  summary: {
    by_kind: Record<string, number>;
    total: number;
    /** 真回归的数量：接口增删 + 状态码变化。 */
    regressions: number;
  };
};

export const packetArchiveSnapshot = (name: string) =>
  invoke<{ name: string; entries: ComparedEntry[]; record_count: number }>(
    "packet_archive_snapshot",
    { name },
  );

export const packetCompareArchives = (baseline: string, current: string) =>
  invoke<CaptureComparison>("packet_compare_archives", { baseline, current });

// ---- 自动异常发现 ----

/** 一条异常发现。`kind` 决定图标/颜色，`detail` 已经是可读中文。 */
export type PacketFinding = {
  kind: "server_error" | "request_failed" | "new_domain" | "latency_regressed" | "request_spike" | string;
  detail: string;
  severity: "error" | "warn" | string;
  url?: string | null;
};

export type PacketFindingsResult = {
  count: number;
  findings: PacketFinding[];
  scanned: number;
  errors: number;
  warnings: number;
  /** 给了归档名才有值，说明这次做了相对判断。 */
  baseline?: string | null;
  note?: string;
};

/**
 * 扫当前抓包缓冲的异常（不判成败，只是雷达）。
 * 不给 `baseline` 只报绝对信号（5xx / 失败请求）；给了才比新域名与延迟劣化。
 */
export const packetFindings = (profileId: string, limit = 500, baseline?: string) =>
  invoke<PacketFindingsResult>("packet_findings", {
    profileId,
    limit,
    baseline: baseline ?? null,
  });

// ---- 保存视图 ----

/** 保存的搜索视图：把一组筛选条件存起来随时复用。 */
export type SavedView = {
  id: string;
  name: string;
  /** 与 PacketQuery 同构（部分字段）。 */
  query: PacketQuery;
  created_at: string;
};

export const packetViewsList = () =>
  invoke<{ count: number; views: SavedView[] }>("packet_views_list");

export const packetViewsSave = (name: string, query: PacketQuery) =>
  invoke<SavedView>("packet_views_save", { name, query });

export const packetViewsDelete = (id: string) =>
  invoke<{ ok: boolean; removed: boolean }>("packet_views_delete", { id });

/** Export captured packets as a HAR 1.2 document (pretty JSON string). */
export const packetExportHar = (profileId: string) =>
  invoke<string>("packet_export_har", { profileId });

/** Write a HAR 1.2 export to an absolute path; resolves to bytes written. */
export const packetExportHarToFile = (profileId: string, path: string) =>
  invoke<number>("packet_export_har_to_file", { profileId, path });

/** 导出格式：HAR（分享）/ JSONL（可回灌）/ CSV（对账）/ URLs（清单）。 */
export type PacketExportFormat = "har" | "jsonl" | "csv" | "urls";

/** 导出范围：全部已捕获 / 当前筛选 / 仅选中。 */
export type PacketExportScope = "all" | "filtered" | "selected";

export type PacketExportOptions = {
  /** 带请求体 / 响应体（关掉只剩元数据，文件小一两个数量级） */
  bodies?: boolean;
  /**
   * 导出前脱敏（默认开）。
   *
   * 关掉导出的就是明文凭据 —— Cookie / Bearer / 密钥类参数都在里面，只该用于
   * 对内留档。注意：采集期「敏感头脱敏」遮掉的值无论这里怎么选都回不来，
   * 原文从未进过缓冲区。
   */
  redact?: boolean;
  /** `urls` 格式去重 */
  dedupe?: boolean;
};

export type PacketExportResult = {
  ok: boolean;
  path: string;
  format: PacketExportFormat;
  scope: PacketExportScope;
  exported: number;
  bytes: number;
  in_store: number;
};

/** 多格式导出到用户选定的路径（Rust 侧流式写盘，不会把整个缓冲区读进内存）。 */
export const packetExport = (
  profileId: string,
  path: string,
  format: PacketExportFormat,
  scope: PacketExportScope,
  options: PacketExportOptions = {},
  query?: PacketQuery,
  ids?: string[],
) =>
  invoke<PacketExportResult>("packet_export", {
    profileId,
    path,
    format,
    scope,
    query: query ?? null,
    ids: ids ?? null,
    bodies: options.bodies ?? true,
    redact: options.redact ?? true,
    dedupe: options.dedupe ?? false,
  });

export type PacketExportEstimate = {
  ok: boolean;
  /** 实际会被导出的条数（「当前筛选」是缓冲区里全部命中的，不只是已加载的那页）。 */
  count: number;
  /** 按导出的序列化方式累计的字节数（解压后的正文，不是传输字节）。 */
  bytes: number;
  /** 同一口径、不带正文的字节数。 */
  bytes_no_bodies: number;
};

/** 导出前的体量预估：与导出同口径、同序列化，只累计字节数不落盘。 */
export const packetExportEstimate = (
  profileId: string,
  format: PacketExportFormat,
  scope: PacketExportScope,
  options: PacketExportOptions = {},
  query?: PacketQuery,
  ids?: string[],
) =>
  invoke<PacketExportEstimate>("packet_export_estimate", {
    profileId,
    format,
    scope,
    query: query ?? null,
    ids: ids ?? null,
    bodies: options.bodies ?? true,
    redact: options.redact ?? true,
    dedupe: options.dedupe ?? false,
  });

/** Cookie 出口格式：JSON jar / Netscape cookies.txt / 按域名的 Cookie 头。 */
export type PacketCookieFormat = "json" | "netscape" | "header";

export type PacketCookieExportResult = {
  ok: boolean;
  path: string;
  format: PacketCookieFormat;
  scope: PacketExportScope;
  /** 实际写出的 Cookie 条数。 */
  exported: number;
  bytes: number;
  /** 这批 Cookie 覆盖的域名数。 */
  domains: number;
  /** 抓到的站点里真正有 Cookie 的那些（给界面做「命中 3 / 7」提示）。 */
  hosts: string[];
  hosts_total: number;
};

/**
 * 按抓包范围导出 Cookie。
 *
 * 值的来源是**该环境的 Cookies 库**（解密后的全量快照），不是抓包记录里的
 * `Cookie` 头 —— 后者在采集期可能已被遮成 `********`，而且只有那一次请求发出去
 * 的那几个。抓包记录在这里只负责回答「要导哪些域名」。
 */
export const packetExportCookies = (
  profileId: string,
  path: string,
  format: PacketCookieFormat,
  scope: PacketExportScope,
  query?: PacketQuery,
  ids?: string[],
) =>
  invoke<PacketCookieExportResult>("packet_export_cookies", {
    profileId,
    path,
    format,
    scope,
    query: query ?? null,
    ids: ids ?? null,
  });

/** AI protocol analysis of one or more captured packets. Requires the
 *  "allow packet data to leave the machine" opt-in in settings. */
export const packetAnalyze = (profileId: string, packetIds: string[], question?: string) =>
  invoke<PacketAnalysisResult>("packet_analyze", {
    profileId,
    packetIds,
    question: question ?? null,
  });
