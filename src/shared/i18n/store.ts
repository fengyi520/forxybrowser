import { create } from "zustand";
import { settingsGet, settingsSave } from "../../entities/settings";

export type Lang = "en" | "zh";

const CACHE_KEY = "forxybrowser.lang";

/// The language this UI last rendered, read before the first frame. The
/// stored setting only arrives after an IPC round-trip, and rendering a
/// default in between made every launch start in one language and then swap
/// to the other. Nothing cached yet (a first run) is Chinese.
function cachedLang(): Lang {
  try {
    return localStorage.getItem(CACHE_KEY) === "en" ? "en" : "zh";
  } catch {
    return "zh";
  }
}

function rememberLang(lang: Lang): void {
  try {
    localStorage.setItem(CACHE_KEY, lang);
  } catch {
    // Private mode / quota: the next launch starts on the default instead.
  }
}

type LangState = {
  lang: Lang;
  setLang: (lang: Lang, persist?: boolean) => void;
};

/// UI language store. Chinese unless the user picked English. `setLang`
/// persists through `settings_save` (read-modify-write on disk so every
/// other key survives the round-trip).
export const useLang = create<LangState>((set) => ({
  lang: cachedLang(),
  setLang: (lang, persist = true) => {
    set({ lang });
    document.documentElement.lang = lang === "zh" ? "zh-CN" : "en";
    rememberLang(lang);
    if (persist) {
      settingsGet()
        .then((s) => settingsSave({ ...s, language: lang }).catch(() => {}))
        .catch(() => {});
    }
  },
}));

/// Seed the language from settings once at app start (no write-back).
export async function initLang(): Promise<void> {
  try {
    const s = await settingsGet();
    // Only an explicit "en" is English; a missing or unknown value is the
    // Chinese default.
    useLang.getState().setLang(s.language === "en" ? "en" : "zh", false);
  } catch {
    // keep the current language
  }
}
