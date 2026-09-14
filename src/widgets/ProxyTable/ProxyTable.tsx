import { useEffect, useMemo, useState } from "react";
import { Checkbox, Pagination } from "@proxyshard/shardx-ui-kit";
import { RouteIcon } from "../../shared/icons";
import { useContextMenu } from "../../shared/hooks/useContextMenu";
import { Button, EmptyState, LoadError } from "../../shared/ui";
import { useT } from "../../shared/i18n";
import { useProxy, useFilteredProxies, useProfileCountByProxy } from "../../entities/proxy";
import { NewProxyButton } from "../../features/manage-proxies";
import { ProxyRow } from "./ProxyRow";

const PROXY_PAGE_SIZE = 20;

export function ProxyTable() {
  const t = useT();
  const totalProxies = useProxy((s) => s.proxies.length);
  const selectProxy = useProxy((s) => s.selectProxy);
  const proxySel = useProxy((s) => s.proxySel);
  const search = useProxy((s) => s.search);
  const setSearch = useProxy((s) => s.setSearch);
  const clearSelected = useProxy((s) => s.clearSelected);
  const status = useProxy((s) => s.status);
  const error = useProxy((s) => s.error);
  const init = useProxy((s) => s.init);

  const filteredProxies = useFilteredProxies();
  const profileCountByProxy = useProfileCountByProxy();
  const ctx = useContextMenu();

  const [proxyPage, setProxyPage] = useState(1);
  const proxyPageCount = Math.max(1, Math.ceil(filteredProxies.length / PROXY_PAGE_SIZE));
  useEffect(() => {
    if (proxyPage > proxyPageCount) setProxyPage(proxyPageCount);
  }, [proxyPageCount, proxyPage]);
  // Reset to page 1 when the search narrows the list to fewer pages.
  useEffect(() => { setProxyPage(1); }, [search]);
  const pagedProxies = useMemo(
    () => filteredProxies.slice((proxyPage - 1) * PROXY_PAGE_SIZE, proxyPage * PROXY_PAGE_SIZE),
    [filteredProxies, proxyPage],
  );

  const allPageSelected = pagedProxies.length > 0 && pagedProxies.every((p) => proxySel.has(p.id));
  const anyPageSelected = pagedProxies.some((p) => proxySel.has(p.id));

  return (
    <>
      {status === "error" && error && (
        <LoadError className="mb-3" message={error} onRetry={() => void init()} />
      )}
      <div className="overflow-hidden rounded-12 bg-bg-white-0 shadow-[var(--shadow-xs)] ring-1 ring-inset ring-stroke-soft-200">
        <div className="p-cols w-full justify-between border-b border-stroke-soft-200 bg-bg-weak-50 text-subheading-2xs text-text-soft-400">
          <div>
            <Checkbox
              title="Select all on this page"
              checked={allPageSelected}
              indeterminate={anyPageSelected && !allPageSelected}
              onChange={(e) => selectProxy(e.target.checked, pagedProxies)}
            />
          </div>
          <div>{t("Name")}</div>
          <div>{t("Type")}</div>
          <div>{t("Host:Port")}</div>
          <div>{t("Country")}</div>
          <div>{t("Profiles")}</div>
          <div>{t("Test result")}</div>
          <div></div>
        </div>
        {pagedProxies.map((p) => (
          <ProxyRow
            key={p.id}
            proxy={p}
            profileCount={profileCountByProxy[p.id] ?? 0}
            onMenu={ctx.open}
          />
        ))}
        {totalProxies === 0 && (
          <EmptyState
            icon={<RouteIcon className="size-6" />}
            title={t("No proxies yet")}
            description={t("Add a SOCKS5/HTTP(S) endpoint so profiles can route through it.")}
            action={<NewProxyButton />}
          />
        )}
        {totalProxies > 0 && filteredProxies.length === 0 && (
          <EmptyState
            title={t("No matching proxies")}
            description={t("Try a different name, host, country or note.")}
            action={
              <Button
                variant="neutral"
                mode="stroke"
                size="small"
                onClick={() => { setSearch(""); clearSelected(); }}
              >
                {t("Clear search")}
              </Button>
            }
          />
        )}
      </div>
      {proxyPageCount > 1 && (
        <div className="flex items-center justify-center py-3 pb-1">
          <Pagination
            page={proxyPage}
            totalPages={proxyPageCount}
            asLinks={false}
            onPageChange={setProxyPage}
            infoLabel={(p, total) => t("Page {p} of {total} · {n} proxies", { p, total, n: totalProxies })}
          />
        </div>
      )}
      {ctx.node}
    </>
  );
}
