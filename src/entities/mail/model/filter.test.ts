import { describe, expect, it } from "vitest";
import { filterMailboxes } from "./filter";
import type { Mailbox } from "./types";

/// Minimal fixtures: filterMailboxes only reads these fields.
function box(p: Partial<Mailbox>): Mailbox {
  return {
    id: p.id ?? "x",
    name: "",
    address: "a@example.com",
    provider: "imap",
    status: "available",
    tags: [],
    notes: "",
    ...p,
  } as Mailbox;
}

const pool: Mailbox[] = [
  box({ id: "1", address: "one@shop.com", name: "shop", provider: "imap", status: "available" }),
  box({ id: "2", address: "two@mail.tm", name: "temp", provider: "temp", status: "in_use" }),
  box({ id: "3", address: "three@corp.io", name: "corp", provider: "graph", status: "error", notes: "tenant A" }),
  box({
    id: "4",
    address: "four@batch.net",
    name: "batch",
    provider: "imap",
    status: "available",
    tags: ["facebook", "warmup"],
  }),
];

describe("filterMailboxes", () => {
  it("returns everything when nothing is set", () => {
    expect(filterMailboxes(pool, "", "all", "").map((m) => m.id)).toEqual(["1", "2", "3", "4"]);
  });

  it("filters by provider", () => {
    expect(filterMailboxes(pool, "", "imap", "").map((m) => m.id)).toEqual(["1", "4"]);
    expect(filterMailboxes(pool, "", "temp", "").map((m) => m.id)).toEqual(["2"]);
  });

  it("filters by status", () => {
    expect(filterMailboxes(pool, "", "all", "available").map((m) => m.id)).toEqual(["1", "4"]);
    expect(filterMailboxes(pool, "", "all", "error").map((m) => m.id)).toEqual(["3"]);
  });

  it("combines provider and status", () => {
    expect(filterMailboxes(pool, "", "imap", "available").map((m) => m.id)).toEqual(["1", "4"]);
    expect(filterMailboxes(pool, "", "temp", "available")).toEqual([]);
  });

  it("searches address, name, notes and tags, case-insensitively", () => {
    expect(filterMailboxes(pool, "SHOP", "all", "").map((m) => m.id)).toEqual(["1"]);
    expect(filterMailboxes(pool, "corp.io", "all", "").map((m) => m.id)).toEqual(["3"]);
    expect(filterMailboxes(pool, "tenant a", "all", "").map((m) => m.id)).toEqual(["3"]);
    expect(filterMailboxes(pool, "warmup", "all", "").map((m) => m.id)).toEqual(["4"]);
    expect(filterMailboxes(pool, "  batch  ", "all", "").map((m) => m.id)).toEqual(["4"]);
  });

  it("returns an empty list rather than throwing on no match", () => {
    expect(filterMailboxes(pool, "nothing-matches", "all", "")).toEqual([]);
    expect(filterMailboxes([], "", "all", "")).toEqual([]);
  });

  it("does not mutate the input array", () => {
    const before = pool.map((m) => m.id);
    filterMailboxes(pool, "shop", "all", "");
    expect(pool.map((m) => m.id)).toEqual(before);
  });
});
