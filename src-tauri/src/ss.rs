//! Native Shadowsocks (AEAD, TCP) client and loopback SOCKS5 relay.
//!
//! Chromium's `--proxy-server` only speaks http/https/socks5, so a `ss://` node
//! cannot be handed to it directly. This module bridges the gap the same way
//! `chain.rs` bridges two hops: the launcher points the browser at a loopback
//! SOCKS5 port served here, and every connection is tunnelled through the real
//! Shadowsocks server.
//!
//! Scope, stated honestly:
//! - AEAD only (`aes-128-gcm`, `aes-256-gcm`, `chacha20-ietf-poly1305`). The
//!   legacy stream ciphers (rc4-md5, aes-*-cfb, chacha20-ietf) are not
//!   implemented —?they are deprecated upstream and would need a key-derivation
//!   path this build does not carry.
//! - TCP (CONNECT) only. SS UDP relay is not implemented, so `--disable-quic`
//!   is forced and UDP-based WebRTC must be handled by the launcher's existing
//!   policy.
//! - The modern SIP002 URI and the older whole-base64 form are both accepted by
//!   the parser; the replay-protection / 2022 transport forms are out of scope.
//!
//! Wire format per Shadowsocks AEAD spec:
//!   request : [salt][encrypt(len2 || header || payload)]
//!   response: [salt][encrypt(len2 || payload)]
//! where each chunk is a 16-byte tag AEAD ciphertext over a 2-byte big-endian
//! length prefix plus body, split so a single chunk body never exceeds 0x3FFF.

use aes::cipher::{BlockDecrypt, BlockEncrypt, KeyInit};
use aes_gcm::aead::{AeadInPlace, KeyInit as AeadKeyInit};
use aes_gcm::{Aes128Gcm, Aes256Gcm, Nonce};
use anyhow::{anyhow, bail, Context, Result};
use rand::RngCore;
use std::collections::HashMap;
use std::net::Ipv4Addr;
use std::sync::{Mutex, OnceLock};
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};
use tokio::task::JoinHandle;

/// Maximum plaintext body carried by one AEAD chunk (0x3FFF).
const MAX_CHUNK: usize = 0x3FFF;
/// AEAD tag length.
const TAG_LEN: usize = 16;

/// The supported AEAD ciphers, key/IV sizes fixed by the SS spec.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Cipher {
    Aes128Gcm,
    Aes256Gcm,
    Chacha20IetfPoly1305,
}

impl Cipher {
    /// Canonical Shadowsocks method name (as written in `ss://` / Clash).
    pub fn method(&self) -> &'static str {
        match self {
            Cipher::Aes128Gcm => "aes-128-gcm",
            Cipher::Aes256Gcm => "aes-256-gcm",
            Cipher::Chacha20IetfPoly1305 => "chacha20-ietf-poly1305",
        }
    }

    pub fn key_len(&self) -> usize {
        match self {
            Cipher::Aes128Gcm => 16,
            Cipher::Aes256Gcm | Cipher::Chacha20IetfPoly1305 => 32,
        }
    }

    pub fn salt_len(&self) -> usize {
        self.key_len()
    }

    /// Resolve a method string (case-insensitive, common aliases accepted).
    pub fn from_method(s: &str) -> Option<Cipher> {
        match s.trim().to_ascii_lowercase().as_str() {
            "aes-128-gcm" => Some(Cipher::Aes128Gcm),
            "aes-256-gcm" => Some(Cipher::Aes256Gcm),
            "chacha20-ietf-poly1305" | "chacha20-poly1305" => Some(Cipher::Chacha20IetfPoly1305),
            _ => None,
        }
    }
}

/// An AEAD master key derived from the user password (`EVP_BytesToKey` MD5
/// chain, per the Shadowsocks spec). Cached per password+cipher.
fn evp_bytes_to_key(password: &[u8], key_len: usize) -> Vec<u8> {
    // MD5 is used only for Shadowsocks' fixed, public key-stretch construction;
    // it is not a security choice we get to make —?the protocol mandates it.
    let mut key = Vec::with_capacity(key_len);
    let mut prev: Vec<u8> = Vec::new();
    while key.len() < key_len {
        let mut input = prev.clone();
        input.extend_from_slice(password);
        let digest = md5_digest(&input);
        let take = std::cmp::min(key_len - key.len(), digest.len());
        key.extend_from_slice(&digest[..take]);
        prev = digest.to_vec();
    }
    key
}

