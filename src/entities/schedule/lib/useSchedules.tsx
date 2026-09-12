import { create } from "zustand";
import { toast } from "../../../shared/lib/toast";
import { confirmModal } from "../../../shared/lib/confirm";
import { translate } from "../../../shared/i18n";
import { scheduleDelete, scheduleRunNow, scheduleSave, schedulesList } from "../model/api";
import type { RunReport, ScheduledTask, TaskInput } from "../model/types";

export const emptyTask = (profileIds: string[] = []): TaskInput => ({
  action: { kind: "robot" },
  name: "",
  enabled: true,
  profile_ids: profileIds,
  trigger: { type: "interval", interval_ms: 3_600_000 },
  start_date: "",
  end_date: "",
});

/** Translate a run summary into the current UI language (started/already/failed). */
export function summarizeReports(reports: RunReport[]): string {
  const started = reports.filter((r) => r.started).length;
  const already = reports.filter((r) => r.already_running).length;
  const failed = reports.filter((r) => r.error).length;
  if (reports.length === 0) return translate("no profiles");
  if (failed > 0) {
    return translate("started {n}, already running {m}, failed {k}", { n: started, m: already, k: failed });
  }
  return translate("started {n}, already running {m}", { n: started, m: already });
}

/** Parse the backend's English run-summary (saved in last_run_result) and
 *  re-render it in the current language for stale rows. */
export function describeRunResult(raw: string, tr: (k: string, v?: Record<string, string | number>) => string): string {
  if (!raw) return tr("never");
  const m = /^started (\d+), already running (\d+)(?:, failed (\d+))?$/.exec(raw.trim());
  if (m) {
    const failed = m[3] ? Number(m[3]) : 0;
    return failed > 0
      ? tr("started {n}, already running {m}, failed {k}", { n: Number(m[1]), m: Number(m[2]), k: failed })
      : tr("started {n}, already running {m}", { n: Number(m[1]), m: Number(m[2]) });
  }
  if (raw.trim() === "no profiles") return tr("no profiles");
  return raw;
}

export type ScheduleStore = {
  status: "idle" | "loading" | "ready" | "error";
  items: ScheduledTask[];
  /** Open editor, or null. */
  editing: ScheduledTask | null;

  init: () => Promise<void>;
  reload: () => Promise<void>;
  setEditing: (t: ScheduledTask | null) => void;
  save: (input: TaskInput, id?: string) => Promise<void>;
  remove: (t: ScheduledTask) => Promise<void>;
  toggleEnabled: (t: ScheduledTask) => Promise<void>;
  runNow: (t: ScheduledTask) => Promise<void>;
};

export const useSchedules = create<ScheduleStore>((set, get) => ({
  status: "idle",
  items: [],
  editing: null,

  init: async () => {
    if (get().status === "loading" || get().status === "ready") return;
    set({ status: "loading" });
    try {
      set({ items: await schedulesList(), status: "ready" });
    } catch (e) {
      set({ status: "error" });
      toast.err(String(e));
    }
  },

  reload: async () => {
    try { set({ items: await schedulesList() }); }
    catch (e) { toast.err(String(e)); }
  },

  setEditing: (editing) => set({ editing }),

  save: async (input, id) => {
    try {
      await scheduleSave(input, id);
      set({ editing: null });
      await get().reload();
      toast.ok(id ? translate("Schedule updated") : translate("Schedule created"));
    } catch (e) { toast.err(String(e)); }
  },

  remove: async (t) => {
    const ok = await confirmModal({
      title: translate("Delete schedule"),
      message: `${translate('Delete "{name}"?', { name: t.name || translate("Untitled schedule") })} ${translate("Its background timer stops immediately.")}`,
      danger: true,
    });
    if (ok !== true) return;
    try {
      await scheduleDelete(t.id);
      await get().reload();
    } catch (e) { toast.err(String(e)); }
  },

  toggleEnabled: async (t) => {
    try {
      await scheduleSave(
        {
          name: t.name,
          enabled: !t.enabled,
          profile_ids: t.profile_ids,
          trigger: t.trigger,
          start_date: t.start_date,
          end_date: t.end_date,
          action: t.action,
        },
        t.id,
      );
      await get().reload();
    } catch (e) { toast.err(String(e)); }
  },

  runNow: async (t) => {
    try {
      const reports = await scheduleRunNow(t.id);
      await get().reload();
      const failed = reports.filter((r) => r.error);
      if (failed.length > 0) {
        toast.err(`"${t.name}" — ${summarizeReports(reports)}`);
      } else {
        toast.ok(`"${t.name}" — ${summarizeReports(reports)}`);
      }
    } catch (e) { toast.err(String(e)); }
  },
}));
