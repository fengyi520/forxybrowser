import { useEffect, useState } from "react";
import { invoke } from "@tauri-apps/api/core";
import { listen } from "@tauri-apps/api/event";
import { openUrl } from "@tauri-apps/plugin-opener";
import { Button, ProgressBar } from "@proxyshard/shardx-ui-kit";
import { DownloadIcon, RefreshIcon } from "../../shared/icons";
import { useT } from "../../shared/i18n";
import { confirmModal } from "../../shared/lib/confirm";
import { toast } from "../../shared/model/toast";
import type { LauncherUpdateProgress, RtUpdate } from "../../shared/types";

type Phase =
  | { kind: "idle" }
  /// The confirmation is open: the buttons behind it stay locked.
  | { kind: "busy" }
  | { kind: "downloading"; received: number; total: number | null }
  | { kind: "installing" };

const MB = 1024 * 1024;
const IDLE: Phase = { kind: "idle" };

/// Current version, a manual update check and the in-app update. It lives on
/// this page rather than the sidebar: it is a setting, not a section of its
/// own.
export function VersionCard() {
  const t = useT();
  const [info, setInfo] = useState<RtUpdate | null>(null);
  const [checking, setChecking] = useState(false);
  const [phase, setPhase] = useState<Phase>(IDLE);

  const check = () => {
    setChecking(true);
    invoke<RtUpdate>("launcher_update_check")
      .then(setInfo)
      .catch(() => setInfo(null))
      .finally(() => setChecking(false));
  };
  useEffect(() => { check(); }, []);

  const working = phase.kind !== "idle";

  /// Download, verify and install the newest release; the installer then
  /// restarts the app. On Windows the process exits inside the install step,
  /// so the command never settles there.
  const apply = async () => {
    const v = String(info?.latest ?? "");
    setPhase({ kind: "busy" });
    const ok = await confirmModal({
      title: t("Update to {v}", { v }),
      message: t(
        "Downloads and installs {v}, then restarts the app. Open profile windows are closed.",
        { v },
      ),
      buttons: [
        { label: t("Cancel"), value: false },
        { label: t("Update"), value: true, primary: true },
      ],
    });
    if (ok !== true) {
      setPhase(IDLE);
      return;
    }
    setPhase({ kind: "downloading", received: 0, total: null });
    // Registered before the command starts, so no progress event is missed.
    // A plain-browser preview has no event plugin: the update still reports
    // through its own promise.
    const un = await listen<LauncherUpdateProgress>("launcher:update", (e) => {
      const p = e.payload;
      setPhase(
        p.phase === "install"
          ? { kind: "installing" }
          : { kind: "downloading", received: p.received, total: p.total },
      );
    }).catch(() => () => {});
    try {
      await invoke("launcher_update_apply");
    } catch (e: any) {
      const msg = typeof e === "string" ? e : (e?.message ?? String(e));
      toast.err(t("Update failed: {e}", { e: msg }));
    } finally {
      un();
      setPhase(IDLE);
    }
  };

  let progress: string | null = null;
  let percent = 0;
  if (phase.kind === "downloading") {
    if (phase.total) {
      percent = Math.min(100, Math.floor((phase.received / phase.total) * 100));
      progress = t("Downloading update… {p}%", { p: percent });
    } else {
      // Without a Content-Length there is no percentage: bytes alone.
      progress = t("Downloading update… {mb} MB", { mb: (phase.received / MB).toFixed(1) });
    }
  } else if (phase.kind === "installing") {
    progress = t("Installing update — the app will restart…");
    percent = 100;
  }

  return (
    <div className="flex flex-col gap-2">
      <div className="flex flex-wrap items-center justify-between gap-3">
        <div className="flex flex-col">
          <span className="text-label-xs text-text-strong-950">
            {info ? `Forxy v${info.current}` : "Forxy v\u2026"}
          </span>
          <span className="text-paragraph-xs text-text-soft-400">
            {info === null
              ? t("Checking\u2026")
              : info.update_available
                ? t("Update available \u2192 {v}", { v: String(info.latest) })
                : info.latest
                  ? t("You are on the latest version.")
                  : t("Could not read the release feed.")}
          </span>
        </div>
        <div className="flex items-center gap-2">
          <Button
            variant="neutral"
            mode="stroke"
            size="small"
            leftIcon={<RefreshIcon className="size-4" />}
            isLoading={checking}
            disabled={working}
            onClick={check}
          >
            {t("Check for updates")}
          </Button>
          {info?.update_available && (
            <Button
              variant="primary"
              mode="filled"
              size="small"
              leftIcon={<DownloadIcon className="size-4" />}
              disabled={working}
              onClick={apply}
            >
              {t("Update now")}
            </Button>
          )}
          {info?.update_available && info.release_url && (
            <Button
              variant="neutral"
              mode="stroke"
              size="small"
              disabled={working}
              onClick={() => { openUrl(info.release_url as string).catch(() => {}); }}
            >
              {t("Open release page")}
            </Button>
          )}
        </div>
      </div>
      {progress !== null && (
        <div className="flex items-center gap-3">
          <ProgressBar value={percent} className="flex-1" />
          <span className="shrink-0 text-paragraph-xs text-text-soft-400">{progress}</span>
        </div>
      )}
    </div>
  );
}