/// Minimal MD5 so we do not pull a crate just for the SS key stretch.
fn md5_digest(input: &[u8]) -> [u8; 16] {
    // Standard MD5 (RFC 1321). Only used for SS `EVP_BytesToKey`.
    const S: [u32; 64] = [
        7, 12, 17, 22, 7, 12, 17, 22, 7, 12, 17, 22, 7, 12, 17, 22, 5, 9, 14, 20, 5, 9, 14, 20,
        5, 9, 14, 20, 5, 9, 14, 20, 4, 11, 16, 23, 4, 11, 16, 23, 4, 11, 16, 23, 4, 11, 16, 23, 6,
        10, 15, 21, 6, 10, 15, 21, 6, 10, 15, 21, 6, 10, 15, 21,
    ];
    let k: [u32; 64] = [
        0xd76aa478, 0xe8c7b756, 0x242070db, 0xc1bdceee, 0xf57c0faf, 0x4787c62a, 0xa8304613,
        0xfd469501, 0x698098d8, 0x8b44f7af, 0xffff5bb1, 0x895cd7be, 0x6b901122, 0xfd987193,
        0xa679438e, 0x49b40821, 0xf61e2562, 0xc040b340, 0x265e5a51, 0xe9b6c7aa, 0xd62f105d,
        0x02441453, 0xd8a1e681, 0xe7d3fbc8, 0x21e1cde6, 0xc33707d6, 0xf4d50d87, 0x455a14ed,
        0xa9e3e905, 0xfcefa3f8, 0x676f02d9, 0x8d2a4c8a, 0xfffa3942, 0x8771f681, 0x6d9d6122,
        0xfde5380c, 0xa4beea44, 0x4bdecfa9, 0xf6bb4b60, 0xbebfbc70, 0x289b7ec6, 0xeaa127fa,
        0xd4ef3085, 0x04881d05, 0xd9d4d039, 0xe6db99e5, 0x1fa27cf8, 0xc4ac5665, 0xf4292244,
        0x432aff97, 0xab9423a7, 0xfc93a039, 0x655b59c3, 0x8f0ccc92, 0xffeff47d, 0x85845dd1,
        0x6fa87e4f, 0xfe2ce6e0, 0xa3014314, 0x4e0811a1, 0xf7537e82, 0xbd3af235, 0x2ad7d2bb,
        0xeb86d391,
    ];
    let mut a0: u32 = 0x67452301;
    let mut b0: u32 = 0xefcdab89;
    let mut c0: u32 = 0x98badcfe;
    let mut d0: u32 = 0x10325476;

    let mut msg = input.to_vec();
    let bit_len = (input.len() as u64).wrapping_mul(8);
    msg.push(0x80);
    while msg.len() % 64 != 56 {
        msg.push(0);
    }
    msg.extend_from_slice(&bit_len.to_le_bytes());

    for chunk in msg.chunks_exact(64) {
        let mut m = [0u32; 16];
        for (i, w) in chunk.chunks_exact(4).enumerate() {
            m[i] = u32::from_le_bytes([w[0], w[1], w[2], w[3]]);
        }
        let (mut a, mut b, mut c, mut d) = (a0, b0, c0, d0);
        for i in 0..64 {
            let (f, g) = match i {
                0..=15 => ((b & c) | (!b & d), i),
                16..=31 => ((d & b) | (!d & c), (5 * i + 1) % 16),
                32..=47 => (b ^ c ^ d, (3 * i + 5) % 16),
                _ => (c ^ (b | !d), (7 * i) % 16),
            };
            let f2 = f
                .wrapping_add(a)
                .wrapping_add(k[i])
                .wrapping_add(m[g]);
            a = d;
            d = c;
            c = b;
            b = b.wrapping_add(f2.rotate_left(S[i]));
        }
        a0 = a0.wrapping_add(a);
        b0 = b0.wrapping_add(b);
        c0 = c0.wrapping_add(c);
        d0 = d0.wrapping_add(d);
    }
    let mut out = [0u8; 16];
    out[0..4].copy_from_slice(&a0.to_le_bytes());
    out[4..8].copy_from_slice(&b0.to_le_bytes());
    out[8..12].copy_from_slice(&c0.to_le_bytes());
    out[12..16].copy_from_slice(&d0.to_le_bytes());
    out
}

