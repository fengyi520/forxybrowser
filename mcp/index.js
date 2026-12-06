#!/usr/bin/env node
// MCP server for the ShardX Launcher.
//
// Bridges an MCP client (Claude, Cursor, …) to:
//   1. the launcher's local automation HTTP API (profiles, proxies,
//      fingerprints, cookies, folders), and
//   2. a launched profile's browser over CDP — driven with **patchright**
//      (a stealth-patched Playwright) so the automation stays undetected.
//
// Config via env:
//   FORXY_API / SHARDX_API      base URL of the launcher API  (default http://127.0.0.1:40326)
//   FORXY_TOKEN / SHARDX_TOKEN   Bearer token from Settings → Automation API  (required)

import { McpServer } from "@modelcontextprotocol/sdk/server/mcp.js";
import { StdioServerTransport } from "@modelcontextprotocol/sdk/server/stdio.js";
import { z } from "zod";
import { chromium } from "playwright";

const API = (process.env.FORXY_API || process.env.SHARDX_API || "http://127.0.0.1:40326").replace(/\/+$/, "");
const TOKEN = process.env.FORXY_TOKEN || process.env.SHARDX_TOKEN || "";

// ---------- HTTP API helper ----------

async function api(path, { method = "GET", body } = {}) {
  const res = await fetch(API + path, {
    method,
    headers: {
      ...(TOKEN ? { Authorization: `Bearer ${TOKEN}` } : {}),
      ...(body !== undefined ? { "Content-Type": "application/json" } : {}),
    },
    body: body !== undefined ? JSON.stringify(body) : undefined,
  });
  const text = await res.text();
  let data;
  try { data = text ? JSON.parse(text) : null; } catch { data = text; }
  if (!res.ok) {
    const msg = data && data.error ? data.error : `HTTP ${res.status}`;
    throw new Error(`${method} ${path} → ${msg}`);
  }
  return data;
}

// ---------- CDP (patchright) connection cache ----------

const browsers = new Map(); // profile_id → patchright Browser
const activePage = new Map(); // profile_id → active Page

async function cdpEndpoint(profileId, { autostart = true, headless = false } = {}) {
  const running = await api("/running");
  let entry = running.find((r) => r.profile_id === profileId);
  if (!entry?.cdp && autostart) {
    const started = await api(`/profiles/${profileId}/start`, {
      method: "POST",
      body: { headless },
    });
    entry = { cdp: started.cdp };
  }
  const cdp = entry?.cdp;
  if (!cdp?.http_url) {
    throw new Error(`profile ${profileId} is not running with CDP (start it first)`);
  }
  return cdp;
}

async function browserFor(profileId, opts) {
  let b = browsers.get(profileId);
  if (!b || !b.isConnected()) {
    const cdp = await cdpEndpoint(profileId, opts);
    b = await chromium.connectOverCDP(cdp.http_url);
    browsers.set(profileId, b);
  }
  return b;
}

async function contextFor(profileId, opts) {
  const b = await browserFor(profileId, opts);
  return b.contexts()[0] ?? (await b.newContext());
}

// The "active" page for a profile — the one tab tools/actions operate on.
// Persists across calls; falls back to the first real page (or a new one).
async function pageFor(profileId, opts) {
  const ctx = await contextFor(profileId, opts);
  const cur = activePage.get(profileId);
  if (cur && !cur.isClosed() && cur.context() === ctx) return cur;
  const pages = ctx.pages().filter((p) => !p.url().startsWith("devtools://"));
  const p = pages[0] ?? (await ctx.newPage());
  activePage.set(profileId, p);
  return p;
}

// Locator with a default timeout, shared by element actions.
const loc = (page, selector) => page.locator(selector).first();
const TIMEOUT = 15000;

// ---------- Motion: human pointer and keystrokes ----------
//
// The `Motion` domain lives on the BROWSER target, so it needs a browser-level
// CDP session. These wrappers only turn a selector into the coordinates it wants.

const motion = new Map(); // profile_id → { browser, session, pointer }

async function motionFor(profileId, opts) {
  const b = await browserFor(profileId, opts);
  const cur = motion.get(profileId);
  if (cur && cur.browser === b && b.isConnected()) return cur;
  const m = { browser: b, session: await b.newBrowserCDPSession(), pointer: false };
  motion.set(profileId, m);
  return m;
}

// Resting cursor position. Never the target — a glide starting on top of what
// it aims at has no trajectory and no duration.
async function ensurePointer(m, page) {
  if (m.pointer) return;
  const [w, h] = await page
    .evaluate(() => [window.innerWidth, window.innerHeight])
    .catch(() => [1280, 800]);
  await m.session.send("Motion.createPointer", {
    x: Math.round(w * 0.15),
    y: Math.round(h * 0.8),
  });
  m.pointer = true;
}

// Selector → viewport point. Scrolled into view first; `width` travels along
// because it feeds Fitts's law in the core.
async function targetOf(page, selector, { timeout = TIMEOUT, dx, dy } = {}) {
  const l = loc(page, selector);
  await l.waitFor({ state: "visible", timeout });
  await l.scrollIntoViewIfNeeded({ timeout });
  const box = await l.boundingBox({ timeout });
  if (!box) throw new Error(`element is not rendered, so it has no coordinates: ${selector}`);
  return {
    x: Math.round(box.x + (typeof dx === "number" ? dx : box.width / 2)),
    y: Math.round(box.y + (typeof dy === "number" ? dy : box.height / 2)),
    width: Math.round(box.width),
    height: Math.round(box.height),
  };
}

// Either a selector or an explicit point, resolved the same way.
async function pointOf(page, { selector, x, y, offset_x, offset_y }) {
  if (selector) {
    return targetOf(page, selector, { dx: offset_x, dy: offset_y });
  }
  if (typeof x !== "number" || typeof y !== "number") {
    throw new Error("give either a selector or both x and y");
  }
  return { x: Math.round(x), y: Math.round(y), width: 32, height: 32 };
}

async function glide(m, page, target) {
  await ensurePointer(m, page);
  const r = await m.session.send("Motion.glideTo", {
    x: target.x,
    y: target.y,
    targetWidth: target.width,
  });
  return r?.durationMs ?? 0;
}

// ---------- helpers ----------

const text = (v) => ({
  content: [{ type: "text", text: typeof v === "string" ? v : JSON.stringify(v, null, 2) }],
});

const server = new McpServer({ name: "shardx", version: "0.1.0" });

// ================= API tools =================

server.tool(
  "list_profiles",
  "List persistent profiles with their running state and CDP endpoint.",
  {},
  async () => text(await api("/profiles")),
);

server.tool(
  "get_profile",
  "Get a profile's full stored config by id.",
  { id: z.string() },
  async ({ id }) => text(await api(`/profiles/${id}`)),
);

server.tool(
  "new_fingerprint",
  "Generate a fresh uniquified fingerprint (random platform_version, host-aware CPU/RAM, clamped screen). Not persisted.",
  { platform: z.enum(["Windows", "macOS", "Linux"]).optional() },
  async ({ platform }) =>
    text(await api(platform ? `/fingerprint/new/${platform}` : "/fingerprint/new")),
);

server.tool(
  "create_profile",
  "Create a persistent profile. If `fingerprint` is omitted, a new one is generated for `platform` (or the host OS). `proxy` is a string added to the store; `folder` files it.",
  {
    name: z.string().optional(),
    notes: z.string().optional(),
    folder: z.string().optional(),
    proxy: z.string().optional(),
    proxy_id: z.string().optional(),
    platform: z.enum(["Windows", "macOS", "Linux"]).optional(),
    // Icon and omnibox-pill accent. Omit to derive it from the name.
    color: z.string().optional(),
    // Extension-library ids; see list_extensions.
    extensions: z.array(z.string()).optional(),
    fingerprint: z.any().optional(),
    // Join an existing project (auto-created when missing, idempotent / renews its
    // shared-cache TTL), or auto-create a NEW project by name. Profile then shares
    // the project's CDN disk cache; a project-bound fingerprint template wins.
    project_id: z.string().optional(),
    project_name: z.string().optional(),
    // Lifetime for an auto-created project in seconds; default 1800 (30 min), 0 = keep forever.
    ttl_seconds: z.number().int().min(0).optional(),
  },
  async ({ name, notes, folder, proxy, proxy_id, platform, color, extensions, fingerprint, project_id, project_name, ttl_seconds }) => {
    if (!fingerprint) {
      const fp = await api(platform ? `/fingerprint/new/${platform}` : "/fingerprint/new");
      fingerprint = fp.fingerprint;
    }
    const path = folder ? `/folders/${encodeURIComponent(folder)}/profiles` : "/profiles";
    const body = { name, notes, proxy, proxy_id, color, extensions, fingerprint, project_id, project_name, ttl_seconds };
    if (folder) delete body.folder; // folder comes from the path
    return text(await api(path, { method: "POST", body }));
  },
);

server.tool(
  "create_temporary_profile",
  "Create a TEMPORARY profile (hidden from the list, auto-deleted on close). Random/specified fingerprint, optional inline proxy string and noise.",
  {
    fingerprint_id: z.string().optional(),
    platform: z.enum(["Windows", "macOS", "Linux"]).optional(),
    proxy: z.string().optional(),
    name: z.string().optional(),
    folder: z.string().optional(),
    project_id: z.string().optional(),
    project_name: z.string().optional(),
    ttl_seconds: z.number().int().min(0).optional(),
    // `{canvas: true}` or a full block; omitted vectors stay off.
    noise: z
      .record(
        z.enum(["canvas", "webgl", "audio", "client_rects", "sensors", "fonts"]),
        z.union([
          z.boolean(),
          z.object({
            enabled: z.boolean().optional(),
            seed: z.number().int().optional(),
            intensity: z.number().optional(),
            max_offset: z.number().optional(),
          }),
        ]),
      )
      .optional(),
  },
  async (args) => text(await api("/profiles/temporary", { method: "POST", body: args })),
);

server.tool(
  "edit_profile",
  "Edit a profile. Only provided fields change; `fingerprint` replaces it verbatim; folder:'' unfiles; proxy_id:'' unbinds; color:'' goes back to the name-derived one; `extensions` replaces the whole list.",
  {
    id: z.string(),
    name: z.string().optional(),
    notes: z.string().optional(),
    folder: z.string().optional(),
    proxy_id: z.string().optional(),
    proxy: z.string().optional(),
    color: z.string().optional(),
    extensions: z.array(z.string()).optional(),
    fingerprint: z.any().optional(),
  },
  async ({ id, ...body }) => text(await api(`/profiles/${id}`, { method: "PATCH", body })),
);

server.tool(
  "delete_profile",
  "Move a profile to the trash, restorable for 7 days (see list_trash / restore_profile).",
  { id: z.string() },
  async ({ id }) => text(await api(`/profiles/${id}`, { method: "DELETE" })),
);

server.tool(
  "start_profile",
  "Launch a profile with CDP. Returns { pid, cdp:{ web_socket_debugger_url, http_url } }. Set headless to run without a window.",
  { id: z.string(), headless: z.boolean().optional() },
  async ({ id, headless }) =>
    text(await api(`/profiles/${id}/start`, { method: "POST", body: { headless: !!headless } })),
);

server.tool(
  "stop_profile",
  "Stop a profile's browser (graceful).",
  { id: z.string() },
  async ({ id }) => {
    const b = browsers.get(id);
    if (b) { try { await b.close(); } catch {} browsers.delete(id); }
    motion.delete(id);
    return text(await api(`/profiles/${id}/stop`, { method: "POST" }));
  },
);

server.tool(
  "list_running",
  "List running profiles with pid and CDP endpoint.",
  {},
  async () => text(await api("/running")),
);

server.tool("list_fingerprints", "List the fingerprint library entries.", {}, async () =>
  text(await api("/fingerprints")),
);

server.tool("list_folders", "List folder tags.", {}, async () => text(await api("/folders")));

server.tool(
  "rename_folder",
  "Rename a folder (retags its profiles).",
  { folder: z.string(), name: z.string() },
  async ({ folder, name }) =>
    text(await api(`/folders/${encodeURIComponent(folder)}`, { method: "PATCH", body: { name } })),
);

