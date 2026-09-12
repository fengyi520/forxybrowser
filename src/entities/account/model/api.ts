import { invoke } from "@tauri-apps/api/core";
import type { AccountEntry, AccountStats } from "./types";

export const accountsList = () => invoke<AccountEntry[]>("accounts_list");
export const accountSave = (entry: AccountEntry) => invoke<AccountEntry>("account_save", { entry });
export const accountDelete = (id: string) => invoke<void>("account_delete", { id });

/** Register an account straight from a profile (carries its proxy over and takes a first cookie snapshot). */
export const accountImportFromProfile = (profileId: string, platform: string | null) =>
  invoke<AccountEntry>("account_import_from_profile", { profileId, platform });

/** Cheap login-state signal: count the bound profile's cookies and mark ok / empty / no_profile. */
export const accountCheckCookies = (id: string) => invoke<AccountEntry>("account_check_cookies", { id });

/** Update every account matching an optional current status / platform filter. Returns how many were changed. */
export const accountsBatchSetStatus = (
  newStatus: AccountEntry["status"],
  currentStatus: AccountEntry["status"] | null = null,
  platform: string | null = null,
) =>
  invoke<number>("accounts_batch_set_status", {
    newStatus,
    currentStatus,
    platform,
  });

export const accountsStats = () => invoke<AccountStats>("accounts_stats");