import { useEffect, useMemo, useState } from "react";
import { Button, DialogModal, Input, Select, Switch } from "@proxyshard/shardx-ui-kit";
import { SettingsCard } from "../../../shared/ui/SettingsCard";
import Badge from "../../../shared/ui/Badge";
import { CopyField } from "../../../shared/ui/CopyField";
import { toast } from "../../../shared/model/toast";
import { confirmModal } from "../../../shared/model/confirm";
import { useT } from "../../../shared/i18n";
import {
  API_KEY_LIFETIMES,
  apiKeysCreate,
  apiKeysDelete,
  apiKeysList,
  apiKeysRotate,
  apiKeysUpdate,
  type ApiKey,
} from "../../../entities/settings";
import { projectsList, type Project } from "../../../entities/projects";

/// Unix seconds -> "YYYY-MM-DD HH:MM" (local time).
function fmtDate(ts: number | null): string {
  if (ts == null) return "";
  const d = new Date(ts * 1000);
  const pad = (n: number) => String(n).padStart(2, "0");
  return `${d.getFullYear()}-${pad(d.getMonth() + 1)}-${pad(d.getDate())} ${pad(d.getHours())}:${pad(d.getMinutes())}`;
}

/// Long-lived scoped API keys: create, toggle, rotate and delete. The full
/// secret is shown exactly once (create/rotate); stored rows keep only the
/// `fx_xxxx…` prefix. A key can be read-only and/or bound to one project so
/// multi-task automation does not need the master JWT.
export function ApiKeysCard() {
  const t = useT();
  const [keys, setKeys] = useState<ApiKey[] | null>(null);
  const [projects, setProjects] = useState<Project[]>([]);
  const [loadErr, setLoadErr] = useState<string | null>(null);
  const [busy, setBusy] = useState(false);
  // create form
  const [draftName, setDraftName] = useState("");
  const [draftPerm, setDraftPerm] = useState("read");
  const [draftProject, setDraftProject] = useState(""); // "" = any project
  const [draftExpiry, setDraftExpiry] = useState(""); // "" = never
  // single-use secret dialog
  const [secret, setSecret] = useState<{ name: string; value: string } | null>(null);

  const refresh = () => {
    apiKeysList()
      .then(setKeys)
      .catch((e) => { setLoadErr(String(e)); setKeys([]); });
    projectsList().then(setProjects).catch(() => {});
  };
  useEffect(() => { refresh(); }, []);

  const projectName = useMemo(() => {
    const m = new Map(projects.map((p) => [p.id, p.name]));
    return (id: string | null) => (id ? (m.get(id) ?? id) : "");
  }, [projects]);

  const create = async () => {
    if (!draftName.trim()) { toast.err(t("Name required")); return; }
    setBusy(true);
    try {
      const created = await apiKeysCreate({
        name: draftName.trim(),
        permissions: draftPerm === "write" ? ["read", "write"] : ["read"],
        project_id: draftProject === "" ? null : draftProject,
        expires_in_secs: draftExpiry === "" ? null : Number(draftExpiry),
      });
      setKeys((ks) => (ks ? [...ks, created] : [created]));
      setDraftName(""); setDraftPerm("read"); setDraftProject(""); setDraftExpiry("");
      setSecret({ name: created.name, value: created.secret });
    } catch (e) { toast.err(String(e)); }
    finally { setBusy(false); }
  };

  const toggle = async (k: ApiKey, enabled: boolean) => {
    try {
      const out = await apiKeysUpdate(k.id, { enabled });
      setKeys((ks) => ks?.map((x) => (x.id === k.id ? out : x)) ?? ks);
    } catch (e) { toast.err(String(e)); }
  };

  const rotate = async (k: ApiKey) => {
    const ok = await confirmModal({
      title: t("Rotate key"),
      message: t('A new secret is generated and the old one stops working immediately. Continue?'),
    });
    if (!ok) return;
    setBusy(true);
    try {
      const out = await apiKeysRotate(k.id);
      setKeys((ks) => ks?.map((x) => (x.id === k.id ? out : x)) ?? ks);
      setSecret({ name: out.name, value: out.secret });
    } catch (e) { toast.err(String(e)); }
    finally { setBusy(false); }
  };

  const remove = async (k: ApiKey) => {
    const ok = await confirmModal({
      title: t("Delete key"),
      message: t("Key {name} stops working immediately. Continue?", { name: k.name }),
      danger: true,
    });
    if (!ok) return;
    try {
      await apiKeysDelete(k.id);
      setKeys((ks) => ks?.filter((x) => x.id !== k.id) ?? ks);
    } catch (e) { toast.err(String(e)); }
  };

  const expiryLabel = (k: ApiKey) => {
    if (k.expires_at == null) return t("Never");
    const expired = k.expires_at * 1000 <= Date.now();
    return `${expired ? `${t("Expired")} · ` : ""}${fmtDate(k.expires_at)}`;
  };

  const permBadge = (k: ApiKey) => {
    const write = k.permissions.includes("write");
    return (
      <Badge color={write ? "primary" : "information"} variant="lighter" size="small">
        {write ? t("Read + write") : t("Read only")}
      </Badge>
    );
  };

  return (
    <SettingsCard title={t("API keys")}>
      <p className="m-0 mb-3 text-paragraph-xs text-text-soft-400">
        {t("Long-lived bearer keys for the local Automation API. Each key can be read-only and/or limited to one project, so a second automation never needs the master token. The full secret is shown only once when created or rotated; afterwards only the prefix remains.")}
      </p>
      {loadErr && <p className="m-0 mb-3 text-paragraph-xs text-error-base">loadErr: {loadErr}</p>}

      {/* create row */}
      <div className="mb-4 grid grid-cols-2 gap-3 lg:grid-cols-[1fr_160px_1fr_150px_auto]">
        <Input
          label={t("Key name")}
          inputSize="small"
          value={draftName}
          placeholder={t("e.g. nightly job")}
          onChange={(e) => setDraftName(e.target.value)}
        />
        <Select
          label={t("Permission")}
          size="small"
          value={draftPerm}
          onChange={setDraftPerm}
          options={[
            { value: "read", label: t("Read only") },
            { value: "write", label: t("Read + write") },
          ]}
        />
        <Select
          label={t("Project")}
          size="small"
          value={draftProject}
          onChange={setDraftProject}
          options={[
            { value: "", label: t("Any project") },
            ...projects.map((p) => ({ value: p.id, label: p.name })),
          ]}
        />
        <Select
          label={t("Expires")}
          size="small"
          value={draftExpiry}
          onChange={setDraftExpiry}
          options={API_KEY_LIFETIMES.map((o) => ({
            value: o.value === null ? "" : String(o.value),
            label: t(o.label),
          }))}
        />
        <div className="flex items-end">
          <Button
            variant="primary"
            mode="filled"
            size="small"
            isLoading={busy}
            onClick={create}
          >
            {t("Create key")}
          </Button>
        </div>
      </div>

      {/* key rows */}
      {keys === null ? (
        <p className="m-0 text-paragraph-xs text-text-soft-400">{t("Loading\u2026")}</p>
      ) : keys.length === 0 ? (
        <p className="m-0 text-paragraph-xs text-text-soft-400">{t("No API keys yet — create the first one above.")}</p>
      ) : (
        <div className="flex flex-col overflow-hidden rounded-lg ring-1 ring-inset ring-stroke-soft-200">
          {keys.map((k, i) => {
            const bound = projectName(k.project_id);
            return (
              <div
                key={k.id}
                className={`flex flex-wrap items-center gap-x-4 gap-y-2 px-3 py-2.5 ${
                  i === 0 ? "" : "border-t border-stroke-soft-200"
                }`}
              >
                <div className="min-w-0 flex-1">
                  <div className="flex flex-wrap items-center gap-2">
                    <span className="text-label-xs text-text-strong-950">{k.name}</span>
                    {permBadge(k)}
                    {!k.enabled && (
                      <Badge color="gray" variant="filled" size="small">{t("Disabled")}</Badge>
                    )}
                    {bound && (
                      <Badge color="information" variant="stroke" size="small" title={t("Bound to one project")}>
                        {t("Project")}: {bound}
                      </Badge>
                    )}
                  </div>
                  <div className="mt-1 flex flex-wrap items-center gap-x-3 gap-y-1 text-paragraph-xs text-text-soft-400">
                    <span className="mono">{k.key_prefix}…</span>
                    <span>{t("Expires")}: {expiryLabel(k)}</span>
                    <span>{t("Created")}: {fmtDate(k.created_at)}</span>
                    {k.last_used_at != null && <span>{t("Last used")}: {fmtDate(k.last_used_at)}</span>}
                  </div>
                </div>
                <div className="flex items-center gap-2">
                  <Switch checked={k.enabled} onChange={(c) => toggle(k, c)} />
                  <Button variant="neutral" mode="stroke" size="xsmall" onClick={() => rotate(k)}>
                    {t("Rotate")}
                  </Button>
                  <Button variant="error" mode="ghost" size="xsmall" onClick={() => remove(k)}>
                    {t("Delete")}
                  </Button>
                </div>
              </div>
            );
          })}
        </div>
      )}

      {/* one-time secret */}
      <DialogModal
        open={!!secret}
        onClose={() => setSecret(null)}
        title={t("API key generated")}
        subtitle={secret?.name ?? ""}
        hideFooter
        showClose
      >
        <div className="flex flex-col gap-2 py-2">
          <p className="m-0 text-paragraph-xs text-text-soft-400">
            {t("Copy the secret now — it is shown only once and cannot be recovered later.")}
          </p>
          {secret && <CopyField value={secret.value} secret />}
        </div>
      </DialogModal>
    </SettingsCard>
  );
}
