import { settingsGet, systemProxyDetect } from "../../settings";
import type { UpstreamProxy } from "../model/types";

/// Parse a proxy string the way the Rust side does: "host:port",
/// "http(s)://host:port", "socks5://user:pass@host:port", and Windows
/// Internet Settings "http=host:port;https=host:port". No scheme → HTTP.
export function parseUpstreamString(raw: string): UpstreamProxy | null {
  const t = raw.trim();
  if (!t) return null;
  let s = t;
  // Windows Internet Settings can be "http=host:port;https=host:port".
  if (s.includes("=") && !s.includes("://")) {
    let chosen: string | null = null;
    for (const part of s.split(";")) {
      const eq = part.indexOf("=");
      if (eq < 0) continue;
      const k = part.slice(0, eq).trim();
      const v = part.slice(eq + 1).trim();
      if (["https", "http", "socks", "socks5"].includes(k) && v.includes(":")) {
        chosen = v;
      }
    }
    if (!chosen) return null;
    s = chosen;
  }
  let kind = "http";
  if (s.startsWith("socks5://")) { kind = "socks5"; s = s.slice("socks5://".length); }
  else if (s.startsWith("socks4://")) { kind = "socks5"; s = s.slice("socks4://".length); }
  else if (s.startsWith("http://")) { kind = "http"; s = s.slice("http://".length); }
  else if (s.startsWith("https://")) { kind = "https"; s = s.slice("https://".length); }
  const at = s.lastIndexOf("@");
  let auth = "";
  let hp = s;
  if (at >= 0) {
    auth = s.slice(0, at);
    hp = s.slice(at + 1);
  }
  let username = auth;
  let password = "";
  const col = auth.indexOf(":");
  if (col >= 0) {
    username = auth.slice(0, col);
    password = auth.slice(col + 1);
  }
  const colon = hp.lastIndexOf(":");
  if (colon < 0) return null;
  const host = hp.slice(0, colon).trim();
  const port = Number(hp.slice(colon + 1));
  if (!host || !Number.isInteger(port) || port <= 0 || port > 65535) return null;
  return { kind, host, port, username, password };
}

/// Resolve the current Settings → Network environment as an upstream hop.
/// "custom" → the configured network_proxy; "system" → the OS proxy right
/// now; "direct"/anything else → null (no prepend hop, chain disabled).
export async function resolveUpstream(): Promise<UpstreamProxy | null> {
  let s;
  try { s = await settingsGet(); } catch { return null; }
  const mode = s.network_mode ?? "direct";
  if (mode === "custom") {
    const np = s.network_proxy;
    if (np && np.host.trim()) {
      return {
        kind: np.kind,
        host: np.host,
        port: np.port,
        username: np.username ?? "",
        password: np.password ?? "",
      };
    }
    return null;
  }
  if (mode === "system") {
    try {
      const raw = await systemProxyDetect();
      return raw ? parseUpstreamString(raw) : null;
    } catch { return null; }
  }
  return null;
}
