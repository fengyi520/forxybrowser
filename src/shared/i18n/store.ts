import { create } from "zustand";
import { settingsGet, settingsSave } from "../../entities/settings";

export type Lang = "en" | "zh";

type LangState = {
  lang: Lang;
  setLang: (lang: Lang, persist?: boolean) => void;
};

/// UI language store. `setLang` persists through `settings_save`
/// (read-modify-write on disk so every other key survives the round-trip).
export const useLang = create<LangState>((set) => ({
  lang: "en",
  setLang: (lang, persist = true) => {
    set({ lang });
    document.documentElement.lang = lang === "zh" ? "zh-CN" : "en";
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
    const lang = s.language === "zh" ? "zh" : "en";
    useLang.getState().setLang(lang, false);
  } catch {
    // keep the default
  }
}
