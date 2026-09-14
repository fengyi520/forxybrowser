import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import {
  armOnboardingAutoCheck,
  cancelOnboardingAutoCheck,
  consumePendingFingerprintCheck,
  listenForPendingFingerprintCheck,
  reportOnboardingProfileCreated,
} from "./onboarding";

describe("onboarding auto fingerprint check", () => {
  beforeEach(() => {
    vi.stubGlobal("window", new EventTarget());
    cancelOnboardingAutoCheck();
    consumePendingFingerprintCheck();
  });

  afterEach(() => {
    cancelOnboardingAutoCheck();
    consumePendingFingerprintCheck();
    vi.useRealTimers();
    vi.unstubAllGlobals();
  });

  it("ignores profile creation when onboarding did not arm the check", () => {
    const seen: string[] = [];
    const off = listenForPendingFingerprintCheck((id) => seen.push(id));

    expect(reportOnboardingProfileCreated("profile-1")).toBe(false);
    expect(seen).toEqual([]);
    expect(consumePendingFingerprintCheck()).toBeNull();

    off();
  });

  it("arms once, dispatches the created profile and consumes it once", () => {
    const seen: string[] = [];
    const off = listenForPendingFingerprintCheck((id) => seen.push(id));

    armOnboardingAutoCheck();
    expect(reportOnboardingProfileCreated("profile-2")).toBe(true);
    expect(seen).toEqual(["profile-2"]);
    expect(consumePendingFingerprintCheck()).toBe("profile-2");
    expect(consumePendingFingerprintCheck()).toBeNull();

    expect(reportOnboardingProfileCreated("profile-3")).toBe(false);
    expect(seen).toEqual(["profile-2"]);

    off();
  });

  it("stops delivering after unsubscribe", () => {
    const seen: string[] = [];
    const off = listenForPendingFingerprintCheck((id) => seen.push(id));
    off();

    armOnboardingAutoCheck();
    expect(reportOnboardingProfileCreated("profile-4")).toBe(true);
    expect(seen).toEqual([]);
    expect(consumePendingFingerprintCheck()).toBe("profile-4");
  });

  it("cancels a pending arm", () => {
    const seen: string[] = [];
    const off = listenForPendingFingerprintCheck((id) => seen.push(id));

    armOnboardingAutoCheck();
    cancelOnboardingAutoCheck();

    expect(reportOnboardingProfileCreated("profile-5")).toBe(false);
    expect(seen).toEqual([]);
    expect(consumePendingFingerprintCheck()).toBeNull();

    off();
  });

  it("expires after the 15 minute safety window", () => {
    vi.useFakeTimers();
    vi.setSystemTime(new Date("2026-01-01T00:00:00.000Z"));
    const seen: string[] = [];
    const off = listenForPendingFingerprintCheck((id) => seen.push(id));

    armOnboardingAutoCheck();
    vi.advanceTimersByTime(15 * 60 * 1000 + 1);

    expect(reportOnboardingProfileCreated("profile-6")).toBe(false);
    expect(seen).toEqual([]);
    expect(consumePendingFingerprintCheck()).toBeNull();

    off();
  });
});