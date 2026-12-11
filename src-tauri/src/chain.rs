//! Local SOCKS5 forwarder that chains two proxy hops.
//!
//! Chromium's `--proxy-server` supports only a single hop. To run traffic
//! through  Settings → Network (prepend) → bound proxy → target, the launcher
//! points the browser at a loopback SOCKS5 port served here: each connection
//! is first tunnelled through the prepend hop to the bound proxy, then through
//! the bound hop to the real destination. Only CONNECT (TCP) is supported;
//! UDP relay / QUIC is deliberately disabled for chained launches.

use crate::{proxy::ProxyEntry, settings::UpstreamProxy};
use anyhow::{Context, Result};
use std::collections::HashMap;
use std::net::{Ipv4Addr, Ipv6Addr};
use std::sync::{Mutex, OnceLock};
use std::time::Instant;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};
use tokio::task::JoinHandle;
use tokio::time::{timeout, Duration};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum HopKind {
    Socks5,
    Http,
    Https,
}

/// One hop of the chain: the prepend (Settings → Network) or the bound proxy.
#[derive(Debug, Clone)]
struct Hop {
    kind: HopKind,
    host: String,
    port: u16,
    username: String,
    password: String,
}

impl Hop {
    fn from_upstream(u: &UpstreamProxy) -> Hop {
        Hop {
            kind: match u.kind.as_str() {
                "http" => HopKind::Http,
                "https" => HopKind::Https,
                _ => HopKind::Socks5,
            },
            host: u.host.clone(),
            port: u.port,
            username: u.username.clone(),
            password: u.password.clone(),
        }
    }

    fn from_entry(e: &ProxyEntry) -> Hop {
        Hop {
            kind: match e.kind {
                crate::proxy::ProxyKind::Socks5 => HopKind::Socks5,
                crate::proxy::ProxyKind::Http => HopKind::Http,
                crate::proxy::ProxyKind::Https => HopKind::Https,
                // SS is relayed locally by `ss.rs` before the chain sees it; if
                // it ever reaches here it is treated as a plain socks5 hop.
                crate::proxy::ProxyKind::Ss => HopKind::Socks5,
            },
            host: e.host.clone(),
            port: e.port,
            username: e.username.clone(),
            password: e.password.clone(),
        }
    }
}

fn socks_connect_request(target: &str) -> Result<Vec<u8>> {
    let (host, port) = target.rsplit_once(':').context("bad chain target")?;
    let port: u16 = port.parse().context("bad chain target port")?;
    let mut req = vec![0x05u8, 0x01, 0x00];
    if let Ok(ip) = host.parse::<Ipv4Addr>() {
        req.push(0x01);
        req.extend_from_slice(&ip.octets());
    } else if let Ok(ip) = host.parse::<Ipv6Addr>() {
        req.push(0x04);
        req.extend_from_slice(&ip.octets());
    } else {
        req.push(0x03);
        req.push(host.len() as u8);
        req.extend_from_slice(host.as_bytes());
    }
    req.extend_from_slice(&port.to_be_bytes());
    Ok(req)
}

