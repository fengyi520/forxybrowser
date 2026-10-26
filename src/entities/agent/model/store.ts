import { create } from "zustand";
import { listen } from "@tauri-apps/api/event";
import { buildUserContent, messageText, type Attachment } from "./media";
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
  /** The chat session that raised this confirmation; the decline note is
   *  appended to that session's history so it never lands in another
   *  conversation. */
  sessionId?: string | null;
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
  /** Derived view of the ACTIVE session: committed history plus the
   *  in-flight assistant draft ("" while a turn is starting). Kept in sync
   *  with `messagesBySession` / `draftsBySession` by `applyAgentView`. */
  messages: AgentMessage[];
  /** True while ANY turn streams (global gate — one turn at a time). */
  busy: boolean;
  error: string | null;
  /** A destructive action (batch_stop / stop_all) parked server-side and
   *  waiting for the user to approve it in the UI. */
  pendingConfirm: AgentConfirmReq | null;
  /** Tool-loop progress of the ACTIVE session (derived view). */
  progress: AgentProgress | null;
  // ---- multi-session (item 6) ----
  /** Persisted chat sessions, newest first. */
  sessions: AgentSessionMeta[];
  /** The active session id; null = a fresh, unsaved chat. */
  activeSessionId: string | null;
  /** True while the session list / history is being loaded. */
  sessionsLoading: boolean;
  // ---- per-session state (source of truth) ----
  /** Committed message history per session id ("" = the fresh unsaved chat).
   *  Switching sessions never mutates another session's array. */
  messagesBySession: Record<string, AgentMessage[]>;
  /** In-flight assistant text per session; a key exists while a turn streams
   *  on that session, so switching away mid-reply keeps the draft alive. */
  draftsBySession: Record<string, string>;
  /** Latest tool-loop progress per session (present while that turn runs). */
  progressBySession: Record<string, AgentProgress | null>;
  /** The session owning the current in-flight turn (null = idle). */
  turnSessionId: string | null;

  send: (
    text: string,
    opts?: { history?: AgentMessage[]; attachments?: Attachment[] },
  ) => Promise<void>;
  /** Last user message whose turn failed (network / upstream error), for
   *  the UI's one-click retry. Cleared on the next successful send. */
  retryable: { sessionId: string | null; text: string } | null;

  retryLast: () => Promise<void>;
  reset: () => void;
  loadSessions: () => Promise<void>;
  createSession: (name?: string, scope?: string) => Promise<string | null>;
  selectSession: (id: string | null) => Promise<void>;
  renameSession: (id: string, name: string) => Promise<void>;
  deleteSession: (id: string) => Promise<void>;
};

/** Guard against out-of-order async responses in `selectSession`: a newer
 *  click supersedes any earlier in-flight fetch. */
let selectSeq = 0;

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

/** Re-compose the derived view fields (`messages`, `busy`, `progress`) from
 *  the per-session maps, so the Agent page keeps reading the same top-level
 *  fields while sessions / drafts change underneath. */