server.tool(
  "delete_folder",
  "Delete a folder. delete_profiles=true removes its profiles; false unfiles them.",
  { folder: z.string(), delete_profiles: z.boolean().optional() },
  async ({ folder, delete_profiles }) =>
    text(
      await api(
        `/folders/${encodeURIComponent(folder)}?delete_profiles=${delete_profiles ? "true" : "false"}`,
        { method: "DELETE" },
      ),
    ),
);

server.tool("list_proxies", "List stored proxies (no credentials).", {}, async () =>
  text(await api("/proxies")),
);

server.tool(
  "add_proxy",
  "Add a proxy to the store. Pass `proxy` as a string (scheme://user:pass@host:port) or explicit fields.",
  {
    proxy: z.string().optional(),
    kind: z.enum(["socks5", "http", "https"]).optional(),
    host: z.string().optional(),
    port: z.number().optional(),
    username: z.string().optional(),
    password: z.string().optional(),
    name: z.string().optional(),
    country: z.string().optional(),
    notes: z.string().optional(),
  },
  async (args) => text(await api("/proxies", { method: "POST", body: args })),
);

server.tool(
  "delete_proxy",
  "Delete a stored proxy by id.",
  { id: z.string() },
  async ({ id }) => text(await api(`/proxies/${id}`, { method: "DELETE" })),
);

// ---- extensions ----

server.tool(
  "list_extensions",
  "Extensions in the library, with ids to pass to create_profile / edit_profile.",
  {},
  async () => text(await api("/extensions")),
);

server.tool(
  "add_extension",
  "Add an extension. `url` takes a Web Store page, a bare extension id, or a direct .crx/.zip link — the launcher downloads it. `path` takes a local file or unpacked folder.",
  { url: z.string().optional(), path: z.string().optional() },
  async (args) => text(await api("/extensions", { method: "POST", body: args })),
);

server.tool(
  "delete_extension",
  "Remove an extension from the library. Profiles that named it stop loading it on their next start.",
  { id: z.string() },
  async ({ id }) => text(await api(`/extensions/${id}`, { method: "DELETE" })),
);

// ---- bookmarks ----

server.tool(
  "list_bookmarks",
  "Folder-scoped bookmarks pushed into profiles.",
  {},
  async () => text(await api("/bookmarks")),
);

server.tool(
  "save_bookmark",
  "Add or update a bookmark. Bound to a folder it reaches every profile in it; folder '' means every profile. Applied on each profile's next launch.",
  {
    id: z.string().optional(),
    url: z.string(),
    title: z.string().optional(),
    folder: z.string().optional(),
  },
  async (args) => text(await api("/bookmarks", { method: "POST", body: args })),
);

server.tool(
  "delete_bookmark",
  "Delete a bookmark; it leaves its profiles on their next launch.",
  { id: z.string() },
  async ({ id }) => text(await api(`/bookmarks/${id}`, { method: "DELETE" })),
);

// ---- trash ----

server.tool(
  "list_trash",
  "Deleted profiles still restorable, with the day each one expires.",
  {},
  async () => text(await api("/trash")),
);

server.tool(
  "restore_profile",
  "Bring a deleted profile back under its own id, with its cookies and logins.",
  { id: z.string() },
  async ({ id }) => text(await api(`/trash/${id}/restore`, { method: "POST" })),
);

server.tool(
  "purge_profile",
  "Delete a trashed profile for good. There is nothing after this.",
  { id: z.string() },
  async ({ id }) => text(await api(`/trash/${id}`, { method: "DELETE" })),
);

server.tool(
  "export_cookies",
  "Export a profile's cookies (decrypted).",
  { id: z.string() },
  async ({ id }) => text(await api(`/profiles/${id}/cookies`)),
);

server.tool(
  "import_cookies",
  "Set a profile's account cookies (bound snapshot). Hot-applies to a running window through CDP; mirrors into the Chromium DB when stopped.",
  { id: z.string(), cookies: z.array(z.any()) },
  async ({ id, cookies }) =>
    text(await api(`/profiles/${id}/cookies`, { method: "POST", body: { cookies } })),
);

// ============ engine-level interception & injection (external agents) ============
// These bridge the built-in agent capabilities to any MCP client:
//   - Network rules (fetch_intercept) rewrite requests/responses at the CDP
//     Fetch protocol level. They live in backend memory and are re-applied on
//     profile launch, so the profile does NOT need to be running to set them.
//   - Init scripts (cdp_min::inject_init_script) run via
//     Page.addScriptToEvaluateOnNewDocument — engine-level injection. They DO
//     require a running profile with CDP.

server.tool(
  "set_network_rule",
  "Upsert one protocol-level network interception rule for a profile. Body: { id, url (glob, * wildcard), method?, block?, request?{url,method,headers,post_data}, response?{status,headers,content_type,body,mock,mock_status}, fault?{delay_ms,error_rate,error_reason} }. `fault` injects latency and/or failures (error_rate is 0-100 percent of matched requests, error_reason is a CDP error such as Failed / TimedOut / ConnectionReset / Aborted). Rules persist to disk and are re-applied when the profile launches, so the profile may be stopped.",
  { profile_id: z.string(), rule: z.record(z.string(), z.any()) },
  async ({ profile_id, rule }) => text(await api(`/profiles/${profile_id}/net-rules`, { method: "PUT", body: rule })),
);

server.tool(
  "list_network_rules",
  "List active network interception rules for a profile.",
  { profile_id: z.string() },
  async ({ profile_id }) => text(await api(`/profiles/${profile_id}/net-rules`)),
);

server.tool(
  "remove_network_rule",
  "Remove one network interception rule by rule id and refresh the worker.",
  { profile_id: z.string(), rule_id: z.string() },
  async ({ profile_id, rule_id }) =>
    text(await api(`/profiles/${profile_id}/net-rules/${encodeURIComponent(rule_id)}`, { method: "DELETE" })),
);

server.tool(
  "clear_network_rules",
  "Remove every network interception rule for a profile and stop its worker.",
  { profile_id: z.string() },
  async ({ profile_id }) => text(await api(`/profiles/${profile_id}/net-rules`, { method: "DELETE" })),
);

server.tool(
  "unblock_openai_signal_rules",
  "Remove every interception rule that blocks OpenAI's risk signals (Statsig event reporting / AB experiment assignment / telemetry / sentinel) across all profiles. Those rules save a few KB of traffic but leave the server with a blank behavioural profile for the account, which is a strong bot signal and commonly gets a registration blocked at the email step. Run this before a registration attempt that is being rejected.",
  {},
  async () => text(await api(`/net-rules/unblock-signals`, { method: "POST" })),
);

server.tool(
  "set_public_cache_scope",
  "Configure the shared public-asset cache. `scope: \"profile\"` reuses cached assets only inside one profile (cross-account reuse of ChatGPT bundles is a clustering signal); `scope: \"global\"` shares them across every profile. `enabled: false` turns the public cache off entirely, which also stops the CDP interception of those assets so they load concurrently again like a real browser.",
  { scope: z.enum(["global", "profile"]).optional(), enabled: z.boolean().optional() },
  async ({ scope, enabled }) => {
    if (scope) {
      await api(`/cache-whitelist/scope`, { method: "PUT", body: { scope } });
    }
    if (typeof enabled === "boolean") {
      await api(`/cache-whitelist/enabled`, { method: "PUT", body: { enabled } });
    }
    return text(await api(`/cache-whitelist`));
  },
);

server.tool(
  "list_network_rule_sets",
  "List saved network rule sets (named bundles of interception rules that can be applied to any profile). Rule sets are persisted, so a fault-injection or mocking setup can be reused across environments and runs.",
  {},
  async () => text(await api(`/net-rule-sets`)),
);

server.tool(
  "save_network_rule_set",
  "Save (or replace) a named network rule set from an explicit list of rules. Each rule has the same shape as set_network_rule (id, url, method?, block?, request?, response?, fault?).",
  { name: z.string(), rules: z.array(z.record(z.string(), z.any())).min(1) },
  async ({ name, rules }) => text(await api(`/net-rule-sets`, { method: "POST", body: { name, rules } })),
);

server.tool(
  "apply_network_rule_set",
  "Copy a saved rule set onto a profile, REPLACING its current rules. Use this to switch a profile into a prepared test scenario (e.g. all third-party APIs failing) and back out of it later.",
  { profile_id: z.string(), name: z.string() },
  async ({ profile_id, name }) =>
    text(await api(`/profiles/${profile_id}/net-rules/apply-set`, { method: "POST", body: { name } })),
);

server.tool(
  "delete_network_rule_set",
  "Delete a saved network rule set by name. Profiles that already adopted it keep their copy.",
  { name: z.string() },
  async ({ name }) => text(await api(`/net-rule-sets/${encodeURIComponent(name)}`, { method: "DELETE" })),
);

server.tool(
  "set_network_throttle",
  "Inject slow/degraded network conditions into a running profile (CDP Network.emulateNetworkConditions): latency_ms, download_bps, upload_bps (bytes/sec, omit for unlimited), offline (true cuts the network). Useful for testing loading states, retries and timeouts. Call with {} or null-free body to clear. Applied to every tab the profile opens.",
  { profile_id: z.string(), throttle: z.record(z.string(), z.any()) },
  async ({ profile_id, throttle }) =>
    text(await api(`/profiles/${profile_id}/throttle`, { method: "PUT", body: throttle })),
);

server.tool(
  "get_network_throttle",
  "Current network shaping (latency / bandwidth / offline) for a profile, or null when it is on the real network.",
  { profile_id: z.string() },
  async ({ profile_id }) => text(await api(`/profiles/${profile_id}/throttle`)),
);

server.tool(
  "set_save_data_mode",
  "Turn on/off a profile's data-saver (save-data) mode and persist it. mode: \"off\" (load everything) | \"images\" (block Image/Imageset) | \"images_video\" (+ Media) | \"images_video_font\" (+ Font). Scripts/styles/XHR/Fetch/Document/WebSocket are never blocked. NOTE: blocking images also blocks graphic-captcha / slider-background images, so switch back to \"off\" first on captcha pages.",
  { profile_id: z.string(), mode: z.string() },
  async ({ profile_id, mode }) => text(await api(`/profiles/${profile_id}/save-data`, { method: "PUT", body: { mode } })),
);

server.tool(
  "get_save_data_mode",
  "Current data-saver (save-data) mode for a profile and which CDP resource types are blocked.",
  { profile_id: z.string() },
  async ({ profile_id }) => text(await api(`/profiles/${profile_id}/save-data`)),
);

server.tool(
  "inject_init_script",
  "Engine-level JavaScript injection (Page.addScriptToEvaluateOnNewDocument): runs now on the current page and on every future document until removed or the profile session ends. Requires a RUNNING profile with CDP.",
  { profile_id: z.string(), source: z.string() },
  async ({ profile_id, source }) =>
    text(await api(`/profiles/${profile_id}/init-scripts`, { method: "POST", body: { source } })),
);

server.tool(
  "list_init_scripts",
  "List registered init scripts for a profile (index + preview).",
  { profile_id: z.string() },
  async ({ profile_id }) => text(await api(`/profiles/${profile_id}/init-scripts`)),
);

server.tool(
  "remove_init_script",
  "Stop injecting the init script at the given index (see list_init_scripts).",
  { profile_id: z.string(), index: z.number().int().min(0) },
  async ({ profile_id, index }) =>
    text(await api(`/profiles/${profile_id}/init-scripts/${index}`, { method: "DELETE" })),
);

// ---------- packet capture (抓包面板) ----------
// Read-only CDP Network-domain capture runs in the launcher process; these
// tools just read/configure it through the local REST API. Capture is enabled
// by default (in-memory only) and does not pause or rewrite traffic, so it
// coexists with network-rule interception.

server.tool(
  "list_packets",
  "List captured HTTP requests for a profile, newest first. Optional filters: limit (max rows), url (substring), status (HTTP code), method (GET/POST/...), type (resource type e.g. Document/XHR/Fetch/Image). Each row includes id, timestamp, method, url, status, type, mime, body size and whether a body was captured, plus target_id/target_title identifying which window or tab the request came from; use get_packet for full headers+body.",
  {
    profile_id: z.string(),
    limit: z.number().int().min(1).max(1000).optional(),
    url: z.string().optional(),
    status: z.string().optional(),
    method: z.string().optional(),
    type: z.string().optional(),
  },
  async ({ profile_id, limit, url, status, method, type }) => {
    const q = new URLSearchParams();
    if (limit !== undefined) q.set("limit", String(limit));
    if (url) q.set("url", url);
    if (status) q.set("status", status);
    if (method) q.set("method", method);
    if (type) q.set("type", type);
    const qs = q.toString();
    return text(await api(`/profiles/${profile_id}/packets${qs ? `?${qs}` : ""}`));
  },
);

