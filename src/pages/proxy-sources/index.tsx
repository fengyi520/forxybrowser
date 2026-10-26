import { useEffect, useMemo, useState } from "react";
import { Button, DialogModal } from "@proxyshard/shardx-ui-kit";
import {
  Badge,
  CardHead,
  EmptyState,
  Metric,
  PageHead,
  Panel,
  StatsRow,
  Topbar,
} from "../../shared/ui";
import { AddIcon, DeleteIcon, EditIcon, RefreshIcon, RouteIcon, TimerIcon } from "../../shared/icons";
import { useT } from "../../shared/i18n";
import { skippedText } from "../../shared/i18n/backend";
import { useStoreChanged } from "../../shared/hooks/useStoreChanged";
import {
  SUB_FORMAT_LABELS,
  emptySubscription,
  useProxySources,
  type Subscription,
} from "../../entities/proxy-sources";
import { SourceEditor } from "./SourceEditor";
import { HealthBoard } from "./HealthBoard";

/// Proxy sources and node health (代理订阅源与健康).
///
/// Two halves of the same job. The top half answers "where do my proxies come
/// from": a subscription is refreshed, diffed against the store and reported on
/// — including the nodes it could not use, and why. The bottom half answers
/// "are they still alive": a verdict per node, with the parked ones excluded
/// from every pool rotation.
export function ProxySourcesPage() {
  const t = useT();
  const init = useProxySources((s) => s.init);
  const reload = useProxySources((s) => s.reload);
  const installEvents = useProxySources((s) => s.installEvents);
  const subs = useProxySources((s) => s.subs);
  const proxies = useProxySources((s) => s.proxies);
  const healthStats = useProxySources((s) => s.healthStats);
  const search = useProxySources((s) => s.search);
  const setSearch = useProxySources((s) => s.setSearch);
  const setEditing = useProxySources((s) => s.setEditing);
  const editing = useProxySources((s) => s.editing);
  const refreshing = useProxySources((s) => s.refreshing);
  const refreshAll = useProxySources((s) => s.refreshAll);

  useEffect(() => {
    void init();
    const un = installEvents();
    return un;
  }, [init, installEvents]);
  useStoreChanged(reload);

  const imported = useMemo(
    () => proxies.filter((p) => p.source_id).length,
    [proxies],
  );

  const unsupported = useMemo(
    () => subs.reduce((n, s) => n + s.skipped.length, 0),
    [subs],
  );

  return (
    <section className="flex flex-col">
      <Topbar crumbs={["Network", "Proxy sources"]} search={search} onSearch={setSearch} />
      <PageHead
        title={t("Proxy sources & health")}
        description={t("Import nodes from subscriptions — plain lists, Base64 blobs, Clash configs or share links — and keep a live verdict on every exit. Parked nodes are skipped by every pool rotation until they answer again.")}
        actions={
          <div className="flex items-center gap-2">
            <Button
              variant="neutral"
              mode="stroke"
              size="small"
              leftIcon={<RefreshIcon className="size-4" />}
              disabled={subs.length === 0 || Object.keys(refreshing).length > 0}
              onClick={() => void refreshAll()}
            >
              {t("Refresh all")}
            </Button>
            <Button
              variant="primary"
              mode="filled"
              size="small"
              leftIcon={<AddIcon className="size-4" />}
              onClick={() => setEditing(emptySubscription())}
            >
              {t("New source")}
            </Button>
          </div>
        }
      />

      <StatsRow cols={5}>
        <Metric label={t("Sources")} value={String(subs.length)} />
        <Metric label={t("Imported nodes")} value={String(imported)} accent />
        <Metric label={t("Healthy")} value={String(healthStats.healthy)} />
        <Metric label={t("Parked")} value={String(healthStats.isolated)} />
        <Metric label={t("Unsupported nodes")} value={String(unsupported)} />
      </StatsRow>

      <SourceTable />

      <div className="mt-5">
        <HealthBoard />
      </div>

      {editing && <SourceEditor initial={editing} onClose={() => setEditing(null)} />}
    </section>
  );
}

