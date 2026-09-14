/// Lightweight app-local signal used by Settings to reopen the first-run
/// onboarding without a restart. OnboardingGate owns the actual UI state.
const EVENT = "forxybrowser:onboarding";

export function restartOnboarding(): void {
  window.dispatchEvent(new Event(EVENT));
}

/// The first-run wizard can ask the next created profile to start and run
/// the fingerprint check automatically. The signal is armed only by the
/// onboarding UI and consumed exactly once, so ordinary profile creation is
/// unaffected.
const CHECK_EVENT = "forxybrowser:fingerprint-check";
/// The wizard arms this right before it opens the create flow. If the user
/// backs out and creates a profile much later, a stale arm must not commandeer
/// that unrelated creation.
const AUTO_CHECK_TTL_MS = 15 * 60 * 1000;
let autoCheckArmed = false;
let autoCheckArmedAt = 0;
let pendingCheck: string | null = null;

export function armOnboardingAutoCheck(): void {
  autoCheckArmed = true;
  autoCheckArmedAt = Date.now();
}

export function cancelOnboardingAutoCheck(): void {
  autoCheckArmed = false;
  autoCheckArmedAt = 0;
}

/** Returns true when onboarding is waiting for the profile that was just created. */
export function reportOnboardingProfileCreated(profileId: string): boolean {
  if (!autoCheckArmed || Date.now() - autoCheckArmedAt > AUTO_CHECK_TTL_MS) {
    cancelOnboardingAutoCheck();
    return false;
  }
  autoCheckArmed = false;
  autoCheckArmedAt = 0;
  pendingCheck = profileId;
  window.dispatchEvent(new CustomEvent(CHECK_EVENT, { detail: profileId }));
  return true;
}

/** Read-and-clear the pending id when the check page mounts after navigation. */
export function consumePendingFingerprintCheck(): string | null {
  const id = pendingCheck;
  pendingCheck = null;
  return id;
}

export function listenForPendingFingerprintCheck(
  listener: (profileId: string) => void,
): () => void {
  const handler = (event: Event) => {
    const id = (event as CustomEvent<string>).detail;
    if (id) listener(id);
  };
  window.addEventListener(CHECK_EVENT, handler);
  return () => window.removeEventListener(CHECK_EVENT, handler);
}
export function listenForOnboarding(listener: () => void): () => void {
  window.addEventListener(EVENT, listener);
  return () => window.removeEventListener(EVENT, listener);
}
