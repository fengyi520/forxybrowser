import { Button } from "@proxyshard/shardx-ui-kit";
import { RefreshIcon, UploadIcon, DeleteIcon, SyncIcon, RouteIcon } from "../../../shared/icons";
import { useProxy } from "../../../entities/proxy";
import { useT } from "../../../shared/i18n";

export function BulkActionsBar() {
  const t = useT();
  const count = useProxy((s) => s.proxySel.size);
  const bulkTest = useProxy((s) => s.bulkTest);
  const bulkExport = useProxy((s) => s.bulkExport);
  const bulkDelete = useProxy((s) => s.bulkDelete);
  const bulkSetUpstream = useProxy((s) => s.bulkSetUpstream);
  const clearSelected = useProxy((s) => s.clearSelected);
  const setDistributeOpen = useProxy((s) => s.setDistributeOpen);

  if (count === 0) return null;

  return (
    <div className="flex items-center gap-2 rounded-8 bg-primary-alpha-10 py-1 pl-3 pr-1 text-label-xs text-primary-base ring-1 ring-inset ring-primary-alpha-24">
      <span>{t("{n} selected", { n: count })}</span>
      <Button variant="neutral" mode="stroke" size="2xsmall" leftIcon={<RefreshIcon className="size-3.5" />} onClick={bulkTest}>{t("Test")}</Button>
      <Button
        variant="primary"
        mode="stroke"
        size="2xsmall"
        leftIcon={<RouteIcon className="size-3.5" />}
        onClick={() => void bulkSetUpstream(true)}
        title={t("Use the Settings → Network environment as a prepend proxy hop for all selected proxies.")}
      >
        {t("Use network env as upstream")}
      </Button>
      <Button variant="primary" mode="stroke" size="2xsmall" leftIcon={<SyncIcon className="size-3.5" />} onClick={() => setDistributeOpen(true)}>{t("Distribute")}</Button>
      <Button variant="neutral" mode="stroke" size="2xsmall" leftIcon={<UploadIcon className="size-3.5" />} onClick={bulkExport}>{t("Export")}</Button>
      <Button variant="error" mode="stroke" size="2xsmall" leftIcon={<DeleteIcon className="size-3.5" />} onClick={bulkDelete}>{t("Delete")}</Button>
      <Button variant="neutral" mode="ghost" size="2xsmall" onClick={clearSelected}>{t("Clear")}</Button>
    </div>
  );
}
