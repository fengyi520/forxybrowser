import { invoke } from "@tauri-apps/api/core";
import type { CaptchaPrefsInput, CaptchaPrefsView, CaptchaProviderInfo, CaptchaResult, CaptchaTask } from "./types";

/** Solve through the configured pipeline (settings → 打码平台). */
export const captchaSolve = (task: CaptchaTask) => invoke<CaptchaResult>("captcha_solve", { task });
/** Test one provider with an explicit key (settings "Test" button). */
export const captchaTest = (providerId: string, task: CaptchaTask) =>
  invoke<CaptchaResult>("captcha_test", { providerId, task });
/** Provider catalog incl. masked keys for form echo. */
export const captchaProviders = () => invoke<CaptchaProviderInfo[]>("captcha_providers");
export const captchaPrefsGet = () => invoke<CaptchaPrefsView>("captcha_prefs_get");
export const captchaPrefsSet = (input: CaptchaPrefsInput) =>
  invoke<CaptchaPrefsView>("captcha_prefs_set", { input });
