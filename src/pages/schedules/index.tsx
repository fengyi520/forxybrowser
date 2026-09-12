import { useEffect, useMemo, useState } from "react";
import { Button, Checkbox, DialogModal, Switch, cn } from "@proxyshard/shardx-ui-kit";
import { Topbar } from "../../shared/ui/Topbar";
import { Field } from "../../shared/ui/Field";
import { CSSelect } from "../../shared/ui/CSSelect";
import { useStoreChanged } from "../../shared/hooks/useStoreChanged";
import { AddIcon, ClockIcon, DeleteIcon, PlayIcon } from "../../shared/icons";
import { useProfile } from "../../entities/profile";
import { useSchedules, emptyTask } from "../../entities/schedule";
import {
  robotConfigGet,
  WEEKDAY_LABELS,
  describeTrigger,
  fmtAgo,
  nextRunAt,
} from "../../entities/schedule";
import type { ScheduledTask, TaskInput, ScheduleTrigger } from "../../entities/schedule";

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
  if (on === null) return null;
  return (
    <span
      title="Cookies robot in this profile's own robot.json"
      className={cn(
        "shrink-0 rounded-4 px-1.5 py-px text-[10px] font-medium ring-1 ring-inset",
        on
          ? "bg-primary-alpha-10 text-primary-base ring-primary-alpha-24"
          : "bg-bg-weak-50 text-text-soft-400 ring-stroke-soft-200",
      )}
    >
      robot {on ? "on" : "off"}
    </span>
  );
}

