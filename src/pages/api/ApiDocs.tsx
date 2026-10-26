import type { ReactNode } from "react";
import { DialogModal } from "@proxyshard/shardx-ui-kit";
import { useT } from "../../shared/i18n";

/** The local HTTP API's own reference — shipped with the app, so it always
 *  matches the build the user is running (no external docs site). */

function Section({ title, children }: { title: string; children: ReactNode }) {
  return (
    <section className="mb-5 last:mb-0">
      <h4 className="m-0 mb-2 text-label-sm text-text-strong-950">{title}</h4>
      {children}
    </section>
  );
}

function P({ children }: { children: ReactNode }) {
  return <p className="m-0 mb-2 text-paragraph-xs text-text-sub-600">{children}</p>;
}

function Code({ children }: { children: string }) {
  return (
    <pre className="m-0 mb-2 overflow-x-auto rounded-lg bg-bg-weak-50 p-3 font-mono text-[11px] leading-relaxed text-text-sub-600 ring-1 ring-inset ring-stroke-soft-200">
      {children}
    </pre>
  );
}

/** Method + path + one line of what it does. */
function Endpoints({ rows }: { rows: { m: string; p: string; d: string }[] }) {
  const t = useT();
  return (
    <div className="overflow-hidden rounded-lg ring-1 ring-inset ring-stroke-soft-200">
      {rows.map((r, i) => (
        <div
          key={r.m + r.p}
          className={`flex items-baseline gap-3 px-3 py-2 ${
            i === 0 ? "" : "border-t border-stroke-soft-200"
          }`}
        >
          <span
            className={`w-14 shrink-0 font-mono text-[10.5px] font-bold ${
              r.m === "GET" ? "text-success-base" : r.m === "DELETE" ? "text-error-base" : "text-primary-base"
            }`}
          >
            {r.m}
          </span>
          <code className="shrink-0 font-mono text-[11px] text-text-strong-950">{r.p}</code>
          <span className="text-paragraph-xs text-text-soft-400">{t(r.d)}</span>
        </div>
      ))}
    </div>
  );
}

const PROFILE_ROWS = [
  { m: "GET", p: "/profiles", d: "List every profile." },
  { m: "POST", p: "/profiles", d: "Create a profile. Accepts project_id / project_name / ttl_seconds to join or auto-create a project (shared cache)." },
  { m: "POST", p: "/profiles/temporary", d: "Create a throwaway profile. Same project_id / project_name / ttl_seconds auto-create fields." },
  { m: "GET", p: "/profiles/{id}", d: "Read one profile." },
  { m: "PATCH", p: "/profiles/{id}", d: "Edit a profile." },
  { m: "DELETE", p: "/profiles/{id}", d: "Delete a profile (to the trash)." },
  { m: "POST", p: "/profiles/{id}/start", d: "Launch it; the reply carries the CDP URL." },
  { m: "POST", p: "/profiles/{id}/stop", d: "Close it." },
  { m: "POST", p: "/profiles/batch/start", d: "Start up to 8 profiles at once (concurrency, stagger, retries)." },
  { m: "POST", p: "/profiles/batch/stop", d: "Stop a batch of profiles by id." },
  { m: "GET", p: "/profiles/{id}/cookies", d: "Export the profile's cookies." },
  { m: "POST", p: "/profiles/{id}/cookies", d: "Import cookies into the profile." },
  { m: "POST", p: "/profiles/export", d: "Pack one profile into a portable .fxprofile archive (config + user-data + decrypted cookies)." },
  { m: "POST", p: "/profiles/import", d: "Import one or more .fxprofile archives (paths + optional name_hint); id collisions become fresh copies." },
  { m: "POST", p: "/profiles/{id}/cookies/export", d: "Write the profile's cookies as a standard Netscape or JSON jar file (format=netscape|json)." },
  { m: "POST", p: "/profiles/{id}/cookies/import", d: "Read a standard Netscape or JSON cookie file into the profile (format=netscape|json)." },
  { m: "GET", p: "/profiles/{id}/fingerprint/coherence", d: "Fingerprint consistency score and issues (static, plus live when the window is open)." },
  { m: "GET", p: "/running", d: "Profiles open right now — pid, cdp, uptime, robot state and proxy." },
];

