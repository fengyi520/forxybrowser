/** Profile-targeted scheduled tasks (定时任务). snake_case matches the Rust side. */

export type ScheduleTrigger =
  | { type: "interval"; interval_ms: number }
  | { type: "daily"; time: string }
  | { type: "weekly"; weekday: number; time: string };

/** What a schedule fires when due: the cookies robot, or an automation script. */
export type TaskAction =
  | { kind: "robot" }
  | { kind: "script"; script_id: string }
  /// An RPA workflow. The timing lives here; the graph decides what happens.
  | {
      kind: "workflow";
      workflow_id: string;
      /** Block each slot until the run settles, instead of only starting it. */
      wait: boolean;
      /** Seconds to wait when `wait` is on. */
      wait_timeout_secs: number;
    }
  /// A saved network test case (抓包用例 + 断言). This is the last link of the
  /// regression-guard chain: run the case, judge its assertions, report via
  /// webhook. Without it a schedule can only "run a flow", never "judge it".
  | {
      kind: "test_case";
      case_id: string;
      /** Count a failed assertion as a failed run (default true). */
      fail_on_assertion: boolean;
    };

/**
 * Account-pool scope (账号池联动): when set, the task's environments are
 * resolved dynamically from the account pool at fire time instead of a fixed
 * profile list. Empty arrays are wildcards; banned accounts are always
 * skipped server-side.
 */
export type AccountScope = {
  platforms: string[];
  statuses: string[];
  tags: string[];
};

export const emptyScope = (): AccountScope => ({ platforms: [], statuses: [], tags: [] });

/** Human-readable "Facebook · stable · tag" summary of a scope, or "" for an empty (all-accounts) scope. */
export function describeScope(sc: AccountScope, tr?: Translate): string {
  const parts: string[] = [];
  if (sc.platforms.length > 0) parts.push(sc.platforms.join("/"));
  if (sc.statuses.length > 0) parts.push(sc.statuses.join("/"));
  if (sc.tags.length > 0) parts.push(sc.tags.join(","));
  if (parts.length === 0) return tr ? tr("all accounts") : "all accounts";
  return parts.join(" · ");
}

/** User-editable payload for create / update (`schedule_save`). */
export type TaskInput = {
  action: TaskAction;
  name: string;
  enabled: boolean;
  profile_ids: string[];
  /** Account-pool dynamic scope; null = use the fixed profile_ids list. */
  account_scope: AccountScope | null;
  trigger: ScheduleTrigger;
  /** "YYYY-MM-DD" window; empty = unbounded. */
  start_date: string;
  /** "YYYY-MM-DD" window; empty = unbounded. */
  end_date: string;
};

/** One persisted schedule, including per-run statistics. */
export type ScheduledTask = TaskInput & {
  id: string;
  /** UTC RFC3339 creation time; also the anchor for interval timing. */
  created_at: string;
  last_run_at: string | null;
  last_run_date: string | null;
  /** Human summary, e.g. "started 3, already running 1". */
  last_run_result: string | null;
  run_count: number;
};

/** Outcome of one profile inside a schedule run (`schedule_run_now`). */
export type RunReport = {
  profile_id: string;
  started: boolean;
  already_running: boolean;
  error: string | null;
};

/** A profile's cookies-robot configuration (robot.json), read at run time. */
export type RobotConfig = {
  enabled: boolean;
  scroll_speed: number;
  dwell_ms: number;
  no_images: boolean;
  no_videos: boolean;
  close_after: boolean;
  headless: boolean;
  urls: string[];
};

/** Weekday numbering used by the backend: 1 = Monday … 7 = Sunday. */
export const WEEKDAY_LABELS = ["", "Mon", "Tue", "Wed", "Thu", "Fri", "Sat", "Sun"];

/** Optional translator injected by the UI so model helpers can localize. */
export type Translate = (key: string, vars?: Record<string, string | number>) => string;