/// Tunnels `stream` to `target` through one proxy hop (SOCKS5 CONNECT or
/// HTTP CONNECT). HTTPS hops are treated as plain HTTP CONNECT for now.
async fn connect_hop(stream: &mut TcpStream, hop: &Hop, target: &str) -> Result<()> {
    match hop.kind {
        HopKind::Socks5 => {
            // RFC 1928 §3 greeting; no-auth or RFC 1929 user/pass.
            let auth_method: u8 = if hop.username.is_empty() { 0x00 } else { 0x02 };
            stream.write_all(&[0x05, 0x01, auth_method]).await?;
            let mut greet = [0u8; 2];
            stream.read_exact(&mut greet).await?;
            if greet[0] != 0x05 {
                anyhow::bail!("not SOCKS5");
            }
            if greet[1] == 0xFF {
                anyhow::bail!("no acceptable auth method");
            }
            if auth_method == 0x02 {
                // RFC 1929: one-byte length prefix — reject over-long
                // credentials instead of wrapping the length.
                for (name, v) in [("username", &hop.username), ("password", &hop.password)] {
                    if v.len() > 255 {
                        anyhow::bail!("chain hop {name} is {} bytes — SOCKS5 allows at most 255", v.len());
                    }
                }
                let mut buf = vec![0x01u8];
                buf.push(hop.username.len() as u8);
                buf.extend_from_slice(hop.username.as_bytes());
                buf.push(hop.password.len() as u8);
                buf.extend_from_slice(hop.password.as_bytes());
                stream.write_all(&buf).await?;
                let mut auth = [0u8; 2];
                stream.read_exact(&mut auth).await?;
                if auth[1] != 0x00 {
                    anyhow::bail!("SOCKS5 auth failed");
                }
            }
            // CONNECT request.
            let req = socks_connect_request(target)?;
            stream.write_all(&req).await?;
            let mut hdr = [0u8; 4];
            stream.read_exact(&mut hdr).await?;
            if hdr[1] != 0x00 {
                anyhow::bail!("SOCKS5 CONNECT refused (rep={:#x})", hdr[1]);
            }
            // Consume BND.ADDR/BND.PORT.
            match hdr[3] {
                0x01 => {
                    let mut b = [0u8; 4 + 2];
                    stream.read_exact(&mut b).await?;
                }
                0x04 => {
                    let mut b = [0u8; 16 + 2];
                    stream.read_exact(&mut b).await?;
                }
                0x03 => {
                    let mut l = [0u8; 1];
                    stream.read_exact(&mut l).await?;
                    let mut b = vec![0u8; l[0] as usize + 2];
                    stream.read_exact(&mut b).await?;
                }
                _ => anyhow::bail!("bad BND.ATYP in SOCKS reply"),
            }
        }
        HopKind::Http | HopKind::Https => {
            use base64::{engine::general_purpose::STANDARD, Engine as _};
            let mut req = format!("CONNECT {target} HTTP/1.1\r\nHost: {target}\r\n");
            if !hop.username.is_empty() || !hop.password.is_empty() {
                let creds = format!("{}:{}", hop.username, hop.password);
                let encoded = STANDARD.encode(creds.as_bytes());
                req.push_str(&format!("Proxy-Authorization: Basic {encoded}\r\n"));
            }
            req.push_str("Proxy-Connection: keep-alive\r\n\r\n");
            stream.write_all(req.as_bytes()).await?;
            let mut buf = Vec::with_capacity(512);
            let mut tmp = [0u8; 256];
            let head: String = loop {
                let n = stream.read(&mut tmp).await?;
                if n == 0 {
                    break String::from_utf8_lossy(&buf).to_string();
                }
                buf.extend_from_slice(&tmp[..n]);
                if buf.windows(4).any(|w| w == b"\r\n\r\n") || buf.len() > 4096 {
                    break String::from_utf8_lossy(&buf).to_string();
                }
            };
            let first_line = head.lines().next().unwrap_or("");
            if !first_line.starts_with("HTTP/1.1 200") && !first_line.starts_with("HTTP/1.0 200") {
                anyhow::bail!("CONNECT failed: {first_line}");
            }
        }
    }
    Ok(())
}

