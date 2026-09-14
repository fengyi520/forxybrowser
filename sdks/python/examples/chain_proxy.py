"""Chained proxy + batch launch — the SDK counterparts of the desktop
launcher's `chain.rs` cascade forwarder and its batch-start endpoint.

  1. check_chain() — validate a 1-hop or 2-hop chain; returns the exit geo
     and the QUIC / WebRTC policy the launcher would apply.
  2. Launch a profile through a live 2-hop bridge — the engine only ever
     sees `127.0.0.1:<bridge_port>`.
  3. launch_many() / stop_many() — staggered batch launch + parallel stop.

Replace PROXY_HOP1 / PROXY_HOP2 with real SOCKS5 proxies. Run:

    python examples/chain_proxy.py
"""
from shardx import ShardX

PROXY_HOP1 = "socks5://user:pass@host1:1080"
PROXY_HOP2 = "socks5://user:pass@host2:1080"


def main():
    sdk = ShardX()

    # 1. Validate the chain. For a 2-hop chain the SDK starts a local
    #    loopback cascade (browser -> hop1 -> hop2 -> target), probes the
    #    exit geo through it, and reports the conservative policy: the
    #    bridge cannot relay UDP, so QUIC is disabled and WebRTC is forced
    #    to tcp_only (the same fallback the launcher uses).
    chain = sdk.check_chain(PROXY_HOP1, PROXY_HOP2)
    geo = chain["exit_geo"]
    print(f"exit: {geo.ip} {geo.country_code} {geo.city} ({geo.isp})")
    print(f"policy: quic={chain['would_enable_quic']} "
          f"webrtc={chain['would_set_webrtc']}")

    # 2. Keep the bridge alive and launch a profile through it.
    chain = sdk.check_chain(PROXY_HOP1, PROXY_HOP2, keep_bridge=True)
    profile = sdk.create_profile()          # or sdk.create_profile("win-rtx4060")
    sess = sdk.launch(profile, proxy=chain["bridge_url"], cdp=True)
    print("launched through", chain["bridge_url"])
    sess.stop()
    chain["bridge"].close()                 # loopback-only; close when done

    # 3. Batch launch with a stagger (2 profiles at a time, 800 ms between
    #    slots — mirrors the desktop batch-start endpoint). One bad profile
    #    lands in res.failures instead of aborting the batch.
    profiles = [sdk.create_profile() for _ in range(4)]
    res = sdk.launch_many(profiles, concurrency=2, stagger_ms=800,
                          proxy=PROXY_HOP1)
    print(f"batch: {len(res.sessions)} started, {len(res.failures)} failed")
    stopped, errors = sdk.stop_many(res.sessions)
    print(f"stopped {stopped}, stop errors {len(errors)}")


if __name__ == "__main__":
    main()
