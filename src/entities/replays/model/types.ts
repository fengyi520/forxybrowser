/** Protocol-replay data shapes, mirrored from Rust packet_replay.rs. */

export type ReplayTemplate = {
  id: string;
  name: string;
  description: string;
  method: string;
  url: string;
  /** Header map. Cookie-ish headers are never stored: the browser attaches the profile's own cookies. */
  headers: Record<string, string>;
  body: string;
  vars: Record<string, unknown>;
  /** Page-context JS evaluated before replay; returned object merges into vars (签名参数计算). */
  params_js: string;
  /** Built-in captcha pipeline (打码平台): solved before captcha_js (captcha_js may override). */
  captcha_kind: string;
  captcha_site_key: string;
  captcha_page_url: string;
  /** Page-context JS captcha/打码 integration; returned object merges into vars. */
  captcha_js: string;
  /** HTTP statuses treated as success. Empty = any 2xx/3xx. */
  expect_status: number[];
  expect_contains: string;
  retry: number;
  retry_delay_ms: number;
  timeout_ms: number;
  created_at: string;
  updated_at: string;
  run_count: number;
  last_run_at: string | null;
  last_run_result: string | null;
  source_packet_id: string | null;
  source_profile_id: string | null;
};

export type ReplayTemplateInput = {
  id: string;
  name: string;
  description: string;
  method: string;
  url: string;
  headers: Record<string, string>;
  body: string;
  vars: Record<string, unknown>;
  params_js: string;
  captcha_kind: string;
  captcha_site_key: string;
  captcha_page_url: string;
  captcha_js: string;
  expect_status: number[];
  expect_contains: string;
  retry: number;
  retry_delay_ms: number;
  timeout_ms: number;
};

/** Per-run override applied on top of a template. */
export type ReplayOverrides = {
  headers: Record<string, string>;
  body?: string | null;
  timeout_ms?: number | null;
  vars: Record<string, unknown>;
};

/** Result of a single replay attempt (page-context fetch). */
export type ReplayRunResult = {
  ok?: boolean;
  status?: number;
  statusText?: string;
  headers?: Record<string, string>;
  body?: string;
  bodyTruncated?: boolean;
  finalUrl?: string;
  error?: string;
  auth_required?: boolean;
  retrying?: boolean;
  attempt?: number;
  time_ms?: number;
  profile_id?: string;
  template_id?: string;
  /** 模板里写了 `{{占位符}}`、变量表里却没有的：已按空值发出，这里点名。 */
  missing_vars_hint?: string;
  /** 抓包记录里已脱敏（********）的请求头：没有发出，需要的话在模板里补真实值。 */
  dropped_headers?: { names: string[]; reason?: string };
};

export type ReplayBatchResult = {
  template_id: string;
  profile_id: string;
  count: number;
  failed: number;
  rows: (ReplayRunResult & { index?: number })[];
};

export type ReplayExportResult = {
  id: string;
  lang: string;
  code: string;
};

export function emptyReplayInput(): ReplayTemplateInput {
  return {
    id: "",
    name: "",
    description: "",
    method: "GET",
    url: "",
    headers: {},
    body: "",
    vars: {},
    params_js: "",
    captcha_kind: "",
    captcha_site_key: "",
    captcha_page_url: "",
    captcha_js: "",
    expect_status: [],
    expect_contains: "",
    retry: 0,
    retry_delay_ms: 1000,
    timeout_ms: 30000,
  };
}
