import { useState } from "react";
import { DialogModal, Select } from "@proxyshard/shardx-ui-kit";
import { Field } from "../../shared/ui/Field";
import { toast } from "../../shared/lib/toast";
import { useT } from "../../shared/i18n";
import { useAccounts } from "../../entities/account";

/// Register account(s) straight from existing profiles — carries the profile's
/// bound proxy over and takes a first cookie snapshot automatically.
export function ImportFromProfileDialog({ onClose }: { onClose: () => void }) {
  const t = useT();
  const profiles = useAccounts((s) => s.profiles);
  const accounts = useAccounts((s) => s.accounts);
  const importFromProfile = useAccounts((s) => s.importFromProfile);
  const [profileId, setProfileId] = useState("");
  const [platform, setPlatform] = useState("");

  const registered = new Set(accounts.map((a) => a.profile_id).filter(Boolean) as string[]);
  const available = profiles.filter((p) => !registered.has(p.id));

  const confirm = async () => {
    if (!profileId) {
      toast.err(t("Pick a profile first"));
      return;
    }
    await importFromProfile(profileId, platform.trim() || "other");
  };

  return (
    <DialogModal
      open
      onClose={onClose}
      title={t("Register from profile")}
      confirmLabel={t("Register")}
      onConfirm={confirm}
      cancelLabel={t("Cancel")}
      onCancel={onClose}
    >
      <div className="flex flex-col gap-3 py-4">
        <p className="m-0 text-paragraph-sm text-text-sub-600">
          {t("Creates an account from the profile, carries its bound proxy over, and takes a first cookie snapshot.")}
        </p>
        <Select
          label={t("Profile")}
          size="small"
          value={profileId}
          onChange={setProfileId}
          options={[
            { value: "", label: t("Pick a profile…") },
            ...available.map((p) => ({ value: p.id, label: p.name || p.id })),
          ]}
        />
        <Field
          label={t("Platform")}
          value={platform}
          onChange={setPlatform}
          placeholder={t("Optional — defaults to other")}
        />
        {available.length === 0 && (
          <p className="m-0 text-paragraph-xs text-text-soft-400">
            {t("Every profile has already been registered as an account.")}
          </p>
        )}
      </div>
    </DialogModal>
  );
}