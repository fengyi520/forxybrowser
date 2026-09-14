// Launcher HTTP client — the SDK-side counterpart of the desktop launcher's
// automation API (`src-tauri/src/api.rs`).
//
// Unlike the rest of this package, this client does **not** download or spawn
// its own engine. It drives profiles owned by a running forxybrowser/ShardX
// desktop launcher over `http://127.0.0.1:<api_port>`, so open/close/delete
// semantics are shared with the GUI and other automation clients.
//
// Authentication accepts either the launcher's master JWT (`Settings -> API`)
// or a scoped API key. Read-only keys can call the list methods; open/close/
// delete and batch calls require a write-capable key.

import { fetch } from "undici";

export interface LauncherClientOptions {
  /** Bearer token from Settings -> API (master JWT or scoped API key). */
  token: string;
  /** Launcher API host. Default: 127.0.0.1. */
  host?: string;
  /** Launcher API port. Default: 40326. */
  port?: number;
  /** Full base URL; wins over host/port when supplied. */
  baseUrl?: string;
  /** Per-request timeout in ms. Default: 30000. */
  timeoutMs?: number;
  /** Injectable fetch implementation, mainly for tests. */
  fetchImpl?: typeof fetch;
}

export interface CdpEndpoint {
  port: number;
  httpUrl: string;
  /** ws://127.0.0.1:<port>/devtools/browser/<id> for patchright/Puppeteer. */
  webSocketDebuggerUrl: string;
  raw: Record<string, unknown>;
}

export interface RunningProfile {
  profileId: string;
  name: string;
  pid: number;
  /** null when the profile is open without an exposed CDP endpoint. */
  cdp: CdpEndpoint | null;
  uptimeMs: number;
  robotRunning: boolean;
  folder: string;
  /** Bound proxy label, or null when no proxy is attached. */
  proxy: string | null;
  /** Loopback chain-bridge port when this launch used a chained proxy. */
  chainPort: number | null;
  projectId: string | null;
  engineId: string | null;
  raw: Record<string, unknown>;
}

export interface ProfileSummary {
  id: string;
  name: string;
  folder: string;
  proxyId: string | null;
  projectId: string | null;
  running: boolean;
  cdp: CdpEndpoint | null;
  raw: Record<string, unknown>;
}

export interface OpenOptions {
  headless?: boolean;
  /** false skips the startup dashboard for this launch only. */
  firstScreen?: boolean;
}

export interface OpenResult {
  profileId: string;
  pid: number;
  headless: boolean;
  cdp: CdpEndpoint | null;
  raw: Record<string, unknown>;
}

export interface BatchStartOptions {
  headless?: boolean;
  /** Parallel launches per slot, clamped by the server to 1..=8. Default 2. */
  concurrency?: number;
  /** Delay between slots in ms (CPU-spike protection). Default 800. */
  staggerMs?: number;
  /** Extra attempts per failed profile, capped by the server at 5. Default 1. */
  retries?: number;
  /** Validate every profile locally before spawning anything. Default true. */
  preflight?: boolean;
}

export interface BatchStartItem {
  profileId: string;
  pid: number;
  headless: boolean;
  cdp: CdpEndpoint | null;
  attempts: number;
}

export interface BatchStartFailure {
  profileId: string;
  error: string;
  attempts: number;
  stage: "preflight" | "launch";
}

export interface BatchStartResult {
  started: BatchStartItem[];
  failed: BatchStartFailure[];
  preflightFailed: BatchStartFailure[];
  requestedCount: number;
  concurrency: number;
  staggerMs: number;
  retries: number;
  preflight: boolean;
  raw: Record<string, unknown>;
}

export interface CloseResult {
  profileId: string;
  stopped: boolean;
  raw: Record<string, unknown>;
}

export interface BatchStopResult {
  stopped: Array<{ profileId: string; stopped: boolean; error: string | null }>;
  notRunning: string[];
  raw: Record<string, unknown>;
}

export interface DeleteResult {
  id: string;
  deleted: boolean;
  alreadyGone: boolean;
  trashed: boolean;
  raw: Record<string, unknown>;
}

export class LauncherApiError extends Error {
  readonly status: number;
  readonly body: unknown;

  constructor(status: number, body: unknown) {
    const detail = typeof body === "string"
      ? body
      : body && typeof body === "object"
        ? JSON.stringify(body)
        : "";
    super(`launcher API ${status}${detail ? `: ${detail}` : ""}`);
    this.name = "LauncherApiError";
    this.status = status;
    this.body = body;
  }
}

type HttpMethod = "GET" | "POST" | "PUT" | "PATCH" | "DELETE";

