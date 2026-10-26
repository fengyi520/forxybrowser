import { useMemo } from "react";
import { Button } from "@proxyshard/shardx-ui-kit";
import Badge from "../../shared/ui/Badge";
import { CountryFlag } from "../../shared/ui/CountryFlag";
import { Panel } from "../../shared/ui";
import { DeleteIcon, EditIcon, EyeIcon, SendIcon } from "../../shared/icons";
import { useT } from "../../shared/i18n";
import { useProxyPools, strategyCountry, type ProxyPoolEntry } from "../../entities/proxy-pool";

export function PoolStrategyBadge({ pool }: { pool: ProxyPoolEntry }) {
  const t = useT();
  const country = strategyCountry(pool.strategy);
  if (pool.strategy.type === "round_robin") {
    return <Badge color="information" variant="filled" size="small">{t("Round robin")}</Badge>;
  }
  if (pool.strategy.type === "random") {
    return <Badge color="primary" variant="filled" size="small">{t("Random")}</Badge>;
  }
  if (pool.strategy.type === "fastest") {
    return <Badge color="success" variant="filled" size="small">{t("Fastest")}</Badge>;
  }
  return (
    <span className="inline-flex items-center gap-1.5">
      <Badge color="warning" variant="filled" size="small">
        {t("Country")}{country ? ` · ${country}` : ""}
      </Badge>
      {country && <CountryFlag cc={country} />}
    </span>
  );
}

function PoolRow({ pool }: { pool: ProxyPoolEntry }) {
  const t = useT();
  const setEditing = useProxyPools((s) => s.setEditing);
  const setPreviewOpen = useProxyPools((s) => s.setPreviewOpen);
  const remove = useProxyPools((s) => s.remove);
  const proxyName = useProxyPools((s) => s.proxyName);
  const setAssigning = useProxyPools((s) => s.setAssigning);

  const members = useMemo(() => pool.proxy_ids.slice(0, 3).map((id) => proxyName(id)), [pool.proxy_ids, proxyName]);

  return (
    <div className="relative border-t border-stroke-soft-200 first:border-t-0">
      <div className="pool-cols transition-colors hover:bg-bg-weak-50">
        <div className="min-w-0">
          <div className="truncate text-label-sm text-text-strong-950">{pool.name}</div>
          {pool.notes && <div className="mt-0.5 truncate text-paragraph-xs text-text-soft-400" title={pool.notes}>{pool.notes}</div>}
        </div>
        <div><PoolStrategyBadge pool={pool} /></div>
        <div className="min-w-0">
          <div className="text-paragraph-sm tabular-nums text-text-sub-600">{t("{n} proxies", { n: pool.proxy_ids.length })}</div>
          {members.length > 0 && (
            <div className="mt-0.5 truncate text-paragraph-xs text-text-soft-400" title={members.join(", ")}>
              {members.join(", ")}{pool.proxy_ids.length > 3 ? ` +${pool.proxy_ids.length - 3}` : ""}
            </div>
          )}
          <PoolHealthLine poolId={pool.id} />
        </div>
        <div>
          <Badge color={pool.rotate_on_failure ? "success" : "gray"} variant={pool.rotate_on_failure ? "light" : "lighter"} size="small">
            {pool.rotate_on_failure ? t("Skip failures") : t("No skip")}
          </Badge>
        </div>
        <div className="flex justify-end gap-1">
          <Button variant="neutral" mode="stroke" size="xsmall" onlyIcon onClick={() => setPreviewOpen(pool)} title={t("Next proxy")} leftIcon={<EyeIcon />} />
          <Button variant="neutral" mode="stroke" size="xsmall" onlyIcon onClick={() => setAssigning(pool)} title={t("Assign to environments")} leftIcon={<SendIcon />} />
          <Button variant="neutral" mode="stroke" size="xsmall" onlyIcon onClick={() => setEditing(pool)} title={t("Edit")} leftIcon={<EditIcon />} />
          <Button variant="error" mode="filled" size="xsmall" onlyIcon onClick={() => remove(pool.id)} title={t("Delete")} leftIcon={<DeleteIcon />} />
        </div>
      </div>
    </div>
  );
}

export function PoolTable() {
  const t = useT();
  const pools = useProxyPools((s) => s.pools);
  const search = useProxyPools((s) => s.search);

  const filtered = useMemo(() => {
    const q = search.trim().toLowerCase();
    if (!q) return pools;
    return pools.filter((p) => p.name.toLowerCase().includes(q) || p.notes.toLowerCase().includes(q));
  }, [pools, search]);

  return (
    <Panel>
      <div className="pool-cols w-full border-b border-stroke-soft-200 bg-bg-weak-50 text-subheading-2xs text-text-soft-400">
        <div>{t("Pool")}</div>
        <div>{t("Strategy")}</div>
        <div>{t("Proxies in pool")}</div>
        <div>{t("Failure rotation")}</div>
        <div className="text-right">{t("Actions")}</div>
      </div>
      {filtered.map((p) => <PoolRow key={p.id} pool={p} />)}
      {pools.length === 0 && (
        <div className="flex flex-col items-center gap-2.5 px-6 py-14 text-center">
          <div className="grid size-14 place-items-center rounded-[14px] bg-primary-alpha-10 text-primary-base ring-1 ring-inset ring-primary-alpha-24">
            <span className="text-title-h3">🔄</span>
          </div>
          <h3 className="m-0 text-label-sm text-text-strong-950">{t("No proxy pools yet")}</h3>
          <p className="m-0 max-w-[420px] text-paragraph-sm text-text-sub-600">
            {t("Group your proxies into pools with a rotation strategy — round robin, random or a fixed country — and preview which exit IP comes next.")}
          </p>
        </div>
      )}
      {pools.length > 0 && filtered.length === 0 && (
        <div className="px-6 py-10 text-center text-paragraph-sm text-text-soft-400">
          {t("No pools match the current search.")}
        </div>
      )}
    </Panel>
  );
}

/// `eligible / total` for a pool, or a warning when everything is parked.
///
/// Loaded lazily on hover: the breakdown costs a store read plus the health
/// records, which is not worth paying for every row on every render.
function PoolHealthLine({ poolId }: { poolId: string }) {
  const t = useT();
  const stats = useProxyPools((s) => s.poolStats[poolId]);
  const inspectPool = useProxyPools((s) => s.inspectPool);

  if (!stats) {
    return (
      <button
        type="button"
        className="mt-0.5 text-paragraph-xs text-text-soft-400 hover:text-text-strong-950"
        onMouseEnter={() => void inspectPool(poolId)}
        onFocus={() => void inspectPool(poolId)}
        onClick={() => void inspectPool(poolId)}
      >
        {t("check health")}
      </button>
    );
  }
  if (stats.eligible === 0) {
    return (
      <span className="mt-0.5 block text-paragraph-xs text-[var(--color-error)]">
        {t("no eligible exit — every member is parked")}
      </span>
    );
  }
  return (
    <span className="mt-0.5 block text-paragraph-xs text-text-soft-400">
      {t("{n} of {total} eligible", { n: stats.eligible, total: stats.total })}
      {stats.avg_latency_ms != null ? ` · ${Math.round(stats.avg_latency_ms)} ms` : ""}
    </span>
  );
}
