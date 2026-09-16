import { useEffect, useState } from "react";
import { Button, DialogModal } from "@proxyshard/shardx-ui-kit";
import Badge from "../../shared/ui/Badge";
import { useT } from "../../shared/i18n";
import { useProjects, type ProjectStats } from "../../entities/projects";
import { PlayIcon, RefreshIcon } from "../../shared/icons";

function scoreColor(score: number): "success" | "warning" | "error" {
  if (score >= 90) return "success";
  if (score >= 70) return "warning";
  return "error";
}

/// 项目健康分: 对项目内并发窗口自动跑 fingerprint-check, 汇总成一致性/差异报告。
export function ProjectHealthDialog({
  project,
  onClose,
}: {
  project: ProjectStats;
  onClose: () => void;
}) {
  const t = useT();
  const snap = useProjects((s) => s.health[project.id]);
  const healthLoading = useProjects((s) => s.healthLoading);
  const checkHealthRunning = useProjects((s) => s.checkHealthRunning[project.id] === true);
  const loadHealth = useProjects((s) => s.loadHealth);
  const checkHealth = useProjects((s) => s.checkHealth);
  const [expanded, setExpanded] = useState<Record<string, boolean>>({});

  useEffect(() => {
    void loadHealth(project.id);
    const handle = window.setInterval(() => void loadHealth(project.id), 5000);
    return () => window.clearInterval(handle);
  }, [loadHealth, project.id]);

  // Flat snapshot shape (project_health.rs): checked is a boolean and the
  // result payload (checked_count / score / divergent_keys / profiles) sits at
  // the top level. A check with zero running profiles has no score.
  const checkedCount = snap?.checked_count ?? null;
  const hasResults = snap?.checked === true && (checkedCount ?? 0) > 0;
  const score = hasResults ? (snap.score ?? null) : null;

  return (
    <DialogModal
      open
      onClose={onClose}
      title={t("Project health")}
      cancelLabel={t("Close")}
      onCancel={onClose}
    >
      <div className="flex flex-col gap-3 py-4">
        <div className="rounded-lg bg-bg-weak-50 p-3 ring-1 ring-inset ring-stroke-soft-200">
          <div className="flex items-center justify-between gap-3">
            <div>
              <div className="text-label-sm font-medium text-text-strong-950">{project.name}</div>
              <div className="text-paragraph-xs text-text-soft-400">
                {t("Checks fingerprint consistency across running windows — the anti-association key risk.")}
              </div>
            </div>
            <Button
              variant="primary" mode="filled" size="xsmall"
              leftIcon={<PlayIcon className="size-3.5" />}
              isLoading={checkHealthRunning}
              disabled={checkHealthRunning}
              onClick={() => void checkHealth(project.id)}
            >
              {checkHealthRunning ? t("Checking…") : t("Run health check")}
            </Button>
          </div>
          {healthLoading && snap?.checked !== true && (
            <div className="mt-3 flex items-center gap-2 text-paragraph-xs text-text-sub-600">
              <RefreshIcon className="size-3.5 animate-spin" />
              {t("Loading health snapshot…")}
            </div>
          )}
          {hasResults && score != null && (
            <div className="mt-3 flex items-center gap-3">
              <div
                className={`grid size-14 shrink-0 place-items-center rounded-xl text-title-h4 font-semibold ring-1 ring-inset ${
                  score >= 90
                    ? "bg-success-alpha-10 text-success-base ring-success-alpha-24"
                    : score >= 70
                      ? "bg-warning-alpha-10 text-warning-base ring-warning-alpha-24"
                      : "bg-error-alpha-10 text-error-base ring-error-alpha-24"
                }`}
              >
                {Math.round(score)}
              </div>
              <div className="text-paragraph-xs text-text-sub-600">
                <div className="font-medium text-text-strong-950">
                  {t("Health checked")}: {snap?.checked_count}/{snap?.running} · {snap?.checked_at ? fmt(snap.checked_at) : ""}
                </div>
                {snap?.divergent_keys && snap.divergent_keys.length > 0 ? (
                  <div className="mt-1 flex flex-wrap gap-1">
                    <span className="text-text-soft-400">{t("Divergent keys")}:</span>
                    {snap.divergent_keys.map((k) => (
                      <Badge key={k} color="error" variant="light" size="small">{axisLabel(k)}</Badge>
                    ))}
                  </div>
                ) : (
                  <div className="mt-1 text-success-base">{t("No drift found — all checked axes match the baseline.")}</div>
                )}
              </div>
            </div>
          )}
          {!hasResults && (
            <div className="mt-3 text-paragraph-xs text-text-soft-400">
              {snap?.checked === true && checkedCount === 0
                ? t("No running profiles in this project — start at least one, then run the check.")
                : t("No health snapshot yet — run the check while profiles are running.")}
            </div>
          )}
        </div>

        {snap?.profiles && snap.profiles.length > 0 && (
          <div className="flex flex-col gap-1.5">
            {snap.profiles.map((row) => {
              const open = expanded[row.profile_id];
              return (
                <div key={row.profile_id} className="rounded-lg bg-bg-white-0 px-3 py-2 ring-1 ring-inset ring-stroke-soft-200">
                  <button
                    type="button"
                    className="flex w-full items-center justify-between gap-2 bg-transparent text-left"
                    onClick={() => setExpanded((e) => ({ ...e, [row.profile_id]: !e[row.profile_id] }))}
                  >
                    <span className="truncate font-mono text-[11px] text-text-sub-600">{row.profile_id}</span>
                    <span className="flex shrink-0 items-center gap-2">
                      <span className="text-paragraph-xs text-text-soft-400">{row.keys_checked} keys</span>
                      <Badge color={scoreColor(row.score)} variant="light" size="small">{Math.round(row.score)}</Badge>
                      {row.diff_count > 0 && (
                        <Badge color="error" variant="light" size="small">{row.diff_count} ⚠</Badge>
                      )}
                    </span>
                  </button>
                  {open && (
                    <div className="mt-1.5 flex flex-col gap-1 border-t border-stroke-soft-200 pt-1.5">
                      {row.diffs.length === 0 ? (
                        <div className="text-paragraph-xs text-success-base">{t("No diffs")}</div>
                      ) : (
                        row.diffs.map((d, i) => (
                          <div key={i} className="rounded bg-bg-weak-50 px-2 py-1 text-[11px] text-text-sub-600">
                            <span className="font-medium text-text-strong-950">{axisLabel(d.key)}</span>
                            <span className="ml-1 font-mono text-[10px] text-text-soft-400">{d.key}</span>
                            <div className="text-text-soft-400">
                              {t("expected")}: <code>{d.expected}</code> · {t("actual")}: <code>{d.actual}</code>
                            </div>
                          </div>
                        ))
                      )}
                    </div>
                  )}
                </div>
              );
            })}
          </div>
        )}
        {snap?.errors && snap.errors.length > 0 && (
          <div className="rounded-lg bg-warning-alpha-10 p-2.5 text-paragraph-xs text-text-sub-600 ring-1 ring-inset ring-warning-alpha-24">
            {t("Profiles that could not be checked")}: {snap.errors.map((e) => e.profile_id).join(", ")}
          </div>
        )}
        {hasResults && score != null && (
          <div className="flex items-center gap-1 text-right">
            <RefreshIcon className="size-3 text-text-soft-400" />
            <span className="text-[11px] text-text-soft-400">{t("Auto-refresh on next check; baseline = majority vote per fingerprint axis.")}</span>
          </div>
        )}
      </div>
    </DialogModal>
  );
}

