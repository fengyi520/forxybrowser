// Top-level façade — bundles the runtime, fingerprint library, and
// browser launcher. Mirrors the Python `ShardX` class.
import { chromium, type Browser as PatchrightBrowser } from "patchright";
import { existsSync, mkdirSync, readFileSync, readdirSync, rmSync, writeFileSync } from "node:fs";
import { join } from "node:path";
import { randomUUID } from "node:crypto";

import { Runtime, type ProgressCb } from "./runtime.js";
import { FingerprintLibrary, Profile } from "./profile.js";
import { Browser, type LaunchOptions, type BrowserSession } from "./browser.js";
import { randomizeHardware, randomizePlatformVersion } from "./randomize.js";
import { parseProxy, probeUdp } from "./proxy.js";
import { geoCheckVia, type GeoInfo } from "./geo.js";
import { startChainBridge, type ChainBridge } from "./chain.js";

export interface ShardXOptions {
  /** Where the engine, Widevine, and bundled fingerprint library live
   *  (defaults to the per-OS app-data dir). */
  cacheDir?: string;
  progress?: ProgressCb;
  /** Per-profile user-data-dir root (cookies, IndexedDB, cache).
   *  Defaults to `./shardx-profiles/` next to the running script. */
  profilesDir?: string;
}

export interface ShardXLaunchOptions extends LaunchOptions {
  /** When true, re-pick hardware_concurrency / device_memory / platform_version before launch. */
  randomize?: boolean;
}

export interface ProxyCheckResult {
  udpMs: number | null;
  geo: GeoInfo;
  wouldEnableQuic: boolean;
  wouldSetWebrtc: "auto" | "tcp_only";
}

/** Per-hop result inside a `ChainCheckResult`. */
export interface ChainHopCheck {
  url: string;
  udpMs: number | null;
  /** null for relay hops of a cascade — only the exit hop is geo-probed. */
  geo: GeoInfo | null;
  wouldEnableQuic: boolean;
  wouldSetWebrtc: "auto" | "tcp_only";
}

/** Outcome of `checkChain()` — mirrors the Python SDK's `check_chain`. */
export interface ChainCheckResult {
  /** One entry per hop, in order. */
  hops: ChainHopCheck[];
  /** Geo of the last hop (the exit); for a 1-hop chain this is hop1's geo. */
  exitGeo: GeoInfo;
  /** Loopback cascade URL when 2 hops, else null. */
  bridgeUrl: string | null;
  /** Live bridge when `keepBridge` was set, else null. */
  bridge: ChainBridge | null;
  /** Always null for a cascade (CONNECT-only: no UDP relay); hop1's RTT for 1 hop. */
  udpMs: number | null;
  wouldEnableQuic: boolean;
  wouldSetWebrtc: "auto" | "tcp_only";
}

/** Outcome of `launchMany()`: launched sessions (input order) + failures. */
export interface LaunchManyResult {
  sessions: BrowserSession[];
  /** [profile, error] pairs for profiles that failed to launch. */
  failures: Array<[unknown, Error]>;
}

export class ShardX {
  readonly runtime: Runtime;
  readonly library: FingerprintLibrary;
  private readonly browser: Browser;

  constructor(opts: ShardXOptions = {}) {
    this.runtime = new Runtime(opts);
    this.library = new FingerprintLibrary(this.runtime);
    this.browser = new Browser(this.runtime);
  }

  /** All bundled fingerprint ids, optionally filtered by `navigator.platform`.
   *  Auto-installs the fingerprint library on first call. */
  async listProfiles(opts: { platform?: string } = {}): Promise<string[]> {
    await this.runtime.install();
    return opts.platform ? Array.from(this.library.filter({ platform: opts.platform })) : this.library.ids();
  }

  /** Pick a random profile from the library.  Auto-installs on first call. */
  async randomProfile(opts: { platform?: string } = {}): Promise<Profile> {
    const ids = await this.listProfiles(opts);
    if (ids.length === 0) {
      throw new Error(`No bundled profiles found${opts.platform ? ` for platform=${opts.platform}` : ""}. Did you call ensureInstalled()?`);
    }
    return this.library.load(ids[Math.floor(Math.random() * ids.length)]);
  }

  // ---- persistent profiles ----
  //
  // A *saved profile* is a frozen, uniquely-id'd copy of a library template
  // (or a random one) enriched with randomized hardware/platform_version — the
  // same thing the desktop launcher does on "create profile". It lives in its
  // own folder `<profilesRoot>/<id>/` together with its browser state, so you
  // can reopen the exact same profile later or delete it.