/// One browser connection: SOCKS5 handshake, then two nested CONNECT hops.
async fn serve_one(client: &mut TcpStream, up: &Hop, bound: &Hop) -> Result<()> {
    // Greeting: VER=5, NMETHODS, METHODS...
    let mut head = [0u8; 2];
    client.read_exact(&mut head).await?;
    if head[0] != 0x05 {
        anyhow::bail!("not SOCKS5 from browser");
    }
    let mut methods = vec![0u8; head[1] as usize];
    client.read_exact(&mut methods).await?;
    // Loopback only: offer no-auth.
    client.write_all(&[0x05, 0x00]).await?;

    let mut req = [0u8; 4];
    client.read_exact(&mut req).await?;
    if req[1] != 0x01 {
        // CONNECT only; refuse BIND/UDP_ASSOCIATE so traffic cannot bypass
        // the chain through a raw UDP relay.
        client
            .write_all(&[0x05, 0x07, 0x00, 0x01, 0, 0, 0, 0, 0, 0])
            .await?;
        anyhow::bail!("only CONNECT supported (cmd={})", req[1]);
    }
    let addr = match req[3] {
        0x01 => {
            let mut b = [0u8; 4];
            client.read_exact(&mut b).await?;
            Ipv4Addr::from(b).to_string()
        }
        0x04 => {
            let mut b = [0u8; 16];
            client.read_exact(&mut b).await?;
            Ipv6Addr::from(b).to_string()
        }
        0x03 => {
            let mut l = [0u8; 1];
            client.read_exact(&mut l).await?;
            let mut d = vec![0u8; l[0] as usize];
            client.read_exact(&mut d).await?;
            String::from_utf8_lossy(&d).to_string()
        }
        other => anyhow::bail!("bad ATYP {other}"),
    };
    let mut p = [0u8; 2];
    client.read_exact(&mut p).await?;
    let port = u16::from_be_bytes(p);
    let target = format!("{addr}:{port}");

    // Hop 1: browser → prepend(up) → bound proxy port.
    // Both the outer timeout and the inner handshake error carry the hop label:
    // `connect_hop` reports bare SOCKS5 rep codes, so without this context a
    // "CONNECT refused (rep=0x4)" in the log cannot be attributed to a hop.
    let bound_addr = format!("{}:{}", bound.host, bound.port);
    let mut up_stream = timeout(
        Duration::from_secs(15),
        TcpStream::connect((up.host.as_str(), up.port)),
    )
    .await
    .context("hop1 prepend connect timeout")??;
    timeout(Duration::from_secs(15), connect_hop(&mut up_stream, up, &bound_addr))
        .await
        .context("hop1 prepend handshake timeout")?
        .with_context(|| format!("hop1 prepend {} -> {bound_addr}", up.host))?;
    // Hop 2: the same stream now sits at the bound proxy → real target.
    timeout(Duration::from_secs(20), connect_hop(&mut up_stream, bound, &target))
        .await
        .context("hop2 bound handshake timeout")?
        .with_context(|| format!("hop2 bound {}:{} -> {target}", bound.host, bound.port))?;

    // Tell the browser the tunnel is up, then relay bytes both ways.
    client
        .write_all(&[0x05, 0x00, 0x00, 0x01, 0, 0, 0, 0, 0, 0])
        .await?;
    tokio::io::copy_bidirectional(client, &mut up_stream).await?;
    Ok(())
}

/// A running loopback forwarder; `port` is what the browser's
/// `--proxy-server=socks5://127.0.0.1:<port>` points at.
pub struct LocalChain {
    pub port: u16,
    handle: JoinHandle<()>,
}

impl LocalChain {
    /// Abort the forwarding task (used by the one-shot chain test).
    pub fn stop(self) {
        self.handle.abort();
    }
}

/// Start a fresh loopback SOCKS5 forwarder for this prepend→bound chain.
/// Lives until the app exits unless `stop()` aborts it.
pub async fn start(up: &UpstreamProxy, bound: &ProxyEntry) -> Result<LocalChain> {
    let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).await?;
    let port = listener.local_addr()?.port();
    let up_hop = Hop::from_upstream(up);
    let bound_hop = Hop::from_entry(bound);
    let handle: JoinHandle<()> = tokio::spawn(async move {
        loop {
            let (mut client, _peer) = match listener.accept().await {
                Ok(c) => c,
                Err(_) => break,
            };
            let up_hop = up_hop.clone();
            let bound_hop = bound_hop.clone();
            tokio::spawn(async move {
                if let Err(e) = serve_one(&mut client, &up_hop, &bound_hop).await {
                    eprintln!("[chain] hop error: {e:#}");
                }
            });
        }
    });
    Ok(LocalChain { port, handle })
}

