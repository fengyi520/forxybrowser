// @vitest-environment jsdom
//
// The in-app update on the Settings page. The button only shows up when the
// release feed announces a newer version, nothing downloads before the user
// confirms, the progress follows the `launcher:update` events, and a failure
// keeps the release-page fallback.

import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { act, cleanup, fireEvent, render, screen, waitFor } from "@testing-library/react";
import type { LauncherUpdateProgress, RtUpdate } from "../../shared/types";

type Handler = (e: { payload: unknown }) => void;

/// The Tauri mocks plus what the card registered with `listen`.
const tauri = vi.hoisted(() => ({
  invoke: vi.fn(),
  listen: vi.fn(),
  handlers: {} as Record<string, Handler>,
  confirmModal: vi.fn(),
  openUrl: vi.fn(),
}));

vi.mock("@tauri-apps/api/core", () => ({ invoke: tauri.invoke }));
vi.mock("@tauri-apps/api/event", () => ({ listen: tauri.listen }));
vi.mock("@tauri-apps/plugin-opener", () => ({ openUrl: tauri.openUrl }));
vi.mock("../../shared/lib/confirm", () => ({ confirmModal: tauri.confirmModal }));

import { VersionCard } from "./VersionCard";
import { useToastStore } from "../../shared/model/toast";

const RELEASE = "https://github.com/fengyi520/forxybrowser/releases/tag/";

const UP_TO_DATE: RtUpdate = {
  current: "2.0.23",
  latest: "v2.0.23",
  update_available: false,
  release_url: `${RELEASE}v2.0.23`,
};

const HAS_UPDATE: RtUpdate = {
  ...UP_TO_DATE,
  latest: "v2.0.24",
  update_available: true,
  release_url: `${RELEASE}v2.0.24`,
};

/// What `launcher_update_check` answers; a test swaps it to change the feed.
let feed: RtUpdate;
let settleApply: (v: unknown) => void = () => {};
let rejectApply: (e: unknown) => void = () => {};

const MB = 1024 * 1024;

function emitProgress(payload: LauncherUpdateProgress) {
  act(() => tauri.handlers["launcher:update"]({ payload }));
}

const button = (name: string) => screen.getByRole("button", { name }) as HTMLButtonElement;
const toasts = () => useToastStore.getState().items.map((i) => i.text);

/** Press 立即更新, confirm, and wait for the backend command. */
async function startUpdate() {
  fireEvent.click(button("立即更新"));
  await waitFor(() => expect(tauri.invoke).toHaveBeenCalledWith("launcher_update_apply"));
}

beforeEach(() => {
  useToastStore.setState({ items: [] });
  tauri.handlers = {};
  feed = HAS_UPDATE;
  tauri.confirmModal.mockReset().mockResolvedValue(true);
  tauri.openUrl.mockReset().mockResolvedValue(undefined);
  tauri.invoke.mockReset().mockImplementation((cmd: string) => {
    if (cmd === "launcher_update_apply") {
      return new Promise((resolve, reject) => {
        settleApply = resolve;
        rejectApply = reject;
      });
    }
    return Promise.resolve(cmd === "launcher_update_check" ? feed : undefined);
  });
  tauri.listen.mockReset().mockImplementation((name: string, cb: Handler) => {
    tauri.handlers[name] = cb;
    return Promise.resolve(() => {
      delete tauri.handlers[name];
    });
  });
});

afterEach(cleanup);

describe("VersionCard in-app update", () => {
  it("offers the in-app update only when the feed announces a newer version", async () => {
    const { unmount } = render(<VersionCard />);
    await screen.findByText("有可用更新 → v2.0.24");
    expect(button("立即更新")).toBeTruthy();
    expect(button("打开发布页")).toBeTruthy();

    unmount();
    feed = UP_TO_DATE;
    render(<VersionCard />);
    await screen.findByText("已是最新版本。");
    expect(screen.queryByRole("button", { name: "立即更新" })).toBeNull();
    expect(screen.queryByRole("button", { name: "打开发布页" })).toBeNull();
  });

  it("downloads nothing before the user confirms", async () => {
    tauri.confirmModal.mockResolvedValue(false);
    render(<VersionCard />);
    await screen.findByText("有可用更新 → v2.0.24");

    fireEvent.click(button("立即更新"));
    await waitFor(() => expect(tauri.confirmModal).toHaveBeenCalledTimes(1));
    expect(tauri.invoke).not.toHaveBeenCalledWith("launcher_update_apply");

    // Declining leaves the card exactly as it was.
    await waitFor(() => expect(button("立即更新").disabled).toBe(false));
    expect(tauri.listen).not.toHaveBeenCalled();
  });

  it("follows the download and reports the install phase", async () => {
    render(<VersionCard />);
    await screen.findByText("有可用更新 → v2.0.24");
    await startUpdate();

    // Everything is locked while the update runs.
    expect(button("立即更新").disabled).toBe(true);
    expect(button("打开发布页").disabled).toBe(true);
    expect(button("检查更新").disabled).toBe(true);

    emitProgress({ phase: "download", received: 5 * MB, total: 10 * MB });
    expect(screen.getByText("正在下载更新… 50%")).toBeTruthy();

    // Without a Content-Length there is no percentage: bytes alone.
    emitProgress({ phase: "download", received: 3 * MB + 200 * 1024, total: null });
    expect(screen.getByText("正在下载更新… 3.2 MB")).toBeTruthy();

    emitProgress({ phase: "install", received: 0, total: null });
    expect(screen.getByText("正在安装更新，应用即将重启…")).toBeTruthy();
    expect(screen.queryByText(/正在下载更新/)).toBeNull();

    // Settled without exiting (non-Windows): the card unlocks.
    await act(async () => settleApply(undefined));
    expect(button("立即更新").disabled).toBe(false);
    expect(screen.queryByText("正在安装更新，应用即将重启…")).toBeNull();
  });

  it("keeps the release-page fallback and unlocks after a failure", async () => {
    render(<VersionCard />);
    await screen.findByText("有可用更新 → v2.0.24");
    await startUpdate();

    await act(async () => rejectApply("network unreachable"));
    expect(toasts()).toEqual(["更新失败：network unreachable"]);
    expect(button("立即更新").disabled).toBe(false);
    expect(button("打开发布页").disabled).toBe(false);

    fireEvent.click(button("打开发布页"));
    expect(tauri.openUrl).toHaveBeenCalledWith(HAS_UPDATE.release_url);
  });
});
