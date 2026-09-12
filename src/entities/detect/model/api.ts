import { invoke } from "@tauri-apps/api/core";

/// Raw snapshot of what the running browser would expose to a site.
export type FingerprintCheck = {
  userAgent: string | null;
  platform: string | null;
  language: string | null;
  languages: string[];
  timezone: string | null;
  timezoneOffset: number;
  hardwareConcurrency: number | null;
  deviceMemory: number | null;
  maxTouchPoints: number;
  doNotTrack: string | null;
  cookieEnabled: boolean | null;
  webdriver: boolean | null;
  plugins: string[];
  mimeTypeCount: number;
  screen: {
    width: number; height: number; colorDepth: number; pixelDepth: number;
    availWidth: number; availHeight: number;
  };
  window: {
    innerWidth: number; innerHeight: number;
    outerWidth: number; outerHeight: number;
    devicePixelRatio: number;
  };
  canvas: string;
  webgl: {
    vendor: string | null; renderer: string | null;
    version: string | null; shadingLanguageVersion: string | null;
  } | null;
  audio: string;
  fonts: string[];
  storage: {
    localStorage: boolean; sessionStorage: boolean;
    indexedDB: boolean; openDatabase: boolean;
  };
  // ---- Deep fingerprint (secure-context visible only) ----
  context?: {
    url: string;
    origin: string;
    secure: boolean;
  } | null;
  uaClientHints?: {
    brands?: { brand: string; version: string }[] | null;
    mobile?: boolean | null;
    platform?: string | null;
  } | null;
  uaClientHintsHigh?: {
    architecture?: string | null;
    bitness?: string | null;
    model?: string | null;
    platformVersion?: string | null;
    fullVersionList?: { brand: string; version: string }[] | null;
    error?: string;
  } | null;
  chromeObj?: boolean | null;
  pdfViewer?: boolean | null;
  webgpu?: {
    present: boolean;
    adapter?: {
      vendor?: string | null;
      architecture?: string | null;
      device?: string | null;
      description?: string | null;
      featureLevel?: string | null;
      vendorID?: number | null;
      deviceID?: number | null;
    } | null;
    info?: {
      vendor?: string | null;
      architecture?: string | null;
      device?: string | null;
      description?: string | null;
    } | null;
    error?: string;
  } | null;
  deviceApis?: {
    usb?: boolean;
    bluetooth?: boolean;
    hid?: boolean;
    serial?: boolean;
    xr?: boolean;
    keyboard?: boolean;
    gamepad?: boolean;
  } | null;
  bluetoothAvailability?: boolean | null;
  battery?: {
    charging?: boolean;
    level?: number;
    error?: string;
  } | null;
  mediaDevices?: {
    count?: number;
    kinds?: string[];
    error?: string;
  } | null;
  connection?: {
    effectiveType?: string | null;
    rtt?: number | null;
    downlink?: number | null;
    saveData?: boolean | null;
  } | null;
  webrtc?: {
    supported?: boolean;
    candidates?: string[];
    parsed?: Array<{
      raw?: string;
      type?: string;
      protocol?: string;
      address?: string;
      port?: number;
    }>;
    /** Public srflx/prflx IPs exposed in ICE candidates (host-IP leak surface). */
    publicIps?: string[];
    timeout?: boolean;
    error?: string;
  } | null;  [k: string]: unknown;
};

/** Live fingerprint check — the profile must be running (CDP attached). */
export const fingerprintDetect = (profileId: string) =>
  invoke<FingerprintCheck>("fingerprint_detect", { profileId });

/** One coherence finding; severity is "error" | "warning" | "info". */
export type CoherenceIssue = {
  field: string;
  severity: string;
  message: string;
  expected?: string | null;
  actual?: string | null;
};

/** Result of the fingerprint consistency check (static + live when running). */
export type CoherenceReport = {
  /** 100 = clean; errors cost 20, warnings 6, infos 1. */
  score: number;
  /** Whether a live comparison against the running browser ran. */
  live_checked: boolean;
  issues: CoherenceIssue[];
};

/** Fingerprint coherence — static self-consistency plus live leak check. */
export const fingerprintCoherence = (profileId: string) =>
  invoke<CoherenceReport>("fingerprint_coherence", { profileId });
