import { useCallback, useEffect, useMemo, useRef, useState } from "react";
import { Button } from "@proxyshard/shardx-ui-kit";
import { Topbar } from "../../shared/ui/Topbar";
import { SettingsCard } from "../../shared/ui/SettingsCard";
import { CSSelect } from "../../shared/ui/CSSelect";
import { RefreshIcon, PlayIcon } from "../../shared/icons";
import { toast } from "../../shared/model/toast";
import { useT } from "../../shared/i18n";
import { profileList, processList, launch } from "../../entities/profile";
import type { ProfileMeta } from "../../entities/profile";
import { fingerprintDetect, fingerprintCoherence } from "../../entities/detect";
import { consumePendingFingerprintCheck, listenForPendingFingerprintCheck } from "../../shared/lib/onboarding";
import type { FingerprintCheck, CoherenceReport } from "../../entities/detect";

/// One key/value row inside a results card.
function KV({ k, v, mono }: { k: string; v: React.ReactNode; mono?: boolean }) {
  return (
    <div className="flex items-start justify-between gap-6 border-b border-stroke-soft-100 py-2 last:border-0">
      <span className="shrink-0 text-label-xs text-text-soft-400">{k}</span>
      <span className={`min-w-0 break-all text-right text-label-xs text-text-strong-950 ${mono ? "font-mono" : ""}`}>
        {v}
      </span>
    </div>
  );
}

function HashBadge({ label, value }: { label: string; value: string }) {
  return (
    <div className="rounded-lg bg-bg-weak-50 px-3.5 py-2.5 ring-1 ring-inset ring-stroke-soft-200">
      <div className="text-subheading-2xs text-text-soft-400">{label}</div>
      <div className="mt-0.5 font-mono text-label-sm text-text-strong-950">{value}</div>
    </div>
  );
}

function fmtList(list: string[]) {
  if (!list || list.length === 0) return "—";
  return list.join(", ");
}

/// Coherence score chip color: green 90+, amber 70+, red below.
function scoreCls(score: number) {
  if (score >= 90) return "bg-success-lighter text-success-base ring-success-base/25";
  if (score >= 70) return "bg-warning-alpha-16 text-warning-base ring-warning-base/30";
  return "bg-error-lighter text-error-base ring-error-base/25";
}

/// Coherence issue row color by severity.
function issueCls(sev: string) {
  switch (sev) {
    case "error":
      return "bg-error-lighter text-error-base ring-error-base/25";
    case "warning":
      return "bg-warning-alpha-16 text-warning-base ring-warning-base/30";
    default:
      return "bg-bg-weak-50 text-text-soft-400 ring-stroke-soft-200";
  }
}

