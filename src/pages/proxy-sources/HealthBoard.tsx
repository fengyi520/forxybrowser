import { useMemo, useState } from "react";
import { Button, Checkbox, DialogModal, Switch } from "@proxyshard/shardx-ui-kit";
import { Badge, CardHead, EmptyState, Panel, ToolbarRow } from "../../shared/ui";
import { Field } from "../../shared/ui/Field";
import { CheckCircleIcon, RefreshIcon, RestoreIcon, StopIcon } from "../../shared/icons";
import { useT } from "../../shared/i18n";
import {
  HEALTH_LABELS,
  useProxySources,
  type HealthState,
} from "../../entities/proxy-sources";
import { shortStamp } from "./index";

const STATE_COLOR: Record<HealthState, "success" | "error" | "warning" | "gray"> = {
  healthy: "success",
  failing: "warning",
  isolated: "error",
  unknown: "gray",
};

export function HealthBadge({ state }: { state: HealthState }) {
  const t = useT();
  return (
    <Badge color={STATE_COLOR[state]} variant="lighter" size="small" dot>
      {t(HEALTH_LABELS[state])}
    </Badge>
  );
}

/// The health board: one row per proxy, with its verdict, and the actions that
/// change it — probe now, or un-park a node the monitor gave up on.
///
/// Parked nodes are the interesting ones: they are excluded from every pool
/// rotation, so this is where a user comes to find out why a pool went dry.
export function HealthBoard() {
  const t = useT();
  const proxies = useProxySources((s) => s.proxies);
  const health = useProxySources((s) => s.health);
  const healthStats = useProxySources((s) => s.healthStats);
  const config = useProxySources((s) => s.config);
  const saveConfig = useProxySources((s) => s.saveConfig);
  const sweep = useProxySources((s) => s.sweep);
  const retry = useProxySources((s) => s.retry);
  const testSelection = useProxySources((s) => s.testSelection);
  const batch = useProxySources((s) => s.batch);
  const batchItems = useProxySources((s) => s.batchItems);

  const [stateFilter, setStateFilter] = useState<HealthState | "">("");
  const [selected, setSelected] = useState<string[]>([]);
  const [settingsOpen, setSettingsOpen] = useState(false);

  const recordFor = useMemo(() => {
    const map = new Map(health.map((h) => [h.proxy_id, h]));
    return (id: string) => map.get(id);
  }, [health]);

  const rows = useMemo(() => {
    const list = proxies.map((p) => ({
      proxy: p,
      rec: recordFor(p.id),
    }));
    const filtered = stateFilter
      ? list.filter((r) => (r.rec?.state ?? "unknown") === stateFilter)
      : list;
    // Worst first: a parked node is the one worth looking at.
    // Worst first: a parked node is the one worth looking at.
    const rank: Record<HealthState, number> = { isolated: 0, failing: 1, unknown: 2, healthy: 3 };
    return filtered.sort((a, b) => {
      const ra = rank[(a.rec?.state ?? "unknown") as HealthState] ?? 2;
      const rb = rank[(b.rec?.state ?? "unknown") as HealthState] ?? 2;
      if (ra !== rb) return ra - rb;
      return (a.proxy.name || a.proxy.host).localeCompare(b.proxy.name || b.proxy.host);
    });
  }, [proxies, recordFor, stateFilter]);

  const allSelected = rows.length > 0 && rows.every((r) => selected.includes(r.proxy.id));

  return (
    <Panel>
      <CardHead
        title={t("Node health")}
        count={rows.length}
        hint={
          healthStats.last_sweep_at
            ? t("last sweep {when}", { when: shortStamp(healthStats.last_sweep_at) })
            : t("no sweep yet")
        }
        actions={
          <div className="flex items-center gap-2">
            <Button
              variant="neutral"
              mode="stroke"
              size="xsmall"
              leftIcon={<RefreshIcon className="size-4" />}
              onClick={() => void sweep()}
            >
              {t("Probe now")}
            </Button>
            <Button
              variant="neutral"
              mode="stroke"
              size="xsmall"
              onClick={() => setSettingsOpen(true)}
            >
              {t("Monitor settings")}
            </Button>
          </div>
        }
      />

      <ToolbarRow className="px-3 pt-3">
        <div className="flex items-center gap-1">
          {(["", "isolated", "failing", "healthy", "unknown"] as const).map((s) => {
            const n =
              s === ""
                ? healthStats.total
                : s === "isolated"
                  ? healthStats.isolated
                  : s === "failing"
                    ? healthStats.failing
                    : s === "healthy"
                      ? healthStats.healthy
                      : healthStats.unknown;
            return (
              <Button
                key={s || "all"}
                variant={stateFilter === s ? "primary" : "neutral"}
                mode={stateFilter === s ? "filled" : "stroke"}
                size="xsmall"
                onClick={() => setStateFilter(s as HealthState | "")}
              >
                {s === "" ? t("All") : t(HEALTH_LABELS[s as HealthState])} · {n}
              </Button>
            );
          })}
        </div>
        <div className="ml-auto flex items-center gap-2">
          {batch && batch.total > 0 && (
            <span className="text-paragraph-xs text-text-sub-600">
              {t("testing {done}/{total} — {ok} ok, {failed} failed", {
                done: batch.done,
                total: batch.total,
                ok: batch.ok,
                failed: batch.failed,
              })}
            </span>
          )}
          <Button
            variant="neutral"
            mode="stroke"
            size="xsmall"
            disabled={selected.length === 0}
            leftIcon={<CheckCircleIcon className="size-4" />}
            onClick={() => void testSelection(selected)}
          >
            {t("Test selected")}
          </Button>
        </div>
      </ToolbarRow>

      {rows.length === 0 ? (
        <EmptyState
          icon={<CheckCircleIcon className="size-5" />}
          title={t("No proxies to watch")}
          description={t("Once a source imports nodes, or you add proxies by hand, the monitor probes them on a cadence and parks the ones that stop answering.")}
        />
      ) : (
        <div className="overflow-x-auto">
          <table className="w-full border-collapse text-left">
            <thead>
              <tr className="border-b border-stroke-soft-200 text-paragraph-xs text-text-soft-400">
                <th className="w-8 px-3 py-2">
                  <Checkbox
                    checked={allSelected}
                    onChange={(e) => setSelected(e.target.checked ? rows.map((r) => r.proxy.id) : [])}
                  />
                </th>
                <th className="px-3 py-2 font-medium">{t("Proxy")}</th>
                <th className="px-3 py-2 font-medium">{t("State")}</th>
                <th className="px-3 py-2 font-medium">{t("Latency")}</th>
                <th className="px-3 py-2 font-medium">{t("Failures")}</th>
                <th className="px-3 py-2 font-medium">{t("Last error")}</th>
                <th className="px-3 py-2 text-right font-medium">{t("Actions")}</th>
              </tr>
            </thead>
            <tbody>
              {rows.map(({ proxy, rec }) => {
                const state = rec?.state ?? "unknown";
                const result = batchItems.find((i) => i.proxy_id === proxy.id);
                return (
                  <tr key={proxy.id} className="border-b border-stroke-soft-200 last:border-0 hover:bg-bg-weak-50">
                    <td className="px-3 py-2 align-top">
                      <Checkbox
                        checked={selected.includes(proxy.id)}
                        onChange={() =>
                          setSelected((prev) =>
                            prev.includes(proxy.id)
                              ? prev.filter((x) => x !== proxy.id)
                              : [...prev, proxy.id],
                          )
                        }
                      />
                    </td>
                    <td className="max-w-[240px] px-3 py-2 align-top">
                      <div className="flex flex-col">
                        <span className="truncate text-label-xs text-text-strong-950">
                          {proxy.name || `${proxy.host}:${proxy.port}`}
                        </span>
                        <span className="truncate text-paragraph-xs text-text-soft-400">
                          {proxy.kind} · {proxy.host}:{proxy.port}
                          {proxy.country ? ` · ${proxy.country.toUpperCase()}` : ""}
                        </span>
                      </div>
                    </td>
                    <td className="px-3 py-2 align-top">
                      <HealthBadge state={state} />
                      {rec?.last_check_at && (
                        <div className="mt-0.5 text-[11px] text-text-soft-400">
                          {shortStamp(rec.last_check_at)}
                        </div>
                      )}
                    </td>
                    <td className="px-3 py-2 align-top text-paragraph-xs text-text-sub-600">
                      {result?.latency_ms != null
                        ? `${result.latency_ms} ms`
                        : rec?.latency_ms != null
                          ? `${rec.latency_ms} ms`
                          : "—"}
                    </td>
                    <td className="px-3 py-2 align-top text-paragraph-xs text-text-sub-600">
                      {rec ? `${rec.consecutive_failures} / ${rec.checks}` : "—"}
                    </td>
                    <td className="max-w-[220px] px-3 py-2 align-top">
                      <span className="text-paragraph-xs text-text-sub-600" title={rec?.last_error ?? ""}>
                        {truncate(result?.error || rec?.last_error || "—", 70)}
                      </span>
                    </td>
                    <td className="px-3 py-2 align-top">
                      <div className="flex items-center justify-end gap-1">
                        <Button
                          variant="neutral"
                          mode="ghost"
                          size="xsmall"
                          leftIcon={<RestoreIcon className="size-4" />}
                          onClick={() => void retry(proxy.id)}
                        >
                          {state === "isolated" ? t("Un-park") : t("Retry")}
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

      {settingsOpen && (
        <MonitorSettings
          initial={config}
          onClose={() => setSettingsOpen(false)}
          onSave={async (cfg) => {
            await saveConfig(cfg);
            setSettingsOpen(false);
          }}
        />
      )}
    </Panel>
  );
}

function MonitorSettings({
  initial,
  onClose,
  onSave,
}: {
  initial: ReturnType<typeof useProxySources.getState>["config"];
  onClose: () => void;
  onSave: (cfg: ReturnType<typeof useProxySources.getState>["config"]) => Promise<void>;
}) {
  const t = useT();
  const [cfg, setCfg] = useState(initial);
  const patch = (p: Partial<typeof cfg>) => setCfg((c) => ({ ...c, ...p }));

  return (
    <DialogModal
      open
      onClose={onClose}
      title={t("Monitor settings")}
      confirmLabel={t("Save")}
      onConfirm={() => void onSave(cfg)}
      cancelLabel={t("Cancel")}
      onCancel={onClose}
      maxWidthClassName="max-w-xl"
    >
      <div className="flex flex-col gap-3 py-4">
        <Switch
          label={t("Watch proxies in the background")}
          checked={cfg.enabled}
          onChange={(on) => patch({ enabled: on })}
        />
        <div className="grid grid-cols-2 gap-3">
          <Field
            label={t("Sweep interval (seconds)")}
            type="number"
            value={String(cfg.interval_secs)}
            onChange={(v) => patch({ interval_secs: num(v, 300) })}
          />
          <Field
            label={t("Probe timeout (seconds)")}
            type="number"
            value={String(cfg.timeout_secs)}
            onChange={(v) => patch({ timeout_secs: num(v, 12) })}
          />
          <Field
            label={t("Park after N failures")}
            type="number"
            value={String(cfg.isolate_after)}
            onChange={(v) => patch({ isolate_after: num(v, 3) })}
          />
          <Field
            label={t("Recover after N successes")}
            type="number"
            value={String(cfg.recover_after)}
            onChange={(v) => patch({ recover_after: num(v, 1) })}
          />
          <Field
            label={t("Probes at once")}
            type="number"
            value={String(cfg.concurrency)}
            onChange={(v) => patch({ concurrency: num(v, 8) })}
          />
          <Field
            label={t("Re-probe parked every N sweeps")}
            type="number"
            value={String(cfg.isolated_every)}
            onChange={(v) => patch({ isolated_every: num(v, 6) })}
          />
        </div>
        <p className="text-paragraph-xs text-text-soft-400">
          {t("A parked node is excluded from pool picks and batch assignment until it answers {n} time(s) in a row. The verdict is stored, so it survives a restart.", {
            n: cfg.recover_after,
          })}
        </p>
      </div>
    </DialogModal>
  );
}

function num(v: string, fallback: number): number {
  const n = Number(v);
  return Number.isFinite(n) && n >= 0 ? Math.round(n) : fallback;
}

function truncate(s: string, n: number): string {
  return s.length > n ? `${s.slice(0, n)}…` : s;
}

export { StopIcon };
