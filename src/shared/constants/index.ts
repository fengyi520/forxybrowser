/// "auto" sentinel; the Rust launch resolver replaces with concrete TZ.
export const AUTO_TZ = "auto";
export const AUTO_LANG = "auto";

export const TIMEZONES = [
  AUTO_TZ,
  "America/Chicago", "America/Denver", "America/Los_Angeles", "America/New_York",
  "America/Sao_Paulo", "America/Toronto",
  "Asia/Bangkok", "Asia/Dubai", "Asia/Hong_Kong", "Asia/Jakarta", "Asia/Kolkata",
  "Asia/Seoul", "Asia/Shanghai", "Asia/Singapore", "Asia/Tokyo",
  "Australia/Sydney",
  "Europe/Amsterdam", "Europe/Athens", "Europe/Berlin", "Europe/Bucharest",
  "Europe/Helsinki", "Europe/Istanbul", "Europe/Kyiv", "Europe/Lisbon",
  "Europe/London", "Europe/Madrid", "Europe/Moscow", "Europe/Paris",
  "Europe/Prague", "Europe/Rome", "Europe/Stockholm", "Europe/Warsaw",
  "Europe/Vienna", "Europe/Zurich",
  "Pacific/Auckland", "UTC",
];

export const LOCALES: { code: string; label: string }[] = [
  { code: AUTO_LANG, label: "Auto (from proxy geo)" },
  { code: "en-US", label: "English (US)" },
  { code: "en-GB", label: "English (UK)" },
  { code: "en-CA", label: "English (Canada)" },
  { code: "en-AU", label: "English (Australia)" },
  { code: "de-DE", label: "Deutsch (Deutschland)" },
  { code: "es-ES", label: "Español (España)" },
  { code: "es-MX", label: "Español (México)" },
  { code: "fr-FR", label: "Français (France)" },
  { code: "it-IT", label: "Italiano" },
  { code: "nl-NL", label: "Nederlands" },
  { code: "pl-PL", label: "Polski" },
  { code: "pt-BR", label: "Português (Brasil)" },
  { code: "pt-PT", label: "Português (Portugal)" },
  { code: "ro-RO", label: "Română" },
  { code: "ru-RU", label: "Русский" },
  { code: "uk-UA", label: "Українська" },
  { code: "tr-TR", label: "Türkçe" },
  { code: "el-GR", label: "Ελληνικά" },
  { code: "cs-CZ", label: "Čeština" },
  { code: "sv-SE", label: "Svenska" },
  { code: "fi-FI", label: "Suomi" },
  { code: "no-NO", label: "Norsk" },
  { code: "da-DK", label: "Dansk" },
  { code: "hu-HU", label: "Magyar" },
  { code: "zh-CN", label: "中文 (简体)" },
  { code: "zh-TW", label: "中文 (繁體)" },
  { code: "ja-JP", label: "日本語" },
  { code: "ko-KR", label: "한국어" },
  { code: "ar-SA", label: "العربية" },
  { code: "he-IL", label: "עברית" },
  { code: "id-ID", label: "Bahasa Indonesia" },
  { code: "vi-VN", label: "Tiếng Việt" },
  { code: "th-TH", label: "ไทย" },
  { code: "hi-IN", label: "हिन्दी" },
];

// Constrained options: stay within values Chrome actually reports.
export const MEMORY_OPTIONS = [4, 8, 16, 32];
export const CPU_OPTIONS = [2, 4, 6, 8, 10, 12, 14, 16, 20, 24];
export const MEDIA_COUNT_OPTIONS = [0, 1, 2, 3];

/// Common remote-control/proxy ports to block from outgoing browser connects.
export const DEFAULT_BLOCKED_PORTS = [
  3389, // RDP
  5900, // VNC
  5901, // VNC
  5800, // VNC HTTP
  7070, // RealVNC / RealAudio
  6568, // AnyDesk
  5938, // TeamViewer
  1080, // SOCKS
  8080, // HTTP proxy
  3128, // Squid
  3030, // misc
];