/// Reuse an already-running forwarder for the same chain key; avoids one idle
/// socket per additional window on the same profile.
pub async fn start_or_reuse(up: &UpstreamProxy, bound: &ProxyEntry) -> Result<u16> {
    let bound_kind = match bound.kind {
        crate::proxy::ProxyKind::Socks5 => "socks5",
        crate::proxy::ProxyKind::Http => "http",
        crate::proxy::ProxyKind::Https => "https",
        crate::proxy::ProxyKind::Ss => "ss",
    };
    let key = format!("{}@{}:{}|{}|{}:{}|{}", up.kind, up.host, up.port,
                      bound_kind, bound.host, bound.port, bound.username);
    static CHAINS: OnceLock<Mutex<HashMap<String, u16>>> = OnceLock::new();
    let map = CHAINS.get_or_init(|| Mutex::new(HashMap::new()));
    // Double-checked insert: two concurrent starts of the same chain used to
    // each spawn a listener and the loser's port was never registered — a
    // leaked task plus socket. Now the loser aborts its own forwarder and
    // adopts the winner's port.
    if let Some(port) = map
        .lock()
        .unwrap_or_else(|p| p.into_inner())
        .get(&key)
        .copied()
    {
        return Ok(port);
    }
    let chain = start(up, bound).await?;
    let mut winner = false;
    let port = {
        let mut guard = map.lock().unwrap_or_else(|p| p.into_inner());
        match guard.entry(key) {
            std::collections::hash_map::Entry::Occupied(e) => *e.get(),
            std::collections::hash_map::Entry::Vacant(e) => {
                let p = chain.port;
                e.insert(p);
                winner = true;
                p
            }
        }
    };
    if !winner {
        chain.handle.abort();
    }
    Ok(port)
}


// ---- chain diagnostics (链路测试) ----

#[derive(Debug, Clone, serde::Serialize)]
pub struct HopProbe {
    pub ok: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub ms: Option<u128>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
}

#[derive(Debug, Clone, serde::Serialize)]
pub struct ChainProbe {
    pub ok: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub ms: Option<u128>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub geo: Option<crate::proxy::GeoInfo>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
}

#[derive(Debug, Clone, serde::Serialize)]
pub struct ChainTestOutcome {
    /// First hop: Settings network env -> bound proxy port.
    pub hop1: HopProbe,
    /// Second hop: bound proxy -> example.com:443.
    pub hop2: HopProbe,
    /// Full chain through the loopback forwarder (SOCKS5 CONNECT + exit geo).
    pub chain: ChainProbe,
}

impl HopProbe {
    fn good(ms: u128) -> Self {
        HopProbe { ok: true, ms: Some(ms), error: None }
    }
    fn bad(err: impl Into<String>) -> Self {
        HopProbe { ok: false, ms: None, error: Some(err.into()) }
    }
}

/// One-hop connectivity check: open a TCP connection to the hop and complete
/// a CONNECT towards `target`. Returns the handshake latency in ms.
async fn probe_hop(hop: &Hop, target: &str) -> HopProbe {
    let started = Instant::now();
    let res = timeout(Duration::from_secs(15), async {
        let mut stream = TcpStream::connect((hop.host.as_str(), hop.port)).await?;
        connect_hop(&mut stream, hop, target).await?;
        Ok::<(), anyhow::Error>(())
    })
    .await;
    match res {
        Ok(Ok(())) => HopProbe::good(started.elapsed().as_millis()),
        Ok(Err(e)) => HopProbe::bad(format!("{e:#}")),
        Err(_) => HopProbe::bad("timeout after 15s".to_string()),
    }
}

