import { useState } from "react";
import { DialogModal, Select } from "@proxyshard/shardx-ui-kit";
import { Field } from "../../shared/ui/Field";
import { toast } from "../../shared/lib/toast";
import { useT } from "../../shared/i18n";
import { useTemplates } from "../../entities/fingerprint-template";

/// Save a profile's tuned fingerprint config as a reusable template.
export function SaveFromProfileDialog({ onClose }: { onClose: () => void }) {
  const t = useT();
  const profiles = useTemplates((s) => s.profiles);
  const saveFromProfile = useTemplates((s) => s.saveFromProfile);
  const [profileId, setProfileId] = useState("");
  const [label, setLabel] = useState("");
  const [notes, setNotes] = useState("");

  const confirm = async () => {
    if (!profileId) {
      toast.err(t("Pick a profile first"));
      return;
    }
    if (!label.trim()) {
      toast.err(t("The template needs a label"));
      return;
    }
    await saveFromProfile(profileId, label.trim(), notes.trim());
  };

  return (
    <DialogModal
      open
      onClose={onClose}
      title={t("Save fingerprint template")}
      confirmLabel={t("Save template")}
      onConfirm={confirm}
      cancelLabel={t("Cancel")}
      onCancel={onClose}
    >
      <div className="flex flex-col gap-3 py-4">
        <p className="m-0 text-paragraph-sm text-text-sub-600">
          {t("Captures the profile's fingerprint config (platform, Chrome version, timezone, GPU, noise) so new profiles can reuse it instead of re-tuning.")}
        </p>
        <Select
          label={t("Profile")}
          size="small"
          value={profileId}
          onChange={setProfileId}
          options={[
            { value: "", label: t("Pick a profile…") },
            ...profiles.map((p) => ({ value: p.id, label: p.name || p.id })),
          ]}
        />
        <Field
          label={t("Label")}
          value={label}
          onChange={setLabel}
          placeholder="fb-win131-asia"
        />
        <Field
          label={t("Notes")}
          value={notes}
          onChange={setNotes}
          placeholder={t("What this fingerprint is tuned for…")}
        />
      </div>
    </DialogModal>
  );
}