// "Maximally soft" anti-fingerprint defaults: the smallest perturbation that
// still shifts the fingerprint hash without visibly degrading rendering.
// max_offset can't drop below 1 (0 = off), so client_rects is already at its
// gentlest floor.
export const WEBGL_NOISE_INTENSITY = 0.0005;
export const CLIENT_RECTS_MAX_OFFSET = 1;

export const OS_OPTIONS: { id: string; label: string }[] = [
  { id: "macOS",   label: "macOS"   },
  { id: "Windows", label: "Windows" },
  { id: "Linux",   label: "Linux"   },
];

export type MobileDevicePreset = {
  id: string;
  label: string;
  os: "iOS" | "Android";
  /// navigator.platform in library vocabulary (mirrors macOS/Windows/Linux).
  platform: string;
  /// navigator.platformValue ("iPhone", "Linux armv81").
  platform_value: string;
  ua: string;
  platform_version: string;
  hardware_concurrency: number;
  device_memory: number;
  max_touch_points: number;
  screen: { width: number; height: number; avail_width: number; avail_height: number; device_pixel_ratio: number };
  window: { outer_width: number; outer_height: number; inner_width: number; inner_height: number };
};

/// Curated phone emulation presets for the profile editor's Device mode.
/// Selecting one overwrites navigator + client_hints + screen + window so the
/// saved fingerprint reads like a real phone (WebGL/audio come from the
/// underlying desktop donor until real mobile presets are added to the library).
export const MOBILE_DEVICE_PRESETS: MobileDevicePreset[] = [
  {
    id: "iphone-14",
    label: "iPhone 14 · iOS 17",
    os: "iOS",
    platform: "iOS",
    platform_value: "iPhone",
    ua: "Mozilla/5.0 (iPhone; CPU iPhone OS 17_0 like Mac OS X) AppleWebKit/605.1.15 (KHTML, like Gecko) Version/17.0 Mobile/15E148 Safari/604.1",
    platform_version: "17.0.0",
    hardware_concurrency: 6,
    device_memory: 4,
    max_touch_points: 5,
    screen: { width: 390, height: 844, avail_width: 390, avail_height: 844, device_pixel_ratio: 3 },
    window: { outer_width: 390, outer_height: 844, inner_width: 390, inner_height: 664 },
  },
  {
    id: "iphone-15-pro",
    label: "iPhone 15 Pro · iOS 17",
    os: "iOS",
    platform: "iOS",
    platform_value: "iPhone",
    ua: "Mozilla/5.0 (iPhone; CPU iPhone OS 17_5 like Mac OS X) AppleWebKit/605.1.15 (KHTML, like Gecko) Version/17.5 Mobile/15E148 Safari/604.1",
    platform_version: "17.5.0",
    hardware_concurrency: 6,
    device_memory: 8,
    max_touch_points: 5,
    screen: { width: 393, height: 852, avail_width: 393, avail_height: 852, device_pixel_ratio: 3 },
    window: { outer_width: 393, outer_height: 852, inner_width: 393, inner_height: 664 },
  },
  {
    id: "pixel-8",
    label: "Google Pixel 8 · Android 14",
    os: "Android",
    platform: "Android",
    platform_value: "Linux armv81",
    ua: "Mozilla/5.0 (Linux; Android 14; Pixel 8) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/152.0.0.0 Mobile Safari/537.36",
    platform_version: "14.0.0",
    hardware_concurrency: 8,
    device_memory: 8,
    max_touch_points: 5,
    screen: { width: 412, height: 915, avail_width: 412, avail_height: 915, device_pixel_ratio: 2.625 },
    window: { outer_width: 412, outer_height: 915, inner_width: 412, inner_height: 800 },
  },
  {
    id: "galaxy-s24",
    label: "Samsung Galaxy S24 · Android 14",
    os: "Android",
    platform: "Android",
    platform_value: "Linux armv81",
    ua: "Mozilla/5.0 (Linux; Android 14; SM-S921B) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/152.0.0.0 Mobile Safari/537.36",
    platform_version: "14.0.0",
    hardware_concurrency: 8,
    device_memory: 8,
    max_touch_points: 5,
    screen: { width: 360, height: 780, avail_width: 360, avail_height: 780, device_pixel_ratio: 3 },
    window: { outer_width: 360, outer_height: 780, inner_width: 360, inner_height: 664 },
  },
];