server.tool(
  "get_packet",
  "Return one full captured request/response record for a profile, including request headers, response headers, posted data and the response body (text or base64). packet_id comes from list_packets.",
  { profile_id: z.string(), packet_id: z.string() },
  async ({ profile_id, packet_id }) =>
    text(await api(`/profiles/${profile_id}/packets/${encodeURIComponent(packet_id)}`)),
);

server.tool(
  "decode_packet",
  "Locally decode one captured response body into structured form, no AI and no network involved: SSE event stream, JSON shape (keys/depth/type counts + pretty-printed), MessagePack value, gRPC length-prefixed frames, or base64-to-text fallback. Use it before analyze_packets when you just need the body in a readable structured shape. packet_id comes from list_packets.",
  { profile_id: z.string(), packet_id: z.string() },
  async ({ profile_id, packet_id }) =>
    text(await api(`/profiles/${profile_id}/packets/${encodeURIComponent(packet_id)}/decoded`)),
);

server.tool(
  "clear_packets",
  "Empty the in-memory captured-packet buffer for a profile and delete its on-disk JSONL log (if persistence was enabled).",
  { profile_id: z.string() },
  async ({ profile_id }) => text(await api(`/profiles/${profile_id}/packets`, { method: "DELETE" })),
);

server.tool(
  "export_packets_har",
  "Export the profile's captured packets as a standard HAR 1.2 document (JSON log object with entries). Sensitive headers are already masked when the profile's redact_sensitive config is enabled. Returns the full HAR.",
  { profile_id: z.string() },
  async ({ profile_id }) => text(await api(`/profiles/${profile_id}/packets/export.har`)),
);

server.tool(
  "export_packets",
  "Write captured packets to a file on the machine, in one of four formats: har (universal exchange), jsonl (one full record per line — reloadable via load_persisted_packets), csv (method/status/host/URL/size/duration rows), or urls (plain URL list). scope selects what goes in: \"all\" (whole buffer), \"filtered\" (only rows matching the PacketQuery you pass — evaluated over the full buffer, not just the loaded page), or \"selected\" (the explicit ids you list). Written streaming on the Rust side, so a huge buffer will not blow up memory. Redaction and body inclusion are per-call; HAR is always redacted because it is a sharing format. Returns the path, row count and byte size. Use export_packets_har instead when you just want the HAR back inline.",
  {
    profile_id: z.string(),
    path: z.string().describe("absolute destination file path, e.g. E:\\\\forxybrowser\\\\temp\\\\run.jsonl"),
    format: z.enum(["har", "jsonl", "csv", "urls"]),
    scope: z.enum(["all", "filtered", "selected"]).default("all"),
    query: z
      .record(z.string(), z.any())
      .optional()
      .describe('PacketQuery for scope="filtered" (same fields the list endpoint takes, e.g. {text, method, status, domain, min_size})'),
    ids: z.array(z.string()).optional().describe('packet ids for scope="selected"'),
    bodies: z.boolean().optional().describe("include request/response bodies (default true)"),
    redact: z.boolean().optional().describe("mask credentials (default true; HAR ignores this and always redacts)"),
    dedupe: z.boolean().optional().describe("urls format only: collapse repeated URLs (default false)"),
  },
  async ({ profile_id, path, format, scope, query, ids, bodies, redact, dedupe }) =>
    text(
      await api(`/profiles/${profile_id}/packets/export`, {
        method: "POST",
        body: { path, format, scope, query, ids, bodies, redact, dedupe },
      }),
    ),
);

server.tool(
  "set_packet_capture",
  "Configure the profile's read-only packet capture. Accepts a partial object: { enabled, body_capture, max_body_bytes, persist, filter_urls, capture_types, skip_data, redact_sensitive, buffer_size }. enabled=false stops the worker; body_capture=false skips response-body fetching; persist=true appends each finished request to <data_root>/packets/<profile_id>.jsonl; filter_urls are globs (empty = capture all); redact_sensitive=true (default) masks Cookie/Authorization/Set-Cookie/token header values to first4****last4. Returns the fresh capture status.",
  { profile_id: z.string(), config: z.record(z.string(), z.any()) },
  async ({ profile_id, config }) =>
    text(await api(`/profiles/${profile_id}/packets/capture`, { method: "POST", body: config })),
);

server.tool(
  "packet_capture_status",
  "Return the packet-capture status for a profile: whether the worker is alive, enabled/body/persist flags, buffer size / remaining slots, the count of captured packets, and a stats segment with observability counters: how many records/frames ever entered the buffers vs got evicted (store/frames inserted+evicted), how many live-stream events were dropped for slow websocket consumers (bus_dropped), how many JSONL writes failed (sink_errors), and the CDP connection stats snapshot.",
  { profile_id: z.string() },
  async ({ profile_id }) => text(await api(`/profiles/${profile_id}/packets/status`)),
);

server.tool(
  "aggregate_packets",
  "Aggregate ALL captured packets of a profile into buckets, computed on the backend over the full buffer (unlike the UI group tree which only covers loaded pages). by=host groups by hostname, by=method by HTTP verb, by=type by CDP resource type, by=status by status class (2xx/3xx/4xx/5xx/error). Each bucket carries count, errors, bytes, total/avg/max duration. Use it for quick 'where does the traffic go / what is slow' answers.",
  {
    profile_id: z.string(),
    by: z.enum(["host", "method", "type", "status"]).default("host"),
  },
  async ({ profile_id, by }) =>
    text(await api(`/profiles/${profile_id}/packets/aggregate?by=${encodeURIComponent(by)}`)),
);

server.tool(
  "analyze_packets",
  "Ask the AI gateway to reverse-engineer one or more captured requests: what the endpoint does, the role of every parameter (constant / environment / timing / server-issued / computed), how the signature is derived, and where each dynamic value comes from upstream. Data is masked before it leaves the machine (Cookie and token values keep 4 leading + 4 trailing chars, bodies capped at 2 KB). Requires the 'allow packet data to leave the machine' opt-in in the launcher settings, plus a configured AI gateway.",
  {
    profile_id: z.string(),
    packet_ids: z.array(z.string()).min(1),
    question: z.string().optional(),
  },
  async ({ profile_id, packet_ids, question }) =>
    text(
      await api(`/profiles/${profile_id}/packets/analyze`, {
        method: "POST",
        body: { packet_ids, question: question ?? null },
      }),
    ),
);

server.tool(
  "list_ws_frames",
  "List captured WebSocket / SSE frames for a profile, oldest first. Each frame has direction (send/recv/lifecycle), kind (text/binary/ping/pong/sse/open/close/error), payload, byte length and the socket URL it belongs to. Use it to see what a socket actually carries — the request list only shows the HTTP upgrade.",
  {
    profile_id: z.string(),
    limit: z.number().int().positive().optional(),
    ws_id: z.string().optional().describe("only frames of one connection (CDP request id)"),
    direction: z.enum(["send", "recv", "lifecycle"]).optional(),
    url: z.string().optional().describe("URL glob to scope to one socket"),
  },
  async ({ profile_id, limit, ws_id, direction, url }) => {
    const qs = new URLSearchParams();
    if (limit) qs.set("limit", String(limit));
    if (ws_id) qs.set("ws_id", ws_id);
    if (direction) qs.set("direction", direction);
    if (url) qs.set("url", url);
    const q = qs.toString();
    return text(await api(`/profiles/${profile_id}/ws-frames${q ? `?${q}` : ""}`));
  },
);

server.tool(
  "clear_ws_frames",
  "Drop all captured WebSocket / SSE frames for a profile (the request list is untouched).",
  { profile_id: z.string() },
  async ({ profile_id }) => text(await api(`/profiles/${profile_id}/ws-frames`, { method: "DELETE" })),
);

// ---------- interactive breakpoints (断点) ----------
// A breakpoint parks matching requests at the Fetch pause until a verdict is
// issued — the human-in-the-loop counterpart to rules. The browser waits, so
// resolve holds promptly.
//
// Each profile owns an ORDERED LIST of rules (first match wins). A rule is:
//   { id, name, enabled, url, method, resource_types, status, stage, hits_limit }
// `url` is a glob where empty / "*" = everything; `resource_types` is a CDP
// resourceType allow-list ("XHR" / "Fetch" / "Document"…); `status` only means
// something for stage="response"; `hits_limit` auto-disables the rule once it
// has parked that many requests (0 = unlimited).
//
// `stage` decides what you may edit on release:
//   "request"  — before it goes out: url / method / headers / post_data
//   "response" — after it comes back: status code + response headers ONLY.
// Chromium 152 dropped the body override from Fetch.continueResponse, so a body
// rewrite is impossible here — that is what fulfill_breakpoint is for, and it
// skips the real server entirely.

const BREAKPOINT_RULE_SCHEMA = z.object({
  id: z.string().describe("stable id; the upsert key"),
  name: z.string().optional(),
  enabled: z.boolean().optional().describe("default true"),
  url: z.string().optional().describe('URL glob; empty or "*" = every request'),
  method: z.string().optional().describe("single verb, case-insensitive; empty = any"),
  resource_types: z.array(z.string()).optional().describe("CDP resourceType allow-list; empty = any"),
  status: z.string().optional().describe('response-stage status condition: ">=400" / "4xx" / "404" / "error"'),
  stage: z.enum(["request", "response"]).optional().describe("default request"),
  hits_limit: z.number().int().nonnegative().optional().describe("auto-disable after N hits; 0 = unlimited"),
});

server.tool(
  "get_breakpoints",
  "Read a profile's breakpoint state: the ordered rule table (each with its id, glob, stage and hit count) plus the requests currently parked. Rules are evaluated in list order and the first match wins. Pair with list_breakpoint_holds when you only care about what is hanging right now.",
  { profile_id: z.string() },
  async ({ profile_id }) => text(await api(`/profiles/${profile_id}/breakpoint`)),
);

server.tool(
  "set_breakpoint_rules",
  "Replace a profile's WHOLE breakpoint rule table (pass [] to clear every rule). Rules are matched in array order — first match wins — so put narrow rules before broad ones. Disabling or deleting a rule never releases requests it already parked: those stay held until you resolve them (dropping them would hang the page forever). Use upsert_breakpoint_rule to touch a single rule instead.",
  { profile_id: z.string(), rules: z.array(BREAKPOINT_RULE_SCHEMA).describe("full replacement list, in priority order") },
  async ({ profile_id, rules }) =>
    text(await api(`/profiles/${profile_id}/breakpoint`, { method: "PUT", body: rules })),
);

server.tool(
  "upsert_breakpoint_rule",
  "Add or replace ONE breakpoint rule by its id, leaving the other rules untouched. Use this for incremental edits; use set_breakpoint_rules when you want to redefine the whole table. Appended at the end of the priority list when the id is new.",
  { profile_id: z.string(), rule: BREAKPOINT_RULE_SCHEMA },
  async ({ profile_id, rule }) =>
    text(await api(`/profiles/${profile_id}/breakpoint/rules`, { method: "POST", body: { rule } })),
);

server.tool(
  "delete_breakpoint_rule",
  "Delete one breakpoint rule by id. Requests it already parked stay parked — resolve them separately, otherwise their pages keep waiting.",
  { profile_id: z.string(), rule_id: z.string() },
  async ({ profile_id, rule_id }) =>
    text(await api(`/profiles/${profile_id}/breakpoint/rules/${encodeURIComponent(rule_id)}`, { method: "DELETE" })),
);

server.tool(
  "reset_breakpoint_hits",
  "Zero the hit counter of one breakpoint rule (or of every rule when rule_id is omitted). A rule that had auto-disabled itself by reaching hits_limit becomes active again.",
  { profile_id: z.string(), rule_id: z.string().optional().describe("omit to reset every rule") },
  async ({ profile_id, rule_id }) =>
    text(await api(`/profiles/${profile_id}/breakpoint/reset-hits`, { method: "POST", body: { rule_id } })),
);