  /** Create a new persistent profile from a library template (or a random one
   *  when `template` is omitted), enriched with randomized hardware +
   *  platform_version under a fresh unique id, and frozen to disk. Launch it
   *  with `launch(profile, { randomize: false })`. */
  async createProfile(template?: string, opts: { platform?: string } = {}): Promise<Profile> {
    await this.runtime.install();
    const src = template == null
      ? await this.randomProfile({ platform: opts.platform })
      : this.library.load(template);
    const id = randomUUID().replace(/-/g, "");
    const profile = new Profile(src.config, id);   // ctor deep-clones
    // Seed hardware by the new id so the pick is stable across reopens.
    randomizeHardware(profile.config, id);
    randomizePlatformVersion(profile.config);
    this.saveProfile(profile);
    return profile;
  }

  /** Persist a profile's current config to its on-disk folder. Call after
   *  mutating a reopened profile (e.g. `setNoise`) to keep changes. */
  saveProfile(profile: Profile): void {
    mkdirSync(join(this.runtime.profilesRoot, profile.id), { recursive: true });
    writeFileSync(this.profileJsonPath(profile.id), JSON.stringify(profile.config, null, 2));
  }

  /** Reopen a previously created profile by id (same fingerprint + state). */
  openProfile(id: string): Profile {
    const path = this.profileJsonPath(id);
    if (!existsSync(path)) throw new Error(`saved profile '${id}' not found`);
    return new Profile(JSON.parse(readFileSync(path, "utf8")), id);
  }

  /** Ids of every saved profile, sorted. */
  listSavedProfiles(): string[] {
    const root = this.runtime.profilesRoot;
    if (!existsSync(root)) return [];
    return readdirSync(root, { withFileTypes: true })
      .filter((e) => e.isDirectory() && existsSync(join(root, e.name, "profile.json")))
      .map((e) => e.name)
      .sort();
  }

  /** Delete a saved profile and all its state (cookies, cache, …). */
  deleteProfile(id: string): void {
    const d = join(this.runtime.profilesRoot, id);
    if (existsSync(d)) rmSync(d, { recursive: true, force: true });
  }

  private profileJsonPath(id: string): string {
    return join(this.runtime.profilesRoot, id, "profile.json");
  }

  /**
   * Launch a profile. Get one from `createProfile()` (recommended — a
   * persistent profile), `Profile.fromFile()`, or pass your own config object.
   * Library templates aren't launched directly: go through `createProfile` so
   * each run has a stable identity and the bundled fingerprint library stays
   * untouched.
   *
   * @param profile  A `Profile` (or a raw config object).
   * @param opts.randomize When true, re-roll hw_concurrency / device_memory /
   *   platform_version first. Leave it off for a saved profile or its frozen
   *   fingerprint will drift.
   * All other options forwarded to `Browser.launch` (proxy, cdp, headless, webrtc, screenMode, …).
   */
  async launch(profile: Profile | Record<string, unknown>, opts: ShardXLaunchOptions = {}): Promise<BrowserSession> {
    if (!(profile instanceof Profile)) {
      if (profile && typeof profile === "object") {
        profile = new Profile(profile);
      } else {
        throw new TypeError(
          "launch() takes a Profile (or config object). To launch a library " +
          "template or a random one, call createProfile(...) first, then launch " +
          "the returned profile.",
        );
      }
    }
    await this.runtime.install();
    if (opts.randomize) {
      randomizeHardware(profile.config, profile.id);
      randomizePlatformVersion(profile.config);
    }
    const { randomize: _r, ...launchOpts } = opts;
    return this.browser.launch(profile, launchOpts);
  }

  /**
   * Launch a profile AND connect patchright in one call.  Returns an
   * object with the patchright `Browser`, the raw `BrowserSession`, and
   * a `close()` that tears both down.
   *
   * Requires `patchright` (`npm install patchright`) as an optional
   * peer-dependency.
   *
   * @example
   * const profile = await sdk.createProfile("win-rtx4060");
   * const { browser, close } = await sdk.session(profile, { proxy: "socks5://…" });
   * try {
   *   const page = await browser.contexts()[0].newPage();
   *   await page.goto("https://example.com");
   * } finally {
   *   await close();
   * }
   */
  async session(profile: Profile | Record<string, unknown>, opts: ShardXLaunchOptions = {}): Promise<{
    browser: PatchrightBrowser;
    session: BrowserSession;
    close: () => Promise<void>;
  }> {
    const sess = await this.launch(profile, { ...opts, cdp: true });
    if (!sess.cdpUrl) {
      await sess.stop();
      throw new Error("CDP endpoint unavailable — engine failed to expose remote-debugging port");
    }
    const browser = await chromium.connectOverCDP(sess.cdpUrl);
    return {
      browser,
      session: sess,
      async close() {
        try { await browser.close(); } catch { /* ignore */ }
        await sess.stop();
      },
    };
  }