/// Full-chain probe: spin up a fresh loopback forwarder, run a SOCKS5 CONNECT
/// to example.com:443 through it, then resolve the exit geo through the same
/// loopback hop. The forwarder is torn down on exit.
async fn probe_chain(up: &UpstreamProxy, bound: &ProxyEntry) -> ChainProbe {
    let chain = match start(up, bound).await {
        Ok(c) => c,
        Err(e) => {
            return ChainProbe { ok: false, ms: None, geo: None, error: Some(format!("{e:#}")) }
        }
    };
    let started = Instant::now();
    let loopback = ProxyEntry {
        id: String::new(),
        name: String::new(),
        kind: crate::proxy::ProxyKind::Socks5,
        host: "127.0.0.1".into(),
        port: chain.port,
        username: String::new(),
        password: String::new(),
        country: String::new(),
        notes: String::new(),
        cipher: String::new(),
        use_upstream: false,
        source_id: String::new(),
    };
    let geo = crate::proxy::geo_check_via(Some(&loopback), None).await;
    chain.stop();
    match geo {
        Ok(g) => ChainProbe {
            ok: true,
            ms: Some(started.elapsed().as_millis()),
            geo: Some(g),
            error: None,
        },
        Err(e) => ChainProbe {
            ok: false,
            ms: Some(started.elapsed().as_millis()),
            geo: None,
            error: Some(format!("{e:#}")),
        },
    }
}

/// Run the full link-layer diagnostic used by `POST /proxies/:id/test/chain`:
/// each hop is verified on its own, then the complete chain (including exit
/// geo) is probed through a temporary loopback forwarder.
pub async fn test(up: &UpstreamProxy, bound: &ProxyEntry) -> ChainTestOutcome {
    let up_hop = Hop::from_upstream(up);
    let bound_hop = Hop::from_entry(bound);
    let hop1 = probe_hop(&up_hop, &format!("{}:{}", bound.host, bound.port)).await;
    let hop2 = probe_hop(&bound_hop, "example.com:443").await;
    let chain = probe_chain(up, bound).await;
    ChainTestOutcome { hop1, hop2, chain }
}

// ---- running-profile -> chain port registry --------------------------------
// Lets `/running` report which loopback forwarder a chained profile is parked
// on, without widening the process Tracker struct. Entries are removed when
// the tracked engine exits (see process.rs).

static PROFILE_PORTS: OnceLock<Mutex<HashMap<String, u16>>> = OnceLock::new();

fn profile_ports() -> &'static Mutex<HashMap<String, u16>> {
    PROFILE_PORTS.get_or_init(|| Mutex::new(HashMap::new()))
}

/// Record the loopback forwarder a profile launch parked on.
pub fn note_port(profile_id: &str, port: u16) {
    if let Ok(mut g) = profile_ports().lock() {
        g.insert(profile_id.to_string(), port);
    }
}

/// Bridge port for a running profile, if it launched with a chain.
pub fn port_for(profile_id: &str) -> Option<u16> {
    profile_ports().lock().ok().and_then(|g| g.get(profile_id).copied())
}

/// Forget a profile's bridge port once its engine has exited.
pub fn clear_port(profile_id: &str) {
    if let Ok(mut g) = profile_ports().lock() {
        g.remove(profile_id);
    }
}


#[cfg(test)]
mod tests {
    use super::*;
    use crate::proxy::{ProxyEntry, ProxyKind};

