// @vitest-environment jsdom

import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { act, cleanup, fireEvent, render, screen } from "@testing-library/react";
import type { PacketListResult, PacketSummary } from "../../entities/packets";
import type { FilterBarProps } from "./PacketsToolbar";
import { packetList } from "../../entities/packets";
import { connectPacketStream, type PacketStreamOptions } from "../../entities/packets/model/stream";
import { PacketsWindow } from "./PacketsWindow";

vi.mock("@tauri-apps/api/core", () => ({ invoke: vi.fn() }));
vi.mock("@tauri-apps/api/event", () => ({ listen: vi.fn(async () => () => {}) }));
vi.mock("../../entities/profile/model/api", () => ({
  profileList: vi.fn(async () => [{ id: "profile-1", name: "Test profile" }]),
}));
vi.mock("../../entities/packets", () => ({
  packetList: vi.fn(),
  packetTargets: vi.fn(async () => []),
  packetStatus: vi.fn(async () => null),
  packetAggregate: vi.fn(async () => null),
  breakpointGet: vi.fn(async () => ({ count: 0 })),
  breakpointContinueAll: vi.fn(),
  packetClear: vi.fn(),
  packetConfigure: vi.fn(),
  packetGet: vi.fn(),
}));
vi.mock("../../entities/packets/model/stream", () => ({
  STREAM_KEEP: 5000,
  connectPacketStream: vi.fn(async (options: PacketStreamOptions) => {
    options.onStatus?.("live");
    return { close: vi.fn() };
  }),
}));
vi.mock("../../entities/traffic-stats", () => ({
  trafficStatsStatus: vi.fn(async () => null),
  trafficStatsTargets: vi.fn(async () => []),
  trafficStatsClear: vi.fn(),
  trafficStatsStart: vi.fn(),
  trafficStatsStartAll: vi.fn(),
  trafficStatsStop: vi.fn(),
  trafficStatsStopAll: vi.fn(),
}));
vi.mock("../../entities/replays", () => ({ replayImportFromPacket: vi.fn() }));
vi.mock("./PacketsToolbar", () => ({
  SessionBar: () => null,
  HoldBanner: () => null,
  FilterPausedBar: () => null,
  CaptureEmptyState: () => <p>No packets</p>,
  FilterBar: (props: FilterBarProps) => (
    <div>
      <input
        aria-label="Search packets"
        disabled={props.disabled}
        value={props.query}
        onChange={(event) => props.onQuery(event.target.value)}
      />
      <select aria-label="Method" value={props.methodFilter} onChange={(event) => props.onMethod(event.target.value)}>
        <option value="">All methods</option>
        <option value="POST">POST</option>
      </select>
      <select aria-label="Type" value={props.typeFilter} onChange={(event) => props.onType(event.target.value)}>
        <option value="">All types</option>
        <option value="Fetch">Fetch</option>
      </select>
      <select
        aria-label="Status"
        value={props.statusKind}
        onChange={(event) => props.onStatusKind(event.target.value as FilterBarProps["statusKind"])}
      >
        <option value="all">All statuses</option>
        <option value="success">Success</option>
      </select>
      <button onClick={props.onClearFilters}>Clear filters</button>
    </div>
  ),
}));
vi.mock("./PacketList", () => ({
  PacketList: ({ rows }: { rows: PacketSummary[] }) => (
    <ul aria-label="Packets">{rows.map((row) => <li key={row.id}>{row.url}{row.pending ? " (pending)" : ""}</li>)}</ul>
  ),
}));
vi.mock("./PacketDetailPanel", () => ({ PacketDetailPanel: () => null }));
vi.mock("./PacketAiPanel", () => ({ PacketAiPanel: () => null }));
vi.mock("./PacketComposer", () => ({ PacketComposer: () => null }));
vi.mock("./PacketDiffDialog", () => ({ PacketDiffDialog: () => null }));
vi.mock("./PacketFindingsDialog", () => ({ PacketFindingsDialog: () => null }));
vi.mock("./PacketConsoleDialogs", () => ({ ArchiveDialog: () => null }));
vi.mock("./PacketBreakpointsScreen", () => ({ PacketBreakpointsScreen: () => null }));
vi.mock("./PacketExportScreen", () => ({ PacketExportScreen: () => null }));
vi.mock("./PacketViews", () => ({ PacketGroupedList: () => null, PacketTimeline: () => null }));
vi.mock("./PacketStatsDrawer", () => ({ PacketStatsDrawer: () => null }));
vi.mock("./TrafficStatsDrawer", () => ({ TrafficStatsDrawer: () => null }));
vi.mock("./SavedViewsBar", () => ({ SavedViewsBar: () => null }));

const listMock = vi.mocked(packetList);
const streamMock = vi.mocked(connectPacketStream);

function packet(id: string, overrides: Partial<PacketSummary> = {}): PacketSummary {
  return {
    id,
    ts: "2026-12-04T00:00:00Z",
    url: `https://example.test/${id}`,
    method: "GET",
    type: "Image",
    status: 503,
    mime_type: "image/png",
    error: null,
    target_id: null,
    target_title: null,
    has_body: false,
    body_bytes: 0,
    ...overrides,
  };
}

function result(...packets: PacketSummary[]): PacketListResult {
  return { profile_id: "profile-1", count: packets.length, packets, has_more: false };
}

function deferredList() {
  let resolve!: (value: PacketListResult) => void;
  const promise = new Promise<PacketListResult>((done) => { resolve = done; });
  return { promise, resolve };
}

