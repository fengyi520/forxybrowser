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
  /** CDP targetId of the window/tab this request came from (multi-window capture). */
  target_id: string | null;
  /** Page title snapshot at attach time (window/tab distinguisher). */
  target_title: string | null;
  has_body: boolean;
  body_bytes: number;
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
};

export type PacketListResult = {
  profile_id: string;
  count: number;
  packets: PacketSummary[];
};

/** Partial config patch accepted by packet_configure / capture endpoint. */
export type PacketCapturePatch = Partial<PacketCaptureConfig>;
