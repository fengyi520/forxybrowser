import type { ProfileForm, NoiseMode } from "./types";
import type { FingerprintEntry } from "../../fingerprint/model/types";
import {
  AUTO_TZ, AUTO_LANG, DEFAULT_BLOCKED_PORTS, WEBGL_NOISE_INTENSITY, CLIENT_RECTS_MAX_OFFSET,
  MOBILE_DEVICE_PRESETS, type MobileDevicePreset,
} from "../../../shared/constants";
import { deriveAcceptLanguage, deriveLanguagesArray } from "../../../shared/lib/utils";

/// Chrome quantises navigator.deviceMemory: the real RAM is rounded up to the
/// nearest power of two and hard-capped at 8 GiB, so the only values a genuine
/// browser can report are 0.25 / 0.5 / 1 / 2 / 4 / 8. Legacy profiles written by
/// older builds carry 16 / 32, which no real Chrome ever emits — snap them here
/// so the editor and the saved payload both show a stock value.
const DM_STEPS = [0.25, 0.5, 1, 2, 4, 8];
export const snapDeviceMemory = (v?: number | null): number => {
  if (!v || v <= 0) return 8;
  return DM_STEPS.find((s) => s >= v) ?? 8;
};

export const defaultForm = (): ProfileForm => ({
  id: "",
  name: "",
  notes: "",
  proxy_id: null,
  /// null = launch with whichever engine is the global default.
  engine_id: null,
  color: "",
  extensions: [],
  /// Follow the global Settings → Network environment by default.
  network: "global",
  network_proxy: null,
  /// "off" = load everything (default).
  save_data: "off",

  // Empty until snapped to gpusForOs[0] by useEffect.
  gpu_preset_id: "",
  user_agent:
    "Mozilla/5.0 (Macintosh; Intel Mac OS X 10_15_7) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/152.0.0.0 Safari/537.36",
  hardware_concurrency: 8,
  // Chrome caps navigator.deviceMemory at 8, so 8 is the only truthful value for
  // any machine with 8 GB or more. 16/32 are values the real browser never emits.
  device_memory: 8,
  // Empty = inherit donor; setGpu refreshes via enrich_picks_for_preset.
  platform_version: "",
  device_mode: "desktop",
  mobile_preset_id: "",
  max_touch_points: 0,

  timezone: AUTO_TZ,
  language: AUTO_LANG,

  webrtc: "auto",
  do_not_track: false,

  noise_canvas: "real",
  noise_webgl: "real",
  noise_audio: "real",
  noise_client_rects: "real",
  noise_sensors: "real",
  noise_fonts: "real",
  blocked_ports: DEFAULT_BLOCKED_PORTS.slice(),

  geo_mode: "auto",
  geo_lat: 52.2297,
  geo_lng: 21.0122,
  geo_accuracy: 50,

  media_audio_in: 1,
  media_audio_out: 1,
  media_video_in: 1,
});

