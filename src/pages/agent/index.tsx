import { useEffect, useRef, useState, type ReactNode } from "react";
import { Breadcrumb, Button, Modal } from "@proxyshard/shardx-ui-kit";
import { cn } from "@proxyshard/shardx-ui-kit";
import { Markdown } from "../../shared/ui/Markdown";
import { useT } from "../../shared/i18n";
import { useContextMenu } from "../../shared/hooks/useContextMenu";
import { useNav } from "../../shared/model/navigation";
import {
  AddIcon,
  CheckCircleIcon,
  CloseIcon,
  DeleteIcon,
  EditIcon,
  NavAgentIcon,
  PinIconApp,
  PinOffIconApp,
  SendIcon,
  SparkleIcon,
} from "../../shared/icons";
import { pinToolWindow } from "../../shared/lib/toolWindow";
import { open } from "@tauri-apps/plugin-dialog";
import { readAgentAttachment } from "../../shared/lib/utils";
import {
  MAX_ATTACHMENTS,
  formatBytes,
  hasImages,
  messageImageUrls,
  messageText,
  type Attachment,
} from "../../entities/agent/model/media";
import { blobToDataUrl, downscaleImageDataUrl } from "../../entities/agent/model/downscale";
import {
  useAgent,
  agentConfig,
  type AgentConfig,
  type AgentConfirmReq,
  type AgentProgress,
  type AgentSessionMeta,
} from "../../entities/agent";

/// Bring the launcher window forward. A floating tool window cannot change the
/// main window's nav store and expect the user to see it, so the only sensible
/// hand-off is to raise that window and let them navigate there.
async function focusMainWindow() {
  const { getAllWindows } = await import("@tauri-apps/api/window");
  const wins = await getAllWindows();
  const main = wins.find((w) => w.label === "main");
  if (!main) return;
  await main.show();
  await main.unminimize();
  await main.setFocus();
}

/// Default close action for the floating tool window: close the OS window this
/// page is rendered in. The dock passes `onClose` instead — it is not a window,
/// so closing it means hiding a panel inside the launcher.
function closeOwnToolWindow() {
  void import("@tauri-apps/api/core").then(({ invoke }) =>
    invoke("tool_window_close", { window: "agent" }),
  );
}

/// Clickable starter questions shown when the chat is empty.
const SUGGESTIONS = [
  "Create a new browser window",
  "How many browsers are running right now?",
  "Stop all running browsers",
  "What proxies do I have and what IP do they exit from?",
  "Read the cookies of the first profile",
  "Tell me about my fingerprint configuration",
  "Install a Chrome extension",
  "Create a sync group with two profiles",
  "Export my fingerprint audit report",
  "Create a daily schedule to run the cookies robot on my profiles",
];

/// The three hosts of one conversation. They share every bit of chat logic and
/// differ only in chrome:
///
/// - `page`   — the workspace page: full session rail, breadcrumb, no close
///              button.
/// - `window` — the optional floating tool window (`agent-window`): no rail
///              (the rail is a workspace concern and the window is narrow), no
///              breadcrumb, close button closes that OS window.
/// - `dock`   — the in-window sidebar (`AgentDock`). Like `window` it drops the
///              rail for a slide-over drawer, but it is *inside* the launcher
///              layout, so "go to Settings" can navigate for real instead of
///              raising another window.
export type AgentPageVariant = "page" | "window" | "dock";

