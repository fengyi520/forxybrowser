"""ShardX Python SDK — launch isolated anti-detect browser profiles from Python.

Quickstart:

    from shardx import ShardX

    sdk = ShardX()
    # Engine + Widevine + fingerprint library auto-download from CDN on
    # first call — no separate install step.

    # Launch a specific profile
    sess = sdk.launch("win-rtx4060", proxy="socks5://user:pass@host:port", cdp=True)
    print(sess.cdp_url)

    # Or pick a random profile (optionally filtered by platform)
    sess = sdk.launch(platform="Windows", randomize=True)

    sess.stop()

The SDK mirrors every pre-launch step the desktop launcher does:

  • host-aware hardware randomisation (cores bracketed against the
    real CPU, deviceMemory capped at the real RAM bucket)
  • screen strategy (cap to host on macOS, replace with host on Win/Linux)
  • resolve `"auto"` sentinels for timezone / navigator.language /
    geolocation through a live geo lookup over the bound proxy
  • SOCKS5 UDP_ASSOCIATE probe → QUIC + WebRTC policy
"""
from __future__ import annotations

import json
import random
import shutil
import threading
import time
import uuid
from concurrent.futures import ThreadPoolExecutor
from dataclasses import dataclass
from typing import Optional, Union

from contextlib import asynccontextmanager

from patchright.async_api import Browser as PatchrightBrowser, async_playwright

from .auto_resolve import has_auto_fields, resolve_auto_fields
from .browser import Browser, BrowserSession
from .geo import GeoInfo, geo_check_via
from .host import (
    host_logical_cores,
    host_ram_bucket_gb,
    host_ram_gb,
    host_screen_size,
)
from .profile import FingerprintLibrary, Profile
from .proxy import ParsedProxy, parse_proxy, probe_udp
from .chain import ChainBridge, SocksError, start_chain_bridge
from .randomize import randomize_hardware, randomize_platform_version
from .runtime import RUNTIME_DIR, Runtime, apply_engine_version
from .screen import apply_screen_strategy, default_mode_for
from .launcher import (
    LauncherApiError,
    LauncherClient,
    CdpEndpoint,
    RunningProfile,
    ProfileSummary,
    OpenResult,
    BatchStartItem,
    BatchStartFailure,
    BatchStartResult,
    CloseResult,
    BatchStopItem,
    BatchStopResult,
    DeleteResult,
)


@dataclass
class LaunchManyResult:
    """Outcome of ShardX.launch_many: successfully launched sessions and
    per-profile failures. sessions keeps input order; ailures pairs the
    offending profile (or config) with the exception that aborted it."""

    sessions: list["BrowserSession"]
    failures: list[tuple[object, Exception]]