function nextRunLabel(t: ScheduledTask): string {
  const d = nextRunAt(t);
  if (!d) return "paused";
  const diff = d.getTime() - Date.now();
  if (diff <= 60_000) return "due now";
  if (diff < 3_600_000) return `in ${Math.max(1, Math.round(diff / 60_000))} min`;
  return `in ${Math.round(diff / 3_600_000)}h`;
}
function Editor({ initial, onClose }: { initial: ScheduledTask; onClose: () => void }) {
  const save = useSchedules((s) => s.save);
  const profiles = useProfile((s) => s.profiles);
  const [d, setD] = useState<TaskInput>(() => ({
    name: initial.name,
    enabled: initial.enabled,
    profile_ids: initial.profile_ids,
    trigger: initial.trigger,
    start_date: initial.start_date,
    end_date: initial.end_date,
  }));
  const [intervalMins, setIntervalMins] = useState(
    initial.trigger.type === "interval" ? Math.round(initial.trigger.interval_ms / 60_000) : 60,
  );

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
    d.profile_ids.length > 0 &&
    (d.trigger.type !== "interval" || intervalMins >= 1) &&
    (d.trigger.type === "interval" || /^\d{2}:\d{2}$/.test(d.trigger.time));

  const commit = () =>
    save(
      {
        ...d,
        name: d.name.trim(),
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
      title={initial.id ? "Edit schedule" : "New schedule"}
      subtitle="到期自动给选中的环境跑一次 cookies 机器人"
      confirmLabel="Save"
      onConfirm={commit}
      isDisabled={!isValid}
      cancelLabel="Cancel"
      onCancel={onClose}
      maxWidthClassName="max-w-[560px]"
    >
      <div className="flex flex-col gap-3.5 py-3">
        <div className="flex items-end justify-between gap-4">
          <div className="flex-1">
            <Field
              label="Name"
              value={d.name}
              onChange={(v) => setD({ ...d, name: v })}
              placeholder="e.g. Night browsing - FB batch"
            />
          </div>
          <div className="flex items-center gap-2 pb-1">
            <span className="text-label-xs text-text-soft-400">Enabled</span>
            <Switch checked={d.enabled} onChange={(c) => setD({ ...d, enabled: c })} />
          </div>
        </div>

        <div>
          <div className="mb-1.5 text-label-xs text-text-soft-400">Trigger</div>
          <div className="flex flex-wrap items-end gap-3">
            <div className="w-44">
              <CSSelect
                title="Type"
                value={d.trigger.type}
                onChange={(kind) => {
                  if (kind === "interval")
                    setTrigger({ type: "interval", interval_ms: intervalMins * 60_000 });
                  else if (kind === "daily") setTrigger({ type: "daily", time: "09:00" });
                  else setTrigger({ type: "weekly", weekday: 1, time: "09:00" });
                }}
                options={[
                  { value: "interval", label: "Every interval" },
                  { value: "daily", label: "Every day at" },
                  { value: "weekly", label: "Every week on" },
                ]}
              />
            </div>
            {d.trigger.type === "interval" && (
              <Field
                label="Interval (minutes)"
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
                label="Time (HH:MM)"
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
                    title="Weekday"
                    value={d.trigger.weekday}
                    onChange={(wd) => setTrigger({ ...d.trigger, weekday: wd } as ScheduleTrigger)}
                    options={[1, 2, 3, 4, 5, 6, 7].map((n) => ({
                      value: n,
                      label: WEEKDAY_LABELS[n],
                    }))}
                  />
                </div>
                <Field
                  label="Time (HH:MM)"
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
          <div className="mb-1.5 flex items-center gap-2 text-label-xs text-text-soft-400">
            Profiles
            <span className="font-normal text-text-soft-400/70">
              ({d.profile_ids.length} selected)
            </span>
          </div>
          <div className="max-h-48 space-y-1 overflow-y-auto rounded-8 p-1 ring-1 ring-inset ring-stroke-soft-200">
            {profiles.length === 0 && (
              <p className="m-0 px-2 py-2 text-paragraph-xs text-text-soft-400">
                No profiles yet - create environments on the Browsers page first.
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

        <div className="grid grid-cols-2 gap-3">
          <Field
            label="Start date (empty = now)"
            type="date"
            value={d.start_date}
            onChange={(v) => setD({ ...d, start_date: v })}
          />
          <Field
            label="End date (empty = forever)"
            type="date"
            value={d.end_date}
            onChange={(v) => setD({ ...d, end_date: v })}
          />
        </div>

        <p className="m-0 text-paragraph-xs text-text-soft-400">
          The cookies robot uses each profile's own robot.json - scroll speed, dwell time,
          no-images / no-videos, close-after and headless are read automatically when the
          schedule fires. Turn the robot on per profile in its robot settings.
        </p>
      </div>
    </DialogModal>
  );
}
export function SchedulesPage() {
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
        t.profile_ids.some((id) => nameOf(id).toLowerCase().includes(q)),
    );
  }, [items, search, nameOf]);

  return (
    <section className="flex flex-col">
      <Topbar crumbs={["Automation", "Schedules"]} search={search} onSearch={setSearch} />

      <div className="mb-3.5 flex items-end justify-between gap-4">
        <div>
          <h1 className="m-0 text-title-h5 text-text-strong-950">Schedules</h1>
          <p className="m-0 mt-1 max-w-[70ch] text-paragraph-xs text-text-soft-400">
            定时任务：选一批环境，到点自动跑 cookies 机器人养号，机器人参数用每个环境自己的设置。
          </p>
        </div>
        <Button
          variant="primary" mode="filled" size="small"
          leftIcon={<AddIcon className="size-4" />}
          onClick={() => setEditing(newTask())}
        >
          New schedule
        </Button>
      </div>

      <div className="overflow-hidden rounded-12 bg-bg-white-0 shadow-[var(--shadow-xs)] ring-1 ring-inset ring-stroke-soft-200">
        <div className={cn(col, "border-b border-stroke-soft-200 bg-bg-weak-50/60 px-4 py-2 text-subheading-2xs text-text-soft-400")}>
          <div>Name</div>
          <div>Trigger</div>
          <div>Profiles</div>
          <div>Last run</div>
          <div className="text-right">Actions</div>
        </div>
        {shown.map((t) => (
          <div key={t.id} className={cn(col, "border-t border-stroke-soft-200 px-4 py-2.5 first:border-t-0 transition-colors hover:bg-bg-weak-50")}>
            <div className="min-w-0">
              <div className="flex min-w-0 cursor-pointer items-center gap-2" onClick={() => setEditing(t)} title="Edit">
                <ClockIcon className={cn("size-4 shrink-0", t.enabled ? "text-primary-base" : "text-text-soft-400")} />
                <span className="truncate text-label-xs text-text-strong-950 transition-colors hover:text-primary-base">
                  {t.name || "Untitled schedule"}
                </span>
              </div>
              <div className="mt-0.5 flex items-center gap-1.5 pl-6">
                <Switch
                  checked={t.enabled}
                  onChange={() => toggleEnabled(t)}
                  title={t.enabled ? "Click to pause" : "Click to enable"}
                />
                <span className="text-paragraph-xs text-text-soft-400">
                  {t.enabled ? "on" : "paused"} · {t.run_count} run{t.run_count === 1 ? "" : "s"}
                </span>
              </div>
            </div>

            <div className="min-w-0">
              <div className="truncate text-label-xs text-text-sub-600">{describeTrigger(t.trigger)}</div>
              <div className="mt-0.5 text-paragraph-xs text-text-soft-400">{nextRunLabel(t)}</div>
            </div>

            <div className="flex min-w-0 flex-wrap items-center gap-1">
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
                <span className="text-paragraph-xs text-text-soft-400">no profiles</span>
              )}
            </div>

            <div className="min-w-0">
              <div className="truncate text-label-xs text-text-sub-600" title={t.last_run_result ?? ""}>
                {t.last_run_result ?? "never"}
              </div>
              <div className="mt-0.5 text-paragraph-xs text-text-soft-400">
                {t.last_run_at ? fmtAgo(t.last_run_at) : ""}
              </div>
            </div>

            <div className="flex items-center justify-end gap-1">
              <Button
                variant="neutral" mode="stroke" size="2xsmall"
                leftIcon={<PlayIcon className="size-3.5" />}
                onClick={() => runNow(t)}
                title="Run now"
              >
                Run
              </Button>
              <Button
                variant="error" mode="ghost" size="2xsmall"
                leftIcon={<DeleteIcon className="size-3.5" />}
                onClick={() => remove(t)}
                title="Delete"
              >
                <span className="sr-only">Delete</span>
              </Button>
            </div>
          </div>
        ))}
        {shown.length === 0 && (
          <div className="flex flex-col items-center gap-2.5 px-6 py-14 text-center">
            <div className="grid size-14 place-items-center rounded-[14px] bg-primary-alpha-10 text-primary-base ring-1 ring-inset ring-primary-alpha-24">
              <ClockIcon className="size-6" />
            </div>
            <h3 className="m-0 text-label-sm text-text-strong-950">No schedules yet</h3>
            <p className="m-0 max-w-[420px] text-paragraph-sm text-text-sub-600">
              Pick a few profiles and a trigger - the cookies robot runs on each profile with
              that profile's own scroll speed, dwell time and headless settings.
            </p>
          </div>
        )}
      </div>

      {editing && <Editor initial={editing} onClose={() => setEditing(null)} />}
    </section>
  );
}
