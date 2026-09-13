import { describe, expect, it } from "vitest";
import {
  availCode,
  deriveAcceptLanguage,
  deriveLanguagesArray,
  fmtBytes,
  fmtCents,
  fmtGB,
  fmtUptime,
  isDcIsp,
  randSid,
} from "./utils";

describe("fmtUptime", () => {
  it("formats seconds, minutes and hours", () => {
    expect(fmtUptime(45_000)).toBe("45s");
    expect(fmtUptime(12 * 60_000 + 30_000)).toBe("12m 30s");
    expect(fmtUptime(3_600_000 + 23 * 60_000)).toBe("1h 23m");
  });

  it("clamps negative input to 0s", () => {
    expect(fmtUptime(-5)).toBe("0s");
  });
});

describe("fmtBytes", () => {
  it("uses base-1024 units like a file manager", () => {
    expect(fmtBytes(0)).toBe("0 B");
    expect(fmtBytes(-1)).toBe("0 B");
    expect(fmtBytes(512)).toBe("512 B");
    expect(fmtBytes(2048)).toBe("2.0 KB");
    expect(fmtBytes(5 * 1024 ** 2)).toBe("5.0 MB");
    expect(fmtBytes(150 * 1024 ** 2)).toBe("150 MB");
  });
});

describe("deriveAcceptLanguage", () => {
  it("falls back to English for empty / en-US locales", () => {
    expect(deriveAcceptLanguage("")).toBe("en-US,en;q=0.9");
    expect(deriveAcceptLanguage("en-US")).toBe("en-US,en;q=0.9");
  });

  it("builds primary -> base -> English chain", () => {
    expect(deriveAcceptLanguage("de-DE")).toBe("de-DE,de;q=0.9,en-US;q=0.8,en;q=0.7");
  });
});

describe("deriveLanguagesArray", () => {
  it("mirrors the header chain as an array", () => {
    expect(deriveLanguagesArray("")).toEqual(["en-US", "en"]);
    expect(deriveLanguagesArray("en-US")).toEqual(["en-US", "en"]);
    expect(deriveLanguagesArray("de-DE")).toEqual(["de-DE", "de", "en-US", "en"]);
  });
});

describe("randSid", () => {
  it("is 12 chars of lowercase alnum", () => {
    for (let i = 0; i < 50; i++) {
      expect(randSid()).toMatch(/^[a-z0-9]{12}$/);
    }
  });
});

describe("proxy product helpers", () => {
  it("fmtCents renders dollars", () => {
    expect(fmtCents(0)).toBe("$0.00");
    expect(fmtCents(1234)).toBe("$12.34");
  });

  it("fmtGB switches precision at 100", () => {
    expect(fmtGB(2 * 1024 ** 3)).toBe("2.00 GB");
    expect(fmtGB(150 * 1024 ** 3)).toBe("150 GB");
  });

  it("isDcIsp / availCode classify product names", () => {
    expect(isDcIsp("US Datacenter")).toBe(true);
    expect(isDcIsp("Comcast Cable")).toBe(false);
    expect(availCode("US Datacenter")).toBe("dc");
    expect(availCode("Static ISP")).toBe("isp");
    expect(availCode("Residential")).toBe("");
  });
});
