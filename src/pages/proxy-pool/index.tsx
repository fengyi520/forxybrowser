import { useEffect, useMemo } from "react";
import { Button } from "@proxyshard/shardx-ui-kit";
import { Topbar } from "../../shared/ui/Topbar";
import { Metric, PageHead, StatsRow } from "../../shared/ui";
import { AddIcon } from "../../shared/icons";
import { useT } from "../../shared/i18n";
import { useStoreChanged } from "../../shared/hooks/useStoreChanged";
import { useProxyPools, emptyProxyPool } from "../../entities/proxy-pool";
import { PoolTable } from "./PoolTable";
import { PoolEditor } from "./PoolEditor";
import { NextProxyDialog } from "./NextProxyDialog";
import { PoolAssignDialog } from "./PoolAssignDialog";

export function ProxyPoolPage() {
  const t = useT();
  const init = useProxyPools((s) => s.init);
  const reload = useProxyPools((s) => s.reload);
  const search = useProxyPools((s) => s.search);
  const setSearch = useProxyPools((s) => s.setSearch);
  const pools = useProxyPools((s) => s.pools);
  const proxies = useProxyPools((s) => s.proxies);
  const editing = useProxyPools((s) => s.editing);
  const setEditing = useProxyPools((s) => s.setEditing);
  const previewOpen = useProxyPools((s) => s.previewOpen);
  const setPreviewOpen = useProxyPools((s) => s.setPreviewOpen);
  const assigning = useProxyPools((s) => s.assigning);
  const setAssigning = useProxyPools((s) => s.setAssigning);

  useEffect(() => { void init(); }, [init]);
  useStoreChanged(reload);

  const membersInPools = useMemo(() => {
    const seen = new Set<string>();
    for (const p of pools) for (const pid of p.proxy_ids) seen.add(pid);
    return seen.size;
  }, [pools]);

  const countriesCovered = useMemo(() => {
    const seen = new Set<string>();
    for (const pid of pools.flatMap((p) => p.proxy_ids)) {
      const pr = proxies.find((x) => x.id === pid);
      if (pr?.country) seen.add(pr.country.toUpperCase());
    }
    return seen.size;
  }, [pools, proxies]);

  return (
    <section className="flex flex-col">
      <Topbar crumbs={["Workspace", "Proxy pools"]} search={search} onSearch={setSearch} />
      <PageHead
        title={t("Proxy pools")}
        description={t("A pool is a rotation over a set of proxies — round robin, random or a fixed country. Preview the next exit IP right from the pool.")}
        actions={
          <Button variant="primary" mode="filled" size="small" leftIcon={<AddIcon className="size-4" />} onClick={() => setEditing(emptyProxyPool())}>
            {t("New pool")}
          </Button>
        }
      />
      <StatsRow cols={3}>
        <Metric label={t("Pools")} value={String(pools.length)} />
        <Metric label={t("Proxies in pools")} value={String(membersInPools)} accent />
        <Metric label={t("Countries covered")} value={String(countriesCovered)} />
      </StatsRow>
      <PoolTable />
      {editing && <PoolEditor initial={editing} onClose={() => setEditing(null)} />}
      {previewOpen && <NextProxyDialog onClose={() => setPreviewOpen(null)} />}
      {assigning && <PoolAssignDialog poolId={assigning.id} onClose={() => setAssigning(null)} />}
    </section>
  );
}
