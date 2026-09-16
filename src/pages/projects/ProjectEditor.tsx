import { useState } from "react";
import { DialogModal, Select, Textarea } from "@proxyshard/shardx-ui-kit";
import { Field } from "../../shared/ui/Field";
import { toast } from "../../shared/lib/toast";
import { useT } from "../../shared/i18n";
import { useProjects, type Project } from "../../entities/projects";

/// New / edit project dialog. `id === ""` = create.
export function ProjectEditor({
  initial,
  onClose,
}: {
  initial: Project;
  onClose: () => void;
}) {
  const t = useT();
  const templates = useProjects((s) => s.templates);
  const save = useProjects((s) => s.save);

  const [name, setName] = useState(initial.name);
  const [notes, setNotes] = useState(initial.notes);
  const [templateId, setTemplateId] = useState(initial.fingerprint_template_id ?? "");
  const [saveData, setSaveData] = useState<string>(initial.save_data ?? "off");
  const [maxConcurrency, setMaxConcurrency] = useState(String(initial.max_concurrency));
  const [cacheBudget, setCacheBudget] = useState(String(initial.cache_budget_mb));
  // Auto-delete TTL in minutes (0 = keep forever). Auto-created projects
  // default 30. Fractions of a minute are kept (0.5 → 30 s) so a TTL set via
  // the API with second precision survives an edit round-trip.
  const [ttlMinutes, setTtlMinutes] = useState(
    String(initial.ttl_seconds ? initial.ttl_seconds / 60 : 0),
  );

  const confirm = async () => {
    if (!name.trim()) {
      toast.err(t("The project needs a name"));
      return;
    }
    await save({
      ...initial,
      name: name.trim(),
      notes: notes.trim(),
      fingerprint_template_id: templateId ? templateId : null,
      save_data: saveData === "off" ? null : (saveData as Project["save_data"]),
      max_concurrency: Math.max(1, Math.min(64, Math.floor(Number(maxConcurrency)) || 8)),
      cache_budget_mb: Math.max(32, Math.min(4096, Math.floor(Number(cacheBudget)) || 1024)),
      ttl_seconds: Number(ttlMinutes) > 0 ? Math.round(Number(ttlMinutes) * 60) : null,
    });
  };

  return (
    <DialogModal
      open
      onClose={onClose}
      title={initial.id ? t("Edit project") : t("New project")}
      confirmLabel={t("Save")}
      onConfirm={confirm}
      cancelLabel={t("Cancel")}
      onCancel={onClose}
      maxWidthClassName="max-w-xl"
    >
      <div className="flex flex-col gap-3 py-4">
        <p className="m-0 text-paragraph-sm text-text-sub-600">
          {t("A project groups batch registration / account-warming work behind one shared HTTP cache: public CDN assets (chatgpt.com/cdn/assets JS/CSS) download once and are reused across profiles. Deleting the project deletes its cache.")}
        </p>
        <div className="grid grid-cols-2 gap-3">
          <Field label={t("Project name")} value={name} onChange={setName} placeholder={t("e.g. GPT batch")} />
          <div className="flex items-end pb-1">
            <Select
              label={t("Bind fingerprint template")}
              size="small"
              value={templateId}
              onChange={setTemplateId}
              options={[
                { value: "", label: t("Unbound — fresh random per profile") },
                ...templates.map((tpl) => ({ value: tpl.id, label: tpl.label || tpl.id })),
              ]}
            />
          </div>
        </div>
        <Textarea
          rows={2}
          label={t("Notes")}
          value={notes}
          onChange={(e) => setNotes(e.target.value)}
          placeholder={t("What this project is for…")}
        />
        <div className="grid grid-cols-2 gap-3">
          <div className="flex items-end pb-1">
            <Select
              label={t("Data-saver default")}
              size="small"
              value={saveData}
              onChange={setSaveData}
              options={[
                { value: "off", label: t("Off — load everything") },
                { value: "images", label: t("Block images") },
                { value: "images_video", label: t("Images + media") },
                { value: "images_video_font", label: t("Images + media + fonts") },
              ]}
            />
          </div>
          <div className="flex items-end pb-1">
            <Field type="number" label={t("Max concurrency")} value={maxConcurrency} onChange={setMaxConcurrency} placeholder="8" />
          </div>
        </div>
        <div className="grid grid-cols-2 gap-3">
          <Field type="number" label={t("Cache budget (MB)")} value={cacheBudget} onChange={setCacheBudget} placeholder="1024" />
          <Field type="number" label={t("Auto-delete idle (min)")} value={ttlMinutes} onChange={setTtlMinutes} placeholder="0" />
        </div>
        <p className="m-0 text-paragraph-xs text-text-soft-400">
          {t("Concurrency shards the cache budget live: N running profiles divide the budget into N shards (capped at max concurrency), each reused across launches.")}
        </p>
        <p className="m-0 text-paragraph-xs text-text-soft-400">
          {t("Auto-delete idle (min) removes the project together with its shared cache after it stays unused this long; 0 = keep forever. API/Agent auto-created projects default to 30 min.")}
        </p>
      </div>
    </DialogModal>
  );
}
