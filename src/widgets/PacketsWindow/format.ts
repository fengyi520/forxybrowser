/// Formatting + colour helpers shared by the packet console pieces.

export function fmtTime(ts: string): string {
  try {
    const d = new Date(ts);
    if (Number.isNaN(d.getTime())) return ts;
    const pad = (n: number) => String(n).padStart(2, "0");
    return `${pad(d.getMonth() + 1)}-${pad(d.getDate())} ${pad(d.getHours())}:${pad(d.getMinutes())}:${pad(d.getSeconds())}`;
  } catch {
    return ts;
  }
}

export function fmtClock(ts: string): string {
  try {
    const d = new Date(ts);
    if (Number.isNaN(d.getTime())) return "";
    const pad = (n: number) => String(n).padStart(2, "0");
    return `${pad(d.getHours())}:${pad(d.getMinutes())}:${pad(d.getSeconds())}.${String(d.getMilliseconds()).padStart(3, "0")}`;
  } catch {
    return "";
  }
}

export function fmtBytes(n: number): string {
  if (n < 1024) return `${n} B`;
  if (n < 1024 * 1024) return `${(n / 1024).toFixed(1)} KB`;
  return `${(n / (1024 * 1024)).toFixed(2)} MB`;
}

/// Durations: sub-second in ms, longer in seconds with one decimal.
export function fmtMs(ms: number | null | undefined): string {
  if (ms == null) return "—";
  if (ms < 1000) return `${Math.round(ms)} ms`;
  return `${(ms / 1000).toFixed(1)} s`;
}

export function typeColor(t: string): string {
  const TYPE_COLORS: Record<string, string> = {
    Document: "bg-primary-alpha-10 text-primary-base ring-primary-alpha-24",
    XHR: "bg-success-alpha-10 text-success-base ring-success-alpha-24",
    Fetch: "bg-success-alpha-10 text-success-base ring-success-alpha-24",
    Image: "bg-warning-alpha-10 text-warning-base ring-warning-alpha-24",
    Script: "bg-warning-alpha-10 text-warning-base ring-warning-alpha-24",
    Stylesheet: "bg-warning-alpha-10 text-warning-base ring-warning-alpha-24",
    Media: "bg-warning-alpha-10 text-warning-base ring-warning-alpha-24",
    WebSocket: "bg-error-alpha-10 text-error-base ring-error-alpha-24",
  };
  return TYPE_COLORS[t] ?? "bg-bg-weak-50 text-text-sub-600 ring-stroke-soft-200";
}

export function methodColor(m: string): string {
  const up = m.toUpperCase();
  if (up === "GET") return "bg-success-alpha-10 text-success-base ring-success-alpha-24";
  if (up === "POST") return "bg-primary-alpha-10 text-primary-base ring-primary-alpha-24";
  if (up === "PUT" || up === "PATCH") return "bg-warning-alpha-10 text-warning-base ring-warning-alpha-24";
  if (up === "DELETE") return "bg-error-alpha-10 text-error-base ring-error-alpha-24";
  return "bg-bg-weak-50 text-text-sub-600 ring-stroke-soft-200";
}

export function statusColor(s: number | null): string {
  if (s == null) return "bg-bg-weak-50 text-text-soft-400 ring-stroke-soft-200";
  if (s < 300) return "bg-success-alpha-10 text-success-base ring-success-alpha-24";
  if (s < 400) return "bg-warning-alpha-10 text-warning-base ring-warning-alpha-24";
  return "bg-error-alpha-10 text-error-base ring-error-alpha-24";
}

/// Tailwind cannot generate classes from runtime strings, so the waterfall bar
/// colour is resolved from a fixed map instead of `bg-${x}`.
export function typeBarColor(t: string): string {
  switch (t) {
    case "Document":
      return "#535efd";
    case "XHR":
    case "Fetch":
      return "#1fc16b";
    case "Script":
    case "Stylesheet":
    case "Image":
    case "Media":
      return "#fa7319";
    case "WebSocket":
      return "#fb3748";
    default:
      return "#a3a3a3";
  }
}

export function headersText(h: Record<string, string> | null | undefined): string {
  if (!h) return "";
  try {
    return JSON.stringify(h, null, 2);
  } catch {
    return String(h);
  }
}

/// Try to pretty-print a JSON body; fall back to the raw text.
export function prettyBody(text: string, mime: string | null): string {
  const looksJson =
    (mime ?? "").includes("json") || /^\s*[[{]/.test(text.slice(0, 1));
  if (!looksJson) return text;
  try {
    return JSON.stringify(JSON.parse(text), null, 2);
  } catch {
    return text;
  }
}

/// Host + path, used where the full URL is too long to show.
export function shortUrl(url: string): string {
  try {
    const u = new URL(url);
    return `${u.host}${u.pathname}${u.search}`;
  } catch {
    return url;
  }
}

/// 列表「域」列用。解析失败时退回原串（`ws://` 之类的非 http 协议 URL 解析
/// 是成功的，所以这里的兜底只针对真解析不了的脏数据）。
export function hostOf(url: string): string {
  try {
    return new URL(url).host || url;
  } catch {
    return url;
  }
}
