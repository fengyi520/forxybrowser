import { describe, expect, it } from "vitest";
import {
  detectMapping,
  matrixToRows,
  normalizeHeader,
  parseCsv,
  rowsWithName,
} from "./importTable";

describe("normalizeHeader", () => {
  it("lower-cases and collapses punctuation to underscores", () => {
    expect(normalizeHeader("  Quick Code  ")).toBe("quick_code");
    expect(normalizeHeader("Proxy-ID")).toBe("proxy_id");
    expect(normalizeHeader("!!!")).toBe("");
  });
});

describe("detectMapping", () => {
  it("maps aliases and canonical labels to the original headers", () => {
    const mapping = detectMapping(["Profile Name", "Remark", "Group", "Short Code", "Proxy"]);
    expect(mapping).toEqual({
      name: "Profile Name",
      notes: "Remark",
      folder: "Group",
      quick_code: "Short Code",
      proxy_id: "Proxy",
    });
  });

  it("leaves columns it cannot recognize unmapped", () => {
    expect(detectMapping(["Name", "Whatever"])).toEqual({ name: "Name" });
  });
});

describe("parseCsv", () => {
  it("parses quoted fields, escaped quotes and CRLF rows", () => {
    const parsed = parseCsv('Name,Notes,Folder\r\n"Acme, Inc.","He said ""hi""",Sales\r\n', false);
    expect(parsed.headers).toEqual(["Name", "Notes", "Folder"]);
    expect(parsed.rows).toEqual([{ Name: "Acme, Inc.", Notes: 'He said "hi"', Folder: "Sales" }]);
  });

  it("handles LF-only input and drops blank lines", () => {
    const parsed = parseCsv("Name,Folder\nOne,Sales\n\nTwo,\n", false);
    expect(parsed.rows).toEqual([
      { Name: "One", Folder: "Sales" },
      { Name: "Two", Folder: "" },
    ]);
  });

  it("skips the first line when requested", () => {
    const parsed = parseCsv("not the header\nName,Folder\nThe One,Sales\n", true);
    expect(parsed.headers).toEqual(["Name", "Folder"]);
    expect(parsed.rows).toEqual([{ Name: "The One", Folder: "Sales" }]);
  });

  it("returns no rows for a header-only file", () => {
    const parsed = parseCsv("Name,Folder\n", false);
    expect(parsed.headers).toEqual(["Name", "Folder"]);
    expect(parsed.rows).toEqual([]);
  });
});

describe("matrixToRows", () => {
  it("trims headers and cells and ignores fully blank rows", () => {
    const parsed = matrixToRows([
      [" Name ", "Notes"],
      ["  One  ", "  first  "],
      ["", ""],
    ], false);
    expect(parsed).toEqual({
      headers: ["Name", "Notes"],
      rows: [{ Name: "One", Notes: "first" }],
    });
  });

  it("shifts the header away when skipping the first line", () => {
    const parsed = matrixToRows([["ignore"], ["Name"], ["One"]], true);
    expect(parsed).toEqual({ headers: ["Name"], rows: [{ Name: "One" }] });
  });
});

describe("rowsWithName", () => {
  it("keeps only rows that have a non-blank mapped name", () => {
    const rows = [
      { Profile: "One", Notes: "" },
      { Profile: "   ", Notes: "blank" },
      { Profile: "Two", Notes: "kept" },
    ];
    expect(rowsWithName(rows, { name: "Profile" })).toEqual([
      { Profile: "One", Notes: "" },
      { Profile: "Two", Notes: "kept" },
    ]);
  });

  it("returns nothing when the name column is unmapped", () => {
    expect(rowsWithName([{ Name: "One" }], {})).toEqual([]);
  });
});