export function fromStored(stored: any): ProfileForm {
  const f = defaultForm();
  if (!stored) return f;
  f.id = stored?._meta?.id ?? "";
  f.proxy_id = stored?._meta?.proxy_id ?? null;
  f.engine_id = stored?._meta?.engine_id ?? null;
  f.name = stored?.name ?? "";
  f.notes = stored?.notes ?? "";
  f.color = stored?._meta?.color ?? "";
  f.extensions = Array.isArray(stored?._meta?.extensions) ? stored._meta.extensions : [];
  const net = stored?._meta?.network;
  f.network = net === "direct" || net === "system" || net === "custom" ? net : "global";
  const np = stored?._meta?.network_proxy;
  f.network_proxy = np && typeof np?.host === "string" ? np : null;
  const sd = stored?._meta?.save_data;
  f.save_data = sd === "images" || sd === "images_video" || sd === "images_video_font" ? sd : "off";
  // Empty for legacy profiles; snapped by useEffect.
  f.gpu_preset_id = stored?._meta?.gpu_preset_id ?? "";
  f.user_agent = stored?.navigator?.user_agent ?? f.user_agent;
  f.hardware_concurrency = stored?.navigator?.hardware_concurrency ?? 8;
  f.device_memory = snapDeviceMemory(stored?.navigator?.device_memory);
  f.platform_version = stored?.navigator?.platform_version ?? "";
  // Mobile is authoritative on disk via _meta.device_mode or client_hints.mobile.
  const chMobile = stored?.client_hints?.mobile === true;
  const metaDeviceMode = stored?._meta?.device_mode;
  f.device_mode = metaDeviceMode === "mobile" || chMobile ? "mobile" : "desktop";
  f.mobile_preset_id = stored?._meta?.mobile_preset_id ?? "";
  f.max_touch_points = typeof stored?.navigator?.max_touch_points === "number"
    ? stored.navigator.max_touch_points
    : 0;
  f.timezone = stored?.timezone ?? AUTO_TZ;
  f.language = stored?.navigator?.language ?? AUTO_LANG;
  f.webrtc = (stored?.webrtc === "replace" ? "tcp_only" : stored?.webrtc) ?? "auto";
  f.do_not_track = !!stored?.navigator?.do_not_track;

  const noise = stored?.noise ?? {};
  const noiseMode = (n: any): NoiseMode => (n?.enabled ? "auto" : "real");
  f.noise_canvas = noiseMode(noise.canvas);
  f.noise_webgl = noiseMode(noise.webgl);
  f.noise_audio = noiseMode(noise.audio);
  f.noise_client_rects = noiseMode(noise.client_rects);
  f.noise_sensors = noiseMode(noise.sensors);
  // Fonts default OFF (real); mirrors C++ default.
  f.noise_fonts = noiseMode(noise.fonts);
  f.blocked_ports = Array.isArray(stored?.blocked_ports)
    ? stored.blocked_ports.filter((n: any) => typeof n === "number")
    : DEFAULT_BLOCKED_PORTS.slice();

  const geo = stored?.geolocation ?? {};
  f.geo_mode = geo.mode === "manual" ? "manual" : "auto";
  f.geo_lat = typeof geo.latitude === "number" ? geo.latitude : f.geo_lat;
  f.geo_lng = typeof geo.longitude === "number" ? geo.longitude : f.geo_lng;
  f.geo_accuracy = typeof geo.accuracy === "number" ? geo.accuracy : f.geo_accuracy;

  const md = stored?.media_devices ?? {};
  f.media_audio_in = md.audio_input_count ?? 1;
  f.media_audio_out = md.audio_output_count ?? 1;
  f.media_video_in = md.video_input_count ?? 1;

  return f;
}

/// Pick the mobile preset for a mobile form: the chosen id, else the first
/// preset matching the UA's OS (iOS UA → iPhone, else Android), else presets[0].
function mobilePresetFor(f: ProfileForm): MobileDevicePreset {
  const byId = MOBILE_DEVICE_PRESETS.find((p) => p.id === f.mobile_preset_id);
  if (byId) return byId;
  const ua = f.user_agent.toLowerCase();
  const byUa = MOBILE_DEVICE_PRESETS.find((p) =>
    p.os === "iOS"
      ? ua.includes("iphone") || ua.includes("ipad")
      : !ua.includes("iphone") && !ua.includes("ipad"),
  );
  return byUa ?? MOBILE_DEVICE_PRESETS[0];
}