export function AgentPage({
  variant = "page",
  onClose,
  headerExtra,
}: {
  variant?: AgentPageVariant;
  /// Overrides what the header close button does. Defaults to closing the
  /// floating tool window, which is only meaningful for `variant="window"`.
  onClose?: () => void;
  /// Extra buttons appended to the header (the dock puts pin / separate here).
  headerExtra?: ReactNode;
} = {}) {
  const t = useT();
  const {
    messages,
    busy,
    error,
    retryable,
    send,
    reset,
    pendingConfirm,
    progress,
    sessions,
    activeSessionId,
    loadSessions,
    createSession,
    selectSession,
    renameSession,
    deleteSession,
  } = useAgent();
  const setSection = useNav((s) => s.setSection);
  /// Narrow hosts have no room for the 240px session rail or a breadcrumb:
  /// both become a chip + slide-over drawer.
  const narrow = variant !== "page";
  const isDock = variant === "dock";
  const [input, setInput] = useState("");
  // 附件（图片/文本文件）：粘贴或选择后先缩放，发送时随消息一起走。
  const [attachments, setAttachments] = useState<Attachment[]>([]);
  const [attachError, setAttachError] = useState<string | null>(null);
  /// 点开的图片（放大预览用；Tauri webview 里 window.open 不可靠，走内部浮层）。
  const [zoom, setZoom] = useState<string | null>(null);
  const [cfg, setCfg] = useState<AgentConfig | null>(null);
  const [renameTarget, setRenameTarget] = useState<AgentSessionMeta | null>(null);
  const [renameName, setRenameName] = useState("");
  const [deleteTarget, setDeleteTarget] = useState<AgentSessionMeta | null>(null);
  /// Narrow hosts only: the session rail is a 240px column, which would leave
  /// ~150px of chat in a 420px window or a 400px dock. A slide-over drawer
  /// gives the same session switching without eating the conversation width.
  const [drawerOpen, setDrawerOpen] = useState(false);
  /// Floating window only: keep the assistant above every other window while
  /// the user works in the browser. Persisted locally so the choice survives
  /// reopening the window.
  const [pinned, setPinned] = useState(
    () => localStorage.getItem("forxybrowser.agentWindowPin") === "1",
  );
  useEffect(() => {
    if (variant !== "window") return;
    void pinToolWindow("agent", pinned).catch(() => {});
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [variant]);
  const scrollRef = useRef<HTMLDivElement>(null);
  /// 输入框跟着内容长高（1 行起，到 160px 后内部滚动）——单容器样式里
  /// 不能靠 rows 撑，否则占位文字换行会把容器撑得很高。
  const inputRef = useRef<HTMLTextAreaElement>(null);
  useEffect(() => {
    const el = inputRef.current;
    if (!el) return;
    el.style.height = "auto";
    el.style.height = `${Math.min(el.scrollHeight, 160)}px`;
  }, [input]);

  useEffect(() => {
    agentConfig().then(setCfg).catch(() => setCfg(null));
    void loadSessions();
  }, [loadSessions]);

  useEffect(() => {
    const el = scrollRef.current;
    if (el) el.scrollTop = el.scrollHeight;
  }, [messages, busy, error]);

  // The drawer covers the chat, so Escape should close it before anything else
  // claims the key.
  useEffect(() => {
    if (!drawerOpen) return;
    const onKey = (e: KeyboardEvent) => {
      if (e.key === "Escape") setDrawerOpen(false);
    };
    window.addEventListener("keydown", onKey);
    return () => window.removeEventListener("keydown", onKey);
  }, [drawerOpen]);

  const activeSessionName =
    sessions.find((s) => s.id === activeSessionId)?.name ?? t("New chat");

  /// 追加附件（图片先缩到视觉模型的有效分辨率，文本按原样内联）。
  const addAttachments = (next: Attachment[]) => {
    if (next.length === 0) return;
    setAttachError(null);
    setAttachments((prev) => [...prev, ...next].slice(0, MAX_ATTACHMENTS));
  };

  /// 从磁盘读附件：图片走读 base64 + canvas 缩放，文本直接内联。
  const addDiskFiles = async (paths: string[]) => {
    const room = MAX_ATTACHMENTS - attachments.length;
    if (room <= 0) {
      setAttachError(t("At most {n} attachments per message.", { n: MAX_ATTACHMENTS }));
      return;
    }
    const picked: Attachment[] = [];
    for (const path of paths.slice(0, room)) {
      try {
        const f = await readAgentAttachment(path);
        if (f.kind === "image" && f.base64) {
          const raw = `data:${f.mime};base64,${f.base64}`;
          const dataUrl = await downscaleImageDataUrl(raw);
          picked.push({ kind: "image", name: f.name, bytes: f.bytes, dataUrl });
        } else if (f.kind === "text" && typeof f.text === "string") {
          picked.push({ kind: "text", name: f.name, bytes: f.bytes, text: f.text });
        }
      } catch (e) {
        setAttachError(e instanceof Error ? e.message : String(e));
      }
    }
    addAttachments(picked);
  };

  const pickFiles = async () => {
    try {
      const picked = await open({
        multiple: true,
        directory: false,
        filters: [
          {
            name: t("Images & text"),
            extensions: [
              "png", "jpg", "jpeg", "webp", "gif", "bmp", "avif",
              "txt", "md", "json", "csv", "log", "yaml", "yml", "toml",
            ],
          },
          { name: t("All files"), extensions: ["*"] },
        ],
      });
      const paths = Array.isArray(picked) ? picked : picked ? [picked] : [];
      await addDiskFiles(paths);
    } catch (e) {
      setAttachError(e instanceof Error ? e.message : String(e));
    }
  };

  /// 剪贴板里的图片（截图后 Ctrl+V）。
  const onPaste = (e: React.ClipboardEvent) => {
    const items = Array.from(e.clipboardData?.items ?? []);
    const images = items.filter((i) => i.kind === "file" && i.type.startsWith("image/"));
    if (images.length === 0) return;
    e.preventDefault();
    void (async () => {
      const picked: Attachment[] = [];
      for (const item of images.slice(0, MAX_ATTACHMENTS)) {
        const file = item.getAsFile();
        if (!file) continue;
        try {
          const raw = await blobToDataUrl(file);
          const dataUrl = await downscaleImageDataUrl(raw);
          picked.push({
            kind: "image",
            name: file.name || `clipboard-${Date.now()}.png`,
            bytes: file.size,
            dataUrl,
          });
        } catch (err) {
          setAttachError(err instanceof Error ? err.message : String(err));
        }
      }
      addAttachments(picked);
    })();
  };

  const submit = () => {
    const text = input.trim();
    if ((!text && attachments.length === 0) || busy) return;
    const sending = attachments;
    setInput("");
    setAttachments([]);
    setAttachError(null);
    void send(text, { attachments: sending });
  };

  const needsSetup = cfg !== null && (!cfg.configured || !cfg.enabled);

  const handleNew = () => {
    void createSession(t("New chat"));
  };

  const toggleWindowPin = () => {
    const next = !pinned;
    setPinned(next);
    localStorage.setItem("forxybrowser.agentWindowPin", next ? "1" : "0");
    void pinToolWindow("agent", next).catch(() => {
      // The window may already be closing; keep the state for the next open.
    });
  };

  const openRename = (s: AgentSessionMeta) => {
    setRenameName(s.name);
    setRenameTarget(s);
  };

  const submitRename = () => {
    if (!renameTarget) return;
    const name = renameName.trim() || t("New chat");
    void renameSession(renameTarget.id, name);
    setRenameTarget(null);
  };

  return (
    <div
      className={cn("flex min-h-0 gap-3", narrow && "relative flex-col overflow-hidden p-3")}
      style={{
        // The dock is a flex child of the content row, so it fills its host
        // rather than the viewport; the other two host a whole window / page.
        height: isDock
          ? "100%"
          : variant === "window"
            ? "100vh"
            : "calc(100vh - var(--titlebar-h) - 3rem)",
      }}
    >
      {/* ---- session sidebar (item 6: 多会话) ---- */}
      {!narrow && (
      <aside className="flex w-60 shrink-0 flex-col rounded-xl border border-stroke-soft-200 bg-bg-white-0">
        <SessionList
          sessions={sessions}
          activeSessionId={activeSessionId}
          onSelect={(id) => void selectSession(id)}
          onNew={handleNew}
          onRename={openRename}
          onDelete={setDeleteTarget}
        />
      </aside>
      )}

      {/* ---- main chat ---- */}
      <div className="flex min-h-0 flex-1 flex-col">
        <div className="mb-3 flex items-center justify-between gap-2">
          {narrow ? (
            <div className="flex min-w-0 items-center gap-1.5">
              <button
                className="flex min-w-0 cursor-pointer items-center gap-1.5 rounded-lg border border-stroke-soft-200 bg-bg-white-0 px-2 py-1 text-left transition-colors hover:bg-bg-weak-50"
                title={t("Sessions")}
                onClick={() => setDrawerOpen(true)}
              >
                <SparkleIcon className="size-3.5 shrink-0 text-icon-soft-400" />
                <span className="truncate text-label-xs text-text-strong-950">
                  {activeSessionName}
                </span>
              </button>
              <button
                className="shrink-0 rounded p-1 text-text-soft-400 transition-colors hover:bg-bg-weak-50 hover:text-text-strong-950"
                title={t("New chat")}
                onClick={handleNew}
              >
                <AddIcon className="size-3.5" />
              </button>
            </div>
          ) : (
            <Breadcrumb items={[{ label: t("Workspace") }, { label: t("Agent") }]} />
          )}
          <div className="flex shrink-0 items-center gap-1.5">
            {/* The dock is the narrowest host — a model id there would crowd
                the session chip out, so it is dropped. */}
            {cfg?.model && !isDock ? (
              <span className="text-label-xs text-text-soft-400">{cfg.model}</span>
            ) : null}
            {messages.length > 0 &&
              (isDock ? (
                <button
                  className="rounded p-1 text-text-soft-400 transition-colors hover:bg-bg-weak-50 hover:text-text-strong-950"
                  title={t("Clear chat")}
                  onClick={reset}
                >
                  <DeleteIcon className="size-3.5" />
                </button>
              ) : (
                <Button variant="neutral" mode="ghost" size="2xsmall" leftIcon={<DeleteIcon className="size-3.5" />} onClick={reset}>
                  {t("Clear chat")}
                </Button>
              ))}
            {headerExtra}
            {variant === "window" && (
              <button
                className={cn(
                  "rounded p-1 transition-colors hover:bg-bg-weak-50 hover:text-text-strong-950",
                  pinned ? "text-primary-base" : "text-text-soft-400",
                )}
                title={pinned ? t("Unpin window") : t("Pin window on top")}
                onClick={toggleWindowPin}
              >
                {pinned ? (
                  <PinOffIconApp className="size-3.5" />
                ) : (
                  <PinIconApp className="size-3.5" />
                )}
              </button>
            )}
            {narrow && (
              <button
                className="rounded p-1 text-text-soft-400 transition-colors hover:bg-bg-weak-50 hover:text-text-strong-950"
                title={t("Close")}
                onClick={onClose ?? closeOwnToolWindow}
              >
                <CloseIcon className="size-3.5" />
              </button>
            )}
          </div>
        </div>

        {needsSetup && (
          <div className="mb-3 flex items-center justify-between gap-3 rounded-xl border border-stroke-soft-200 bg-bg-white-0 px-4 py-3">
            <div className="flex flex-col gap-0.5">
              <span className="text-label-xs text-text-strong-950">
                {cfg?.enabled
                  ? t("AI assistant is not configured yet.")
                  : t("AI assistant is disabled.")}
              </span>
              <span className="text-paragraph-xs text-text-soft-400">
                {t("Set an upstream model in Settings → AI Gateway to start chatting.")}
              </span>
            </div>
            <Button
              variant="primary"
              size="small"
              onClick={() => {
                // Only the floating window cannot drive the launcher's nav
                // store (the user would not see the page change) — raise the
                // launcher instead. Page and dock navigate for real.
                if (variant === "window") void focusMainWindow();
                else setSection("settings");
              }}
            >
              {t("Go to Settings")}
            </Button>
          </div>
        )}

        {error && (
          <div className="mb-3 flex items-start justify-between gap-2 whitespace-pre-wrap rounded-xl border border-stroke-soft-200 bg-bg-white-0 px-4 py-3 text-paragraph-xs text-error-600">
            <span>{error}</span>
    <div className="flex shrink-0 items-center gap-1.5">
      {retryable && !busy && (
        <button
          className="rounded border border-stroke-soft-200 px-2 py-1 text-paragraph-xs text-text-strong-950 hover:bg-bg-soft-100"
          onClick={() => void useAgent.getState().retryLast()}
        >
          {t("Retry")}
        </button>
      )}
            <button
              className="mt-0.5 shrink-0 rounded text-text-soft-400 hover:text-text-strong-950"
              onClick={() => useAgent.setState({ error: null })}
            >
              <CloseIcon className="size-3.5" />
            </button>
    </div>
          </div>
        )}

        <div ref={scrollRef} className="min-h-0 flex-1 overflow-y-auto overflow-x-hidden pr-1">
          {messages.length === 0 && !busy ? (
            <div className="flex h-full flex-col items-center justify-center gap-4">
              <div className="grid size-12 place-items-center rounded-2xl bg-primary-alpha-10 text-primary-base">
                <NavAgentIcon className="size-6" />
              </div>
              <p className="m-0 text-paragraph-sm text-text-soft-400">
                {t("Ask me anything about your fingerprint browser — running windows, profiles, proxies or cookies.")}
              </p>
              <div className="flex max-w-2xl flex-wrap justify-center gap-2">
                {SUGGESTIONS.map((s) => (
                  <button
                    key={s}
                    className="cursor-pointer rounded-full border border-stroke-soft-200 px-3 py-1.5 text-label-xs text-text-sub-600 transition-colors hover:bg-bg-weak-50 hover:text-text-strong-950"
                    onClick={() => setInput(t(s))}
                  >
                    {t(s)}
                  </button>
                ))}
              </div>
            </div>
          ) : (
            <div className="flex flex-col gap-3 py-2">
              {messages.map((m, i) => {
                const text = messageText(m.content);
                const images = messageImageUrls(m.content);
                return (
                  <div key={i} className={cn("flex", m.role === "user" ? "justify-end" : "justify-start")}>
                    {m.role === "user" ? (
                      <div className="flex min-w-0 max-w-[78%] flex-col items-end gap-1.5">
                        {images.length > 0 && (
                          <div className="flex flex-wrap justify-end gap-1.5">
                            {images.map((url, j) => (
                              <img
                                key={j}
                                src={url}
                                alt={t("Attached image")}
                                className="max-h-40 max-w-[220px] cursor-zoom-in rounded-lg ring-1 ring-inset ring-stroke-soft-200"
                                onClick={() => setZoom(url)}
                              />
                            ))}
                          </div>
                        )}
                        {text ? (
                          <div className="min-w-0 [overflow-wrap:anywhere] whitespace-pre-wrap rounded-2xl rounded-br-sm bg-primary-base px-4 py-2.5 text-paragraph-sm leading-relaxed text-white">
                            {text}
                          </div>
                        ) : null}
                      </div>
                    ) : (
                      <div className="min-w-0 max-w-[78%] [overflow-wrap:anywhere] rounded-2xl rounded-bl-sm border border-stroke-soft-200 bg-bg-white-0 px-4 py-2.5 text-paragraph-sm leading-relaxed text-text-strong-950">
                        {text ? <Markdown>{text}</Markdown> : null}
                      </div>
                    )}
                  </div>
                );
              })}
              {busy && messages[messages.length - 1]?.role === "assistant" && messageText(messages[messages.length - 1]?.content) === "" && !hasImages(messages[messages.length - 1]?.content) && (
                <div className="flex justify-start">
                  <ToolCard progress={progress} t={t} />
                </div>
              )}
            </div>
          )}
        </div>

        <div
          className="flex flex-col gap-2 border-t border-stroke-soft-200 pt-3"
          onPaste={onPaste}
        >
          {attachError && (
            <p className="m-0 text-paragraph-xs text-error-base">{attachError}</p>
          )}
          {/* 单个圆角容器：附件预览 + 无边框输入 + 底部工具栏（对齐 ChatGPT
              式组装器：占位文字在上，操作全在容器内部）。 */}
          <div className="rounded-[26px] bg-bg-white-0 px-3 pb-2 pt-3 ring-1 ring-inset ring-stroke-soft-200 transition-shadow focus-within:ring-2 focus-within:ring-primary-base focus-within:shadow-[var(--ring-primary-focus)]">
            {attachments.length > 0 && (
              <div className="mb-2 flex flex-wrap gap-2">
                {attachments.map((a, i) => (
                  <div key={`${a.name}-${i}`} className="relative">
                    {a.kind === "image" && a.dataUrl ? (
                      <img
                        src={a.dataUrl}
                        alt={a.name}
                        className="size-16 rounded-xl object-cover ring-1 ring-inset ring-stroke-soft-200"
                      />
                    ) : (
                      <div className="flex h-16 w-[168px] flex-col justify-center gap-0.5 rounded-xl bg-bg-weak-50 px-2 ring-1 ring-inset ring-stroke-soft-200">
                        <span className="truncate text-[11px] text-text-sub-600">{a.name}</span>
                        <span className="text-[10px] text-text-soft-400">{formatBytes(a.bytes)}</span>
                      </div>
                    )}
                    <button
                      type="button"
                      title={t("Remove")}
                      onClick={() => setAttachments((prev) => prev.filter((_, j) => j !== i))}
                      className="absolute -right-1.5 -top-1.5 grid size-5 cursor-pointer place-items-center rounded-full bg-bg-white-0 text-text-sub-600 ring-1 ring-inset ring-stroke-soft-200 transition-colors hover:text-error-base"
                    >
                      <CloseIcon className="size-3" />
                    </button>
                  </div>
                ))}
              </div>
            )}
            <textarea
              ref={inputRef}
              rows={1}
              placeholder={t("Ask, search or create anything…")}
              value={input}
              onChange={(e) => setInput(e.target.value)}
              onKeyDown={(e) => {
                if (e.key === "Enter" && !e.shiftKey) {
                  e.preventDefault();
                  submit();
                }
              }}
              className="max-h-40 w-full resize-none bg-transparent text-paragraph-sm leading-relaxed text-text-strong-950 outline-none placeholder:text-text-soft-400"
            />
            <div className="mt-1.5 flex items-center justify-between gap-2">
              <button
                type="button"
                title={t("Attach (paste a screenshot with Ctrl+V)")}
                aria-label={t("Attach")}
                disabled={busy || attachments.length >= MAX_ATTACHMENTS}
                onClick={() => void pickFiles()}
                className="grid size-8 cursor-pointer place-items-center rounded-full text-text-sub-600 transition-colors hover:bg-bg-weak-50 hover:text-text-strong-950 disabled:cursor-not-allowed disabled:text-text-disabled-300"
              >
                <AddIcon className="size-4.5" />
              </button>
              <div className="flex min-w-0 items-center gap-2">
                {cfg?.model ? (
                  <span
                    title={`${cfg.base_url} · ${cfg.model}`}
                    className="max-w-[160px] truncate text-[11px] text-text-soft-400"
                  >
                    {cfg.model}
                  </span>
                ) : null}
                <button
                  type="button"
                  title={busy ? t("Thinking…") : t("Send")}
                  aria-label={busy ? t("Thinking…") : t("Send")}
                  disabled={(!input.trim() && attachments.length === 0) || busy}
                  onClick={submit}
                  className="grid size-9 shrink-0 cursor-pointer place-items-center rounded-full bg-primary-base text-white transition-opacity hover:opacity-90 disabled:cursor-not-allowed disabled:bg-bg-weak-50 disabled:text-text-soft-400"
                >
                  {busy ? (
                    <span className="size-4 animate-spin rounded-full border-2 border-current border-t-transparent" />
                  ) : (
                    <SendIcon className="size-4.5" />
                  )}
                </button>
              </div>
            </div>
          </div>
        </div>
      </div>

      {/* 图片放大预览：Tauri webview 里 window.open 不可靠，用内部浮层 */}
      {zoom && (
        <div
          className="fixed inset-0 z-50 flex cursor-zoom-out items-center justify-center bg-black/70 p-6"
          onClick={() => setZoom(null)}
        >
          <img src={zoom} alt={t("Attached image")} className="max-h-full max-w-full rounded-lg" />
        </div>
      )}

      {/* ---- session drawer (narrow hosts: floating window / dock) ---- */}
      {narrow && drawerOpen && (
        <div className="absolute inset-0 z-20 flex flex-col overflow-hidden rounded-lg bg-bg-white-0 shadow-xl ring-1 ring-inset ring-stroke-soft-200">
          <div className="flex items-center justify-between gap-2 border-b border-stroke-soft-200 px-3 py-2">
            <span className="text-label-sm text-text-strong-950">{t("Sessions")}</span>
            <button
              className="rounded p-1 text-text-soft-400 transition-colors hover:bg-bg-weak-50 hover:text-text-strong-950"
              title={t("Close")}
              onClick={() => setDrawerOpen(false)}
            >
              <CloseIcon className="size-3.5" />
            </button>
          </div>
          <div className="flex min-h-0 flex-1 flex-col">
            <SessionList
              sessions={sessions}
              activeSessionId={activeSessionId}
              onSelect={(id) => {
                void selectSession(id);
                setDrawerOpen(false);
              }}
              onNew={() => {
                handleNew();
                setDrawerOpen(false);
              }}
              onRename={openRename}
              onDelete={setDeleteTarget}
            />
          </div>
        </div>
      )}

      {pendingConfirm && <AgentConfirmDialog req={pendingConfirm} />}

      {renameTarget && (
        <Modal
          open
          title={t("Rename session")}
          maxWidthClassName="max-w-sm"
          onClose={() => setRenameTarget(null)}
          footer={
            <div className="flex justify-end gap-2">
              <Button variant="neutral" mode="stroke" size="small" onClick={() => setRenameTarget(null)}>
                {t("Cancel")}
              </Button>
              <Button variant="primary" size="small" onClick={submitRename}>
                {t("Save")}
              </Button>
            </div>
          }
        >
          <label className="mb-1 block text-label-xs text-text-soft-400">{t("Session name")}</label>
          <input
            className="w-full rounded-lg border border-stroke-soft-200 bg-bg-white-0 px-3 py-2 text-paragraph-sm text-text-strong-950 outline-none focus:border-primary-base"
            value={renameName}
            autoFocus
            onChange={(e) => setRenameName(e.target.value)}
            onKeyDown={(e) => {
              if (e.key === "Enter") submitRename();
              if (e.key === "Escape") setRenameTarget(null);
            }}
          />
        </Modal>
      )}

      {deleteTarget && (
        <Modal
          open
          title={t("Delete session")}
          maxWidthClassName="max-w-sm"
          onClose={() => setDeleteTarget(null)}
          footer={
            <div className="flex justify-end gap-2">
              <Button variant="neutral" mode="stroke" size="small" onClick={() => setDeleteTarget(null)}>
                {t("Cancel")}
              </Button>
              <Button
                variant="error"
                size="small"
                onClick={() => {
                  void deleteSession(deleteTarget.id);
                  setDeleteTarget(null);
                }}
              >
                {t("Delete")}
              </Button>
            </div>
          }
        >
          <p className="m-0 text-paragraph-sm text-text-sub-600">
            {t("Delete session {name} and its history? This cannot be undone.", { name: deleteTarget.name })}
          </p>
        </Modal>
      )}
    </div>
  );
}

/** Turn a streamed tool-loop progress event into a short localized label:
 *  "正在执行 list_extensions…" while running, "已完成 …" on done, the round
 *  counter ("第 1/12 轮") between rounds. Falls back to the raw text. */
function progressLabel(
  t: (key: string, vars?: Record<string, string | number>) => string,
  p: AgentProgress,
): string {
  const tool = p.tool ?? "";
  if (p.status === "running") return t("Running {tool}…", { tool });
  if (p.status === "done") return t("Done {tool}", { tool });
  if (p.status === "error") return t("Failed on {tool}", { tool });
  const m = p.text.match(/round (\d+)\/(\d+)/);
  return m ? t("Round {x} of {y}", { x: m[1], y: m[2] }) : p.text;
}

/// A single tool-loop activity card rendered at the tail of the message flow
/// (just above the composer) while a turn is busy. The store keeps only the
/// *latest* progress event — there is no retained list of finished tools — so
/// this renders a single active card rather than a history of completed ones.
///
/// Visual: a 26px rounded icon block (primary light fill) on the left, the
/// localized progress label in the middle, and a status mark on the right —
/// a pulsing primary dot while running / a green ✓ when done / a solid red
/// dot on error. Falls back to a "Thinking…" card before the first progress
/// event arrives. All copy comes from existing i18n keys (no new strings).
function ToolCard({
  progress,
  t,
}: {
  progress: AgentProgress | null;
  t: (key: string, vars?: Record<string, string | number>) => string;
}) {
  const status = progress?.status;
  const isDone = status === "done";
  const isError = status === "error";
  const isRunning = !isDone && !isError;

  const iconClass = cn(
    "grid size-[26px] shrink-0 place-items-center rounded-lg",
    isDone
      ? "bg-success-alpha-10 text-success-base"
      : isError
        ? "bg-error-alpha-10 text-error-base"
        : "bg-primary-alpha-10 text-primary-base",
  );
  const Icon = isDone ? CheckCircleIcon : isError ? CloseIcon : SparkleIcon;

  const label = progress ? progressLabel(t, progress) : t("Thinking…");

  return (
    <div className="flex max-w-[78%] items-center gap-2.5 rounded-xl border border-stroke-soft-200 bg-bg-white-0 px-3 py-2">
      <span className={iconClass}>
        <Icon className="size-3.5" />
      </span>
      <span className="min-w-0 flex-1 truncate text-label-xs text-text-sub-600">
        {label}
      </span>
      <span className="flex shrink-0 items-center">
        {isRunning ? (
          <span className="size-1.5 animate-pulse rounded-full bg-primary-base" />
        ) : isDone ? (
          <span className="text-label-xs font-medium text-success-base">{"✓"}</span>
        ) : (
          <span className="size-1.5 rounded-full bg-error-base" />
        )}
      </span>
    </div>
  );
}

// ---- session list (shared by the workspace rail and the window drawer) ----

/// One list, two hosts: the launcher window shows it as a fixed rail, the
/// floating window as a slide-over drawer. Keeping it in one component means
/// the two can never drift on how a session is selected, renamed or deleted.
function SessionList({
  sessions,
  activeSessionId,
  onSelect,
  onNew,
  onRename,
  onDelete,
}: {
  sessions: AgentSessionMeta[];
  activeSessionId: string | null;
  onSelect: (id: string | null) => void;
  onNew: () => void;
  onRename: (s: AgentSessionMeta) => void;
  onDelete: (s: AgentSessionMeta) => void;
}) {
  const t = useT();
  /// Right-click on a row opens the same two actions. The inline buttons are
  /// hover-revealed, which is undiscoverable on its own and unreachable
  /// without a pointer; this is the path that always exists.
  const ctx = useContextMenu();
  return (
    <>
      <div className="flex items-center justify-between gap-2 px-3 pb-2 pt-3">
        <span className="text-label-xs text-text-soft-400">{t("Sessions")}</span>
        <Button
          variant="neutral"
          mode="ghost"
          size="2xsmall"
          leftIcon={<AddIcon className="size-3.5" />}
          onClick={onNew}
        >
          {t("New")}
        </Button>
      </div>
      <div className="min-h-0 flex-1 overflow-y-auto px-2 pb-2">
        <button
          className={cn(
            "mb-1 flex w-full items-center gap-2 rounded-lg px-2.5 py-2 text-left text-label-sm transition-colors",
            activeSessionId === null
              ? "bg-primary-alpha-10 text-primary-base"
              : "text-text-sub-600 hover:bg-bg-weak-50",
          )}
          onClick={() => onSelect(null)}
        >
          <SparkleIcon className="size-3.5 shrink-0" />
          <span className="truncate">{t("New chat")}</span>
        </button>
        {sessions.map((s) => (
          <div
            key={s.id}
            className={cn(
              "group mb-1 flex w-full items-center gap-1 rounded-lg px-1 text-left transition-colors",
              activeSessionId === s.id ? "bg-primary-alpha-10" : "hover:bg-bg-weak-50",
            )}
            onContextMenu={(e) =>
              ctx.open(e, [
                { label: t("Rename"), onClick: () => onRename(s) },
                { label: t("Delete"), onClick: () => onDelete(s), danger: true },
              ])
            }
          >
            <button
              className="flex min-w-0 flex-1 items-center gap-2 px-1.5 py-2"
              onClick={() => onSelect(s.id)}
            >
              <span
                className={cn(
                  "truncate text-label-sm",
                  activeSessionId === s.id ? "text-primary-base" : "text-text-sub-600",
                )}
              >
                {s.name}
              </span>
            </button>
            {s.scope && (
              <span className="max-w-16 truncate rounded bg-bg-weak-50 px-1 py-0.5 text-label-2xs text-text-soft-400">
                {s.scope}
              </span>
            )}
            <span className="shrink-0 text-label-2xs text-text-soft-300">{s.message_count}</span>
            {/* `invisible` rather than `hidden`: the buttons keep their space
                whether or not they are shown, so revealing them cannot reflow
                the row out from under the pointer — which is what made the
                delete click miss. The active session shows them outright, so
                deletion is discoverable without hunting for a hover target. */}
            <div
              className={cn(
                // `shrink-0` keeps the pair inside the rail: without it a long
                // session name plus a scope badge can push them past the
                // container, where the list's overflow clips them away.
                "flex shrink-0 items-center gap-0.5",
                activeSessionId === s.id
                  ? "visible"
                  : "invisible group-hover:visible group-focus-within:visible",
              )}
            >
              <button
                className="rounded p-1 text-text-soft-400 hover:bg-bg-weak-50 hover:text-text-strong-950"
                title={t("Rename")}
                aria-label={t("Rename")}
                onClick={(e) => {
                  e.stopPropagation();
                  onRename(s);
                }}
              >
                <EditIcon className="size-3" />
              </button>
              <button
                className="rounded p-1 text-text-soft-400 hover:bg-error-alpha-10 hover:text-error-600"
                title={t("Delete")}
                aria-label={t("Delete session")}
                onClick={(e) => {
                  e.stopPropagation();
                  onDelete(s);
                }}
              >
                <DeleteIcon className="size-3" />
              </button>
            </div>
          </div>
        ))}
      </div>
      {/* The right-click menu is portalled by the hook; rendering it inside
          the scrolling list would clip it. */}
      {ctx.node}
    </>
  );
}

function AgentConfirmDialog({ req }: { req: AgentConfirmReq }) {
  const t = useT();
  return (
    <Modal
      open
      title={t("Confirm action")}
      maxWidthClassName="max-w-md"
      onClose={() => req.resolve(false)}
      footer={
        <div className="flex justify-end gap-2">
          <Button variant="neutral" mode="stroke" size="small" onClick={() => req.resolve(false)}>
            {t("Cancel")}
          </Button>
          <Button
            variant={req.danger ? "error" : "primary"}
            mode="filled"
            size="small"
            onClick={() => req.resolve(true)}
          >
            {t("Confirm")}
          </Button>
        </div>
      }
    >
      <p className="m-0 text-paragraph-sm text-text-sub-600">{req.message}</p>
    </Modal>
  );
}
