import { useEffect, useState } from "react";
import { open, save as saveDialog } from "@tauri-apps/plugin-dialog";
import { openPath } from "@tauri-apps/plugin-opener";
import { Button, Input } from "@proxyshard/shardx-ui-kit";
import { FolderIcon, RefreshIcon, UploadIcon, DownloadIcon, RestoreIcon } from "../../../shared/icons";
import { toast } from "../../../shared/model/toast";
import { useT } from "../../../shared/i18n";
import {
  backupCreate, backupRestore,
  syncDirGet, syncDirSet, syncDirScan, syncDirImport, backupToSyncDir,
  type SyncArchiveInfo, type BackupManifest, type RestoreReport,
} from "../../../entities/settings";
import { confirmModal } from "../../../shared/lib/confirm";

/**
 * Backup & sync (P1/P3):
 *  - one-file whole-data backup / restore (.fxbackup)
 *  - a configured sync directory holding per-profile .fxprofile archives,
 *    exportable/importable on demand
 */
export function BackupCard() {
  const t = useT();
  const [syncDir, setSyncDir] = useState<string>("");
  const [archives, setArchives] = useState<SyncArchiveInfo[]>([]);
  const [busy, setBusy] = useState(false);

  const refresh = async () => {
    const dir = await syncDirGet().catch(() => null);
    setSyncDir(dir ?? "");
    const list = await syncDirScan().catch(() => []);
    setArchives(list);
  };
  useEffect(() => { void refresh(); }, []);

  const pickDir = async () => {
    const dir = await open({ directory: true, title: t("Backup / sync directory") });
    if (typeof dir !== "string") return;
    await syncDirSet(dir);
    setSyncDir(dir);
    toast.ok(t("Backup directory set"));
    await refresh();
  };

  const clearDir = async () => {
    if (await confirmModal({
      title: t("Clear backup directory"),
      message: t("Unset the backup / sync directory? Existing archives on disk are kept."),
    }) !== true) return;
    await syncDirSet(null);
    setSyncDir("");
    setArchives([]);
    toast.ok(t("Backup directory cleared"));
  };

  const fullBackup = async () => {
    const path = await saveDialog({
      defaultPath: `forxy-backup-@${Math.floor(Date.now() / 1000)}.fxbackup`,
      filters: [{ name: "Forxy backup", extensions: ["fxbackup"] }],
    });
    if (typeof path !== "string") return;
    setBusy(true);
    try {
      const m: BackupManifest = await backupCreate(path);
      toast.ok(t("Backup created") + ` — ${m.profile_count} profiles, ${m.size_bytes} bytes`);
      const dir = path.replace(/[/\\][^/\\]*$/, "");
      try { await openPath(dir); } catch {}
    } catch (e) { toast.err(String(e)); } finally { setBusy(false); }
  };

  const restoreBackup = async () => {
    const path = await open({
      multiple: false, directory: false, title: t("Select a backup to restore"),
      filters: [{ name: "Forxy backup", extensions: ["fxbackup"] }, { name: "All files", extensions: ["*"] }],
    });
    if (typeof path !== "string") return;
    if (await confirmModal({
      title: t("Restore backup"),
      message: t("Restore this backup? Local profiles and config with the same id/name are never overwritten — new ones are added only."),
    }) !== true) return;
    setBusy(true);
    try {
      const r: RestoreReport = await backupRestore(path);
      toast.ok(
        t("Restore done") +
        ` — +${r.restored_profiles} profiles, +${r.restored_cookies} cookie sets, +${r.restored_fingerprints} fingerprints` +
        (r.skipped_profiles.length > 0 ? `; skipped ${r.skipped_profiles.length} existing` : ""),
      );
    } catch (e) { toast.err(String(e)); } finally { setBusy(false); }
  };

  const exportAllToSync = async () => {
    if (!syncDir) { toast.err(t("Set a backup directory first")); return; }
    setBusy(true);
    try {
      const list = await backupToSyncDir([]);
      toast.ok(t("Exported") + ` ${list.length} profiles → ${syncDir}`);
      await refresh();
    } catch (e) { toast.err(String(e)); } finally { setBusy(false); }
  };

  const importFromSync = async () => {
    if (!syncDir) { toast.err(t("Set a backup directory first")); return; }
    setBusy(true);
    try {
      const results = await syncDirImport();
      toast.ok(t("Imported") + ` ${results.length} profiles from ${syncDir}`);
      await refresh();
    } catch (e) { toast.err(String(e)); } finally { setBusy(false); }
  };

  return (
    <div className="flex flex-col gap-3">
      <div className="flex items-center gap-2">
        <Input
          className="min-w-0 flex-1 mono"
          value={syncDir}
          readOnly
          placeholder={t("No backup directory set")}
        />
        <Button variant="neutral" mode="stroke" size="small" leftIcon={<FolderIcon className="size-4" />} onClick={pickDir}>
          {t("Choose")}
        </Button>
        <Button variant="neutral" mode="ghost" size="small" onClick={clearDir}>
          {t("Clear")}
        </Button>
      </div>

      <div className="flex flex-wrap items-center gap-2">
        <Button variant="neutral" mode="stroke" size="small" leftIcon={<DownloadIcon className="size-4" />} isLoading={busy} onClick={fullBackup}>
          {t("Full backup")}
        </Button>
        <Button variant="neutral" mode="stroke" size="small" leftIcon={<RestoreIcon className="size-4" />} isLoading={busy} onClick={restoreBackup}>
          {t("Restore backup")}
        </Button>
        <Button variant="neutral" mode="stroke" size="small" leftIcon={<UploadIcon className="size-4" />} isLoading={busy} onClick={exportAllToSync} disabled={!syncDir}>
          {t("Export all → sync dir")}
        </Button>
        <Button variant="neutral" mode="stroke" size="small" leftIcon={<DownloadIcon className="size-4" />} isLoading={busy} onClick={importFromSync} disabled={!syncDir}>
          {t("Import from sync dir")}
        </Button>
        <Button variant="neutral" mode="ghost" size="small" leftIcon={<RefreshIcon className="size-4" />} onClick={refresh}>
          {t("Refresh")}
        </Button>
      </div>

      {archives.length > 0 && (
        <div className="overflow-hidden rounded-lg ring-1 ring-inset ring-stroke-soft-200">
          {archives.map((a) => (
            <div key={a.path} className="flex items-center gap-2 border-t border-stroke-soft-200 px-3 py-1.5 text-paragraph-xs text-text-sub-600 first:border-t-0">
              <span className="min-w-0 flex-1 truncate font-mono">{a.name}</span>
              <span className="shrink-0 text-text-soft-400">{(a.size_bytes / 1024).toFixed(1)} KB</span>
              <span className="shrink-0 text-text-soft-400">{new Date(a.modified_ms).toLocaleString()}</span>
            </div>
          ))}
        </div>
      )}

      <p className="m-0 text-paragraph-xs text-text-soft-400">
        {t("A backup packs every profile (config + user-data + decrypted cookies), the fingerprint library and launcher config into one file. The sync directory holds per-profile .fxprofile archives you can push or pull on demand — handy for moving profiles between machines.")}
      </p>
    </div>
  );
}
