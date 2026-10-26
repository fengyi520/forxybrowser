import { useCallback, useEffect, useState } from "react";
import { Button, DialogModal } from "@proxyshard/shardx-ui-kit";
import Badge from "../../shared/ui/Badge";
import { useT } from "../../shared/i18n";
import {
  projectsCacheClearProject,
  projectTrafficStatsReset,
  projectsCacheFiles,
  type ProjectCacheFiles,
  type ProjectStats,
} from "../../entities/projects";
import { confirmModal } from "../../shared/lib/confirm";
import { toast } from "../../shared/lib/toast";
import { RefreshIcon } from "../../shared/icons";

function fmtBytes(n: number): string {
  if (n >= 1024 * 1024) return `${(n / 1024 / 1024).toFixed(1)} MB`;
  if (n >= 1024) return `${(n / 1024).toFixed(1)} KB`;
  return `${n} B`;
}

const rate = (v: number | undefined) =>
  v == null ? "—" : `${(v * 100).toFixed(1)}%`;

/// 项目缓存: 共享 HTTP 缓存（--disk-cache-dir）的真实命中率（CDP
/// fromDiskCache 归因）、清空缓存与文件级查看。Chromium blockfile 格式没有
/// 可恢复的 URL —— 资源 URL 级的可见性在全局公共缓存条目里。
export function ProjectCacheDialog({
  project,
  onClose,
}: {
  project: ProjectStats;
  onClose: () => void;
}) {
  const t = useT();
  const [files, setFiles] = useState<ProjectCacheFiles | null>(null);
  const [loading, setLoading] = useState(false);

  const load = useCallback(async () => {
    setLoading(true);
    try {
      setFiles(await projectsCacheFiles(project.id));
    } catch (e) {
      toast.err(String(e));
    } finally {
      setLoading(false);
    }
  }, [project.id]);

  useEffect(() => {
    void load();
  }, [load]);

  /// 只重置流量统计（累计 + 最近一次快照），不动磁盘缓存 —— 口径修正后要一个
  /// 干净基线时用它，代价为零（缓存全留着）。
  const resetStats = async () => {
    const confirmed = await confirmModal({
      title: t("Reset traffic counters"),
      message: t("Zero the cumulative and last-run traffic counters for this project? Cached files stay on disk, so the next runs keep hitting."),
    });
    if (confirmed !== true) return;
    try {
      await projectTrafficStatsReset(project.id);
      toast.ok(t("Traffic counters reset"));
      await load();
    } catch (e) {
      toast.err(String(e));
    }
  };

  const clear = async () => {
    const confirmed = await confirmModal({
      title: t("Clear project cache"),
      message: t("Wipe the shared HTTP cache of every shard? Running windows block this; the cumulative hit-rate stats reset together with the files."),
      danger: true,
    });
    if (confirmed !== true) return;
    try {
      await projectsCacheClearProject(project.id);
      toast.ok(t("Project cache cleared"));
      await load();
    } catch (e) {
      toast.err(String(e));
    }
  };

  const http = project.http_cache;
  const running = project.running > 0;
  // 「本次运行」：优先本进程内未 flush 的会话，窗口关掉后回退到最近一次
  // 运行快照（backend 的 `current` 字段已做这件事）。没有运行记录时全 0。
  const cur = http?.current;
  const hasRun = !!cur && (cur.net_bytes > 0 || cur.saved_bytes > 0);
  // 流量构成：大项在前（Script/CSS 能靠缓存压，Document/XHR 只能靠少请求）。
  const typeRows = Object.entries(cur?.net_by_type ?? {}).sort((a, b) => b[1] - a[1]);

  return (
    <DialogModal
      open
      onClose={onClose}
      title={t("Project cache")}
      cancelLabel={t("Close")}
      onCancel={onClose}
    >
      <div className="flex flex-col gap-3 py-4">
        {/* 命中统计（累计 + 本会话合并视图） */}
        <div className="rounded-lg bg-bg-weak-50 p-3 ring-1 ring-inset ring-stroke-soft-200">
          <div className="flex items-baseline justify-between gap-3">
            <div className="text-label-sm font-medium text-text-strong-950">{project.name}</div>
            <Button
              variant="neutral" mode="stroke" size="xsmall"
              leftIcon={<RefreshIcon className="size-3.5" />}
              isLoading={loading}
              onClick={() => void load()}
            >
              {t("Refresh")}
            </Button>
          </div>
          <div className="mt-2 grid grid-cols-2 gap-2 sm:grid-cols-3">
            <div className="rounded-lg bg-bg-white-0 px-3 py-2 ring-1 ring-inset ring-stroke-soft-200">
              <div className="text-subheading-2xs text-text-soft-400">{t("Hit rate")}</div>
              <div className="mt-0.5 text-label-sm font-semibold tabular-nums text-success-base">
                {rate(http?.hit_rate)}
              </div>
            </div>
            <div className="rounded-lg bg-bg-white-0 px-3 py-2 ring-1 ring-inset ring-stroke-soft-200">
              <div className="text-subheading-2xs text-text-soft-400">{t("Disk hits")}</div>
              <div className="mt-0.5 text-label-sm font-semibold tabular-nums text-text-strong-950">
                {http?.hits ?? 0}
              </div>
            </div>
            <div className="rounded-lg bg-bg-white-0 px-3 py-2 ring-1 ring-inset ring-stroke-soft-200">
              <div className="text-subheading-2xs text-text-soft-400">{t("Memory hits")}</div>
              <div className="mt-0.5 text-label-sm font-semibold tabular-nums text-text-strong-950">
                {http?.mem_hits ?? 0}
              </div>
            </div>
            <div className="rounded-lg bg-bg-white-0 px-3 py-2 ring-1 ring-inset ring-stroke-soft-200">
              <div className="text-subheading-2xs text-text-soft-400">{t("Public cache hits")}</div>
              <div className="mt-0.5 text-label-sm font-semibold tabular-nums text-text-strong-950">
                {http?.public_hits ?? 0}
              </div>
            </div>
            <div className="rounded-lg bg-bg-white-0 px-3 py-2 ring-1 ring-inset ring-stroke-soft-200">
              <div className="text-subheading-2xs text-text-soft-400">{t("Misses")}</div>
              <div className="mt-0.5 text-label-sm font-semibold tabular-nums text-text-strong-950">
                {http?.misses ?? 0}
              </div>
            </div>
            <div className="rounded-lg bg-bg-white-0 px-3 py-2 ring-1 ring-inset ring-stroke-soft-200">
              <div className="text-subheading-2xs text-text-soft-400">{t("Traffic used (total)")}</div>
              <div className="mt-0.5 text-label-sm font-semibold tabular-nums text-text-strong-950">
                {http ? fmtBytes(http.net_bytes ?? 0) : "—"}
              </div>
            </div>
            <div className="rounded-lg bg-bg-white-0 px-3 py-2 ring-1 ring-inset ring-stroke-soft-200">
              <div className="text-subheading-2xs text-text-soft-400">{t("Traffic saved (total)")}</div>
              <div className="mt-0.5 text-label-sm font-semibold tabular-nums text-success-base">
                {http ? fmtBytes(http.saved_bytes ?? 0) : "—"}
              </div>
            </div>
          </div>
          <p className="m-0 mt-2 text-paragraph-xs text-text-soft-400">
            {t("Whitelisted CDN assets are served by the launcher's global public cache before the engine's own HTTP cache ever sees them — those land under Public cache hits, which is why Disk hits can stay at 0 while the effective hit rate is high.")}
          </p>
        </div>

        {/* 本次运行流量：一个窗口跑一次实际消耗了多少、省下了多少 */}
        <div className="rounded-lg bg-bg-weak-50 p-3 ring-1 ring-inset ring-stroke-soft-200">
          <div className="flex items-baseline justify-between gap-3">
            <div className="text-label-sm font-medium text-text-strong-950">{t("This run")}</div>
            {cur?.ended_at ? (
              <span className="text-paragraph-xs text-text-soft-400">
                {new Date(cur.ended_at).toLocaleString()}
              </span>
            ) : (
              <span className="text-paragraph-xs text-text-soft-400">
                {running ? t("running now") : t("No run recorded yet")}
              </span>
            )}
          </div>
          <div className="mt-2 grid grid-cols-3 gap-2">
            <div className="rounded-lg bg-bg-white-0 px-3 py-2 ring-1 ring-inset ring-stroke-soft-200">
              <div className="text-subheading-2xs text-text-soft-400">{t("Traffic used")}</div>
              <div className="mt-0.5 text-label-sm font-semibold tabular-nums text-text-strong-950">
                {hasRun ? fmtBytes(cur!.net_bytes) : "—"}
              </div>
            </div>
            <div className="rounded-lg bg-bg-white-0 px-3 py-2 ring-1 ring-inset ring-stroke-soft-200">
              <div className="text-subheading-2xs text-text-soft-400">{t("Traffic saved")}</div>
              <div className="mt-0.5 text-label-sm font-semibold tabular-nums text-success-base">
                {hasRun ? fmtBytes(cur!.saved_bytes) : "—"}
              </div>
            </div>
            <div className="rounded-lg bg-bg-white-0 px-3 py-2 ring-1 ring-inset ring-stroke-soft-200">
              <div className="text-subheading-2xs text-text-soft-400">{t("Without cache")}</div>
              <div className="mt-0.5 text-label-sm font-semibold tabular-nums text-text-sub-600">
                {hasRun ? fmtBytes(cur!.would_be_bytes) : "—"}
              </div>
            </div>
          </div>
          {/* 流量构成：静态大头能靠缓存压，动态大头只能靠少请求——不分解
              看不出下一步该往哪优化（谁在吃流量）。 */}
          {hasRun && typeRows.length > 0 && (
            <div className="mt-2 flex flex-wrap items-center gap-1.5">
              <span className="text-subheading-2xs text-text-soft-400">
                {t("Traffic used by type")}:
              </span>
              {typeRows.map(([rt, bytes]) => (
                <span
                  key={rt}
                  className="rounded-full bg-bg-white-0 px-2 py-0.5 text-[11px] tabular-nums text-text-sub-600 ring-1 ring-inset ring-stroke-soft-200"
                >
                  {rt} {fmtBytes(bytes)}
                </span>
              ))}
            </div>
          )}
          <p className="m-0 mt-2 text-paragraph-xs text-text-soft-400">
            {t("Traffic used = bytes that actually crossed the network this run. Traffic saved = bytes the caches kept off the wire (disk, memory and the global public cache). Without cache = the sum of the two.")}
          </p>
        </div>

        {/* 只重置统计（不动缓存） */}
        <div className="flex items-center justify-between gap-3 rounded-lg bg-bg-weak-50 p-3 ring-1 ring-inset ring-stroke-soft-200">
          <div className="text-paragraph-xs text-text-sub-600">
            {t("Counters only: zero the cumulative and last-run traffic numbers, keep every cached file.")}
          </div>
          <Button variant="neutral" mode="stroke" size="xsmall" onClick={() => void resetStats()}>
            {t("Reset traffic counters")}
          </Button>
        </div>

        {/* 清空 */}
        <div className="flex items-center justify-between gap-3 rounded-lg bg-error-alpha-10 p-3 ring-1 ring-inset ring-error-alpha-24">
          <div className="text-paragraph-xs text-text-sub-600">
            {running
              ? t("Close the running windows of this project first to clear its cache.")
              : t("Cache files are re-created on the next launch.")}
          </div>
          <Button
            variant="primary" mode="filled" size="xsmall"
            disabled={running || loading}
            onClick={() => void clear()}
          >
            {t("Clear project cache")}
          </Button>
        </div>

        {/* 文件列表 */}
        <div className="flex flex-col gap-1.5">
          <div className="flex items-center justify-between text-subheading-2xs font-medium text-text-soft-400">
            <span>{t("Cache files")}</span>
            {files && (
              <span className="tabular-nums">
                {files.count} · {fmtBytes(files.total_bytes)}
              </span>
            )}
          </div>
          {!files ? (
            <div className="rounded-lg bg-bg-weak-50 px-3 py-4 text-center text-paragraph-xs text-text-soft-400">
              {t("Loading…")}
            </div>
          ) : files.files.length === 0 ? (
            <div className="rounded-lg bg-bg-weak-50 px-3 py-4 text-center text-paragraph-xs text-text-soft-400">
              {t("Cache is empty — launch a profile of this project to warm it up.")}
            </div>
          ) : (
            <div className="flex max-h-64 flex-col gap-1 overflow-y-auto">
              {files.files.slice(0, 300).map((f) => (
                <div
                  key={f.path}
                  className="flex items-center justify-between gap-2 rounded-lg bg-bg-weak-50 px-3 py-1.5"
                >
                  <div className="flex min-w-0 items-center gap-2">
                    {f.shard && (
                      <Badge color="gray" variant="light" size="small">{f.shard}</Badge>
                    )}
                    <span className="truncate font-mono text-[11px] text-text-strong-950" title={f.path}>
                      {f.path}
                    </span>
                  </div>
                  <div className="flex shrink-0 items-center gap-2 text-paragraph-xs tabular-nums text-text-soft-400">
                    {f.modified && (
                      <span>{new Date(f.modified * 1000).toLocaleString()}</span>
                    )}
                    <span className="text-text-strong-950">{fmtBytes(f.bytes)}</span>
                  </div>
                </div>
              ))}
              {files.files.length > 300 && (
                <div className="px-3 py-1 text-center text-paragraph-xs text-text-soft-400">
                  {t("Showing the 300 largest files — the full list is in the data folder.")}
                </div>
              )}
            </div>
          )}
          <p className="m-0 text-paragraph-xs text-text-soft-400">
            {t("These are Chromium engine cache files (blockfile) — URLs are not recoverable here. Public CDN asset URLs live in the global cache entries.")}
          </p>
        </div>
      </div>
    </DialogModal>
  );
}