function SourceTable() {
  const t = useT();
  const subs = useProxySources((s) => s.subs);
  const search = useProxySources((s) => s.search);
  const refreshing = useProxySources((s) => s.refreshing);
  const refresh = useProxySources((s) => s.refresh);
  const remove = useProxySources((s) => s.remove);
  const setEditing = useProxySources((s) => s.setEditing);
  const [skippedFor, setSkippedFor] = useState<Subscription | null>(null);

  const rows = useMemo(() => {
    const q = search.trim().toLowerCase();
    if (!q) return subs;
    return subs.filter(
      (s) =>
        s.name.toLowerCase().includes(q) ||
        s.url.toLowerCase().includes(q) ||
        s.format.includes(q),
    );
  }, [subs, search]);

  return (
    <Panel>
      <CardHead
        title={t("Subscriptions")}
        count={rows.length}
        hint={t("the source owns the nodes it imported, and only those")}
      />
      {rows.length === 0 ? (
        <EmptyState
          icon={<RouteIcon className="size-5" />}
          title={t("No sources yet")}
          description={t("Paste a subscription URL or a list of nodes. Refreshing diffs the result against the pool, so a node that disappears upstream is retired here too.")}
        />
      ) : (
        <div className="overflow-x-auto">
          <table className="w-full border-collapse text-left">
            <thead>
              <tr className="border-b border-stroke-soft-200 text-paragraph-xs text-text-soft-400">
                <th className="px-3 py-2 font-medium">{t("Source")}</th>
                <th className="px-3 py-2 font-medium">{t("Format")}</th>
                <th className="px-3 py-2 font-medium">{t("Nodes")}</th>
                <th className="px-3 py-2 font-medium">{t("Last refresh")}</th>
                <th className="px-3 py-2 font-medium">{t("Auto")}</th>
                <th className="px-3 py-2 text-right font-medium">{t("Actions")}</th>
              </tr>
            </thead>
            <tbody>
              {rows.map((sub) => {
                const busy = !!refreshing[sub.id];
                return (
                  <tr key={sub.id} className="border-b border-stroke-soft-200 last:border-0 hover:bg-bg-weak-50">
                    <td className="max-w-[320px] px-3 py-2 align-top">
                      <div className="flex flex-col">
                        <span className="truncate text-label-xs text-text-strong-950">{sub.name}</span>
                        <span className="truncate text-paragraph-xs text-text-soft-400" title={sub.url}>
                          {sub.url || t("(pasted nodes)")}
                        </span>
                        {sub.last_error && (
                          <span className="mt-0.5 truncate text-[11px] text-[var(--color-error)]" title={sub.last_error}>
                            {sub.last_error}
                          </span>
                        )}
                      </div>
                    </td>
                    <td className="px-3 py-2 align-top">
                      <Badge color="gray" variant="lighter" size="small">
                        {SUB_FORMAT_LABELS[sub.format]}
                      </Badge>
                    </td>
                    <td className="px-3 py-2 align-top text-paragraph-xs text-text-sub-600">
                      <span className="font-medium text-text-strong-950">{sub.usable_count}</span>
                      {sub.skipped.length > 0 && (
                        <button
                          type="button"
                          className="ml-1 text-[var(--color-warning)] underline decoration-dotted"
                          onClick={() => setSkippedFor(sub)}
                        >
                          +{sub.skipped.length} {t("unusable")}
                        </button>
                      )}
                      {sub.last_status === "ok" && (
                        <div className="mt-0.5 text-text-soft-400">
                          +{sub.last_added} ~{sub.last_updated} −{sub.last_removed}
                        </div>
                      )}
                    </td>
                    <td className="px-3 py-2 align-top text-paragraph-xs text-text-sub-600">
                      {sub.last_refresh_at ? shortStamp(sub.last_refresh_at) : t("never")}
                    </td>
                    <td className="px-3 py-2 align-top text-paragraph-xs text-text-sub-600">
                      {sub.interval_secs > 0
                        ? t("every {n}s", { n: sub.interval_secs })
                        : t("manual")}
                    </td>
                    <td className="px-3 py-2 align-top">
                      <div className="flex items-center justify-end gap-1">
                        <Button
                          variant="neutral"
                          mode="ghost"
                          size="xsmall"
                          disabled={busy}
                          aria-label={t("Refresh now")}
                          onClick={() => void refresh(sub.id)}
                        >
                          {busy ? <TimerIcon className="size-4 animate-spin" /> : <RefreshIcon className="size-4" />}
                        </Button>
                        <Button
                          variant="neutral"
                          mode="ghost"
                          size="xsmall"
                          aria-label={t("Edit")}
                          onClick={() => setEditing(sub)}
                        >
                          <EditIcon className="size-4" />
                        </Button>
                        <Button
                          variant="neutral"
                          mode="ghost"
                          size="xsmall"
                          aria-label={t("Delete")}
                          onClick={() => void remove(sub.id)}
                        >
                          <DeleteIcon className="size-4" />
                        </Button>
                      </div>
                    </td>
                  </tr>
                );
              })}
            </tbody>
          </table>
        </div>
      )}

      {skippedFor && (
        <DialogModal
          open
          onClose={() => setSkippedFor(null)}
          title={t("Nodes this build cannot launch")}
          cancelLabel={t("Close")}
          onCancel={() => setSkippedFor(null)}
          maxWidthClassName="max-w-2xl"
        >
          <div className="flex max-h-[60vh] flex-col gap-2 overflow-y-auto py-4">
            <p className="text-paragraph-xs text-text-sub-600">
              {t("The launcher hands Chromium a single proxy-server value, so encrypted protocols need a local relay (xray / sing-box) that this build does not ship. These nodes were parsed and counted rather than silently dropped.")}
            </p>
            {skippedFor.skipped.map((node, i) => (
              <div key={`${node.scheme}-${i}`} className="rounded-lg bg-bg-weak-50 px-3 py-2">
                <div className="flex items-center gap-2">
                  <Badge color="warning" variant="lighter" size="small">
                    {node.scheme}
                  </Badge>
                  <span className="truncate text-label-xs text-text-strong-950">{node.name || "—"}</span>
                </div>
                <p className="mt-1 text-[11px] text-text-sub-600">{skippedText(node)}</p>
              </div>
            ))}
          </div>
        </DialogModal>
      )}
    </Panel>
  );
}

/** `2026-09-24T05:11:00Z` → `09-24 05:11`. */
export function shortStamp(iso: string): string {
  const d = new Date(iso);
  if (Number.isNaN(d.getTime())) return iso;
  const pad = (n: number) => String(n).padStart(2, "0");
  return `${pad(d.getMonth() + 1)}-${pad(d.getDate())} ${pad(d.getHours())}:${pad(d.getMinutes())}`;
}
