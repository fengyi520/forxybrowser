import { create } from "zustand";
import { toast } from "../../../shared/lib/toast";
import { confirmModal } from "../../../shared/lib/confirm";
import { scheduleDelete, scheduleRunNow, scheduleSave, schedulesList } from "../model/api";
import type { RunReport, ScheduledTask, TaskInput } from "../model/types";

export const emptyTask = (profileIds: string[] = []): TaskInput => ({
  name: "",
  enabled: true,
  profile_ids: profileIds,
  trigger: { type: "interval", interval_ms: 3_600_000 },
  start_date: "",
  end_date: "",
});

export function summarizeReports(reports: RunReport[]): string {
  const started = reports.filter((r) => r.started).length;
  const already = reports.filter((r) => r.already_running).length;
  const failed = reports.filter((r) => r.error).length;
  if (reports.length === 0) return "no profiles";
  const parts = [`started ${started}`, `already running ${already}`];
  if (failed > 0) parts.push(`failed ${failed}`);
  return parts.join(", ");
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
      toast.ok(id ? "Schedule updated" : "Schedule created");
    } catch (e) { toast.err(String(e)); }
  },

  remove: async (t) => {
    const ok = await confirmModal({
      title: "Delete schedule",
      message: `Delete "${t.name || "Untitled schedule"}"? Its background timer stops immediately.`,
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