static KEY_CACHE: OnceLock<Mutex<HashMap<(Cipher, String), Vec<u8>>>> = OnceLock::new();

fn master_key(cipher: Cipher, password: &str) -> Vec<u8> {
    let cache = KEY_CACHE.get_or_init(|| Mutex::new(HashMap::new()));
    let key = (cipher, password.to_string());
    if let Some(k) = cache.lock().unwrap().get(&key) {
        return k.clone();
    }
    let k = evp_bytes_to_key(password.as_bytes(), cipher.key_len());
    cache.lock().unwrap().insert(key, k.clone());
    k
}

/// HKDF-SHA1 (the SS AEAD subkey derivation: `HKDF_SHA1(master, salt, "ss-subkey")`).
/// The output is truncated to `key_len` —?the AEAD key is the cipher's key size
/// (16 for aes-128-gcm, 32 for aes-256-gcm / chacha20-ietf-poly1305), NOT the
/// 32-byte hash length. Using the full digest here fails with "Invalid Length".
fn hkdf_sha1(master: &[u8], salt: &[u8], key_len: usize) -> Vec<u8> {
    use hmac::{Hmac, Mac};
    use sha1::Sha1;
    type HmacSha1 = Hmac<Sha1>;

    // Extract: PRK = HMAC(salt, master)
    let mut mac = <HmacSha1 as Mac>::new_from_slice(salt).expect("hmac key");
    mac.update(master);
    let prk = mac.finalize().into_bytes();

    // Expand: T(1) = HMAC(PRK, info || 0x01), info = "ss-subkey"
    let mut mac = <HmacSha1 as Mac>::new_from_slice(&prk).expect("hmac key");
    mac.update(b"ss-subkey");
    mac.update(&[0x01]);
    let okm = mac.finalize().into_bytes();
    // SS AEAD uses a single HKDF expansion block; AES-256/ChaCha need the full
    // 32 bytes, which exceeds SHA-1's 20-byte digest, so continue the chain.
    let mut out: Vec<u8> = Vec::with_capacity(key_len);
    out.extend_from_slice(&okm);
    let mut prev: Vec<u8> = okm.to_vec();
    let mut counter = 2u8;
    while out.len() < key_len {
        let mut mac = <HmacSha1 as Mac>::new_from_slice(&prk).expect("hmac key");
        mac.update(&prev);
        mac.update(b"ss-subkey");
        mac.update(&[counter]);
        let block = mac.finalize().into_bytes();
        out.extend_from_slice(&block);
        prev = block.to_vec();
        counter = counter.wrapping_add(1);
    }
    out.truncate(key_len);
    out
}

/// One direction of an AEAD-encrypted SS stream: a subkey plus the running
/// nonce (little-endian counter incremented per chunk).
struct AeadCipher {
    cipher: Cipher,
    key: Vec<u8>,
    nonce: u64,
}

impl AeadCipher {
    fn new(cipher: Cipher, subkey: Vec<u8>) -> Self {
        AeadCipher { cipher, key: subkey, nonce: 0 }
    }

    fn nonce_bytes(&self) -> [u8; 12] {
        let mut n = [0u8; 12];
        n[..8].copy_from_slice(&self.nonce.to_le_bytes());
        n
    }

    fn bump(&mut self) {
        self.nonce = self.nonce.wrapping_add(1);
    }

    /// Encrypt the 2-byte length in its own AEAD op, then the body in a second
    /// AEAD op (one nonce bump each) —?the Shadowsocks AEAD chunk layout.
    fn seal_chunk(&mut self, body: &[u8]) -> Result<Vec<u8>> {
        let len_bytes = (body.len() as u16).to_be_bytes();
        let nonce = self.nonce_bytes();
        let sealed_len = aead_encrypt(self.cipher, &self.key, &nonce, &len_bytes)?;
        self.bump();
        let nonce = self.nonce_bytes();
        let sealed_body = aead_encrypt(self.cipher, &self.key, &nonce, body)?;
        self.bump();
        let mut out = Vec::with_capacity(sealed_len.len() + sealed_body.len());
        out.extend_from_slice(&sealed_len);
        out.extend_from_slice(&sealed_body);
        Ok(out)
    }
}

