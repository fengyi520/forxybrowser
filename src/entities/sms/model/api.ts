import { invoke } from "@tauri-apps/api/core";
import type { SmsCountry, SmsOrder, SmsPrefs, SmsPricesResult, SmsProfile } from "./types";

export const smsSettingsGet = () => invoke<SmsPrefs>("sms_settings_get");
export const smsSettingsSet = (prefs: SmsPrefs) => invoke<SmsPrefs>("sms_settings_set", { prefs });
export const smsProfile = () => invoke<SmsProfile>("sms_profile");
export const smsCountries = () => invoke<SmsCountry[]>("sms_countries");
export const smsPrices = (country: string, product: string) =>
  invoke<SmsPricesResult>("sms_prices", { country, product });
export const smsOrder = (country: string, operator: string, product: string) =>
  invoke<SmsOrder>("sms_order", { country, operator, product });
export const smsCheck = (id: string) => invoke<SmsOrder>("sms_check", { id });
export const smsFinish = (id: string) => invoke<SmsOrder>("sms_finish", { id });
export const smsCancel = (id: string) => invoke<SmsOrder>("sms_cancel", { id });
export const smsHistory = () => invoke<SmsOrder[]>("sms_history");
export const smsDelete = (id: string) => invoke<void>("sms_delete", { id });
