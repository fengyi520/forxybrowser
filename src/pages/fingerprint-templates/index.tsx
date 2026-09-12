import { useEffect } from "react";
import { Button } from "@proxyshard/shardx-ui-kit";
import Badge from "../../shared/ui/Badge";
import { Topbar } from "../../shared/ui/Topbar";
import { AddIcon, DeleteIcon, DownloadIcon } from "../../shared/icons";
import { useT } from "../../shared/i18n";
import { useStoreChanged } from "../../shared/hooks/useStoreChanged";
import { useTemplates, type FingerprintTemplateSummary } from "../../entities/fingerprint-template";
import { SaveFromProfileDialog } from "./SaveFromProfileDialog";
import { ApplyTemplateDialog } from "./ApplyTemplateDialog";

function TemplateCard({ template }: { template: FingerprintTemplateSummary }) {
  const t = useT();
  const apply = useTemplates((s) => s.setApplying);
  const remove = useTemplates((s) => s.remove);

  return (
    <div className="flex flex-col rounded-12 bg-bg-white-0 p-4 shadow-[var(--shadow-xs)] ring-1 ring-inset ring-stroke-soft-200">
      <div className="flex items-start justify-between gap-2">
        <h3 className="m-0 truncate text-label-sm font-semibold text-text-strong-950">{template.label || t("Untitled template")}</h3>
        <div className="flex shrink-0 gap-1">
          <Button variant="neutral" mode="stroke" size="xsmall" onlyIcon onClick={() => remove(template.id)} title={t("Delete")} leftIcon={<DeleteIcon className="size-3.5" />} />
        </div>
      </div>
      <div className="mt-2 flex flex-wrap gap-1">
        {template.platform && <Badge color="primary" variant="light" size="small">{template.platform}</Badge>}
        {template.chrome_major && <Badge color="information" variant="light" size="small">Chrome {template.chrome_major}</Badge>}
        {template.timezone && <Badge color="gray" variant="light" size="small">{template.timezone}</Badge>}
      </div>
      {template.gpu && (
        <p className="m-0 mt-2.5 truncate text-paragraph-xs text-text-soft-400" title={template.gpu}>{template.gpu}</p>
      )}
      {template.notes && (
        <p className="m-0 mt-1.5 line-clamp-2 text-paragraph-xs text-text-sub-600">{template.notes}</p>
      )}
      <div className="mt-auto flex items-center justify-between gap-2 pt-3">
        <span className="text-paragraph-xs tabular-nums text-text-soft-400">
          {template.created_at ? new Date(template.created_at).toLocaleDateString() : "—"}
        </span>
        <Button variant="primary" mode="filled" size="xsmall" leftIcon={<DownloadIcon className="size-3.5" />} onClick={() => apply(template)}>
          {t("Apply")}
        </Button>
      </div>
    </div>
  );
}

export function FingerprintTemplatesPage() {
  const t = useT();
  const init = useTemplates((s) => s.init);
  const reload = useTemplates((s) => s.reload);
  const templates = useTemplates((s) => s.templates);
  const saveOpen = useTemplates((s) => s.saveOpen);
  const setSaveOpen = useTemplates((s) => s.setSaveOpen);
  const applying = useTemplates((s) => s.applying);
  const setApplying = useTemplates((s) => s.setApplying);

  useEffect(() => { void init(); }, [init]);
  useStoreChanged(reload);

  return (
    <section className="flex flex-col">
      <Topbar crumbs={["Library", "Templates"]} search="" onSearch={() => {}} />
      <div className="mb-3.5 flex items-end justify-between gap-4">
        <h1 className="m-0 text-title-h5 text-text-strong-950">{t("Fingerprint templates")}</h1>
        <Button variant="primary" mode="filled" size="small" leftIcon={<AddIcon className="size-4" />} onClick={() => setSaveOpen(true)}>
          {t("Save from profile")}
        </Button>
      </div>
      <p className="m-0 mb-3.5 text-paragraph-xs text-text-soft-400">
        {t("Save a tuned fingerprint (platform + Chrome version + timezone + GPU) once and apply it to any number of new profiles.")}
      </p>
      {templates.length === 0 ? (
        <div className="flex flex-col items-center gap-2.5 rounded-12 bg-bg-white-0 px-6 py-14 text-center ring-1 ring-inset ring-stroke-soft-200">
          <div className="grid size-14 place-items-center rounded-[14px] bg-primary-alpha-10 text-primary-base ring-1 ring-inset ring-primary-alpha-24">
            <span className="text-title-h3">🧬</span>
          </div>
          <h3 className="m-0 text-label-sm text-text-strong-950">{t("No templates yet")}</h3>
          <p className="m-0 max-w-[420px] text-paragraph-sm text-text-sub-600">
            {t("Tune a profile once, save it here as a template, then mint new profiles from it with one click.")}
          </p>
        </div>
      ) : (
        <div className="grid grid-cols-[repeat(auto-fill,minmax(230px,1fr))] gap-3">
          {templates.map((tpl) => <TemplateCard key={tpl.id} template={tpl} />)}
        </div>
      )}
      {saveOpen && <SaveFromProfileDialog onClose={() => setSaveOpen(false)} />}
      {applying && <ApplyTemplateDialog template={applying} onClose={() => setApplying(null)} />}
    </section>
  );
}
