import { useEffect, useMemo, useState } from "react";
import { Button, Checkbox, DialogModal, Input } from "@proxyshard/shardx-ui-kit";
import Badge from "../../shared/ui/Badge";
import { useT } from "../../shared/i18n";
import { useProfile } from "../../entities/profile";
import { useProxyPools } from "../../entities/proxy-pool";

/// Hand one exit to each environment.
///
/// The interesting number is not "how many were bound" but "how many were
/// skipped": a pool that has run dry — every member parked by the health
/// monitor — must say so rather than quietly pointing several environments at
/// the same known-dead exit.
export function PoolAssignDialog({ poolId, onClose }: { poolId: string; onClose: () => void }) {
  const t = useT();
  const pools = useProxyPools((s) => s.pools);
  const profiles = useProfile((s) => s.profiles);
  const assign = useProxyPools((s) => s.assign);
  const unbind = useProxyPools((s) => s.unbind);
  const assigning = useProxyPools((s) => s.assigning);
  const assignOutcome = useProxyPools((s) => s.assignOutcome);
  const assignBusy = useProxyPools((s) => s.assignBusy);

  const [query, setQuery] = useState("");
  const [selected, setSelected] = useState<string[]>([]);

  // Load the member breakdown so the "N eligible" line is real before the run.
  const inspectPool = useProxyPools((s) => s.inspectPool);
  const stats = useProxyPools((s) => s.poolStats[poolId]);
  useEffect(() => {
    void inspectPool(poolId);
  }, [poolId, inspectPool]);

  const pool = pools.find((p) => p.id === poolId);
  const visible = useMemo(() => {
    const q = query.trim().toLowerCase();
    if (!q) return profiles;
    return profiles.filter(
      (p) => p.name.toLowerCase().includes(q) || (p.folder ?? "").toLowerCase().includes(q),
    );
  }, [profiles, query]);

  const poolName = pool?.name ?? assigning?.name ?? "";

  return (
    <DialogModal
      open
      onClose={onClose}
      title={t("Assign exits from “{name}”", { name: poolName })}
      confirmLabel={assignBusy ? t("Binding…") : t("Bind {n} environment(s)", { n: selected.length })}
      onConfirm={() => {
        if (assignBusy || selected.length === 0) return;
        void assign(poolId, selected);
      }}
      cancelLabel={t("Close")}
      onCancel={onClose}
      maxWidthClassName="max-w-2xl"
    >
      <div className="flex max-h-[60vh] flex-col gap-3 overflow-y-auto py-4">
        {stats && (
          <div className="flex flex-wrap items-center gap-2 rounded-lg bg-bg-weak-50 px-3 py-2">
            <Badge color={stats.eligible > 0 ? "success" : "error"} variant="lighter" size="small">
              {t("{n} eligible", { n: stats.eligible })}
            </Badge>
            {stats.isolated > 0 && (
              <Badge color="error" variant="lighter" size="small">
                {t("{n} parked", { n: stats.isolated })}
              </Badge>
            )}
            {stats.missing > 0 && (
              <Badge color="warning" variant="lighter" size="small">
                {t("{n} deleted", { n: stats.missing })}
              </Badge>
            )}
            {stats.avg_latency_ms != null && (
              <span className="text-paragraph-xs text-text-sub-600">
                {t("avg {ms} ms", { ms: Math.round(stats.avg_latency_ms) })}
              </span>
            )}
            <span className="ml-auto text-paragraph-xs text-text-soft-400">
              {t("Parked members are not handed out.")}
            </span>
          </div>
        )}

        <Input
          inputSize="small"
          value={query}
          onChange={(e) => setQuery(e.target.value)}
          placeholder={t("Filter environments…")}
        />

        <div className="flex items-center gap-2">
          <Checkbox
            label={t("Select all shown")}
            checked={visible.length > 0 && visible.every((p) => selected.includes(p.id))}
            onChange={(e) =>
              setSelected((prev) => {
                const ids = visible.map((p) => p.id);
                if (e.target.checked) return [...new Set([...prev, ...ids])];
                return prev.filter((id) => !ids.includes(id));
              })
            }
          />
          <span className="text-paragraph-xs text-text-soft-400">
            {t("{n} selected", { n: selected.length })}
          </span>
        </div>

        <ul className="divide-y divide-stroke-soft-200 rounded-lg border border-stroke-soft-200">
          {visible.slice(0, 200).map((p) => (
            <li key={p.id} className="flex items-center gap-2 px-3 py-2">
              <Checkbox
                checked={selected.includes(p.id)}
                onChange={() =>
                  setSelected((prev) =>
                    prev.includes(p.id) ? prev.filter((x) => x !== p.id) : [...prev, p.id],
                  )
                }
              />
              <span className="min-w-0 flex-1 truncate text-label-xs text-text-strong-950">{p.name}</span>
              {p.proxy_id && (
                <span className="text-paragraph-xs text-text-soft-400">{t("has an exit")}</span>
              )}
            </li>
          ))}
          {visible.length === 0 && (
            <li className="px-3 py-3 text-paragraph-xs text-text-soft-400">
              {t("No environment matches that filter.")}
            </li>
          )}
        </ul>

        {assignOutcome && (
          <div className="rounded-lg border border-stroke-soft-200 p-3">
            <p className="text-label-xs text-text-strong-950">
              {t("Bound {n}, skipped {m}", { n: assignOutcome.assigned, m: assignOutcome.skipped })}
            </p>
            {assignOutcome.errors.length > 0 && (
              <pre className="mt-1 max-h-32 overflow-y-auto whitespace-pre-wrap text-[11px] text-[var(--color-error)]">
                {assignOutcome.errors.join("\n")}
              </pre>
            )}
            {assignOutcome.bindings.length > 0 && (
              <p className="mt-1 text-paragraph-xs text-text-soft-400">
                {t("Each environment took its own pick from the rotation.")}
              </p>
            )}
          </div>
        )}
      </div>

      <div className="flex items-center gap-2 border-t border-stroke-soft-200 pt-3">
        <Button
          variant="neutral"
          mode="stroke"
          size="small"
          disabled={selected.length === 0}
          onClick={() => void unbind(selected)}
        >
          {t("Clear bindings instead")}
        </Button>
        <span className="text-paragraph-xs text-text-soft-400">
          {t("Clearing leaves the environments without an exit, so they follow the global network setting.")}
        </span>
      </div>
    </DialogModal>
  );
}
