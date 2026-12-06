import { useLayoutEffect, useRef, useState, type ReactNode, type RefObject } from "react";
import { createPortal } from "react-dom";

export function placePacketPopover(
  anchor: Pick<DOMRect, "left" | "right" | "top" | "bottom">,
  width: number,
  height: number,
  viewport: { left: number; top: number; width: number; height: number },
) {
  const margin = 8;
  const gap = 6;
  const leftEdge = viewport.left + margin;
  const topEdge = viewport.top + margin;
  const rightEdge = viewport.left + viewport.width - margin;
  const bottomEdge = viewport.top + viewport.height - margin;
  const maxWidth = Math.max(0, rightEdge - leftEdge);
  const actualWidth = Math.min(width, maxWidth);
  const below = Math.max(0, bottomEdge - anchor.bottom - gap);
  const above = Math.max(0, anchor.top - gap - topEdge);
  const upwards = height > below && above > below;
  const maxHeight = Math.min(Math.max(above, below), Math.max(0, bottomEdge - topEdge));
  const actualHeight = Math.min(height, upwards ? Math.min(above, maxHeight) : Math.min(below, maxHeight));
  const desiredTop = upwards ? anchor.top - gap - actualHeight : anchor.bottom + gap;
  return {
    left: Math.max(leftEdge, Math.min(anchor.right - actualWidth, rightEdge - actualWidth)),
    top: Math.max(topEdge, Math.min(desiredTop, bottomEdge - actualHeight)),
    maxWidth,
    maxHeight: upwards ? Math.min(above, maxHeight) : Math.min(below, maxHeight),
  };
}

/** Portal avoids clipping by the console's overflow-hidden containers. */
export function PacketPopover({ open, onClose, anchorRef, children }: {
  open: boolean;
  onClose: () => void;
  anchorRef: RefObject<HTMLElement | null>;
  children: ReactNode;
}) {
  const menuRef = useRef<HTMLDivElement>(null);
  const [position, setPosition] = useState<ReturnType<typeof placePacketPopover> | null>(null);
  useLayoutEffect(() => {
    if (!open) { setPosition(null); return; }
    const update = () => {
      const anchor = anchorRef.current;
      const menu = menuRef.current;
      if (!anchor || !menu) return;
      const viewport = window.visualViewport;
      const bounds = { left: viewport?.offsetLeft ?? 0, top: viewport?.offsetTop ?? 0, width: viewport?.width ?? window.innerWidth, height: viewport?.height ?? window.innerHeight };
      setPosition(placePacketPopover(anchor.getBoundingClientRect(), menu.offsetWidth, menu.scrollHeight, bounds));
    };
    update();
    const observer = typeof ResizeObserver === "undefined" ? null : new ResizeObserver(update);
    if (menuRef.current) observer?.observe(menuRef.current);
    if (anchorRef.current) observer?.observe(anchorRef.current);
    const onKey = (event: KeyboardEvent) => {
      if (event.key === "Escape") { event.preventDefault(); event.stopPropagation(); onClose(); anchorRef.current?.focus(); }
    };
    window.addEventListener("resize", update);
    window.addEventListener("scroll", update, true);
    window.addEventListener("keydown", onKey, true);
    window.visualViewport?.addEventListener("resize", update);
    window.visualViewport?.addEventListener("scroll", update);
    return () => {
      observer?.disconnect();
      window.removeEventListener("resize", update);
      window.removeEventListener("scroll", update, true);
      window.removeEventListener("keydown", onKey, true);
      window.visualViewport?.removeEventListener("resize", update);
      window.visualViewport?.removeEventListener("scroll", update);
    };
  }, [open, anchorRef, onClose]);
  if (!open) return null;
  return createPortal(<>
    <div className="fixed inset-0 z-40" onClick={onClose} />
    <div ref={menuRef} data-packet-popover style={{ position: "fixed", ...position, visibility: position ? "visible" : "hidden", minWidth: position ? Math.min(208, position.maxWidth) : 208, overflowY: "auto", overflowX: "hidden", overscrollBehavior: "contain" }} className="z-50 rounded-xl bg-bg-white-0 p-1.5 shadow-lg ring-1 ring-inset ring-stroke-soft-200">
      {children}
    </div>
  </>, document.body);
}
