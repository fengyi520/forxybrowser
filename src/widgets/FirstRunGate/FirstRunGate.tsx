import { useEffect, useState, type ReactNode } from "react";
import { invoke } from "@tauri-apps/api/core";
import { Alert, Button } from "@proxyshard/shardx-ui-kit";
import type { RtStatus } from "../../shared/types";
import { useNav } from "../../shared/model/navigation";

/**
 * Startup guard - checks the browser engine WITHOUT downloading anything.
 *
 * The engine is intentionally never fetched on app start (previously the app
 * pulled ~190 MB from the CDN on first run, which failed with "os error 32"
 * while an old copy was held open). Users install/update engines explicitly
 * from Settings - Browser engines.
 */
export function FirstRunGate({ children }: { children: ReactNode }) {
  // null = still querying the backend; true = reveal the app.
  const [installed, setInstalled] = useState<boolean | null>(null);
  const [err, setErr] = useState<string | null>(null);
  const setSection = useNav((s) => s.setSection);

  useEffect(() => {
    let cancelled = false;

    // Plain-browser dev (vite without Tauri): no IPC - skip the gate so the
    // UI can be previewed; launch attempts will surface their own errors.
    if (!("__TAURI_INTERNALS__" in window)) {
      setInstalled(true);
      return;
    }

    (async () => {
      let status: RtStatus;
      try {
        status = await invoke<RtStatus>("runtime_status");
      } catch (e: any) {
        // Only fail when the backend itself is unreachable - do not block the
        // app for a missing engine; the settings page still lets them install.
        if (!cancelled) { setInstalled(true); setErr(String(e)); }
        return;
      }
      if (cancelled) return;

      // No engine installed yet - show guidance instead of auto-downloading.
      if (!status.installed) {
        setInstalled(false);
        return;
      }
      // Unsupported platform or engine present: let the user in. Available
      // updates are surfaced in Settings - Browser engines, never auto-run.
      setInstalled(true);
    })();

    return () => { cancelled = true; };
  }, []);

  if (installed) {
    return <>{children}</>;
  }

  const goSettings = () => {
    setInstalled(true);
    setSection("settings");
  };

  return (
    <div className="fixed inset-0 z-1000 flex items-center justify-center bg-bg-weak-50 text-text-strong-950">
      <div className="w-[480px] px-9 py-8 text-center">
        <div className="mb-2 text-title-h6">浏览器引擎未安装</div>
        <div className="mb-4 text-paragraph-xs text-text-soft-400">
          打开软件时不再自动下载引擎。请到
          <span className="mx-1 font-medium text-text-strong-950">设置 → 浏览器引擎</span>
          手动选择并下载你需要的浏览器引擎（可安装多个，随时更新或删除）。
        </div>

        {err && (
          <Alert status="error" variant="light" className="mb-4 text-left">
            {err}
          </Alert>
        )}

        <div className="flex justify-center gap-2">
          <Button variant="primary" mode="filled" size="small" onClick={goSettings}>
            前往设置下载引擎
          </Button>
          <Button variant="neutral" mode="stroke" size="small" onClick={goSettings}>
            稍后再说
          </Button>
        </div>
      </div>
    </div>
  );
}