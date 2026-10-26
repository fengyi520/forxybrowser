import { invoke } from "@tauri-apps/api/core";
import type {
  FindCode,
  FoundCode,
  ImapPreset,
  MailMessage,
  MailStats,
  MailTest,
  Mailbox,
} from "./types";

export const mailList = () => invoke<Mailbox[]>("mail_list");

/** Create or update a mailbox (empty id = create). Refuses a duplicate address. */
export const mailSave = (mbox: Mailbox) => invoke<Mailbox>("mail_save", { mbox });

export const mailDelete = (id: string) => invoke<void>("mail_delete", { id });

export const mailStats = () => invoke<MailStats>("mail_stats");

/** Newest messages in a mailbox; empty for a manual one. */
export const mailMessages = (id: string, limit?: number) =>
  invoke<MailMessage[]>("mail_messages", { id, limit: limit ?? null });

/** Full text of one message, for the detail view. */
export const mailMessageBody = (id: string, messageId: string) =>
  invoke<string>("mail_message_body", { id, messageId });

/** Newest matching code, or null when nothing matches yet. */
export const mailFindCode = (id: string, query: FindCode) =>
  invoke<FoundCode | null>("mail_find_code", { id, query });

/** Poll until a code arrives or the deadline passes. */
export const mailWaitCode = (
  id: string,
  query: FindCode,
  timeoutSecs?: number,
  intervalMs?: number,
) =>
  invoke<FoundCode>("mail_wait_code", {
    id,
    query,
    timeoutSecs: timeoutSecs ?? null,
    intervalMs: intervalMs ?? null,
  });

/** Record a code that was read by hand. */
export const mailSetManualCode = (id: string, code: string, note: string) =>
  invoke<Mailbox>("mail_set_manual_code", { id, code, note });

/** Probe a saved mailbox's provider configuration. */
export const mailTest = (id: string) => invoke<MailTest>("mail_test", { id });

/** Probe an unsaved configuration (the editor's Test button before saving). */
export const mailTestDraft = (mbox: Mailbox) => invoke<MailTest>("mail_test_draft", { mbox });

/** Mint a disposable address and add it to the pool. */
export const mailCreateTemp = (name: string, baseUrl: string, password: string) =>
  invoke<Mailbox>("mail_create_temp", { name, baseUrl, password });

export const mailImapPresets = () => invoke<ImapPreset[]>("mail_imap_presets");

// ---- pool allocation ----

/** Rent a mailbox for an account/profile pair; empty ids = take the next free one. */
export const mailPoolAllocate = (mailboxId?: string, accountId?: string, profileId?: string) =>
  invoke<Mailbox>("mail_pool_allocate", {
    mailboxId: mailboxId || null,
    accountId: accountId || null,
    profileId: profileId || null,
  });

export const mailPoolRelease = (id: string) => invoke<Mailbox>("mail_pool_release", { id });

export const mailPoolReleaseAll = () => invoke<number>("mail_pool_release_all");

export const mailPoolReleaseAccount = (accountId: string) =>
  invoke<number>("mail_pool_release_account", { accountId });

/** Test every mailbox in the pool. */
export const mailBatchTest = () => invoke<MailTest[]>("mail_batch_test");
