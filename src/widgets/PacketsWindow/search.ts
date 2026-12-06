import type { PacketQuery } from "../../entities/packets";

export type SearchChip = { key: string; label: string; start?: number; end?: number };
export type ParsedSearch = {
  query: PacketQuery;
  chips: SearchChip[];
  warnings: string[];
  active: boolean;
};

type SearchToken = { value: string; start: number; end: number; quoted: boolean; unclosed: boolean };

// Quotes delimit a value only at the beginning or directly after a field colon.
// Apostrophes inside ordinary text (e.g. don't) remain literal.
function tokenize(input: string): SearchToken[] {
  const tokens: SearchToken[] = [];
  let i = 0;
  while (i < input.length) {
    if (/\s/.test(input[i])) { i += 1; continue; }
    const start = i;
    let value = "";
    let quote = "";
    let quoted = false;
    while (i < input.length) {
      const ch = input[i];
      if (quote) {
        if (ch === "\\" && (input[i + 1] === quote || input[i + 1] === "\\")) {
          value += input[i + 1]; i += 2; continue;
        }
        if (ch === quote) { quote = ""; i += 1; continue; }
      } else {
        if (/\s/.test(ch)) break;
        if ((ch === '"' || ch === "'") && (i === start || /^[a-z-]+:$/i.test(value))) {
          quote = ch; quoted = true; i += 1; continue;
        }
      }
      value += ch;
      i += 1;
    }
    tokens.push({ value, start, end: i, quoted, unclosed: !!quote });
  }
  return tokens;
}

function parseNumber(value: string, units: Record<string, number>): number | undefined {
  const match = /^(\d+(?:\.\d+)?|\.\d+)\s*([a-z]*)$/i.exec(value);
  if (!match) return undefined;
  const multiplier = units[match[2].toLowerCase()];
  if (multiplier == null) return undefined;
  const number = Math.round(Number(match[1]) * multiplier);
  return Number.isSafeInteger(number) ? number : undefined;
}

const STATUS = /^(?:error|[1-5]xx|(?:>=|<)?[1-5]\d{2})$/i;
const METHODS = /^[A-Z]+$/i;

