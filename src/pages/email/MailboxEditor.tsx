import { useMemo, useState } from "react";
import { Button, Checkbox, DialogModal, Select, Switch, Textarea } from "@proxyshard/shardx-ui-kit";
import { Field } from "../../shared/ui/Field";
import { Badge } from "../../shared/ui";
import { toast } from "../../shared/lib/toast";
import { useT } from "../../shared/i18n";
import {
  PROVIDER_HINTS,
  PROVIDER_LABELS,
  MAIL_PROVIDERS,
  emptyGraph,
  emptyImap,
  emptyTemp,
  useMail,
  type ImapConfig,
  type MailProvider,
  type Mailbox,
  type ImapPreset,
} from "../../entities/mail";
import { mailImapPresets, mailTestDraft } from "../../entities/mail";

/// New / edit mailbox dialog. Empty id = create.
///
/// The provider picker is the first thing that changes the form: an IMAP
/// mailbox needs a host and a password, a Graph one needs an app registration,
/// a disposable one needs nothing, and a manual one needs nothing at all. Each
/// branch below is the fields that provider actually reads.
export function MailboxEditor({ initial, onClose }: { initial: Mailbox; onClose: () => void }) {
  const t = useT();
  const save = useMail((s) => s.save);

  const [form, setForm] = useState<Mailbox>(() => ({
    ...initial,
    imap: initial.imap ?? emptyImap(),
    graph: initial.graph ?? emptyGraph(),
    temp: initial.temp ?? emptyTemp(),
  }));
  const [presets, setPresets] = useState<ImapPreset[]>([]);
  const [presetsLoaded, setPresetsLoaded] = useState(false);
  const [tagText, setTagText] = useState(initial.tags.join(", "));
  const [busy, setBusy] = useState(false);
  const [draftResult, setDraftResult] = useState<string>("");

  const patch = (p: Partial<Mailbox>) => setForm((f) => ({ ...f, ...p }));
  const patchImap = (p: Partial<ImapConfig>) =>
    setForm((f) => ({ ...f, imap: { ...(f.imap ?? emptyImap()), ...p } }));

  const loadPresets = async () => {
    if (presetsLoaded) return;
    try {
      setPresets(await mailImapPresets());
      setPresetsLoaded(true);
    } catch (e) {
      toast.err(String(e));
    }
  };

  const applyPreset = (id: string) => {
    const preset = presets.find((p) => p.id === id);
    if (!preset) return;
    patchImap({ host: preset.host, port: preset.port || 993, tls: true });
    if (preset.notes) toast.ok(preset.notes);
  };

  const changeProvider = (provider: MailProvider) => {
    patch({
      provider,
      imap: provider === "imap" ? (form.imap ?? emptyImap()) : form.imap,
      graph: provider === "graph" ? (form.graph ?? emptyGraph()) : form.graph,
      temp: provider === "temp" ? (form.temp ?? emptyTemp()) : form.temp,
    });
    if (provider === "imap") void loadPresets();
  };

  /// What this provider needs before a save is worth attempting.
  const missing = useMemo((): string[] => {
    const out: string[] = [];
    if (!form.address.trim()) out.push(t("Email address"));
    if (form.provider === "imap") {
      if (!form.imap?.host.trim()) out.push(t("IMAP host"));
      if (!form.imap?.password.trim() && !form.imap?.access_token.trim()) {
        out.push(t("IMAP password or access token"));
      }
    }
    if (form.provider === "graph") {
      if (!form.graph?.client_id.trim()) out.push(t("Client ID"));
      const hasSecret = !!form.graph?.client_secret.trim();
      const hasRefresh = !!form.graph?.refresh_token.trim();
      if (!hasSecret && !hasRefresh) out.push(t("Client secret or refresh token"));
    }
    if (form.provider === "temp" && !form.temp?.password.trim()) {
      out.push(t("Disposable-account password"));
    }
    return out;
  }, [form, t]);

  const confirm = async () => {
    if (missing.length > 0) {
      toast.err(t("Still needed: {fields}", { fields: missing.join(", ") }));
      return;
    }
    await save({
      ...form,
      address: form.address.trim(),
      name: form.name.trim() || form.address.trim(),
      tags: tagText
        .split(",")
        .map((s) => s.trim())
        .filter(Boolean),
      imap: form.provider === "imap" ? form.imap : null,
      graph: form.provider === "graph" ? form.graph : null,
      temp: form.provider === "temp" ? form.temp : null,
    });
  };

  /// Test the form as it stands, without saving it. The backend saves it under
  /// a temporary id, probes it, then restores whatever was there, so a failed
  /// test never leaves a half-configured mailbox in the pool.
  const testDraft = async () => {
    if (missing.length > 0) {
      toast.err(t("Still needed: {fields}", { fields: missing.join(", ") }));
      return;
    }
    setBusy(true);
    setDraftResult("");
    try {
      const result = await mailTestDraft({
        ...form,
        address: form.address.trim(),
        imap: form.provider === "imap" ? form.imap : null,
        graph: form.provider === "graph" ? form.graph : null,
        temp: form.provider === "temp" ? form.temp : null,
      });
      setDraftResult(
        result.ok
          ? t("Connected — {n} message(s) visible in {ms} ms", {
              n: result.message_count,
              ms: result.took_ms,
            })
          : t("Failed: {error}", { error: result.error }),
      );
    } catch (e) {
      setDraftResult(t("Failed: {error}", { error: String(e) }));
    } finally {
      setBusy(false);
    }
  };

  return (
    <DialogModal
      open
      onClose={onClose}
      title={initial.id ? t("Edit mailbox") : t("New mailbox")}
      confirmLabel={t("Save")}
      onConfirm={confirm}
      cancelLabel={t("Cancel")}
      onCancel={onClose}
      maxWidthClassName="max-w-2xl"
    >
      <div className="flex max-h-[70vh] flex-col gap-3 overflow-y-auto py-4">
        <div className="grid grid-cols-2 gap-3">
          <Field
            label={t("Email address")}
            value={form.address}
            onChange={(v) => patch({ address: v })}
            placeholder="user@example.com"
          />
          <Field
            label={t("Label")}
            value={form.name}
            onChange={(v) => patch({ name: v })}
            placeholder={t("optional — defaults to the address")}
          />
        </div>

        <div>
          <Select
            label={t("Provider")}
            size="small"
            value={form.provider}
            onChange={(v) => changeProvider(v as MailProvider)}
            options={MAIL_PROVIDERS.map((p) => ({ value: p, label: PROVIDER_LABELS[p] }))}
          />
          <p className="mt-1 text-paragraph-xs text-text-soft-400">{PROVIDER_HINTS[form.provider]}</p>
        </div>

        {form.provider === "imap" && (
          <div className="flex flex-col gap-3 rounded-lg bg-bg-weak-50 p-3">
            <div className="grid grid-cols-2 gap-3">
              <div onFocus={loadPresets} onMouseEnter={loadPresets}>
                <Select
                  label={t("Preset")}
                  size="small"
                  value=""
                  onChange={applyPreset}
                  options={[
                    { value: "", label: t("Pick a provider…") },
                    ...presets.map((p) => ({ value: p.id, label: p.label })),
                  ]}
                />
              </div>
              <Field
                label={t("Host")}
                value={form.imap?.host ?? ""}
                onChange={(v) => patchImap({ host: v })}
                placeholder="imap.gmail.com"
              />
            </div>
            <div className="grid grid-cols-3 gap-3">
              <Field
                label={t("Port")}
                type="number"
                value={String(form.imap?.port ?? 993)}
                onChange={(v) => patchImap({ port: Number(v) || 0 })}
              />
              <div className="flex items-end pb-1.5">
                <Switch
                  label={t("Implicit TLS")}
                  checked={form.imap?.tls ?? true}
                  onChange={(checked) => patchImap({ tls: checked })}
                />
              </div>
              <Field
                label={t("Folder")}
                value={form.imap?.folder ?? ""}
                onChange={(v) => patchImap({ folder: v })}
                placeholder="INBOX"
              />
            </div>
            <div className="grid grid-cols-2 gap-3">
              <Field
                label={t("Username")}
                value={form.imap?.username ?? ""}
                onChange={(v) => patchImap({ username: v })}
                placeholder={t("defaults to the address")}
              />
              <Field
                label={t("Password / app password")}
                type="password"
                value={form.imap?.password ?? ""}
                onChange={(v) => patchImap({ password: v })}
              />
            </div>
            <Field
              label={t("OAuth2 access token")}
              value={form.imap?.access_token ?? ""}
              onChange={(v) => patchImap({ access_token: v })}
              placeholder={t("optional — used instead of the password")}
              mono
            />
          </div>
        )}

        {form.provider === "graph" && (
          <div className="flex flex-col gap-3 rounded-lg bg-bg-weak-50 p-3">
            <div className="grid grid-cols-2 gap-3">
              <Field
                label={t("Tenant")}
                value={form.graph?.tenant ?? ""}
                onChange={(v) => setForm((f) => ({ ...f, graph: { ...(f.graph ?? emptyGraph()), tenant: v } }))}
                placeholder={t("common, or the tenant id")}
              />
              <Field
                label={t("Client ID")}
                value={form.graph?.client_id ?? ""}
                onChange={(v) => setForm((f) => ({ ...f, graph: { ...(f.graph ?? emptyGraph()), client_id: v } }))}
                mono
              />
            </div>
            <Field
              label={t("Client secret")}
              type="password"
              value={form.graph?.client_secret ?? ""}
              onChange={(v) => setForm((f) => ({ ...f, graph: { ...(f.graph ?? emptyGraph()), client_secret: v } }))}
              placeholder={t("app-only access; leave empty if using a refresh token")}
            />
            <Field
              label={t("Refresh token")}
              value={form.graph?.refresh_token ?? ""}
              onChange={(v) => setForm((f) => ({ ...f, graph: { ...(f.graph ?? emptyGraph()), refresh_token: v } }))}
              placeholder={t("delegated access")}
              mono
            />
            <Field
              label={t("Mailbox (UPN)")}
              value={form.graph?.mailbox ?? ""}
              onChange={(v) => setForm((f) => ({ ...f, graph: { ...(f.graph ?? emptyGraph()), mailbox: v } }))}
              placeholder={t("leave empty for /me (delegated only)")}
            />
          </div>
        )}

        {form.provider === "temp" && (
          <div className="grid grid-cols-2 gap-3 rounded-lg bg-bg-weak-50 p-3">
            <Field
              label={t("API base URL")}
              value={form.temp?.base_url ?? ""}
              onChange={(v) => setForm((f) => ({ ...f, temp: { ...(f.temp ?? emptyTemp()), base_url: v } }))}
              placeholder="https://api.mail.tm"
              mono
            />
            <Field
              label={t("Account password")}
              type="password"
              value={form.temp?.password ?? ""}
              onChange={(v) => setForm((f) => ({ ...f, temp: { ...(f.temp ?? emptyTemp()), password: v } }))}
            />
          </div>
        )}

        {form.provider === "manual" && (
          <div className="rounded-lg bg-bg-weak-50 p-3 text-paragraph-xs text-text-sub-600">
            {t("Nothing to configure. Record the code by hand from the mailbox row once it arrives, and the run log will show it like any polled mailbox.")}
          </div>
        )}

        <div className="grid grid-cols-2 gap-3">
          <Field
            label={t("Verification-code pattern")}
            value={form.code_pattern}
            onChange={(v) => patch({ code_pattern: v })}
            placeholder={t("optional regex, e.g. code=(\\d+)")}
            mono
          />
          <Field
            label={t("Tags")}
            value={tagText}
            onChange={setTagText}
            placeholder={t("comma separated")}
          />
        </div>

        <Textarea
          label={t("Notes")}
          rows={2}
          value={form.notes}
          onChange={(e) => patch({ notes: e.target.value })}
        />

        {initial.id && (
          <div className="flex items-center gap-3 rounded-lg bg-bg-weak-50 px-3 py-2">
            <Checkbox
              label={t("Disable this mailbox")}
              checked={form.status === "disabled"}
              onChange={(e) => patch({ status: e.target.checked ? "disabled" : "available" })}
            />
            {initial.last_code && (
              <span className="ml-auto text-paragraph-xs text-text-sub-600">
                {t("Last code")}: <span className="mono font-semibold">{initial.last_code.code}</span>
              </span>
            )}
          </div>
        )}

        {draftResult && (
          <p
            className={
              draftResult.startsWith(t("Failed"))
                ? "text-paragraph-xs text-[var(--color-error)]"
                : "text-paragraph-xs text-[var(--color-success)]"
            }
          >
            {draftResult}
          </p>
        )}
      </div>

      <div className="mt-1 flex items-center gap-2 border-t border-stroke-soft-200 pt-3">
        <Button variant="neutral" mode="stroke" size="small" disabled={busy} onClick={() => void testDraft()}>
          {busy ? t("Testing…") : t("Test connection")}
        </Button>
        <span className="text-paragraph-xs text-text-soft-400">
          {t("Tests these settings without saving them.")}
        </span>
      </div>
    </DialogModal>
  );
}

/// Display a copyable address without leaking it into a screenshot (the code
/// paths redact it; the pool screen is where the user needs the real thing).
export function AddressCell({ box }: { box: Mailbox }) {
  const t = useT();
  return (
    <div className="flex min-w-0 flex-col">
      <span className="truncate text-label-xs text-text-strong-950">{box.address}</span>
      {box.name && box.name !== box.address && (
        <span className="truncate text-paragraph-xs text-text-soft-400">{box.name}</span>
      )}
      {box.last_code && (
        <span className="mt-0.5 flex items-center gap-1 text-paragraph-xs text-text-sub-600">
          {t("code")}: <span className="mono font-semibold">{box.last_code.code}</span>
        </span>
      )}
    </div>
  );
}

export function ProviderBadge({ provider }: { provider: MailProvider }) {
  const color = provider === "imap" ? "primary" : provider === "graph" ? "information" : provider === "temp" ? "warning" : "gray";
  return (
    <Badge color={color} variant="lighter" size="small">
      {PROVIDER_LABELS[provider]}
    </Badge>
  );
}