  /**
   * Validate a proxy URL before binding it to a profile. Returns the same
   * data the launcher uses to decide QUIC + WebRTC policy.
   */
  async checkProxy(proxyUrl: string): Promise<ProxyCheckResult> {
    const parsed = parseProxy(proxyUrl);
    const udpMs = parsed.scheme === "socks5" ? await probeUdp(parsed) : null;
    const geo = await geoCheckVia(parsed);
    const udpOk = udpMs !== null;
    return {
      udpMs,
      geo,
      wouldEnableQuic: udpOk,
      wouldSetWebrtc: udpOk ? "auto" : "tcp_only",
    };
  }
  /**
   * Validate a 1- or 2-hop chained proxy — the SDK counterpart of the
   * desktop launcher's chain.rs loopback cascade.
   *
   * - hop1Url only        — single hop, identical semantics to checkProxy().
   * - hop1Url + hop2Url — starts a local SOCKS5 cascade bridge
   *   (browser -> hop1 -> hop2 -> target), probes the *exit* geo through
   *   the bridge, and reports the conservative policy the launcher applies
   *   when a chain cannot relay UDP (QUIC off, WebRTC tcp_only).
   *
   * Set `keepBridge: true` to keep the loopback bridge alive so you can
   * launch a profile through `bridgeUrl`; remember `bridge.close()`.
   */
  async checkChain(
    hop1Url: string,
    hop2Url?: string,
    opts: { keepBridge?: boolean } = {},
  ): Promise<ChainCheckResult> {
    if (hop2Url == null) {
      const r = await this.checkProxy(hop1Url);
      return {
        hops: [{
          url: hop1Url, udpMs: r.udpMs, geo: r.geo,
          wouldEnableQuic: r.wouldEnableQuic, wouldSetWebrtc: r.wouldSetWebrtc,
        }],
        exitGeo: r.geo,
        bridgeUrl: null,
        bridge: null,
        udpMs: r.udpMs,
        wouldEnableQuic: r.wouldEnableQuic,
        wouldSetWebrtc: r.wouldSetWebrtc,
      };
    }
    const hop1 = parseProxy(hop1Url);
    const hop2 = parseProxy(hop2Url);
    if (hop1.scheme !== "socks5" || hop2.scheme !== "socks5") {
      throw new Error("checkChain cascade requires SOCKS5 hops");
    }
    // Probe hop1's UDP first — it does not depend on the bridge, and a bridge
    // is only owned once it is actually listening.
    const hop1Udp = await probeUdp(hop1);
    const bridge = await startChainBridge(hop1, hop2);
    let exitGeo: GeoInfo;
    try {
      exitGeo = await geoCheckVia({ scheme: "socks5", host: "127.0.0.1", port: bridge.port });
    } catch (err) {
      bridge.close();
      throw err;
    }
    const hops: ChainHopCheck[] = [
      {
        url: hop1Url,
        udpMs: hop1Udp,
        geo: null, // relay hop — the exit geo comes from hop2
        wouldEnableQuic: hop1Udp !== null,
        wouldSetWebrtc: hop1Udp !== null ? "auto" : "tcp_only",
      },
      {
        url: hop2Url,
        udpMs: null, // bridges are CONNECT-only: no UDP relay
        geo: exitGeo,
        wouldEnableQuic: false,
        wouldSetWebrtc: "tcp_only",
      },
    ];
    if (opts.keepBridge) {
      return {
        hops, exitGeo,
        bridgeUrl: bridge.loopbackUrl, bridge,
        udpMs: null, wouldEnableQuic: false, wouldSetWebrtc: "tcp_only",
      };
    }
    bridge.close();
    return {
      hops, exitGeo,
      bridgeUrl: null, bridge: null,
      udpMs: null, wouldEnableQuic: false, wouldSetWebrtc: "tcp_only",
    };
  }