class ShardX:
    """Top-level facade: bundles the runtime + fingerprint library + launcher."""

    def __init__(
        self,
        cache_dir: Optional[str] = None,
        profiles_dir: Optional[str] = None,
    ) -> None:
        """
        Args:
            cache_dir: where the engine, Widevine, and bundled fingerprint
                library live (defaults to the per-OS app-data dir).
            profiles_dir: per-profile user-data-dir root (cookies, IndexedDB,
                cache). Defaults to `./shardx-profiles/` relative to the
                running script — easy for users to find. Per-launch override
                also available via `launch(..., user_data_dir=...)`.
        """
        self.runtime = Runtime(cache_dir=cache_dir, profiles_dir=profiles_dir)
        self.library = FingerprintLibrary(self.runtime)
        self._browser = Browser(self.runtime)

    def list_profiles(self, *, platform: Optional[str] = None) -> list[str]:
        """Return bundled fingerprint ids, optionally filtered by platform.
        Auto-installs the fingerprint library on first call."""
        self.runtime.install()
        if platform:
            return list(self.library.filter(platform=platform))
        return self.library.ids()

    def random_profile(self, *, platform: Optional[str] = None) -> Profile:
        """Pick a random profile from the library (optionally platform-filtered).
        Auto-installs the fingerprint library on first call."""
        ids = self.list_profiles(platform=platform)
        if not ids:
            raise RuntimeError(
                f"No bundled profiles found{' for platform=' + platform if platform else ''}."
            )
        return self.library.load(random.choice(ids))

    # ---- persistent profiles ----
    #
    # A *saved profile* is a frozen, uniquely-id'd copy of a library template
    # (or a random one) enriched with randomized hardware/platform_version —
    # the same thing the desktop launcher does on "create profile". It lives in
    # its own folder `<profiles_root>/<id>/` together with its browser state, so
    # you can reopen the exact same profile later or delete it.

    def create_profile(
        self, template: Optional[str] = None, *, platform: Optional[str] = None
    ) -> Profile:
        """Create a new persistent profile from a library template (or a random
        one when `template` is None), enriched with randomized hardware +
        platform_version under a fresh unique id, and frozen to disk. Launch it
        with `launch(profile, randomize=False)`."""
        self.runtime.install()
        if template is None:
            config = dict(self.random_profile(platform=platform).config)
        else:
            config = dict(self.library.load(template).config)
        pid = uuid.uuid4().hex
        # Seed hardware by the new id so the pick is stable across reopens.
        randomize_hardware(config, profile_id=pid)
        randomize_platform_version(config)
        profile = Profile(config, id=pid)
        self.save_profile(profile)
        return profile

    def save_profile(self, profile: Profile) -> None:
        """Persist a profile's current config to its on-disk folder. Call after
        mutating a reopened profile (e.g. `set_noise`) to keep changes."""
        path = self._profile_json_path(profile.id)
        path.parent.mkdir(parents=True, exist_ok=True)
        path.write_text(json.dumps(profile.config, indent=2))

    def open_profile(self, id: str) -> Profile:
        """Reopen a previously created profile by id (same fingerprint + state)."""
        path = self._profile_json_path(id)
        if not path.exists():
            raise FileNotFoundError(f"saved profile {id!r} not found")
        return Profile(json.loads(path.read_text()), id=id)

    def list_saved_profiles(self) -> list[str]:
        """Ids of every saved profile, sorted."""
        root = self.runtime.profiles_root
        if not root.exists():
            return []
        return sorted(p.name for p in root.iterdir() if (p / "profile.json").exists())

    def delete_profile(self, id: str) -> None:
        """Delete a saved profile and all its state (cookies, cache, …)."""
        d = self.runtime.profiles_root / id
        if d.exists():
            shutil.rmtree(d, ignore_errors=True)

    def _profile_json_path(self, id: str):
        return self.runtime.profiles_root / id / "profile.json"

    def launch(
        self,
        profile: Union[Profile, dict],
        *,
        randomize: bool = False,
        **kwargs,
    ) -> BrowserSession:
        """Launch a profile.

        Args:
            profile: a `Profile` (or a raw config dict). Get one from
                `create_profile()` (recommended — a persistent profile),
                `Profile.from_file()`, or build your own. Library templates
                aren't launched directly: call `create_profile(...)` first so
                each run has a stable identity and the bundled fingerprint
                library stays untouched.
            randomize: when True, freshly randomise `hardware_concurrency`,
                `device_memory` and `platform_version` before launch. Leave it
                off for a saved profile or its frozen fingerprint will drift.
            proxy, cdp, headless, webrtc, webrtc_public_ip, quic, screen_mode,
            extra_args, env, probe_timeout: passed to `Browser.launch` — see
            its docstring.
        """
        if isinstance(profile, dict):
            profile = Profile(profile)
        elif not isinstance(profile, Profile):
            raise TypeError(
                "launch() takes a Profile (or config dict). To launch a library "
                "template or a random one, call create_profile(...) first, then "
                "launch the returned profile."
            )
        self.runtime.install()
        if randomize:
            randomize_hardware(profile.config, profile_id=profile.id)
            randomize_platform_version(profile.config)
        return self._browser.launch(profile, **kwargs)

    @asynccontextmanager
    async def session(self, profile, **kwargs):
        """Async context manager: launches a profile AND attaches
        patchright, yielding a `patchright.async_api.Browser` ready to
        drive (no manual `connect_over_cdp` plumbing).

        `profile` is a `Profile` from `create_profile()` (recommended),
        `Profile.from_file()`, or your own config dict.

        Example:

            profile = sdk.create_profile("win-rtx4060")
            async with sdk.session(profile, proxy="socks5://...") as browser:
                ctx = browser.contexts[0]
                page = await ctx.new_page()
                await page.goto("https://example.com")

        The underlying `BrowserSession` is attached as `browser._shardx`
        if you need `cdp_url`, `geo`, `proxy_udp_ms`, etc.
        """
        kwargs.setdefault("cdp", True)
        bsess = self.launch(profile, **kwargs)
        if not bsess.cdp_url:
            bsess.stop()
            raise RuntimeError("CDP endpoint unavailable — engine failed to expose remote-debugging port")

        async with async_playwright() as pw:
            browser: PatchrightBrowser = await pw.chromium.connect_over_cdp(bsess.cdp_url)
            browser._shardx = bsess  # type: ignore[attr-defined]
            try:
                yield browser
            finally:
                try:
                    await browser.close()
                except Exception:
                    pass
                bsess.stop()

    def check_proxy(self, proxy_url: str) -> dict:
        """Validate a proxy URL before binding it to a profile.

        Returns a dict with the same fields the launcher uses to decide
        QUIC / WebRTC policy:

            {
              "udp_ms":              float | None,
              "geo":                 GeoInfo,
              "would_enable_quic":   bool,
              "would_set_webrtc":    "auto" | "tcp_only",
            }
        """
        parsed = parse_proxy(proxy_url)
        udp_ms = probe_udp(parsed) if parsed.is_socks5 else None
        geo = geo_check_via(parsed)
        udp_ok = udp_ms is not None
        return {
            "udp_ms": udp_ms,
            "geo": geo,
            "would_enable_quic": udp_ok,
            "would_set_webrtc": "auto" if udp_ok else "tcp_only",
        }

    def check_chain(
        self,
        hop1_url: str,
        hop2_url: Optional[str] = None,
        *,
        keep_bridge: bool = False,
    ) -> dict:
        """Validate a 1- or 2-hop chained proxy — the SDK counterpart of the
        desktop launcher's chain.rs loopback cascade.

        * hop1_url only        — single hop, identical semantics to
                                   check_proxy.
        * hop1_url + hop2_url — starts a local SOCKS5 cascade bridge
          (browser -> hop1 -> hop2 -> target), probes the *exit* geo through
          the bridge, and reports the conservative policy the launcher applies
          when a chain cannot relay UDP (QUIC off, WebRTC 	cp_only).

        Returns:
          {
            "hops": [ {url, udp_ms, geo, would_enable_quic, would_set_webrtc}, ... ],
            "exit_geo": GeoInfo,          # geo of the last hop (the exit)
            "bridge_url": str | None,     # loopback cascade URL when 2 hops
            "bridge": ChainBridge | None, # running bridge when keep_bridge=True
            "udp_ms": float | None,       # None for a cascade (no UDP relay)
            "would_enable_quic": bool,
            "would_set_webrtc": "auto" | "tcp_only",
          }
        """
        if hop2_url is None:
            r = self.check_proxy(hop1_url)
            return {
                "hops": [{"url": hop1_url, **r}],
                "exit_geo": r["geo"],
                "bridge_url": None,
                "bridge": None,
                "udp_ms": r["udp_ms"],
                "would_enable_quic": r["would_enable_quic"],
                "would_set_webrtc": r["would_set_webrtc"],
            }
        hop1 = parse_proxy(hop1_url)
        hop2 = parse_proxy(hop2_url)
        if not (hop1.is_socks5 and hop2.is_socks5):
            raise ValueError("check_chain cascade requires SOCKS5 hops")
        bridge = start_chain_bridge(hop1, hop2)
        try:
            via = ParsedProxy("socks5", "127.0.0.1", bridge.port, None, None)
            exit_geo = geo_check_via(via)
        except BaseException:
            bridge.close()
            raise
        hop1_udp = probe_udp(hop1)
        # Cascade bridges are CONNECT-only, so the exit hop never relays UDP:
        # the policy is deliberately conservative (launcher's chain fallback).
        hops = [
            {
                "url": hop1_url,
                "udp_ms": hop1_udp,
                "geo": None,
                "would_enable_quic": hop1_udp is not None,
                "would_set_webrtc": "auto" if hop1_udp is not None else "tcp_only",
            },
            {
                "url": hop2_url,
                "udp_ms": None,
                "geo": exit_geo,
                "would_enable_quic": False,
                "would_set_webrtc": "tcp_only",
            },
        ]
        if keep_bridge:
            return {
                "hops": hops,
                "exit_geo": exit_geo,
                "bridge_url": bridge.loopback_url,
                "bridge": bridge,
                "udp_ms": None,
                "would_enable_quic": False,
                "would_set_webrtc": "tcp_only",
            }
        bridge.close()
        return {
            "hops": hops,
            "exit_geo": exit_geo,
            "bridge_url": None,
            "bridge": None,
            "udp_ms": None,
            "would_enable_quic": False,
            "would_set_webrtc": "tcp_only",
        }

    def launch_many(
        self,
        profiles,
        *,
        concurrency: int = 2,
        stagger_ms: int = 800,
        randomize: bool = False,
        **launch_kwargs,
    ) -> LaunchManyResult:
        """Launch several profiles at once, staggering batch slots to avoid a
        CPU spike — mirrors the desktop batch-start endpoint (concurrency
        profiles per slot, stagger_ms between slots).

        profiles is a list of Profile / config dicts (see launch);
        remaining kwargs (proxy, cdp, extra_args, …) are shared by every
        launch. One bad profile doesn't abort the rest: failures land in
        LaunchManyResult.failures as (profile, exception).
        """
        if concurrency < 1:
            raise ValueError("concurrency must be >= 1")
        if stagger_ms < 0:
            raise ValueError("stagger_ms must be >= 0")
        profiles = list(profiles)
        if not profiles:
            return LaunchManyResult(sessions=[], failures=[])
        results: list[Optional[BrowserSession]] = [None] * len(profiles)
        failures: list[tuple[object, Exception]] = []
        lock = threading.Lock()

        def _one(i: int, prof: object) -> None:
            batch = i // concurrency
            if batch:
                time.sleep(batch * stagger_ms / 1000.0)
            try:
                results[i] = self.launch(prof, randomize=randomize, **launch_kwargs)
            except Exception as e:  # per-profile failure, keep the batch going
                with lock:
                    failures.append((prof, e))

        with ThreadPoolExecutor(max_workers=concurrency) as pool:
            for i, prof in enumerate(profiles):
                pool.submit(_one, i, prof)
        return LaunchManyResult(
            sessions=[s for s in results if s is not None],
            failures=failures,
        )

    def stop_many(
        self,
        sessions,
        *,
        concurrency: int = 4,
        timeout: float = 5.0,
    ) -> tuple[int, list[tuple[BrowserSession, Exception]]]:
        """Stop many sessions in parallel. Returns (stopped, errors).

        BrowserSession.stop() is idempotent (already-stopped sessions are
        skipped), so passing a LaunchManyResult.sessions back in is safe.
        """
        sessions = list(sessions)
        errors: list[tuple[BrowserSession, Exception]] = []
        lock = threading.Lock()

        def _one(s: BrowserSession) -> None:
            try:
                s.stop(timeout=timeout)
            except Exception as e:
                with lock:
                    errors.append((s, e))

        with ThreadPoolExecutor(max_workers=concurrency) as pool:
            for s in sessions:
                pool.submit(_one, s)
        return len(sessions) - len(errors), errors


__all__ = [
    "ShardX",
    "Runtime", "RUNTIME_DIR", "apply_engine_version",
    "Profile", "FingerprintLibrary",
    "Browser", "BrowserSession",
    "randomize_hardware", "randomize_platform_version",
    "ParsedProxy", "parse_proxy", "probe_udp",
    "host_logical_cores", "host_ram_gb", "host_ram_bucket_gb", "host_screen_size",
    "apply_screen_strategy", "default_mode_for",
    "GeoInfo", "geo_check_via",
    "ChainBridge", "start_chain_bridge", "SocksError", "LaunchManyResult",
    "has_auto_fields", "resolve_auto_fields",
    "LauncherClient", "LauncherApiError",
    "CdpEndpoint", "RunningProfile", "ProfileSummary", "OpenResult",
    "BatchStartItem", "BatchStartFailure", "BatchStartResult",
    "CloseResult", "BatchStopItem", "BatchStopResult", "DeleteResult",
]
__version__ = "2.1.0"
