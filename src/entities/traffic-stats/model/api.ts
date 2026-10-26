import { invoke } from "@tauri-apps/api/core";
import type { TrafficStatsSnapshot, TrafficStatsStartAllResult } from "./types";

export const trafficStatsTargets = () => invoke<string[]>("traffic_stats_targets");
export const trafficStatsStatus = (profileId: string) =>
  invoke<TrafficStatsSnapshot>("traffic_stats_status", { profileId });
export const trafficStatsStart = (profileId: string) =>
  invoke<TrafficStatsSnapshot>("traffic_stats_start", { profileId });
export const trafficStatsStop = (profileId: string) =>
  invoke<TrafficStatsSnapshot>("traffic_stats_stop", { profileId });
export const trafficStatsStartAll = () =>
  invoke<TrafficStatsStartAllResult>("traffic_stats_start_all");
export const trafficStatsStopAll = () =>
  invoke<{ auto_capture_all: boolean; stopped: string[] }>("traffic_stats_stop_all");
export const trafficStatsClear = (profileId: string) =>
  invoke<TrafficStatsSnapshot>("traffic_stats_clear", { profileId });

