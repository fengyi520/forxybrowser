import { useState } from "react";
import { Button } from "@proxyshard/shardx-ui-kit";
import {
  PlayIcon,
  StopIcon,
  UploadIcon,
  DeleteIcon,
  SyncIcon,
  DownloadIcon,
} from "../../../shared/icons";
import { useProfile } from "../../../entities/profile";
import { useT } from "../../../shared/i18n";
import { BatchLaunchDialog } from "./BatchLaunchDialog";

export function BulkActionsBar() {
  const t = useT();
  const [dialogOpen, setDialogOpen] = useState(false);
  const count = useProfile((s) => s.selected.size);
  const bulkLaunch = useProfile((s) => s.bulkLaunch);
  const bulkLaunchSynced = useProfile((s) => s.bulkLaunchSynced);
  const bulkStop = useProfile((s) => s.bulkStop);
  const bulkExport = useProfile((s) => s.bulkExport);
  const exportFxProfiles = useProfile((s) => s.exportFxProfiles);
  const bulkDelete = useProfile((s) => s.bulkDelete);
  const clearSelected = useProfile((s) => s.clearSelected);

  if (count === 0) return null;

  return (
    <div className="flex items-center gap-2 rounded-8 bg-primary-alpha-10 py-1 pl-3 pr-1 text-label-xs text-primary-base ring-1 ring-inset ring-primary-alpha-24">
      <span>{t("{n} selected", { n: count })}</span>
      <Button variant="neutral" mode='stroke' className="pr-4" size="2xsmall" leftIcon={<PlayIcon className="size-3.5" />} onClick={() => setDialogOpen(true)}>{t("Launch")}</Button>
      {dialogOpen && (
        <BatchLaunchDialog
          count={count}
          onClose={() => setDialogOpen(false)}
          onConfirm={(opts) => { setDialogOpen(false); void bulkLaunch(opts); }}
        />
      )}
      {/* Meaningless for a single profile, so it only appears for a group. */}
      {count >= 2 && (
        <Button
          variant="neutral"
          mode="stroke"
          className="pr-4"
          size="2xsmall"
          title={t("Launch these windows as one synchronised group")}
          leftIcon={<SyncIcon className="size-3.5" />}
          onClick={bulkLaunchSynced}
        >
          <span className="inline-flex items-center gap-1.5">
            <SyncIcon className="size-3.5" />
            {t("Launch synced")}
          </span>
        </Button>
      )}
      <Button variant="neutral" mode="stroke" className="pr-2" size="2xsmall" leftIcon={<StopIcon className="size-3.5" />} onClick={bulkStop}>{t("Stop")}</Button>
      <Button variant="neutral" mode="stroke" className="pl-2" size="2xsmall" leftIcon={<UploadIcon className="size-3.5" />} onClick={bulkExport}>{t("Export")}</Button>
      <Button variant="neutral" mode="stroke" className="pl-2" size="2xsmall" leftIcon={<DownloadIcon className="size-3.5" />} onClick={exportFxProfiles} title={t("Export as portable .fxprofile archives (config + user-data + cookies)")}>{t("Backup .fx")}</Button>
      <Button variant="error" mode="stroke" className="pr-2" size="2xsmall" leftIcon={<DeleteIcon className="size-3.5" />} onClick={bulkDelete}>{t("Delete")}</Button>
      <Button variant="neutral" mode="ghost" className="pr-2" size="2xsmall" onClick={clearSelected}>{t("Clear")}</Button>
    </div>
  );
}