const SCHEDULE_ROWS = [
  { m: "GET", p: "/schedules", d: "List scheduled tasks (定时任务)." },
  { m: "POST", p: "/schedules", d: "Create one: profiles + interval / daily / weekly trigger." },
  { m: "PATCH", p: "/schedules/{id}", d: "Edit a schedule." },
  { m: "DELETE", p: "/schedules/{id}", d: "Delete a schedule." },
  { m: "POST", p: "/schedules/{id}/run", d: "Run a schedule right now." },
];

const PROJECT_ROWS = [
  { m: "GET", p: "/projects", d: "List projects (shared-cache groups)." },
  { m: "POST", p: "/projects", d: "Create a project. Optional ttl_seconds = idle auto-delete (default 1800, 0 = keep forever)." },
  { m: "PATCH", p: "/projects/{id}", d: "Edit name / notes / fingerprint template / save-data / concurrency / budget / TTL." },
  { m: "DELETE", p: "/projects/{id}", d: "Delete the project AND its shared cache. Refused while any of its profiles run." },
  { m: "GET", p: "/projects/stats", d: "Live stats: cache MB used, running profiles, effective shards." },
  { m: "GET", p: "/projects/cache-stats", d: "Global public-asset cache stats: hits, misses, hit rate, traffic saved, disk size (cross-project shared CDN assets)." },
  { m: "DELETE", p: "/projects/cache", d: "Clear the global public-asset cache (only frees disk; profile/project caches untouched)." },
  { m: "GET", p: "/cache-whitelist", d: "Current global public-cache whitelist prefixes (defaults + user-added)." },
  { m: "PUT", p: "/cache-whitelist", d: "Replace the whitelist. Body: { prefixes: [\"https://cdn.example.com/\"] }. Only https:// static CDN prefixes are allowed; live workers are refreshed immediately." },
  { m: "POST", p: "/cache-whitelist/reset", d: "Restore the default whitelist prefixes." },
  { m: "PUT", p: "/cache-whitelist/auto-learn", d: "Enable/disable auto-learning of public static CDN folders. Body: { enabled: true|false }. A folder is learned after two different profiles downloaded static files from it and every response passed the cache gates." },
  { m: "PUT", p: "/cache-whitelist/enabled", d: "Turn the whole public cache on/off. Body: { enabled: true|false }. When off, nothing is cached or replayed and no interception is attached to those assets, so they load concurrently and hit the browser's own HTTP cache again." },
  { m: "PUT", p: "/cache-whitelist/scope", d: "Set the sharing scope. Body: { scope: \"global\"|\"profile\" }. `profile` reuses cached assets only inside one profile — cross-account reuse of ChatGPT bundles is a clustering signal, because each bundle is compiled per A/B experiment." },
  { m: "POST", p: "/net-rules/unblock-signals", d: "Remove every interception rule that blocks OpenAI's risk signals (Statsig event reporting / AB experiment assignment / telemetry / sentinel) across all profiles. Those rules save a few KB but leave the server with a blank behavioural profile for the account." },
  { m: "POST", p: "/cache-whitelist/learned/forget", d: "Forget one auto-learned prefix. Body: { prefix: \"https://cdn.example.com/assets/\" }." },
  { m: "DELETE", p: "/cache-whitelist/learned", d: "Clear every auto-learned prefix (hand-added prefixes stay)." },
  { m: "POST", p: "/projects/{id}/profiles", d: "Add N fresh profiles inside the project (bound template fingerprint or fresh random)." },
  { m: "PUT", p: "/profiles/{id}/project", d: "Bind a profile to a project (auto-creates it when missing); DELETE unbinds." },
];

