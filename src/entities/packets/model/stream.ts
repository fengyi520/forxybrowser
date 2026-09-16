import { apiInfo } from "../../settings/model/api";
import type { PacketSummary } from "./types";

export type PacketStreamStatus = "connecting" | "live" | "off";

export type PacketStreamOptions = {
  profileId: string;
  onPacket: (p: PacketSummary) => void;
  onLag?: (dropped: number) => void;
  onStatus?: (s: PacketStreamStatus) => void;
  onError?: (message: string) => void;
};

export type PacketStreamHandle = {
  close: () => void;
};

/// How many packets the console keeps in memory when streaming without a
/// buffer cap on the backend side.
export const STREAM_KEEP = 5000;

function wsUrl(baseUrl: string): string {
  return baseUrl.replace(/^http/, "ws").replace(/\/+$/, "");
}

/// Live capture feed over the local REST websocket (`GET /ws/packets`).
///
/// Reconnects with exponential backoff (1s → 15s) as long as nobody called
/// `close()`, so a launcher restart or a dropped socket heals on its own.
/// Polling stays available as a fallback: the console only disables its
/// interval while this connection reports `live`.
export async function connectPacketStream(opts: PacketStreamOptions): Promise<PacketStreamHandle> {
  const info = await apiInfo();
  if (!info.enabled) {
    throw new Error("本地 API 未启用，实时流不可用（设置 → API 中开启）");
  }
  const url = `${wsUrl(info.base_url)}/ws/packets?profile_id=${encodeURIComponent(
    opts.profileId,
  )}&token=${encodeURIComponent(info.token)}`;

  let closed = false;
  let socket: WebSocket | null = null;
  let retry = 0;
  let timer: number | null = null;

  const open = () => {
    if (closed) return;
    opts.onStatus?.("connecting");
    const ws = new WebSocket(url);
    socket = ws;
    ws.onopen = () => {
      retry = 0;
      opts.onStatus?.("live");
    };
    ws.onmessage = (ev) => {
      try {
        const msg = JSON.parse(String(ev.data)) as
          | { type: "hello" }
          | { type: "packet"; packet: PacketSummary }
          | { type: "lag"; dropped: number };
        if (msg.type === "packet") opts.onPacket(msg.packet);
        else if (msg.type === "lag") opts.onLag?.(msg.dropped);
      } catch {
        // A malformed frame is not worth tearing the stream down for.
      }
    };
    ws.onerror = () => opts.onError?.("实时流连接失败");
    ws.onclose = () => {
      opts.onStatus?.("off");
      if (closed) return;
      retry = Math.min(retry + 1, 4);
      const delay = Math.min(1000 * 2 ** (retry - 1), 15_000);
      timer = window.setTimeout(open, delay);
    };
  };

  open();

  return {
    close() {
      closed = true;
      if (timer != null) window.clearTimeout(timer);
      socket?.close();
      opts.onStatus?.("off");
    },
  };
}
