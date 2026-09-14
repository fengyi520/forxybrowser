import { useState } from "react";
import { DialogModal } from "@proxyshard/shardx-ui-kit";
import { Field } from "../../shared/ui/Field";
import { useT } from "../../shared/i18n";
import { useProjects, type ProjectStats } from "../../entities/projects";

/// Batch-add fresh profiles into a project (1–100). Bound template → same
/// tuned fingerprint; unbound → each profile gets a fresh random fingerprint.
export function CreateProfilesDialog({
  project,
  onClose,
}: {
  project: ProjectStats;
  onClose: () => void;
}) {
  const t = useT();
  const createProfiles = useProjects((s) => s.createProfiles);
  const templates = useProjects((s) => s.templates);
  const [count, setCount] = useState("1");
  const [prefix, setPrefix] = useState("");

  const n = Math.max(1, Math.min(100, Math.floor(Number(count)) || 1));
  const template = templates.find((tpl) => tpl.id === project.fingerprint_template_id);

  const confirm = () => {
    void createProfiles(project.id, n, prefix);
  };

  return (
    <DialogModal
      open
      onClose={onClose}
      title={t("Create profiles in project")}
      confirmLabel={n === 1 ? t("Create 1 profile") : t("Create {n} profiles", { n })}
      onConfirm={confirm}
      cancelLabel={t("Cancel")}
      onCancel={onClose}
    >
      <div className="flex flex-col gap-3 py-4">
        <p className="m-0 text-paragraph-sm text-text-sub-600">
          {t("Adds fresh profiles to this project. They share the project's HTTP cache and its data-saver default.")}
        </p>
        <div className="rounded-lg bg-bg-weak-50 p-2.5 text-paragraph-xs text-text-sub-600 ring-1 ring-inset ring-stroke-soft-200">
          <div className="font-medium text-text-strong-950">{project.name}</div>
          <div>
            {template
              ? t("Bound template: {label}", { label: template.label || template.id })
              : t("Unbound — each profile gets a fresh random fingerprint")}
          </div>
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
          placeholder={project.name}
        />
        <p className="m-0 text-paragraph-xs text-text-soft-400">
          {n > 1
            ? t("Will create {n} profiles, named {prefix} 1 … {n}.", { n, prefix: prefix.trim() || project.name })
            : t("The profile takes the project name unless a prefix is given.")}
        </p>
      </div>
    </DialogModal>
  );
}