function applyAgentView() {
  const st = useAgent.getState();
  const key = st.activeSessionId ?? "";
  const base = st.messagesBySession[key] ?? [];
  const draft = st.draftsBySession[key];
  useAgent.setState({
    messages:
      draft === undefined
        ? base
        : [...base, { role: "assistant" as const, content: draft }],
    busy: st.turnSessionId !== null,
    progress: st.progressBySession[key] ?? null,
  });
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
  messagesBySession: {},
  draftsBySession: {},
  progressBySession: {},
  turnSessionId: null,
  retryable: null,

  reset: () => {
    // Drop back to a fresh, unsaved chat. Saved conversations are untouched;
    // an in-flight turn on a saved session keeps streaming into its own draft
    // (persisted on completion). A fresh-chat turn is abandoned.
    const st = get();
    const freshTurn = st.turnSessionId === null || st.turnSessionId === "";
    set((s) => {
      const messages = { ...s.messagesBySession };
      delete messages[""];
      const drafts = { ...s.draftsBySession };
      if (freshTurn) delete drafts[""];
      const progress = { ...s.progressBySession };
      if (st.turnSessionId === "") progress[""] = null;
      return {
        messagesBySession: messages,
        draftsBySession: drafts,
        progressBySession: progress,
        activeSessionId: null,
        pendingConfirm: null,
        error: null,
        ...(st.turnSessionId === "" ? { turnSessionId: null } : {}),
      };
    });
    applyAgentView();
  },

  send: async (text, opts?: { history?: AgentMessage[]; attachments?: Attachment[] }) => {
    const trimmed = text.trim();
    const attachments = opts?.attachments ?? [];
    // 只有附件没有文字也是合法的一轮（"这张图是什么？"可以直接只发图）。
    if ((!trimmed && attachments.length === 0) || get().turnSessionId) return;
    const userMsg: AgentMessage = {
      role: "user",
      content: buildUserContent(trimmed, attachments),
    };
    // One-click retry passes the committed history (already contains the failed
    // user message) so the user text is not appended twice.
    const history = opts?.history ?? [...get().messages, userMsg];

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
    const key = sessionId ?? "";

    // Stage the turn per-session, never into the shared view: tokens land in
    // `draftsBySession[key]`, so switching sessions mid-reply cannot mix two
    // conversations, and the draft survives until the turn completes.
    set((s) => ({
      messagesBySession: {
        ...s.messagesBySession,
        [key]: opts?.history ? history : [...(s.messagesBySession[key] ?? []), userMsg],
      },
      draftsBySession: { ...s.draftsBySession, [key]: "" },
      progressBySession: { ...s.progressBySession, [key]: null },
      turnSessionId: sessionId,
      error: null,
    }));
    applyAgentView();

    try {
      const reply = await agentChatStream(history, sessionId, (ev) => {
        // This callback belongs to the turn captured at send time. If the UI
        // has since switched sessions, only this session's draft is touched —
        // the other conversation's view stays untouched.
        if (get().turnSessionId !== sessionId) return;
        if (ev.type === "progress") {
          set((s) => ({
            progressBySession: {
              ...s.progressBySession,
              [key]: { tool: ev.tool, status: ev.status, text: ev.text },
            },
          }));
          applyAgentView();
          return;
        }
        if (ev.type === "token" && ev.text) {
          set((s) => ({
            draftsBySession: {
              ...s.draftsBySession,
              [key]: (s.draftsBySession[key] ?? "") + ev.text,
            },
          }));
          applyAgentView();
        }
      });

      const partial = get().messagesBySession[key]?.at(-1);
      const partialText = partial?.role === "assistant" ? messageText(partial.content) : "";
      const content =
        typeof reply === "string" && reply.trim()
          ? reply
          : partialText || "No reply.";
      const { clean, env } = extractConfirmEnvelope(content);

      set((s) => {
        const list = s.messagesBySession[key] ?? [];
        const drafts = { ...s.draftsBySession };
        delete drafts[key];
        const progress = { ...s.progressBySession, [key]: null };
        return {
          messagesBySession: {
            ...s.messagesBySession,
            [key]: [...list, { role: "assistant", content: clean }],
          },
          draftsBySession: drafts,
          progressBySession: progress,
          turnSessionId: null,
          retryable: null,
          // The backend normally emits `agent-confirm` while the turn streams
          // (listener below); this envelope extraction is a fallback for when
          // that event is unavailable.
          ...(env && !s.pendingConfirm
            ? {
                pendingConfirm: {
                  token: env.confirm_token,
                  action: "agent_tool",
                  message: env.message ?? "This action needs your confirmation.",
                  sessionId,
                  resolve: (ok) => void agentConfirm(env.confirm_token, ok),
                } satisfies AgentConfirmReq,
              }
            : {}),
        };
      });
      applyAgentView();
      // The turn updated the session; refresh the sidebar metadata.
      if (sessionId) void get().loadSessions();
    } catch (e) {
      const msg = e instanceof Error ? e.message : String(e);
      set((s) => {
        const drafts = { ...s.draftsBySession };
        delete drafts[key];
        const progress = { ...s.progressBySession, [key]: null };
        return {
          error: msg,
          draftsBySession: drafts,
          progressBySession: progress,
          turnSessionId: null,
          retryable: { sessionId, text: trimmed },
        };
      });
      applyAgentView();
    }
  },

  /** One-click retry from the error banner: re-send the last failed user
   *  message using the committed history for that session (the failed user
   *  turn is already in `messagesBySession`, so no duplicate is appended). */
  retryLast: async () => {
    const st = get();
    if (!st.retryable || st.turnSessionId) return;
    const { sessionId, text } = st.retryable;
    const key = sessionId ?? "";
    const history = st.messagesBySession[key] ?? [];
    if (sessionId && st.activeSessionId !== sessionId) {
      await st.selectSession(sessionId);
    }
    const next = get();
    if (next.turnSessionId) return;
    await next.send(text, { history });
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
      set((s) => ({
        activeSessionId: session.id,
        error: null,
        messagesBySession: { ...s.messagesBySession, [session.id]: [] },
      }));
      await get().loadSessions();
      applyAgentView();
      return session.id;
    } catch (e) {
      set({ error: e instanceof Error ? e.message : String(e) });
      return null;
    }
  },

  selectSession: async (id) => {
    const seq = ++selectSeq;
    if (id === null) {
      // Fresh chat that is not persisted anywhere.
      if (seq !== selectSeq) return;
      set({ activeSessionId: null, error: null, sessionsLoading: false });
      applyAgentView();
      return;
    }
    // A turn is streaming on this exact session: its user message + draft live
    // in the local cache and the backend only persists completed rounds, so
    // fetching now would return a stale/empty file and hide the in-flight
    // reply. Trust the cache; the backend catches up when the turn completes.
    if (get().turnSessionId === id && get().draftsBySession[id] !== undefined) {
      if (seq !== selectSeq) return;
      set({ activeSessionId: id, error: null, sessionsLoading: false });
      applyAgentView();
      return;
    }
    set({ sessionsLoading: true, error: null });
    try {
      const { session } = await agentSessionMessages(id);
      if (seq !== selectSeq) return; // a newer click superseded this one
      set((s) => ({
        activeSessionId: id,
        sessionsLoading: false,
        messagesBySession: { ...s.messagesBySession, [id]: session.messages ?? [] },
      }));
    } catch (e) {
      if (seq !== selectSeq) return;
      set({
        sessionsLoading: false,
        error: e instanceof Error ? e.message : String(e),
      });
    }
    applyAgentView();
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
      set((s) => {
        const messages = { ...s.messagesBySession };
        delete messages[id];
        const drafts = { ...s.draftsBySession };
        delete drafts[id];
        const progress = { ...s.progressBySession };
        delete progress[id];
        return {
          sessions: s.sessions.filter((x) => x.id !== id),
          messagesBySession: messages,
          draftsBySession: drafts,
          progressBySession: progress,
          ...(wasActive ? { activeSessionId: null } : {}),
        };
      });
      // If the deleted session owned the in-flight turn, stop updating its
      // draft (the backend no-ops persisting into a deleted session).
      if (get().turnSessionId === id) set({ turnSessionId: null });
      applyAgentView();
    } catch (e) {
      set({ error: e instanceof Error ? e.message : String(e) });
    }
  },
}));

