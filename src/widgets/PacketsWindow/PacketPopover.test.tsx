// @vitest-environment jsdom
import { afterEach, expect, it, vi } from "vitest";
import { cleanup, fireEvent, render, screen } from "@testing-library/react";
import { createRef } from "react";
import { PacketPopover, placePacketPopover } from "./PacketPopover";

afterEach(cleanup);
const viewport = { left: 0, top: 0, width: 320, height: 240 };
it("opens upwards when the bottom has insufficient room", () => {
  const position = placePacketPopover({ left: 260, right: 300, top: 210, bottom: 234 }, 208, 150, viewport);
  expect(position.top).toBe(54);
  expect(position.left).toBe(92);
  expect(position.maxHeight).toBe(196);
});
it("constrains oversized menus to a tiny viewport", () => {
  const position = placePacketPopover({ left: 0, right: 24, top: 100, bottom: 124 }, 300, 500, { ...viewport, width: 180 });
  expect(position.left).toBe(8);
  expect(position.maxWidth).toBe(164);
  expect(position.top).toBe(130);
  expect(position.maxHeight).toBe(102);
});
it("repositions for a changed viewport including visual viewport offsets", () => {
  const position = placePacketPopover({ left: 290, right: 330, top: 260, bottom: 284 }, 208, 180, { left: 20, top: 100, width: 200, height: 200 });
  expect(position.left).toBe(28);
  expect(position.top).toBeGreaterThanOrEqual(108);
  expect(position.maxHeight).toBe(146);
});
it("portals outside clipped parents, scrolls internally, and closes on Escape", () => {
  const anchor = createRef<HTMLButtonElement>();
  const close = vi.fn();
  const { container } = render(<div style={{ overflow: "hidden" }}><button ref={anchor}>更多</button><PacketPopover open anchorRef={anchor} onClose={close}><button>导入 / 归档</button></PacketPopover></div>);
  const menu = screen.getByText("导入 / 归档").parentElement!;
  expect(container.contains(menu)).toBe(false);
  expect(menu.style.position).toBe("fixed");
  expect(menu.style.overflowY).toBe("auto");
  fireEvent.keyDown(window, { key: "Escape" });
  expect(close).toHaveBeenCalledTimes(1);
  expect(document.activeElement).toBe(anchor.current);
});
