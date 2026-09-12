import { useState } from "react";
import { DialogModal } from "@proxyshard/shardx-ui-kit";
import { Field } from "../../shared/ui/Field";
import { useT } from "../../shared/i18n";
import { useTemplates, type FingerprintTemplateSummary } from "../../entities/fingerprint-template";

/// Apply a saved template to one new profile, or mint several at once.
export function ApplyTemplateDialog({
  template,
  onClose,
}: {
  template: FingerprintTemplateSummary;
  onClose: () => void;
}) {
  const t = useT();
  const apply = useTemplates((s) => s.apply);
  const [count, setCount] = useState("1");
  const [prefix, setPrefix] = useState("");

  const n = Math.max(1, Math.min(100, Math.floor(Number(count)) || 1));

  const confirm = () => {
    void apply(template, n, prefix);
  };

  return (
    <DialogModal
      open
      onClose={onClose}
      title={t("Apply template")}
      confirmLabel={n === 1 ? t("Create 1 profile") : t("Create {n} profiles", { n })}
      onConfirm={confirm}
      cancelLabel={t("Cancel")}
      onCancel={onClose}
    >
      <div className="flex flex-col gap-3 py-4">
        <p className="m-0 text-paragraph-sm text-text-sub-600">
          {t("Creates new profile(s) with this fingerprint. Each profile gets fresh noise seeds.")}
        </p>
        <div className="rounded-lg bg-bg-weak-50 p-2.5 text-paragraph-xs text-text-sub-600 ring-1 ring-inset ring-stroke-soft-200">
          <div className="font-medium text-text-strong-950">{template.label}</div>
          <div>
            {template.platform || "—"} · Chrome {template.chrome_major || "—"} · {template.timezone || "—"}
          </div>
          {template.gpu && <div className="truncate">{template.gpu}</div>}
        </div>
        <Field
          label={t("Number of profiles")}
          type="number"
          value={count}
          onChange={setCount}
          placeholder="1"
        />
        <Field
          label={t("Name prefix (optional)")}
          value={prefix}
          onChange={setPrefix}
          placeholder={template.label}
        />
        <p className="m-0 text-paragraph-xs text-text-soft-400">
          {n > 1
            ? t("Will create {n} profiles, named {prefix} 1 … {n}.", { n, prefix: prefix.trim() || template.label })
            : t("The profile is named after the template unless a prefix is given.")}
        </p>
      </div>
    </DialogModal>
  );
}
