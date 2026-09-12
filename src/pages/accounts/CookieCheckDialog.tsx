import { useMemo, useState } from "react";
import { Button, DialogModal } from "@proxyshard/shardx-ui-kit";
import Badge from "../../shared/ui/Badge";
import { InfoIcon, RefreshIcon } from "../../shared/icons";
import { toast } from "../../shared/lib/toast";
import { useT } from "../../shared/i18n";
import { useAccounts, type BatchCookieCheckResult } from "../../entities/account";

/// Batch cookie check: sweeps every account with a bound profile, reports the
/// abnormal ones and can mark them as needing verification in one pass.
export function CookieCheckDialog({ onClose }: { onClose: () => void }) {
  const t = useT();
  const accounts = useAccounts((s) => s.accounts);
  const batchCheckCookies = useAccounts((s) => s.batchCheckCookies);
  const markVerification = useAccounts((s) => s.markVerification);

  const [phase, setPhase] = useState<"idle" | "running" | "done">("idle");
  const [done, setDone] = useState(0);
  const [total, setTotal] = useState(0);
  const [result, setResult] = useState<BatchCookieCheckResult | null>(null);
  const [marking, setMarking] = useState(false);

  const candidates = useMemo(() => accounts.filter((a) => a.profile_id), [accounts]);
  const abnormal = useMemo(() => {
    if (!result) return [];
    return [...result.empty, ...result.noProfile];
  }, [result]);

  const start = async () => {
    setPhase("running");
    setDone(0);
    setTotal(candidates.length);
    try {
      const r = await batchCheckCookies((d) => setDone(d));
      setResult(r);
    } finally {
      setPhase("done");
    }
  };

  const mark = async () => {
    setMarking(true);
    try {
      const n = await markVerification(abnormal.map((a) => a.id));
      toast.ok(t("Marked {n} account(s) as verification", { n }));
      setResult(null);
      setPhase("idle");
    } finally {
      setMarking(false);
    }
  };

  const progress = total > 0 ? Math.round((done / total) * 100) : 0;

  return (
    <DialogModal
      open
      onClose={onClose}
      title={t("Batch cookie check")}
      confirmLabel={
        phase === "running"
          ? t("Checking {done}/{total}", { done, total })
          : phase === "done"
            ? t("Done")
            : t("Start checking")
      }
      onConfirm={phase === "running" ? undefined : phase === "done" ? onClose : () => void start()}
      isLoading={phase === "running"}
      isDisabled={phase === "running"}
      cancelLabel={t("Close")}
      onCancel={onClose}
      maxWidthClassName="max-w-lg"
    >
      <div className="flex flex-col gap-3 py-4">
        {phase === "idle" && (
          <>
            <p className="m-0 text-paragraph-sm text-text-sub-600">
              {t("Checks every account with a bound profile and reports empty or missing cookies.")}
            </p>
            <div className="rounded-lg bg-bg-weak-50 p-2.5 text-paragraph-xs text-text-sub-600 ring-1 ring-inset ring-stroke-soft-200">
              {t("Accounts with a bound profile")}:{" "}
              <span className="font-medium text-text-strong-950">{candidates.length}</span>
            </div>
          </>
        )}
        {phase === "running" && (
          <div className="flex flex-col gap-2">
            <div className="flex items-center justify-between text-paragraph-xs text-text-sub-600">
              <span className="flex items-center gap-1.5">
                <RefreshIcon className="size-3.5 animate-spin" />
                {t("Checking cookies...")}
              </span>
              <span className="tabular-nums">{progress}%</span>
            </div>
            <div className="h-2 w-full overflow-hidden rounded-full bg-bg-weak-50">
              <div className="h-full rounded-full transition-all" style={{ width: `${progress}%`, background: "var(--color-primary-base)" }} />
            </div>
          </div>
        )}
        {phase === "done" && result && (
          <div className="flex flex-col gap-3">
            <div className="grid grid-cols-3 gap-2">
              <div className="rounded-lg bg-bg-weak-50 p-2.5 text-center">
                <div className="text-title-h6 tabular-nums text-text-strong-950">{result.checked}</div>
                <div className="mt-0.5 text-subheading-2xs text-text-soft-400">{t("Checked")}</div>
              </div>
              <div className="rounded-lg bg-bg-weak-50 p-2.5 text-center">
                <div className="text-title-h6 tabular-nums text-success-base">{result.ok}</div>
                <div className="mt-0.5 text-subheading-2xs text-text-soft-400">{t("Healthy")}</div>
              </div>
              <div className="rounded-lg bg-bg-weak-50 p-2.5 text-center">
                <div className="text-title-h6 tabular-nums" style={{ color: abnormal.length > 0 ? "var(--color-error-base)" : "var(--color-text-strong-950)" }}>
                  {abnormal.length}
                </div>
                <div className="mt-0.5 text-subheading-2xs text-text-soft-400">{t("Abnormal")}</div>
              </div>
            </div>
            {result.errors > 0 && (
              <p className="m-0 text-paragraph-xs text-text-soft-400">{t("{n} check(s) failed", { n: result.errors })}</p>
            )}
            {abnormal.length === 0 ? (
              <div className="flex items-center gap-2 rounded-lg px-3 py-2.5 text-paragraph-sm" style={{ background: "var(--color-success-weak)", color: "var(--color-success-base)" }}>
                <InfoIcon className="size-4" />
                {t("No abnormal accounts found")}
              </div>
            ) : (
              <div className="flex flex-col gap-2">
                <div className="max-h-56 overflow-y-auto rounded-lg bg-bg-weak-50 ring-1 ring-inset ring-stroke-soft-200">
                  {abnormal.map((a) => (
                    <div key={a.id} className="flex items-center justify-between border-b border-stroke-soft-200 px-3 py-2 last:border-b-0">
                      <div className="min-w-0">
                        <div className="truncate text-label-xs text-text-strong-950">{a.account_name}</div>
                        <div className="truncate text-paragraph-xs text-text-soft-400">{a.platform}</div>
                      </div>
                      <Badge color={a.cookie_status === "empty" ? "warning" : "gray"} variant="filled" size="small">
                        {a.cookie_status === "empty" ? t("Cookies empty") : t("No profile bound")}
                      </Badge>
                    </div>
                  ))}
                </div>
                <Button variant="neutral" mode="filled" size="small" onClick={() => void mark()} isLoading={marking}>
                  {t("Mark {n} abnormal as verification", { n: abnormal.length })}
                </Button>
              </div>
            )}
          </div>
        )}
      </div>
    </DialogModal>
  );
}