server.tool(
  "test_breakpoint",
  "Dry-run the breakpoint match for a URL without touching any live traffic: answers whether a request with this URL / method / resource type would be parked, and which rule id + stage would catch it. Use it to sanity-check a glob before enabling a rule that could hang a page.",
  {
    profile_id: z.string(),
    url: z.string(),
    method: z.string().optional(),
    resource_type: z.string().optional().describe('CDP resourceType, e.g. "XHR"'),
    status: z.number().int().optional().describe("status to test response-stage rules against"),
  },
  async ({ profile_id, url, method, resource_type, status }) =>
    text(
      await api(`/profiles/${profile_id}/breakpoint/test`, {
        method: "POST",
        body: { url, method, resource_type, status },
      }),
    ),
);

server.tool(
  "list_breakpoint_holds",
  "List the requests currently parked by breakpoints, oldest first: hold key, method, URL, request headers, body, when it was held, and which rule (rule_id / rule_name) plus stage caught it — so you know whether to release it on the request or the response side. Keys feed resolve_breakpoint and fulfill_breakpoint.",
  { profile_id: z.string() },
  async ({ profile_id }) => text(await api(`/profiles/${profile_id}/breakpoint/holds`)),
);

server.tool(
  "resolve_breakpoint",
  "Release or kill one parked request. action \"continue\" lets it proceed, optionally with edited url / method / headers / post_data — use it for REQUEST-stage holds. action \"continue-response\" releases a RESPONSE-stage hold, optionally rewriting the status code and/or response headers (the body cannot be changed on this path; see fulfill_breakpoint). action \"fail\" kills it with a CDP error reason. action \"continue-all\" releases everything unchanged. Hold keys come from list_breakpoint_holds. Always resolve holds — a parked request hangs its page until you do.",
  {
    profile_id: z.string(),
    key: z.string().optional(),
    action: z.enum(["continue", "continue-response", "fail", "continue-all"]),
    url: z.string().optional(),
    method: z.string().optional(),
    headers: z.record(z.string(), z.string()).optional(),
    post_data: z.string().optional(),
    status: z.number().int().optional().describe("continue-response: replacement status code"),
    reason: z.string().optional(),
  },
  async ({ profile_id, key, action, url, method, headers, post_data, status, reason }) => {
    if (action === "continue-all") {
      return text(await api(`/profiles/${profile_id}/breakpoint/holds/continue-all`, { method: "POST" }));
    }
    if (!key) throw new Error("resolve_breakpoint needs the hold `key` (unless action is continue-all)");
    const body =
      action === "continue"
        ? { url, method, headers, post_data }
        : action === "continue-response"
          ? { status, headers }
          : { reason };
    return text(
      await api(`/profiles/${profile_id}/breakpoint/holds/${encodeURIComponent(key)}/${action}`, {
        method: "POST",
        body,
      }),
    );
  },
);

server.tool(
  "fulfill_breakpoint",
  "Answer a RESPONSE-stage hold with a fully fabricated response instead of the real one — the status, headers, body and MIME type you pass are what the page receives. The request was already sent, but the real response is thrown away, so the page sees your body rather than the server's. This is the ONLY way to change a response body on a hold (Chromium 152 removed body overrides from Fetch.continueResponse). Hold keys come from list_breakpoint_holds.",
  {
    profile_id: z.string(),
    key: z.string(),
    body: z.string().describe("full response body to hand the page"),
    status: z.number().int().optional().describe("default 200"),
    headers: z.record(z.string(), z.string()).optional(),
    mime: z.string().optional().describe('e.g. "application/json"'),
  },
  async ({ profile_id, key, body, status, headers, mime }) =>
    text(
      await api(`/profiles/${profile_id}/breakpoint/holds/${encodeURIComponent(key)}/fulfill`, {
        method: "POST",
        body: { status: status ?? 200, headers, body, mime },
      }),
    ),
);

// ---------- HAR import & session archives ----------

server.tool(
  "import_har",
  "Import a HAR document into a profile's capture buffer so its requests can be searched, analyzed and diffed like live captures. Rows are marked type \"Imported\". Useful to bring in traffic captured by another tool for AI analysis or baseline building.",
  { profile_id: z.string(), har: z.record(z.string(), z.any()).describe("full HAR JSON with log.entries") },
  async ({ profile_id, har }) =>
    text(await api(`/profiles/${profile_id}/packets/import-har`, { method: "POST", body: har })),
);

server.tool(
  "load_persisted_packets",
  "Load the tail of a profile's persisted JSONL capture back into the in-memory buffer, so traffic captured in an EARLIER session becomes searchable / analyzable / diffable without re-running anything (same store and indexes as live capture). This is what to use for \"昨天那次注册抓的包\" — the profile does not need to be running. Note: loading is FIFO, so if the buffer is already full the oldest in-memory rows get evicted (the response reports how many).",
  {
    profile_id: z.string(),
    limit: z.number().int().positive().optional().describe("rows to pull from the tail (default 2000, max 50000)"),
  },
  async ({ profile_id, limit }) =>
    text(
      await api(`/profiles/${profile_id}/packets/load-persisted`, {
        method: "POST",
        body: { limit: limit ?? null },
      }),
    ),
);

server.tool(
  "save_packet_archive",
  "Snapshot a profile's current capture (requests + socket frames) into a named, encrypted archive. Load it back later with load_packet_archive to restore the exact session view.",
  { profile_id: z.string(), name: z.string() },
  async ({ profile_id, name }) =>
    text(await api(`/profiles/${profile_id}/packet-archives`, { method: "POST", body: { name } })),
);

server.tool(
  "list_packet_archives",
  "List saved capture archives (name, size, last modified).",
  {},
  async () => text(await api(`/packet-archives`)),
);

server.tool(
  "load_packet_archive",
  "Load a saved archive into a profile's buffer, REPLACING its current capture view. The profile does not need to be running.",
  { profile_id: z.string(), name: z.string() },
  async ({ profile_id, name }) =>
    text(await api(`/profiles/${profile_id}/packet-archives/${encodeURIComponent(name)}/load`, { method: "POST" })),
);

// ---------- capture comparison (两次抓包运行对比) ----------
// The HAR baseline diff compares *contracts* (which endpoints exist, what
// fields they carry). This compares *runtime behaviour* between two saved
// captures: which endpoints appeared/disappeared, status changes, latency
// regressions, response-body growth. Use it to answer "is this run the same
// as last run, and is it slower?".

server.tool(
  "packet_archive_snapshot",
  "Summarise one saved capture archive into a comparable form (per-endpoint status, latency, body size). Use it to inspect an archive before comparing.",
  { name: z.string() },
  async ({ name }) => text(await api(`/packet-archives/${encodeURIComponent(name)}/snapshot`)),
);

server.tool(
  "compare_packet_archives",
  "Compare two saved capture archives request by request. Reports added/removed endpoints, status code changes, latency regressions (>1.5x AND >100ms) and response-body growth (>1.5x AND >1KB). 'baseline' is the earlier run, 'current' is the newer one. Complements create_har_baseline/diff_har_baseline, which compares interface contracts rather than runtime behaviour.",
  { baseline: z.string(), current: z.string() },
  async ({ baseline, current }) =>
    text(
      await api(
        `/packet-compares?baseline=${encodeURIComponent(baseline)}&current=${encodeURIComponent(current)}`,
      ),
    ),
);

server.tool(
  "scan_packet_findings",
  "Scan a profile's current capture buffer for anomalies WITHOUT building a test case: 5xx responses, failed requests, unseen domains, latency regressions and request spikes. Read-only. Pass 'baseline' (an archive name) to also get relative signals (new domains / slower endpoints / spikes); without it only absolute signals are reported. Findings never decide pass/fail — assertions do.",
  {
    profile_id: z.string(),
    limit: z.number().int().positive().max(20000).optional(),
    baseline: z.string().optional(),
  },
  async ({ profile_id, limit, baseline }) => {
    const qs = new URLSearchParams();
    if (limit) qs.set("limit", String(limit));
    if (baseline) qs.set("baseline", baseline);
    const q = qs.toString();
    return text(
      await api(`/profiles/${profile_id}/packet-findings${q ? `?${q}` : ""}`),
    );
  },
);

server.tool(
  "export_test_report",
  "Render a test case's last run (and, if provided, a matrix result) as a self-contained HTML report, save it under the data root's reports/ directory, and return the file path. Attach it to tickets or CI artifacts as-is.",
  { case_id: z.string() },
  async ({ case_id }) => text(await api(`/test-cases/${encodeURIComponent(case_id)}/report`)),
);

// ---------- HAR baselines (接口契约回归) ----------
// A baseline is a fingerprint of the endpoints a flow calls (paths, query/body
// parameter names, response JSON key sets, status codes, latency). Build one
// after a known-good run, re-run the flow later, then diff to see what the
// interface did — no backend schema needed.

server.tool(
  "create_har_baseline",
  "Snapshot a profile's CURRENT capture buffer as a named HAR baseline. Let the profile run the flow you want to lock down first, then call this. Values are already masked by the capture layer, so the baseline stores structure, not secrets.",
  { profile_id: z.string(), name: z.string() },
  async ({ profile_id, name }) =>
    text(await api(`/profiles/${profile_id}/har-baselines`, { method: "POST", body: { name } })),
);

server.tool(
  "list_har_baselines",
  "List saved HAR baselines for a profile (name, created_at, endpoint count, sample count).",
  { profile_id: z.string() },
  async ({ profile_id }) => text(await api(`/profiles/${profile_id}/har-baselines`)),
);

server.tool(
  "diff_har_baseline",
  "Compare a profile's current capture against a saved baseline and report what changed: endpoints that appeared or disappeared, status code changes, request/response field additions and removals, and latency regressions. Returns ok=true when nothing structural changed, so it can gate a release.",
  { profile_id: z.string(), name: z.string() },
  async ({ profile_id, name }) =>
    text(await api(`/profiles/${profile_id}/har-baselines/${encodeURIComponent(name)}/diff`)),
);

server.tool(
  "delete_har_baseline",
  "Delete a saved HAR baseline.",
  { profile_id: z.string(), name: z.string() },
  async ({ profile_id, name }) =>
    text(await api(`/profiles/${profile_id}/har-baselines/${encodeURIComponent(name)}`, { method: "DELETE" })),
);

// ---------- test cases (用例与断言) ----------
// A test case = optional rule set + optional network shaping + an observation
// window + assertions over what was actually captured. Running one sets the
// environment up, waits, asserts, then restores everything.

server.tool(
  "list_test_cases",
  "List saved test cases with their last run outcome (passed, failed assertion count, when). Use it to see which scenarios currently pass.",
  {},
  async () => text(await api(`/test-cases`)),
);

server.tool(
  "save_test_case",
  "Create or update a test case. Body: { id? (omit to create), name, description?, rule_set? (name of a saved network rule set), throttle? {latency_ms,download_bps,upload_bps,offline}, window_ms? (1000-600000, default 10000), script_id? (automation script that drives the flow), clear_before? (default true), archive_on_failure? (default true: on failure the captured traffic is archived under a name carried in the run result and the HTML report), assertions: [{kind, url?, method?, second_url?, value?, label?}] }. Assertion kinds: status_is, no_server_errors, no_request_failures, url_present, url_absent, body_contains, max_duration_ms, min_requests, max_requests, count_equals (exact count — catches duplicate submits), order_before (url must appear before second_url), json_path (value = {path: \"$.data.token\", op: \"exists\"|\"eq\"|\"neq\"|\"contains\"|\"type\", expect?}).",
  { input: z.record(z.string(), z.any()) },
  async ({ input }) => text(await api(`/test-cases`, { method: "POST", body: input })),
);

server.tool(
  "delete_test_case",
  "Delete a saved test case by id.",
  { id: z.string() },
  async ({ id }) => text(await api(`/test-cases/${encodeURIComponent(id)}`, { method: "DELETE" })),
);

server.tool(
  "run_test_case",
  "Run a test case against a profile: applies its rule set and network shaping, opens the observation window (or runs its script), evaluates every assertion against what was captured, then restores the environment. BLOCKS for window_ms, so allow a generous timeout. Returns per-assertion pass/fail with details, plus automatic findings (5xx, failed requests, new domains, latency regressions) — findings do NOT affect pass/fail.",
  { profile_id: z.string(), case_id: z.string() },
  async ({ profile_id, case_id }) =>
    text(await api(`/profiles/${profile_id}/test-cases/${encodeURIComponent(case_id)}/run`, { method: "POST" })),
);

