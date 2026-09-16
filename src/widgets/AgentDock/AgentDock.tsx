import { useRef, useState, type PointerEvent as ReactPointerEvent, type ReactNode } from "react";
import { cn } from "@proxyshard/shardx-ui-kit";
import { AgentPage } from "../../pages/agent";
import { useT } from "../../shared/i18n";
import { ExternalIcon, PinIconApp, PinOffIconApp } from "../../shared/icons";
import { openToolWindow } from "../../shared/lib/toolWindow";
import { clampAgentDockWidth, useAgentDock } from "../../entities/agent";

/// The in-window AI sidebar.
///
/// Why this exists at all: the first attempt shipped the assistant as a second
/// Tauri window (`agent-window`). A second window is a separate OS window — it
/// has its own taskbar entry, cannot join the launcher's layout, and therefore
/// can never be "collapsed into a sidebar" or "pinned". Everything here is
/// plain layout inside the launcher window instead:
///
///   overlay — absolutely positioned over the content area, no reflow
///   docked  — a flex sibling of `<main>`, so the content area gives up width
///
/// Mode and width persist, so a pinned dock is still pinned after a restart.
export function AgentDock() {
  const t = useT();
  const mode = useAgentDock((s) => s.mode);
  const width = useAgentDock((s) => s.width);
  const show = useAgentDock((s) => s.show);
  const hide = useAgentDock((s) => s.hide);
  const setWidth = useAgentDock((s) => s.setWidth);

  /// Live width while the handle is held, committed (and persisted) on release
  /// so a drag does not hammer localStorage on every pointermove.
  const [dragWidth, setDragWidth] = useState<number | null>(null);
  const dragStart = useRef({ x: 0, width: 0 });

  const docked = mode === "docked";
  const effectiveWidth = dragWidth ?? width;

  const onPointerDown = (e: ReactPointerEvent<HTMLDivElement>) => {
    e.preventDefault();
    e.currentTarget.setPointerCapture(e.pointerId);
    dragStart.current = { x: e.clientX, width: effectiveWidth };
    setDragWidth(effectiveWidth);
  };

  const onPointerMove = (e: ReactPointerEvent<HTMLDivElement>) => {
    if (dragWidth === null) return;
    // The panel lives on the right edge, so dragging *left* widens it.
    const delta = dragStart.current.x - e.clientX;
    setDragWidth(clampAgentDockWidth(dragStart.current.width + delta));
  };

  const onPointerUp = () => {
    if (dragWidth !== null) setWidth(dragWidth);
    setDragWidth(null);
  };

  /// Handing the conversation to its own window hides the dock: two live views
  /// of the same session in one screen is just clutter.
  const separate = () => {
    hide();
    void openToolWindow("agent");
  };

  const headerButtons: ReactNode = (
    <>
      <button
        className={cn(
          "rounded p-1 transition-colors hover:bg-bg-weak-50 hover:text-text-strong-950",
          docked ? "text-primary-base" : "text-text-soft-400",
        )}
        title={docked ? t("Unpin from sidebar") : t("Pin to sidebar")}
        onClick={() => show(docked ? "overlay" : "docked")}
      >
        {docked ? <PinOffIconApp className="size-3.5" /> : <PinIconApp className="size-3.5" />}
      </button>
      <button
        className="rounded p-1 text-text-soft-400 transition-colors hover:bg-bg-weak-50 hover:text-text-strong-950"
        title={t("Open in a separate window")}
        onClick={separate}
      >
        <ExternalIcon className="size-3.5" />
      </button>
    </>
  );

  return (
    <aside
      aria-label={t("AI Assistant")}
      className={cn(
        "flex min-h-0 flex-col border-l border-stroke-soft-200 bg-bg-white-0",
        docked
          ? "shrink-0"
          : // Overlay: out of flow, so opening the assistant never reflows the
            // page underneath. `absolute` is relative to the content row.
            "absolute inset-y-0 right-0 z-30 shadow-[var(--shadow-lg)]",
      )}
      style={{ width: effectiveWidth }}
    >
      {/* Resize handle on the leading edge — the dock's only chrome that is not
          inside AgentPage. */}
      <div
        role="separator"
        aria-orientation="vertical"
        aria-label={t("Resize")}
        className={cn(
          "absolute inset-y-0 left-0 z-10 w-1.5 cursor-col-resize touch-none transition-colors",
          dragWidth === null ? "hover:bg-primary-alpha-10" : "bg-primary-alpha-10",
        )}
        onPointerDown={onPointerDown}
        onPointerMove={onPointerMove}
        onPointerUp={onPointerUp}
        onPointerCancel={onPointerUp}
      />
      <div className="min-h-0 flex-1 overflow-hidden">
        <AgentPage variant="dock" onClose={hide} headerExtra={headerButtons} />
      </div>
    </aside>
  );
}
