import { Button, DialogModal } from "@proxyshard/shardx-ui-kit";
import Badge from "../../shared/ui/Badge";
import { CountryFlag } from "../../shared/ui/CountryFlag";
import { CopyIcon, RefreshIcon } from "../../shared/icons";
import { clip } from "../../shared/lib/clipboard";
import { toast } from "../../shared/lib/toast";
import { useT } from "../../shared/i18n";
import { useProxyPools, strategyCountry } from "../../entities/proxy-pool";
import { PoolStrategyBadge } from "./PoolTable";

/// Rotation preview: shows which proxy the pool hands out next and lets the
/// user skip a dead one (mark failure) to see the rotation move on.
export function NextProxyDialog({ onClose }: { onClose: () => void }) {
  const t = useT();
  const previewPool = useProxyPools((s) => s.previewPool);
  const previewProxy = useProxyPools((s) => s.previewProxy);
  const previewLoading = useProxyPools((s) => s.previewLoading);
  const refreshPreview = useProxyPools((s) => s.refreshPreview);
  const markFailure = useProxyPools((s) => s.markFailure);

  if (!previewPool) return null;
  const country = strategyCountry(previewPool.strategy);

  return (
    <DialogModal
      open
      onClose={onClose}
      title={t("Next proxy")}
      subtitle={t("Preview which exit IP the pool hands out next, or mark the current one failed to skip it.")}
      confirmLabel={t("Close")}
      onConfirm={onClose}
      cancelLabel={t("Cancel")}
      onCancel={onClose}
    >
      <div className="flex flex-col gap-3 py-4">
        <div className="flex flex-wrap items-center gap-2">
          <span className="text-label-sm font-semibold text-text-strong-950">{previewPool.name}</span>
          <PoolStrategyBadge pool={previewPool} />
        </div>

        {previewLoading ? (
          <div className="flex h-24 items-center justify-center text-paragraph-sm text-text-soft-400">{t("Rolling…")}</div>
        ) : previewProxy ? (
          <div className="rounded-lg bg-bg-weak-50 p-3 ring-1 ring-inset ring-stroke-soft-200">
            <div className="flex items-center justify-between gap-2">
              <div className="min-w-0">
                <div className="truncate text-label-sm text-text-strong-950">{previewProxy.name || `${previewProxy.host}:${previewProxy.port}`}</div>
                <div className="mt-0.5 flex flex-wrap items-center gap-x-2 gap-y-1 text-paragraph-xs text-text-sub-600">
                  <span className="mono">{previewProxy.host}:{previewProxy.port}</span>
                  <Badge color={previewProxy.kind === "socks5" ? "primary" : previewProxy.kind === "https" ? "success" : "gray"} variant="lighter" size="small">{previewProxy.kind.toUpperCase()}</Badge>
                  {previewProxy.country && <span className="inline-flex items-center gap-1"><CountryFlag cc={previewProxy.country} height={14} /> {previewProxy.country}</span>}
                </div>
                {previewProxy.notes && <div className="mt-1 truncate text-paragraph-xs text-text-soft-400">{previewProxy.notes}</div>}
              </div>
            </div>
            <div className="mt-3 flex flex-wrap gap-2">
              <Button
                variant="neutral"
                mode="stroke"
                size="small"
                leftIcon={<CopyIcon className="size-3.5" />}
                onClick={() => { void clip.write(`${previewProxy.host}:${previewProxy.port}`); toast.ok(t("Copied")); }}
              >
                {t("Copy host:port")}
              </Button>
              <Button
                variant="error"
                mode="filled"
                size="small"
                leftIcon={<RefreshIcon className="size-3.5" />}
                onClick={() => markFailure(previewProxy.id)}
                title={previewPool.rotate_on_failure ? t("Records the failure and picks the next proxy") : t("Failure rotation is off for this pool")}
                disabled={!previewPool.rotate_on_failure}
              >
                {t("Mark failed & next")}
              </Button>
            </div>
          </div>
        ) : (
          <div className="rounded-lg bg-bg-weak-50 p-4 text-center text-paragraph-sm text-text-soft-400 ring-1 ring-inset ring-stroke-soft-200">
            {country
              ? t("No proxy available — none of the pool's proxies match country {country}.", { country })
              : t("No proxy available — the pool is empty.")}
          </div>
        )}

        <div className="flex justify-end">
          <Button variant="neutral" mode="stroke" size="small" leftIcon={<RefreshIcon className="size-3.5" />} onClick={() => refreshPreview()}>
            {t("Pick again")}
          </Button>
        </div>
      </div>
    </DialogModal>
  );
}
