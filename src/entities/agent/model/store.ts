import { create } from "zustand";
import { listen } from "@tauri-apps/api/event";
import {
  agentChatStream,
  agentConfirm,
  agentSessionCreate,
  agentSessionDelete,
  agentSessionMessages,
  agentSessionRename,
  agentSessions,
  type AgentMessage,
  type AgentSessionMeta,
} from "./api";

export type AgentConfirmReq = {
  token: string;
  action: string;
  message: string;
  danger?: boolean;
  resolve: (ok: boolean) => void;
};

/** Latest tool-loop activity streamed by `agent_chat_stream`: the round
 *  number or the tool currently running / done / errored. Rendered next to
 *  the thinking indicator while the turn is busy. */
export type AgentProgress = {
  tool?: string;
  status?: "running" | "done" | "error" | "round";
  text: string;
};

type AgentState = {
  messages: AgentMessage[];
  busy: boolean;
  error: string | null;
  /** A destructive action (batch_stop / stop_all) parked server-side and
   *  waiting for the user to approve it in the UI. */
  pendingConfirm: AgentConfirmReq | null;
  /** Latest tool-loop progress while a turn is streaming. */
  progress: AgentProgress | null;
  // ---- multi-session (item 6) ----
  /** Persisted chat sessions, newest first. */
  sessions: AgentSessionMeta[];
  /** The active session id; null = a fresh, unsaved chat. */
  activeSessionId: string | null;
  /** True while the session list / history is being loaded. */
  sessionsLoading: boolean;
  send: (text: string) => Promise<void>;
  reset: () => void;
  loadSessions: () => Promise<void>;
  createSession: (name?: string, scope?: string) => Promise<string | null>;
  selectSession: (id: string | null) => Promise<void>;
  renameSession: (id: string, name: string) => Promise<void>;
  deleteSession: (id: string) => Promise<void>;
};

/** Strip a `{"status":"awaiting_confirmation",...}` envelope out of a final
 *  reply so the raw JSON never shows in the bubble, returning the envelope
 *  (or null) so the UI can surface a confirm dialog from it. */
function extractConfirmEnvelope(input: string): {
  clean: string;
  env: { confirm_token: string; message: string } | null;
} {
  // Scan every brace-balanced JSON object in the reply and return the first
  // one that looks like the awaiting-confirmation envelope, so envelopes
  // embedded after other JSON (e.g. code samples) are still found.
  let searchFrom = 0;
  while (true) {
    const idx = input.indexOf("{", searchFrom);
    if (idx < 0) return { clean: input, env: null };
    let depth = 0;
    let inStr = false;
    let esc = false;
    let end = -1;
    for (let i = idx; i < input.length; i++) {
      const c = input[i];
      if (inStr) {
        if (esc) esc = false;
        else if (c === "\\") esc = true;
        else if (c === '"') inStr = false;
        continue;
      }
      if (c === '"') inStr = true;
      else if (c === "{") depth++;
      else if (c === "}") {
        depth--;
        if (depth === 0) {
          end = i;
          break;
        }
      }
    }
    if (end < 0) return { clean: input, env: null };
    const raw = input.slice(idx, end + 1);
    try {
      const parsed = JSON.parse(raw);
      if (parsed?.status === "awaiting_confirmation" && parsed?.confirm_token) {
        const clean = (input.slice(0, idx) + " " + input.slice(end + 1)).replace(/\s{2,}/g, " ").trim();
        return { clean, env: parsed as { confirm_token: string; message: string } };
      }
    } catch {
      /* not valid JSON — try the next candidate */
    }
    searchFrom = end + 1;
  }
}