server.tool(
  "run_test_case_vars",
  "Run a test case once per variable combination. Assertions may reference variables as {{name}}; each combination substitutes its values before the assertions are evaluated. Orthogonal to the environment matrix (which changes WHERE the case runs). BLOCKS for window_ms per combination.",
  {
    profile_id: z.string(),
    case_id: z.string(),
    var_sets: z.array(z.record(z.string(), z.string())).optional(),
    timeout_ms: z.number().optional(),
  },
  async ({ profile_id, case_id, var_sets, timeout_ms }) =>
    text(
      await api(`/profiles/${profile_id}/test-cases/${encodeURIComponent(case_id)}/run-vars`, {
        method: "POST",
        body: { var_sets: var_sets ?? null, timeout_ms: timeout_ms ?? null },
      }),
    ),
);

server.tool(
  "list_packet_views",
  "List saved capture views: reusable sets of search filters (status/domain/method/mime/size/slow-full-text) that can be applied to the capture console.",
  {},
  async () => text(await api("/packet-views")),
);

server.tool(
  "save_packet_view",
  "Save a capture view (a reusable set of search filters) under a name. Saving with an existing name replaces it.",
  { name: z.string(), query: z.record(z.string(), z.unknown()) },
  async ({ name, query }) =>
    text(await api("/packet-views", { method: "POST", body: { name, query } })),
);

server.tool(
  "delete_packet_view",
  "Delete a saved capture view by id.",
  { id: z.string() },
  async ({ id }) => text(await api(`/packet-views/${encodeURIComponent(id)}`, { method: "DELETE" })),
);

// ---------- protocol replay (协议重放) ----------
// Saved replay templates live in the launcher store. replay_run fires the
// request through the profile's OWN page session, so the fingerprint, proxy,
// header order and cookie jar are exactly the environment's real ones
// (指纹/代理/登录态三件套). The profile must be running with CDP.

server.tool(
  "list_replays",
  "List saved protocol-replay templates, newest first: id, name, method, url, created/updated, run_count and last run result.",
  {},
  async () => text(await api("/replays")),
);

server.tool(
  "get_replay",
  "Return one saved replay template by id: full headers, body, vars, params_js (签名/时间戳 JS), captcha_js (打码平台), assertions and retry settings.",
  { id: z.string() },
  async ({ id }) => text(await api(`/replays/${encodeURIComponent(id)}`)),
);

server.tool(
  "create_replay",
  "Create or update a replay template. body accepts: { id (omit to create), name, description, method, url, headers{}, body, vars{}, params_js (JS computing sign/timestamp/加密参数 computed in the page), captcha_js (打码平台 JS), expect_status[], expect_contains, retry, retry_delay_ms, timeout_ms }. Pass id to update an existing template. Returns the saved template.",
  { body: z.record(z.string(), z.any()) },
  async ({ body }) => text(await api("/replays", { method: "POST", body })),
);

server.tool(
  "delete_replay",
  "Delete a saved replay template by id.",
  { id: z.string() },
  async ({ id }) => text(await api(`/replays/${encodeURIComponent(id)}`, { method: "DELETE" })),
);

server.tool(
  "replay_run",
  "Replay a saved template (template_id) or fire an inline request (method+url) inside the profile's OWN page session — the request carries the profile's real fingerprint, proxy, header order and cookie jar (三件套). Requires the profile running with CDP. overrides/template_id are optional in inline mode. Returns { ok, status, headers, body, auth_required, time_ms, attempt }; ok=false means an assertion failed.",
  {
    profile_id: z.string(),
    template_id: z.string().optional(),
    method: z.string().optional(),
    url: z.string().optional(),
    headers: z.record(z.string(), z.string()).optional(),
    body: z.string().optional(),
    vars: z.record(z.string(), z.any()).optional(),
    timeout_ms: z.number().optional(),
  },
  async ({ profile_id, template_id, method, url, headers, body, vars, timeout_ms }) => {
    if (template_id) {
      return text(await api(`/replays/${encodeURIComponent(template_id)}/run`, {
        method: "POST",
        body: { profile_id, overrides: { headers, body, vars, timeout_ms } },
      }));
    }
    return text(await api("/replays/inline", {
      method: "POST",
      body: { profile_id, method: method ?? "GET", url, headers, body, vars, timeout_ms },
    }));
  },
);

server.tool(
  "replay_batch",
  "Run a saved template once per override item (按变量循环 / 多账号批量). items is an array of { headers{}, body?, vars{}, timeout_ms? }. stop_on_error=false keeps going after a failed item. Returns per-item results.",
  {
    id: z.string(),
    profile_id: z.string(),
    items: z.array(z.record(z.string(), z.any())),
    stop_on_error: z.boolean().optional(),
  },
  async ({ id, profile_id, items, stop_on_error }) =>
    text(await api(`/replays/${encodeURIComponent(id)}/batch`, {
      method: "POST",
      body: { profile_id, items, stop_on_error: !!stop_on_error },
    })),
);

server.tool(
  "replay_export_code",
  "Render a saved replay template as curl or Python requests code (投喂开发者). lang: curl (default) | python.",
  { id: z.string(), lang: z.enum(["curl", "python"]).optional() },
  async ({ id, lang }) =>
    text(await api("/replays/export-code", { method: "POST", body: { id, lang: lang ?? "curl" } })),
);

server.tool(
  "replay_import_from_packet",
  "Turn a captured packet (see list_packets) into a replay template for a profile. Returns the new template with cookies stripped (the browser attaches the profile's own cookie jar on replay).",
  { profile_id: z.string(), packet_id: z.string(), name: z.string().optional() },
  async ({ profile_id, packet_id, name }) =>
    text(await api(`/profiles/${profile_id}/replays/import`, { method: "POST", body: { packet_id, name: name ?? "" } })),
);

// ================= CDP browser tools (patchright) =================

server.tool(
  "browser_navigate",
  "Open a URL in the profile's browser (starts it with CDP if needed). Set headless to launch without a window.",
  { profile_id: z.string(), url: z.string(), headless: z.boolean().optional() },
  async ({ profile_id, url, headless }) => {
    const page = await pageFor(profile_id, { headless: !!headless });
    await page.goto(url, { waitUntil: "domcontentloaded", timeout: 60000 });
    return text({ url: page.url(), title: await page.title() });
  },
);

server.tool(
  "browser_evaluate",
  "Run a JavaScript expression in the active page and return the result.",
  { profile_id: z.string(), expression: z.string() },
  async ({ profile_id, expression }) => {
    const page = await pageFor(profile_id);
    const result = await page.evaluate(expression);
    return text(result === undefined ? "undefined" : result);
  },
);

server.tool(
  "browser_content",
  "Return the active page's full HTML.",
  { profile_id: z.string() },
  async ({ profile_id }) => text(await (await pageFor(profile_id)).content()),
);

server.tool(
  "browser_screenshot",
  "Screenshot the active page (PNG).",
  { profile_id: z.string(), full_page: z.boolean().optional() },
  async ({ profile_id, full_page }) => {
    const page = await pageFor(profile_id);
    const buf = await page.screenshot({ fullPage: !!full_page });
    return { content: [{ type: "image", data: buf.toString("base64"), mimeType: "image/png" }] };
  },
);

server.tool(
  "browser_click",
  "Click the first element matching a CSS selector.",
  { profile_id: z.string(), selector: z.string() },
  async ({ profile_id, selector }) => {
    const page = await pageFor(profile_id);
    await page.click(selector, { timeout: 15000 });
    return text(`clicked ${selector}`);
  },
);

server.tool(
  "browser_fill",
  "Fill an input/textarea matching a CSS selector with text.",
  { profile_id: z.string(), selector: z.string(), text: z.string() },
  async ({ profile_id, selector, text: value }) => {
    const page = await pageFor(profile_id);
    await page.fill(selector, value, { timeout: 15000 });
    return text(`filled ${selector}`);
  },
);

server.tool(
  "browser_current_url",
  "Return the active page's current URL and title.",
  { profile_id: z.string() },
  async ({ profile_id }) => {
    const page = await pageFor(profile_id);
    return text({ url: page.url(), title: await page.title() });
  },
);

// ---- navigation ----

server.tool("browser_back", "Go back in history.", { profile_id: z.string() }, async ({ profile_id }) => {
  const page = await pageFor(profile_id);
  await page.goBack({ waitUntil: "domcontentloaded" }).catch(() => {});
  return text({ url: page.url() });
});

server.tool("browser_forward", "Go forward in history.", { profile_id: z.string() }, async ({ profile_id }) => {
  const page = await pageFor(profile_id);
  await page.goForward({ waitUntil: "domcontentloaded" }).catch(() => {});
  return text({ url: page.url() });
});

server.tool(
  "browser_reload",
  "Reload the active page.",
  { profile_id: z.string() },
  async ({ profile_id }) => {
    const page = await pageFor(profile_id);
    await page.reload({ waitUntil: "domcontentloaded" });
    return text({ url: page.url() });
  },
);

// ---- waiting ----

server.tool(
  "browser_wait_for_selector",
  "Wait until an element matching the selector reaches a state.",
  {
    profile_id: z.string(),
    selector: z.string(),
    state: z.enum(["attached", "detached", "visible", "hidden"]).optional(),
    timeout_ms: z.number().optional(),
  },
  async ({ profile_id, selector, state, timeout_ms }) => {
    const page = await pageFor(profile_id);
    await page.waitForSelector(selector, { state: state ?? "visible", timeout: timeout_ms ?? 30000 });
    return text(`ready: ${selector}`);
  },
);

server.tool(
  "browser_wait_for_load",
  "Wait for a page load state (load | domcontentloaded | networkidle).",
  { profile_id: z.string(), state: z.enum(["load", "domcontentloaded", "networkidle"]).optional() },
  async ({ profile_id, state }) => {
    const page = await pageFor(profile_id);
    await page.waitForLoadState(state ?? "load");
    return text(`load state: ${state ?? "load"}`);
  },
);

server.tool(
  "browser_wait",
  "Wait a fixed number of milliseconds.",
  { profile_id: z.string(), ms: z.number() },
  async ({ profile_id, ms }) => {
    const page = await pageFor(profile_id);
    await page.waitForTimeout(ms);
    return text(`waited ${ms}ms`);
  },
);

// ---- reading ----

server.tool(
  "browser_get_text",
  "Return innerText of the first element matching the selector.",
  { profile_id: z.string(), selector: z.string() },
  async ({ profile_id, selector }) => {
    const page = await pageFor(profile_id);
    return text(await loc(page, selector).innerText({ timeout: TIMEOUT }));
  },
);

server.tool(
  "browser_get_attribute",
  "Return an attribute of the first element matching the selector.",
  { profile_id: z.string(), selector: z.string(), name: z.string() },
  async ({ profile_id, selector, name }) => {
    const page = await pageFor(profile_id);
    const v = await loc(page, selector).getAttribute(name, { timeout: TIMEOUT });
    return text(v ?? "null");
  },
);

server.tool(
  "browser_get_html",
  "Return outerHTML of a selector (or the whole document when omitted).",
  { profile_id: z.string(), selector: z.string().optional() },
  async ({ profile_id, selector }) => {
    const page = await pageFor(profile_id);
    if (!selector) return text(await page.content());
    return text(await loc(page, selector).evaluate((el) => el.outerHTML));
  },
);

server.tool(
  "browser_exists",
  "Whether at least one element matches the selector.",
  { profile_id: z.string(), selector: z.string() },
  async ({ profile_id, selector }) => {
    const page = await pageFor(profile_id);
    return text({ exists: (await page.locator(selector).count()) > 0 });
  },
);

server.tool(
  "browser_count",
  "Count elements matching the selector.",
  { profile_id: z.string(), selector: z.string() },
  async ({ profile_id, selector }) => {
    const page = await pageFor(profile_id);
    return text({ count: await page.locator(selector).count() });
  },
);

server.tool(
  "browser_links",
  "List anchor links on the page as { text, href }.",
  { profile_id: z.string() },
  async ({ profile_id }) => {
    const page = await pageFor(profile_id);
    return text(
      await page.evaluate(() =>
        Array.from(document.querySelectorAll("a[href]"))
          .map((a) => ({ text: a.innerText.trim().slice(0, 120), href: a.href }))
          .filter((l) => l.href),
      ),
    );
  },
);

// ---- interaction ----

