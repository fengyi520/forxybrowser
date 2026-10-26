import { useMemo } from "react";
import { cn } from "@proxyshard/shardx-ui-kit";
import Badge from "../../shared/ui/Badge";
import { Panel } from "../../shared/ui/Panel";
import { useT } from "../../shared/i18n";
import { useAccounts, ACCOUNT_STATUSES, type AccountEntry } from "../../entities/account";

const BAR_COLOR: Record<AccountEntry["status"], string> = {
  new: "var(--color-text-soft-400)",
  warming: "var(--color-information-base)",
  stable: "var(--color-success-base)",
  risk: "var(--color-warning-base)",
  verification: "var(--color-warning-base)",
  banned: "var(--color-error-base)",
};

const BADGE_COLOR: Record<AccountEntry["status"], "gray" | "information" | "success" | "warning" | "error"> = {
  new: "gray",
  warming: "information",
  stable: "success",
  risk: "warning",
  verification: "warning",
  banned: "error",
};

/// Account-pool dashboard: status distribution bar + platform chips + a risk
/// snapshot (attention / banned / cookie issues). Clicking a segment or chip
/// filters the table below.
export function AccountsDashboard() {
  const t = useT();
  const stats = useAccounts((s) => s.stats);
  const accounts = useAccounts((s) => s.accounts);
  const statusFilter = useAccounts((s) => s.statusFilter);
  const platformFilter = useAccounts((s) => s.platformFilter);
  const setStatusFilter = useAccounts((s) => s.setStatusFilter);
  const setPlatformFilter = useAccounts((s) => s.setPlatformFilter);

  const total = stats?.total ?? 0;

  const isActive = (status: AccountEntry["status"]) => statusFilter === status;

  const segments = useMemo(
    () =>
      ACCOUNT_STATUSES.map((status) => ({ status, count: stats?.by_status[status] ?? 0 })),
    [stats],
  );

  const platforms = useMemo(() => {
    if (!stats) return [];
    return Object.entries(stats.by_platform).sort((a, b) => b[1] - a[1]);
  }, [stats]);

  const cookieIssues = useMemo(
    () => accounts.filter((a) => a.cookie_status === "empty" || a.cookie_status === "no_profile").length,
    [accounts],
  );

  const attention = (stats?.by_status.risk ?? 0) + (stats?.by_status.verification ?? 0);
  const banned = stats?.by_status.banned ?? 0;

  if (total === 0) return null;

  return (
    <Panel className="mb-4 px-5 py-4">
      <div className="grid gap-6 lg:grid-cols-3">
        <div className="min-w-0">
          <div className="text-subheading-2xs text-text-soft-400">{t("Status distribution")}</div>
          <div className="mt-2.5 flex h-2.5 w-full overflow-hidden rounded-full bg-bg-weak-50">
            {segments
              .filter((s) => s.count > 0)
              .map((s) => {
                const dimmed = statusFilter !== "all" && !isActive(s.status);
                return (
                  <button
                    key={s.status}
                    type="button"
                    onClick={() => setStatusFilter(statusFilter === s.status ? "all" : s.status)}
                    title={t("Filter by status")}
                    className={cn(
                      "h-full cursor-pointer border-0 p-0 transition-opacity",
                      dimmed ? "opacity-50 hover:opacity-80" : "opacity-100",
                    )}
                    style={{ width: `${(s.count / total) * 100}%`, background: BAR_COLOR[s.status] }}
                  />
                );
              })}
          </div>
          <div className="mt-3 flex flex-wrap gap-x-3 gap-y-1.5">
            {segments.map((s) =>
              s.count > 0 ? (
                <button
                  key={s.status}
                  type="button"
                  onClick={() => setStatusFilter(statusFilter === s.status ? "all" : s.status)}
                  className={cn(
                    "flex cursor-pointer items-center gap-1.5 rounded-md border-0 p-1 transition-colors",
                    isActive(s.status)
                      ? "bg-primary-alpha-10 text-primary-base"
                      : "text-text-sub-600 hover:text-text-strong-950",
                  )}
                >
                  <Badge color={BADGE_COLOR[s.status]} variant="filled" size="small">
                    {t(`Account status: ${s.status}`)}
                  </Badge>
                  <span className="tabular-nums">{s.count}</span>
                </button>
              ) : null,
            )}
          </div>
        </div>

        <div className="min-w-0">
          <div className="text-subheading-2xs text-text-soft-400">{t("Platform distribution")}</div>
          <div className="mt-2.5 flex flex-wrap gap-1.5">
            {platforms.map(([platform, count]) => (
              <button
                key={platform}
                type="button"
                onClick={() => setPlatformFilter(platformFilter === platform ? "all" : platform)}
                className={`cursor-pointer rounded-md border-0 px-2 py-1 text-label-xs transition-colors ${
                  platformFilter === platform
                    ? "bg-primary-alpha-10 text-primary-base"
                    : "bg-bg-weak-50 text-text-sub-600 hover:text-text-strong-950"
                }`}
              >
                {platform} <span className="tabular-nums">({count})</span>
              </button>
            ))}
          </div>
        </div>

        <div className="min-w-0">
          <div className="text-subheading-2xs text-text-soft-400">{t("Risk snapshot")}</div>
          <div className="mt-2.5 flex flex-col gap-1.5">
            <div className="flex items-center justify-between rounded-lg px-3 py-2" style={{ background: "var(--color-warning-background)" }}>
              <span className="flex items-center gap-2 text-label-xs text-text-sub-600">
                <Badge color="warning" variant="filled" size="small">{t("Needs attention")}</Badge>
              </span>
              <span className="text-label-sm tabular-nums text-text-strong-950">{attention}</span>
            </div>
            <div className="flex items-center justify-between rounded-lg px-3 py-2" style={{ background: "var(--color-error-background)" }}>
              <span className="flex items-center gap-2 text-label-xs text-text-sub-600">
                <Badge color="error" variant="filled" size="small">{t("Banned")}</Badge>
              </span>
              <span className="text-label-sm tabular-nums text-text-strong-950">{banned}</span>
            </div>
            <div className="flex items-center justify-between rounded-lg bg-bg-weak-50 px-3 py-2">
              <span className="flex items-center gap-2 text-label-xs text-text-sub-600">
                <Badge color="gray" variant="filled" size="small">{t("Cookie issues")}</Badge>
              </span>
              <span className="text-label-sm tabular-nums text-text-strong-950">{cookieIssues}</span>
            </div>
          </div>
        </div>
      </div>
    </Panel>
  );
}
