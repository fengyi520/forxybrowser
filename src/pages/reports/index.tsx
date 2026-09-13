import { useCallback, useEffect, useState } from "react";
import { Button } from "@proxyshard/shardx-ui-kit";
import { Topbar } from "../../shared/ui/Topbar";
import Badge from "../../shared/ui/Badge";
import { Markdown } from "../../shared/ui/Markdown";
import { useT } from "../../shared/i18n";
import { toast } from "../../shared/model/toast";
import { RefreshIcon, EyeIcon } from "../../shared/icons";
import {
  reportsHistory,
  reportsGenerateWeekly,
  reportsHealthScan,
  type HealthReport,
  type WeeklyReport,
  type FiredAlert,
  type ReportsHistory,
} from "../../entities/reports";

/** RFC3339 (UTC) → local "YYYY-MM-DD HH:MM". */
function fmtTime(iso?: string): string {
  if (!iso) return "—";
  const d = new Date(iso);
  if (Number.isNaN(d.getTime())) return iso;
  const p = (n: number) => String(n).padStart(2, "0");
  return `${d.getFullYear()}-${p(d.getMonth() + 1)}-${p(d.getDate())} ${p(d.getHours())}:${p(d.getMinutes())}`;
}

const EVENT_COLOR: Record<string, "success" | "error" | "warning" | "information" | "primary" | "gray"> = {
  "report.weekly": "primary",
  "account.cookie_expired": "warning",
  "proxy.failing": "error",
  "profile.launched": "success",
  "profile.exited": "gray",
  "robot.finished": "success",
  "robot.failed": "error",
};

const SEVERITY_COLOR: Record<string, "error" | "warning" | "information" | "success" | "gray"> = {
  error: "error",
  warning: "warning",
  info: "information",
  ok: "success",
};

function WeeklyCard({ list, onGenerate, busy }: { list: WeeklyReport[]; onGenerate: () => void; busy: boolean }) {
  const t = useT();
  const [open, setOpen] = useState<string | null>(null);
  return (
    <div className="mb-3.5 rounded-lg bg-bg-white-0 p-[18px] shadow-[var(--shadow-xs)] ring-1 ring-inset ring-stroke-soft-200">
      <div className="mb-1.5 flex items-center justify-between gap-3">
        <h3 className="m-0 text-label-sm text-text-strong-950">{t("Weekly report")}</h3>
        <Button variant="primary" mode="filled" size="small" leftIcon={<EyeIcon className="size-4" />} isLoading={busy} onClick={onGenerate}>
          {t("Generate now")}
        </Button>
      </div>
      <p className="m-0 mb-3 text-paragraph-xs text-text-soft-400">
        {t("The launcher composes a 养号 summary — accounts by status/platform, cookie health, failing proxies, running windows — pushes it via webhook and keeps each weekly copy under the reports folder. You can also schedule it from Settings.")}
      </p>
      {list.length === 0 ? (
        <p className="m-0 text-paragraph-xs text-text-soft-400">{t("No weekly report generated yet.")}</p>
      ) : (
        <ul className="m-0 flex list-none flex-col gap-1.5 p-0">
          {list.map((r) => (
            <li key={r.id} className="rounded-lg border border-border-subtle-300 bg-surface-subtle-50 px-3 py-2">
              <button
                type="button"
                className="flex w-full cursor-pointer items-center justify-between gap-3 border-0 bg-transparent p-0 text-left"
                onClick={() => setOpen(open === r.id ? null : r.id)}
              >
                <span className="flex min-w-0 items-center gap-2">
                  <span className="truncate text-label-xs text-text-strong-950">{fmtTime(r.generated_at)}</span>
                  <span className="truncate font-mono text-[11px] text-text-soft-400">{r.id}</span>
                </span>
                <span className="shrink-0 text-[11px] text-text-soft-400">{open === r.id ? "▾" : "▸"}</span>
              </button>
              <div className="mt-1 flex flex-wrap items-center gap-2">
                <Badge color="primary" variant="lighter" size="small">{t("Weekly")}</Badge>
                <span className="text-paragraph-xs text-text-sub-600">{r.summary}</span>
              </div>
              {open === r.id && (
                <div className="mt-2 max-h-[420px] overflow-auto rounded-md border border-stroke-soft-200 bg-bg-weak-50 p-3">
                  <Markdown>{r.markdown}</Markdown>
                </div>
              )}
            </li>
          ))}
        </ul>
      )}
    </div>
  );
}

