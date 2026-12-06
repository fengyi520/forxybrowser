// @vitest-environment jsdom
//
// Regression tests for the engine install progress. It used to live in the
// card's own state, so switching pages mid-download (which unmounts the card)
// threw the progress bar away while the download carried on in the backend:
// coming back showed an idle "下载" button on an engine that was still
// downloading, and an install that finished elsewhere was never noticed.

import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { act, cleanup, fireEvent, render, screen, waitFor } from "@testing-library/react";
import type { RtEngineStatus, RtProgress } from "../../shared/types";

type Handler = (e: { payload: unknown }) => void;

/// The `invoke` / `listen` mocks plus what the store registered with them.
/// The store subscribes to `runtime:progress` once per process, so the
/// handlers have to outlive a single test.
const tauri = vi.hoisted(() => ({
  invoke: vi.fn(),
  listen: vi.fn(),
  handlers: {} as Record<string, Handler>,
}));

vi.mock("@tauri-apps/api/core", () => ({ invoke: tauri.invoke }));
vi.mock("@tauri-apps/api/event", () => ({ listen: tauri.listen }));

import { EngineManagerCard } from "./EngineManagerCard";
import { useEngineInstall } from "../../entities/engine";
import { useToastStore } from "../../shared/model/toast";

const MISSING: RtEngineStatus = {
  id: "chromium-156",
  label: "Chromium 156",
  archive_key: "chromium-156.zip",
  installed: false,
  binary_path: null,
  installed_etag: null,
  remote_etag: '"abc"',
  update_available: false,
  installed_version: null,
  remote_version: "156.0.0",
  engine_build: null,
  needs_newer_launcher: false,
  current: false,
};

const INSTALLED: RtEngineStatus = {
  ...MISSING,
  id: "chromium-140",
  label: "Chromium 140",
  installed: true,
  binary_path: "C:/engine/chrome.exe",
  installed_version: "140.0.0",
  current: true,
};

/// What `runtime_engines` answers; a test swaps it to simulate the backend
/// writing the engine in while the install runs.
let engines: RtEngineStatus[];
let resolveInstall: () => void = () => {};
let rejectInstall: (e: string) => void = () => {};

const MB = 1024 * 1024;
const downloadAt = (percent: number): RtProgress => ({
  label: MISSING.label,
  phase: "download",
  received: percent * MB,
  total: 100 * MB,
  percent,
});

/// Press 下载 and wait for the backend call. The store subscribes to the
/// progress events before it starts the install, so events are live by then.
async function startInstall() {
  fireEvent.click(screen.getByRole("button", { name: "下载" }));
  await waitFor(() =>
    expect(tauri.invoke).toHaveBeenCalledWith("runtime_install", {
      engineId: MISSING.id,
      force: false,
    }),
  );
}

function emitProgress(payload: RtProgress) {
  act(() => tauri.handlers["runtime:progress"]({ payload }));
}

const progressLine = (percent: number) =>
  screen.getByText(new RegExp(`${percent.toFixed(1)} MB / 100\\.0 MB \\(${percent}%\\)`));

/** Whether the buttons with this name are disabled, in DOM order. */
const disabledStates = (name: string) =>
  screen.getAllByRole("button", { name }).map((b) => (b as HTMLButtonElement).disabled);

const toasts = () => useToastStore.getState().items.map((i) => i.text);

beforeEach(() => {
  useEngineInstall.setState({ activeId: null, prog: null, settled: 0 });
  useToastStore.setState({ items: [] });
  engines = [MISSING, INSTALLED];
  tauri.invoke.mockReset().mockImplementation((cmd: string) => {
    if (cmd === "runtime_install") {
      return new Promise<void>((resolve, reject) => {
        resolveInstall = resolve;
        rejectInstall = reject;
      });
    }
    return Promise.resolve(cmd === "runtime_engines" ? engines : []);
  });
  tauri.listen.mockReset().mockImplementation((name: string, cb: Handler) => {
    tauri.handlers[name] = cb;
    return Promise.resolve(() => {});
  });
});

afterEach(cleanup);

describe("EngineManagerCard install progress", () => {
  it("keeps the progress bar when the page is left and reopened mid-download", async () => {
    const { unmount } = render(<EngineManagerCard />);
    await screen.findByText(MISSING.label);
    await startInstall();
    emitProgress(downloadAt(50));
    expect(progressLine(50)).toBeTruthy();

    // Switching pages unmounts the card; coming back mounts a fresh one.
    unmount();
    render(<EngineManagerCard />);
    await screen.findByText(MISSING.label);

    // Still mid-install: the same progress, and nothing else can be started.
    expect(progressLine(50)).toBeTruthy();
    expect(disabledStates("删除")).toEqual([true]);

    // Events after the remount keep flowing in.
    emitProgress(downloadAt(80));
    expect(progressLine(80)).toBeTruthy();
  });

  it("refreshes the list and unlocks the engines when the install settles", async () => {
    render(<EngineManagerCard />);
    await screen.findByText(MISSING.label);
    await startInstall();
    expect(disabledStates("删除")).toEqual([true]);

    // The backend writes the engine in, then the call returns.
    engines = [
      { ...MISSING, installed: true, binary_path: "C:/engine/chrome.exe", installed_version: "156.0.0" },
      INSTALLED,
    ];
    await act(async () => {
      resolveInstall();
    });

    await screen.findByText("已安装 v156.0.0");
    expect(screen.queryByRole("button", { name: "下载" })).toBeNull();
    expect(disabledStates("删除")).toEqual([false, false]);
    expect(toasts()).toEqual([`${MISSING.label} 已安装`]);
  });

  it("reports a failed install and unlocks the engines", async () => {
    render(<EngineManagerCard />);
    await screen.findByText(MISSING.label);
    await startInstall();

    await act(async () => {
      rejectInstall("下载失败：网络不可用");
    });

    await waitFor(() => expect(toasts()).toEqual(["下载失败：网络不可用"]));
    expect(disabledStates("删除")).toEqual([false]);
    expect((screen.getByRole("button", { name: "下载" }) as HTMLButtonElement).disabled).toBe(false);
  });

  it("does not start a second install while one is running", async () => {
    const { install } = useEngineInstall.getState();
    void install(MISSING, false);
    void install(INSTALLED, true);
    await act(async () => {
      resolveInstall();
    });

    const started = tauri.invoke.mock.calls.filter(([cmd]) => cmd === "runtime_install");
    expect(started).toEqual([["runtime_install", { engineId: MISSING.id, force: false }]]);
  });
});