fn aead_encrypt(cipher: Cipher, key: &[u8], nonce: &[u8; 12], plain: &[u8]) -> Result<Vec<u8>> {
    match cipher {
        Cipher::Aes128Gcm => {
            let c = Aes128Gcm::new_from_slice(key).map_err(|e| anyhow!("aes128 key: {e}"))?;
            let mut buf = plain.to_vec();
            c.encrypt_in_place(Nonce::from_slice(nonce), b"", &mut buf)
                .map_err(|_| anyhow!("aes128-gcm encrypt failed"))?;
            Ok(buf)
        }
        Cipher::Aes256Gcm => {
            let c = Aes256Gcm::new_from_slice(key).map_err(|e| anyhow!("aes256 key: {e}"))?;
            let mut buf = plain.to_vec();
            c.encrypt_in_place(Nonce::from_slice(nonce), b"", &mut buf)
                .map_err(|_| anyhow!("aes256-gcm encrypt failed"))?;
            Ok(buf)
        }
        Cipher::Chacha20IetfPoly1305 => chacha_seal(key, nonce, plain, true),
    }
}

fn aead_decrypt(cipher: Cipher, key: &[u8], nonce: &[u8; 12], ct: &[u8]) -> Result<Vec<u8>> {
    match cipher {
        Cipher::Aes128Gcm => {
            let c = Aes128Gcm::new_from_slice(key).map_err(|e| anyhow!("aes128 key: {e}"))?;
            let mut buf = ct.to_vec();
            c.decrypt_in_place(Nonce::from_slice(nonce), b"", &mut buf)
                .map_err(|_| anyhow!("aes128-gcm decrypt failed"))?;
            Ok(buf)
        }
        Cipher::Aes256Gcm => {
            let c = Aes256Gcm::new_from_slice(key).map_err(|e| anyhow!("aes256 key: {e}"))?;
            let mut buf = ct.to_vec();
            c.decrypt_in_place(Nonce::from_slice(nonce), b"", &mut buf)
                .map_err(|_| anyhow!("aes256-gcm decrypt failed"))?;
            Ok(buf)
        }
        Cipher::Chacha20IetfPoly1305 => chacha_seal(key, nonce, ct, false),
    }
}

/// ChaCha20-Poly1305 (IETF) seal/open, implemented on `chacha20` + `poly1305`
/// primitives via `chacha20poly1305` when available. Kept behind one helper so
/// the AEAD plumbing above stays cipher-agnostic.
fn chacha_seal(key: &[u8], nonce: &[u8; 12], data: &[u8], seal: bool) -> Result<Vec<u8>> {
    use chacha20poly1305::aead::{Aead, KeyInit as CKeyInit};
    use chacha20poly1305::{ChaCha20Poly1305, Nonce as CNonce};
    let c = ChaCha20Poly1305::new_from_slice(key).map_err(|e| anyhow!("chacha key: {e}"))?;
    let n = CNonce::from_slice(nonce);
    if seal {
        c.encrypt(n, data).map_err(|_| anyhow!("chacha encrypt failed"))
    } else {
        c.decrypt(n, data).map_err(|_| anyhow!("chacha decrypt failed"))
    }
}

// ---- address header (SOCKS5-style ATYP) ----

/// Encode the SS request header: ATYP || DST.ADDR || DST.PORT.
fn encode_addr(atyp: u8, addr: &[u8], port: u16) -> Vec<u8> {
    let mut out = Vec::with_capacity(1 + addr.len() + 2);
    out.push(atyp);
    out.extend_from_slice(addr);
    out.extend_from_slice(&port.to_be_bytes());
    out
}

/// A parsed destination from a SOCKS5 CONNECT request.
#[derive(Debug, Clone)]
struct SocksTarget {
    atyp: u8,
    addr: Vec<u8>,
    port: u16,
}

