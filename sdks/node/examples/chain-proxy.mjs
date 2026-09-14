// Chained proxy + batch launch — the SDK counterparts of the desktop
// launcher's chain.rs cascade forwarder and its batch-start endpoint.
//
//   1. checkChain() — validate a 1-hop or 2-hop chain; prints the exit geo
//      and the QUIC / WebRTC policy the launcher would apply.
//   2. Launch a profile through a live 2-hop bridge — the engine only ever
//      sees 127.0.0.1:<bridge_port>.
//   3. launchMany() / stopMany() — staggered batch launch + parallel stop.
//
// Replace PROXY_HOP1 / PROXY_HOP2 with real SOCKS5 proxies. Run:
//     node examples/chain-proxy.mjs
import { ShardX } from "@proxyshard/shardx";

const PROXY_HOP1 = "socks5://user:pass@host1:1080";
const PROXY_HOP2 = "socks5://user:pass@host2:1080";

const sdk = new ShardX();

// 1. Validate the chain. For a 2-hop chain the SDK starts a local loopback
//    cascade (browser -> hop1 -> hop2 -> target), probes the exit geo through
//    it, and reports the conservative policy: the bridge cannot relay UDP, so
//    QUIC is disabled and WebRTC is forced to tcp_only (the same fallback the
//    launcher uses).
const chain = await sdk.checkChain(PROXY_HOP1, PROXY_HOP2);
const geo = chain.exitGeo;
console.log(`exit: ${geo.ip} ${geo.countryCode} ${geo.city} (${geo.isp})`);
console.log(`policy: quic=${chain.wouldEnableQuic} webrtc=${chain.wouldSetWebrtc}`);

// 2. Keep the bridge alive and launch a profile through it.
const kept = await sdk.checkChain(PROXY_HOP1, PROXY_HOP2, { keepBridge: true });
const profile = await sdk.createProfile(); // or createProfile("win-rtx4060")
const sess = await sdk.launch(profile, { proxy: kept.bridgeUrl, cdp: true });
console.log("launched through", kept.bridgeUrl);
await sess.stop();
kept.bridge.close(); // loopback-only; close when done

// 3. Batch launch with a stagger (2 profiles at a time, 800 ms between
//    slots — mirrors the desktop batch-start endpoint). One bad profile
//    lands in res.failures instead of aborting the batch.
const profiles = [];
for (let i = 0; i < 4; i++) profiles.push(await sdk.createProfile());
const res = await sdk.launchMany(profiles, {
  concurrency: 2,
  staggerMs: 800,
  proxy: PROXY_HOP1,
});
console.log(`batch: ${res.sessions.length} started, ${res.failures.length} failed`);
const [stopped, errors] = await sdk.stopMany(res.sessions);
console.log(`stopped ${stopped}, stop errors ${errors.length}`);