/** The confirmation dialog can be approved while the original turn is still
 *  streaming (the server parks the action during the tool loop and the model
 *  keeps generating its reply). `send` ignores input while a turn is busy, so
 *  calling it directly here would silently drop the follow-up and the chat
 *  would still show "please confirm in the app" even though the action ran.
 *  Wait for the turn to finish, then post the follow-up on the owning session
 *  (switching back to it if the user has moved to another chat). */
function sendAfterTurn(text: string, sessionId: string | null | undefined) {
  const deadline = Date.now() + 5 * 60_000;
  const arm = () => {
    if (!useAgent.getState().turnSessionId) {
      void (async () => {
        const st = useAgent.getState();
        if (sessionId && st.activeSessionId !== sessionId) {
          await st.selectSession(sessionId);
        }
        void useAgent.getState().send(text);
      })();
      return;
    }
    if (Date.now() > deadline) return;
    setTimeout(arm, 150);
  };
  arm();
}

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
  const sessionId = useAgent.getState().turnSessionId;
  useAgent.setState({
    pendingConfirm: {
      token,
      action,
      message,
      danger,
      sessionId,
      resolve: (ok) => {
        useAgent.setState({ pendingConfirm: null });
        void agentConfirm(token, ok)
          .then((res) => {
            const executed = res?.executed === true;
            if (ok && executed) {
              // Tell the model the user approved so it re-checks state and
              // reports the outcome as a normal assistant reply. Deferred so
              // approving mid-reply (while the turn still streams) does not
              // get dropped by `send`'s busy guard.
              sendAfterTurn(
                `[system] The user confirmed the ${action} action in the app and it has been executed. Re-check the current state (e.g. list_running / list_schedules) and summarize the result for the user.`,
                sessionId,
              );
            } else {
              const note =
                ok && !executed
                  ? `ℹ️ Skipped: ${action} (no pending request on the server)`
                  : `⛔ Declined: ${action}`;
              const sid = sessionId ?? useAgent.getState().activeSessionId ?? "";
              useAgent.setState((s) => ({
                messagesBySession: {
                  ...s.messagesBySession,
                  [sid]: [
                    ...(s.messagesBySession[sid] ?? []),
                    { role: "assistant" as const, content: note },
                  ],
                },
              }));
              applyAgentView();
            }
          })
          .catch((e) =>
            useAgent.setState({ error: e instanceof Error ? e.message : String(e) }),
          );
      },
    },
  });
});
