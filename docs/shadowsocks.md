# Native Shadowsocks (SS) support

This build supports **Shadowsocks AEAD over TCP** as a first-class proxy kind
(`ProxyKind::Ss`), alongside socks5 / http / https.

## Why a relay, not a direct `--proxy-server`

Chromium's `--proxy-server` flag only speaks `http`, `https`, and `socks5`. It
cannot talk Shadowsocks (an encrypted, AEAD-framed protocol). So an `ss://` node
is bridged through a **loopback SOCKS5 relay**:

```
browser ──socks5::127.0.0.1:<port>──▶ ss relay (src/ss.rs) ──SS/AEAD──▶ ss server ──▶ target
```

The launcher starts the relay (`ss::start_or_reuse`), then points the browser at
`--proxy-server=socks5://127.0.0.1:<port>` exactly like a chain hop. The browser
never sees the encrypted protocol.

## Scope

| Feature | Supported |
|---|---|
| Ciphers | `aes-128-gcm`, `aes-256-gcm`, `chacha20-ietf-poly1305` |
| Transport | TCP (CONNECT) only — no SS UDP relay |
| `ss://` SIP002 links | yes (`ss://base64(method:pass)@host:port#name`) |
| `ss://` legacy links | yes (`ss://base64(method:pass@host:port)#name`) |
| Clash `type: ss` | yes (`cipher` field read) |
| Legacy stream ciphers (rc4-md5, aes-*-cfb, chacha20-ietf) | no — reported as unsupported, not imported |

QUIC is disabled for SS launches (`--disable-quic`) because there is no UDP
relay yet.

## Wire details (per the Shadowsocks AEAD spec)

- Master key: `EVP_BytesToKey(MD5, password)` → `key_len` bytes (`ss.rs::evp_bytes_to_key`).
- Subkey: `HKDF-SHA1(master, salt, "ss-subkey")` truncated/extended to `key_len`
  (`ss.rs::hkdf_sha1`). **Note:** AES-256-GCM and ChaCha20 need 32 bytes > the
  20-byte SHA-1 digest, so the HKDF expand chain iterates.
- Chunk: `[AEAD(len,2) + tag]` then `[AEAD(body) + tag]`, one nonce bump per
  AEAD op. Body ≤ 0x3FFF.
- Request stream: `salt || chunks(ATYP||ADDR||PORT, ...)`.
- Response stream: `salt || chunks(...)`.

## Where it lives

- `src/ss.rs` — cipher enum, key derivation, AEAD chunk framing, SOCKS5 relay,
  handshake probe. `selftest` submodule exposes pure helpers for the tests.
- `src/proxy.rs` — `ProxyKind::Ss`, `cipher` field on `ProxyEntry`,
  `ss_server_from_entry`, `probe`/`geo_check_via` route SS through the relay.
- `src/proxy_sub.rs` — `parse_ss_link` + Clash `type: ss` → `Ss` entries.
- `src/launch.rs` — SS relay startup and `--proxy-server` substitution.
- `src/api.rs` — `add_proxy` accepts `kind: "ss"` + `cipher`.

## Tests

- `tests/ss_crypto.rs` — key derivation vector, cipher sizes, chunk round-trip
  (all ciphers, incl. >MAX_CHUNK split), tamper rejection, `ss://`/Clash parsing.
- `tests/ss_relay.rs` — end-to-end: SOCKS5 client → relay → in-process SS server
  → echo, for all three ciphers.
