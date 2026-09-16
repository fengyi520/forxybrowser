import { invoke } from "@tauri-apps/api/core";

/// Roles of the floating tool windows, as the Rust side names them.
export type ToolWindow = "agent" | "packets";

/// Bring up (or re-focus) a floating tool window. The window is created on the
/// Rust side — see `agent_window_open` / `packets_window_open` — because a second
/// webview has to be built from the app handle, not from inside a page.
export function openToolWindow(window: ToolWindow): Promise<void> {
  return invoke(
    window === "agent" ? "agent_window_open" : "packets_window_open",
  );
}

/// Close a floating tool window by role.
export function closeToolWindow(window: ToolWindow): Promise<void> {
  return invoke("tool_window_close", { window });
}

/// Pin (always-on-top) or unpin a floating tool window. Persisting the choice
/// is the caller's job; this only applies it to the live window.
export function pinToolWindow(window: ToolWindow, pin: boolean): Promise<void> {
  return invoke("tool_window_pin", { window, pin });
}