const LIBRARY_ROWS = [
  { m: "GET", p: "/fingerprint/new", d: "A fresh fingerprint config for this host's OS." },
  { m: "GET", p: "/fingerprint/new/{platform}", d: "The same, for windows / macos / linux." },
  { m: "GET", p: "/fingerprints", d: "The fingerprint library." },
  { m: "GET", p: "/proxies", d: "List proxies." },
  { m: "POST", p: "/proxies", d: "Add a proxy." },
  { m: "DELETE", p: "/proxies/{id}", d: "Remove a proxy." },
  { m: "GET", p: "/extensions", d: "List extensions." },
  { m: "POST", p: "/extensions", d: "Install an extension." },
  { m: "GET", p: "/folders", d: "List folders." },
  { m: "POST", p: "/folders/{folder}/profiles", d: "Create a profile inside a folder." },
  { m: "GET", p: "/bookmarks", d: "List bookmark rules." },
  { m: "GET", p: "/trash", d: "Deleted profiles." },
  { m: "POST", p: "/trash/{id}/restore", d: "Restore one." },
  { m: "DELETE", p: "/trash/{id}", d: "Delete it for good." },
  { m: "POST", p: "/webhooks/test", d: "Send a test webhook POST with a given config." },
];

const DATA_ROWS = [
  { m: "POST", p: "/backup", d: "One-file whole-data backup (all profiles, user-data, cookies, fingerprints, launcher config) to a path." },
  { m: "POST", p: "/backup/restore", d: "Restore from a backup file. Never overwrites local profiles or config — only missing ones are added." },
  { m: "GET", p: "/backup/sync-dir", d: "The configured backup / sync directory (null = disabled)." },
  { m: "PUT", p: "/backup/sync-dir", d: `Set (or clear, with JSON null) the sync directory. Body: {"path": "C:\\backups"}` },
  { m: "GET", p: "/backup/sync-dir/scan", d: "List .fxprofile archives waiting in the sync dir (size + modified time)." },
  { m: "POST", p: "/backup/sync-dir/export", d: "Export profiles into the sync dir; empty profile_ids = every profile." },
  { m: "POST", p: "/backup/sync-dir/import", d: "Import every .fxprofile archive currently in the sync dir." },
];

const CURL = `export API=http://127.0.0.1:40326
export TOKEN=<copy it from the API page>

# create a profile from a fresh fingerprint
curl -s -X POST "$API/profiles" \\
  -H "Authorization: Bearer $TOKEN" \\
  -H "Content-Type: application/json" \\
  -d '{"name":"shop-1"}'

# launch it — the reply carries the CDP WebSocket URL
curl -s -X POST "$API/profiles/<id>/start" \\
  -H "Authorization: Bearer $TOKEN"`;

const PY = `import json, urllib.request

API   = "http://127.0.0.1:40326"
TOKEN = "<copy it from the API page>"

def call(method, path, body=None):
    req = urllib.request.Request(
        API + path, method=method,
        data=json.dumps(body).encode() if body is not None else None,
        headers={"Authorization": f"Bearer {TOKEN}",
                 "Content-Type": "application/json"},
    )
    with urllib.request.urlopen(req) as r:
        return json.load(r)

p  = call("POST", "/profiles", {"name": "shop-1"})
ws = call("POST", f"/profiles/{p['id']}/start")
print(ws["cdp"])   # ws://127.0.0.1:... → page.context().browser

# connect with a stealth Playwright build; the browser is already running,
# so connect_over_cdp never downloads its own Chromium.
from patchright.sync_api import sync_playwright
with sync_playwright() as pw:
    browser = pw.chromium.connect_over_cdp(ws["cdp"])
    page = browser.contexts[0].pages[0]
    page.goto("https://example.com")`;

const MCP_JSON = `{
  "mcpServers": {
    "forxybrowser": {
      "command": "node",
      "args": ["<install path>/index.js"],
      "env": {
        "FORXY_API": "http://127.0.0.1:<port>",
        "FORXY_TOKEN": "<token>"
      }
    }
  }
}`;