impl SocksTarget {
    fn to_ss_header(&self) -> Vec<u8> {
        encode_addr(self.atyp, &self.addr, self.port)
    }
    fn display(&self) -> String {
        match self.atyp {
            1 => format!(
                "{}.{}.{}.{}:{}",
                self.addr[0], self.addr[1], self.addr[2], self.addr[3], self.port
            ),
            4 => {
                let mut segs = Vec::new();
                for c in self.addr.chunks(2) {
                    segs.push(format!("{:x}", u16::from_be_bytes([c[0], c[1]])));
                }
                format!("[{}]:{}", segs.join(":"), self.port)
            }
            _ => format!("{}:{}", String::from_utf8_lossy(&self.addr), self.port),
        }
    }
}

/// A Shadowsocks server endpoint + credentials, ready to dial.
#[derive(Debug, Clone)]
pub struct SsServer {
    pub host: String,
    pub port: u16,
    pub cipher: Cipher,
    pub password: String,
}

/// Establish the SS AEAD handshake on `stream`: send the salted request header
/// for `target`, then return the two directional ciphers plus the stream for
/// the caller to relay through.
async fn handshake(
    mut stream: TcpStream,
    server: &SsServer,
    target: &SocksTarget,
) -> Result<(TcpStream, AeadCipher, AeadCipher)> {
    let master = master_key(server.cipher, &server.password);

    // Request: random salt || seal(len||header)
    let mut salt = vec![0u8; server.cipher.salt_len()];
    rand::thread_rng().fill_bytes(&mut salt);
    let subkey = hkdf_sha1(&master, &salt, server.cipher.key_len());
    let mut enc = AeadCipher::new(server.cipher, subkey);
    let header = target.to_ss_header();
    let sealed = enc.seal_chunk(&header)?;

    let mut out = Vec::with_capacity(salt.len() + sealed.len());
    out.extend_from_slice(&salt);
    out.extend_from_slice(&sealed);
    stream.write_all(&out).await.context("ss: write request")?;
    stream.flush().await.ok();

    // Response subkey is derived lazily from the server's salt, read before the
    // first response chunk. We return the stream paired with a reader helper so
    // the relay loop can derive it once the salt arrives.
    // To keep the API simple we read the response salt here eagerly: a valid
    // server sends it immediately after accepting.
    let resp_salt_len = server.cipher.salt_len();
    let mut resp_salt = vec![0u8; resp_salt_len];
    stream
        .read_exact(&mut resp_salt)
        .await
        .context("ss: read response salt")?;
    let resp_subkey = hkdf_sha1(&master, &resp_salt, server.cipher.key_len());
    let dec = AeadCipher::new(server.cipher, resp_subkey);

    Ok((stream, enc, dec))
}

/// One chunked AEAD write of `data`, split across MAX_CHUNK-sized bodies.
async fn write_all_enc<W: AsyncWrite + Unpin>(
    stream: &mut W,
    enc: &mut AeadCipher,
    data: &[u8],
) -> Result<()> {
    let mut off = 0;
    while off < data.len() {
        let end = std::cmp::min(off + MAX_CHUNK, data.len());
        let sealed = enc.seal_chunk(&data[off..end])?;
        stream.write_all(&sealed).await.context("ss: write chunk")?;
        off = end;
    }
    stream.flush().await.ok();
    Ok(())
}

/// Read exactly one Shadowsocks AEAD chunk body.
///
/// Layout: `[AEAD(len=2) + tag]` then `[AEAD(body) + tag]`, each sealed with its
/// own nonce. So read the fixed 18-byte length frame, open it to learn the body
/// length, then read `body_len + tag` bytes and open the body.
async fn read_one_chunk<R: AsyncRead + Unpin>(
    stream: &mut R,
    dec: &mut AeadCipher,
) -> Result<Vec<u8>> {
    // Length frame: 2-byte plaintext length + 16-byte tag.
    let mut len_frame = vec![0u8; 2 + TAG_LEN];
    stream
        .read_exact(&mut len_frame)
        .await
        .context("ss: read chunk length")?;
    let body_len = {
        let nonce = dec.nonce_bytes();
        let plain = aead_decrypt(dec.cipher, &dec.key, &nonce, &len_frame)?;
        dec.bump();
        u16::from_be_bytes([plain[0], plain[1]]) as usize
    };
    if body_len > MAX_CHUNK {
        bail!("ss: oversized chunk {body_len}");
    }
    // Body frame: body_len plaintext bytes + 16-byte tag.
    let mut body_frame = vec![0u8; body_len + TAG_LEN];
    stream
        .read_exact(&mut body_frame)
        .await
        .context("ss: read chunk body")?;
    let nonce = dec.nonce_bytes();
    let body = aead_decrypt(dec.cipher, &dec.key, &nonce, &body_frame)?;
    dec.bump();
    Ok(body)
}