server.tool(
  "browser_type",
  "Type text into an element key-by-key (good for inputs that watch keystrokes).",
  { profile_id: z.string(), selector: z.string(), text: z.string(), delay_ms: z.number().optional() },
  async ({ profile_id, selector, text: value, delay_ms }) => {
    const page = await pageFor(profile_id);
    await loc(page, selector).pressSequentially(value, { delay: delay_ms ?? 20, timeout: TIMEOUT });
    return text(`typed into ${selector}`);
  },
);

server.tool(
  "browser_press",
  "Press a keyboard key on the active page (e.g. Enter, Escape, Control+A, ArrowDown).",
  { profile_id: z.string(), key: z.string() },
  async ({ profile_id, key }) => {
    const page = await pageFor(profile_id);
    await page.keyboard.press(key);
    return text(`pressed ${key}`);
  },
);

server.tool(
  "browser_hover",
  "Hover the first element matching the selector.",
  { profile_id: z.string(), selector: z.string() },
  async ({ profile_id, selector }) => {
    const page = await pageFor(profile_id);
    await loc(page, selector).hover({ timeout: TIMEOUT });
    return text(`hovered ${selector}`);
  },
);

server.tool(
  "browser_select_option",
  "Select an option in a <select> by value (or label).",
  { profile_id: z.string(), selector: z.string(), value: z.string(), by: z.enum(["value", "label"]).optional() },
  async ({ profile_id, selector, value, by }) => {
    const page = await pageFor(profile_id);
    const arg = by === "label" ? { label: value } : { value };
    const picked = await loc(page, selector).selectOption(arg, { timeout: TIMEOUT });
    return text({ selected: picked });
  },
);

server.tool(
  "browser_set_checkbox",
  "Check or uncheck a checkbox/radio.",
  { profile_id: z.string(), selector: z.string(), checked: z.boolean() },
  async ({ profile_id, selector, checked }) => {
    const page = await pageFor(profile_id);
    await loc(page, selector).setChecked(checked, { timeout: TIMEOUT });
    return text(`${checked ? "checked" : "unchecked"} ${selector}`);
  },
);

server.tool(
  "browser_focus",
  "Focus the first element matching the selector.",
  { profile_id: z.string(), selector: z.string() },
  async ({ profile_id, selector }) => {
    const page = await pageFor(profile_id);
    await loc(page, selector).focus({ timeout: TIMEOUT });
    return text(`focused ${selector}`);
  },
);

server.tool(
  "browser_scroll",
  "Scroll: to an element (selector) or by a pixel delta (dy / dx).",
  { profile_id: z.string(), selector: z.string().optional(), dy: z.number().optional(), dx: z.number().optional() },
  async ({ profile_id, selector, dy, dx }) => {
    const page = await pageFor(profile_id);
    if (selector) {
      await loc(page, selector).scrollIntoViewIfNeeded({ timeout: TIMEOUT });
      return text(`scrolled to ${selector}`);
    }
    await page.mouse.wheel(dx ?? 0, dy ?? 600);
    return text(`scrolled by (${dx ?? 0}, ${dy ?? 600})`);
  },
);

server.tool(
  "browser_set_files",
  "Set files on a file <input> (upload).",
  { profile_id: z.string(), selector: z.string(), paths: z.array(z.string()) },
  async ({ profile_id, selector, paths }) => {
    const page = await pageFor(profile_id);
    await loc(page, selector).setInputFiles(paths, { timeout: TIMEOUT });
    return text(`set ${paths.length} file(s) on ${selector}`);
  },
);

server.tool(
  "browser_element_screenshot",
  "Screenshot a single element (PNG).",
  { profile_id: z.string(), selector: z.string() },
  async ({ profile_id, selector }) => {
    const page = await pageFor(profile_id);
    const buf = await loc(page, selector).screenshot({ timeout: TIMEOUT });
    return { content: [{ type: "image", data: buf.toString("base64"), mimeType: "image/png" }] };
  },
);

server.tool(
  "browser_set_viewport",
  "Set the page viewport size.",
  { profile_id: z.string(), width: z.number(), height: z.number() },
  async ({ profile_id, width, height }) => {
    const page = await pageFor(profile_id);
    await page.setViewportSize({ width, height });
    return text({ width, height });
  },
);

server.tool(
  "browser_pdf",
  "Render the active page to PDF (headless Chromium only). Returns base64.",
  { profile_id: z.string() },
  async ({ profile_id }) => {
    const page = await pageFor(profile_id);
    const buf = await page.pdf({ printBackground: true });
    return { content: [{ type: "text", text: buf.toString("base64") }] };
  },
);

server.tool(
  "browser_get_cookies",
  "Return the browser context's cookies (live, from the running browser).",
  { profile_id: z.string() },
  async ({ profile_id }) => text(await (await contextFor(profile_id)).cookies()),
);

// ---- tabs ----

server.tool(
  "browser_list_tabs",
  "List open tabs as { index, url, title, active }.",
  { profile_id: z.string() },
  async ({ profile_id }) => {
    const ctx = await contextFor(profile_id);
    const cur = activePage.get(profile_id);
    const pages = ctx.pages();
    const out = [];
    for (let i = 0; i < pages.length; i++) {
      out.push({ index: i, url: pages[i].url(), title: await pages[i].title().catch(() => ""), active: pages[i] === cur });
    }
    return text(out);
  },
);

server.tool(
  "browser_open_tab",
  "Open a new tab (optionally navigating to a URL) and make it active.",
  { profile_id: z.string(), url: z.string().optional() },
  async ({ profile_id, url }) => {
    const ctx = await contextFor(profile_id);
    const page = await ctx.newPage();
    if (url) await page.goto(url, { waitUntil: "domcontentloaded", timeout: 60000 });
    activePage.set(profile_id, page);
    return text({ url: page.url(), title: await page.title() });
  },
);

server.tool(
  "browser_switch_tab",
  "Make the tab at `index` (from browser_list_tabs) the active one.",
  { profile_id: z.string(), index: z.number() },
  async ({ profile_id, index }) => {
    const ctx = await contextFor(profile_id);
    const page = ctx.pages()[index];
    if (!page) throw new Error(`no tab at index ${index}`);
    await page.bringToFront().catch(() => {});
    activePage.set(profile_id, page);
    return text({ url: page.url(), title: await page.title() });
  },
);

server.tool(
  "browser_close_tab",
  "Close a tab by index (defaults to the active tab).",
  { profile_id: z.string(), index: z.number().optional() },
  async ({ profile_id, index }) => {
    const ctx = await contextFor(profile_id);
    const pages = ctx.pages();
    const page = index === undefined ? activePage.get(profile_id) : pages[index];
    if (!page) throw new Error(`no tab to close`);
    await page.close();
    activePage.delete(profile_id);
    return text(`closed tab`);
  },
);

// ---- more reading ----

server.tool(
  "browser_text",
  "Return the page's visible text (document.body.innerText) — cheap way to read content.",
  { profile_id: z.string() },
  async ({ profile_id }) => {
    const page = await pageFor(profile_id);
    return text(await page.evaluate(() => document.body?.innerText ?? ""));
  },
);

server.tool(
  "browser_element_state",
  "Element state: count, visible, enabled, checked.",
  { profile_id: z.string(), selector: z.string() },
  async ({ profile_id, selector }) => {
    const page = await pageFor(profile_id);
    const l = page.locator(selector).first();
    const count = await page.locator(selector).count();
    if (count === 0) return text({ count: 0, visible: false, enabled: false, checked: false });
    return text({
      count,
      visible: await l.isVisible().catch(() => false),
      enabled: await l.isEnabled().catch(() => false),
      checked: await l.isChecked().catch(() => false),
    });
  },
);

server.tool(
  "browser_bounding_box",
  "Bounding box {x,y,width,height} of an element (or null if not visible).",
  { profile_id: z.string(), selector: z.string() },
  async ({ profile_id, selector }) => {
    const page = await pageFor(profile_id);
    return text(await loc(page, selector).boundingBox());
  },
);

// ---- more waiting ----

server.tool(
  "browser_wait_for_url",
  "Wait until the page URL matches (glob/substring).",
  { profile_id: z.string(), url: z.string(), timeout_ms: z.number().optional() },
  async ({ profile_id, url, timeout_ms }) => {
    const page = await pageFor(profile_id);
    await page.waitForURL(url, { timeout: timeout_ms ?? 30000 });
    return text({ url: page.url() });
  },
);

server.tool(
  "browser_wait_for_function",
  "Wait until a JS expression evaluates truthy in the page.",
  { profile_id: z.string(), expression: z.string(), timeout_ms: z.number().optional() },
  async ({ profile_id, expression, timeout_ms }) => {
    const page = await pageFor(profile_id);
    await page.waitForFunction(expression, undefined, { timeout: timeout_ms ?? 30000 });
    return text("condition met");
  },
);

// ---- more interaction ----

server.tool(
  "browser_double_click",
  "Double-click an element.",
  { profile_id: z.string(), selector: z.string() },
  async ({ profile_id, selector }) => {
    await loc(await pageFor(profile_id), selector).dblclick({ timeout: TIMEOUT });
    return text(`double-clicked ${selector}`);
  },
);

server.tool(
  "browser_right_click",
  "Right-click (context-menu) an element.",
  { profile_id: z.string(), selector: z.string() },
  async ({ profile_id, selector }) => {
    await loc(await pageFor(profile_id), selector).click({ button: "right", timeout: TIMEOUT });
    return text(`right-clicked ${selector}`);
  },
);

server.tool(
  "browser_drag",
  "Drag one element onto another.",
  { profile_id: z.string(), from: z.string(), to: z.string() },
  async ({ profile_id, from, to }) => {
    const page = await pageFor(profile_id);
    await loc(page, from).dragTo(loc(page, to), { timeout: TIMEOUT });
    return text(`dragged ${from} → ${to}`);
  },
);

server.tool(
  "browser_mouse_click",
  "Click at absolute viewport coordinates (for canvas/maps).",
  { profile_id: z.string(), x: z.number(), y: z.number() },
  async ({ profile_id, x, y }) => {
    await (await pageFor(profile_id)).mouse.click(x, y);
    return text(`clicked at (${x}, ${y})`);
  },
);

server.tool(
  "browser_scroll_to_bottom",
  "Scroll to the bottom of the page (triggers lazy/infinite load).",
  { profile_id: z.string() },
  async ({ profile_id }) => {
    const page = await pageFor(profile_id);
    await page.evaluate(() => window.scrollTo(0, document.body.scrollHeight));
    return text("scrolled to bottom");
  },
);

// ---- storage / network ----

server.tool(
  "browser_set_cookies",
  "Add cookies to the browser context (Playwright format: name, value, and domain+path or url).",
  { profile_id: z.string(), cookies: z.array(z.any()) },
  async ({ profile_id, cookies }) => {
    await (await contextFor(profile_id)).addCookies(cookies);
    return text(`added ${cookies.length} cookie(s)`);
  },
);

server.tool(
  "browser_clear_cookies",
  "Clear all cookies in the browser context.",
  { profile_id: z.string() },
  async ({ profile_id }) => {
    await (await contextFor(profile_id)).clearCookies();
    return text("cookies cleared");
  },
);

server.tool(
  "browser_local_storage",
  "Read/write the page's localStorage. action: get | set | remove | clear.",
  {
    profile_id: z.string(),
    action: z.enum(["get", "set", "remove", "clear"]),
    key: z.string().optional(),
    value: z.string().optional(),
  },
  async ({ profile_id, action, key, value }) => {
    const page = await pageFor(profile_id);
    const r = await page.evaluate(
      ({ action, key, value }) => {
        if (action === "get") {
          if (key) return localStorage.getItem(key);
          return Object.fromEntries(Object.keys(localStorage).map((k) => [k, localStorage.getItem(k)]));
        }
        if (action === "set") { localStorage.setItem(key, value ?? ""); return "ok"; }
        if (action === "remove") { localStorage.removeItem(key); return "ok"; }
        localStorage.clear();
        return "ok";
      },
      { action, key, value },
    );
    return text(r);
  },
);

server.tool(
  "browser_set_extra_headers",
  "Set extra HTTP headers sent on every request (e.g. Authorization). Empty object clears.",
  { profile_id: z.string(), headers: z.record(z.string()) },
  async ({ profile_id, headers }) => {
    await (await pageFor(profile_id)).setExtraHTTPHeaders(headers);
    return text({ headers: Object.keys(headers) });
  },
);

const dialogHandlers = new Map(); // profile_id → dialog listener