export function ApiDocs({ open, onClose }: { open: boolean; onClose: () => void }) {
  const t = useT();
  return (
    <DialogModal
      open={open}
      onClose={onClose}
      title={t("API reference")}
      subtitle={t("Bundled with the app, so it always matches this build.")}
      hideFooter
      maxWidthClassName="w-[900px] max-w-[calc(100vw-2rem)]"
      bodyClassName="max-h-[calc(100vh-11rem)] overflow-y-auto px-4 pb-5 pt-1"
    >
      <Section title={t("What this is")}>
        <P>
          {t("A local HTTP API for scripting the launcher: create, configure, launch and close profiles, and get back the CDP WebSocket URL of the browser it started. It binds 127.0.0.1 only — nothing on the network can reach it — and every call carries the Bearer token below.")}
        </P>
        <P>
          {t("The same API backs the AI gateway (POST /v1/chat/completions) and the bundled MCP server, so anything an AI client can do, a script can do too.")}
        </P>
      </Section>

      <Section title={t("Authentication")}>
        <P>
          {t("Send the token on every call except /health:")}
        </P>
        <Code>{`Authorization: Bearer <token>`}</Code>
        <P>
          {t("Copy it from the API page. Regenerating it invalidates the old one immediately — anything already using it (scripts, MCP clients, AI clients) must be updated.")}
        </P>
      </Section>

      <Section title={t("Profiles and the browser")}>
        <Endpoints rows={PROFILE_ROWS} />
      </Section>

      <Section title={t("Library, proxies, folders, trash")}>
        <Endpoints rows={LIBRARY_ROWS} />
      </Section>

      <Section title={t("Projects (shared cache)")}>
        <Endpoints rows={PROJECT_ROWS} />
        <P>
          {t("A project groups batch profiles behind one shared HTTP disk cache: public CDN assets (chatgpt.com/cdn/assets JS/CSS) download once per shard and are reused across profiles. Creating a profile with project_id joins that project; project_id or project_name auto-creates the project when it does not exist (idempotent — resending the same id renews its TTL). Auto-created projects default to ttl_seconds = 1800 (30 min) and are deleted together with their cache when they stay unused past the TTL; 0 keeps them forever. Deleting a project is also available to Agents via the projects_delete tool.")}
        </P>
      </Section>

      <Section title={t("Data assets & backup")}>
        <Endpoints rows={DATA_ROWS} />
        <P>
          {t("A profile export (.fxprofile) carries the fingerprint config, kept user-data and a plaintext cookie snapshot, so it can move to another machine (cookies are re-encrypted on import there). A backup packs every profile plus the fingerprint library and launcher config into one file and restores without ever clobbering local state — same id/name means \"skip\". The sync directory is a folder where on-demand .fxprofile exports land and are imported from, which also serves as a poor-man's cross-machine transfer.")}
        </P>
      </Section>

      <Section title={t("Scheduled tasks")}>
        <Endpoints rows={SCHEDULE_ROWS} />
        <P>
          {t("Each trigger runs the cookies robot on every selected profile, reading that profile's own robot.json (scroll speed, dwell, no-images / no-videos, headless). Batch start lets you fan out to up to 8 profiles with a concurrency cap, a per-slot stagger and automatic retries.")}
        </P>
      </Section>

      <Section title={t("Health and the AI gateway")}>
        <Endpoints
          rows={[
            { m: "GET", p: "/health", d: "Liveness check. The one call needing no token." },
            { m: "POST", p: "/v1/chat/completions", d: "OpenAI-compatible chat endpoint." },
          ]}
        />
      </Section>

      <Section title={t("Quick start (curl)")}>
        <Code>{CURL}</Code>
      </Section>

      <Section title={t("Quick start (Python)")}>
        <Code>{PY}</Code>
      </Section>

      <Section title={t("Driving the browser")}>
        <P>
          {t("start returns a CDP WebSocket URL. Connect to it with Playwright or its stealth fork patchright via connect_over_cdp — the browser and its fingerprint are already running, so nothing is downloaded and the fingerprint stays exactly the one the profile carries.")}
        </P>
      </Section>

      <Section title={t("MCP server")}>
        <P>
          {t("Install it from the API page and paste this into your client (Claude Desktop, Cursor, …). Tools cover the profile lifecycle, proxies, fingerprints and CDP page automation.")}
        </P>
        <Code>{MCP_JSON}</Code>
      </Section>

      <Section title={t("Status codes")}>
        <Endpoints
          rows={[
            { m: "GET", p: "400", d: "Malformed body or missing field." },
            { m: "GET", p: "401", d: "Missing or stale Bearer token." },
            { m: "GET", p: "404", d: "No such profile, proxy or fingerprint." },
            { m: "GET", p: "409", d: "The profile is already running (or already stopped)." },
            { m: "GET", p: "502", d: "The engine or an upstream gateway call failed." },
          ]}
        />
      </Section>
    </DialogModal>
  );
}
