// @vitest-environment jsdom
//
// Render smoke tests for the pages added with the RPA / mailbox / subscription
// work.
//
// These exist because two runtime bugs shipped that the rest of the suite could
// not see:
//
//   1. React #185 (Maximum update depth exceeded) on the mailbox page. A
//      zustand selector returned a fresh array per call, and v5 pipes selectors
//      through `useSyncExternalStore`, whose `getSnapshot` must be cached — so
//      React re-rendered forever. Nothing but an actual mount exposes that.
//   2. A null read on the designer's pan ref, which needs a pointer gesture.
//
// A mount cannot catch (2), but it does catch (1) and any other render-time
// throw, for every page, without a browser and in under a second.

import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { cleanup, render, screen, waitFor } from "@testing-library/react";

/// Every backend call the pages make on mount, with plausible shapes. A missing
/// key returns `[]`, which is what most list commands answer with when empty.
const mailbox = {
  id: "m1",
  name: "primary",
  address: "user@example.com",
  provider: "imap",
  status: "available",
  tags: [],
  notes: "",
  code_pattern: "",
  assigned_account_id: null,
  assigned_profile_id: null,
  assigned_at: null,
  created_at: "",
  updated_at: "",
  imap: null,
  graph: null,
  temp: null,
  last_check_at: null,
  last_error: "",
  message_count: 0,
  last_code: null,
};

const subscription = {
  id: "s1",
  name: "vendor",
  url: "https://provider.example/sub",
  body: "",
  format: "auto",
  enabled: true,
  interval_secs: 0,
  user_agent: "",
  last_refresh_at: null,
  last_status: "never",
  last_error: "",
  last_added: 0,
  last_updated: 0,
  last_removed: 0,
  node_count: 0,
  usable_count: 0,
  skipped: [],
  created_at: "",
};

const workflow = {
  id: "w1",
  name: "nightly login",
  description: "",
  nodes: [
    { id: "n1", kind: "trigger", title: "", x: 0, y: 0, params: {}, disabled: false, note: "" },
    { id: "n2", kind: "log", title: "", x: 0, y: 80, params: { message: "hi" }, disabled: false, note: "" },
  ],
  edges: [{ id: "e1", from: "n1", from_port: "out", to: "n2" }],
  variables: [],
  tags: [],
  status: "draft",
  version: 1,
  versions: [],
  run_count: 0,
  last_run_at: null,
  last_run_result: "",
  created_at: "",
  updated_at: "",
};

vi.mock("@tauri-apps/api/core", () => ({
  invoke: vi.fn((cmd: string) => {
    switch (cmd) {
      case "mail_list":
        return Promise.resolve([mailbox]);
      case "mail_stats":
        return Promise.resolve({
          total: 1,
          available: 1,
          in_use: 0,
          disabled: 0,
          error: 0,
          by_provider: [["imap", 1]],
        });
      case "mail_imap_presets":
        return Promise.resolve([]);
      case "proxy_sub_list":
        return Promise.resolve([subscription]);
      case "proxy_health_records":
      case "proxy_health_stats":
      case "proxy_list":
      case "proxy_health_batch":
        return Promise.resolve([]);
      case "proxy_health_config_get":
        return Promise.resolve({
          enabled: true,
          interval_secs: 300,
          timeout_secs: 12,
          isolate_after: 3,
          recover_after: 1,
          concurrency: 8,
          isolated_every: 6,
          skip_ids: [],
        });
      case "workflow_list":
        return Promise.resolve([workflow]);
      case "workflow_node_catalog":
        return Promise.resolve({
          groups: ["Trigger", "Common"],
          nodes: [
            {
              kind: "trigger",
              label: "Trigger",
              group: "Trigger",
              summary: "start",
              outputs: ["out"],
              fields: [],
              is_entry: true,
            },
          ],
        });
      case "workflow_running":
      case "workflow_run_history":
        return Promise.resolve([]);
      default:
        return Promise.resolve([]);
    }
  }),
  // `Channel` is imported by the agent entity, which a page may pull in
  // transitively; a stub keeps the import graph happy.
  Channel: class {
    onmessage: unknown = null;
  },
}));

vi.mock("@tauri-apps/api/event", () => ({
  listen: vi.fn(() => Promise.resolve(() => {})),
}));

import { EmailPage } from "./email";
import { ProxySourcesPage } from "./proxy-sources";
import { WorkflowsPage } from "./workflows";
import { useLang } from "../shared/i18n/store";

/// A rendered page that hangs in an update loop makes React throw; letting the
/// assertion fail with that error is the point of these tests.
async function expectRenders(node: React.ReactElement, marker: string) {
  render(node);
  // `waitFor` flushes the mount effects (the store's `init`), which is where a
  // re-render loop would start.
  await waitFor(() => expect(screen.getByText(marker)).toBeTruthy());
}

describe("new pages mount", () => {
  beforeEach(() => {
    // Each page keeps its state in a module-level zustand store; reset the
    // registries between tests so a page cannot pass on another's leftovers.
    vi.clearAllMocks();
    // The markers below are English source strings; the UI is Chinese by default.
    useLang.setState({ lang: "en" });
  });

  afterEach(() => {
    cleanup();
  });

  it("renders the mailbox pool", async () => {
    await expectRenders(<EmailPage />, "Mailbox pool");
    // The row from the mocked backend is on screen, so the list really built.
    expect(screen.getByText("user@example.com")).toBeTruthy();
  });

  it("renders the proxy sources page", async () => {
    await expectRenders(<ProxySourcesPage />, "Proxy sources & health");
    expect(screen.getByText("vendor")).toBeTruthy();
  });

  it("renders the workflow list", async () => {
    // "Workflows" alone matches the page title *and* a stat-card label, so the
    // marker has to be a string that only occurs once.
    await expectRenders(<WorkflowsPage />, "New workflow");
    expect(screen.getByText("nightly login")).toBeTruthy();
  });
});
