import { useState } from "react";
import { DialogModal, Select } from "@proxyshard/shardx-ui-kit";
import { toast } from "../../shared/lib/toast";
import { useT } from "../../shared/i18n";
import { useAccounts } from "../../entities/account";

/// Batch rebind: applies one target proxy to every selected account.
export function BatchProxyDialog({ onClose }: { onClose: () => void }) {
  const t = useT();
  const selected = useAccounts((s) => s.selected);
  const accounts = useAccounts((s) => s.accounts);
  const proxies = useAccounts((s) => s.proxies);
  const batchSetProxy = useAccounts((s) => s.batchSetProxy);
  const [proxyId, setProxyId] = useState("");

  const selectedAccounts = accounts.filter((a) => selected.has(a.id));

  const apply = async () => {
    const n = await batchSetProxy(proxyId);
    toast.ok(t("Proxy updated for {n} account(s)", { n }));
    onClose();
  };

  return (
    <DialogModal
      open
      onClose={onClose}
      title={t("Batch set proxy")}
      confirmLabel={t("Apply to {n} selected account(s)", { n: selectedAccounts.length })}
      onConfirm={() => void apply()}
      isDisabled={selectedAccounts.length === 0}
      cancelLabel={t("Cancel")}
      onCancel={onClose}
    >
      <div className="flex flex-col gap-3 py-4">
        <p className="m-0 text-paragraph-sm text-text-sub-600">
          {t("Rebinds the proxy of every selected account in one pass.")}
        </p>
        <div className="max-h-48 overflow-y-auto rounded-lg bg-bg-weak-50 ring-1 ring-inset ring-stroke-soft-200">
          {selectedAccounts.map((a) => (
            <div key={a.id} className="border-b border-stroke-soft-200 px-3 py-1.5 text-label-xs text-text-sub-600 last:border-b-0">
              {a.account_name} <span className="text-text-soft-400">({a.platform})</span>
            </div>
          ))}
          {selectedAccounts.length === 0 && (
            <div className="px-3 py-2 text-paragraph-xs text-text-soft-400">{t("No account selected")}</div>
          )}
        </div>
        <Select
          label={t("Target proxy")}
          size="small"
          value={proxyId}
          onChange={setProxyId}
          options={[
            { value: "", label: t("Unbind proxy") },
            ...proxies.map((p) => ({ value: p.id, label: p.name || `${p.host}:${p.port}` })),
          ]}
        />
        {selectedAccounts.length === 0 && (
          <p className="m-0 text-paragraph-xs text-text-soft-400">{t("Select accounts in the table first.")}</p>
        )}
      </div>
    </DialogModal>
  );
}