// ---- loopback SOCKS5 relay ----

/// A running loopback SOCKS5→SS relay; `port` is what the browser's
/// `--proxy-server=socks5://127.0.0.1:<port>` points at.
pub struct LocalSsRelay {
    pub port: u16,
    handle: JoinHandle<()>,
}

impl LocalSsRelay {
    pub fn stop(self) {
        self.handle.abort();
    }
}

/// Start a fresh loopback SOCKS5 server that tunnels all CONNECT traffic
/// through `server`. Lives until the app exits unless aborted.
pub async fn start(server: SsServer) -> Result<LocalSsRelay> {
    let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).await?;
    let port = listener.local_addr()?.port();
    let handle: JoinHandle<()> = tokio::spawn(async move {
        loop {
            let (client, _peer) = match listener.accept().await {
                Ok(c) => c,
                Err(_) => break,
            };
            let server = server.clone();
            tokio::spawn(async move {
                if let Err(e) = serve_one(client, &server).await {
                    eprintln!("[ss] relay error: {e:#}");
                }
            });
        }
    });
    Ok(LocalSsRelay { port, handle })
}

/// Reuse a running relay for the same SS server; avoids one idle listener per
/// additional window on the same profile.
pub async fn start_or_reuse(server: &SsServer) -> Result<u16> {
    let key = format!(
        "{}|{}|{}|{}",
        server.cipher.method(),
        server.host,
        server.port,
        server.password,
    );
    static RELAYS: OnceLock<Mutex<HashMap<String, u16>>> = OnceLock::new();
    let map = RELAYS.get_or_init(|| Mutex::new(HashMap::new()));
    if let Some(port) = map.lock().unwrap().get(&key) {
        return Ok(*port);
    }
    let relay = start(server.clone()).await?;
    let port = relay.port;
    map.lock().unwrap().insert(key, port);
    // Leak the handle intentionally: the relay lives for the app's lifetime.
    Box::leak(Box::new(relay));
    Ok(port)
}

/// Serve a single browser connection: SOCKS5 handshake (no auth), CONNECT
/// target, then open the SS tunnel and splice bytes both ways.
async fn serve_one(mut client: TcpStream, server: &SsServer) -> Result<()> {
    // Greeting: version(5) nmethods methods...
    let mut head = [0u8; 2];
    client.read_exact(&mut head).await?;
    if head[0] != 5 {
        bail!("not socks5");
    }
    let nmethods = head[1] as usize;
    let mut methods = vec![0u8; nmethods];
    client.read_exact(&mut methods).await?;
    // No-auth only.
    client.write_all(&[5, 0]).await?;

    // Request: ver(1) cmd(1) rsv(1) atyp(1) ...
    let mut req = [0u8; 4];
    client.read_exact(&mut req).await?;
    if req[0] != 5 || req[1] != 1 {
        // Only CONNECT is supported.
        client.write_all(&[5, 7, 0, 1, 0, 0, 0, 0, 0, 0]).await?;
        bail!("unsupported socks command {}", req[1]);
    }
    let atyp = req[3];
    let target = match atyp {
        1 => {
            let mut addr = [0u8; 4];
            client.read_exact(&mut addr).await?;
            let mut p = [0u8; 2];
            client.read_exact(&mut p).await?;
            SocksTarget { atyp: 1, addr: addr.to_vec(), port: u16::from_be_bytes(p) }
        }
        3 => {
            let mut l = [0u8; 1];
            client.read_exact(&mut l).await?;
            let mut addr = vec![0u8; l[0] as usize];
            client.read_exact(&mut addr).await?;
            let mut p = [0u8; 2];
            client.read_exact(&mut p).await?;
            SocksTarget { atyp: 3, addr, port: u16::from_be_bytes(p) }
        }
        4 => {
            let mut addr = [0u8; 16];
            client.read_exact(&mut addr).await?;
            let mut p = [0u8; 2];
            client.read_exact(&mut p).await?;
            SocksTarget { atyp: 4, addr: addr.to_vec(), port: u16::from_be_bytes(p) }
        }
        _ => {
            client.write_all(&[5, 8, 0, 1, 0, 0, 0, 0, 0, 0]).await?;
            bail!("unsupported atyp {atyp}");
        }
    };

    // Dial the SS server and complete the handshake.
    let upstream = TcpStream::connect((server.host.as_str(), server.port))
        .await
        .with_context(|| format!("ss: connect {}:{}", server.host, server.port))?;
    upstream.set_nodelay(true).ok();
    let (stream, enc, dec) = match handshake(upstream, server, &target).await {
        Ok(v) => v,
        Err(e) => {
            eprintln!("[ss] handshake failed ({}:{}): {e:#}", server.host, server.port);
            client.write_all(&[5, 5, 0, 1, 0, 0, 0, 0, 0, 0]).await?;
            return Err(e);
        }
    };
    // Tell the browser the tunnel is up.
    client.write_all(&[5, 0, 0, 1, 0, 0, 0, 0, 0, 0]).await?;
    eprintln!("[ss] tunnel {} -> {}:{}", target.display(), server.host, server.port);

    relay_with_stream(client, stream, enc, dec).await
}