/** 指纹轴: 后端扁平 key → 可读中文名 (与 project_health.rs HEALTH_KEYS 对应)。 */
const FINGERPRINT_AXIS_NAMES: Record<string, string> = {
  "userAgent": "UA",
  "platform": "平台",
  "language": "语言",
  "timezone": "时区",
  "timezoneOffset": "时区偏移",
  "hardwareConcurrency": "CPU 核心数",
  "deviceMemory": "设备内存",
  "maxTouchPoints": "触控点",
  "screen.width": "屏幕宽度",
  "screen.height": "屏幕高度",
  "screen.colorDepth": "色彩深度",
  "canvas": "Canvas 指纹",
  "webgl.vendor": "WebGL 厂商",
  "webgl.renderer": "WebGL 渲染器",
  "webgl.version": "WebGL 版本",
  "audio": "音频指纹",
  "fonts": "字体列表",
  "webgpu.present": "WebGPU 存在性",
  "uaClientHintsHigh.architecture": "UA-Hints 架构",
  "uaClientHintsHigh.bitness": "UA-Hints 位数",
  "uaClientHintsHigh.platformVersion": "UA-Hints 平台版本",
};

function axisLabel(key: string): string {
  return FINGERPRINT_AXIS_NAMES[key] ?? key;
}

function fmt(ts: string): string {
  try {
    const d = new Date(ts);
    if (Number.isNaN(d.getTime())) return ts;
    const pad = (n: number) => String(n).padStart(2, "0");
    return `${pad(d.getMonth() + 1)}-${pad(d.getDate())} ${pad(d.getHours())}:${pad(d.getMinutes())}`;
  } catch {
    return ts;
  }
}