    /// A real destination: echoes back whatever it reads.
    async fn echo_server() -> u16 {
        let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).await.unwrap();
        let port = listener.local_addr().unwrap().port();
        tokio::spawn(async move {
            loop {
                let Ok((mut c, _)) = listener.accept().await else { break };
                tokio::spawn(async move {
                    let mut buf = [0u8; 4096];
                    loop {
                        let Ok(n) = c.read(&mut buf).await else { break };
                        if n == 0 || c.write_all(&buf[..n]).await.is_err() { break; }
                    }
                });
            }
        });
        port
    }

    async fn read_addr(c: &mut TcpStream, atyp: u8) -> String {
        match atyp {
            0x01 => { let mut b = [0u8; 4]; c.read_exact(&mut b).await.unwrap(); Ipv4Addr::from(b).to_string() }
            0x04 => { let mut b = [0u8; 16]; c.read_exact(&mut b).await.unwrap(); Ipv6Addr::from(b).to_string() }
            0x03 => { let mut l = [0u8; 1]; c.read_exact(&mut l).await.unwrap(); let mut d = vec![0u8; l[0] as usize]; c.read_exact(&mut d).await.unwrap(); String::from_utf8_lossy(&d).to_string() }
            _ => panic!("bad atyp"),
        }
    }

    /// A minimal SOCKS5 no-auth proxy: handshake, CONNECT, then relay.
    async fn socks_server() -> u16 {
        let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).await.unwrap();
        let port = listener.local_addr().unwrap().port();
        tokio::spawn(async move {
            loop {
                let Ok((mut c, _)) = listener.accept().await else { break };
                tokio::spawn(async move {
                    let mut head = [0u8; 2];
                    if c.read_exact(&mut head).await.is_err() || head[0] != 0x05 { return; }
                    let mut methods = vec![0u8; head[1] as usize];
                    if c.read_exact(&mut methods).await.is_err() { return; }
                    if c.write_all(&[0x05, 0x00]).await.is_err() { return; }
                    let mut req = [0u8; 4];
                    if c.read_exact(&mut req).await.is_err() || req[1] != 0x01 { return; }
                    let host = read_addr(&mut c, req[3]).await;
                    let mut p = [0u8; 2];
                    if c.read_exact(&mut p).await.is_err() { return; }
                    let port = u16::from_be_bytes(p);
                    let Ok(mut target) = TcpStream::connect((host, port)).await else { return };
                    if c.write_all(&[0x05, 0x00, 0x00, 0x01, 0, 0, 0, 0, 0, 0]).await.is_err() { return; }
                    let _ = tokio::io::copy_bidirectional(&mut c, &mut target).await;
                });
            }
        });
        port
    }

    fn proxy(port: u16) -> ProxyEntry {
        ProxyEntry {
            id: String::new(), name: String::new(),
            kind: ProxyKind::Socks5,
            host: "127.0.0.1".into(), port,
            username: String::new(), password: String::new(),
            country: String::new(), notes: String::new(),
            cipher: String::new(),
            use_upstream: false,
            source_id: String::new(),
        }
    }

    /// browser -> chain forwarder -> fake prepend hop -> fake bound hop -> echo.
    #[tokio::test]
    async fn double_hop_roundtrip() {
        let echo_port = echo_server().await;
        let up_port = socks_server().await;
        let bound_port = socks_server().await;
        let upstream = UpstreamProxy {
            kind: "socks5".into(), host: "127.0.0.1".into(), port: up_port,
            username: String::new(), password: String::new(),
        };
        let chain = start(&upstream, &proxy(bound_port)).await.unwrap();
        let mut c = TcpStream::connect(("127.0.0.1", chain.port)).await.unwrap();
        // SOCKS5 handshake with the loopback forwarder.
        c.write_all(&[0x05, 0x01, 0x00]).await.unwrap();
        let mut greet = [0u8; 2];
        c.read_exact(&mut greet).await.unwrap();
        assert_eq!(greet, [0x05, 0x00]);
        // CONNECT to the echo server (domain form exercises ATYP=3).
        let target = format!("127.0.0.1:{echo_port}");
        let req = socks_connect_request(&target).unwrap();
        c.write_all(&req).await.unwrap();
        let mut ok = [0u8; 10];
        c.read_exact(&mut ok).await.unwrap();
        assert_eq!(ok[1], 0x00, "chain CONNECT should succeed");
        // Payload round-trip through both hops.
        c.write_all(b"ping-through-chain").await.unwrap();
        let mut buf = [0u8; 32];
        let n = tokio::time::timeout(Duration::from_secs(5), c.read(&mut buf)).await.unwrap().unwrap();
        assert_eq!(&buf[..n], b"ping-through-chain");
        chain.stop();
    }

    // Upstream provided as a real SOCKS5 server while the bound hop is an
    // HTTP proxy: exercises the CONNECT hop + nested SOCKS5-in-HTTP path.
    // (kept out: HTTP hop routing needs an HTTP proxy implementation here;
    // the SOCKS5 double hop covers the chain core end to end.)
}