function asRecord(value: unknown): Record<string, unknown> {
  return value !== null && typeof value === "object" && !Array.isArray(value)
    ? value as Record<string, unknown>
    : {};
}

function str(value: unknown): string {
  return typeof value === "string" ? value : "";
}

function num(value: unknown): number {
  return typeof value === "number" && Number.isFinite(value) ? value : 0;
}

function bool(value: unknown): boolean {
  return value === true;
}

function nullableNum(value: unknown): number | null {
  return typeof value === "number" && Number.isFinite(value) ? value : null;
}

function nullableStr(value: unknown): string | null {
  return typeof value === "string" && value.length > 0 ? value : null;
}

function cdpFrom(value: unknown): CdpEndpoint | null {
  const raw = asRecord(value);
  if (Object.keys(raw).length === 0) return null;
  return {
    port: num(raw.port),
    httpUrl: str(raw.http_url),
    webSocketDebuggerUrl: str(raw.web_socket_debugger_url),
    raw,
  };
}

export class LauncherClient {
  private readonly baseUrl: string;
  private readonly token: string;
  private readonly timeoutMs: number;
  private readonly fetchImpl: typeof fetch;

  constructor(opts: LauncherClientOptions) {
    if (!opts.token || !opts.token.trim()) {
      throw new Error("LauncherClient requires a token from Settings -> API (or a scoped API key)");
    }
    const baseUrl = opts.baseUrl ?? `http://${opts.host ?? "127.0.0.1"}:${opts.port ?? 40326}`;
    this.baseUrl = baseUrl.replace(/\/+$/, "");
    this.token = opts.token;
    this.timeoutMs = opts.timeoutMs ?? 30_000;
    this.fetchImpl = opts.fetchImpl ?? fetch;
  }

  /** GET /running — profiles that are open right now, with CDP and uptime. */
  async listRunning(): Promise<RunningProfile[]> {
    const body = await this.request<unknown>("GET", "/running");
    if (!Array.isArray(body)) return [];
    return body.map((item) => {
      const raw = asRecord(item);
      return {
        profileId: str(raw.profile_id),
        name: str(raw.name),
        pid: num(raw.pid),
        cdp: cdpFrom(raw.cdp),
        uptimeMs: num(raw.uptime_ms),
        robotRunning: bool(raw.robot_running),
        folder: str(raw.folder),
        proxy: nullableStr(raw.proxy),
        chainPort: nullableNum(raw.chain_port),
        projectId: nullableStr(raw.project_id),
        engineId: nullableStr(raw.engine_id),
        raw,
      };
    });
  }

  /** GET /profiles — stored profiles, including their live running state. */
  async listProfiles(): Promise<ProfileSummary[]> {
    const body = await this.request<unknown>("GET", "/profiles");
    if (!Array.isArray(body)) return [];
    return body.map((item) => {
      const raw = asRecord(item);
      return {
        id: str(raw.id),
        name: str(raw.name),
        folder: str(raw.folder),
        proxyId: nullableStr(raw.proxy_id),
        projectId: nullableStr(raw.project_id),
        running: bool(raw.running),
        cdp: cdpFrom(raw.cdp),
        raw,
      };
    });
  }

  /** POST /profiles/:id/start — open a stored profile and expose CDP. */
  async open(profileId: string, opts: OpenOptions = {}): Promise<OpenResult> {
    const body: Record<string, unknown> = { headless: opts.headless ?? false };
    if (opts.firstScreen !== undefined) body.first_screen = opts.firstScreen;
    const raw = asRecord(await this.request<unknown>(
      "POST",
      `/profiles/${encodeURIComponent(profileId)}/start`,
      body,
    ));
    return {
      profileId: str(raw.profile_id) || profileId,
      pid: num(raw.pid),
      headless: bool(raw.headless),
      cdp: cdpFrom(raw.cdp),
      raw,
    };
  }

  /** POST /profiles/:id/stop — close the profile's engine. */
  async close(profileId: string): Promise<CloseResult> {
    const raw = asRecord(await this.request<unknown>(
      "POST",
      `/profiles/${encodeURIComponent(profileId)}/stop`,
    ));
    return {
      profileId: str(raw.profile_id) || profileId,
      stopped: bool(raw.stopped),
      raw,
    };
  }

  /** DELETE /profiles/:id — move a stored profile to the launcher trash. */
  async delete(profileId: string): Promise<DeleteResult> {
    const raw = asRecord(await this.request<unknown>(
      "DELETE",
      `/profiles/${encodeURIComponent(profileId)}`,
    ));
    return {
      id: str(raw.id) || profileId,
      deleted: bool(raw.deleted),
      alreadyGone: bool(raw.already_gone),
      trashed: bool(raw.trashed),
      raw,
    };
  }