server.tool(
  "browser_dialog",
  "Auto-handle native dialogs (alert/confirm/prompt). action: accept | dismiss | off.",
  { profile_id: z.string(), action: z.enum(["accept", "dismiss", "off"]), prompt_text: z.string().optional() },
  async ({ profile_id, action, prompt_text }) => {
    const page = await pageFor(profile_id);
    const prev = dialogHandlers.get(profile_id);
    if (prev) { page.off("dialog", prev); dialogHandlers.delete(profile_id); }
    if (action !== "off") {
      const handler = async (d) => {
        try { action === "accept" ? await d.accept(prompt_text) : await d.dismiss(); } catch {}
      };
      page.on("dialog", handler);
      dialogHandlers.set(profile_id, handler);
    }
    return text(`dialog handling: ${action}`);
  },
);

server.tool(
  "browser_block_resources",
  "Abort matching resource types for speed (image, media, font, stylesheet, script, …). Empty list unblocks.",
  { profile_id: z.string(), types: z.array(z.string()) },
  async ({ profile_id, types }) => {
    const page = await pageFor(profile_id);
    await page.unroute("**/*").catch(() => {});
    if (types.length) {
      const blocked = new Set(types);
      await page.route("**/*", (route) =>
        blocked.has(route.request().resourceType()) ? route.abort() : route.continue(),
      );
    }
    return text(`blocking: ${types.join(", ") || "none"}`);
  },
);

// ---- frames ----

server.tool(
  "browser_frames",
  "List the page's frames as { index, name, url }.",
  { profile_id: z.string() },
  async ({ profile_id }) => {
    const page = await pageFor(profile_id);
    return text(page.frames().map((f, i) => ({ index: i, name: f.name(), url: f.url() })));
  },
);

server.tool(
  "browser_frame_evaluate",
  "Evaluate JS inside a frame matched by URL substring or name.",
  { profile_id: z.string(), frame: z.string(), expression: z.string() },
  async ({ profile_id, frame, expression }) => {
    const page = await pageFor(profile_id);
    const fr = page.frames().find((f) => f.url().includes(frame) || f.name() === frame);
    if (!fr) throw new Error(`no frame matching "${frame}"`);
    const r = await fr.evaluate(expression);
    return text(r === undefined ? "undefined" : r);
  },
);

// ---- scraping helpers ----

server.tool(
  "browser_get_texts",
  "innerText of ALL elements matching the selector (scrape lists/tables).",
  { profile_id: z.string(), selector: z.string() },
  async ({ profile_id, selector }) =>
    text(await (await pageFor(profile_id)).locator(selector).allInnerTexts()),
);

server.tool(
  "browser_input_value",
  "Current value of an input / textarea / select.",
  { profile_id: z.string(), selector: z.string() },
  async ({ profile_id, selector }) =>
    text(await loc(await pageFor(profile_id), selector).inputValue({ timeout: TIMEOUT })),
);

server.tool(
  "browser_insert_text",
  "Insert text into the focused element (fast; no per-key events).",
  { profile_id: z.string(), text: z.string() },
  async ({ profile_id, text: value }) => {
    await (await pageFor(profile_id)).keyboard.insertText(value);
    return text("inserted");
  },
);

server.tool(
  "browser_aria_snapshot",
  "Accessibility-tree snapshot of the page (or a selector) — a compact, agent-friendly view of the UI.",
  { profile_id: z.string(), selector: z.string().optional() },
  async ({ profile_id, selector }) => {
    const page = await pageFor(profile_id);
    const target = selector ? page.locator(selector).first() : page.locator("body");
    return text(await target.ariaSnapshot());
  },
);

// ---- network: wait / capture / mock ----

server.tool(
  "browser_wait_for_response",
  "Wait for a response whose URL matches (glob/substring); returns { url, status }.",
  { profile_id: z.string(), url_pattern: z.string(), timeout_ms: z.number().optional() },
  async ({ profile_id, url_pattern, timeout_ms }) => {
    const page = await pageFor(profile_id);
    const resp = await page.waitForResponse(url_pattern, { timeout: timeout_ms ?? 30000 });
    return text({ url: resp.url(), status: resp.status() });
  },
);

const captures = new Map(); // profile_id → { handler, log }

server.tool(
  "browser_capture_start",
  "Start logging finished network requests for the profile.",
  { profile_id: z.string() },
  async ({ profile_id }) => {
    const page = await pageFor(profile_id);
    const prev = captures.get(profile_id);
    if (prev) page.off("requestfinished", prev.handler);
    const log = [];
    const handler = async (req) => {
      try {
        const r = await req.response();
        log.push({ method: req.method(), url: req.url(), status: r ? r.status() : null, type: req.resourceType() });
      } catch {}
    };
    page.on("requestfinished", handler);
    captures.set(profile_id, { handler, log });
    return text("capturing network");
  },
);

server.tool(
  "browser_capture_stop",
  "Stop logging and return the captured requests.",
  { profile_id: z.string() },
  async ({ profile_id }) => {
    const page = await pageFor(profile_id);
    const c = captures.get(profile_id);
    if (!c) return text([]);
    page.off("requestfinished", c.handler);
    captures.delete(profile_id);
    return text(c.log);
  },
);

const mocks = new Map(); // profile_id → Map(pattern → handler)

server.tool(
  "browser_mock",
  "Fulfill requests matching a URL glob with a canned response (status/body/content_type).",
  {
    profile_id: z.string(),
    url_pattern: z.string(),
    status: z.number().optional(),
    body: z.string().optional(),
    content_type: z.string().optional(),
  },
  async ({ profile_id, url_pattern, status, body, content_type }) => {
    const page = await pageFor(profile_id);
    const handler = (route) =>
      route.fulfill({
        status: status ?? 200,
        contentType: content_type ?? "application/json",
        body: body ?? "",
      });
    await page.route(url_pattern, handler);
    let m = mocks.get(profile_id);
    if (!m) { m = new Map(); mocks.set(profile_id, m); }
    m.set(url_pattern, handler);
    return text(`mocking ${url_pattern}`);
  },
);

server.tool(
  "browser_unmock",
  "Remove a mock for a pattern (or all mocks when omitted).",
  { profile_id: z.string(), url_pattern: z.string().optional() },
  async ({ profile_id, url_pattern }) => {
    const page = await pageFor(profile_id);
    const m = mocks.get(profile_id);
    if (url_pattern) {
      await page.unroute(url_pattern).catch(() => {});
      m?.delete(url_pattern);
    } else {
      for (const p of m?.keys() ?? []) await page.unroute(p).catch(() => {});
      mocks.delete(profile_id);
    }
    return text("unmocked");
  },
);

// ---- downloads ----

server.tool(
  "browser_wait_for_download",
  "Wait for a download to start, save it into `dir`, and return the saved path.",
  { profile_id: z.string(), dir: z.string(), timeout_ms: z.number().optional() },
  async ({ profile_id, dir, timeout_ms }) => {
    const page = await pageFor(profile_id);
    const dl = await page.waitForEvent("download", { timeout: timeout_ms ?? 60000 });
    const out = `${dir.replace(/[/\\]+$/, "")}/${dl.suggestedFilename()}`;
    await dl.saveAs(out);
    return text({ path: out, url: dl.url() });
  },
);

server.tool(
  "browser_press_on",
  "Press a key while a specific element is focused (e.g. Enter in a search box).",
  { profile_id: z.string(), selector: z.string(), key: z.string() },
  async ({ profile_id, selector, key }) => {
    await loc(await pageFor(profile_id), selector).press(key, { timeout: TIMEOUT });
    return text(`pressed ${key} on ${selector}`);
  },
);

server.tool(
  "browser_intercept",
  "Modify matching requests in flight: override/add request headers, replace POST data, or abort. Remove with browser_unmock.",
  {
    profile_id: z.string(),
    url_pattern: z.string(),
    headers: z.record(z.string()).optional(),
    post_data: z.string().optional(),
    abort: z.boolean().optional(),
  },
  async ({ profile_id, url_pattern, headers, post_data, abort }) => {
    const page = await pageFor(profile_id);
    const handler = (route) => {
      if (abort) return route.abort();
      const overrides = {};
      if (headers) overrides.headers = { ...route.request().headers(), ...headers };
      if (post_data !== undefined) overrides.postData = post_data;
      return route.continue(overrides);
    };
    await page.route(url_pattern, handler);
    let m = mocks.get(profile_id);
    if (!m) { m = new Map(); mocks.set(profile_id, m); }
    m.set(url_pattern, handler);
    return text(`intercepting ${url_pattern}`);
  },
);

server.tool(
  "browser_set_network_conditions",
  "Emulate network via CDP: offline, latency, and throughput (kbps). Omit/false/0 to reset to unlimited.",
  {
    profile_id: z.string(),
    offline: z.boolean().optional(),
    latency_ms: z.number().optional(),
    download_kbps: z.number().optional(),
    upload_kbps: z.number().optional(),
  },
  async ({ profile_id, offline, latency_ms, download_kbps, upload_kbps }) => {
    const page = await pageFor(profile_id);
    const client = await page.context().newCDPSession(page);
    await client.send("Network.enable");
    await client.send("Network.emulateNetworkConditions", {
      offline: !!offline,
      latency: latency_ms ?? 0,
      downloadThroughput: download_kbps ? Math.round((download_kbps * 1024) / 8) : -1,
      uploadThroughput: upload_kbps ? Math.round((upload_kbps * 1024) / 8) : -1,
    });
    await client.detach().catch(() => {});
    return text({ offline: !!offline, latency_ms: latency_ms ?? 0, download_kbps: download_kbps ?? 0, upload_kbps: upload_kbps ?? 0 });
  },
);

// ---- human input (Motion domain) ----
//
// Prefer over browser_click / browser_type where a site watches how input
// arrives. They cost real time, which is the point.

server.tool(
  "human_move",
  "Move the pointer to an element (or a point) along a human trajectory. Give either selector or x+y.",
  {
    profile_id: z.string(),
    selector: z.string().optional(),
    x: z.number().optional(),
    y: z.number().optional(),
    offset_x: z.number().optional(),
    offset_y: z.number().optional(),
  },
  async ({ profile_id, selector, x, y, offset_x, offset_y }) => {
    const page = await pageFor(profile_id);
    const m = await motionFor(profile_id);
    const t = await pointOf(page, { selector, x, y, offset_x, offset_y });
    const ms = await glide(m, page, t);
    return text({ x: t.x, y: t.y, duration_ms: ms });
  },
);

server.tool(
  "human_click",
  "Move to an element (or a point) and click it the way a person does. Give either selector or x+y.",
  {
    profile_id: z.string(),
    selector: z.string().optional(),
    x: z.number().optional(),
    y: z.number().optional(),
    offset_x: z.number().optional(),
    offset_y: z.number().optional(),
    button: z.enum(["left", "middle", "right"]).optional(),
    click_count: z.number().int().min(1).max(3).optional(),
  },
  async ({ profile_id, selector, x, y, offset_x, offset_y, button, click_count }) => {
    const page = await pageFor(profile_id);
    const m = await motionFor(profile_id);
    const t = await pointOf(page, { selector, x, y, offset_x, offset_y });
    const ms = await glide(m, page, t);
    await m.session.send("Motion.tap", {
      button: button ?? "left",
      clickCount: click_count ?? 1,
    });
    return text({ clicked: selector ?? `${t.x},${t.y}`, duration_ms: ms });
  },
);

server.tool(
  "human_type",
  "Type text into whatever currently has focus, key by key with human timing. Use human_fill to focus a field first.",
  {
    profile_id: z.string(),
    text: z.string(),
    allow_typos: z.boolean().optional(),
  },
  async ({ profile_id, text: value, allow_typos }) => {
    const page = await pageFor(profile_id);
    const m = await motionFor(profile_id);
    await ensurePointer(m, page);
    const r = await m.session.send("Motion.enterText", {
      text: value,
      allowTypos: !!allow_typos,
    });
    return text({ typed: value.length, duration_ms: r?.durationMs ?? 0 });
  },
);