/// Chat state for the built-in Agent page. Every `send` replays the full
/// history to the gateway, which appends tool results server-side, so the
/// model keeps context between turns. Replies stream in token-by-token so
/// the UI can render a typewriter effect.
export const useAgent = create<AgentState>((set, get) => ({
  messages: [],
  busy: false,
  error: null,
  pendingConfirm: null,
  progress: null,
  sessions: [],
  activeSessionId: null,
  sessionsLoading: false,
  reset: () =>
    set({
      messages: [],
      error: null,
      pendingConfirm: null,
      progress: null,
      activeSessionId: null,
    }),
  send: async (text) => {
    const trimmed = text.trim();
    if (!trimmed || get().busy) return;
    const userMsg: AgentMessage = { role: "user", content: trimmed };
    const history = [...get().messages, userMsg];
    const placeholder: AgentMessage = { role: "assistant", content: "" };
    set({ messages: [...history, placeholder], busy: true, error: null, progress: null });

    // First message in an unsaved "New chat": promote it to a real persisted
    // session so the conversation survives switching to another session,
    // creating a new one, or restarting the app. The backend only persists
    // turns that carry a session id.
    let sessionId = get().activeSessionId;
    if (!sessionId) {
      try {
        const { session } = await agentSessionCreate();
        sessionId = session.id;
        set({ activeSessionId: session.id, error: null });
        void get().loadSessions();
      } catch {
        // Best-effort persistence: still let the turn run unsaved when the
        // session create fails.
        sessionId = null;
      }
    }

    try {
      const reply = await agentChatStream(history, sessionId, (ev) => {
        if (ev.type === "progress") {
          // Tool-loop activity: update the indicator, never append to the
          // assistant bubble. The next token / final reply keeps the bubble
          // clean.
          set({ progress: { tool: ev.tool, status: ev.status, text: ev.text } });
          return;
        }
        if (ev.type === "token" && ev.text) {
          set((st) => {
            const msgs = [...st.messages];
            const last = msgs[msgs.length - 1];
            if (last && last.role === "assistant") {
              msgs[msgs.length - 1] = { ...last, content: last.content + ev.text };
              return { messages: msgs };
            }
            return {};
          });
        }
      });
      const partial = get().messages[get().messages.length - 1];
      const content =
        typeof reply === "string" && reply.trim()
          ? reply
          : partial && partial.role === "assistant" && partial.content
            ? partial.content
            : "No reply.";
      const { clean, env } = extractConfirmEnvelope(content);
      // The backend emits `agent-confirm` while the turn streams, so the
      // dialog normally appears from the listener. The envelope extraction
      // above is a fallback for when the event listener is unavailable.
      if (env && !get().pendingConfirm) {
        set({
          messages: [...get().messages.slice(0, -1), { role: "assistant", content: clean }],
          busy: false,
          progress: null,
          pendingConfirm: {
            token: env.confirm_token,
            action: "agent_tool",
            message: env.message ?? "This action needs your confirmation.",
            resolve: (ok) => void agentConfirm(env.confirm_token, ok),
          },
        });
        return;
      }
      set((st) => {
        const msgs = [...st.messages];
        msgs[msgs.length - 1] = { role: "assistant", content: clean };
        return { messages: msgs, busy: false, progress: null };
      });
      // The turn updated the session; refresh the sidebar metadata.
      if (sessionId) void get().loadSessions();
    } catch (e) {
      const msg = e instanceof Error ? e.message : String(e);
      set((st) => ({
        busy: false,
        error: msg,
        progress: null,
        messages: st.messages.filter(
          (m) => !(m.role === "assistant" && m.content === ""),
        ),
      }));
    }
  },
  loadSessions: async () => {
    try {
      const { sessions } = await agentSessions();
      set({ sessions, sessionsLoading: false });
    } catch (e) {
      set({
        sessionsLoading: false,
        error: e instanceof Error ? e.message : String(e),
      });
    }
  },
  createSession: async (name = "New chat", scope = "") => {
    try {
      const { session } = await agentSessionCreate(name, scope);
      set({ activeSessionId: session.id, messages: [], error: null });
      await get().loadSessions();
      return session.id;
    } catch (e) {
      set({ error: e instanceof Error ? e.message : String(e) });
      return null;
    }
  },
  selectSession: async (id) => {
    if (id === null) {
      // Fresh chat that is not persisted anywhere.
      set({ activeSessionId: null, messages: [], error: null });
      return;
    }
    set({ sessionsLoading: true, error: null });
    try {
      const { session } = await agentSessionMessages(id);
      set({
        activeSessionId: id,
        messages: session.messages ?? [],
        sessionsLoading: false,
      });
    } catch (e) {
      set({
        sessionsLoading: false,
        error: e instanceof Error ? e.message : String(e),
      });
    }
  },
  renameSession: async (id, name) => {
    try {
      await agentSessionRename(id, name);
      await get().loadSessions();
    } catch (e) {
      set({ error: e instanceof Error ? e.message : String(e) });
    }
  },
  deleteSession: async (id) => {
    try {
      await agentSessionDelete(id);
      const wasActive = get().activeSessionId === id;
      set((st) => ({
        sessions: st.sessions.filter((s) => s.id !== id),
        ...(wasActive ? { activeSessionId: null, messages: [] } : {}),
      }));
    } catch (e) {
      set({ error: e instanceof Error ? e.message : String(e) });
    }
  },
}));

// ---- destructive-action confirmation (server-emitted) ----
// The gateway parks batch_stop / stop_all and emits `agent-confirm` on the
// main window; hook that event to a modal backed by the agent_confirm
// command. The user's choice runs or discards the parked action, then the
// result is appended to the chat as a short note.
void listen<{
  token: string;
  action: string;
  message: string;
  danger?: boolean;
}>("agent-confirm", (ev) => {
  const { token, action, message, danger } = ev.payload;
  useAgent.setState({
    pendingConfirm: {
      token,
      action,
      message,
      danger,
      resolve: (ok) => {
        useAgent.setState({ pendingConfirm: null });
        void agentConfirm(token, ok)
          .then((res) => {
            const executed = res?.executed === true;
            if (ok && executed) {
              // Tell the model the user approved so it re-checks state and
              // reports the outcome as a normal assistant reply.
              void useAgent.getState().send(
                `[system] The user confirmed the ${action} action in the app and it has been executed. Re-check the current state (e.g. list_running / list_schedules) and summarize the result for the user.`,
              );
            } else {
              const note =
                ok && !executed
                  ? `ℹ️ Skipped: ${action} (no pending request on the server)`
                  : `⛔ Declined: ${action}`;
              useAgent.setState((st) => ({
                busy: false,
                messages: [...st.messages, { role: "assistant", content: note }],
              }));
            }
          })
          .catch((e) =>
            useAgent.setState({ error: e instanceof Error ? e.message : String(e) }),
          );
      },
    },
  });
});