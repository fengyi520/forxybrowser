import { useState } from "react";
import { DialogModal, Select } from "@proxyshard/shardx-ui-kit";
import { Field } from "../../shared/ui/Field";
import { toast } from "../../shared/lib/toast";
import { useT } from "../../shared/i18n";
import { useAccounts, ACCOUNT_STATUSES, type AccountEntry } from "../../entities/account";

/// New / edit account dialog. Empty id = create.
export function AccountEditor({ initial, onClose }: { initial: AccountEntry; onClose: () => void }) {
  const t = useT();
  const [a, setA] = useState<AccountEntry>(initial);
  const profiles = useAccounts((s) => s.profiles);
  const proxies = useAccounts((s) => s.proxies);
  const save = useAccounts((s) => s.save);

  const profileOptions = [
    { value: "", label: t("None") },
    ...profiles.map((p) => ({ value: p.id, label: p.name || p.id })),
  ];
  const proxyOptions = [
    { value: "", label: t("None") },
    ...proxies.map((p) => ({ value: p.id, label: p.name || `${p.host}:${p.port}` })),
  ];
  const statusOptions = ACCOUNT_STATUSES.map((s) => ({ value: s, label: t(`Account status: ${s}`) }));

  const saveAccount = async () => {
    if (!a.account_name.trim()) {
      toast.err(t("The account needs a name"));
      return;
    }
    await save({
      ...a,
      account_name: a.account_name.trim(),
      platform: a.platform.trim() || "other",
      profile_id: a.profile_id || null,
      proxy_id: a.proxy_id || null,
      tags: String(a.tags ?? [])
        .split(",")
        .map((x) => x.trim())
        .filter(Boolean),
    });
  };

  return (
    <DialogModal
      open
      onClose={onClose}
      title={initial.id ? t("Edit account") : t("New account")}
      confirmLabel={t("Save")}
      onConfirm={saveAccount}
      cancelLabel={t("Cancel")}
      onCancel={onClose}
    >
      <div className="flex flex-col gap-3 py-4">
        <Field
          label={t("Platform")}
          value={a.platform}
          onChange={(v: string) => setA({ ...a, platform: v })}
          placeholder="facebook / google / amazon / tiktok …"
        />
        <Field
          label={t("Account name")}
          value={a.account_name}
          onChange={(v: string) => setA({ ...a, account_name: v })}
          placeholder={t("Login email / handle / account name")}
        />
        <div className="grid grid-cols-2 gap-3">
          <Select
            label={t("Bound fingerprint profile")}
            size="small"
            value={a.profile_id ?? ""}
            onChange={(v) => setA({ ...a, profile_id: v || null })}
            options={profileOptions}
          />
          <Select
            label={t("Bound proxy")}
            size="small"
            value={a.proxy_id ?? ""}
            onChange={(v) => setA({ ...a, proxy_id: v || null })}
            options={proxyOptions}
          />
        </div>
        <div className="grid grid-cols-2 gap-3">
          <Select
            label={t("Status")}
            size="small"
            value={a.status}
            onChange={(s) => setA({ ...a, status: s as AccountEntry["status"] })}
            options={statusOptions}
          />
          <Field
            label={t("Registered on")}
            type="date"
            value={a.registered_at ?? ""}
            onChange={(v: string) => setA({ ...a, registered_at: v || null })}
          />
        </div>
        <Field
          label={t("Tags")}
          value={(a.tags ?? []).join(", ")}
          onChange={(v: string) => setA({ ...a, tags: v ? v.split(",").map((x) => x.trim()) : [] })}
          placeholder={t("Comma-separated tags, e.g. ad, facebook, 2026-09")}
        />
        <Field
          label={t("Notes")}
          value={a.notes}
          onChange={(v: string) => setA({ ...a, notes: v })}
          placeholder={t("Source channel, notes…")}
        />
      </div>
    </DialogModal>
  );
}