/** Human description of a trigger, e.g. "Every 2h" / "Daily 02:30" / "Fri 09:00". */
export function describeTrigger(trig: ScheduleTrigger, tr?: Translate): string {
  if (trig.type === "interval") {
    const mins = Math.round(trig.interval_ms / 60_000);
    if (mins < 60) return tr ? tr("Every {n} min", { n: mins }) : `Every ${mins} min`;
    const h = Math.floor(mins / 60);
    const m = mins % 60;
    if (m === 0) return tr ? tr("Every {n}h", { n: h }) : `Every ${h}h`;
    return tr ? tr("Every {n}h {m}m", { n: h, m }) : `Every ${h}h ${m}m`;
  }
  if (trig.type === "daily") return tr ? tr("Daily {time}", { time: trig.time }) : `Daily ${trig.time}`;
  const wd = tr ? tr(WEEKDAY_LABELS[trig.weekday] ?? "?") : (WEEKDAY_LABELS[trig.weekday] ?? "?");
  return `${wd} ${trig.time}`;
}

/** Approximately when this task fires next (local time), or null when inactive. */
export function nextRunAt(t: ScheduledTask, now = new Date()): Date | null {
  if (!t.enabled) return null;
  const today = fmtDate(now);
  if (t.start_date && today < t.start_date) {
    const d = parseDate(t.start_date);
    if (d) return d;
    return null;
  }
  if (t.end_date && today > t.end_date) return null;

  const tr = t.trigger;
  if (tr.type === "interval") {
    const base = t.last_run_at ? new Date(t.last_run_at) : new Date(t.created_at);
    if (Number.isNaN(base.getTime())) return null;
    const next = new Date(base.getTime() + tr.interval_ms);
    return next > now ? next : now;
  }
  if (tr.type === "daily") {
    return nextTimeOn(now, tr.time, null, ranToday(t, today));
  }
  return nextTimeOn(now, tr.time, tr.weekday, ranToday(t, today));
}

function ranToday(t: ScheduledTask, todayLocal: string): boolean {
  return t.last_run_date === todayLocal;
}

function fmtDate(d: Date): string {
  const p = (n: number) => String(n).padStart(2, "0");
  return `${d.getFullYear()}-${p(d.getMonth() + 1)}-${p(d.getDate())}`;
}

function parseDate(s: string): Date | null {
  const m = /^(\d{4})-(\d{2})-(\d{2})$/.exec(s);
  if (!m) return null;
  const d = new Date(Number(m[1]), Number(m[2]) - 1, Number(m[3]));
  return Number.isNaN(d.getTime()) ? null : d;
}

function nextTimeOn(
  now: Date,
  hhmm: string,
  weekday: number | null,
  alreadyRanToday: boolean,
): Date {
  const parts = hhmm.split(":").map((x) => Number(x) || 0);
  const [h = 0, min = 0] = parts;
  const cand = new Date(now);
  cand.setHours(h, min, 0, 0);
  if (weekday !== null) {
    const iso = cand.getDay() === 0 ? 7 : cand.getDay(); // Mon=1..Sun=7
    let diff = weekday - iso;
    if (diff < 0) diff += 7;
    if (diff === 0) {
      // Target weekday is today: due now if not run yet and the time passed,
      // otherwise later today, otherwise next week.
      if (alreadyRanToday) diff += 7;
      else if (cand.getTime() <= now.getTime()) return now;
    }
    cand.setDate(cand.getDate() + diff);
  } else if (alreadyRanToday || cand.getTime() <= now.getTime()) {
    // Already ran today, or the time passed and the backend catches up now.
    if (cand.getTime() <= now.getTime() && !alreadyRanToday) return now;
    cand.setDate(cand.getDate() + 1);
  }
  return cand;
}

/** Compact "HH:MM" of a local date, e.g. "02:30". */
export function fmtTime(d: Date): string {
  const p = (n: number) => String(n).padStart(2, "0");
  return `${p(d.getHours())}:${p(d.getMinutes())}`;
}

/** Relative "3m ago"-style label for a UTC timestamp. */
export function fmtAgo(utc: string, tr?: Translate, now = Date.now()): string {
  const ts = new Date(utc).getTime();
  if (Number.isNaN(ts)) return "";
  const s = Math.max(0, Math.floor((now - ts) / 1000));
  if (s < 60) return tr ? tr("{n}s ago", { n: s }) : `${s}s ago`;
  const m = Math.floor(s / 60);
  if (m < 60) return tr ? tr("{n}m ago", { n: m }) : `${m}m ago`;
  const h = Math.floor(m / 60);
  if (h < 24) return tr ? tr("{n}h ago", { n: h }) : `${h}h ago`;
  return tr ? tr("{n}d ago", { n: Math.floor(h / 24) }) : `${Math.floor(h / 24)}d ago`;
}