async function debounce() {
  await act(async () => { await vi.advanceTimersByTimeAsync(250); });
}

async function mountWindow() {
  await act(async () => { render(<PacketsWindow embedded />); });
  expect(streamMock).toHaveBeenCalledTimes(1);
  expect(streamMock.mock.calls[0][0].profileId).toBe("profile-1");
  await debounce();
  expect(listMock).toHaveBeenCalledWith("profile-1", { limit: 300 });
}

function pushPacket(row: PacketSummary) {
  act(() => { streamMock.mock.calls[0][0].onPacket(row); });
}

beforeEach(() => {
  vi.useFakeTimers();
  vi.clearAllMocks();
  listMock.mockReset();
  listMock.mockResolvedValue(result());
});

afterEach(() => {
  cleanup();
  vi.useRealTimers();
});

describe("PacketsWindow live filtering", () => {
  it.each([
    { label: "Method", value: "POST", query: { method: "POST" } },
    { label: "Type", value: "Fetch", query: { type: "Fetch" } },
    { label: "Status", value: "success", query: { status: "<300" } },
  ])("pauses WebSocket appends with only the $label filter active", async ({ label, value, query }) => {
    await mountWindow();
    const live = packet("unfiltered-live");
    pushPacket(live);
    expect(screen.getByText(live.url)).toBeTruthy();

    const match = packet("server-match", { method: "POST", type: "Fetch", status: 201 });
    listMock.mockResolvedValueOnce(result(match));
    fireEvent.change(screen.getByRole("combobox", { name: label }), { target: { value } });
    expect((screen.getByRole("textbox", { name: "Search packets" }) as HTMLInputElement).value).toBe("");

    // Appends must pause immediately, including the debounce window.
    const early = packet("during-filter-debounce");
    pushPacket(early);
    expect(screen.queryByText(early.url)).toBeNull();
    await debounce();
    expect(listMock).toHaveBeenLastCalledWith("profile-1", { ...query, limit: 300 });
    expect(screen.getByText(match.url)).toBeTruthy();

    const unrelated = packet("unrelated-live");
    pushPacket(unrelated);
    expect(screen.queryByText(unrelated.url)).toBeNull();
    expect(screen.getAllByRole("listitem")).toHaveLength(1);
    expect(screen.getByText(match.url)).toBeTruthy();

    fireEvent.click(screen.getByRole("button", { name: "Clear filters" }));
    await debounce();
    const resumed = packet("resumed-live");
    pushPacket(resumed);
    expect(screen.getByText(resumed.url)).toBeTruthy();
  });
});

describe("PacketsWindow search races", () => {
  it.each(["during the new debounce", "after the new result"] as const)(
    "ignores an old packetList response resolved %s",
    async (timing) => {
      await mountWindow();
      const oldRequest = deferredList();
      const newRequest = deferredList();
      listMock.mockImplementation((_profileId, query) => {
        if (query?.q === "old") return oldRequest.promise;
        if (query?.q === "new") return newRequest.promise;
        return Promise.resolve(result());
      });
      const search = screen.getByRole("textbox", { name: "Search packets" });
      fireEvent.change(search, { target: { value: "old" } });
      await debounce();
      expect(listMock).toHaveBeenLastCalledWith("profile-1", { q: "old", limit: 300 });

      fireEvent.change(search, { target: { value: "new" } });
      const stale = packet("old-result");
      const latest = packet("new-result");
      if (timing === "during the new debounce") {
        await act(async () => { oldRequest.resolve(result(stale)); });
        expect(screen.queryByText(stale.url)).toBeNull();
      }
      await debounce();
      expect(listMock).toHaveBeenLastCalledWith("profile-1", { q: "new", limit: 300 });
      await act(async () => { newRequest.resolve(result(latest)); });
      expect(screen.getByText(latest.url)).toBeTruthy();

      if (timing === "after the new result") {
        await act(async () => { oldRequest.resolve(result(stale)); });
      }
      expect(screen.queryByText(stale.url)).toBeNull();
      expect(screen.getByText(latest.url)).toBeTruthy();
      expect(screen.getAllByRole("listitem")).toHaveLength(1);
    },
  );
});

describe("PacketsWindow in-flight rows", () => {
  it("updates a row in place when its request finishes: same id, same position, no duplicate", async () => {
    await mountWindow();
    pushPacket(packet("slow", { status: null, pending: true }));
    pushPacket(packet("fast", { status: 200 }));
    expect(screen.getByText("https://example.test/slow (pending)")).toBeTruthy();

    // 请求结束时后端推的是同一条记录（同 id）的更新，不是一条新纪录。
    pushPacket(packet("slow", { status: 200, pending: false }));
    expect(screen.queryByText("https://example.test/slow (pending)")).toBeNull();
    expect(screen.getByText("https://example.test/slow")).toBeTruthy();
    expect(screen.getAllByRole("listitem").map((li) => li.textContent)).toEqual([
      "https://example.test/fast",
      "https://example.test/slow",
    ]);
  });

  it("re-lists from the server when the stream reports lag", async () => {
    await mountWindow();
    listMock.mockResolvedValueOnce(result(packet("after-lag")));
    act(() => { streamMock.mock.calls[0][0].onLag?.(3); });
    await act(async () => { await Promise.resolve(); });
    expect(screen.getByText("https://example.test/after-lag")).toBeTruthy();
  });
});
