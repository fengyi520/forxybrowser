// @vitest-environment jsdom
import { beforeEach, describe, expect, it, vi } from "vitest";

const settings = vi.hoisted(() => ({
  /** What the stored `language` holds; `undefined` is a settings file without it. */
  language: undefined as string | undefined,
  get: vi.fn(),
}));

vi.mock("../../entities/settings", () => ({
  settingsGet: settings.get,
  settingsSave: vi.fn(() => Promise.resolve()),
}));

/** A brand-new instance of the store module — what an app launch gets. */
async function launch() {
  vi.resetModules();
  return import("./store");
}

describe("UI language", () => {
  beforeEach(() => {
    localStorage.clear();
    settings.get.mockReset().mockImplementation(() => Promise.resolve({ language: settings.language }));
  });

  it("is Chinese on a first run, on the first frame and after the settings load", async () => {
    settings.language = undefined;
    const { useLang, initLang } = await launch();
    expect(useLang.getState().lang).toBe("zh");
    await initLang();
    expect(useLang.getState().lang).toBe("zh");
    expect(document.documentElement.lang).toBe("zh-CN");
  });

  it("stays on the English the user picked", async () => {
    settings.language = "en";
    const { useLang, initLang } = await launch();
    await initLang();
    expect(useLang.getState().lang).toBe("en");
    expect(localStorage.getItem("forxybrowser.lang")).toBe("en");
  });

  it("opens on the language it last rendered, before the settings arrive", async () => {
    // The previous session of an English user left its mark: the first frame
    // must not come up Chinese and then swap.
    localStorage.setItem("forxybrowser.lang", "en");
    settings.language = "en";
    const { useLang } = await launch();
    expect(useLang.getState().lang).toBe("en");
  });
});
