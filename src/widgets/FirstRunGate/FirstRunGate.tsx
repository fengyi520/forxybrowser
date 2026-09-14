import { useEffect, useState, type ReactNode } from "react";
import { invoke } from "@tauri-apps/api/core";
import { Alert, Button } from "@proxyshard/shardx-ui-kit";
import type { RtStatus } from "../../shared/types";
import { useNav } from "../../shared/model/navigation";
import type { SystemProxyGeo } from "../../entities/settings/model/types";
import { settingsGet } from "../../entities/settings";

export function FirstRunGate({ children }: { children: ReactNode }) {
  // The app shell renders immediately so the first paint never waits on the
  // IPC roundtrip. The gate only overlays once the backend CONFIRMS no engine
  // is installed; available updates surface on the Engines page, and an
  // unreachable backend never blocks the app.
  const [noEngine, setNoEngine] = useState(false);
  const [err, setErr] = useState<string | null>(null);
  const [ipEnv, setIpEnv] = useState<SystemProxyGeo | null>(null);
  const [ipLoading, setIpLoading] = useState(false);
  const [ipErr, setIpErr] = useState<string | null>(null);
  const setSection = useNav((s) => s.setSection);

  const probeEnv = async () => {
    if (ipLoading) return;
    setIpLoading(true);
    setIpErr(null);
    setIpEnv(null);
    try {
      const geo = await invoke<SystemProxyGeo>("ip_env_probe");
      setIpEnv(geo);
    } catch (e: any) {
      setIpErr(String(e));
    } finally {
      setIpLoading(false);
    }
  };

  useEffect(() => {
    let cancelled = false;

    // Plain-browser dev (vite without Tauri): no IPC - skip the check so the
    // UI can be previewed; launch attempts surface their own errors.
    if (!("__TAURI_INTERNALS__" in window)) return;

    (async () => {
      try {
        const [status, settings] = await Promise.all([
          invoke<RtStatus>("runtime_status"),
          settingsGet(),
        ]);
        if (!cancelled) {
          // New installs are owned by OnboardingGate; the legacy no-engine
          // overlay only appears for users who already completed onboarding.
          const missing = settings.onboarding_done === true && !status.installed;
          setNoEngine(missing);
          if (missing) probeEnv(); // warm the IP-environment card on the gate
        }
      } catch (e: any) {
        if (!cancelled) setErr(String(e));
      }
    })();

    return () => { cancelled = true; };
  }, []);

  const goEngines = () => {
    setNoEngine(false);
    setSection("engines");
  };

  return (
    <>
      {children}
      {noEngine && (
        <div className="fixed inset-0 z-1000 flex items-center justify-center bg-bg-weak-50 text-text-strong-950">
      <div className="w-[480px] px-9 py-8 text-center">
        <div className="mb-2 text-title-h6">浏览器引擎未安装</div>
        <div className="mb-4 text-paragraph-xs text-text-soft-400">
          打开软件时不再自动下载引擎。请到左侧
          <span className="mx-1 font-medium text-text-strong-950">浏览器引擎</span>
          页面手动选择并下载你需要的引擎（可安装多个，随时更新或删除）。
        </div>

        {err && (
          <Alert status="error" variant="light" className="mb-4 text-left">
            {err}
          </Alert>
        )}

        <div className="mb-5 rounded-panel bg-bg-white-0 p-4 text-left ring-1 ring-inset ring-stroke-soft-200">
          <div className="mb-2 flex items-center justify-between gap-2">
            <div className="text-subheading-2xs text-text-soft-400">
              当前 IP 环境（直连 · IPPure）
            </div>
            <Button
              variant="neutral"
              mode="stroke"
              size="small"
              isLoading={ipLoading}
              onClick={probeEnv}
            >
              重新检测
            </Button>
          </div>
          {ipErr ? (
            <div className="text-paragraph-xs text-error-base">{ipErr}</div>
          ) : ipEnv ? (
            <div className="flex flex-col gap-1">
              <div className="break-all font-mono text-title-h6 text-text-strong-950">
                {ipEnv.ip}
              </div>
              <div className="text-paragraph-xs text-text-soft-400">
                {[ipEnv.country, ipEnv.region, ipEnv.city].filter(Boolean).join(" / ")}
                {ipEnv.isp ? ` · ${ipEnv.isp}` : ""}
                {ipEnv.timezone ? ` · ${ipEnv.timezone}` : ""}
              </div>
            </div>
          ) : (
            <div className="text-paragraph-xs text-text-soft-400">检测中…</div>
          )}
        </div>

        <div className="flex justify-center gap-2">
          <Button variant="primary" mode="filled" size="small" onClick={goEngines}>
            前往浏览器引擎页
          </Button>
          <Button variant="neutral" mode="stroke" size="small" onClick={goEngines}>
            稍后再说
          </Button>
        </div>
      </div>
    </div>

      )}
    </>
  );
}