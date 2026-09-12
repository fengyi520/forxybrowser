import { create } from "zustand";
import type { FingerprintTemplateSummary } from "../model/types";
import { profileList } from "../../profile/model/api";
import type { ProfileMeta } from "../../profile/model/types";
import {
  fingerprintTemplateDelete,
  fingerprintTemplateList,
  fingerprintTemplateSaveFromProfile,
  profileCreateBatchFromFingerprintTemplate,
  profileCreateFromFingerprintTemplate,
} from "../model/api";
import { toast } from "../../../shared/lib/toast";
import { confirmModal } from "../../../shared/lib/confirm";
import { storeBus } from "../../../shared/lib/storeBus";

export type TemplateStore = {
  status: "idle" | "loading" | "ready" | "error";
  error: string | null;
  templates: FingerprintTemplateSummary[];
  /** Profiles available for "save from profile". */
  profiles: ProfileMeta[];

  /** Open the "save from profile" dialog. */
  saveOpen: boolean;
  setSaveOpen: (open: boolean) => void;
  /** Template currently being applied (opens the apply dialog). */
  applying: FingerprintTemplateSummary | null;
  setApplying: (t: FingerprintTemplateSummary | null) => void;

  init: () => Promise<void>;
  reload: () => Promise<void>;
  saveFromProfile: (profileId: string, label: string, notes: string) => Promise<void>;
  remove: (id: string) => Promise<void>;
  /** Apply a template to 1 profile, or `count` profiles when count > 1. */
  apply: (
    t: FingerprintTemplateSummary,
    count: number,
    namePrefix: string,
  ) => Promise<boolean>;
};

export const useTemplates = create<TemplateStore>((set, get) => ({
  status: "idle",
  error: null,
  templates: [],
  profiles: [],

  saveOpen: false,
  setSaveOpen: (saveOpen) => set({ saveOpen }),
  applying: null,
  setApplying: (applying) => set({ applying }),

  init: async () => {
    set({ status: "loading", error: null });
    try {
      const [templates, profiles] = await Promise.all([fingerprintTemplateList(), profileList()]);
      set({ templates, profiles, status: "ready" });
    } catch (e) {
      set({ status: "error", error: String(e) });
    }
  },

  reload: async () => {
    try {
      const [templates, profiles] = await Promise.all([fingerprintTemplateList(), profileList()]);
      set({ templates, profiles, status: "ready" });
    } catch (e) {
      toast.err(String(e));
    }
  },

  saveFromProfile: async (profileId, label, notes) => {
    try {
      await fingerprintTemplateSaveFromProfile(profileId, label, notes);
      toast.ok("Template saved");
      get().reload();
      set({ saveOpen: false });
    } catch (e) {
      toast.err(String(e));
    }
  },

  remove: async (id) => {
    if ((await confirmModal({ title: "Delete template", message: "Delete this fingerprint template?", danger: true })) !== true) return;
    try {
      await fingerprintTemplateDelete(id);
      get().reload();
      toast.ok("Template deleted");
    } catch (e) {
      toast.err(String(e));
    }
  },

  apply: async (t, count, namePrefix) => {
    const n = Math.max(1, Math.min(100, Math.floor(count) || 1));
    try {
      if (n === 1) {
        await profileCreateFromFingerprintTemplate(t.id);
      } else {
        await profileCreateBatchFromFingerprintTemplate(t.id, n, namePrefix.trim() || null);
      }
      storeBus.emit("profiles");
      toast.ok(`Profiles created: ${n}`);
      set({ applying: null });
      return true;
    } catch (e) {
      toast.err(String(e));
      return false;
    }
  },
}));
