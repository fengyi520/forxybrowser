/// 内置 AI 助手的内容块（文本 / 图片）与附件处理 —— 纯逻辑，便于单测
/// （vitest 跑在 node 环境，没有 DOM/canvas，所以缩放那部分单独放 downscale.ts）。
///
/// 背景：agent 后端走 OpenAI chat-completions，图片只能以 `image_url` 内容块
/// 存在；`role:"tool"` 的 content 只能是字符串，所以工具产出的图片由后端另起
/// 一条 user 消息回灌（见 src-tauri/src/agent_media.rs）。

export type AgentRole = "user" | "assistant" | "system";

export type AgentTextPart = { type: "text"; text: string };
export type AgentImagePart = { type: "image_url"; image_url: { url: string } };
export type AgentContentPart = AgentTextPart | AgentImagePart;
/// 普通消息是字符串；带附件时才是内容块数组（后端两种都接受）。
export type AgentContent = string | AgentContentPart[];

export type AgentMessage = {
  role: AgentRole;
  content: AgentContent;
};

/// 一条消息最多几张图（后端 agent_media::MAX_IMAGES_PER_MESSAGE 同值）。
export const MAX_ATTACHMENTS = 4;
/// 单张 data URL 的字符上限（后端 agent_media::MAX_IMAGE_URL_CHARS 同值）。
export const MAX_IMAGE_URL_CHARS = 5_600_000;
/// 文本附件内联进 prompt 的字符上限（超出截断并注明）。
export const MAX_TEXT_CHARS = 60_000;
/// 缩放后图片的最长边（视觉模型的有效分辨率上限附近，再大只是烧 token）。
export const MAX_IMAGE_SIDE = 1568;

export type Attachment = {
  kind: "image" | "text";
  /** 文件名（展示与文本附件的标题）。 */
  name: string;
  /** kind=image：`data:image/...;base64,...`。 */
  dataUrl?: string;
  /** kind=text：文件内容。 */
  text?: string;
  /** 原始字节数（展示用）。 */
  bytes: number;
};

/// 文本附件拼成一段带标题的文本块；超长截断（并明确写出截断了多少）。
export function textAttachmentBlock(name: string, bytes: number, text: string): string {
  const chars = [...text];
  const truncated = chars.length > MAX_TEXT_CHARS;
  const body = truncated ? chars.slice(0, MAX_TEXT_CHARS).join("") : text;
  const head = `【附件 ${name}（${formatBytes(bytes)}）】`;
  const tail = truncated
    ? `\n…（已截断，原文件 ${chars.length} 字符，只保留前 ${MAX_TEXT_CHARS} 字符）`
    : "";
  return `${head}\n\`\`\`\n${body}\n\`\`\`${tail}`;
}

function attachmentPart(a: Attachment): AgentContentPart | null {
  if (a.kind === "image") {
    if (!a.dataUrl) return null;
    return { type: "image_url", image_url: { url: a.dataUrl } };
  }
  if (typeof a.text !== "string") return null;
  return { type: "text", text: textAttachmentBlock(a.name, a.bytes, a.text) };
}

/// 组装一条 user 消息的 content：只有纯文本时返回字符串（历史/兼容性最好），
/// 带附件时返回内容块数组（顺序：附件文本块 → 用户文字 → 图片，图片放最后是
/// 视觉模型的常见偏好）。
export function buildUserContent(text: string, attachments: Attachment[] = []): AgentContent {
  const parts: AgentContentPart[] = [];
  const used = attachments.slice(0, MAX_ATTACHMENTS);
  for (const a of used) {
    if (a.kind !== "text") continue;
    const p = attachmentPart(a);
    if (p) parts.push(p);
  }
  const trimmed = text.trim();
  if (trimmed) parts.push({ type: "text", text: trimmed });
  let images = 0;
  for (const a of used) {
    if (a.kind !== "image") continue;
    const p = attachmentPart(a);
    if (p) {
      parts.push(p);
      images += 1;
    }
  }
  if (parts.length === 0) return trimmed;
  if (images === 0 && parts.length === 1 && parts[0].type === "text") {
    return parts[0].text;
  }
  return parts;
}

/// 取消息的可读文本（列表标题、确认判断、UI 渲染都走它）。
export function messageText(content: AgentContent | undefined | null): string {
  if (content == null) return "";
  if (typeof content === "string") return content;
  return content
    .map((p) => (p.type === "text" ? p.text : ""))
    .filter((t) => t.trim().length > 0)
    .join("\n");
}

/// 消息里的图片地址（渲染用）。
export function messageImageUrls(content: AgentContent | undefined | null): string[] {
  if (content == null || typeof content === "string") return [];
  return content.filter((p): p is AgentImagePart => p.type === "image_url").map((p) => p.image_url.url);
}

/// 消息是否带图（渲染分支用）。
export function hasImages(content: AgentContent | undefined | null): boolean {
  return messageImageUrls(content).length > 0;
}

/// 人类可读的字节数。
export function formatBytes(n: number): string {
  if (!Number.isFinite(n) || n < 0) return "0 B";
  if (n < 1024) return `${n} B`;
  if (n < 1024 * 1024) return `${(n / 1024).toFixed(1)} KB`;
  return `${(n / 1024 / 1024).toFixed(2)} MB`;
}

/// base64 字符数 → 原始字节数（data URL 长度换算，估算用）。
export function base64Bytes(chars: number): number {
  return Math.floor((chars * 3) / 4);
}

/// data URL 是否超出后端接受的上限。
export function imageTooLarge(dataUrl: string): boolean {
  return dataUrl.length > MAX_IMAGE_URL_CHARS;
}
