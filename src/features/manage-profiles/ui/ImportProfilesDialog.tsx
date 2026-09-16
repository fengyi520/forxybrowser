import { useMemo, useRef, useState } from "react";
import { Button, DialogModal } from "@proxyshard/shardx-ui-kit";
import { DownloadIcon, UploadIcon } from "../../../shared/icons";
import { useT } from "../../../shared/i18n";
import { toast } from "../../../shared/lib/toast";
import { saveTextAs } from "../../../shared/lib/utils";
import { clip } from "../../../shared/lib/clipboard";
import { storeBus } from "../../../shared/lib/storeBus";
import { useProfile } from "../../../entities/profile";
import { defaultForm, toStored } from "../../../entities/profile/model/form";
import { profileImport } from "../../../entities/profile/model/api";
import {
  detectMapping,
  FIELDS,
  matrixToRows,
  parseCsv,
  rowsWithName,
  type FieldKey,
  type Row,
} from "../model/importTable";

async function readTable(file: File, skipFirst: boolean): Promise<{ headers: string[]; rows: Row[] }> {
  const lower = file.name.toLowerCase();
  if (lower.endsWith(".xlsx") || lower.endsWith(".xls")) {
    const XLSX = await import("xlsx");
    const wb = XLSX.read(await file.arrayBuffer(), { type: "array" });
    const sheet = wb.Sheets[wb.SheetNames[0]];
    const matrix = XLSX.utils.sheet_to_json<unknown[]>(sheet, { header: 1, defval: "", raw: false });
    return matrixToRows(matrix, skipFirst);
  }
  if (lower.endsWith(".csv")) {
    return parseCsv(await file.text(), skipFirst);
  }
  throw new Error("Unsupported file type");
}