/** Search is evaluated over the full capture buffer by the backend. */
export function parseSearch(input: string): ParsedSearch {
  const query: PacketQuery = {};
  const chips: SearchChip[] = [];
  const warnings: string[] = [];
  const terms: string[] = [];
  const tokens = tokenize(input);
  for (const token of tokens) {
    const { value: raw, start, end } = token;
    if (token.unclosed) warnings.push("引号尚未闭合，已按当前内容搜索");
    const match = /^["']/.test(input[start]) ? null : /^([a-z-]+):(.*)$/i.exec(raw);
    const key = match?.[1].toLowerCase();
    const val = match?.[2].trim() ?? "";
    let label = "";
    if (match && !val) {
      warnings.push(`请填写 ${key}: 后的搜索内容`);
      terms.push(raw);
    } else if (key && val) {
      switch (key) {
        case "status":
          if (STATUS.test(val)) { query.status = val.toLowerCase(); label = `状态 ${val.toLowerCase()}`; }
          else warnings.push(`状态条件无效：${val}（例如 404、4xx、>=500、error）`);
          break;
        case "domain": case "host": query.domain = val; label = `域名 ${val}`; break;
        case "url": query.url = val; label = `URL ${val}`; break;
        case "method":
          if (METHODS.test(val)) { query.method = val.toUpperCase(); label = `方法 ${val.toUpperCase()}`; }
          else warnings.push(`请求方法无效：${val}`);
          break;
        case "mime": query.mime = val; label = `MIME ${val}`; break;
        case "type": query.type = val; label = `类型 ${val}`; break;
        case "larger-than": {
          const bytes = parseNumber(val, { "": 1, b: 1, k: 1024, kb: 1024, m: 1048576, mb: 1048576 });
          if (bytes != null) { query.min_size = bytes; label = `至少 ${val}`; }
          else warnings.push(`大小条件无效：${val}（例如 100k、1mb）`);
          break;
        }
        case "slower-than": {
          const ms = parseNumber(val, { "": 1, ms: 1, s: 1000 });
          if (ms != null) { query.slower_than = ms; label = `慢于 ${val}`; }
          else warnings.push(`耗时条件无效：${val}（例如 500ms、1s）`);
          break;
        }
        case "body": query.body = val; label = `载荷/正文 ${val}`; break;
        case "request": case "req": query.request_body = val; label = `请求载荷 ${val}`; break;
        case "response": case "res": query.response_body = val; label = `响应正文 ${val}`; break;
        case "header": case "headers": query.header = val; label = `请求/响应头 ${val}`; break;
      }
      if (!label) terms.push(raw);
    } else if (raw) {
      terms.push(raw);
    }
    chips.push({ key: `${start}:${raw}`, label: label || `关键字 ${raw}`, start, end });
  }
  // Full-text retains whitespace-separated AND semantics; quoted field values
  // such as request:"hello world" use contiguous substring matching.
  if (terms.length > 0) query.q = terms.join(" ").toLowerCase();
  return { query, chips, warnings: [...new Set(warnings)], active: tokens.length > 0 };
}

export function removeSearchChip(input: string, chip: SearchChip): string {
  if (chip.start == null || chip.end == null) return input;
  return `${input.slice(0, chip.start).trimEnd()} ${input.slice(chip.end).trimStart()}`.trim();
}

function quoteValue(value: string): string {
  return /\s|["']/.test(value) ? JSON.stringify(value) : value;
}

/** Saved queries preserve each field, including resource type vs MIME. */
export function queryToSearch(query: PacketQuery): string {
  const parts: string[] = [];
  if (query.q) parts.push(...query.q.split(/\s+/).filter(Boolean).map((term) => JSON.stringify(term)));
  const fields: [string, string | undefined][] = [
    ["status", query.status], ["domain", query.domain], ["url", query.url],
    ["method", query.method], ["mime", query.mime], ["type", query.type],
    ["body", query.body], ["request", query.request_body],
    ["response", query.response_body], ["header", query.header],
  ];
  for (const [key, value] of fields) if (value) parts.push(`${key}:${quoteValue(value)}`);
  if (query.min_size != null) parts.push(`larger-than:${query.min_size}`);
  if (query.slower_than != null) parts.push(`slower-than:${query.slower_than}`);
  return parts.join(" ");
}

/** 搜索框里一个词写的是哪个字段（`status:404` → `status`）；普通关键字是 null。 */
function searchFieldOf(token: string): string | null {
  if (/^["']/.test(token)) return null;
  return /^([a-z-]+):/i.exec(token)?.[1]?.toLowerCase() ?? null;
}

/**
 * 摘掉搜索框里某个字段的全部条件，其余内容原样保留。
 * 给「下拉和搜索框写同一个条件」用：下拉选了值，搜索框里同字段的条件就摘掉 ——
 * 后操作的赢，界面上不会同时挂两个互斥的胶囊。
 */
export function removeSearchField(input: string, field: string): string {
  let out = input;
  const chips = parseSearch(out)
    .chips.filter((chip) => chip.start != null && chip.end != null)
    .filter((chip) => searchFieldOf(out.slice(chip.start as number, chip.end as number)) === field)
    // 从后往前摘：前面词的位置才不会错位。
    .sort((a, b) => (b.start ?? 0) - (a.start ?? 0));
  for (const chip of chips) out = removeSearchChip(out, chip);
  return out;
}

/** 搜索框这次的内容写了哪些字段（用来复位和它冲突的下拉）。 */
export function searchFields(input: string): Set<string> {
  return new Set(
    parseSearch(input).chips
      .filter((chip) => chip.start != null && chip.end != null)
      .map((chip) => searchFieldOf(input.slice(chip.start as number, chip.end as number)))
      .filter((field): field is string => field != null),
  );
}
