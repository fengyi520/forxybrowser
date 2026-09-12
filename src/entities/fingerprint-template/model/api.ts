import { invoke } from "@tauri-apps/api/core";
import type { FingerprintTemplateSummary } from "./types";
import type { ProfileMeta } from "../../profile/model/types";

/** Summary cards (no heavy payload). */
export const fingerprintTemplateList = () =>
  invoke<FingerprintTemplateSummary[]>("fingerprint_template_list");

/** Capture a profile's tuned fingerprint config as a reusable template. */
export const fingerprintTemplateSaveFromProfile = (
  profileId: string,
  label: string,
  notes: string,
) =>
  invoke<FingerprintTemplateSummary>("fingerprint_template_save_from_profile", {
    profileId,
    label,
    notes,
  });

export const fingerprintTemplateDelete = (id: string) =>
  invoke<void>("fingerprint_template_delete", { id });

/** Mint a fresh profile from a saved template. */
export const profileCreateFromFingerprintTemplate = (templateId: string) =>
  invoke<ProfileMeta>("profile_create_from_fingerprint_template", { templateId });

/** Batch-apply a template to N fresh profiles (name = prefix or label + running index). */
export const profileCreateBatchFromFingerprintTemplate = (
  templateId: string,
  count: number,
  namePrefix: string | null,
) =>
  invoke<ProfileMeta[]>("profile_create_batch_from_fingerprint_template", {
    templateId,
    count,
    namePrefix,
  });
