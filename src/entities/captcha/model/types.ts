/** Captcha pipeline (验证码闭环 · 打码平台) shapes, mirrored from Rust captcha.rs. */

export type CaptchaKind = "text" | "recaptchav2" | "recaptchav3" | "hcaptcha" | "turnstile" | "slider" | "click";

export type CaptchaTask = {
  /** CaptchaKind string ("text" | "recaptchav2" | ...). Empty/unknown -> error. */
  kind: string;
  /** Base64 image for Text/Click kinds. */
  image?: string | null;
  site_key?: string | null;
  page_url?: string | null;
  /** Extra human instructions for the solver. */
  text_instructions?: string | null;
  min_score?: number | null;
};

export type CaptchaResult = {
  value: string;
  source: string;
  kind: string;
  took_ms: number;
  confirmed: boolean;
  record_id: string;
};

export type CaptchaProviderInfo = {
  id: string;
  display: string;
  kinds: string[];
  needs_key: boolean;
  key_masked: string;
};

export type CaptchaPrefsView = {
  default_provider: string;
  require_confirm: boolean;
  pipeline_order: string[];
  timeout_secs: number;
  /** provider id -> masked key ("masked:abc***xyz"); "" when unset. */
  keys: Record<string, string>;
};

export type CaptchaPrefsInput = {
  default_provider?: string | null;
  require_confirm?: boolean | null;
  pipeline_order?: string[] | null;
  timeout_secs?: number | null;
  /** Keys with non-empty values overwrite; "masked:" values are ignored. */
  keys?: Record<string, string> | null;
};