/// Build on-disk FingerprintConfig from library payload + user-edited fields.
export function toStored(f: ProfileForm, lib: FingerprintEntry | null): any {
  const base: any = lib && lib.payload ? JSON.parse(JSON.stringify(lib.payload)) : {};
  const mobilePreset = f.device_mode === "mobile" ? mobilePresetFor(f) : null;
  const platformVersion = f.platform_version || mobilePreset?.platform_version || "";

  base._meta = {
    id: f.id,
    proxy_id: f.proxy_id,
    engine_id: f.engine_id,
    last_launched_at: null,
    gpu_preset_id: f.gpu_preset_id,
    // Mobile remembers how it was built so reopening keeps the select in sync.
    ...(mobilePreset
      ? { device_mode: "mobile" as const, mobile_preset_id: f.mobile_preset_id || mobilePreset.id }
      : {}),
    // Absent, not empty: that is what "derive it" means on disk.
    ...(f.color ? { color: f.color } : {}),
    extensions: f.extensions,
    // Absent = follow the global Settings → Network environment.
    ...(f.network !== "global" ? { network: f.network } : {}),
    ...(f.network_proxy ? { network_proxy: f.network_proxy } : {}),
    // Absent = off (load everything).
    ...(f.save_data !== "off" ? { save_data: f.save_data } : {}),
  };
  base.name = f.name || "untitled";
  base.notes = f.notes;
  // "auto" sentinel: resolver replaces at launch; persists across edits.
  base.timezone = f.timezone;
  base.icu_locale = f.language === AUTO_LANG ? null : f.language;
  base.webrtc = f.webrtc;

  base.navigator = {
    ...(base.navigator || {}),
    // Mobile writes the phone platform + platformValue; desktop keeps the donor.
    ...(mobilePreset
      ? { platform: mobilePreset.platform, platform_value: mobilePreset.platform_value }
      : {}),
    language: f.language,
    accept_language: f.language === AUTO_LANG ? null : deriveAcceptLanguage(f.language),
    languages: f.language === AUTO_LANG ? null : deriveLanguagesArray(f.language),
    user_agent: f.user_agent,
    hardware_concurrency: f.hardware_concurrency,
    device_memory: f.device_memory,
    // Empty → inherit donor; set → write to both navigator + client_hints.
    ...(platformVersion ? { platform_version: platformVersion } : {}),
    // Mobile phones always expose touch; desktop keeps the donor's value.
    ...(mobilePreset
      ? { max_touch_points: f.max_touch_points > 0 ? f.max_touch_points : mobilePreset.max_touch_points }
      : {}),
    do_not_track: f.do_not_track ? "1" : null,
  };
  if (platformVersion) {
    base.client_hints = {
      ...(base.client_hints || {}),
      platform_version: platformVersion,
    };
  }
  // Phone viewport + touch: overwrite the desktop donor's screen/window with
  // the device's real proportions and mark Client Hints mobile.
  if (mobilePreset) {
    base.client_hints = { ...(base.client_hints || {}), mobile: true };
    base.screen = { ...mobilePreset.screen };
    base.window = { ...mobilePreset.window };
  }

  base.media_devices = {
    audio_input_count: f.media_audio_in,
    audio_output_count: f.media_audio_out,
    video_input_count: f.media_video_in,
  };

  base.geolocation =
    f.geo_mode === "manual"
      ? { mode: "manual", latitude: f.geo_lat, longitude: f.geo_lng, accuracy: f.geo_accuracy }
      : { mode: "auto" };

  // seed: 0 is the "derive automatically" sentinel — the launcher fills each
  // vector with a stable per-profile seed once the real profile id exists
  // (see fill_noise_seeds in profile.rs).  Computing seeds here is impossible
  // for new profiles (no id yet) and previously collapsed every new profile
  // onto one shared seed, giving them all an identical fingerprint.
  base.noise = {
    canvas:       { enabled: f.noise_canvas === "auto",       seed: 0 },
    webgl:        { enabled: f.noise_webgl === "auto",        seed: 0, intensity: f.noise_webgl === "auto" ? WEBGL_NOISE_INTENSITY : 0 },
    audio:        { enabled: f.noise_audio === "auto",        seed: 0 },
    client_rects: { enabled: f.noise_client_rects === "auto", seed: 0, max_offset: f.noise_client_rects === "auto" ? CLIENT_RECTS_MAX_OFFSET : 0 },
    sensors:      { enabled: f.noise_sensors === "auto",      seed: 0 },
    fonts:        { enabled: f.noise_fonts === "auto",        seed: 0 },
  };
  base.blocked_ports = [...f.blocked_ports].sort((a, b) => a - b);

  return base;
}