server.tool(
  "human_fill",
  "Click a field and type into it, both humanly. The one to reach for on a form.",
  {
    profile_id: z.string(),
    selector: z.string(),
    text: z.string(),
    // Triple-clicks to select first; without it the text is appended.
    clear: z.boolean().optional(),
    allow_typos: z.boolean().optional(),
  },
  async ({ profile_id, selector, text: value, clear, allow_typos }) => {
    const page = await pageFor(profile_id);
    const m = await motionFor(profile_id);
    const t = await targetOf(page, selector);
    const moved = await glide(m, page, t);
    await m.session.send("Motion.tap", { button: "left", clickCount: clear ? 3 : 1 });
    const r = await m.session.send("Motion.enterText", {
      text: value,
      allowTypos: !!allow_typos,
    });
    return text({
      filled: selector,
      at: `${t.x},${t.y}`,
      move_ms: moved,
      type_ms: r?.durationMs ?? 0,
    });
  },
);

server.tool(
  "human_release_pointer",
  "Drop this profile's pointer. Rarely needed — the next human_* call makes a new one.",
  { profile_id: z.string() },
  async ({ profile_id }) => {
    const m = motion.get(profile_id);
    if (m?.pointer) {
      await m.session.send("Motion.destroyPointer").catch(() => {});
      m.pointer = false;
    }
    return text("pointer released");
  },
);

// ================= Agent docs (文档索引导入) =================
//
// The Agent documentation index: builtin troubleshooting docs plus documents
// the user imports from the settings page. `docs_search` is the first stop
// for "an error happened / how do I do X" — it returns ranked fixes.

server.tool(
  "docs_search",
  "Search the Agent documentation index (builtin troubleshooting docs + user-imported documents) for a query. Returns ranked matches with titles, categories, tags and a snippet. Call this first when the user hits an error or asks how a feature works.",
  { query: z.string().describe("Keywords to search, e.g. 'socks5h', '401', 'init script'") },
  async ({ query }) =>
    text(
      await api(
        `/agents/docs/search?q=${encodeURIComponent(query)}`,
      ),
    ),
);

server.tool(
  "docs_list",
  "List every document in the Agent documentation index (builtin + imported), with counts.",
  {},
  async () => text(await api("/agents/docs")),
);

server.tool(
  "docs_add",
  "Import a document into the Agent documentation index. `title` and `content` are required; `category` and `tags` make it easier to find. Content may be plain text or Markdown.",
  {
    title: z.string(),
    content: z.string(),
    category: z.string().optional(),
    tags: z.array(z.string()).optional(),
  },
  async ({ title, content, category, tags }) =>
    text(
      await api("/agents/docs", {
        method: "POST",
        body: { title, content, category: category ?? "", tags: tags ?? [] },
      }),
    ),
);

server.tool(
  "docs_remove",
  "Remove an imported document from the Agent documentation index by its id (builtin documents are read-only).",
  { id: z.string() },
  async ({ id }) =>
    text(await api(`/agents/docs/${encodeURIComponent(id)}`, { method: "DELETE" })),
);

// ---------- projects (shared cache groups) ----------

server.tool(
  "projects_list",
  "List projects (shared-cache groups for batch registration/warming). Each project has an id, name, optional bound fingerprint template, max concurrency, cache budget and profile_count.",
  {},
  async () => text(await api("/projects")),
);

server.tool(
  "projects_stats",
  "Live shared-cache geometry for every project: cache_mb used, profiles, running count and effective_shards (= clamp(running, 1, max_concurrency)). Capacity and shard count adapt to current concurrency.",
  {},
  async () => text(await api("/projects/stats")),
);

server.tool(
  "projects_cache_stats",
  "Global public-asset cache stats (cross-project shared disk cache for whitelisted public CDN static assets such as chatgpt.com/cdn/ JS/CSS): hits, misses, hit_rate, saved_mb, cache_size_mb and the whitelisted prefixes. Any profile/project reuses assets downloaded once, cutting per-account traffic.",
  {},
  async () => text(await api("/projects/cache-stats")),
);

server.tool(
  "projects_cache_clear",
  "Clear the global public-asset cache (frees disk; profile/project caches are untouched). Returns freed_bytes.",
  {},
  async () => text(await api("/projects/cache", { method: "DELETE" })),
);

server.tool(
  "projects_create",
  "Create a project. Optional bound fingerprint_template_id makes every profile in the project share the same platform+version+timezone fingerprint; omit it to keep each profile random. max_concurrency and cache_budget_mb (MB) drive the shared CDN disk cache, which adapts to live concurrency. ttl_seconds (default 1800, 0=forever) auto-deletes an idle project with its cache.",
  {
    name: z.string(),
    notes: z.string().optional(),
    fingerprint_template_id: z.string().optional(),
    save_data: z.enum(["off", "images", "images_video", "images_video_font"]).optional(),
    max_concurrency: z.number().int().min(1).optional(),
    cache_budget_mb: z.number().int().min(1).optional(),
    ttl_seconds: z.number().int().min(0).optional(),
  },
  async (body) => text(await api("/projects", { method: "POST", body })),
);

server.tool(
  "projects_update",
  "Update a project (name, notes, fingerprint_template_id, save_data, max_concurrency, cache_budget_mb, ttl_seconds). For fingerprint_template_id / save_data pass an empty string to clear; ttl_seconds 0 = keep forever.",
  {
    id: z.string(),
    name: z.string().optional(),
    notes: z.string().optional(),
    fingerprint_template_id: z.string().optional(),
    save_data: z.string().optional(),
    max_concurrency: z.number().int().min(1).optional(),
    cache_budget_mb: z.number().int().min(1).optional(),
    ttl_seconds: z.number().int().min(0).optional(),
  },
  async ({ id, ...body }) => text(await api(`/projects/${id}`, { method: "PATCH", body })),
);

server.tool(
  "projects_delete",
  "Delete a project AND its shared cache directory. First detaches its profiles (they become standalone); running profiles inside the project cause a 409 conflict — stop them first.",
  { id: z.string() },
  async ({ id }) => text(await api(`/projects/${id}`, { method: "DELETE" })),
);

server.tool(
  "create_project_profiles",
  "Create N fresh profiles inside a project (one-step batch). Bound template applies the project fingerprint template to every profile; unbound uses a fresh random fingerprint each. All stamped with the project id so launches share the project CDN disk cache.",
  {
    project_id: z.string(),
    count: z.number().int().min(1).max(100).optional(),
    name_prefix: z.string().optional(),
  },
  async ({ project_id, count, name_prefix }) =>
    text(await api(`/projects/${project_id}/profiles`, { method: "POST", body: { count, name_prefix } })),
);

server.tool(
  "profile_set_project",
  "Bind a profile to a project (joins its shared CDN disk cache next launch). Pass project_id to bind; omit it to unbind the profile.",
  {
    profile_id: z.string(),
    project_id: z.string().optional(),
    ttl_seconds: z.number().int().min(0).optional(),
  },
  async ({ profile_id, project_id, ttl_seconds }) =>
    text(
      project_id
        ? await api(`/profiles/${profile_id}/project`, { method: "PUT", body: { project_id, ttl_seconds } })
        : await api(`/profiles/${profile_id}/project`, { method: "DELETE" }),
    ),
);


// ---------- data assets: profile packages, full backup, sync dir ----------

server.tool(
  "profile_export",
  "Export one profile as a portable .fxprofile archive (fingerprint config + kept user-data files + decrypted cookies so it restores on another Windows machine). Returns the archive manifest.",
  { profile_id: z.string(), path: z.string() },
  async ({ profile_id, path }) =>
    text(await api("/profiles/export", { method: "POST", body: { profile_id, path } })),
);

server.tool(
  "profile_import",
  "Import one or more .fxprofile archives. A source id that already exists locally is imported as a fresh copy (new id, re-derived fingerprint noise); the original is never overwritten. Returns {imported[], errors[], count}.",
  { paths: z.array(z.string()), name_hint: z.string().optional() },
  async ({ paths, name_hint }) =>
    text(await api("/profiles/import", { method: "POST", body: { paths, name_hint } })),
);

server.tool(
  "backup_create",
  "Create one whole-data backup file (.forxybackup): every profile, kept user-data, the fingerprint template library and launcher config, with DPAPI-protected secrets carried as portable plaintext. Returns the backup manifest.",
  { path: z.string() },
  async ({ path }) => text(await api("/backup", { method: "POST", body: { path } })),
);

server.tool(
  "backup_restore",
  "Restore from a whole-data backup. Safe by design: profiles are restored only when their id is free locally, and config files only when absent, so a running/newer local state is never clobbered. Returns a RestoreReport.",
  { path: z.string() },
  async ({ path }) => text(await api("/backup/restore", { method: "POST", body: { path } })),
);

server.tool(
  "cookies_export_standard",
  "Export one profile's cookies in a standard interop format so another product can import them. format: netscape (cookies.txt) or json (EditThisCookie-style jar).",
  {
    profile_id: z.string(),
    path: z.string(),
    format: z.enum(["netscape", "json"]).optional(),
  },
  async ({ profile_id, path, format }) =>
    text(await api(`/profiles/${profile_id}/cookies/export`, { method: "POST", body: { path, format } })),
);

server.tool(
  "cookies_import_standard",
  "Import cookies into one profile from a standard netscape or json cookie file. The profile must be stopped first (409 otherwise). Returns how many cookies were imported.",
  {
    profile_id: z.string(),
    path: z.string(),
    format: z.enum(["netscape", "json"]).optional(),
  },
  async ({ profile_id, path, format }) =>
    text(await api(`/profiles/${profile_id}/cookies/import`, { method: "POST", body: { path, format } })),
);

server.tool(
  "sync_dir_get",
  "Read the configured backup / sync directory (null = disabled). Point several machines at the same folder to move profiles between them.",
  {},
  async () => text(await api("/backup/sync-dir")),
);

server.tool(
  "sync_dir_set",
  "Set (or clear, by passing null/omitting path) the backup / sync directory used by the sync_dir_* tools.",
  { path: z.string().nullable().optional() },
  async ({ path }) => text(await api("/backup/sync-dir", { method: "PUT", body: { path: path ?? null } })),
);

server.tool(
  "sync_dir_scan",
  "List the .fxprofile archives waiting in the sync directory, with path, size and modified time.",
  {},
  async () => text(await api("/backup/sync-dir/scan")),
);

server.tool(
  "sync_dir_export",
  "Export profiles into the sync directory (profile_ids[] empty = every profile). Each archive plugs into another machine via sync_dir_scan + sync_dir_import.",
  { profile_ids: z.array(z.string()).optional() },
  async ({ profile_ids }) =>
    text(await api("/backup/sync-dir/export", { method: "POST", body: { profile_ids: profile_ids ?? [] } })),
);

server.tool(
  "sync_dir_import",
  "Import every .fxprofile archive currently in the sync directory. Returns {imported[], errors[], count}.",
  {},
  async () => text(await api("/backup/sync-dir/import", { method: "POST" })),
);

// ---------- run ----------
//
// Two transports:
//   * stdio (default) — the MCP client spawns this process and talks over
//     stdin/stdout.  Standard, works with any client.
//   * HTTP (when MCP_HTTP_PORT is set) — listens on 127.0.0.1:<port>/mcp so
//     the ShardX app can host it as a managed child and clients connect by
//     URL.  Used by the launcher's "embed MCP" option.

const httpPort = process.env.MCP_HTTP_PORT ? Number(process.env.MCP_HTTP_PORT) : 0;

if (httpPort) {
  const { StreamableHTTPServerTransport } = await import(
    "@modelcontextprotocol/sdk/server/streamableHttp.js"
  );
  const { randomUUID } = await import("node:crypto");
  const http = await import("node:http");

  const transport = new StreamableHTTPServerTransport({
    sessionIdGenerator: () => randomUUID(),
  });
  await server.connect(transport);

  http
    .createServer((req, res) => {
      const chunks = [];
      req.on("data", (c) => chunks.push(c));
      req.on("end", async () => {
        let parsed;
        try {
          const raw = Buffer.concat(chunks).toString("utf8");
          parsed = raw ? JSON.parse(raw) : undefined;
        } catch {
          parsed = undefined;
        }
        try {
          await transport.handleRequest(req, res, parsed);
        } catch (e) {
          if (!res.headersSent) {
            res.writeHead(500, { "Content-Type": "application/json" });
            res.end(JSON.stringify({ error: String(e) }));
          }
        }
      });
    })
    .listen(httpPort, "127.0.0.1", () => {
      console.error(`[shardx-mcp] HTTP transport on http://127.0.0.1:${httpPort}/mcp`);
    });
} else {
  await server.connect(new StdioServerTransport());
}