function HealthCard({ list, latest, onScan, busy }: {
  list: HealthReport[];
  latest: HealthReport | null;
  onScan: () => void;
  busy: boolean;
}) {
  const t = useT();
  const [open, setOpen] = useState<string | null>(null);
  const cur = latest ?? list[0] ?? null;
  const ok = cur?.accounts_ok ?? 0;
  const total = cur?.accounts_total ?? 0;
  const failing = cur?.proxy_failing ?? 0;
  return (
    <div className="mb-3.5 rounded-lg bg-bg-white-0 p-[18px] shadow-[var(--shadow-xs)] ring-1 ring-inset ring-stroke-soft-200">
      <div className="mb-1.5 flex items-center justify-between gap-3">
        <h3 className="m-0 text-label-sm text-text-strong-950">{t("Health scan")}</h3>
        <Button variant="neutral" mode="stroke" size="small" leftIcon={<RefreshIcon className="size-4" />} isLoading={busy} onClick={onScan}>
          {t("Scan now")}
        </Button>
      </div>
      <p className="m-0 mb-3 text-paragraph-xs text-text-soft-400">
        {t("Checks every bound account's cookie freshness and every proxy's latest test result, fires the cookie/proxy alert webhooks, and persists a snapshot.")}
      </p>
      {!cur ? (
        <p className="m-0 text-paragraph-xs text-text-soft-400">{t("No health snapshot yet — press Scan now.")}</p>
      ) : (
        <>
          <div className="mb-3 flex flex-wrap items-center gap-2">
            <Badge color={total > 0 && ok === total ? "success" : "warning"} variant="light">
              {t("Accounts ok")} {ok}/{total}
            </Badge>
            <Badge color={failing > 0 ? "error" : "success"} variant="light">
              {t("Proxies failing")} {failing}
            </Badge>
            <span className="text-paragraph-xs text-text-soft-400">{t("Checked at {t}", { t: fmtTime(cur.checked_at) })}</span>
          </div>
          {cur.alerts.length > 0 ? (
            <ul className="m-0 flex list-none flex-col gap-1.5 p-0">
              {cur.alerts.map((a, i) => (
                <li key={i} className="flex flex-wrap items-center gap-2 rounded-lg border border-border-subtle-300 bg-surface-subtle-50 px-3 py-2">
                  <Badge color={SEVERITY_COLOR[a.severity] ?? "gray"} variant="lighter" size="small">
                    {a.kind === "cookie" ? t("Cookie") : t("Proxy")}
                  </Badge>
                  <span className="text-label-xs text-text-strong-950">
                    {a.account_name ?? a.name ?? a.account_id ?? a.proxy_id ?? a.detail}
                  </span>
                  <span className="min-w-0 flex-1 truncate text-paragraph-xs text-text-soft-400">{a.detail}</span>
                </li>
              ))}
            </ul>
          ) : (
            <p className="m-0 text-paragraph-xs text-text-sub-600">{t("All clear — no cookie or proxy alerts.")}</p>
          )}
          {list.length > 1 && (
            <div className="mt-3">
              <p className="m-0 mb-1 text-subheading-2xs text-text-soft-400">{t("History")}</p>
              <ul className="m-0 flex list-none flex-col gap-1 p-0">
                {list.slice(1, 8).map((r) => (
                  <li key={r.id}>
                    <button
                      type="button"
                      className="flex w-full cursor-pointer items-center justify-between gap-2 rounded-md border-0 bg-transparent px-1 py-1 text-left hover:bg-bg-weak-50"
                      onClick={() => setOpen(open === r.id ? null : r.id)}
                    >
                      <span className="text-label-xs text-text-sub-600">{fmtTime(r.checked_at)}</span>
                      <span className="text-[11px] text-text-soft-400">{r.accounts_ok}/{r.accounts_total} · {r.proxy_failing} ⚠</span>
                    </button>
                    {open === r.id && (
                      <div className="mt-1 max-h-[300px] overflow-auto rounded-md border border-stroke-soft-200 bg-bg-weak-50 p-3">
                        <ul className="m-0 flex list-none flex-col gap-1 p-0">
                          {r.alerts.map((a, i) => (
                            <li key={i} className="text-paragraph-xs text-text-sub-600">
                              <span className="font-mono text-[11px] text-text-soft-400">[{a.kind}]</span> {a.account_name ?? a.name ?? a.detail} — {a.detail}
                            </li>
                          ))}
                          {r.alerts.length === 0 && <li className="text-paragraph-xs text-text-soft-400">{t("All clear")}</li>}
                        </ul>
                      </div>
                    )}
                  </li>
                ))}
              </ul>
            </div>
          )}
        </>
      )}
    </div>
  );
}

