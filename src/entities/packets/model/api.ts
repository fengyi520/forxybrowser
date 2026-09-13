import { invoke } from "@tauri-apps/api/core";
import type {
  PacketCapturePatch,
  PacketCaptureStatus,
  PacketListResult,
  PacketRecord,
} from "./types";

export const packetStatus = (profileId: string) =>
  invoke<PacketCaptureStatus>("packet_status", { profileId });

export const packetConfigure = (profileId: string, patch: PacketCapturePatch) =>
  invoke<PacketCaptureStatus>("packet_configure", { profileId, patch });

export const packetList = (
  profileId: string,
  opts: { limit?: number; url?: string; status?: string; method?: string; kind?: string } = {},
) =>
  invoke<PacketListResult>("packet_list", {
    profileId,
    limit: opts.limit,
    url: opts.url ?? "",
    status: opts.status ?? "",
    method: opts.method ?? "",
    kind: opts.kind ?? "",
  });

export const packetGet = (profileId: string, id: string) =>
  invoke<PacketRecord>("packet_get", { profileId, id });

export const packetClear = (profileId: string) =>
  invoke<{ ok: boolean; profile_id: string; removed: number }>("packet_clear", { profileId });

/** Export captured packets as a HAR 1.2 document (pretty JSON string). */
export const packetExportHar = (profileId: string) =>
  invoke<string>("packet_export_har", { profileId });

/** Write a HAR 1.2 export to an absolute path; resolves to bytes written. */
export const packetExportHarToFile = (profileId: string, path: string) =>
  invoke<number>("packet_export_har_to_file", { profileId, path });
