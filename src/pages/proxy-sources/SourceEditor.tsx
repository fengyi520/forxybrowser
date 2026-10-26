import { useState } from "react";
import { Button, DialogModal, Select, Switch, Textarea } from "@proxyshard/shardx-ui-kit";
import { Badge, EmptyState, Field } from "../../shared/ui";
import { EyeIcon } from "../../shared/icons";
import { toast } from "../../shared/lib/toast";
import { skippedText } from "../../shared/i18n/backend";
import { useT } from "../../shared/i18n";
import {
  SUB_FORMATS,
  SUB_FORMAT_LABELS,
  useProxySources,
  type SubFormat,
  type Subscription,
} from "../../entities/proxy-sources";

/// New / edit subscription dialog. Empty id = create.
///
/// The preview is the important half: a subscription whose nodes this build
/// cannot launch would otherwise import as "0 proxies" with no explanation.
/// Preview runs the same reader the refresh will, without saving anything, and
/// reports the protocol mix it found.
export function SourceEditor({ initial, onClose }: { initial: Subscription; onClose: () => void }) {
  const t = useT();
  const save = useProxySources((s) => s.save);
  const previewBody = useProxySources((s) => s.previewBody);
  const previewUrl = useProxySources((s) => s.previewUrl);
  const preview = useProxySources((s) => s.preview);
  const previewLoading = useProxySources((s) => s.previewLoading);
  const previewError = useProxySources((s) => s.previewError);
  const closePreview = useProxySources((s) => s.closePreview);

  const [form, setForm] = useState<Subscription>(initial);
  const [autoMinutes, setAutoMinutes] = useState(
    initial.interval_secs > 0 ? String(Math.round(initial.interval_secs / 60)) : "",
  );
  const [pasted, setPasted] = useState(!initial.url && !!initial.body);

  const patch = (p: Partial<Subscription>) => setForm((f) => ({ ...f, ...p }));

  const intervalSecs = (() => {
    const n = Number(autoMinutes);
    if (!autoMinutes.trim() || !Number.isFinite(n) || n <= 0) return 0;
    return Math.round(n * 60);
  })();

  const runPreview = () => {
    if (pasted) {
      if (!form.body.trim()) {
        toast.err(t("Paste some nodes first"));
        return;
      }
      void previewBody(form.body, form.format);
    } else {
      void previewUrl(form.url, form.format, form.user_agent);
    }
  };

  const confirm = async () => {
    if (!form.name.trim() && !form.url.trim() && !form.body.trim()) {
      toast.err(t("Give the source a name or a URL"));
      return;
    }
    if (!pasted && !form.url.trim()) {
      toast.err(t("The source needs a URL, or switch to pasted nodes"));
      return;
    }
    if (pasted && !form.body.trim()) {
      toast.err(t("Paste some nodes, or switch to a URL"));
      return;
    }
    await save({
      ...form,
      name: form.name.trim() || form.url.trim() || t("Pasted nodes"),
      url: pasted ? "" : form.url.trim(),
      body: form.body,
      interval_secs: intervalSecs,
    });
    closePreview();
  };

  return (
    <DialogModal
      open
      onClose={() => {
        closePreview();
        onClose();
      }}
      title={initial.id ? t("Edit source") : t("New source")}
      confirmLabel={t("Save")}
      onConfirm={confirm}
      cancelLabel={t("Cancel")}
      onCancel={() => {
        closePreview();
        onClose();
      }}
      maxWidthClassName="max-w-2xl"
    >
      <div className="flex max-h-[70vh] flex-col gap-3 overflow-y-auto py-4">
        <Field
          label={t("Source name")}
          value={form.name}
          onChange={(v) => patch({ name: v })}
          placeholder={t("optional — defaults to the URL")}
        />

        <div className="flex items-center gap-3">
          <Switch
            label={t("Pasted nodes instead of a URL")}
            checked={pasted}
            onChange={(on) => setPasted(on)}
          />
          <span className="text-paragraph-xs text-text-soft-400">
            {pasted
              ? t("For a list you already have in hand. It can be re-parsed later without the network.")
              : t("Fetched over a direct connection — a subscription is usually needed before any proxy exists.")}
          </span>
        </div>

        {pasted ? (
          <Textarea
            label={t("Nodes")}
            rows={7}
            value={form.body}
            onChange={(e) => patch({ body: e.target.value })}
            placeholder={"1.2.3.4:1080:user:pass\nsocks5://user:pass@5.6.7.8:1080\nvmess://…"}
          />
        ) : (
          <div className="grid grid-cols-2 gap-3">
            <Field
              label={t("Subscription URL")}
              value={form.url}
              onChange={(v) => patch({ url: v })}
              placeholder="https://provider.example/sub?token=…"
              mono
            />
            <Field
              label={t("User agent")}
              value={form.user_agent}
              onChange={(v) => patch({ user_agent: v })}
              placeholder={t("optional — some providers sniff this")}
              mono
            />
          </div>
        )}

        <div className="grid grid-cols-2 gap-3">
          <div>
            <Select
              label={t("Body format")}
              size="small"
              value={form.format}
              onChange={(v) => patch({ format: v as SubFormat })}
              options={SUB_FORMATS.map((f) => ({ value: f, label: SUB_FORMAT_LABELS[f] }))}
            />
            <p className="mt-1 text-paragraph-xs text-text-soft-400">
              {t("Automatic tries to sniff the format and falls back to trying each reader.")}
            </p>
          </div>
          <div className="flex flex-col gap-1">
            <Field
              label={t("Auto-refresh (minutes)")}
              type="number"
              value={autoMinutes}
              onChange={setAutoMinutes}
              placeholder={t("empty = refresh by hand")}
            />
            <Switch
              label={t("Enabled")}
              checked={form.enabled}
              onChange={(on) => patch({ enabled: on })}
            />
          </div>
        </div>

        {previewError && (
          <div className="rounded-lg bg-[var(--color-error-background)] px-3 py-2 text-paragraph-xs text-[var(--color-error)]">
            {previewError}
          </div>
        )}

        {preview && <PreviewTable preview={preview} />}
      </div>

      <div className="mt-1 flex items-center gap-2 border-t border-stroke-soft-200 pt-3">
        <Button
          variant="neutral"
          mode="stroke"
          size="small"
          disabled={previewLoading}
          leftIcon={<EyeIcon className="size-4" />}
          onClick={runPreview}
        >
          {previewLoading ? t("Reading…") : t("Preview")}
        </Button>
        <span className="text-paragraph-xs text-text-soft-400">
          {t("Parses with the reader above and reports what it found, without saving.")}
        </span>
      </div>
    </DialogModal>
  );
}

