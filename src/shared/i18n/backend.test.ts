import { describe, expect, it } from "vitest";
import { backendText, skippedText, validationText, VALIDATION_TEXT, SKIPPED_TEXT } from "./backend";

// The Rust side cannot pick the UI language, so it sends a stable `code` plus
// positional params next to an English `message`. These tests pin the contract:
// the code wins, params substitute in order, and an unknown code degrades to the
// English message instead of showing a raw identifier or an empty string.

describe("backendText", () => {
  it("renders the table entry for a known code", () => {
    expect(backendText("no_nodes", [], "the workflow has no nodes", VALIDATION_TEXT)).toBe(
      "工作流里没有任何节点",
    );
  });

  it("substitutes params in order", () => {
    expect(backendText("required", ["Selector"], "`Selector` is required", VALIDATION_TEXT)).toBe(
      "`Selector` 是必填项",
    );
    expect(
      backendText(
        "port_missing",
        ["Condition", "out", "true, false"],
        "`Condition` has no `out` output (it has: true, false)",
        VALIDATION_TEXT,
      ),
    ).toBe("`Condition` 没有 `out` 输出（它有的是：true, false）");
  });

  it("leaves a placeholder alone when its param is missing", () => {
    // Better a visible `{1}` than a silently wrong sentence.
    expect(backendText("required", [], "x", VALIDATION_TEXT)).toBe("`{0}` 是必填项");
  });

  it("falls back to the English message for an unknown or absent code", () => {
    const english = "something a newer backend invented";
    expect(backendText("invented_later", [], english, VALIDATION_TEXT)).toBe(english);
    expect(backendText(undefined, undefined, english, VALIDATION_TEXT)).toBe(english);
    expect(backendText("", [], english, VALIDATION_TEXT)).toBe(english);
  });
});

describe("the two tables", () => {
  it("covers every validation code the validator emits", () => {
    // Kept in step with `workflow::validate`; the Rust guard test covers the
    // node catalog, this covers the problem messages.
    for (const code of [
      "no_nodes",
      "no_entry",
      "unknown_kind",
      "required",
      "port_missing",
      "no_outgoing",
      "unconnected",
      "disabled",
    ]) {
      expect(VALIDATION_TEXT[code], `missing validation code: ${code}`).toBeTruthy();
    }
  });

  it("covers every skip code the parser emits", () => {
    for (const code of ["unsupported", "malformed", "unmatched"]) {
      expect(SKIPPED_TEXT[code], `missing skip code: ${code}`).toBeTruthy();
    }
  });
});

describe("the typed wrappers", () => {
  it("localize a validation issue", () => {
    expect(
      validationText({ code: "unknown_kind", params: ["teleport"], message: "unknown node kind `teleport`" }),
    ).toBe("未知的节点类型 `teleport`");
  });

  it("localize a skipped node", () => {
    expect(
      skippedText({ code: "unsupported", params: ["vmess"], reason: "vmess needs a local relay" }),
    ).toContain("vmess");
    expect(skippedText({ code: "unmatched", params: ["12"], reason: "12 lines" })).toBe(
      "12 行不匹配任何已知的代理格式",
    );
  });

  it("fall back for a record stored before the code field existed", () => {
    expect(validationText({ message: "`Selector` is required" })).toBe("`Selector` is required");
  });
});
