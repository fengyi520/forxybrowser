import { useCallback, useEffect, useState } from "react";
import { Button, DialogModal, Input } from "@proxyshard/shardx-ui-kit";
import Badge from "../../shared/ui/Badge";
import { useT } from "../../shared/i18n";
import { projectsCacheEntries, type GlobalCacheEntry } from "../../entities/projects";
import { RefreshIcon, SearchIcon } from "../../shared/icons";

function fmtBytes(n: number): string {
  if (n >= 1024 * 1024) return `${(n / 1024 / 1024).toFixed(1)} MB`;
  if (n >= 1024) return `${(n / 1024).toFixed(1)} KB`;
  return `${n} B`;
}

/// 全局公共缓存条目（URL 级）：跨项目共享的白名单静态资源，谁缓存过、
/// 多大、什么时候、是否已过期一目了然。支持 URL 子串过滤。
export function GlobalCacheEntriesDialog({ onClose }: { onClose: () => void }) {
  const t = useT();
  const [q, setQ] = useState("");
  const [entries, setEntries] = useState<GlobalCacheEntry[] | null>(null);
  const [loading, setLoading] = useState(false);

  const load = useCallback(async (needle: string) => {
    setLoading(true);
    try {
      const res = await projectsCacheEntries(needle.trim() || null);
      setEntries(res.entries);
    } catch {
      setEntries([]);
    } finally {
      setLoading(false);
    }
  }, []);

  useEffect(() => {
    const handle = window.setTimeout(() => void load(q), 250);
    return () => window.clearTimeout(handle);
  }, [q, load]);

  const totalBytes = entries?.reduce((acc, e) => acc + e.bytes, 0) ?? 0;

  return (
    <DialogModal
      open
      onClose={onClose}
      title={t("Global cache entries")}
      cancelLabel={t("Close")}
      onCancel={onClose}
    >
      <div className="flex flex-col gap-3 py-4">
        <div className="flex items-center gap-2">
          <Input
            inputSize="small"
            value={q}
            placeholder={t("Filter by URL substring…")}
            onChange={(e) => setQ(e.target.value)}
          />
          <Button
            variant="neutral" mode="stroke" size="xsmall"
            leftIcon={<RefreshIcon className="size-3.5" />}
            isLoading={loading}
            onClick={() => void load(q)}
          >
            {t("Refresh")}
          </Button>
        </div>

        {entries && (
          <div className="text-paragraph-xs tabular-nums text-text-soft-400">
            {t("Entries")}: {entries.length} · {fmtBytes(totalBytes)}
          </div>
        )}

        {!entries ? (
          <div className="rounded-lg bg-bg-weak-50 px-3 py-4 text-center text-paragraph-xs text-text-soft-400">
            {t("Loading…")}
          </div>
        ) : entries.length === 0 ? (
          <div className="rounded-lg bg-bg-weak-50 px-3 py-4 text-center text-paragraph-xs text-text-soft-400">
            {t("No cached entries match.")}
          </div>
        ) : (
          <div className="flex max-h-80 flex-col gap-1 overflow-y-auto">
            {entries.map((e) => (
              <div
                key={e.key}
                className="flex items-center justify-between gap-2 rounded-lg bg-bg-weak-50 px-3 py-1.5"
              >
                <div className="flex min-w-0 items-center gap-2">
                  <Badge
                    color={e.expired ? "warning" : "success"}
                    variant="light"
                    size="small"
                  >
                    {e.expired ? t("Expired") : t("Fresh")}
                  </Badge>
                  <span className="truncate font-mono text-[11px] text-text-strong-950" title={e.url}>
                    {e.url}
                  </span>
                </div>
                <div className="flex shrink-0 items-center gap-2 text-paragraph-xs tabular-nums text-text-soft-400">
                  <span>{new Date(e.fetched_at * 1000).toLocaleString()}</span>
                  <span className="text-text-strong-950">{fmtBytes(e.bytes)}</span>
                </div>
              </div>
            ))}
          </div>
        )}

        <p className="m-0 text-paragraph-xs text-text-soft-400">
          <SearchIcon className="mr-1 inline size-3 align-[-1px]" />
          {t("These entries are served to every profile without a refetch until they expire (TTL max 7 days).")}
        </p>
      </div>
    </DialogModal>
  );
}
