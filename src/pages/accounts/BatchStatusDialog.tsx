import { useState } from "react";
import { DialogModal, Select } from "@proxyshard/shardx-ui-kit";
import { useT } from "../../shared/i18n";
import { useAccounts, ACCOUNT_STATUSES } from "../../entities/account";

/// Batch transition: applies a new status to every account matching the
/// current status / platform filters (the whole visible set).
export function BatchStatusDialog({ onClose }: { onClose: () => void }) {
  const t = useT();
  const statusFilter = useAccounts((s) => s.statusFilter);
  const platformFilter = useAccounts((s) => s.platformFilter);
  const accounts = useAccounts((s) => s.accounts);
  const batchSetStatus = useAccounts((s) => s.batchSetStatus);
  const [newStatus, setNewStatus] = useState(ACCOUNT_STATUSES[0]);

  const matching = accounts.filter((a) => {
    if (statusFilter !== "all" && a.status !== statusFilter) return false;
    if (platformFilter !== "all" && a.platform !== platformFilter) return false;
    return true;
  }).length;

  return (
    <DialogModal
      open
      onClose={onClose}
      title={t("Batch set status")}
      confirmLabel={t("Apply to {n} account(s)", { n: matching })}
      onConfirm={() => batchSetStatus(newStatus)}
      cancelLabel={t("Cancel")}
      onCancel={onClose}
    >
      <div className="flex flex-col gap-3 py-4">
        <p className="m-0 text-paragraph-sm text-text-sub-600">
          {t("The new status is applied to every account matching the current filters.")}
        </p>
        <div className="rounded-lg bg-bg-weak-50 p-2.5 text-paragraph-xs text-text-sub-600 ring-1 ring-inset ring-stroke-soft-200">
          <div>
            {t("Current filter — status")}: {statusFilter === "all" ? t("All") : t(`Account status: ${statusFilter}`)}
          </div>
          <div>
            {t("Current filter — platform")}: {platformFilter === "all" ? t("All") : platformFilter}
          </div>
          <div className="mt-1 font-medium text-text-strong-950">
            {t("Matches {n} account(s)", { n: matching })}
          </div>
        </div>
        <Select
          label={t("New status")}
          size="small"
          value={newStatus}
          onChange={(s) => setNewStatus(s as (typeof ACCOUNT_STATUSES)[number])}
          options={ACCOUNT_STATUSES.map((s) => ({ value: s, label: t(`Account status: ${s}`) }))}
        />
      </div>
    </DialogModal>
  );
}