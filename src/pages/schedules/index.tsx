import { useEffect, useMemo, useState } from "react";
import { invoke } from "@tauri-apps/api/core";
import { Button, Checkbox, DialogModal, Switch, cn } from "@proxyshard/shardx-ui-kit";
import { Topbar, PageHead, Panel } from "../../shared/ui";
import { Field } from "../../shared/ui/Field";
import { CSSelect } from "../../shared/ui/CSSelect";
import { useStoreChanged } from "../../shared/hooks/useStoreChanged";
import { useT } from "../../shared/i18n";
import { AddIcon, ClockIcon, DeleteIcon, PlayIcon } from "../../shared/icons";
import { useProfile } from "../../entities/profile";
import { useSchedules, emptyTask } from "../../entities/schedule";
import {
  robotConfigGet,
  WEEKDAY_LABELS,
  describeTrigger,
  describeRunResult,
  describeScope,
  emptyScope,
  fmtAgo,
  nextRunAt,
} from "../../entities/schedule";
import type { AccountScope, ScheduledTask, TaskInput, ScheduleTrigger, Translate } from "../../entities/schedule";
import { accountsList } from "../../entities/account/model/api";
import { ACCOUNT_STATUSES } from "../../entities/account/model/types";
import { scriptsList, type Script } from "../../entities/script";
import { workflowList, type Workflow } from "../../entities/workflow";

/// Cached robot-enabled state per profile, so the list does not re-fetch every render.
const robotCache = new Map<string, boolean | null>();
function useRobotEnabled(id: string): boolean | null {
  const [v, setV] = useState<boolean | null>(robotCache.get(id) ?? null);
  useEffect(() => {
    let alive = true;
    if (robotCache.has(id)) { setV(robotCache.get(id)!); return; }
    robotConfigGet(id)
      .then((c) => { robotCache.set(id, c.enabled); if (alive) setV(c.enabled); })
      .catch(() => { robotCache.set(id, null); if (alive) setV(null); });
    return () => { alive = false; };
  }, [id]);
  return v;
}

function RobotBadge({ id }: { id: string }) {
  const on = useRobotEnabled(id);
  const t = useT();
  if (on === null) return null;
  return (
    <span
      title={t("Cookies robot in this profile's own robot.json")}
      className={cn(
        "shrink-0 rounded-4 px-1.5 py-px text-[10px] font-medium ring-1 ring-inset",
        on
          ? "bg-primary-alpha-10 text-primary-base ring-primary-alpha-24"
          : "bg-bg-weak-50 text-text-soft-400 ring-stroke-soft-200",
      )}
    >
      {t(on ? "robot on" : "robot off")}
    </span>
  );
}

