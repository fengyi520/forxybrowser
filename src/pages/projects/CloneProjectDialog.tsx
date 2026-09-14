import { useState } from "react";
import { DialogModal, Switch } from "@proxyshard/shardx-ui-kit";
import Badge from "../../shared/ui/Badge";
import { Field } from "../../shared/ui/Field";
import { useT } from "../../shared/i18n";
import { useProjects, type ProjectStats } from "../../entities/projects";

/// 项目级模板: clone a tuned project (fingerprint template + data-saver +
/// concurrency/budget + TTL, optionally its profiles) into N new projects.
/// Clones start from an empty shared cache — never duplicates disk data.
export function CloneProjectDialog({
  project,
  onClose,
}: {
  project: ProjectStats;
  onClose: () => void;
}) {
  const t = useT();
  const cloneProject = useProjects((s) => s.cloneProject);
  const [count, setCount] = useState("1");
  const [prefix, setPrefix] = useState("");
  const [ttlMin, setTtlMin] = useState("");
  const [cloneProfiles, setCloneProfiles] = useState(false);
  const [busy, setBusy] = useState(false);

  const n = Math.max(1, Math.min(50, Math.floor(Number(count)) || 1));
  const totalProfiles = project.profiles * n;
  const baseName = prefix.trim() || project.name;
  const previewNames = Array.from({ length: Math.min(5, n) }, (_, i) => `${baseName}-clone-${i + 1}`);

  const confirm = async () => {
    if (busy) return;
    setBusy(true);
    const ok = await cloneProject(project.id, n, prefix, ttlMin, cloneProfiles);
    // on success cloneProject closes the dialog itself
    if (!ok) setBusy(false);
  };

  return (
    <DialogModal
      open
      onClose={onClose}
      title={t("Clone project")}
      confirmLabel={n === 1 ? t("Clone 1 project") : t("Clone {n} projects", { n })}
      onConfirm={() => void confirm()}
      isDisabled={busy}
      isLoading={busy}
      cancelLabel={t("Cancel")}
      onCancel={onClose}
      hideCancel={busy}
    >
      <div className="flex flex-col gap-3 py-4">
        <p className="m-0 text-paragraph-sm text-text-sub-600">
          {t("Clone this project into N new projects (project template). Each clone copies your tuned config — bound fingerprint template, data-saver default, concurrency, cache budget and TTL — but starts from an empty shared cache, so the template never duplicates gigabytes of CDN data.")}
        </p>
        <div className="rounded-lg bg-bg-weak-50 p-2.5 text-paragraph-xs text-text-sub-600 ring-1 ring-inset ring-stroke-soft-200">
          <div className="font-medium text-text-strong-950">{project.name}</div>
          <div>
            {t("Source profiles")}: {project.profiles} · {t("Shards")}: {project.effective_shards} / {project.max_concurrency} · {t("Cache budget (MB)")}: {project.cache_budget_mb}
          </div>
        </div>
        <Field
          label={t("Number of clones")}
          type="number"
          value={count}
          onChange={setCount}
          placeholder="1"
        />
        <p className="m-0 -mt-1 text-[11px] text-text-soft-400">{t("1 to 50 clones per operation")}</p>
        <Field
          label={t("Name prefix (optional)")}
          value={prefix}
          onChange={setPrefix}
          placeholder={`${project.name}-clone-1`}
        />
        <Field
          label={t("Auto-delete idle (min) (empty = inherit)")}
          type="number"
          value={ttlMin}
          onChange={setTtlMin}
          placeholder={t("Keep forever")}
        />
        <div className="flex items-center justify-between gap-3 rounded-lg bg-bg-weak-50 p-2.5 ring-1 ring-inset ring-stroke-soft-200">
          <div>
            <div className="text-label-sm font-medium text-text-strong-950">{t("Clone profiles too")}</div>
            <p className="m-0 text-[11px] text-text-soft-400">
              {t("Clones the project's profiles into every new project (fresh randomized fingerprints, own quick codes). One project × {n} clones × {profiles} profiles = {total} profiles.", { n, profiles: project.profiles, total: totalProfiles })}
            </p>
          </div>
          <Switch checked={cloneProfiles} onChange={setCloneProfiles} />
        </div>
        <p className="m-0 text-paragraph-xs text-text-soft-400">
          {t("Will create {n} projects named {prefix}-clone-1 … {prefix}-clone-{n}, each starting from an empty cache.", { n, prefix: baseName })}
        </p>
        <div className="flex flex-wrap gap-1">
          {previewNames.map((nm, i) => (
            <Badge key={i} color="gray" variant="light" size="small">{nm}</Badge>
          ))}
          {n > previewNames.length && (
            <Badge color="gray" variant="light" size="small">… +{n - previewNames.length}</Badge>
          )}
        </div>
      </div>
    </DialogModal>
  );
}
