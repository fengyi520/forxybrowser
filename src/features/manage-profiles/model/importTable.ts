/// Pure CSV / spreadsheet table parsing shared by the profile import dialog
/// and its regression tests. Kept free of React and Tauri so it can run in a
/// plain Node test environment.

export type Row = Record<string, string>;

/// Canonical field -> accepted header aliases (lower-case, punctuation-free).
export const FIELDS = [
  { key: "name", label: "Name", required: true },
  { key: "notes", label: "Notes" },
  { key: "folder", label: "Folder" },
  { key: "quick_code", label: "Quick code" },
  { key: "proxy_id", label: "Proxy ID" },
] as const;

export type FieldKey = (typeof FIELDS)[number]["key"];

const ALIASES: Record<FieldKey, string[]> = {
  name: ["name", "profile", "profile_name", "title"],
  notes: ["notes", "note", "remark", "remarks", "comment"],
  folder: ["folder", "group", "category", "tag", "tags"],
  quick_code: ["quickcode", "quick_code", "code", "shortcode", "short_code"],
  proxy_id: ["proxyid", "proxy_id", "proxy", "proxyid_"],
};

export const normalizeHeader = (v: string) =>
  v.trim().toLowerCase().replace(/[^a-z0-9]+/g, "_").replace(/^_+|_+$/g, "");

export function detectMapping(headers: string[]): Partial<Record<FieldKey, string>> {
  const out: Partial<Record<FieldKey, string>> = {};
  for (const field of FIELDS) {
    const hit = headers.find((h) => {
      const n = normalizeHeader(h);
      return ALIASES[field.key].includes(n) || n === normalizeHeader(field.label);
    });
    if (hit) out[field.key] = hit;
  }
  return out;
}

const isBlank = (r: Row) => Object.values(r).every((v) => !String(v ?? "").trim());

/// Turn a parsed spreadsheet matrix into a header + row-object shape. Blank
/// rows are removed before the header is read so trailing empty lines cannot
/// shift the column mapping.
export function matrixToRows(matrix: unknown[][], skipFirst: boolean): { headers: string[]; rows: Row[] } {
  const clean = matrix.filter((r) => Array.isArray(r) && r.some((c) => String(c ?? "").trim() !== ""));
  if (skipFirst) clean.shift();
  const headers = (clean.shift() ?? []).map((h) => String(h ?? "").trim());
  const rows = clean.map((cells) => {
    const row: Row = {};
    headers.forEach((h, i) => { if (h) row[h] = String(cells[i] ?? "").trim(); });
    return row;
  }).filter((r) => !isBlank(r));
  return { headers: headers.filter(Boolean), rows };
}

/// Minimal RFC-4180-ish CSV parser: quoted fields, escaped quotes, CRLF/LF.
export function parseCsv(text: string, skipFirst: boolean): { headers: string[]; rows: Row[] } {
  const cells: string[][] = [];
  let row: string[] = [];
  let field = "";
  let quoted = false;
  for (let i = 0; i < text.length; i++) {
    const c = text[i];
    if (quoted) {
      if (c === '"') {
        if (text[i + 1] === '"') { field += '"'; i++; } else quoted = false;
      } else field += c;
    } else if (c === '"') {
      quoted = true;
    } else if (c === ",") {
      row.push(field); field = "";
    } else if (c === "\n" || c === "\r") {
      if (c === "\r" && text[i + 1] === "\n") i++;
      row.push(field); field = ""; cells.push(row); row = [];
    } else {
      field += c;
    }
  }
  if (field !== "" || row.length > 0) { row.push(field); cells.push(row); }
  return matrixToRows(cells, skipFirst);
}

/// Rows that can actually be imported: Name is the only required column.
export function rowsWithName(rows: Row[], mapping: Partial<Record<FieldKey, string>>): Row[] {
  const key = mapping.name ?? "";
  return rows.filter((r) => String(r[key] ?? "").trim() !== "");
}