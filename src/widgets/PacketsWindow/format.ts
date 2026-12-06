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
  // 以前只取第一个字符来判：正文以空格 / 换行开头（很常见）就认不出是 JSON，
  // 只有 MIME 里带 "json" 才会格式化。
  const looksJson = (mime ?? "").includes("json") || /^\s*[[{]/.test(text);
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

/// 网络失败原因分类（与 Rust `packet_capture::error_kind` 的返回值一一对应）。
///
/// 后端只落一个稳定的机器可读 kind，展示层在这里翻译 —— 避免同一句中文在
/// 前后端各写一份、然后慢慢漂移。
export const ERROR_KIND_LABEL: Record<string, string> = {
  dns: "域名解析失败",
  tls: "TLS / 证书错误",
  timeout: "请求超时",
  blocked: "被本地规则拦截",
  refused: "目标拒绝连接",
  reset: "连接被重置",
  connection: "连接失败",
  protocol: "协议错误",
  unknown: "未知失败",
};

/// 列表状态列的短标记。失败请求没有 status（显示 "—"），不给个名字就完全
/// 看不出「被自己规则拦的」和「DNS 真挂了」的区别 —— 而这是排障第一个要问的。
export const ERROR_KIND_SHORT: Record<string, string> = {
  dns: "DNS",
  tls: "TLS",
  timeout: "超时",
  blocked: "拦截",
  refused: "拒绝",
  reset: "重置",
  connection: "连接",
  protocol: "协议",
  unknown: "失败",
};

/// 一句话排查方向，挂到 tooltip 上。
export const ERROR_KIND_HINT: Record<string, string> = {
  dns: "检查 DNS / hosts / 代理",
  tls: "证书链、SNI 或中间人代理问题",
  timeout: "目标不响应，或代理链路过慢",
  blocked: "被本地 net-rules / 扩展 / CSP 拦下，不是网络故障",
  refused: "目标端口没人监听，或代理拒绝转发",
  reset: "连接被对端或中间设备掐断",
  connection: "不可达 / 代理异常 / 网络切换",
  protocol: "HTTP/2、SPDY 等协议层错误",
  unknown: "未归类的加载失败",
};

export function errorKindLabel(kind: string | null | undefined): string {
  if (!kind) return "";
  return ERROR_KIND_LABEL[kind] ?? ERROR_KIND_LABEL.unknown;
}

export function errorKindShort(kind: string | null | undefined): string {
  if (!kind) return "";
  return ERROR_KIND_SHORT[kind] ?? ERROR_KIND_SHORT.unknown;
}

export function errorKindHint(kind: string | null | undefined): string {
  if (!kind) return "";
  return ERROR_KIND_HINT[kind] ?? ERROR_KIND_HINT.unknown;
}
