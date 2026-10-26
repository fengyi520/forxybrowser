import { invoke, Channel } from "@tauri-apps/api/core";

// 消息类型统一放在 media.ts：带附件的消息 content 是内容块数组
// （`{type:"image_url"}` / `{type:"text"}`），纯文本消息仍是字符串。
export type { AgentRole, AgentMessage, AgentContent, AgentContentPart } from "./media";
export type { Attachment } from "./media";
import type { AgentMessage } from "./media";

/** Mirrors the Rust-side `gateway_status()` value. */
export type AgentConfig = {
  configured: boolean;
  enabled: boolean;
  base_url: string;
  model: string;
  api_key_set: boolean;
};

/** One non-streaming chat turn; the gateway tool loop runs server-side and
 *  only the final assistant reply text is returned. Pass an optional
 *  `sessionId` to persist this turn into a multi-session (item 6). */
export const agentChat = (messages: AgentMessage[], sessionId?: string | null) =>
  invoke<string | null>("agent_chat", { messages, sessionId });

/** A chunk pushed over the Tauri channel while a chat turn streams.
 *  `type: "token"` is a content delta for the typewriter effect;
 *  `type: "progress"` reports tool-loop activity (tool name + status). */
export type AgentStreamEvent = {
  type: "token" | "progress";
  text: string;
  tool?: string;
  status?: "running" | "done" | "error" | "round";
};

/** Streaming chat turn: content deltas arrive on `onEvent` so the UI can
 *  render a typewriter effect; resolves with the final assistant content. */
/** Streaming chat turn: pass `sessionId` to persist history into that saved
 *  session (the backend strips the system prompt before storing). */
export const agentChatStream = (
  messages: AgentMessage[],
  sessionId: string | null | undefined,
  onEvent: (ev: AgentStreamEvent) => void,
) => {
  const channel = new Channel<AgentStreamEvent>();
  channel.onmessage = onEvent;
  return invoke<string | null>("agent_chat_stream", {
    messages,
    sessionId,
    onEvent: channel,
  });
};

/** Whether the AI gateway upstream is configured / enabled. */
export const agentConfig = () => invoke<AgentConfig>("agent_config");

/** Resolve a destructive-action confirmation parked by the Agent tool loop
 *  (atch_stop / stop_all): ok=true runs the action, false discards it. */
export const agentConfirm = (token: string, ok: boolean) =>
  invoke<any>("agent_confirm", { token, ok });

// ---- multi-session (item 6) ----

export type AgentSessionMeta = {
  id: string;
  name: string;
  scope: string;
  created_at: number;
  updated_at: number;
  message_count: number;
};

export type AgentSession = {
  id: string;
  name: string;
  scope: string;
  created_at?: number;
  updated_at?: number;
  message_count?: number;
  messages?: AgentMessage[];
};

export const agentSessions = () =>
  invoke<{ sessions: AgentSessionMeta[] }>("agent_sessions");

export const agentSessionCreate = (name?: string, scope?: string) =>
  invoke<{ session: AgentSession }>("agent_session_create", { name, scope });

export const agentSessionRename = (sessionId: string, name: string) =>
  invoke<{ session: AgentSession }>("agent_session_rename", { sessionId, name });

export const agentSessionDelete = (sessionId: string) =>
  invoke<{ deleted: boolean }>("agent_session_delete", { sessionId });

export const agentSessionMessages = (sessionId: string) =>
  invoke<{ session: AgentSession }>("agent_session_messages", { sessionId });