function PreviewTable({
  preview,
}: {
  preview: NonNullable<ReturnType<typeof useProxySources.getState>["preview"]>;
}) {
  const t = useT();
  return (
    <div className="rounded-lg border border-stroke-soft-200">
      <div className="flex flex-wrap items-center gap-3 border-b border-stroke-soft-200 px-3 py-2">
        <span className="text-label-xs font-medium text-text-strong-950">{t("Preview")}</span>
        <Badge color="gray" variant="lighter" size="small">
          {t("read as {format}", { format: SUB_FORMAT_LABELS[preview.format] })}
        </Badge>
        <Badge color="success" variant="lighter" size="small">
          {t("{n} usable", { n: preview.usable })}
        </Badge>
        {preview.skipped > 0 && (
          <Badge color="warning" variant="lighter" size="small">
            {t("{n} unusable", { n: preview.skipped })}
          </Badge>
        )}
      </div>

      {preview.skipped_by_scheme.length > 0 && (
        <div className="flex flex-wrap items-center gap-2 border-b border-stroke-soft-200 px-3 py-2">
          <span className="text-paragraph-xs text-text-soft-400">{t("Skipped by protocol")}:</span>
          {preview.skipped_by_scheme.map(([scheme, n]) => (
            <Badge key={scheme} color="warning" variant="lighter" size="small">
              {scheme} · {n}
            </Badge>
          ))}
        </div>
      )}

      {preview.usable === 0 ? (
        <div className="px-3 py-2">
          <EmptyState
            title={t("Nothing here can be launched")}
            description={
              preview.skipped_samples[0]
                ? skippedText(preview.skipped_samples[0])
                : t("The body did not match any known proxy format. Check the format setting above.")
            }
          />
        </div>
      ) : (
        <div className="max-h-56 overflow-y-auto">
          <table className="w-full border-collapse text-left text-paragraph-xs">
            <tbody>
              {preview.samples.map((s, i) => (
                <tr key={`${s.host}-${s.port}-${i}`} className="border-b border-stroke-soft-200 last:border-0">
                  <td className="px-3 py-1.5">
                    <Badge color="gray" variant="lighter" size="small">
                      {s.kind}
                    </Badge>
                  </td>
                  <td className="px-3 py-1.5 mono text-text-strong-950">
                    {s.host}:{s.port}
                  </td>
                  <td className="px-3 py-1.5 text-text-sub-600">{s.username || "—"}</td>
                  <td className="px-3 py-1.5 text-text-sub-600">{s.country || ""}</td>
                  <td className="px-3 py-1.5 text-text-soft-400">{s.name}</td>
                </tr>
              ))}
            </tbody>
          </table>
          {preview.usable > preview.samples.length && (
            <p className="px-3 py-2 text-paragraph-xs text-text-soft-400">
              {t("…and {n} more", { n: preview.usable - preview.samples.length })}
            </p>
          )}
        </div>
      )}
    </div>
  );
}
