import { invoke } from "@tauri-apps/api/core";
import type { Settings, ApiInfo, DataRootInfo, McpInstall, WebhookSettings, WebhookTestResult, AiGatewayTestResult, SystemProxyGeo, AgentDoc, AgentDocList, ApiKey, ApiKeyPatch, ApiKeyWithSecret } from "./types";

export const settingsGet = () => invoke<Settings>("settings_get");
export const settingsSave = (value: Settings) => invoke("settings_save", { value });
/** Probe the AI gateway upstream: latency + model ids from `GET /models`.
 *  Empty strings mean "use the saved setting" (same rule as settings_save). */
export const aiGatewayTest = (baseUrl: string, apiKey: string) =>
  invoke<AiGatewayTestResult>("ai_gateway_test", { baseUrl, apiKey });
/** Send a real test POST with the given webhook config; reports HTTP status. */
export const webhookTest = (cfg: WebhookSettings, event: string) =>
  invoke<WebhookTestResult>("webhook_test", { cfg, event });
/** The OS-level proxy right now, e.g. "127.0.0.1:7890" — null when none. */
export const systemProxyDetect = () => invoke<string | null>("system_proxy_detect");
/** Exit IP/location when traffic leaves the OS proxy; errors describe why. */
export const systemProxyGeo = () => invoke<SystemProxyGeo>("system_proxy_geo");
export const apiInfo = () => invoke<ApiInfo>("api_info");
export const apiRegenerateToken = () => invoke<ApiInfo>("api_regenerate_token");
export const mcpDownload = (dir: string) => invoke<string>("mcp_download", { dir });
/** Install the MCP server shipped inside the app; returns its path + a client config. */
export const mcpInstall = () => invoke<McpInstall>("mcp_install");


// ---- Data assets: one-file backup + backup/sync directory ----

export const backupCreate = (path: string) =>
  invoke<import("./types").BackupManifest>("backup_create", { path });
export const backupRestore = (path: string) =>
  invoke<import("./types").RestoreReport>("backup_restore", { path });
export const syncDirGet = () => invoke<string | null>("sync_dir_get");
export const syncDirSet = (path: string | null) => invoke<void>("sync_dir_set", { path });
export const syncDirScan = () => invoke<import("./types").SyncArchiveInfo[]>("sync_dir_scan");
export const syncDirImport = () => invoke<import("./types").ImportResultItem[]>("sync_dir_import");
export const backupToSyncDir = (profileIds: string[]) =>
  invoke<import("./types").ExportManifest[]>("backup_to_sync_dir", { profileIds });

export const dataRootGet = () => invoke<DataRootInfo>("data_root_get");
export const docsList = () => invoke<AgentDocList>("docs_list");
/** Create or update an imported document (id omitted/empty = create). */
export const docsAdd = (input: {
  title: string;
  category?: string;
  tags?: string[];
  content: string;
  id?: string;
}) =>
  invoke<AgentDoc>("docs_add", {
    title: input.title,
    category: input.category ?? "",
    tags: input.tags ?? [],
    content: input.content,
    id: input.id ?? "",
  });
export const docsRemove = (id: string) => invoke<boolean>("docs_remove", { id });
/** Pick a local text/markdown file and read it (file import in settings). */
export const docsPickAndReadFile = async () => {
  const { open } = await import("@tauri-apps/plugin-dialog");
  const picked = await open({
    multiple: false,
    filters: [
      { name: "Docs", extensions: ["md", "mdx", "txt", "markdown"] },
      { name: "All", extensions: ["*"] },
    ],
  });
  if (typeof picked !== "string") return null;
  const content = await invoke<string>("read_text_file", { path: picked });
  return { path: picked, content };
};


/** Moves the data; progress arrives as `data-migration` events. */
export const dataRootMigrate = (path: string) => invoke<number>("data_root_migrate", { path });

// ---- API Key 管理 (long-lived scoped keys) ----

export const apiKeysList = () => invoke<ApiKey[]>("api_keys_list");
export const apiKeysCreate = (input: {
  name: string;
  permissions?: string[];
  project_id?: string | null;
  expires_in_secs?: number | null;
}) =>
  invoke<ApiKeyWithSecret>("api_keys_create", {
    name: input.name,
    permissions: input.permissions ?? [],
    project_id: input.project_id ?? null,
    expires_in_secs: input.expires_in_secs ?? null,
  });
/** `undefined` in the patch keeps the value; explicit `null` clears it. */
export const apiKeysUpdate = (id: string, patch: ApiKeyPatch) =>
  invoke<ApiKey>("api_keys_update", {
    id,
    name: patch.name ?? null,
    permissions: patch.permissions ?? null,
    project_id: patch.project_id !== undefined ? patch.project_id : undefined,
    expires_at: patch.expires_at !== undefined ? patch.expires_at : undefined,
    enabled: patch.enabled ?? null,
  });
export const apiKeysDelete = (id: string) => invoke<boolean>("api_keys_delete", { id });
export const apiKeysRotate = (id: string) => invoke<ApiKeyWithSecret>("api_keys_rotate", { id });
