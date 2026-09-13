/// SMS verification-code center (接码中心) domain model — mirrors
/// `src-tauri/src/sms.rs` and the persisted `sms_prefs` settings block.

export type SmsPrefs = {
  /** Provider slug ("5sim" today; extensible later). */
  provider: string;
  /** Provider API root; defaults to https://5sim.net/v1. */
  base_url: string;
  /** Provider API key (kept inside the vault-sealed settings.json). */
  api_key: string;
  /** How often active orders are polled, ms. */
  poll_interval_ms: number;
  /** How long a rented number stays active locally, seconds. */
  expiry_secs: number;
};

export const DEFAULT_SMS_PREFS: SmsPrefs = {
  provider: "5sim",
  base_url: "https://5sim.net/v1",
  api_key: "",
  poll_interval_ms: 3000,
  expiry_secs: 600,
};

export type SmsMessage = {
  sender: string;
  text: string;
  /** Extracted verification code, if any. */
  code: string | null;
  created_at: string;
};

export type SmsOrder = {
  /** Local uuid — what the UI / commands address. */
  id: string;
  /** Provider order id (5sim numeric id as string). */
  remote_id: string;
  provider: string;
  country: string;
  operator: string;
  product: string;
  phone: string;
  price: number | null;
  status: string;
  sms: SmsMessage[];
  created_at: string;
  expires_at: string;
  updated_at: string;
  note: string;
};

/** Provider account / balance from `smsProfile`. */
export type SmsProfile = {
  provider: string;
  email: string;
  balance: number | null;
  currency: string;
  rating: number | null;
};

/** Country descriptor for the rent form (guest countries endpoint). */
export type SmsCountry = {
  /** Lowercase provider slug ("afghanistan"). */
  slug: string;
  /** English display name ("Afghanistan"). */
  name: string;
  /** Dialing prefix ("+93") when known. */
  prefix: string;
  /** Available products for this country ("instagram", "virtual21", ...). */
  products: string[];
};

/** Normalised price list: `GET /v1/visa/get/prices` → country × product → operators. */
export type SmsOperatorPrice = {
  name: string;
  price: number | null;
  count: number | null;
};

export type SmsPricesResult = {
  country: string;
  product: string;
  operators: SmsOperatorPrice[];
};

// ---- 5sim order status machine ----
export const SMS_STATUS_PENDING = "PENDING";
export const SMS_STATUS_TEXT_RECEIVED = "TEXT_RECEIVED";
export const SMS_STATUS_FINISHED = "FINISHED";
export const SMS_STATUS_CANCELED = "CANCELED";
export const SMS_STATUS_TIMEOUT = "TIMEOUT";
export const SMS_STATUS_BANNED = "BANNED";
/** Local-only: rented but no SMS arrived before expiry_secs. */
export const SMS_STATUS_EXPIRED = "EXPIRED";

/** Statuses that still expect an SMS (auto-polled by the page). */
export const SMS_ACTIVE_STATUSES = [SMS_STATUS_PENDING, SMS_STATUS_TEXT_RECEIVED];