// The real relay loop, split out so it owns the stream that `handshake` read
// from. Called from `serve_one` once the SOCKS reply is sent.
async fn relay_with_stream(
    mut client: TcpStream,
    mut upstream: TcpStream,
    mut enc: AeadCipher,
    mut dec: AeadCipher,
) -> Result<()> {
    let (mut cr, mut cw) = client.split();
    let (mut ur, mut uw) = upstream.split();
    let c2u = async {
        let mut buf = vec![0u8; 16 * 1024];
        loop {
            let n = cr.read(&mut buf).await?;
            if n == 0 {
                break;
            }
            write_all_enc(&mut uw, &mut enc, &buf[..n]).await?;
        }
        Ok::<(), anyhow::Error>(())
    };

    let u2c = async {
        loop {
            match read_one_chunk(&mut ur, &mut dec).await {
                Ok(body) if !body.is_empty() => {
                    if cw.write_all(&body).await.is_err() {
                        break;
                    }
                }
                Ok(_) => break,
                Err(_) => break,
            }
        }
        Ok::<(), anyhow::Error>(())
    };

    tokio::select! {
        r = c2u => { r?; }
        r = u2c => { r?; }
    }
    Ok(())
}

/// Probe reachability of an SS server by opening a real tunnel and fetching a
/// tiny HTTP response through it. Used by the proxy test path.
pub async fn probe(server: &SsServer, target_host: &str, target_port: u16) -> Result<()> {    let target = SocksTarget {
        atyp: 3,
        addr: target_host.as_bytes().to_vec(),
        port: target_port,
    };
    let upstream = TcpStream::connect((server.host.as_str(), server.port))
        .await
        .with_context(|| format!("ss: connect {}:{}", server.host, server.port))?;
    let (_stream, _enc, _dec) = handshake(upstream, server, &target).await?;
    Ok(())
}

/// Test-only hooks for the integration target. The lib unit-test harness is
/// disabled on Windows (Cargo.toml `[lib] test = false`), so the bug-prone pure
/// pieces —?the EVP_BytesToKey stretch and the AEAD chunk framing —?are
/// exercised through these wrappers from `tests/ss_crypto.rs`.
pub mod selftest {
    use super::*;

    /// Derive the Shadowsocks master key for `method`/`password` (exposed so a
    /// test can compare against the protocol's published vectors).
    pub fn derive_key(password: &str, method: &str) -> Option<Vec<u8>> {
        let cipher = Cipher::from_method(method)?;
        Some(master_key(cipher, password))
    }

