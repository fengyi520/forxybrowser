import { useEffect, useState, type ReactNode } from "react";
import { invoke } from "@tauri-apps/api/core";
import { Alert, Button } from "@proxyshard/shardx-ui-kit";
import type { RtStatus } from "../../shared/types";
import type { SystemProxyGeo } from "../../entities/settings/model/types";
import { settingsGet, settingsSave } from "../../entities/settings";
import { useNav } from "../../shared/model/navigation";
import { useT } from "../../shared/i18n";
import { useProfile } from "../../entities/profile";
import { armOnboardingAutoCheck, cancelOnboardingAutoCheck, listenForOnboarding, listenForPendingFingerprintCheck } from "../../shared/lib/onboarding";
import { AddIcon, DownloadIcon, RouteIcon, NavBrowsersIcon } from "../../shared/icons";

/// 首次启动引导：先展示产品定位，再检查浏览器引擎，最后创建第一个环境。
/// 已安装引擎或已有环境的用户可以直接跳过；老设置文件默认 onboarding_done=true。
export function OnboardingGate({ children }: { children: ReactNode }) {
  const t = useT();
  const setSection = useNav((s) => s.setSection);
  const setTemplatePickerOpen = useProfile((s) => s.setTemplatePickerOpen);
  const newProfile = useProfile((s) => s.newProfile);
  const [checking, setChecking] = useState(true);
  const [show, setShow] = useState(false);
  const [step, setStep] = useState(0);
  const [installed, setInstalled] = useState(false);
  const [ipEnv, setIpEnv] = useState<SystemProxyGeo | null>(null);
  const [ipLoading, setIpLoading] = useState(false);
  const [ipErr, setIpErr] = useState<string | null>(null);
  const [saving, setSaving] = useState(false);

  useEffect(() => {
    let cancelled = false;
    if (!("__TAURI_INTERNALS__" in window)) { setChecking(false); return; }
    (async () => {
      try {
        const [settings, status] = await Promise.all([
          settingsGet(),
          invoke<RtStatus>("runtime_status"),
        ]);
        if (cancelled) return;
        setInstalled(status.installed);
        setShow(settings.onboarding_done !== true);
      } catch {
        if (!cancelled) setShow(false);
      } finally {
        if (!cancelled) setChecking(false);
      }
    })();
    const off = listenForOnboarding(() => {
      setStep(0);
      setShow(true);
      invoke<RtStatus>("runtime_status")
        .then((status) => { if (!cancelled) setInstalled(status.installed); })
        .catch(() => {});
    });
    return () => { cancelled = true; off(); };
  }, []);

  // The wizard arms the auto-check before it sends the user off to create a
  // profile. The check page is not mounted yet when that profile lands, so
  // this always-on listener performs the navigation; the page then consumes
  // the pending id and starts the engine itself.
  useEffect(
    () => listenForPendingFingerprintCheck(() => setSection("fingerprint-check")),
    [setSection],
  );

  const finish = async (go?: "engines" | "browsers") => {
    cancelOnboardingAutoCheck();
    setSaving(true);
    try {
      const settings = await settingsGet();
      await settingsSave({ ...settings, onboarding_done: true });
    } catch {}
    setSaving(false);
    setShow(false);
    if (go) setSection(go);
  };

  const probe = async () => {
    setIpLoading(true);
    setIpErr(null);
    setIpEnv(null);
    try {
      setIpEnv(await invoke<SystemProxyGeo>("ip_env_probe"));
    } catch (e) {
      setIpErr(String(e));
    } finally {
      setIpLoading(false);
    }
  };

  useEffect(() => {
    if (show && step === 1 && !installed) void probe();
  }, [show, step, installed]);

  const prepareProfiles = async () => {
    await useProfile.getState().init();
  };

  const startFromTemplate = async () => {
    await finish("browsers");
    armOnboardingAutoCheck();
    await prepareProfiles();
    setTemplatePickerOpen(true);
  };

  const startFromScratch = async () => {
    await finish("browsers");
    armOnboardingAutoCheck();
    await prepareProfiles();
    await newProfile();
  };

  const next = () => setStep((s) => Math.min(2, s + 1));
  const back = () => setStep((s) => Math.max(0, s - 1));

  return (
    <>
      {children}
      {show && !checking && (
        <div className="fixed inset-0 z-1000 grid place-items-center bg-bg-weak-50 px-6 text-text-strong-950">
          <div className="w-[620px] max-w-full rounded-card bg-bg-white-0 p-7 shadow-[var(--shadow-md)] ring-1 ring-inset ring-stroke-soft-200">
            <div className="mb-5 flex items-center gap-2 text-label-sm font-bold tracking-tight text-text-strong-950">
              <span className="text-primary-base">forxybrowser</span>
              <span className="text-text-soft-400">·</span>
              <span className="text-text-soft-400">{t("First-run setup")}</span>
            </div>

            <div className="mb-6 flex items-center gap-2">
              {[t("Welcome"), t("Browser engine"), t("First profile")].map((label, i) => (
                <div key={label} className="flex flex-1 items-center gap-2">
                  <span className={`grid size-7 shrink-0 place-items-center rounded-full text-label-xs ${i <= step ? "bg-primary-base text-static-white" : "bg-bg-weak-50 text-text-soft-400"}`}>
                    {i < step ? <NavBrowsersIcon className="size-3.5" /> : i + 1}
                  </span>
                  <span className={`truncate text-label-xs ${i <= step ? "text-text-strong-950" : "text-text-soft-400"}`}>{label}</span>
                  {i < 2 && <span className={`h-px flex-1 ${i < step ? "bg-primary-base" : "bg-stroke-soft-200"}`} />}
                </div>
              ))}
            </div>

            {step === 0 && (
              <div>
                <h1 className="m-0 text-title-h5">{t("Run many browser accounts as separate, believable devices.")}</h1>
                <p className="mt-3 text-paragraph-sm text-text-sub-600">
                  {t("forxybrowser starts a real Chromium-based engine for every profile, then keeps fingerprints, proxies, cookies and window state isolated. This short setup gets your first profile running.")}
                </p>
                <div className="mt-5 grid grid-cols-3 gap-3">
                  {[
                    [t("Isolated fingerprints"), t("Canvas, WebGL, audio and fonts differ per profile.")],
                    [t("Proxy per profile"), t("Bind a SOCKS5/HTTP endpoint and test exit IP.")],
                    [t("Automation ready"), t("Local API, MCP and CDP endpoints included.")],
                  ].map(([title, desc]) => (
                    <div key={title} className="rounded-panel bg-bg-weak-50 p-3.5 ring-1 ring-inset ring-stroke-soft-200">
                      <div className="text-label-xs text-text-strong-950">{title}</div>
                      <div className="mt-1 text-paragraph-xs text-text-soft-400">{desc}</div>
                    </div>
                  ))}
                </div>
              </div>
            )}

            {step === 1 && (
              <div>
                <h1 className="m-0 text-title-h5">{t("Install a browser engine")}</h1>
                <p className="mt-3 text-paragraph-sm text-text-sub-600">
                  {t("The engine is the Chromium build each profile launches. Download one from the Engines page; you can install several and switch later.")}
                </p>
                <div className="mt-5 flex items-center gap-3 rounded-panel bg-bg-weak-50 p-4 ring-1 ring-inset ring-stroke-soft-200">
                  <span className={`grid size-10 place-items-center rounded-full ${installed ? "bg-success-weak text-success-base" : "bg-primary-alpha-10 text-primary-base"}`}>
                    {installed ? <NavBrowsersIcon className="size-5" /> : <DownloadIcon className="size-5" />}
                  </span>
                  <div className="min-w-0 flex-1">
                    <div className="text-label-xs text-text-strong-950">
                      {installed ? t("Engine installed") : t("No engine installed yet")}
                    </div>
                    <div className="mt-0.5 text-paragraph-xs text-text-soft-400">
                      {installed ? t("You can continue to create your first profile.") : t("Open the Engines page, choose a build and download it.")}
                    </div>
                  </div>
                  <Button variant={installed ? "neutral" : "primary"} mode={installed ? "stroke" : "filled"} size="small" onClick={() => void finish("engines")}>
                    {installed ? t("Manage engines") : t("Open Engines")}
                  </Button>
                </div>

                {!installed && (
                  <div className="mt-4 rounded-panel bg-bg-white-0 p-4 text-left ring-1 ring-inset ring-stroke-soft-200">
                    <div className="mb-2 flex items-center justify-between gap-2">
                      <div className="text-subheading-2xs text-text-soft-400">{t("Current IP environment")}</div>
                      <Button variant="neutral" mode="stroke" size="xsmall" isLoading={ipLoading} onClick={() => void probe()}>{t("Check again")}</Button>
                    </div>
                    {ipErr ? <div className="text-paragraph-xs text-error-base">{ipErr}</div> : ipEnv ? (
                      <div>
                        <div className="break-all font-mono text-label-sm text-text-strong-950">{ipEnv.ip}</div>
                        <div className="mt-1 text-paragraph-xs text-text-soft-400">{[ipEnv.country, ipEnv.region, ipEnv.city].filter(Boolean).join(" / ")}{ipEnv.isp ? ` · ${ipEnv.isp}` : ""}</div>
                      </div>
                    ) : <div className="text-paragraph-xs text-text-soft-400">{ipLoading ? t("Checking...") : t("Not checked")}</div>}
                  </div>
                )}
              </div>
            )}

            {step === 2 && (
              <div>
                <h1 className="m-0 text-title-h5">{t("Create your first profile")}</h1>
                <p className="mt-3 text-paragraph-sm text-text-sub-600">
                  {t("A profile bundles a fingerprint, proxy, cookies and browser state. Create it from a template for a realistic Chrome snapshot, or start from scratch.")}
                </p>
                <div className="mt-5 grid grid-cols-2 gap-3">
                  <button type="button" className="cursor-pointer rounded-panel bg-bg-white-0 p-4 text-left ring-1 ring-inset ring-stroke-soft-200 transition-colors hover:bg-bg-weak-50" onClick={() => void startFromTemplate()}>
                    <span className="mb-2 grid size-9 place-items-center rounded-8 bg-primary-alpha-10 text-primary-base"><RouteIcon className="size-4" /></span>
                    <span className="block text-label-sm text-text-strong-950">{t("Use a fingerprint template")}</span>
                    <span className="mt-1 block text-paragraph-xs text-text-soft-400">{t("Recommended: start from a curated real-Chrome snapshot.")}</span>
                  </button>
                  <button type="button" className="cursor-pointer rounded-panel bg-bg-white-0 p-4 text-left ring-1 ring-inset ring-stroke-soft-200 transition-colors hover:bg-bg-weak-50" onClick={() => void startFromScratch()}>
                    <span className="mb-2 grid size-9 place-items-center rounded-8 bg-bg-weak-50 text-text-sub-600"><AddIcon className="size-4" /></span>
                    <span className="block text-label-sm text-text-strong-950">{t("Create from scratch")}</span>
                    <span className="mt-1 block text-paragraph-xs text-text-soft-400">{t("Choose every fingerprint value yourself.")}</span>
                  </button>
                </div>
              </div>
            )}

            {ipErr && step !== 1 && <Alert status="error" variant="light" className="mt-4">{ipErr}</Alert>}

            <div className="mt-7 flex items-center justify-between gap-3 border-t border-stroke-soft-200 pt-5">
              <button type="button" className="cursor-pointer border-0 bg-transparent text-label-xs text-text-soft-400 hover:text-text-strong-950" onClick={() => void finish()} disabled={saving}>
                {t("Skip setup")}
              </button>
              <div className="flex items-center gap-2">
                {step > 0 && <Button variant="neutral" mode="stroke" size="small" onClick={back}>{t("Back")}</Button>}
                {step < 2 && (
                  <Button variant="primary" mode="filled" size="small" onClick={next}>
                    {step === 1 && !installed ? t("Continue anyway") : t("Continue")}
                  </Button>
                )}
                {step === 2 && (
                  <Button variant="primary" mode="filled" size="small" isLoading={saving} onClick={() => void finish("browsers")}>
                    {t("Open Browsers")}
                  </Button>
                )}
              </div>
            </div>
          </div>
        </div>
      )}
    </>
  );
}