function FiredCard({ list }: { list: FiredAlert[] }) {
  const t = useT();
  const [open, setOpen] = useState<string | null>(null);
  return (
    <div className="mb-3.5 rounded-lg bg-bg-white-0 p-[18px] shadow-[var(--shadow-xs)] ring-1 ring-inset ring-stroke-soft-200">
      <h3 className="m-0 mb-1.5 text-label-sm text-text-strong-950">{t("Pushed alerts")}</h3>
      <p className="m-0 mb-3 text-paragraph-xs text-text-soft-400">
        {t("Every proactive webhook the launcher actually sent (report.weekly, account.cookie_expired, proxy.failing …), newest first.")}
      </p>
      {list.length === 0 ? (
        <p className="m-0 text-paragraph-xs text-text-soft-400">{t("No alert pushed yet.")}</p>
      ) : (
        <ul className="m-0 flex list-none flex-col gap-1.5 p-0">
          {list.map((f, i) => (
            <li key={`${f.at}-${i}`} className="rounded-lg border border-border-subtle-300 bg-surface-subtle-50 px-3 py-2">
              <button
                type="button"
                className="flex w-full cursor-pointer items-center justify-between gap-3 border-0 bg-transparent p-0 text-left"
                onClick={() => setOpen(open === `${f.at}-${i}` ? null : `${f.at}-${i}`)}
              >
                <span className="flex min-w-0 items-center gap-2">
                  <Badge color={EVENT_COLOR[f.event] ?? "gray"} variant="lighter" size="small">{f.event}</Badge>
                  <span className="shrink-0 text-[11px] text-text-soft-400">{fmtTime(f.at)}</span>
                </span>
                <span className="shrink-0 text-[11px] text-text-soft-400">{open === `${f.at}-${i}` ? "▾" : "▸"}</span>
              </button>
              {open === `${f.at}-${i}` && (
                <pre className="mt-2 max-h-[300px] overflow-auto rounded-md border border-stroke-soft-200 bg-bg-weak-50 p-3 font-mono text-[11px] leading-relaxed text-text-sub-600">
                  {JSON.stringify(f.details ?? {}, null, 2)}
                </pre>
              )}
            </li>
          ))}
        </ul>
      )}
    </div>
  );
}

export function ReportsPage() {
  const t = useT();
  const [data, setData] = useState<ReportsHistory>({ weekly: [], health: [], fired: [] });
  const [latestHealth, setLatestHealth] = useState<HealthReport | null>(null);
  const [weeklyBusy, setWeeklyBusy] = useState(false);
  const [scanBusy, setScanBusy] = useState(false);

  const refresh = useCallback(() => {
    reportsHistory("", 12).then(setData).catch((e) => toast.err(String(e)));
  }, []);

  useEffect(() => { refresh(); }, [refresh]);

  const generate = async () => {
    setWeeklyBusy(true);
    try {
      await reportsGenerateWeekly();
      toast.ok(t("Weekly report generated."));
      refresh();
    } catch (e) { toast.err(String(e)); }
    finally { setWeeklyBusy(false); }
  };

  const scan = async () => {
    setScanBusy(true);
    try {
      const r = await reportsHealthScan();
      if (r?.report) setLatestHealth(r.report);
      toast.ok(t("Health scan finished."));
      refresh();
    } catch (e) { toast.err(String(e)); }
    finally { setScanBusy(false); }
  };

  return (
    <section className="flex flex-col">
      <Topbar crumbs={["System", "Reports"]} search="" onSearch={() => {}} />
      <div className="mb-3.5 flex items-end justify-between gap-4">
        <h1 className="m-0 text-title-h5 text-text-strong-950">{t("Reports")}</h1>
      </div>
      <WeeklyCard list={data.weekly} onGenerate={generate} busy={weeklyBusy} />
      <HealthCard list={data.health} latest={latestHealth} onScan={scan} busy={scanBusy} />
      <FiredCard list={data.fired} />
    </section>
  );
}