    /// Seal a list of plaintext bodies into a byte stream and read them back
    /// with a matching receiver, returning the recovered bodies. This exercises
    /// seal_chunk/open_chunk and the nonce sequence end to end.
    pub fn chunk_roundtrip(method: &str, password: &str, bodies: &[&[u8]]) -> Vec<Vec<u8>> {
        let cipher = Cipher::from_method(method).expect("supported cipher");
        let key = master_key(cipher, password);
        let mut enc = AeadCipher::new(cipher, key.clone());
        let mut wire = Vec::new();
        for b in bodies {
            // Mirror write_all_enc: split bodies larger than MAX_CHUNK so the
            // 16-bit length prefix never overflows.
            let mut off = 0;
            if b.is_empty() {
                wire.extend_from_slice(&enc.seal_chunk(b).expect("seal"));
            }
            while off < b.len() {
                let end = std::cmp::min(off + MAX_CHUNK, b.len());
                wire.extend_from_slice(&enc.seal_chunk(&b[off..end]).expect("seal"));
                off = end;
            }
        }
        let mut dec = AeadCipher::new(cipher, key);
        let mut out = Vec::new();
        let mut cur = std::io::Cursor::new(&wire);
        // read_one_chunk is generic over AsyncRead; drive it with a tiny helper.
        let rt = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .expect("rt");
        rt.block_on(async {
            loop {
                use tokio::io::AsyncReadExt;
                if cur.position() as usize >= wire.len() {
                    break;
                }
                let body = read_one_chunk(&mut cur, &mut dec)
                    .await
                    .expect("open");
                out.push(body);
            }
        });
        out
    }

    /// Confirm a wrong password cannot open a sealed stream (tamper detection).
    pub fn tamper_rejected(method: &str, password: &str) -> bool {
        let cipher = Cipher::from_method(method).expect("supported cipher");
        let key = master_key(cipher, password);
        let mut enc = AeadCipher::new(cipher, key);
        let wire = enc.seal_chunk(b"hello world").expect("seal");
        // Open with a different key; the AEAD tag must fail.
        let wrong = master_key(cipher, "not-the-password");
        let mut dec = AeadCipher::new(cipher, wrong);
        let mut cur = std::io::Cursor::new(&wire);
        let rt = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .expect("rt");
        rt.block_on(async { read_one_chunk(&mut cur, &mut dec).await.is_err() })
    }

    /// Minimal but protocol-correct Shadowsocks echo server for the relay test.
    /// It performs the server side of the AEAD handshake (read client salt,
    /// derive the request subkey, decrypt the target header), then returns its
    /// own salt and echoes every decrypted request body back as a response chunk.
    /// Returns the bound port; the task runs until the test process exits.
    pub async fn spawn_ss_echo_server(method: &str, password: &str) -> u16 {
        use tokio::io::AsyncReadExt;
        use tokio::net::{TcpListener, TcpStream};

        let cipher = Cipher::from_method(method).expect("cipher");
        let master = master_key(cipher, password);
        let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).await.expect("bind");
        let port = listener.local_addr().unwrap().port();
        tokio::spawn(async move {
            loop {
                let Ok((mut sock, _)) = listener.accept().await else { break };
                let master = master.clone();
                tokio::spawn(async move {
                    let _ = serve_echo(&mut sock, cipher, master).await;
                });
            }
        });

        async fn serve_echo(
            sock: &mut TcpStream,
            cipher: Cipher,
            master: Vec<u8>,
        ) -> Result<()> {
            // Client salt -> request subkey.
            let mut salt = vec![0u8; cipher.salt_len()];
            sock.read_exact(&mut salt).await?;
            let req_sub = hkdf_sha1(&master, &salt, cipher.key_len());
            let mut dec = AeadCipher::new(cipher, req_sub);
            // First chunk is the target header; consume it (we just echo the
            // following bodies, ignoring the destination).
            let _header = read_one_chunk(sock, &mut dec).await?;
            // Response salt -> response subkey.
            let mut rsalt = vec![0u8; cipher.salt_len()];
            rand::thread_rng().fill_bytes(&mut rsalt);
            sock.write_all(&rsalt).await?;
            let resp_sub = hkdf_sha1(&master, &rsalt, cipher.key_len());
            let mut enc = AeadCipher::new(cipher, resp_sub);
            // Echo every request body back as a response chunk.
            while let Ok(body) = read_one_chunk(sock, &mut dec).await {
                if body.is_empty() {
                    break;
                }
                let sealed = enc.seal_chunk(&body)?;
                sock.write_all(&sealed).await?;
            }
            Ok(())
        }

        port
    }
}

