import { invoke } from "@tauri-apps/api/core";
import type { Settings, ApiInfo, DataRootInfo, McpInstall } from "./types";

export const settingsGet = () => invoke<Settings>("settings_get");
export const settingsSave = (value: Settings) => invoke("settings_save", { value });
/** The OS-level proxy right now, e.g. "127.0.0.1:7890" — null when none. */
export const systemProxyDetect = () => invoke<string | null>("system_proxy_detect");
export const apiInfo = () => invoke<ApiInfo>("api_info");
export const apiRegenerateToken = () => invoke<ApiInfo>("api_regenerate_token");
export const mcpDownload = (dir: string) => invoke<string>("mcp_download", { dir });
/** Install the MCP server shipped inside the app; returns its path + a client config. */
export const mcpInstall = () => invoke<McpInstall>("mcp_install");

export const dataRootGet = () => invoke<DataRootInfo>("data_root_get");
/** Moves the data; progress arrives as `data-migration` events. */
export const dataRootMigrate = (path: string) => invoke<number>("data_root_migrate", { path });