function nextRunLabel(item: ScheduledTask, tr: Translate): string {
  const d = nextRunAt(item);
  if (!d) return tr("paused");
  const diff = d.getTime() - Date.now();
  if (diff <= 60_000) return tr("due now");
  if (diff < 3_600_000) return tr("in {n} min", { n: Math.max(1, Math.round(diff / 60_000)) });
  return tr("in {n}h", { n: Math.round(diff / 3_600_000) });
}
function Editor({ initial, onClose }: { initial: ScheduledTask; onClose: () => void }) {
  const t = useT();
  const save = useSchedules((s) => s.save);
  const profiles = useProfile((s) => s.profiles);
  const [workflows, setWorkflows] = useState<Workflow[]>([]);
  /// Narrows once, outside the JSX, so the callbacks below can spread it
  /// without TypeScript losing the discriminant.
  const patchWorkflowAction = (p: Partial<{ workflow_id: string; wait: boolean; wait_timeout_secs: number }>) => {
    if (d.action.kind !== "workflow") return;
    setD({ ...d, action: { ...d.action, ...p } });
  };
  /// Same narrowing trick for the test-case action (回归守护).
  const patchCaseAction = (p: Partial<{ case_id: string; fail_on_assertion: boolean }>) => {
    if (d.action.kind !== "test_case") return;
    setD({ ...d, action: { ...d.action, ...p } });
  };
  const [d, setD] = useState<TaskInput>(() => ({
    action: initial.action ?? { kind: "robot" },
    name: initial.name,
    enabled: initial.enabled,
    profile_ids: initial.profile_ids,
    account_scope: initial.account_scope ?? null,
    trigger: initial.trigger,
    start_date: initial.start_date,
    end_date: initial.end_date,
  }));
  const [scripts, setScripts] = useState<Script[]>([]);
  /// Test cases live on their own page; here we only need id + name to pick one.
  const [cases, setCases] = useState<{ id: string; name: string }[]>([]);
  useEffect(() => {
    scriptsList().then(setScripts).catch(() => setScripts([]));
    // The workflow list feeds the action picker's third option.
    workflowList().then(setWorkflows).catch(() => setWorkflows([]));
    invoke<{ cases: { id: string; name: string }[] }>("test_cases_list")
      .then((r) => setCases(r.cases ?? []))
      .catch(() => setCases([]));
  }, []);
  const [intervalMins, setIntervalMins] = useState(
    initial.trigger.type === "interval" ? Math.round(initial.trigger.interval_ms / 60_000) : 60,
  );
  // Account-pool dynamic scope (账号池联动): fixed env list vs. pool filter.
  const [scopeMode, setScopeMode] = useState<"fixed" | "pool">(
    initial.account_scope ? "pool" : "fixed",
  );
  const [scope, setScope] = useState<AccountScope>(initial.account_scope ?? emptyScope());
  const [accountPlatforms, setAccountPlatforms] = useState<string[]>([]);
  useEffect(() => {
    accountsList()
      .then((accs) => {
        const seen = new Set<string>();
        for (const a of accs) if (a.platform) seen.add(a.platform);
        setAccountPlatforms([...seen].sort());
      })
      .catch(() => setAccountPlatforms([]));
  }, []);

  const chip = (on: boolean) =>
    cn(
      "cursor-pointer rounded-6 border-0 px-2 py-1 text-label-xs ring-1 ring-inset transition-colors",
      on
        ? "bg-primary-alpha-10 text-primary-base ring-primary-alpha-24"
        : "bg-bg-weak-50 text-text-sub-600 ring-stroke-soft-200 hover:text-text-strong-950",
    );
  const toggleIn = <T,>(arr: T[], v: T): T[] =>
    arr.includes(v) ? arr.filter((x) => x !== v) : [...arr, v];

  const setTrigger = (t: ScheduleTrigger) => setD((p) => ({ ...p, trigger: t }));
  const toggleProfile = (id: string) =>
    setD((p) => ({
      ...p,
      profile_ids: p.profile_ids.includes(id)
        ? p.profile_ids.filter((x) => x !== id)
        : [...p.profile_ids, id],
    }));

  const isValid =
    d.name.trim() !== "" &&
    (scopeMode === "pool" || d.profile_ids.length > 0) &&
    (d.action.kind !== "test_case" || d.action.case_id !== "") &&
    (d.trigger.type !== "interval" || intervalMins >= 1) &&
    (d.trigger.type === "interval" || /^\d{2}:\d{2}$/.test(d.trigger.time));

  const commit = () =>
    save(
      {
        ...d,
        name: d.name.trim(),
        // Pool mode stores the dynamic scope and drops any stale fixed list.
        profile_ids: scopeMode === "pool" ? [] : d.profile_ids,
        account_scope: scopeMode === "pool" ? scope : null,
        trigger:
          d.trigger.type === "interval"
            ? { type: "interval", interval_ms: intervalMins * 60_000 }
            : d.trigger,
      },
      initial.id || undefined,
    );

  return (
    <DialogModal
      open
      onClose={onClose}
      title={initial.id ? t("Edit schedule") : t("New schedule")}
      subtitle={
        scopeMode === "pool"
          ? t("Runs the cookies robot on accounts matching the pool filter when due - new accounts are picked up automatically")
          : t("Runs the cookies robot on the selected environments automatically when due")
      }
      confirmLabel={t("Save")}
      onConfirm={commit}
      isDisabled={!isValid}
      cancelLabel={t("Cancel")}
      onCancel={onClose}
      maxWidthClassName="max-w-[560px]"
    >
      <div className="flex flex-col gap-3.5 py-3">
        <div className="flex items-end justify-between gap-4">
          <div className="flex-1">
            <Field
              label={t("Name")}
              value={d.name}
              onChange={(v) => setD({ ...d, name: v })}
              placeholder={t("e.g. Night browsing - FB batch")}
            />
          </div>
          <div className="flex items-center gap-2 pb-1">
            <span className="text-label-xs text-text-soft-400">{t("Enabled")}</span>
            <Switch checked={d.enabled} onChange={(c) => setD({ ...d, enabled: c })} />
          </div>
        </div>

        <div>
          <div className="mb-1.5 text-label-xs text-text-soft-400">{t("Trigger")}</div>
          <div className="flex flex-wrap items-end gap-3">
            <div className="w-44">
              <CSSelect
                title={t("Type")}
                value={d.trigger.type}
                onChange={(kind) => {
                  if (kind === "interval")
                    setTrigger({ type: "interval", interval_ms: intervalMins * 60_000 });
                  else if (kind === "daily") setTrigger({ type: "daily", time: "09:00" });
                  else setTrigger({ type: "weekly", weekday: 1, time: "09:00" });
                }}
                options={[
                  { value: "interval", label: t("Every interval") },
                  { value: "daily", label: t("Every day at") },
                  { value: "weekly", label: t("Every week on") },
                ]}
              />
            </div>
            {d.trigger.type === "interval" && (
              <Field
                label={t("Interval (minutes)")}
                value={String(intervalMins)}
                onChange={(v) => {
                  const n = Math.max(1, Number(v) || 0);
                  setIntervalMins(n);
                  setTrigger({ type: "interval", interval_ms: n * 60_000 });
                }}
                placeholder="60"
                mono
              />
            )}

            {d.trigger.type === "daily" && (
              <Field
                label={t("Time (HH:MM)")}
                value={d.trigger.time}
                onChange={(v) => setTrigger({ type: "daily", time: v })}
                placeholder="09:00"
                mono
              />
            )}

            {d.trigger.type === "weekly" && (
              <>
                <div className="w-36">
                  <CSSelect
                    title={t("Weekday")}
                    value={d.trigger.weekday}
                    onChange={(wd) => setTrigger({ ...d.trigger, weekday: wd } as ScheduleTrigger)}
                    options={[1, 2, 3, 4, 5, 6, 7].map((n) => ({
                      value: n,
                      label: t(WEEKDAY_LABELS[n]),
                    }))}
                  />
                </div>
                <Field
                  label={t("Time (HH:MM)")}
                  value={d.trigger.time}
                  onChange={(v) => setTrigger({ ...d.trigger, time: v } as ScheduleTrigger)}
                  placeholder="09:00"
                  mono
                />
              </>
            )}
          </div>
        </div>

        <div>
          <div className="mb-1.5 text-label-xs text-text-soft-400">{t("When due, run")}</div>
          <div className="flex flex-wrap items-end gap-3">
            <div className="w-44">
              <CSSelect
                title={t("Action")}
                value={d.action.kind}
                onChange={(kind) => {
                  if (kind === "robot") setD({ ...d, action: { kind: "robot" } });
                  else if (kind === "workflow") {
                    setD({
                      ...d,
                      action: {
                        kind: "workflow",
                        workflow_id: workflows[0]?.id ?? "",
                        wait: false,
                        wait_timeout_secs: 600,
                      },
                    });
                  } else if (kind === "test_case") {
                    setD({
                      ...d,
                      action: {
                        kind: "test_case",
                        case_id: cases[0]?.id ?? "",
                        fail_on_assertion: true,
                      },
                    });
                  } else setD({ ...d, action: { kind: "script", script_id: scripts[0]?.id ?? "" } });
                }}
                options={[
                  { value: "robot", label: t("Cookies robot") },
                  { value: "script", label: t("Automation script") },
                  { value: "workflow", label: t("RPA workflow") },
                  { value: "test_case", label: t("Network test case") },
                ]}
              />
            </div>
            {d.action.kind === "script" && (
              <div className="w-64">
                <CSSelect
                  title={t("Script")}
                  value={d.action.script_id}
                  onChange={(script_id) => setD({ ...d, action: { kind: "script", script_id } })}
                  options={[
                    { value: "", label: t("Pick a script") },
                    ...scripts.map((s) => ({ value: s.id, label: s.name || s.id })),
                  ]}
                  isSearchable
                />
              </div>
            )}
            {d.action.kind === "workflow" && (
              <>
                <div className="w-64">
                  <CSSelect
                    title={t("Workflow")}
                    value={d.action.workflow_id}
                    onChange={(workflow_id) => patchWorkflowAction({ workflow_id })}
                    options={[
                      { value: "", label: t("Pick a workflow") },
                      ...workflows.map((w) => ({ value: w.id, label: w.name || w.id })),
                    ]}
                    isSearchable
                  />
                </div>
                <div className="flex items-end gap-3 pb-1">
                  <Checkbox
                    label={t("Wait for each run")}
                    checked={d.action.wait}
                    onChange={(e) => patchWorkflowAction({ wait: e.target.checked })}
                  />
                  {d.action.wait && (
                    <div className="w-36">
                      <Field
                        label={t("Timeout (s)")}
                        type="number"
                        value={String(d.action.wait_timeout_secs)}
                        onChange={(v) => patchWorkflowAction({ wait_timeout_secs: Number(v) || 600 })}
                      />
                    </div>
                  )}
                </div>
              </>
            )}
            {d.action.kind === "test_case" && (
              <>
                <div className="w-64">
                  <CSSelect
                    title={t("Test case")}
                    value={d.action.case_id}
                    onChange={(case_id) => patchCaseAction({ case_id })}
                    options={[
                      { value: "", label: t("Pick a test case") },
                      ...cases.map((c) => ({ value: c.id, label: c.name || c.id })),
                    ]}
                    isSearchable
                  />
                </div>
                <div className="flex items-end gap-3 pb-1">
                  <Checkbox
                    label={t("Fail the run when an assertion fails")}
                    checked={d.action.fail_on_assertion}
                    onChange={(e) => patchCaseAction({ fail_on_assertion: e.target.checked })}
                  />
                </div>
              </>
            )}
          </div>
        </div>

        <div>
          <div className="mb-1.5 text-label-xs text-text-soft-400">{t("Target")}</div>
          <div className="flex flex-wrap gap-1.5">
            <button
              type="button"
              className={chip(scopeMode === "fixed")}
              onClick={() => setScopeMode("fixed")}
            >
              {t("Fixed environments")}
            </button>
            <button
              type="button"
              className={chip(scopeMode === "pool")}
              onClick={() => setScopeMode("pool")}
            >
              {t("Account pool (养号联动)")}
            </button>
          </div>
        </div>

        {scopeMode === "pool" ? (
          <div className="flex flex-col gap-3 rounded-8 bg-primary-alpha-10/40 p-2.5 ring-1 ring-inset ring-primary-alpha-24">
            <div>
              <div className="mb-1.5 text-label-xs text-text-soft-400">{t("Platforms")}</div>
              <div className="flex flex-wrap gap-1.5">
                {accountPlatforms.length === 0 && (
                  <span className="text-paragraph-xs text-text-soft-400">
                    {t("No platforms yet - add accounts on the Accounts page first.")}
                  </span>
                )}
                {accountPlatforms.map((p) => (
                  <button
                    key={p}
                    type="button"
                    className={chip(scope.platforms.includes(p))}
                    onClick={() => setScope((s) => ({ ...s, platforms: toggleIn(s.platforms, p) }))}
                  >
                    {p}
                  </button>
                ))}
              </div>
            </div>
            <div>
              <div className="mb-1.5 text-label-xs text-text-soft-400">{t("Statuses")}</div>
              <div className="flex flex-wrap gap-1.5">
                {ACCOUNT_STATUSES.map((st) => (
                  <button
                    key={st}
                    type="button"
                    className={chip(scope.statuses.includes(st))}
                    onClick={() => setScope((s) => ({ ...s, statuses: toggleIn(s.statuses, st) }))}
                  >
                    {t(`Account status: ${st}`)}
                  </button>
                ))}
              </div>
            </div>
            <Field
              label={t("Tags")}
              value={scope.tags.join(", ")}
              onChange={(v) =>
                setScope((s) => ({ ...s, tags: v.split(",").map((x) => x.trim()).filter(Boolean) }))
              }
              placeholder={t("Comma-separated tags, e.g. ad, facebook, 2026-09")}
            />
            <p className="m-0 text-paragraph-xs text-text-soft-400">
              {t("By status / platform / tags; environments resolve from the account pool at fire time - banned accounts are always skipped.")}
            </p>
          </div>
        ) : (
          <div>
            <div className="mb-1.5 flex items-center gap-2 text-label-xs text-text-soft-400">
              {t("Environments")}
              <span className="font-normal text-text-soft-400/70">
                ({t("{n} selected", { n: d.profile_ids.length })})
              </span>
            </div>
            <div className="max-h-48 space-y-1 overflow-y-auto rounded-8 p-1 ring-1 ring-inset ring-stroke-soft-200">
              {profiles.length === 0 && (
                <p className="m-0 px-2 py-2 text-paragraph-xs text-text-soft-400">
                  {t("No profiles yet - create environments on the Browsers page first.")}
                </p>
              )}
              {profiles.map((p) => (
                <Checkbox
                  key={p.id}
                  checked={d.profile_ids.includes(p.id)}
                  onChange={() => toggleProfile(p.id)}
                  wrapperClassName="w-full rounded-6 px-2 py-1.5 transition-colors hover:bg-bg-weak-50"
                  label={
                    <span className="flex min-w-0 flex-1 items-center gap-2">
                      <span className="min-w-0 flex-1 truncate text-label-xs text-text-strong-950">{p.name}</span>
                      <RobotBadge id={p.id} />
                    </span>
                  }
                />
              ))}
            </div>
          </div>
        )}

        <div className="grid grid-cols-2 gap-3">
          <Field
            label={t("Start date (empty = now)")}
            type="date"
            value={d.start_date}
            onChange={(v) => setD({ ...d, start_date: v })}
          />
          <Field
            label={t("End date (empty = forever)")}
            type="date"
            value={d.end_date}
            onChange={(v) => setD({ ...d, end_date: v })}
          />
        </div>

        <p className="m-0 text-paragraph-xs text-text-soft-400">
          {d.action.kind === "script"
            ? t("Runs the selected automation script on each environment when due, using that profile's own fingerprint, proxy and cookies.")
            : d.action.kind === "workflow"
              ? t("Runs the selected workflow on each environment when due. With \"wait\" off the schedule only starts the runs; with it on each slot waits for its run to settle, so a long flow becomes a bounded queue instead of a burst.")
              : d.action.kind === "test_case"
                ? t("Runs the saved network test case on each environment when due and judges its assertions. Same checks as unlocking the profile as usual, but on a schedule. Auto findings (5xx, failed requests, new domains, latency regressions) are attached to the result, and a failed assertion or a 5xx pushes a webhook.")
                : t("The cookies robot uses each profile's own robot.json - scroll speed, dwell time, no-images / no-videos, close-after and headless are read automatically when the schedule fires. Turn the robot on per profile in its robot settings.")}
        </p>
      </div>
    </DialogModal>
  );
}
export function SchedulesPage() {
  const tr = useT();
  const init = useSchedules((s) => s.init);
  const items = useSchedules((s) => s.items);
  const editing = useSchedules((s) => s.editing);
  const setEditing = useSchedules((s) => s.setEditing);
  const reload = useSchedules((s) => s.reload);
  const remove = useSchedules((s) => s.remove);
  const runNow = useSchedules((s) => s.runNow);
  const toggleEnabled = useSchedules((s) => s.toggleEnabled);

  const initProfiles = useProfile((s) => s.init);
  const profiles = useProfile((s) => s.profiles);
  const [search, setSearch] = useState("");

  useEffect(() => { init(); initProfiles(); }, [init, initProfiles]);
  useStoreChanged(reload);

  const nameOf = useMemo(() => {
    const byId = new Map(profiles.map((p) => [p.id, p.name]));
    return (id: string) => byId.get(id) ?? id.slice(0, 12);
  }, [profiles]);

  const newTask = (): ScheduledTask => ({
    ...emptyTask(),
    id: "",
    created_at: new Date().toISOString(),
    last_run_at: null,
    last_run_date: null,
    last_run_result: null,
    run_count: 0,
  });

  const col = "grid grid-cols-[1.2fr_1fr_1.3fr_1fr_150px] items-center gap-3";

  const shown = useMemo(() => {
    const q = search.trim().toLowerCase();
    if (!q) return items;
    return items.filter(
      (t) =>
        (t.name || "").toLowerCase().includes(q) ||
        (t.account_scope != null && describeScope(t.account_scope).toLowerCase().includes(q)) ||
        t.profile_ids.some((id) => nameOf(id).toLowerCase().includes(q)),
    );
  }, [items, search, nameOf]);

  return (
    <section className="flex flex-col">
      <Topbar crumbs={["Automation", "Schedules"]} search={search} onSearch={setSearch} />

      <PageHead
        title={tr("Schedules")}
        description="定时任务：选一批环境，到点自动跑 cookies 机器人养号，机器人参数用每个环境自己的设置。"
        actions={
          <Button
            variant="primary" mode="filled" size="small"
            leftIcon={<AddIcon className="size-4" />}
            onClick={() => setEditing(newTask())}
          >
            {tr("New schedule")}
          </Button>
        }
      />

      <Panel>
        <div className={cn(col, "border-b border-stroke-soft-200 bg-bg-weak-50/60 px-4 py-2 text-subheading-2xs text-text-soft-400")}>
          <div>{tr("Name")}</div>
          <div>{tr("Trigger")}</div>
          <div>{tr("Environments")}</div>
          <div>{tr("Last run")}</div>
          <div className="text-right">{tr("Actions")}</div>
        </div>
        {shown.map((t) => (
          <div key={t.id} className={cn(col, "border-t border-stroke-soft-200 px-4 py-2.5 first:border-t-0 transition-colors hover:bg-bg-weak-50")}>
            <div className="min-w-0">
              <div className="flex min-w-0 cursor-pointer items-center gap-2" onClick={() => setEditing(t)} title={tr("Edit")}>
                <ClockIcon className={cn("size-4 shrink-0", t.enabled ? "text-primary-base" : "text-text-soft-400")} />
                <span className="truncate text-label-xs text-text-strong-950 transition-colors hover:text-primary-base">
                  {t.name || tr("Untitled schedule")}
                </span>
              </div>
              <div className="mt-0.5 flex items-center gap-1.5 pl-6">
                <Switch
                  checked={t.enabled}
                  onChange={() => toggleEnabled(t)}
                  title={t.enabled ? tr("Click to pause") : tr("Click to enable")}
                />
                <span className="text-paragraph-xs text-text-soft-400">
                  {t.enabled ? tr("on") : tr("paused")} · {t.run_count} {t.run_count === 1 ? tr("run") : tr("runs")}
                </span>
              </div>
            </div>

            <div className="min-w-0">
              <div className="truncate text-label-xs text-text-sub-600">
                {describeTrigger(t.trigger, tr)}
                {t.action?.kind === "script" && (
                  <span className="ml-1.5 rounded-4 bg-primary-alpha-10 px-1.5 py-0.5 text-[10px] font-medium text-primary-base ring-1 ring-inset ring-primary-alpha-24">
                    {tr("script")}
                  </span>
                )}
              </div>
              <div className="mt-0.5 text-paragraph-xs text-text-soft-400">{nextRunLabel(t, tr)}</div>
            </div>

            <div className="flex min-w-0 flex-wrap items-center gap-1">
              {t.account_scope ? (
                <span
                  className="inline-flex max-w-[16rem] items-center gap-1 rounded-4 bg-primary-alpha-10 px-1.5 py-0.5 text-paragraph-xs font-medium text-primary-base ring-1 ring-inset ring-primary-alpha-24"
                  title={describeScope(t.account_scope, tr)}
                >
                  <span className="truncate">
                    {tr("account pool")}: {describeScope(t.account_scope, tr)}
                  </span>
                </span>
              ) : (
                <>
                  {t.profile_ids.slice(0, 5).map((id) => (
                    <span
                      key={id}
                      className="inline-flex max-w-[10rem] items-center gap-1 rounded-4 bg-bg-weak-50 px-1.5 py-0.5 text-paragraph-xs text-text-sub-600 ring-1 ring-inset ring-stroke-soft-200"
                      title={nameOf(id)}
                    >
                      <span className="truncate">{nameOf(id)}</span>
                      <RobotBadge id={id} />
                    </span>
                  ))}
                  {t.profile_ids.length > 5 && (
                    <span className="text-paragraph-xs text-text-soft-400">+{t.profile_ids.length - 5}</span>
                  )}
                  {t.profile_ids.length === 0 && (
                    <span className="text-paragraph-xs text-text-soft-400">{tr("no profiles")}</span>
                  )}
                </>
              )}
            </div>

            <div className="min-w-0">
              <div className="truncate text-label-xs text-text-sub-600" title={t.last_run_result ?? ""}>
                {describeRunResult(t.last_run_result ?? "", tr)}
              </div>
              <div className="mt-0.5 text-paragraph-xs text-text-soft-400">
                {t.last_run_at ? fmtAgo(t.last_run_at, tr) : ""}
              </div>
            </div>

            <div className="flex items-center justify-end gap-1">
              <Button
                variant="neutral" mode="stroke" size="2xsmall"
                leftIcon={<PlayIcon className="size-3.5" />}
                onClick={() => runNow(t)}
                title={tr("Run now")}
              >
                {tr("Run")}
              </Button>
              <Button
                variant="error" mode="ghost" size="2xsmall"
                leftIcon={<DeleteIcon className="size-3.5" />}
                onClick={() => remove(t)}
                title={tr("Delete")}
              >
                <span className="sr-only">{tr("Delete")}</span>
              </Button>
            </div>
          </div>
        ))}
        {shown.length === 0 && (
          <div className="flex flex-col items-center gap-2.5 px-6 py-14 text-center">
            <div className="grid size-14 place-items-center rounded-[14px] bg-primary-alpha-10 text-primary-base ring-1 ring-inset ring-primary-alpha-24">
              <ClockIcon className="size-6" />
            </div>
            <h3 className="m-0 text-label-sm text-text-strong-950">{tr("No schedules yet")}</h3>
            <p className="m-0 max-w-[420px] text-paragraph-sm text-text-sub-600">
              {tr("Pick a few profiles and a trigger - the cookies robot runs on each profile with that profile's own scroll speed, dwell time and headless settings.")}
            </p>
          </div>
        )}
      </Panel>

      {editing && <Editor initial={editing} onClose={() => setEditing(null)} />}
    </section>
  );
}
