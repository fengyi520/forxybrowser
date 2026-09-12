import { useEffect, useMemo, useState } from "react";
import { Checkbox, DialogModal, Input, Select } from "@proxyshard/shardx-ui-kit";
import { toast } from "../../../shared/model/toast";
import { useT } from "../../../shared/i18n";
import type { ProfileMeta, ProfileCookie } from "../../../entities/profile";
import { cookiesList, cookiesSaveRuntime, cookiesDelete } from "../../../entities/profile";

const emptyRow = (): ProfileCookie => ({
  domain: "",
  name: "",
  value: "",
  path: "/",
  expires: null,
  secure: false,
  http_only: false,
  same_site: null,
});

const SAME_SITE_OPTIONS = [
  { value: "", label: "\u2014 unspecified \u2014" },
  { value: "Lax", label: "Lax" },
  { value: "Strict", label: "Strict" },
  { value: "None", label: "None" },
];

const fmtExpires = (e: number | null) =>
  e == null ? "" : new Date(e * 1000).toLocaleDateString();

/** Modal editor for the account cookies bound to one profile's window. */
export function CookieEditorDialog({
  profile,
  isRunning,
  onClose,
  onSaved,
}: {
  profile: ProfileMeta;
  isRunning: boolean;
  onClose: () => void;
  onSaved: () => void;
}) {
  const t = useT();
  const [rows, setRows] = useState<ProfileCookie[]>([]);
  const [filter, setFilter] = useState("");
  const [loading, setLoading] = useState(true);
  const [saving, setSaving] = useState(false);

  useEffect(() => {
    let alive = true;
    setLoading(true);
    cookiesList(profile.id)
      .then((list) => { if (alive) setRows(list); })
      .catch((e) => toast.err(String(e)))
      .finally(() => { if (alive) setLoading(false); });
    return () => { alive = false; };
  }, [profile.id]);

  const visible = useMemo(() => {
    const q = filter.trim().toLowerCase();
    if (!q) return rows;
    return rows.filter(
      (r) =>
        r.domain.toLowerCase().includes(q) || r.name.toLowerCase().includes(q),
    );
  }, [rows, filter]);

  const patch = (i: number, part: Partial<ProfileCookie>) =>
    setRows((rs) => rs.map((r, idx) => (idx === i ? { ...r, ...part } : r)));

  const addRow = () => setRows((rs) => [...rs, emptyRow()]);

  const removeRow = async (row: ProfileCookie) => {
    setRows((rs) => rs.filter((r) => r !== row));
    try {
      await cookiesDelete(profile.id, [row]);
      toast.ok(t("Cookie deleted"));
    } catch (e) {
      toast.err(String(e));
    }
  };

  const save = async () => {
    setSaving(true);
    try {
      await cookiesSaveRuntime(profile.id, rows);
      toast.ok(
        isRunning
          ? t("Saved {n} cookies — applied to the live window", { n: rows.length })
          : t("Saved {n} cookies — applied on next launch", { n: rows.length }),
      );
      onSaved();
    } catch (e) {
      toast.err(String(e));
    } finally {
      setSaving(false);
    }
  };

  return (
    <DialogModal
      open
      onClose={onClose}
      title={`${t("Bound cookies")} \u2014 ${profile.name}`}
      subtitle={
        isRunning
          ? t("The window is running — edits apply immediately.")
          : t("The window is stopped — edits are stored and applied on the next launch.")
      }
      confirmLabel={saving ? t("Saving…") : t("Save all")}
      onConfirm={save}
      isLoading={saving}
      cancelLabel={t("Cancel")}
      onCancel={onClose}
      maxWidthClassName="max-w-5xl"
      bodyClassName="overflow-hidden"
    >
      <div className="flex flex-col gap-3 py-4">
        <div className="flex items-center gap-3">
          <Input
            className="max-w-xs"
            placeholder={t("Filter by domain or name")}
            value={filter}
            onChange={(e) => setFilter(e.target.value)}
            inputSize="small"
          />
          <button
            type="button"
            onClick={addRow}
            className="rounded-md border border-stroke-soft-200 px-3 py-1.5 text-label-xs text-text-strong-950 hover:bg-bg-weak-50"
          >
            {t("+ Add cookie")}
          </button>
          <span className="ml-auto text-label-xs text-text-sub-600">
            {t("{n} cookies", { n: rows.length })}
          </span>
        </div>

        {loading ? (
          <div className="flex h-40 items-center justify-center text-label-sm text-text-sub-600">
            {t("Loading cookies…")}
          </div>
        ) : (
          <div className="max-h-[52vh] overflow-auto rounded-lg border border-stroke-soft-200">
            {/* header */}
            <div className="grid grid-cols-[1.1fr_1fr_1.6fr_0.7fr_auto_auto_5.5rem_2rem] items-center gap-2 border-b border-stroke-soft-200 bg-bg-weak-50 px-3 py-2 text-label-xs font-medium text-text-sub-600">
              <span>{t("Domain")}</span>
              <span>{t("Name")}</span>
              <span>{t("Value")}</span>
              <span>{t("Path")}</span>
              <span className="text-center">{t("Secure")}</span>
              <span className="text-center">{t("HttpOnly")}</span>
              <span className="text-center">{t("SameSite / Expires")}</span>
              <span />
            </div>
            {visible.length === 0 ? (
              <div className="flex h-24 items-center justify-center text-label-sm text-text-sub-600">
                {t("No cookies yet — add one above, or export from a logged-in window and edit here.")}
              </div>
            ) : (
              visible.map((row, i) => (
                <div
                  key={`${row.domain}|${row.name}|${i}`}
                  className="grid grid-cols-[1.1fr_1fr_1.6fr_0.7fr_auto_auto_5.5rem_2rem] items-center gap-2 border-b border-stroke-soft-100 px-3 py-1.5 last:border-b-0"
                >
                  <Input
                    value={row.domain}
                    onChange={(e) => patch(i, { domain: e.target.value })}
                    placeholder=".example.com"
                    inputSize="small"
                  />
                  <Input
                    value={row.name}
                    onChange={(e) => patch(i, { name: e.target.value })}
                    placeholder="sessionid"
                    inputSize="small"
                  />
                  <Input
                    value={row.value}
                    onChange={(e) => patch(i, { value: e.target.value })}
                    placeholder="value"
                    inputSize="small"
                  />
                  <Input
                    value={row.path}
                    onChange={(e) => patch(i, { path: e.target.value })}
                    inputSize="small"
                  />
                  <div className="flex justify-center">
                    <Checkbox
                      checked={row.secure}
                      onChange={(e) => patch(i, { secure: e.target.checked })}
                    />
                  </div>
                  <div className="flex justify-center">
                    <Checkbox
                      checked={row.http_only}
                      onChange={(e) => patch(i, { http_only: e.target.checked })}
                    />
                  </div>
                  <div
                    className="flex items-center gap-1"
                    title={`${row.same_site ?? "-"} · ${row.expires ? fmtExpires(row.expires) : t("Session cookie")}`}
                  >
                    <Select
                      size="small"
                      value={row.same_site ?? ""}
                      onChange={(v) => patch(i, { same_site: v || null })}
                      options={SAME_SITE_OPTIONS}
                    />
                    <span className="text-label-xs text-text-sub-400">
                      {row.expires ? fmtExpires(row.expires) : t("Session cookie")}
                    </span>
                  </div>
                  <button
                    type="button"
                    onClick={() => removeRow(row)}
                    className="text-label-xs text-text-sub-400 hover:text-error-600"
                    title={t("Delete this cookie")}
                  >
                    {"\u2715"}
                  </button>
                </div>
              ))
            )}
          </div>
        )}
      </div>
    </DialogModal>
  );
}