  /** Alias for delete(), for callers that prefer an explicit verb. */
  async deleteProfile(profileId: string): Promise<DeleteResult> {
    return this.delete(profileId);
  }

  /**
   * POST /profiles/batch/start — open several profiles in one request.
   *
   * The launcher validates every profile first (preflight), limits parallel
   * launches (concurrency), spaces slots (staggerMs) and retries individual
   * failures without aborting the batch. Every started item carries its own
   * CDP endpoint, ready for chromium.connectOverCDP / patchright.
   */
  async batchStart(profileIds: string[], opts: BatchStartOptions = {}): Promise<BatchStartResult> {
    if (profileIds.length === 0) {
      throw new Error("batchStart requires at least one profile id");
    }
    const payload: Record<string, unknown> = {
      profile_ids: profileIds,
      headless: opts.headless ?? false,
    };
    if (opts.concurrency !== undefined) payload.concurrency = opts.concurrency;
    if (opts.staggerMs !== undefined) payload.stagger_ms = opts.staggerMs;
    if (opts.retries !== undefined) payload.retries = opts.retries;
    if (opts.preflight !== undefined) payload.preflight = opts.preflight;
    const raw = asRecord(await this.request<unknown>("POST", "/profiles/batch/start", payload));

    const started = Array.isArray(raw.started) ? raw.started.map((item) => {
      const row = asRecord(item);
      return {
        profileId: str(row.profile_id),
        pid: num(row.pid),
        headless: bool(row.headless),
        cdp: cdpFrom(row.cdp),
        attempts: num(row.attempts),
      };
    }) : [];
    const failed = Array.isArray(raw.failed) ? raw.failed.map((item) => {
      const row = asRecord(item);
      return {
        profileId: str(row.profile_id),
        error: str(row.error),
        attempts: num(row.attempts),
        stage: "launch" as const,
      };
    }) : [];
    const preflightFailed = Array.isArray(raw.preflight_failed)
      ? raw.preflight_failed.map((item) => {
        const row = asRecord(item);
        return {
          profileId: str(row.profile_id),
          error: str(row.error),
          attempts: 0,
          stage: "preflight" as const,
        };
      })
      : [];
    return {
      started,
      failed,
      preflightFailed,
      requestedCount: num(raw.requested_count),
      concurrency: num(raw.concurrency),
      staggerMs: num(raw.stagger_ms),
      retries: num(raw.retries),
      preflight: bool(raw.preflight),
      raw,
    };
  }

  /** POST /profiles/batch/stop — close several profiles in one request. */
  async batchStop(profileIds: string[]): Promise<BatchStopResult> {
    if (profileIds.length === 0) {
      throw new Error("batchStop requires at least one profile id");
    }
    const raw = asRecord(await this.request<unknown>(
      "POST",
      "/profiles/batch/stop",
      { profile_ids: profileIds },
    ));
    const stopped = Array.isArray(raw.stopped) ? raw.stopped.map((item) => {
      const row = asRecord(item);
      return {
        profileId: str(row.profile_id),
        stopped: bool(row.stopped),
        error: nullableStr(row.error),
      };
    }) : [];
    const notRunning = Array.isArray(raw.not_running)
      ? raw.not_running.map((item) => str(asRecord(item).profile_id)).filter(Boolean)
      : [];
    return { stopped, notRunning, raw };
  }

  private async request<T>(method: HttpMethod, path: string, body?: unknown): Promise<T> {
    const controller = new AbortController();
    const timer = setTimeout(() => controller.abort(), this.timeoutMs);
    try {
      const res = await this.fetchImpl(`${this.baseUrl}${path}`, {
        method,
        headers: {
          Authorization: `Bearer ${this.token}`,
          Accept: "application/json",
          ...(body === undefined ? {} : { "Content-Type": "application/json" }),
        },
        body: body === undefined ? undefined : JSON.stringify(body),
        signal: controller.signal,
      });
      const text = await res.text();
      let payload: unknown = null;
      if (text) {
        try {
          payload = JSON.parse(text);
        } catch {
          payload = text;
        }
      }
      if (!res.ok) throw new LauncherApiError(res.status, payload);
      return payload as T;
    } catch (err) {
      if (err instanceof LauncherApiError) throw err;
      if (err instanceof Error && err.name === "AbortError") {
        throw new Error(`launcher request timed out after ${this.timeoutMs}ms: ${method} ${path}`);
      }
      throw err;
    } finally {
      clearTimeout(timer);
    }
  }
}