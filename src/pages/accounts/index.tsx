import { useEffect } from "react";
import { Button } from "@proxyshard/shardx-ui-kit";
import { Topbar } from "../../shared/ui/Topbar";
import { Metric } from "../../shared/ui/Metric";
import { AddIcon, ClockIcon, DownloadIcon, RefreshIcon, SyncIcon } from "../../shared/icons";
import { useT } from "../../shared/i18n";
import { useStoreChanged } from "../../shared/hooks/useStoreChanged";
import { filterAccounts, useAccounts, emptyAccount } from "../../entities/account";
import { AccountsDashboard } from "./AccountsDashboard";
import { AccountTable } from "./AccountTable";
import { AccountEditor } from "./AccountEditor";
import { ImportFromProfileDialog } from "./ImportFromProfileDialog";
import { BatchStatusDialog } from "./BatchStatusDialog";
import { CookieCheckDialog } from "./CookieCheckDialog";
import { BatchProxyDialog } from "./BatchProxyDialog";
import { ExportDialog } from "./ExportDialog";
import { useSchedules, warmingTaskFromScope, describeScope } from "../../entities/schedule";
import { confirmModal } from "../../shared/lib/confirm";

function AccountsToolbar() {
  const t = useT();
  const selectedCount = useAccounts((s) => s.selected.size);
  const setEditing = useAccounts((s) => s.setEditing);
  const setImportOpen = useAccounts((s) => s.setImportOpen);
  const setBatchOpen = useAccounts((s) => s.setBatchOpen);
  const setCookieCheckOpen = useAccounts((s) => s.setCookieCheckOpen);
  const setBatchProxyOpen = useAccounts((s) => s.setBatchProxyOpen);
  const setExportOpen = useAccounts((s) => s.setExportOpen);
  const removeSelected = useAccounts((s) => s.removeSelected);
  const accounts = useAccounts((s) => s.accounts);
  const statusFilter = useAccounts((s) => s.statusFilter);
  const platformFilter = useAccounts((s) => s.platformFilter);
  const search = useAccounts((s) => s.search);

  const createPlan = async () => {
    const platforms = platformFilter === "all" ? [] : [platformFilter];
    const statuses = statusFilter === "all" ? [] : [statusFilter];
    const tags = search
      .split(/[\s,，、;；]+/)
      .map((x) => x.trim())
      .filter(Boolean);
    const scope = { platforms, statuses, tags };
    const matched = filterAccounts(accounts, statusFilter, platformFilter, search).length;
    const label = describeScope(scope, t);
    const ok = await confirmModal({
      title: t("Create warming plan"),
      message:
        `${t("A daily 02:00 warming schedule will be created for the {n} accounts matching the current filter.", { n: matched })} ` +
        `${t("New accounts are picked up automatically and banned accounts are always skipped.")} ` +
        `${t("Scope")}: ${label} - ${t("edit it later in the Schedules page.")}`,
      buttons: [
        { label: t("Cancel"), value: false },
        { label: t("Create"), value: true, primary: true },
      ],
    });
    if (ok !== true) return;
    const name = `${t("Warming plan")} · ${label}`;
    await useSchedules.getState().save(warmingTaskFromScope(platforms, statuses, tags, name));
  };

  return (
    <div className="flex flex-wrap items-center gap-2">
      <Button variant="primary" mode="filled" size="small" leftIcon={<AddIcon className="size-4" />} onClick={() => setEditing(emptyAccount())}>
        {t("New account")}
      </Button>
      <Button variant="neutral" mode="stroke" size="small" onClick={() => setImportOpen(true)}>
        {t("Register from profile")}
      </Button>
      <Button
        variant="neutral"
        mode="stroke"
        size="small"
        leftIcon={<ClockIcon className="size-4" />}
        onClick={createPlan}
        title={t("Create a daily warming schedule from the current account filter")}
      >
        {t("Create warming plan")}
      </Button>
      <Button variant="neutral" mode="stroke" size="small" leftIcon={<RefreshIcon className="size-4" />} onClick={() => setCookieCheckOpen(true)}>
        {t("Batch cookie check")}
      </Button>
      <Button
        variant="neutral"
        mode="stroke"
        size="small"
        leftIcon={<SyncIcon className="size-4" />}
        onClick={() => setBatchProxyOpen(true)}
        disabled={selectedCount === 0}
        title={selectedCount === 0 ? t("Select accounts first") : undefined}
      >
        {t("Batch set proxy")}
      </Button>
      <Button variant="neutral" mode="stroke" size="small" leftIcon={<DownloadIcon className="size-4" />} onClick={() => setExportOpen(true)}>
        {t("Export")}
      </Button>
      <Button variant="neutral" mode="stroke" size="small" onClick={() => setBatchOpen(true)}>
        {t("Batch set status")}
      </Button>
      {selectedCount > 0 && (
        <Button variant="error" mode="filled" size="small" onClick={removeSelected}>
          {t("Delete {n} selected", { n: selectedCount })}
        </Button>
      )}
    </div>
  );
}

export function AccountsPage() {
  const t = useT();
  const init = useAccounts((s) => s.init);
  const reload = useAccounts((s) => s.reload);
  const search = useAccounts((s) => s.search);
  const setSearch = useAccounts((s) => s.setSearch);
  const stats = useAccounts((s) => s.stats);
  const editing = useAccounts((s) => s.editing);
  const setEditing = useAccounts((s) => s.setEditing);
  const importOpen = useAccounts((s) => s.importOpen);
  const setImportOpen = useAccounts((s) => s.setImportOpen);
  const batchOpen = useAccounts((s) => s.batchOpen);
  const setBatchOpen = useAccounts((s) => s.setBatchOpen);
  const cookieCheckOpen = useAccounts((s) => s.cookieCheckOpen);
  const setCookieCheckOpen = useAccounts((s) => s.setCookieCheckOpen);
  const batchProxyOpen = useAccounts((s) => s.batchProxyOpen);
  const setBatchProxyOpen = useAccounts((s) => s.setBatchProxyOpen);
  const exportOpen = useAccounts((s) => s.exportOpen);
  const setExportOpen = useAccounts((s) => s.setExportOpen);

  useEffect(() => { void init(); }, [init]);
  useStoreChanged(reload);

  return (
    <section className="flex flex-col">
      <Topbar crumbs={["Workspace", "Accounts"]} search={search} onSearch={setSearch} />
      <div className="mb-3.5 flex items-end justify-between gap-4">
        <h1 className="m-0 text-title-h5 text-text-strong-950">{t("Accounts")}</h1>
        <AccountsToolbar />
      </div>
      <div className="mb-4 grid grid-cols-3 gap-[10px]">
        <Metric label={t("Total accounts")} value={String(stats?.total ?? 0)} />
        <Metric label={t("Bound profiles")} value={String(stats?.bound_profiles ?? 0)} />
        <Metric label={t("Cookie healthy")} value={String(stats?.cookie_ok ?? 0)} accent />
      </div>
      <AccountsDashboard />
      <AccountTable />
      {editing && <AccountEditor initial={editing} onClose={() => setEditing(null)} />}
      {importOpen && <ImportFromProfileDialog onClose={() => setImportOpen(false)} />}
      {batchOpen && <BatchStatusDialog onClose={() => setBatchOpen(false)} />}
      {cookieCheckOpen && <CookieCheckDialog onClose={() => setCookieCheckOpen(false)} />}
      {batchProxyOpen && <BatchProxyDialog onClose={() => setBatchProxyOpen(false)} />}
      {exportOpen && <ExportDialog onClose={() => setExportOpen(false)} />}
    </section>
  );
}