export function FingerprintCheckPage() {
  const t = useT();
  const [profiles, setProfiles] = useState<ProfileMeta[]>([]);
  const [running, setRunning] = useState<Set<string>>(new Set());
  const [profileId, setProfileId] = useState<string>("");
  const [checking, setChecking] = useState(false);
  const [launching, setLaunching] = useState(false);
  const [result, setResult] = useState<FingerprintCheck | null>(null);
  const [coherence, setCoherence] = useState<CoherenceReport | null>(null);
  const [error, setError] = useState<string | null>(null);
  // Set when the first-run wizard has just created a profile. The wizard's
  // navigation listener brings us to this page; here we start the engine and
  // run the check once the initial process snapshot is available.
  const pendingAutoCheckRef = useRef<string | null>(null);
  const [runningReady, setRunningReady] = useState(false);

  const refreshRunning = useCallback(() => {
    return processList()
      .then((lst) => setRunning(new Set(lst.map((p) => p.profile_id))))
      .catch(() => {})
      .finally(() => setRunningReady(true));
  }, []);

  useEffect(() => {
    const pending = consumePendingFingerprintCheck();
    if (pending) {
      pendingAutoCheckRef.current = pending;
      setProfileId(pending);
    }
    profileList()
      .then((lst) => {
        setProfiles(lst);
        setProfileId((cur) => cur || pending || lst[0]?.id || "");
      })
      .catch(() => {});
    void refreshRunning();
  }, [refreshRunning]);

  // Covers the case where this page is already mounted when the signal fires.
  useEffect(
    () => listenForPendingFingerprintCheck((id) => {
      pendingAutoCheckRef.current = id;
      setProfileId(id);
    }),
    [],
  );

  const options = useMemo(
    () => profiles.map((p) => ({ value: p.id, label: p.name || p.id })),
    [profiles],
  );
  const selected = profiles.find((p) => p.id === profileId);
  const isRunning = running.has(profileId);
  const isBusy = checking || launching;

  /// Detect + coherence in parallel; each is best-effort on its own.
  const runDetectPair = useCallback(async (id: string) => {
    const [detectRes, cohRes] = await Promise.allSettled([
      fingerprintDetect(id),
      fingerprintCoherence(id),
    ]);
    if (detectRes.status === "fulfilled") {
      setResult(detectRes.value);
    } else {
      setError(String(detectRes.reason));
      setResult(null);
    }
    if (cohRes.status === "fulfilled") {
      setCoherence(cohRes.value);
    } else {
      setCoherence(null);
    }
  }, []);

  const runCheck = useCallback(
    async (id: string) => {
      setChecking(true);
      setError(null);
      try {
        await runDetectPair(id);
      } catch {
        // handled per-request inside runDetectPair
      } finally {
        setChecking(false);
      }
    },
    [runDetectPair],
  );

  /// Launch, then poll CDP until detection succeeds (or ~12s timeout).
  const launchAndCheck = useCallback(async (id: string) => {
    if (!id) return;
    setLaunching(true);
    setError(null);
    try {
      await launch(id);
      void refreshRunning();
      const deadline = Date.now() + 12_000;
      while (Date.now() < deadline) {
        await new Promise((r) => setTimeout(r, 1500));
        try {
          const res = await fingerprintDetect(id);
          setResult(res);
          setError(null);
          fingerprintCoherence(id).then(setCoherence).catch(() => {});
          void refreshRunning();
          return;
        } catch {
          // engine still coming up — keep polling
        }
      }
      setError(t("Browser took too long to start — click Run check again once the window is up."));
    } catch (e) {
      setError(String(e));
    } finally {
      setLaunching(false);
    }
  }, [refreshRunning, t]);

  // Fire the armed first-run check exactly once, once both the target profile
  // id and the initial running-process snapshot are known.
  useEffect(() => {
    const pending = pendingAutoCheckRef.current;
    if (!pending || !runningReady || profileId !== pending) return;
    pendingAutoCheckRef.current = null;
    if (running.has(pending)) void runCheck(pending);
    else void launchAndCheck(pending);
  }, [launchAndCheck, profileId, runCheck, running, runningReady]);

  const handleRun = () => {
    if (!profileId) {
      toast.err(t("Pick a profile first"));
      return;
    }
    if (isBusy) return;
    if (isRunning) {
      void runCheck(profileId);
    } else {
      void launchAndCheck(profileId);
    }
  };

  return (
    <section className="flex flex-col">
      <Topbar crumbs={["Library", "Fingerprint check"]} />

      <div className="mb-3.5 flex items-end justify-between gap-4">
        <h1 className="m-0 text-title-h5 text-text-strong-950">{t("Fingerprint check")}</h1>
        <div className="flex items-end gap-2.5">
          <div className="w-[260px]">
            <CSSelect
              title={t("Profile")}
              value={profileId}
              options={options}
              onChange={setProfileId}
              placeholder={t("Pick a profile")}
              isSearchable
            />
          </div>
          <Button
            variant="neutral"
            mode="stroke"
            size="small"
            leftIcon={<RefreshIcon className="size-4" />}
            onClick={handleRun}
            disabled={isBusy || !profileId}
          >
            {checking ? t("Checking…") : t("Run check")}
          </Button>
        </div>
      </div>

      <p className="m-0 mb-3.5 text-paragraph-xs text-text-soft-400">
        {t("Reads the fingerprint the running browser actually exposes — UA, timezone, screen, canvas/WebGL/audio hashes, fonts. Start the window first, or let the button launch it for you.")}
      </p>

      {selected && !isRunning && !result && !error && (
        <div className="mb-3.5 flex items-center gap-2.5 rounded-lg bg-bg-weak-50 px-4 py-3 ring-1 ring-inset ring-stroke-soft-200">
          <span className="text-paragraph-xs text-text-sub-600">
            {t("Browser window is not running — running a check will open it first.")}
          </span>
          <Button
            variant="primary"
            size="small"
            leftIcon={<PlayIcon className="size-4" />}
            onClick={() => void launchAndCheck(profileId)}
            disabled={isBusy}
          >
            {launching ? t("Starting…") : t("Open & check")}
          </Button>
        </div>
      )}

      {error && (
        <div className="mb-3.5 rounded-lg bg-error-lighter px-4 py-3 text-paragraph-xs text-error-base ring-1 ring-inset ring-error-base/25">
          {error}
        </div>
      )}

      {coherence && (
        <div className="mb-3.5 rounded-lg bg-bg-white-0 p-[18px] shadow-[var(--shadow-xs)] ring-1 ring-inset ring-stroke-soft-200">
          <div className="mb-1.5 flex flex-wrap items-center justify-between gap-2">
            <h3 className="m-0 text-label-sm text-text-strong-950">{t("Fingerprint coherence")}</h3>
            <span className={`rounded-md px-2 py-0.5 text-label-xs font-semibold ring-1 ring-inset ${scoreCls(coherence.score)}`}>
              {coherence.score}/100
            </span>
          </div>
          <p className="m-0 mb-2.5 text-paragraph-xs text-text-soft-400">
            {coherence.live_checked
              ? t("Compared the stored fingerprint against what the running browser actually exposes — every item below is a real or potential leak.")
              : t("Static self-consistency only. Start the window, or connect CDP, to also compare against the live browser.")}
          </p>
          {coherence.issues.length === 0 ? (
            <p className="m-0 text-paragraph-xs text-success-base">
              {t("No contradictions found — the fingerprint is internally consistent.")}
            </p>
          ) : (
            <ul className="m-0 flex list-none flex-col gap-1.5 p-0">
              {coherence.issues.map((iss, i) => (
                <li
                  key={`${iss.field}-${i}`}
                  className={`flex items-start gap-2 rounded-md px-2.5 py-1.5 text-paragraph-xs ring-1 ring-inset ${issueCls(iss.severity)}`}
                >
                  <span className="mt-0.5 size-1.5 shrink-0 rounded-full bg-current" />
                  <span className="min-w-0 break-all">
                    <span className="mr-1.5 font-mono text-label-2xs opacity-70">{iss.field}</span>
                    {iss.message}
                    {iss.expected != null && iss.actual != null && (
                      <span className="ml-1.5 opacity-70">
                        ({t("expected {v}", { v: iss.expected })} → {t("actual {v}", { v: iss.actual })})
                      </span>
                    )}
                  </span>
                </li>
              ))}
            </ul>
          )}
        </div>
      )}

      {result && (
        <div className="grid gap-3.5 [grid-template-columns:repeat(auto-fill,minmax(360px,1fr))]">
          <SettingsCard title={t("Browser & platform")}>
            <KV k="User agent" v={result.userAgent ?? "—"} mono />
            <KV k="Platform" v={result.platform ?? "—"} />
            <KV k="Webdriver flag" v={String(result.webdriver ?? "—")} mono />
            <KV k="Plugins" v={`${result.plugins?.length ?? 0} · ${fmtList(result.plugins ?? [])}`} />
            <KV k="MIME types" v={String(result.mimeTypeCount ?? 0)} />
          </SettingsCard>

          <SettingsCard title={t("Language & time")}>
            <KV k="Language" v={result.language ?? "—"} />
            <KV k="Languages" v={fmtList(result.languages ?? [])} />
            <KV k="Timezone" v={result.timezone ?? "—"} />
            <KV k="UTC offset" v={`${result.timezoneOffset >= 0 ? "+" : ""}${result.timezoneOffset} min`} mono />
          </SettingsCard>

          <SettingsCard title={t("Screen & window")}>
            <KV k="Screen" v={`${result.screen?.width} × ${result.screen?.height}`} mono />
            <KV k="Avail" v={`${result.screen?.availWidth} × ${result.screen?.availHeight}`} mono />
            <KV k="Color depth" v={`${result.screen?.colorDepth} bit`} />
            <KV k="Pixel ratio" v={String(result.window?.devicePixelRatio ?? 1)} mono />
            <KV k="Window" v={`${result.window?.innerWidth}×${result.window?.innerHeight} → ${result.window?.outerWidth}×${result.window?.outerHeight}`} mono />
          </SettingsCard>

          <SettingsCard title={t("Hardware & storage")}>
            <KV k="CPU cores" v={String(result.hardwareConcurrency ?? "—")} />
            <KV k="Device memory" v={`${result.deviceMemory ?? "—"} GB`} />
            <KV k="Max touch points" v={String(result.maxTouchPoints ?? 0)} />
            <KV k="Cookies enabled" v={String(result.cookieEnabled ?? "—")} />
            <KV k="Do-not-track" v={String(result.doNotTrack ?? "—")} />
            <KV k="Storage" v={`${result.storage?.localStorage ? "localStorage" : ""}${result.storage?.indexedDB ? ", indexedDB" : ""}${result.storage?.openDatabase ? ", openDatabase" : ""}`} />
          </SettingsCard>

          <SettingsCard title={t("Canvas / WebGL / audio")}>
            <div className="flex flex-wrap gap-2.5">
              <HashBadge label="Canvas" value={String(result.canvas ?? "—")} />
              <HashBadge label="Audio" value={String(result.audio ?? "—")} />
            </div>
            {result.webgl && (
              <div className="mt-2.5 space-y-2">
                <KV k="WebGL vendor" v={result.webgl.vendor ?? "—"} />
                <KV k="WebGL renderer" v={result.webgl.renderer ?? "—"} />
                <KV k="WebGL version" v={result.webgl.version ?? "—"} mono />
              </div>
            )}
          </SettingsCard>

          <SettingsCard title={t("Fonts")}>
            <KV k="Detected" v={String(result.fonts?.length ?? 0)} />
            {result.fonts && result.fonts.length > 0 && (
              <div className="mt-2 flex flex-wrap gap-1.5">
                {result.fonts.map((f) => (
                  <span key={f} className="rounded-md bg-bg-weak-50 px-2 py-1 text-label-2xs text-text-sub-600 ring-1 ring-inset ring-stroke-soft-200">
                    {f}
                  </span>
                ))}
              </div>
            )}
          </SettingsCard>

          <SettingsCard title={t("Deep device APIs")}>
            {result.context && !result.context.secure && (
              <div className="mb-2 rounded-lg bg-bg-weak-50 px-3 py-2 text-label-2xs text-text-sub-600 ring-1 ring-inset ring-stroke-soft-200">
                {t("Device APIs are hidden on non-secure pages (first screen / about:blank) — run the check on a real site for full coverage.")}
              </div>
            )}
            <KV k="Secure context" v={result.context ? (result.context.secure ? t("Yes") : t("No")) : "—"} />
            {result.context && (
              <KV k="Origin" v={result.context.origin || result.context.url || "—"} mono />
            )}
            <KV
              k="WebGPU"
              v={
                result.webgpu
                  ? result.webgpu.present
                    ? result.webgpu.adapter && (result.webgpu.adapter.vendor || result.webgpu.adapter.vendorID)
                      ? [result.webgpu.adapter.architecture, result.webgpu.adapter.vendor, result.webgpu.adapter.device, result.webgpu.adapter.description, result.webgpu.adapter.featureLevel]
                          .filter(Boolean)
                          .join(" · ") +
                        (result.webgpu.adapter.vendorID || result.webgpu.adapter.deviceID
                          ? ` (0x${(result.webgpu.adapter.vendorID ?? 0).toString(16)} / 0x${(result.webgpu.adapter.deviceID ?? 0).toString(16)})`
                          : "")
                      : t("Software rendered / adapter details hidden by browser")
                    : t("WebGPU not exposed")
                  : "—"
              }
              mono
            />
            {result.webgpu?.info && (result.webgpu.info.vendor || result.webgpu.info.architecture || result.webgpu.info.device) && (
              <KV k="Adapter info" v={[result.webgpu.info.architecture, result.webgpu.info.vendor, result.webgpu.info.device, result.webgpu.info.description].filter(Boolean).join(" · ")} mono />
            )}
            <KV
              k="Device APIs"
              v={
                <span className="flex flex-wrap gap-1.5">
                  {[
                    { n: "USB", on: result.deviceApis?.usb },
                    { n: "Bluetooth", on: result.deviceApis?.bluetooth },
                    { n: "HID", on: result.deviceApis?.hid },
                    { n: "Serial", on: result.deviceApis?.serial },
                    { n: "WebXR", on: result.deviceApis?.xr },
                    { n: "Keyboard", on: result.deviceApis?.keyboard },
                    { n: "Gamepad", on: result.deviceApis?.gamepad },
                  ].map(({ n, on }) => (
                    <span
                      key={n}
                      className={`rounded-md px-2 py-1 text-label-2xs ring-1 ring-inset ${
                        on === true ? "bg-success-lighter text-success-base ring-success-base/25" : "bg-bg-weak-50 text-text-soft-400 ring-stroke-soft-200"
                      }`}
                    >
                      {n} · {on === true ? t("Supported") : on === false ? t("Not supported") : "—"}
                    </span>
                  ))}
                </span>
              }
            />
            <KV k="Bluetooth available" v={result.bluetoothAvailability === null || result.bluetoothAvailability === undefined ? "—" : String(result.bluetoothAvailability)} />
            <KV k="Battery" v={result.battery ? (result.battery.error ?? `${result.battery.charging ? t("Charging") : t("Discharging")} · ${Math.round((result.battery.level ?? 0) * 100)}%`) : "—"} />
            <KV k="Media devices" v={result.mediaDevices ? (result.mediaDevices.error ?? `${result.mediaDevices.count ?? 0}${result.mediaDevices.kinds?.length ? " · " + fmtList(result.mediaDevices.kinds) : ""}`) : "—"} />
            <KV k="Network info" v={result.connection ? `${result.connection.effectiveType ?? "—"} · ${result.connection.rtt ?? "—"} ms · ↓ ${result.connection.downlink ?? "—"} Mbps` : "—"} mono />
            <KV k="UA client hints" v={result.uaClientHints ? (fmtList((result.uaClientHints.brands ?? []).map((b) => b.brand)) || "—") : "—"} />
            <KV k="UA high entropy" v={result.uaClientHintsHigh ? (result.uaClientHintsHigh.error ?? ([result.uaClientHintsHigh.architecture, result.uaClientHintsHigh.bitness, result.uaClientHintsHigh.platformVersion].filter(Boolean).join(" · ") || "—")) : "—"} mono />
            {result.webrtc && result.webrtc.supported && (
              <>
                <KV k="WebRTC candidates" v={result.webrtc.candidates?.length ? result.webrtc.candidates.slice(0, 2).join("  ") + (result.webrtc.candidates.length > 2 ? ` …(+${result.webrtc.candidates.length - 2})` : "") : "—"} mono />
                {result.webrtc.publicIps && result.webrtc.publicIps.length > 0 ? (
                  <p className="m-0 -mt-2 text-label-2xs text-error-base">
                    {t("Public IP exposed via WebRTC ICE: {ips}", { ips: result.webrtc.publicIps.join(", ") })}
                  </p>
                ) : (
                  <p className="m-0 -mt-2 text-label-2xs text-success-base">
                    {t("No public IP in WebRTC candidates — mDNS/relay obfuscation is hiding the host IP.")}
                  </p>
                )}
              </>
            )}
          </SettingsCard>
        </div>
      )}
    </section>
  );
}

