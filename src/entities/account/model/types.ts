/// Account pool domain model — mirrors `src-tauri/src/accounts.rs`.
export type AccountStatus = "new" | "warming" | "stable" | "risk" | "verification" | "banned";

export const ACCOUNT_STATUSES: AccountStatus[] = [
  "new",
  "warming",
  "stable",
  "risk",
  "verification",
  "banned",
];

/** Last cookie check outcome, mirrors `cookie_status` in accounts.rs. */
export type AccountCookieStatus = "ok" | "empty" | "no_profile" | null;

export type AccountEntry = {
  id: string;
  /** Platform slug: "facebook", "google", "amazon", "tiktok", "other" … */
  platform: string;
  /** The human identity: login email / handle / account name. */
  account_name: string;
  /** Bound fingerprint profile, if registered from one. */
  profile_id: string | null;
  /** Bound proxy id from proxies.json. */
  proxy_id: string | null;
  /** Phase-machine status (new → warming → stable / risk / verification / banned). */
  status: AccountStatus;
  tags: string[];
  notes: string;
  /** "YYYY-MM-DD" registration date (optional, user-entered). */
  registered_at: string | null;
  /** UTC RFC3339. */
  created_at: string;
  /** UTC RFC3339. */
  updated_at: string;
  /** "ok" | "empty" | "no_profile" | null (never checked). */
  cookie_status: AccountCookieStatus;
  /** UTC RFC3339 of the last cookie check. */
  cookie_checked_at: string | null;
};

/** Dashboard aggregates returned by `accounts_stats`. */
/** Aggregate of a full cookie-check sweep over every account with a bound profile. */
export type BatchCookieCheckResult = {
  checked: number;
  ok: number;
  empty: AccountEntry[];
  noProfile: AccountEntry[];
  errors: number;
};

export type AccountStats = {
  total: number;
  bound_profiles: number;
  cookie_ok: number;
  by_status: Record<string, number>;
  by_platform: Record<string, number>;
};

/** A blank entry for the "new account" dialog (empty id = create). */
export const emptyAccount = (): AccountEntry => ({
  id: "",
  platform: "other",
  account_name: "",
  profile_id: null,
  proxy_id: null,
  status: "new",
  tags: [],
  notes: "",
  registered_at: null,
  created_at: "",
  updated_at: "",
  cookie_status: null,
  cookie_checked_at: null,
});