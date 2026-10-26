import { invoke } from "@tauri-apps/api/core";
import { save as saveDialog } from "@tauri-apps/plugin-dialog";

// Host OS of the launcher window (never spoofed) — drives default OS tab + titlebar.
export function detectHostOs(): "macOS" | "Windows" | "Linux" {
  const ua = navigator.userAgent;
  if (/Windows/i.test(ua)) return "Windows";
  if (/Macintosh|Mac OS X/i.test(ua)) return "macOS";
  if (/Linux|X11|CrOS/i.test(ua)) return "Linux";
  return "macOS";
}

export const HOST_OS = detectHostOs();

/// "@1700000000" → "May 26, 14:30" (UTC for cross-timezone consistency).
export function fmtTs(stamp: string): string {
  if (!stamp.startsWith("@")) return stamp;
  const n = parseInt(stamp.slice(1), 10);
  if (!Number.isFinite(n)) return stamp;
  const d = new Date(n * 1000);
  return d.toLocaleString(undefined, { month: "short", day: "numeric", hour: "2-digit", minute: "2-digit" });
}

/// Format ms uptime as "1h 23m" / "12m 30s" / "45s".
export function fmtUptime(ms: number): string {
  const s = Math.max(0, Math.floor(ms / 1000));
  const h = Math.floor(s / 3600);
  const m = Math.floor((s % 3600) / 60);
  const sec = s % 60;
  if (h > 0) return `${h}h ${m}m`;
  if (m > 0) return `${m}m ${sec.toString().padStart(2, "0")}s`;
  return `${sec}s`;
}

/// Byte count as "4.2 MB". Base 1024, which is what a file manager shows.
export function fmtBytes(n: number): string {
  if (!Number.isFinite(n) || n <= 0) return "0 B";
  const units = ["B", "KB", "MB", "GB", "TB"];
  const i = Math.min(units.length - 1, Math.floor(Math.log(n) / Math.log(1024)));
  const v = n / 1024 ** i;
  return `${v >= 100 || i === 0 ? Math.round(v) : v.toFixed(1)} ${units[i]}`;
}

/// Whole days from now until a unix-second instant; 0 once it has passed.
export function daysUntil(unixSecs: number): number {
  return Math.max(0, Math.ceil((unixSecs * 1000 - Date.now()) / 86_400_000));
}

// No repo/docs URLs are configured yet: keep `withUtm` as a passthrough so
// callers that still reference it keep working once a real URL is set.
export const withUtm = (url: string) => url;

/// Build accept-language chain (primary → base → English fallback).
export function deriveAcceptLanguage(loc: string): string {
  if (!loc) return "en-US,en;q=0.9";
  const base = loc.split("-")[0];
  if (loc === "en-US") return "en-US,en;q=0.9";
  return `${loc},${base};q=0.9,en-US;q=0.8,en;q=0.7`;
}

export function deriveLanguagesArray(loc: string): string[] {
  if (!loc) return ["en-US", "en"];
  const base = loc.split("-")[0];
  if (loc === "en-US") return ["en-US", "en"];
  return [loc, base, "en-US", "en"];
}

// 12-char lowercase alnum sticky-session id for rotating residential proxies.
export const randSid = () => {
  const a = "abcdefghijklmnopqrstuvwxyz0123456789";
  let s = "";
  for (let i = 0; i < 12; i++) s += a[Math.floor(Math.random() * a.length)];
  return s;
};

export const fmtCents = (c: number) => `$${(Number(c || 0) / 100).toFixed(2)}`;

export const fmtGB = (bytes: number) => {
  const gb = Number(bytes || 0) / 1024 ** 3;
  return `${gb >= 100 ? gb.toFixed(0) : gb.toFixed(2)} GB`;
};

export const isDcIsp = (name: string) => /datacenter|isp/i.test(name);

/// available-count product code for a base product name.
export const availCode = (name: string) => (/datacenter/i.test(name) ? "dc" : /isp/i.test(name) ? "isp" : "");

export const readTextFile = (path: string) => invoke<string>("read_text_file", { path });

/** 内置 AI 助手的附件读取：图片回来是 base64（前端再缩放），文本回来是内容。
 *  与 readTextFile 分开——那个只认 .json/.txt/.md/.mdx/.markdown/.csv（导入
 *  路径专用），这个覆盖图片与常见文本/代码文件，尺寸上限也由后端卡死。 */
export type AgentAttachmentFile = {
  kind: "image" | "text";
  mime: string;
  name: string;
  bytes: number;
  base64?: string;
  text?: string;
};
export const readAgentAttachment = (path: string) =>
  invoke<AgentAttachmentFile>("read_agent_attachment", { path });

export type SaveFileFilter = { name: string; extensions: string[] };

/// Save dialog + Rust-side file write — the one true path for every "export"
/// in the app. The Tauri WebView silently drops browser-style blob downloads
/// (`<a download>` + createObjectURL never lands on disk), so exports must go
/// through the native save dialog and the `write_text_file` command instead.
/// Returns false when the user cancelled the dialog.
export async function saveTextAs(
  defaultPath: string,
  contents: string,
  filters?: SaveFileFilter[],
): Promise<boolean> {
  const path = await saveDialog({ defaultPath, filters });
  if (typeof path !== "string") return false;
  await invoke<number>("write_text_file", { path, contents });
  return true;
}