  /**
   * Launch several profiles at once, staggering batch slots to avoid a CPU
   * spike — mirrors the desktop batch-start endpoint (concurrency profiles
   * per slot, staggerMs between slots).
   *
   * `profiles` is a list of Profile / config objects (see launch()); the
   * remaining options (proxy, cdp, extraArgs, ...) are shared by every
   * launch. One bad profile doesn't abort the rest: failures land in
   * `LaunchManyResult.failures` as [profile, error] pairs.
   */
  async launchMany(
    profiles: Iterable<Profile | Record<string, unknown>>,
    opts: ShardXLaunchOptions & { concurrency?: number; staggerMs?: number } = {},
  ): Promise<LaunchManyResult> {
    const { concurrency = 2, staggerMs = 800, randomize = false, ...launchOpts } = opts;
    if (concurrency < 1) throw new Error("concurrency must be >= 1");
    if (staggerMs < 0) throw new Error("staggerMs must be >= 0");
    const list = Array.from(profiles);
    if (list.length === 0) return { sessions: [], failures: [] };

    const results: Array<BrowserSession | null> = new Array(list.length).fill(null);
    const failures: Array<[unknown, Error]> = [];
    let next = 0;

    const worker = async (): Promise<void> => {
      while (true) {
        const i = next++;
        if (i >= list.length) return;
        const slot = Math.floor(i / concurrency);
        if (slot > 0) await new Promise((r) => setTimeout(r, slot * staggerMs));
        try {
          results[i] = await this.launch(list[i], { ...launchOpts, randomize });
        } catch (err) {
          failures.push([list[i], err instanceof Error ? err : new Error(String(err))]);
        }
      }
    };

    await Promise.all(
      Array.from({ length: Math.min(concurrency, list.length) }, () => worker()),
    );
    return {
      sessions: results.filter((s): s is BrowserSession => s !== null),
      failures,
    };
  }

  /**
   * Stop many sessions in parallel. Returns [stopped, errors].
   *
   * `BrowserSession.stop()` is idempotent (already-stopped sessions are
   * skipped), so passing a `LaunchManyResult.sessions` back in is safe.
   */
  async stopMany(
    sessions: Iterable<BrowserSession>,
    opts: { concurrency?: number; timeoutMs?: number } = {},
  ): Promise<[number, Array<[BrowserSession, Error]>]> {
    const { concurrency = 4, timeoutMs = 5000 } = opts;
    const list = Array.from(sessions);
    if (list.length === 0) return [0, []];
    const errors: Array<[BrowserSession, Error]> = [];
    let stopped = 0;
    let next = 0;

    const worker = async (): Promise<void> => {
      while (true) {
        const i = next++;
        if (i >= list.length) return;
        try {
          await list[i].stop(timeoutMs);
          stopped++;
        } catch (err) {
          errors.push([list[i], err instanceof Error ? err : new Error(String(err))]);
        }
      }
    };

    await Promise.all(
      Array.from({ length: Math.min(Math.max(1, concurrency), list.length) }, () => worker()),
    );
    return [stopped, errors];
  }

}

export { Runtime, defaultCacheDir, PUB_BASE, CHROMIUM_VERSION, hostSpec } from "./runtime.js";
export type { ProgressCb, HostSpec, Archive } from "./runtime.js";
export { Profile, FingerprintLibrary, userDataDir, applyEngineVersion } from "./profile.js";
export { Browser, BrowserSession } from "./browser.js";
export type { LaunchOptions, WebRtcMode, ScreenMode } from "./browser.js";
export { parseProxy, probeUdp, proxyToArg } from "./proxy.js";
export type { ParsedProxy } from "./proxy.js";
export {
  randomizeHardware, randomizePlatformVersion,
  MAC_HW_CONFIGS, X86_CORES,
  MACOS_PLATFORM_VERSIONS, WINDOWS_PLATFORM_VERSIONS, LINUX_PLATFORM_VERSIONS,
} from "./randomize.js";
export {
  hostLogicalCores, hostRamGb, hostRamBucketGb, hostScreenSize,
} from "./host.js";
export type { Size } from "./host.js";
export { applyScreenStrategy, defaultScreenModeFor } from "./screen.js";
export type { ScreenStrategy } from "./screen.js";
export { geoCheckVia } from "./geo.js";
export type { GeoInfo, GeoProvider } from "./geo.js";
export { hasAutoFields, resolveAutoFields } from "./autoResolve.js";
export { SocksError, startChainBridge } from "./chain.js";
export {
  LauncherClient, LauncherApiError,
} from "./launcher.js";
export type {
  LauncherClientOptions, CdpEndpoint, RunningProfile, ProfileSummary,
  OpenOptions, OpenResult, BatchStartOptions, BatchStartItem,
  BatchStartFailure, BatchStartResult, CloseResult, BatchStopResult, DeleteResult,
} from "./launcher.js";
export type { ChainBridge } from "./chain.js";
