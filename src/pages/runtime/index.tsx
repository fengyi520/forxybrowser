import { useCallback, useEffect, useMemo, useState } from "react";
import { Button } from "@proxyshard/shardx-ui-kit";
import { Topbar } from "../../shared/ui/Topbar";
import { Metric } from "../../shared/ui/Metric";
import { EmptyState, LoadError } from "../../shared/ui";
import { useT } from "../../shared/i18n";
import { fmtUptime } from "../../shared/lib/utils";
import { toast } from "../../shared/model/toast";
import {
  batchStop,
  processKill,
  processList,
  profileList,
  type ProfileMeta,
  type RunningProfile,
} from "../../entities/profile";
import { useNav } from "../../shared/model/navigation";

/// 运行工作台：把当前真正打开的引擎实例集中到一页，补上批量停止、
/// 单窗口停止、CDP 端点复制与异常退出后的“清理残留”。
export function RuntimePage() {
  const t = useT();
  const setSection = useNav((s) => s.setSection);
  const [running, setRunning] = useState<RunningProfile[]>([]);
  const [profiles, setProfiles] = useState<ProfileMeta[]>([]);
  const [loading, setLoading] = useState(true);
  const [error, setError] = useState<string | null>(null);
  const [busy, setBusy] = useState<Set<string>>(new Set());

  const refresh = useCallback(async () => {
    try {
      const [list, meta] = await Promise.all([processList(), profileList()]);
      setRunning(list);
      setProfiles(meta);
      setError(null);
    } catch (e) {
      setError(String(e));
    } finally {
      setLoading(false);
    }
  }, []);

  useEffect(() => { void refresh(); }, [refresh]);
  useEffect(() => {
    const poll = setInterval(() => void refresh(), 3000);
    return () => { clearInterval(poll); };
  }, [refresh]);

  const metaById = useMemo(() => new Map(profiles.map((p) => [p.id, p])), [profiles]);

  const stopOne = async (id: string) => {
    setBusy((prev) => new Set(prev).add(id));
    try {
      await processKill(id);
      toast.ok(t("Window stopped"));
      await refresh();
    } catch (e) {
      toast.err(String(e));
    } finally {
      setBusy((prev) => { const next = new Set(prev); next.delete(id); return next; });
    }
  };

  const stopAll = async () => {
    if (running.length === 0) return;
    const ids = running.map((r) => r.profile_id);
    setBusy(new Set(ids));
    try {
      const res = await batchStop(ids);
      if (res.stopped_count > 0) toast.ok(t("Stopped {n} windows", { n: res.stopped_count }));
      else toast.info(t("No windows were stopped"));
      await refresh();
    } catch (e) {
      toast.err(String(e));
    } finally {
      setBusy(new Set());
    }
  };

  const copyCdp = async (url: string) => {
    try {
      await navigator.clipboard.writeText(url);
      toast.ok(t("Copied CDP endpoint"));
    } catch (e) {
      toast.err(String(e));
    }
  };

  const totalUptime = running.reduce((acc, r) => acc + r.uptime_ms, 0);

  return (
    <section className="flex flex-col">
      <Topbar crumbs={["Workspace", "Running"]} />
      <div className="mb-5 grid grid-cols-3 gap-3">
        <Metric label={t("Running windows")} value={String(running.length)} accent />
        <Metric label={t("Total uptime")} value={fmtUptime(totalUptime)} />
        <Metric label={t("Tracked profiles")} value={String(profiles.length)} />
      </div>
      <div className="mb-3.5 flex items-end justify-between gap-4">
        <div>
          <h1 className="m-0 text-title-h5 text-text-strong-950">{t("Running")}</h1>
          <p className="mt-1 max-w-[520px] text-paragraph-xs text-text-soft-400">
            {t("Every engine instance this launcher currently owns. Stop a window here, or copy its CDP endpoint for automation.")}
          </p>
        </div>
        <div className="flex items-center gap-2">
          <Button
            variant="neutral"
            mode="stroke"
            size="small"
            onClick={() => void refresh()}
          >
            {t("Refresh")}
          </Button>
          <Button
            variant="error"
            mode="stroke"
            size="small"
            disabled={running.length === 0}
            onClick={() => void stopAll()}
          >
            {t("Stop all")}
          </Button>
        </div>
      </div>

      {error && (
        <LoadError
          className="mb-3"
          message={error}
          onRetry={() => void refresh()}
        />
      )}

      <div className="overflow-hidden rounded-8 bg-bg-white-0 shadow-[var(--shadow-xs)] ring-1 ring-inset ring-stroke-soft-200">
        <div className="grid grid-cols-[minmax(160px,1.4fr)_100px_90px_110px_100px_92px_72px] items-center gap-3 border-b border-stroke-soft-200 bg-bg-weak-50 px-4 py-2.5 text-subheading-2xs text-text-soft-400">
          <div>{t("Name")}</div>
          <div>{t("Status")}</div>
          <div>{t("PID")}</div>
          <div>{t("Uptime")}</div>
          <div>{t("CDP")}</div>
          <div></div>
          <div></div>
        </div>
        {running.map((r) => {
          const meta = metaById.get(r.profile_id);
          const cdpUrl = r.cdp?.http_url || r.cdp?.web_socket_debugger_url || '';
          return (
            <div key={r.profile_id} className="grid grid-cols-[minmax(160px,1.4fr)_100px_90px_110px_100px_92px_72px] items-center gap-3 border-t border-stroke-soft-200 px-4 py-2.5 text-label-xs text-text-strong-950 first:border-t-0">
              <div className="min-w-0 truncate">{meta?.name || r.profile_id.slice(0, 8)}</div>
              <div><span className="inline-flex items-center gap-1.5 text-label-xs text-success-base"><span className="size-1.5 rounded-full bg-success-base" />{t("Running")}</span></div>
              <div className="font-mono text-text-sub-600">{r.pid}</div>
              <div>{fmtUptime(r.uptime_ms)}</div>
              <div className="min-w-0">
                {r.cdp?.port && cdpUrl ? (
                  <button
                    type="button"
                    className="cursor-pointer border-0 bg-transparent p-0 font-mono text-primary-base hover:underline"
                    title={cdpUrl}
                    onClick={() => void copyCdp(cdpUrl)}
                  >
                    :{r.cdp.port}
                  </button>
                ) : (
                  <span className="text-text-soft-400">{t("—")}</span>
                )}
              </div>
              <div className="flex justify-end">
                <Button
                  variant="neutral"
                  mode="stroke"
                  size="xsmall"
                  isLoading={busy.has(r.profile_id)}
                  onClick={() => void stopOne(r.profile_id)}
                >
                  {t("Stop")}
                </Button>
              </div>
              <div className="flex justify-end">
                <Button
                  variant="neutral"
                  mode="stroke"
                  size="xsmall"
                  onClick={() => setSection("browsers")}
                >
                  {t("Open")}
                </Button>
              </div>
            </div>
          );
        })}
        {!loading && !error && running.length === 0 && (
          <EmptyState
            title={t("No windows running")}
            description={t("Start a profile on the Browsers page and it appears here with its PID, uptime and CDP endpoint.")}
            action={(
              <Button variant="primary" mode="filled" size="small" onClick={() => setSection("browsers")}>
                {t("Go to Browsers")}
              </Button>
            )}
          />
        )}
        {loading && (
          <div className="px-6 py-10 text-center text-paragraph-xs text-text-soft-400">
            {t("Loading...")}
          </div>
        )}
      </div>
    </section>
  );
}