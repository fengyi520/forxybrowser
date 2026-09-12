import type { ProxyEntry, UpstreamProxy } from "../../entities/proxy";
import type { ProfileMeta } from "../../entities/profile";

/// Global Settings -> Network environment snapshot, fetched once per table.
export type NetworkEnvSnapshot = {
  /** Global Settings -> Network environment: "direct" | "system" | "custom". */
  mode: string;
  /** The global custom upstream endpoint, when configured. */
  networkProxy: UpstreamProxy | null;
  /** Current OS proxy string (e.g. "127.0.0.1:10808"); null when none. */
  sysProxy: string | null;
};

export type ChainHop = {
  kind: "local" | "env" | "proxy" | "target";
  label: string;
  detail: string | null;
};

export type ProfileChain = {
  hops: ChainHop[];
  /** Comfort-out caveat, e.g. mode says system but no OS proxy is detected. */
  note: string | null;
};

export const proxyLine = (p: {
  kind: string;
  host: string;
  port: number;
  username?: string;
  password?: string;
}) =>
  p.username
    ? `${p.kind}://${p.username}:${p.password}@${p.host}:${p.port}`
    : `${p.kind}://${p.host}:${p.port}`;

/// Re-derives the exact path a profile's browser traffic takes at launch,
/// mirroring launch.rs profile_network / chain decisions:
///   - bound proxy + (entry chaining OR a profile-level network) -> the
///     network environment is prepended as a hop before the bound proxy;
///   - no bound proxy -> the network environment itself is the exit hop.
///   - "direct" or a missing environment -> no env hop (local -> exit).
export function buildProfileChain(
  profile: ProfileMeta,
  proxy: ProxyEntry | null,
  netEnv: NetworkEnvSnapshot | null,
): ProfileChain {
  const mode = profile.network ?? netEnv?.mode ?? "direct";
  const envProxy =
    profile.network === "custom"
      ? profile.network_proxy ?? netEnv?.networkProxy ?? null
      : netEnv?.networkProxy ?? null;
  const chainEnabled = (proxy?.use_upstream ?? false) || profile.network != null;

  const hops: ChainHop[] = [{ kind: "local", label: "Local network", detail: null }];
  let note: string | null = null;

  if (proxy) {
    if (chainEnabled) {
      if (mode === "system") {
        if (netEnv?.sysProxy) {
          hops.push({ kind: "env", label: "System proxy", detail: netEnv.sysProxy });
        } else {
          note = "Mode is system proxy but no OS proxy is detected - the chain falls back to the bound proxy.";
        }
      } else if (mode === "custom") {
        if (envProxy) {
          hops.push({ kind: "env", label: "Custom proxy", detail: proxyLine(envProxy) });
        } else {
          note = "Mode is custom proxy but none is configured - the chain falls back to the bound proxy.";
        }
      }
      // "direct": no prepend hop; the bound proxy is the exit.
    }
    hops.push({
      kind: "proxy",
      label: proxy.name || `${proxy.host}:${proxy.port}`,
      detail: proxyLine(proxy),
    });
  } else {
    // No bound proxy: the network environment itself is this window's exit.
    if (mode === "system") {
      if (netEnv?.sysProxy) {
        hops.push({ kind: "env", label: "System proxy", detail: netEnv.sysProxy });
      } else {
        note = "Mode is system proxy but no OS proxy is detected - windows connect directly.";
      }
    } else if (mode === "custom") {
      if (envProxy) {
        hops.push({ kind: "env", label: "Custom proxy", detail: proxyLine(envProxy) });
      } else {
        note = "Mode is custom proxy but none is configured - windows connect directly.";
      }
    }
  }
  hops.push({ kind: "target", label: "Target site", detail: null });
  return { hops, note };
}
