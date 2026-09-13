import { beforeEach, describe, expect, it } from "vitest";
import { translate } from "./index";
import { useLang } from "./store";

describe("translate", () => {
  beforeEach(() => {
    useLang.setState({ lang: "en" });
  });

  it("passes English keys through unchanged", () => {
    expect(translate("Cancel")).toBe("Cancel");
  });

  it("looks up the zh dictionary when lang=zh", () => {
    useLang.setState({ lang: "zh" });
    expect(translate("Cancel")).toBe("取消");
  });

  it("falls back to the key when zh has no entry", () => {
    useLang.setState({ lang: "zh" });
    expect(translate("Some untranslated key xyz")).toBe("Some untranslated key xyz");
  });

  it("substitutes {name} placeholders from vars", () => {
    expect(translate("{n} in sync", { n: 3 })).toBe("3 in sync");
  });
});
