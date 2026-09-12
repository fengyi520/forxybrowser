import { useState } from "react";
import { DialogModal, Select } from "@proxyshard/shardx-ui-kit";
import { toast } from "../../shared/lib/toast";
import { useT } from "../../shared/i18n";
import { useAccounts, filterAccounts } from "../../entities/account";

function csvEscape(v: string): string {
  if (/[",\n]/.test(v)) return '"' + v.replace(/"/g, '""') + '"';
  return v;
}

function download(name: string, content: string, type: string) {
  const blob = new Blob([content], { type });
  const url = URL.createObjectURL(blob);
  const a = document.createElement("a");
  a.href = url;
  a.download = name;
  document.body.appendChild(a);
  a.click();
  a.remove();
  setTimeout(() => URL.revokeObjectURL(url), 1000);
}

/// Export the current filtered account list as CSV or JSON.
export function ExportDialog({ onClose }: { onClose: () => void }) {
  const t = useT();
  const accounts = useAccounts((s) => s.accounts);
  const statusFilter = useAccounts((s) => s.statusFilter);
  const platformFilter = useAccounts((s) => s.platformFilter);
  const search = useAccounts((s) => s.search);
  const [format, setFormat] = useState<"csv" | "json">("csv");

  const rows = filterAccounts(accounts, statusFilter, platformFilter, search);

  const doExport = () => {
    const stamp = new Date().toISOString().replace(/[-:T]/g, "").replace(/\.\d{3}/, "").replace("Z", "");
    if (format === "csv") {
      const header = ["platform", "account_name", "status", "profile_id", "proxy_id", "tags", "cookie_status", "cookie_checked_at", "registered_at", "created_at", "notes"];
      const lines = [header.join(",")];
      for (const a of rows) {
        lines.push(
          [
            csvEscape(a.platform),
            csvEscape(a.account_name),
            csvEscape(a.status),
            csvEscape(a.profile_id ?? ""),
            csvEscape(a.proxy_id ?? ""),
            csvEscape(a.tags.join(" | ")),
            csvEscape(a.cookie_status ?? ""),
            csvEscape(a.cookie_checked_at ?? ""),
            csvEscape(a.registered_at ?? ""),
            csvEscape(a.created_at),
            csvEscape(a.notes),
          ].join(","),
        );
      }
      download(`accounts-${stamp}.csv`, "\uFEFF" + lines.join("\n"), "text/csv;charset=utf-8");
    } else {
      download(
        `accounts-${stamp}.json`,
        JSON.stringify(
          {
            exported_at: new Date().toISOString(),
            filter: { status: statusFilter, platform: platformFilter, search },
            count: rows.length,
            accounts: rows,
          },
          null,
          2,
        ),
        "application/json;charset=utf-8",
      );
    }
    toast.ok(t("Exported {n} account(s)", { n: rows.length }));
    onClose();
  };

  return (
    <DialogModal
      open
      onClose={onClose}
      title={t("Export accounts")}
      confirmLabel={t("Export")}
      onConfirm={doExport}
      cancelLabel={t("Cancel")}
      onCancel={onClose}
    >
      <div className="flex flex-col gap-3 py-4">
        <p className="m-0 text-paragraph-sm text-text-sub-600">
          {t("Exports the accounts matching the current filters.")}
        </p>
        <div className="rounded-lg bg-bg-weak-50 p-2.5 text-paragraph-xs text-text-sub-600 ring-1 ring-inset ring-stroke-soft-200">
          {t("{n} account(s) will be exported", { n: rows.length })}
        </div>
        <Select
          label={t("Format")}
          size="small"
          value={format}
          onChange={(v) => setFormat(v as "csv" | "json")}
          options={[
            { value: "csv", label: "CSV (.csv)" },
            { value: "json", label: "JSON (.json)" },
          ]}
        />
      </div>
    </DialogModal>
  );
}
