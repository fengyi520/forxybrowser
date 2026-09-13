export type NoiseMode = "real" | "auto";
export type WebRtcMode = "auto" | "tcp_only" | "block";
export type GeoMode = "auto" | "manual";

/** Profile-level network environment pick. "global" = follow Settings. */
export type ProfileNetworkMode = "global" | "direct" | "system" | "custom";

/** Data-saver (省流) mode: blocks heavy resource downloads at the network layer. */
export type SaveDataMode = "off" | "images" | "images_video" | "images_video_font";

/// Custom upstream endpoint shape (mirrors the Rust UpstreamProxy JSON).
export type ProfileUpstreamProxy = {
  kind: string;
  host: string;
  port: number;
  username: string;
  password: string;
};

export type ProfileMeta = {
  id: string;
  name: string;
  notes: string;
  proxy_id: string | null;
  last_launched_at: string | null;
  created_at: string | null;
  pinned: boolean;
  folder: string;
  /// Cumulative engine uptime in ms across every launch.  Increased when
  /// the engine exits — for the currently-running session add `running[id]`
  /// (Date.now() - sessionStartTs) on top.
  total_runtime_ms: number;
  /// Icon accent, "#rrggbb"; null = derived from the name, as the browser does.
  color: string | null;
  /// Extension ids from the library, loaded at launch.
  extensions: string[];
  /// Short quick-start code; lets automation start a profile without its id.
  quick_code: string | null;
  /// Profile-level network environment: "direct" | "system" | "custom";
  /// null/absent = follow the global Settings -> Network environment.
  network: "direct" | "system" | "custom" | null;
  /// Custom upstream endpoint, used when `network === "custom"`.
  network_proxy: ProfileUpstreamProxy | null;
  /// Data-saver (省流) mode: "off" | "images" | "images_video" |
  /// "images_video_font"; null/absent = off.
  save_data: SaveDataMode | null;
};

export type ProfileForm = {
  id: string;
  name: string;
  notes: string;
  proxy_id: string | null;
  /// Pinned engine id from the Engines page; null = follow the global default.
  engine_id: string | null;
  /// "" = derive from the name, which is what the browser does on its own.
  color: string;
  /// Extension ids from the library.
  extensions: string[];
  /// Profile-level network environment. "global" = follow Settings (default).
  network: ProfileNetworkMode;
  /// Custom upstream endpoint, used when `network === "custom"`.
  network_proxy: ProfileUpstreamProxy | null;
  /// "off" = load everything (default).
  save_data: SaveDataMode;

  gpu_preset_id: string;
  user_agent: string;
  hardware_concurrency: number;
  device_memory: number;
  /// Sec-CH-UA-Platform-Version override; empty = use donor preset's value.
  platform_version: string;
  /// "mobile" applies a phone UA / viewport / touch / client-hints preset.
  /// "desktop" is the ordinary fingerprint-library flow.
  device_mode: "desktop" | "mobile";
  /// Chosen MOBILE_DEVICE_PRESETS id; "" = custom/legacy mobile profile.
  mobile_preset_id: string;
  /// navigator.maxTouchPoints; 0 = desktop (no touch).
  max_touch_points: number;

  timezone: string;
  language: string;

  webrtc: WebRtcMode;
  do_not_track: boolean;

  noise_canvas: NoiseMode;
  noise_webgl: NoiseMode;
  noise_audio: NoiseMode;
  noise_client_rects: NoiseMode;
  noise_sensors: NoiseMode;
  /// Fonts: "real" passes host fonts through; "auto" hides a ~3% per-profile subset.
  noise_fonts: NoiseMode;
  /// TCP ports the browser refuses to connect to (RDP/VNC/TeamViewer/Squid).
  blocked_ports: number[];

  geo_mode: GeoMode;
  geo_lat: number;
  geo_lng: number;
  geo_accuracy: number;

  media_audio_in: number;
  media_audio_out: number;
  media_video_in: number;
};
