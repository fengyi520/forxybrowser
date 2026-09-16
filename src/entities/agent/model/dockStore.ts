import { create } from "zustand";

/// How the AI assistant is hosted inside the launcher window.
///
/// - `hidden`  — nothing rendered; raised from the sidebar button, the command
///               palette, or ⌘/Ctrl+J.
/// - `overlay` — floats over the right edge of the content area. The default,
///               keeping the stance the old floating window took: a
///               conversation must not reflow the page you are working on.
/// - `docked`  — pinned. Takes part in the layout, the content area gives up
///               the width, and it survives switching pages.
///
/// All three live in this one React tree on purpose: a second Tauri window is
/// a separate OS window and cannot be pinned into the launcher's layout, which
/// is exactly why the old `agent-window` could never feel like a sidebar.
export type AgentDockMode = "hidden" | "overlay" | "docked";
export type AgentDockVisibleMode = Exclude<AgentDockMode, "hidden">;

export const AGENT_DOCK_MIN_WIDTH = 360;
export const AGENT_DOCK_MAX_WIDTH = 480;
export const AGENT_DOCK_DEFAULT_WIDTH = 400;

const STORE_KEY = "forxybrowser.agentDock";

export function clampAgentDockWidth(value: unknown): number {
  const n = Math.round(Number(value));
  if (!Number.isFinite(n)) return AGENT_DOCK_DEFAULT_WIDTH;
  return Math.min(AGENT_DOCK_MAX_WIDTH, Math.max(AGENT_DOCK_MIN_WIDTH, n));
}

type Persisted = {
  mode: AgentDockMode;
  width: number;
  /// Where `toggle` comes back to when raising the dock from `hidden`.
  visibleMode: AgentDockVisibleMode;
};

function isMode(v: unknown): v is AgentDockMode {
  return v === "hidden" || v === "overlay" || v === "docked";
}

function isVisibleMode(v: unknown): v is AgentDockVisibleMode {
  return v === "overlay" || v === "docked";
}

function load(): Persisted {
  const fallback: Persisted = {
    mode: "hidden",
    width: AGENT_DOCK_DEFAULT_WIDTH,
    visibleMode: "overlay",
  };
  try {
    const raw = localStorage.getItem(STORE_KEY);
    if (!raw) return fallback;
    const parsed = JSON.parse(raw) as Partial<Persisted>;
    const mode = isMode(parsed.mode) ? parsed.mode : fallback.mode;
    return {
      mode,
      width: clampAgentDockWidth(parsed.width),
      visibleMode: isVisibleMode(parsed.visibleMode)
        ? parsed.visibleMode
        : mode === "docked"
          ? "docked"
          : "overlay",
    };
  } catch {
    return fallback;
  }
}

function save(s: Persisted) {
  try {
    localStorage.setItem(STORE_KEY, JSON.stringify(s));
  } catch {
    // Private mode / quota: the dock just forgets its geometry next launch.
  }
}

type AgentDockState = Persisted & {
  /// Raise the dock. Defaults to the last visible mode, so a user who pinned
  /// it gets a pinned dock back rather than a silent demotion to overlay.
  show: (mode?: AgentDockVisibleMode) => void;
  hide: () => void;
  toggle: () => void;
  setWidth: (width: number) => void;
};

const initial = load();

export const useAgentDock = create<AgentDockState>((set, get) => ({
  ...initial,

  show: (mode) => {
    const next = mode ?? get().visibleMode;
    set({ mode: next, visibleMode: next });
    save({ mode: next, width: get().width, visibleMode: next });
  },

  hide: () => {
    // Keep `visibleMode` so the next toggle restores what the user had.
    set({ mode: "hidden" });
    save({ mode: "hidden", width: get().width, visibleMode: get().visibleMode });
  },

  toggle: () => {
    if (get().mode === "hidden") get().show();
    else get().hide();
  },

  setWidth: (width) => {
    const w = clampAgentDockWidth(width);
    set({ width: w });
    save({ mode: get().mode, width: w, visibleMode: get().visibleMode });
  },
}));
