/// Mailbox pool domain model — mirrors `src-tauri/src/mail.rs`.
///
/// A mailbox is a receiving address the launcher can read a verification code
/// out of. Four providers, because no single protocol covers the field: IMAP
/// for anything real, Graph for Microsoft-hosted mailboxes reached with an app
/// registration, a disposable-address API that needs no credentials at all, and
/// `manual` for when the code is read by a person.

export type MailProvider = "imap" | "graph" | "temp" | "manual";

export const MAIL_PROVIDERS: MailProvider[] = ["imap", "graph", "temp", "manual"];

/// Pool state. `in_use` means a running flow owns this mailbox.
export type MailStatus = "available" | "in_use" | "disabled" | "error";

export const MAIL_STATUSES: MailStatus[] = ["available", "in_use", "disabled", "error"];

export type ImapConfig = {
  host: string;
  /** 0 means "use the default for the encryption setting" (993). */
  port: number;
  tls: boolean;
  username: string;
  password: string;
  /** Empty = INBOX. */
  folder: string;
  /** When set, used instead of the password (Gmail/Outlook app-passwords avoided). */
  access_token: string;
};

export type GraphConfig = {
  tenant: string;
  client_id: string;
  client_secret: string;
  /** Delegated auth; empty falls back to client credentials. */
  refresh_token: string;
  /** UPN to read; empty = `/me` (delegated only). */
  mailbox: string;
};

export type TempConfig = {
  base_url: string;
  password: string;
  token: string;
  account_id: string;
};

export type MailCode = {
  code: string;
  subject: string;
  from: string;
  received_at: string;
  message_id: string;
};

export type Mailbox = {
  id: string;
  name: string;
  address: string;
  provider: MailProvider;
  status: MailStatus;
  tags: string[];
  notes: string;
  /** Optional regex tried before the built-in heuristics. */
  code_pattern: string;
  assigned_account_id: string | null;
  assigned_profile_id: string | null;
  assigned_at: string | null;
  created_at: string;
  updated_at: string;
  imap: ImapConfig | null;
  graph: GraphConfig | null;
  temp: TempConfig | null;
  last_check_at: string | null;
  last_error: string;
  message_count: number;
  last_code: MailCode | null;
};

export type MailMessage = {
  id: string;
  from: string;
  subject: string;
  /** Provider preview; often enough to hold the code. */
  intro: string;
  received_at: string;
  seen: boolean;
  code: string | null;
};

export type MailStats = {
  total: number;
  available: number;
  in_use: number;
  disabled: number;
  error: number;
  by_provider: [string, number][];
};

/** Query for the newest matching code. */
export type FindCode = {
  subject_filter: string;
  from_filter: string;
  /** RFC 3339; mail older than this is skipped. */
  since: string | null;
  /** Regex override; empty uses the built-in heuristics. */
  pattern: string;
};

export type FoundCode = { code: string; message: MailMessage };

export type MailTest = {
  ok: boolean;
  address: string;
  message_count: number;
  took_ms: number;
  error: string;
  sample: MailMessage[];
};

export type ImapPreset = {
  id: string;
  label: string;
  host: string;
  port: number;
  notes: string;
};

export const emptyImap = (): ImapConfig => ({
  host: "",
  port: 993,
  tls: true,
  username: "",
  password: "",
  folder: "",
  access_token: "",
});

export const emptyGraph = (): GraphConfig => ({
  tenant: "",
  client_id: "",
  client_secret: "",
  refresh_token: "",
  mailbox: "",
});

export const emptyTemp = (): TempConfig => ({
  base_url: "https://api.mail.tm",
  password: "",
  token: "",
  account_id: "",
});

/** A blank mailbox for the "new mailbox" dialog (empty id = create). */
export const emptyMailbox = (provider: MailProvider = "imap"): Mailbox => ({
  id: "",
  name: "",
  address: "",
  provider,
  status: "available",
  tags: [],
  notes: "",
  code_pattern: "",
  assigned_account_id: null,
  assigned_profile_id: null,
  assigned_at: null,
  created_at: "",
  updated_at: "",
  imap: provider === "imap" ? emptyImap() : null,
  graph: provider === "graph" ? emptyGraph() : null,
  temp: provider === "temp" ? emptyTemp() : null,
  last_check_at: null,
  last_error: "",
  message_count: 0,
  last_code: null,
});

/** What each provider needs before it can be saved or tested. */
export const PROVIDER_LABELS: Record<MailProvider, string> = {
  imap: "IMAP",
  graph: "Microsoft Graph",
  temp: "Disposable address",
  manual: "Manual",
};

export const PROVIDER_HINTS: Record<MailProvider, string> = {
  imap: "Any IMAP server: Gmail, Outlook, QQ, 163, self-hosted. App passwords or an OAuth token.",
  graph: "Microsoft-hosted mailboxes reached through an app registration instead of a password.",
  temp: "A throwaway address minted on demand. No credentials needed, so a workflow can create one mid-run.",
  manual: "No protocol: the code is read and typed in. Useful while a provider is still being set up.",
};

export const STATUS_LABELS: Record<MailStatus, string> = {
  available: "Available",
  in_use: "In use",
  disabled: "Disabled",
  error: "Error",
};

/** Statuses an allocation can hand out. */
export const ALLOCATABLE: MailStatus[] = ["available"];
