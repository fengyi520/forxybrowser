import { invoke } from "@tauri-apps/api/core";
import type {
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

export type BreakpointConfig = { enabled: boolean; url?: string; method?: string };

export type BreakpointHold = {
  key: string;
  request_id: string;
  session: string;
  url: string;
  method: string;
  resource_type?: string | null;
  headers: Record<string, string>;
  post_data?: string | null;
  held_at: string;
};

export const breakpointGet = (profileId: string) =>
  invoke<{ profile_id: string; breakpoint: BreakpointConfig | null; count: number; holds: BreakpointHold[] }>(
    "breakpoint_get",
    { profileId },
  );

export const breakpointSet = (profileId: string, config: BreakpointConfig) =>
  invoke<{ ok: boolean; holds: number }>("breakpoint_set", { profileId, config });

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

/** Export captured packets as a HAR 1.2 document (pretty JSON string). */
export const packetExportHar = (profileId: string) =>
  invoke<string>("packet_export_har", { profileId });

/** Write a HAR 1.2 export to an absolute path; resolves to bytes written. */
export const packetExportHarToFile = (profileId: string, path: string) =>
  invoke<number>("packet_export_har_to_file", { profileId, path });

/** AI protocol analysis of one or more captured packets. Requires the
 *  "allow packet data to leave the machine" opt-in in settings. */
export const packetAnalyze = (profileId: string, packetIds: string[], question?: string) =>
  invoke<PacketAnalysisResult>("packet_analyze", {
    profileId,
    packetIds,
    question: question ?? null,
  });
