import type { PacketQuery } from "../../entities/packets";

export type SearchChip = { key: string; label: string };

export type ParsedSearch = {
  query: PacketQuery;
  chips: SearchChip[];
  /// Any active condition pauses live WS appends: the pushed packet cannot be
  /// re-checked against server-side full-text, so the list would go stale-free
  /// but wrong. Refresh (or clear the box) to see new traffic again.
  active: boolean;
};

function parseSize(v: string): number | undefined {
  const m = /^([0-9.]+)\s*(b|kb|mb|k|m)?$/i.exec(v);
  if (!m) return undefined;
  const n = Number.parseFloat(m[1]);
  if (Number.isNaN(n)) return undefined;
  const unit = (m[2] ?? "b").toLowerCase();
  const mult = unit === "kb" || unit === "k" ? 1024 : unit === "mb" || unit === "m" ? 1024 * 1024 : 1;
  return Math.round(n * mult);
}

function parseMs(v: string): number | undefined {
  const m = /^([0-9.]+)\s*(ms|s)?$/i.exec(v);
  if (!m) return undefined;
  const n = Number.parseFloat(m[1]);
  if (Number.isNaN(n)) return undefined;
  return (m[2] ?? "ms").toLowerCase() === "s" ? Math.round(n * 1000) : Math.round(n);
}

/// Console search grammar, evaluated server-side:
///   status:200 | status:4xx | status:>=500 | status:error
///   domain:api.example.com        (host only)
///   method:POST
///   mime:json
///   larger-than:100k              (b | kb | mb)
///   slower-than:500               (ms | s)
///   body:signature                (explicit full-text term)
/// Anything else is a full-text term; whitespace-separated terms AND together.
export function parseSearch(input: string): ParsedSearch {
  const query: PacketQuery = {};
  const chips: SearchChip[] = [];
  const terms: string[] = [];

  for (const raw of input.trim().split(/\s+/)) {
    if (!raw) continue;
    const m = /^([a-zA-Z-]+):(.*)$/.exec(raw);
    if (!m) {
      terms.push(raw.toLowerCase());
      continue;
    }
    const key = m[1].toLowerCase();
    const val = m[2].trim();
    if (!val) continue;
    switch (key) {
      case "status":
        query.status = val;
        chips.push({ key: `status:${val}`, label: `状态 ${val}` });
        break;
      case "domain":
      case "host":
        query.domain = val;
        chips.push({ key: raw, label: `域名 ${val}` });
        break;
      case "method":
        query.method = val.toUpperCase();
        chips.push({ key: raw, label: `方法 ${val.toUpperCase()}` });
        break;
      case "mime":
      case "type":
        query.mime = val;
        chips.push({ key: raw, label: `类型 ${val}` });
        break;
      case "larger-than": {
        const bytes = parseSize(val);
        if (bytes != null) {
          query.min_size = bytes;
          chips.push({ key: raw, label: `> ${val}` });
        }
        break;
      }
      case "slower-than": {
        const ms = parseMs(val);
        if (ms != null) {
          query.slower_than = ms;
          chips.push({ key: raw, label: `慢于 ${val}` });
        }
        break;
      }
      case "body":
        terms.push(val.toLowerCase());
        chips.push({ key: raw, label: `正文 ${val}` });
        break;
      default:
        // Unknown prefix: treat the whole token as a text term.
        terms.push(raw.toLowerCase());
    }
  }

  if (terms.length > 0) {
    query.q = terms.join(" ");
  }
  const active =
    terms.length > 0 ||
    query.status != null ||
    query.domain != null ||
    query.method != null ||
    query.mime != null ||
    query.min_size != null ||
    query.slower_than != null;
  return { query, chips, active };
}

/**
 * 反向：PacketQuery → 搜索框文本。
 *
 * 保存视图要能**完整还原**筛选条件，所以必须能重建搜索框里的每一个 token。
 * 解析器认识的键全都能还原；`type` 是解析器的 "type:" 别名（实际落到
 * `mime`），单独存进 `query.type` 的那份在重建时并回 mime。
 */
export function queryToSearch(query: PacketQuery): string {
  const parts: string[] = [];
  if (query.q) parts.push(query.q);
  if (query.status) parts.push(`status:${query.status}`);
  if (query.domain) parts.push(`domain:${query.domain}`);
  if (query.method) parts.push(`method:${query.method}`);
  if (query.mime) parts.push(`mime:${query.mime}`);
  if (query.type) parts.push(`type:${query.type}`);
  if (query.min_size != null) parts.push(`larger-than:${query.min_size}`);
  if (query.slower_than != null) parts.push(`slower-than:${query.slower_than}`);
  return parts.join(" ");
}