export function ImportProfilesDialog({ open, onClose }: { open: boolean; onClose: () => void }) {
  const t = useT();
  const reload = useProfile((s) => s.reload);
  // Select the raw arrays (stable identities) and derive the sets with
  // useMemo. A selector that builds a new Set on every call would return a new
  // reference each store read, which makes zustand v5's useSyncExternalStore
  // loop forever.
  const proxies = useProfile((s) => s.proxies);
  const profiles = useProfile((s) => s.profiles);
  const knownProxyIds = useMemo(() => new Set(proxies.map((p) => p.id)), [proxies]);
  const knownQuickCodes = useMemo(
    () => new Set(profiles.map((p) => (p.quick_code ?? "").toLowerCase()).filter(Boolean)),
    [profiles],
  );
  const fileRef = useRef<HTMLInputElement>(null);
  const [fileName, setFileName] = useState("");
  const [headers, setHeaders] = useState<string[]>([]);
  const [rows, setRows] = useState<Row[]>([]);
  const [mapping, setMapping] = useState<Partial<Record<FieldKey, string>>>({});
  const [skipFirst, setSkipFirst] = useState(false);
  const [busy, setBusy] = useState(false);

  const reset = () => {
    setFileName(""); setHeaders([]); setRows([]); setMapping({}); setSkipFirst(false);
    if (fileRef.current) fileRef.current.value = "";
  };

  const close = () => { if (!busy) { reset(); onClose(); } };

  const loadFile = async (file: File | undefined, skip = skipFirst) => {
    if (!file) return;
    const lower = file.name.toLowerCase();
    if (!lower.endsWith(".csv") && !lower.endsWith(".xlsx") && !lower.endsWith(".xls")) {
      toast.err(t("Unsupported file type"));
      return;
    }
    try {
      const parsed = await readTable(file, skip);
      setFileName(file.name);
      setHeaders(parsed.headers);
      setRows(parsed.rows);
      setMapping(detectMapping(parsed.headers));
    } catch {
      reset();
      toast.err(t("Could not read the selected file"));
    }
  };

  const validRows = useMemo(
    () => rowsWithName(rows, mapping),
    [rows, mapping.name],
  );

  const importRows = async () => {
    if (validRows.length === 0) return;
    setBusy(true);
    try {
      const payloads = validRows.map((row) => {
        const nameKey = mapping.name ?? "";
        const notesKey = mapping.notes ?? "";
        const proxyKey = mapping.proxy_id ?? "";
        const folderKey = mapping.folder ?? "";
        const codeKey = mapping.quick_code ?? "";
        const form = defaultForm();
        form.name = String(row[nameKey] ?? "").trim();
        form.notes = notesKey ? String(row[notesKey] ?? "").trim() : "";
        form.proxy_id = proxyKey ? (String(row[proxyKey] ?? "").trim() || null) : null;
        const payload = toStored(form, null);
        // CSV import carries environment basics only. Validate the proxy id so
        // a typo does not silently create a profile pointing at nothing.
        if (form.proxy_id && !knownProxyIds.has(form.proxy_id)) {
          throw new Error(`Unknown proxy id: ${form.proxy_id}`);
        }
        const folder = folderKey ? String(row[folderKey] ?? "").trim() : "";
        const code = codeKey ? String(row[codeKey] ?? "").trim() : "";
        if (folder) payload._meta.folder = folder;
        if (code) payload._meta.quick_code = code;
        return payload;
      });
      // Validate the whole file before writing anything: a duplicate code in
      // the file itself would otherwise land as two identical quick codes.
      const codes = validRows
        .map((r) => (mapping.quick_code ? String(r[mapping.quick_code] ?? "").trim().toLowerCase() : ""))
        .filter(Boolean);
      const seen = new Set<string>();
      for (const code of codes) {
        if (knownQuickCodes.has(code) || seen.has(code)) {
          throw new Error(`Duplicate quick code: ${code}`);
        }
        seen.add(code);
      }
      const n = await profileImport(payloads);
      await reload();
      storeBus.emit("profiles");
      toast.ok(t("Imported {n} profiles from file", { n }));
      reset();
      onClose();
    } catch (e) {
      toast.err(String(e));
    } finally {
      setBusy(false);
    }
  };

  const downloadTemplate = async () => {
    // Native save dialog + Rust write — blob anchor downloads are dropped by
    // the Tauri WebView, so the browser-style download never saved a file.
    const csv = "Name,Notes,Folder,Quick code,Proxy ID\nMy first profile,,Sales,CODE01,\n";
    const saved = await saveTextAs(
      "forxybrowser-profiles-template.csv",
      "\ufeff" + csv,
      [{ name: "CSV", extensions: ["csv"] }],
    );
    if (saved) toast.ok(t("Template CSV downloaded"));
  };

  const importClipboard = async () => {
    try {
      const text = await clip.read();
      if (!text.trim()) { toast.err(t("Clipboard is empty")); return; }
      const data = JSON.parse(text);
      const arr = Array.isArray(data) ? data : [data];
      const n = await profileImport(arr);
      await reload();
      storeBus.emit("profiles");
      toast.ok(t("Imported {n} profiles from file", { n }));
      reset();
      onClose();
    } catch (e) {
      toast.err(String(e));
    }
  };

  return (
    <DialogModal
      open={open}
      onClose={close}
      icon={<UploadIcon className="size-5" />}
      title={t("Import profiles from file")}
      subtitle={t("The file needs a header row. Only Name is required; everything else can be filled later.")}
      maxWidthClassName="w-[760px] max-w-[calc(100vw-2rem)]"
      onConfirm={importRows}
      confirmLabel={t("Import {n} profiles", { n: validRows.length })}
      isDisabled={validRows.length === 0 || !mapping.name}
      isLoading={busy}
      cancelLabel={t("Cancel")}
      onCancel={close}
    >
      <div className="flex flex-col gap-4 py-4">
        <div className="flex flex-wrap items-center gap-2">
          <input
            ref={fileRef}
            type="file"
            accept=".csv,.xlsx,.xls,text/csv,application/vnd.openxmlformats-officedocument.spreadsheetml.sheet,application/vnd.ms-excel"
            className="hidden"
            onChange={(e) => void loadFile(e.target.files?.[0])}
          />
          <Button variant="primary" mode="filled" size="small" onClick={() => fileRef.current?.click()}>
            {t("Choose CSV / Excel")}
          </Button>
          <Button variant="neutral" mode="stroke" size="small" leftIcon={<DownloadIcon className="size-4" />} onClick={downloadTemplate}>
            {t("Download CSV template")}
          </Button>
          <Button variant="neutral" mode="stroke" size="small" onClick={() => void importClipboard()}>
            {t("Import from clipboard JSON")}
          </Button>
          {fileName && <span className="text-paragraph-xs text-text-sub-600">{fileName}</span>}
        </div>

        {headers.length > 0 && (
          <>
            <label className="flex w-fit items-center gap-2 text-paragraph-xs text-text-sub-600">
              <input
                type="checkbox"
                checked={skipFirst}
                onChange={(e) => {
                  const next = e.target.checked;
                  setSkipFirst(next);
                  if (fileRef.current?.files?.[0]) void loadFile(fileRef.current.files[0], next);
                }}
              />
              {t("Skip the first line")}
            </label>

            <div>
              <div className="mb-2 text-label-xs text-text-strong-950">{t("Map columns")}</div>
              <div className="grid grid-cols-1 gap-2 sm:grid-cols-2">
                {FIELDS.map((field) => (
                  <label key={field.key} className="flex items-center gap-2">
                    <span className="w-24 shrink-0 text-paragraph-xs text-text-sub-600">
                      {t(field.label)}{"required" in field && field.required ? " *" : ""}
                    </span>
                    <select
                      className="min-w-0 flex-1 rounded-8 border border-stroke-soft-200 bg-bg-white-0 px-2 py-1.5 text-paragraph-xs text-text-strong-950"
                      value={mapping[field.key] ?? ""}
                      onChange={(e) => setMapping((m) => ({ ...m, [field.key]: e.target.value || undefined }))}
                    >
                      <option value="">{t("Skip")}</option>
                      {headers.map((h) => <option key={h} value={h}>{h}</option>)}
                    </select>
                  </label>
                ))}
              </div>
            </div>

            <div>
              <div className="mb-2 flex items-center justify-between">
                <span className="text-label-xs text-text-strong-950">{t("Preview first 5 rows")}</span>
                <span className="text-paragraph-xs text-text-sub-600">
                  {t("Rows to import")}: {validRows.length}
                </span>
              </div>
              <div className="overflow-x-auto rounded-8 ring-1 ring-inset ring-stroke-soft-200">
                <table className="w-full border-collapse text-left text-paragraph-xs">
                  <thead className="bg-bg-weak-50 text-text-soft-400">
                    <tr>{headers.map((h) => <th key={h} className="whitespace-nowrap px-3 py-2 font-medium">{h}</th>)}</tr>
                  </thead>
                  <tbody>
                    {rows.slice(0, 5).map((row, i) => (
                      <tr key={i} className="border-t border-stroke-soft-200 text-text-sub-600">
                        {headers.map((h) => <td key={h} className="max-w-[220px] truncate px-3 py-2">{row[h]}</td>)}
                      </tr>
                    ))}
                  </tbody>
                </table>
              </div>
              {validRows.length === 0 && <p className="mt-2 text-paragraph-xs text-error-base">{t("No valid rows")}</p>}
            </div>
          </>
        )}
      </div>
    </DialogModal>
  );
}
