use crate::{settings, store};
use anyhow::{Context, Result};
use crate::vault;
use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::fs;
use std::net::SocketAddr;
use std::path::PathBuf;
use std::sync::{Mutex, OnceLock};
use std::time::{Duration, Instant};

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum ProxyKind {
    Socks5,
    Http,
    Https,
    /// Native Shadowsocks (AEAD, TCP). The browser never sees this kind
    /// directly: the launcher starts a loopback SOCKS5 relay (see `ss.rs`) and
    /// points Chromium at that, so `ss` behaves like a socks5 hop externally.
    Ss,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ProxyEntry {
    #[serde(default)]
    pub id: String,
    pub name: String,
    pub kind: ProxyKind,
    pub host: String,
    pub port: u16,
    #[serde(default)]
    pub username: String,
    #[serde(default)]
    pub password: String,
    /// "PL", "US", …
    #[serde(default)]
    pub country: String,
    /// Shadowsocks cipher/method (`aes-256-gcm`, `chacha20-ietf-poly1305`, …).
    /// Only meaningful when `kind == Ss`; empty otherwise.
    #[serde(default)]
    pub cipher: String,
    /// Free-form note.
    #[serde(default)]
    pub notes: String,
    /// Chain: use Settings → Network environment as a prepend hop before this
    /// proxy. When on, traffic goes browser → network env → this proxy → site;
    /// setting the network environment to "Local (direct)" disables the hop.
    #[serde(default)]
    pub use_upstream: bool,
    /// Owning subscription source, when this node was imported from one
    /// (`proxy_sub::Subscription::id`). Empty for hand-added entries. The
    /// subscription is the source of truth *only* for the nodes carrying its
    /// id, so refreshing it can retire stale nodes without touching the rest
    /// of the pool.
    #[serde(default)]
    pub source_id: String,
}

impl ProxyEntry {
    /// Identity used for dedup and for matching a subscription refresh against
    /// what is already stored: two entries with the same fingerprint are the
    /// same exit, whatever they are called.
    pub fn fingerprint(&self) -> String {
        format!(
            "{}|{}|{}|{}",
            self.kind, self.host, self.port, self.username
        )
    }
}

impl std::fmt::Display for ProxyKind {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(match self {
            ProxyKind::Socks5 => "socks5",
            ProxyKind::Http => "http",
            ProxyKind::Https => "https",
            ProxyKind::Ss => "ss",
        })
    }
}

impl ProxyEntry {
    /// Build `--proxy-server=<scheme>://[user:pass@]host:port` for ShardX.
    ///
    /// `Ss` is never handed to Chromium as such — the launcher spins up a
    /// loopback SOCKS5 relay and points the browser there (see `ss.rs`). This
    /// fallback only exists so a stray call cannot panic; it renders as socks5
    /// to the local relay host, which is what actually gets used.
    pub fn to_proxy_server_arg(&self) -> String {
        let scheme = match self.kind {
            ProxyKind::Socks5 => "socks5",
            ProxyKind::Http => "http",
            ProxyKind::Https => "https",
            ProxyKind::Ss => "socks5",
        };
        let host_port = format!("{}:{}", self.host, self.port);
        if self.username.is_empty() && self.password.is_empty() {
            format!("{scheme}://{host_port}")
        } else {
            let user = url::form_urlencoded::byte_serialize(self.username.as_bytes())
                .collect::<String>();
            let pass = url::form_urlencoded::byte_serialize(self.password.as_bytes())
                .collect::<String>();
            format!("{scheme}://{user}:{pass}@{host_port}")
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
pub struct ProxyStore {
    #[serde(default)]
    pub proxies: Vec<ProxyEntry>,
}

pub fn load() -> Result<ProxyStore> {
    let path = store::proxies_path()?;
    if !path.exists() {
        return Ok(ProxyStore::default());
    }
    let body = vault::read_text(&path).or_else(|_| fs::read_to_string(&path)).unwrap_or_default();
    store::parse_json_or_backup(&path, &body)
}

fn save(s: &ProxyStore) -> Result<()> {
    let body = serde_json::to_string_pretty(s)?;
    vault::write_text(&store::proxies_path()?, &body)?;
    Ok(())
}

pub fn list() -> Result<Vec<ProxyEntry>> {
    Ok(load()?.proxies)
}

pub fn upsert(mut entry: ProxyEntry) -> Result<ProxyEntry> {
    if entry.id.is_empty() {
        entry.id = uuid::Uuid::new_v4().to_string();
    }
    let mut s = load()?;
    if let Some(slot) = s.proxies.iter_mut().find(|p| p.id == entry.id) {
        *slot = entry.clone();
    } else {
        s.proxies.push(entry.clone());
    }
    save(&s)?;
    Ok(entry)
}

/// Upsert that reuses an entry with the same kind/host/port/username.
pub fn upsert_dedup(mut entry: ProxyEntry) -> Result<ProxyEntry> {
    let mut s = load()?;
    if let Some(existing) = s.proxies.iter().find(|p| {
        p.kind == entry.kind
            && p.host == entry.host
            && p.port == entry.port
            && p.username == entry.username
    }) {
        return Ok(existing.clone());
    }
    if entry.id.is_empty() {
        entry.id = uuid::Uuid::new_v4().to_string();
    }
    s.proxies.push(entry.clone());
    save(&s)?;
    Ok(entry)
}

pub fn delete(id: &str) -> Result<()> {
    let mut s = load()?;
    s.proxies.retain(|p| p.id != id);
    save(&s)?;
    // Also wipe persisted test history.
    let mut hs = load_history()?;
    if hs.by_proxy.remove(id).is_some() {
        save_history(&hs)?;
    }
    Ok(())
}

pub fn get(id: &str) -> Result<Option<ProxyEntry>> {
    Ok(load()?.proxies.into_iter().find(|p| p.id == id))
}

/// SOCKS5/HTTP CONNECT probe; returns RTT in ms on success.
pub async fn probe(entry: &ProxyEntry) -> Result<u128> {
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    use tokio::net::TcpStream;
    use tokio::time::{timeout, Duration, Instant};

    let started = Instant::now();
    if entry.kind == ProxyKind::Ss {
        // Connect to the SS server and complete the AEAD handshake toward a
        // well-known destination; success means the node speaks SS with our
        // cipher/password. `ss::probe` owns the socket.
        let server = ss_server_from_entry(entry)?;
        crate::ss::probe(&server, "example.com", 443)
            .await
            .context("ss handshake probe failed")?;
        return Ok(started.elapsed().as_millis());
    }
    let addr = format!("{}:{}", entry.host, entry.port);
    let mut stream = timeout(Duration::from_secs(8), TcpStream::connect(&addr))
        .await
        .context("connect timeout")??;

    match entry.kind {
        ProxyKind::Socks5 => {
            // RFC 1928 §3 greeting
            let auth_method: u8 = if entry.username.is_empty() { 0x00 } else { 0x02 };
            stream.write_all(&[0x05, 0x01, auth_method]).await?;
            let mut resp = [0u8; 2];
            stream.read_exact(&mut resp).await?;
            if resp[0] != 0x05 {
                anyhow::bail!("not SOCKS5");
            }
            if resp[1] == 0xFF {
                anyhow::bail!("no acceptable auth method");
            }
            if auth_method == 0x02 {
                // RFC 1929 user/pass sub-negotiation; both fields are
                // length-prefixed with one byte, so longer credentials would
                // wrap and silently fail auth.
                for (name, v) in [("username", &entry.username), ("password", &entry.password)] {
                    if v.len() > 255 {
                        anyhow::bail!("proxy {name} is {} bytes — SOCKS5 allows at most 255", v.len());
                    }
                }
                let mut buf = vec![0x01u8];
                buf.push(entry.username.len() as u8);
                buf.extend_from_slice(entry.username.as_bytes());
                buf.push(entry.password.len() as u8);
                buf.extend_from_slice(entry.password.as_bytes());
                stream.write_all(&buf).await?;
                let mut auth_resp = [0u8; 2];
                stream.read_exact(&mut auth_resp).await?;
                if auth_resp[1] != 0x00 {
                    anyhow::bail!("auth failed");
                }
            }
        }
        ProxyKind::Http | ProxyKind::Https => {
            // CONNECT with Basic auth; read until CRLFCRLF to avoid clipping headers.
            use base64::{engine::general_purpose::STANDARD, Engine as _};
            let mut req = String::from(
                "CONNECT example.com:443 HTTP/1.1\r\n\
                 Host: example.com:443\r\n",
            );
            if !entry.username.is_empty() || !entry.password.is_empty() {
                let creds = format!("{}:{}", entry.username, entry.password);
                let encoded = STANDARD.encode(creds.as_bytes());
                req.push_str(&format!("Proxy-Authorization: Basic {encoded}\r\n"));
            }
            req.push_str("Proxy-Connection: keep-alive\r\n\r\n");
            stream.write_all(req.as_bytes()).await?;

            // Read until CRLFCRLF or 4 KB cap.
            let mut buf = Vec::with_capacity(512);
            let mut tmp = [0u8; 256];
            let head: String = loop {
                let n = timeout(Duration::from_secs(8), stream.read(&mut tmp))
                    .await
                    .context("read timeout")??;
                if n == 0 { break String::from_utf8_lossy(&buf).to_string(); }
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
        ProxyKind::Ss => unreachable!("ss handled before the connect"),
    }
    Ok(started.elapsed().as_millis())
}

// ---- Bulk import ----
//
// Accepted: socks5://user:pass@host:port, user:pass@host:port, host:port:user:pass,
//           host:port@user:pass, host:port. A trailing `#` is the proxy's name
//           (`#facebook`); `country=X` and `note=Y` there are still read, for
//           lines exported by older builds, but the country a proxy reports is
//           filled in by its test. Whole-line `#` comments are skipped.
//           SOCKS5 when no scheme given.

/// Parse a single proxy line for inline (unsaved) use by the API.
pub fn parse_single(line: &str) -> Option<ProxyEntry> {
    parse_one(line.trim(), &ProxyKind::Socks5)
}

pub fn parse_bulk(text: &str, default_kind: ProxyKind) -> Vec<ProxyEntry> {
    let mut out = Vec::new();
    for (raw_num, raw) in text.lines().enumerate() {
        let line = raw.trim();
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        if let Some(p) = parse_one(line, &default_kind) {
            out.push(p);
        } else {
            // Redacted: a line may embed user:pass@host:port, never print it.
            let head: String = line.chars().take(3).collect();
            eprintln!(
                "[proxy] parse_bulk: skipped unparseable line #{n} (starts with {head}…, {len} chars)",
                n = raw_num + 1,
                len = line.chars().count()
            );
        }
    }
    out
}

fn parse_one(line: &str, default_kind: &ProxyKind) -> Option<ProxyEntry> {
    // Optional trailing `# country=US note=foo`.
    let (main, comment) = match line.find('#') {
        Some(i) => (line[..i].trim(), Some(line[i + 1..].trim())),
        None => (line, None),
    };
    let (kind, rest) = if let Some(r) = main.strip_prefix("socks5://") {
        (ProxyKind::Socks5, r)
    } else if let Some(r) = main.strip_prefix("socks5h://") {
        // `socks5h` resolves DNS via the proxy; the launcher and geo probes
        // already render Socks5 entries as socks5h, so accept the alias back
        // on import instead of silently dropping the line.
        (ProxyKind::Socks5, r)
    } else if let Some(r) = main.strip_prefix("https://") {
        (ProxyKind::Https, r)
    } else if let Some(r) = main.strip_prefix("http://") {
        (ProxyKind::Http, r)
    } else {
        (default_kind.clone(), main)
    };

    let (host_part, user, pass) = if let Some((u, hp)) = rest.split_once('@') {
        let (un, pw) = u.split_once(':').unwrap_or((u, ""));
        (hp.to_string(), un.to_string(), pw.to_string())
    } else {
        // host:port or host:port:user:pass
        let parts: Vec<&str> = rest.split(':').collect();
        match parts.len() {
            2 => (rest.to_string(), String::new(), String::new()),
            4 => (
                format!("{}:{}", parts[0], parts[1]),
                parts[2].to_string(),
                parts[3].to_string(),
            ),
            _ => return None,
        }
    };

    let (host, port_s) = host_part.rsplit_once(':')?;
    let port: u16 = port_s.parse().ok()?;
    let mut country = String::new();
    let mut notes = String::new();
    // The comment is the name; `key=value` is only for lines older builds wrote.
    let mut name_parts: Vec<&str> = Vec::new();
    if let Some(c) = comment {
        for kv in c.split_whitespace() {
            if let Some(v) = kv.strip_prefix("country=") {
                country = v.to_string();
            } else if let Some(v) = kv.strip_prefix("note=") {
                notes = v.to_string();
            } else {
                name_parts.push(kv.trim_start_matches('#'));
            }
        }
    }
    let name = name_parts.join(" ");
    Some(ProxyEntry {
        // ID assigned now so pre-save test snapshots key under the kept uuid.
        id: uuid::Uuid::new_v4().to_string(),
        name: if name.is_empty() { format!("{host}:{port}") } else { name },
        kind,
        host: host.to_string(),
        port,
        username: user,
        password: pass,
        country,
        notes,
        cipher: String::new(),
        use_upstream: false,
        source_id: String::new(),
    })
}

/// Parse the raw OS proxy string (Windows `ProxyServer` value or `HTTP(S)_PROXY`
/// env var) into an entry that geo checks / chaining can use. Handles both the
/// plain `host:port` / `scheme://host:port` forms and Windows' segmented
/// `http=…;https=…;socks=…` form; prefers https, then http, then socks. A bare
/// `host:port` is treated as HTTP, which is what most local agents expose.
pub fn from_system(raw: &str) -> Option<ProxyEntry> {
    let raw = raw.trim();
    if raw.is_empty() {
        return None;
    }
    // Windows Internet Settings: ProxyServer is "host:port" or
    // "http=host:port;https=host:port;socks=host:port".
    let segments: Vec<&str> = if raw.contains('=') && raw.contains(';') {
        raw.split(';').map(|s| s.trim()).filter(|s| !s.is_empty()).collect()
    } else {
        vec![raw]
    };
    let mut best: Option<(ProxyEntry, u8)> = None;
    for seg in segments {
        let (order, body) = match seg.split_once('=') {
            Some((k, v)) => {
                let order = match k.trim().to_ascii_lowercase().as_str() {
                    "https" => 0,
                    "http" => 1,
                    "socks" | "socks5" | "socks5h" => 2,
                    _ => continue,
                };
                (order, v.trim())
            }
            None => (1, seg),
        };
        let kind = match order {
            0 => ProxyKind::Https,
            2 => ProxyKind::Socks5,
            _ => ProxyKind::Http,
        };
        let Some(entry) = parse_one(body, &kind) else { continue };
        best = match best {
            Some((_, o)) if o <= order => best,
            _ => Some((entry, order)),
        };
    }
    best.map(|(e, _)| e)
}

/// Build the `ss::SsServer` descriptor from a stored `Ss` entry. Fails clearly
/// when the cipher is unsupported or missing, instead of failing deep in a
/// handshake with an opaque error.
pub fn ss_server_from_entry(entry: &ProxyEntry) -> Result<crate::ss::SsServer> {
    let cipher = crate::ss::Cipher::from_method(&entry.cipher).ok_or_else(|| {
        anyhow::anyhow!(
            "unsupported or missing Shadowsocks cipher `{}` on proxy {} (supported: aes-128-gcm, aes-256-gcm, chacha20-ietf-poly1305)",
            entry.cipher,
            entry.name
        )
    })?;
    Ok(crate::ss::SsServer {
        host: entry.host.clone(),
        port: entry.port,
        cipher,
        password: entry.password.clone(),
    })
}

/// The proxy as a URL a reqwest client can dial. SOCKS is spelled `socks5h`
/// so the proxy resolves the names; credentials are percent-encoded.
pub fn proxy_url(entry: &ProxyEntry) -> String {
    let scheme = match entry.kind {
        ProxyKind::Socks5 => "socks5h",
        ProxyKind::Http => "http",
        ProxyKind::Https => "https",
        // SS has no reqwest-dialable scheme; callers that need a working URL for
        // an SS entry must go through the loopback relay (see geo_check_via).
        ProxyKind::Ss => "socks5h",
    };
    if entry.username.is_empty() && entry.password.is_empty() {
        format!("{scheme}://{}:{}", entry.host, entry.port)
    } else {
        let user = url::form_urlencoded::byte_serialize(entry.username.as_bytes()).collect::<String>();
        let pass = url::form_urlencoded::byte_serialize(entry.password.as_bytes()).collect::<String>();
        format!("{scheme}://{user}:{pass}@{}:{}", entry.host, entry.port)
    }
}

/// Save many entries; returns count actually persisted (deduped on host:port:user).
pub fn bulk_save(entries: Vec<ProxyEntry>) -> Result<usize> {
    let mut store_data = load()?;
    let mut added = 0usize;
    for mut e in entries {
        let dup = store_data
            .proxies
            .iter()
            .any(|x| x.host == e.host && x.port == e.port && x.username == e.username);
        if dup {
            continue;
        }
        if e.id.is_empty() {
            e.id = uuid::Uuid::new_v4().to_string();
        }
        store_data.proxies.push(e);
        added += 1;
    }
    save(&store_data)?;
    Ok(added)
}

/// Replace the whole proxy table in one write.
///
/// Used by subscription reconciliation, which computes the new table itself:
/// a node's `id` is its stable identity across refreshes (profile bindings,
/// pool membership and test history all key on it), so the reconciler — not
/// this function — decides which ids survive.
pub fn replace_all(proxies: Vec<ProxyEntry>) -> Result<()> {
    let mut ids = std::collections::HashSet::new();
    for p in &proxies {
        if p.id.is_empty() {
            anyhow::bail!("refusing to write a proxy with no id");
        }
        if !ids.insert(p.id.clone()) {
            anyhow::bail!("refusing to write duplicate proxy id {}", p.id);
        }
    }
    save(&ProxyStore { proxies })
}

// ---- AI-assisted recognition ----
//
// Free-form paste -> structured entries. Any text the built-in parser can't
// handle (URLs, "user pass @ host:port", JSON, "ip:port country=US", human
// descriptions) is sent to the AI gateway configured in Settings -> AI Gateway.
// The model returns strict JSON; we sanitise it into ProxyEntry exactly like
// `parse_bulk` does, so the rest of the flow (preview, test, save) is unchanged.

const AI_PARSE_SYSTEM: &str = "\
You extract browser proxies from free-form user text and return strict JSON.

Output ONLY a JSON array. No prose, no explanations, no markdown fences.

One object per proxy, with exactly these fields:
- \"kind\": \"socks5\", \"http\", \"https\" or \"ss\" — infer from the scheme if present (socks5://, http://, https://, ss://), otherwise \"socks5\".
- \"host\": hostname or IP.
- \"port\": port as a number.
- \"username\": string or \"\" when none.
- \"password\": string or \"\" when none.
- \"cipher\": for \"ss\" only, the Shadowsocks method (aes-128-gcm, aes-256-gcm, chacha20-ietf-poly1305); \"\" otherwise.
- \"country\": ISO 3166-1 alpha-2 country code (US, PL, DE, HK... ) only when the text states one, otherwise \"\".
- \"name\": a short label when the text names this proxy, otherwise \"\".

Recognise any layout: user:pass@host:port, host:port:user:pass, host:port@user:pass,
socks5://..., http://..., https://..., ss://..., JSON objects, or loose lines such as
\"1.2.3.4:8080 country=US user pass\". Skip anything that has no usable host:port.";

fn cap_ai(s: String) -> String {
    const N: usize = 2000;
    if s.chars().count() <= N {
        s
    } else {
        let cut: String = s.chars().take(N).collect();
        format!("{cut}… [truncated]")
    }
}

/// Ask the configured AI gateway to convert free-form text into structured entries.
pub async fn ai_parse(text: &str) -> Result<Vec<ProxyEntry>, String> {
    let s = settings::load().map_err(|e| e.to_string())?;
    let Some(gw) = s.ai_gateway.filter(|g| g.enabled) else {
        return Err("AI gateway is not configured or is disabled — enable it in Settings → AI Gateway".into());
    };
    let client = crate::openai_api::upstream_client(&gw.base_url);
    let url = format!("{}/chat/completions", gw.base_url.trim_end_matches('/'));
    let body = serde_json::json!({
        "model": gw.model,
        "temperature": 0,
        "messages": [
            { "role": "system", "content": AI_PARSE_SYSTEM },
            { "role": "user", "content": text },
        ],
    });
    let resp = client
        .post(&url)
        .bearer_auth(&gw.api_key)
        .json(&body)
        .send()
        .await
        .map_err(|e| format!("AI upstream request failed: {e:?}"))?;
    let status = resp.status();
    let raw = resp.text().await.map_err(|e| e.to_string())?;
    if !status.is_success() {
        return Err(format!("AI upstream {status}: {}", cap_ai(raw)));
    }
    let v: serde_json::Value =
        serde_json::from_str(&raw).map_err(|e| format!("AI upstream returned invalid JSON: {e}"))?;
    let content = v
        .pointer("/choices/0/message/content")
        .and_then(|c| c.as_str())
        .ok_or_else(|| format!("AI returned no message content: {}", cap_ai(raw)))?;
    ai_parse_result(content)
}

/// Tolerate markdown-fenced responses; sanitise into ProxyEntry (skip junk).
fn ai_parse_result(content: &str) -> Result<Vec<ProxyEntry>, String> {
    let trimmed = content.trim();
    let body = trimmed
        .strip_prefix("```json")
        .or_else(|| trimmed.strip_prefix("```"))
        .map(|s| {
            s.trim()
                .strip_suffix("```")
                .map(|t| t.trim())
                .unwrap_or(s.trim())
        })
        .unwrap_or(trimmed);
    let arr: serde_json::Value =
        serde_json::from_str(body).map_err(|e| format!("AI returned non-JSON: {e}"))?;
    let items = arr
        .as_array()
        .ok_or_else(|| "AI result is not a JSON array".to_string())?;

    let mut out = Vec::new();
    for item in items {
        let Some(obj) = item.as_object() else { continue };
        let get = |k: &str| obj.get(k).and_then(|v| v.as_str()).unwrap_or("").trim().to_string();
        let host = get("host");
        let port: u16 = obj
            .get("port")
            .and_then(|v| v.as_u64().and_then(|n| u16::try_from(n).ok()))
            .or_else(|| get("port").parse().ok())
            .unwrap_or(0);
        if host.is_empty() || port == 0 {
            continue;
        }
        let kind = match get("kind").to_ascii_lowercase().as_str() {
            "http" => ProxyKind::Http,
            "https" => ProxyKind::Https,
            "ss" => {
                let cipher = get("cipher");
                if crate::ss::Cipher::from_method(&cipher).is_none() {
                    // Unsupported/absent cipher: skip rather than mis-import.
                    continue;
                }
                ProxyKind::Ss
            }
            _ => ProxyKind::Socks5,
        };
        let username = get("username");
        let password = get("password");
        let country = get("country").to_ascii_uppercase();
        let name = get("name");
        out.push(ProxyEntry {
            id: uuid::Uuid::new_v4().to_string(),
            name: if name.is_empty() { format!("{host}:{port}") } else { name },
            kind,
            host,
            port,
            username,
            password,
            country,
            notes: String::new(),
            cipher: get("cipher"),
            use_upstream: false,
            source_id: String::new(),
        });
    }
    if out.is_empty() {
        return Err("AI found no proxies in that text".into());
    }
    Ok(out)
}

// ---- UDP probe (SOCKS5 UDP_ASSOCIATE; RFC 1928 §7) ----

/// Resolve a public STUN server to IPv4 (probe target for the UDP relay).
async fn resolve_stun_ipv4() -> Result<(std::net::Ipv4Addr, u16)> {
    const HOSTS: &[&str] = &[
        "stun.l.google.com:19302",
        "stun1.l.google.com:19302",
        "stun.cloudflare.com:3478",
    ];
    for h in HOSTS {
        if let Ok(addrs) = tokio::net::lookup_host(*h).await {
            for a in addrs {
                if let std::net::IpAddr::V4(v4) = a.ip() {
                    return Ok((v4, a.port()));
                }
            }
        }
    }
    anyhow::bail!("no STUN server resolved to IPv4")
}

// ---- Launch-time TTL caches -----------------------------------------------
// Probe results are shared by every launch that goes through the same exit
// link, so a short TTL lets repeated startups skip the network round-trips
// entirely ("warm start"). The key includes the proxy username because
// rotating-residential services (resi.eco, ...) bake the session id into the
// user field -- changing session changes the key and the probe re-runs
// naturally instead of serving a stale IP.

const PROBE_TTL: Duration = Duration::from_secs(60);
const PROBE_FAIL_TTL: Duration = Duration::from_secs(10);

struct GeoCacheEntry {
    result: Result<GeoInfo, String>,
    at: Instant,
}

struct UdpCacheEntry {
    ok: bool,
    at: Instant,
}

fn geo_cache() -> &'static Mutex<HashMap<String, GeoCacheEntry>> {
    static CACHE: OnceLock<Mutex<HashMap<String, GeoCacheEntry>>> = OnceLock::new();
    CACHE.get_or_init(|| Mutex::new(HashMap::new()))
}

fn udp_cache() -> &'static Mutex<HashMap<String, UdpCacheEntry>> {
    static CACHE: OnceLock<Mutex<HashMap<String, UdpCacheEntry>>> = OnceLock::new();
    CACHE.get_or_init(|| Mutex::new(HashMap::new()))
}

fn proxy_kind_str(e: &ProxyEntry) -> &'static str {
    match e.kind {
        ProxyKind::Socks5 => "socks5",
        ProxyKind::Http => "http",
        ProxyKind::Https => "https",
        ProxyKind::Ss => "ss",
    }
}

/// Stable cache key for a probe result. No password in the key; the username
/// field carries session info on rotating-residential services.
pub fn probe_key(entry: Option<&ProxyEntry>) -> String {
    match entry {
        None => "direct".into(),
        Some(e) => format!("{}://{}@{}:{}", proxy_kind_str(e), e.username, e.host, e.port),
    }
}

/// Cached exit-geo lookup: a fresh (<60s) hit returns instantly, a miss probes
/// the network and stores the result. Errors propagate so the caller keeps its
/// existing fallback chain (cached snapshot / country tag / None).
pub async fn geo_check_via_cached(
    entry: Option<&ProxyEntry>,
    provider_override: Option<String>,
) -> Result<GeoInfo> {
    let key = probe_key(entry);
    {
        let guard = geo_cache().lock().unwrap_or_else(|p| p.into_inner());
        if let Some(c) = guard.get(&key) {
            if c.at.elapsed() < if c.result.is_ok() { PROBE_TTL } else { PROBE_FAIL_TTL } {
                return match &c.result {
                    Ok(geo) => Ok(geo.clone()),
                    Err(msg) => Err(anyhow::anyhow!("{msg}")),
                };
            }
        }
    }
    match geo_check_via(entry, provider_override).await {
        Ok(geo) => {
            if let Ok(mut guard) = geo_cache().lock() {
                guard.insert(key, GeoCacheEntry { result: Ok(geo.clone()), at: Instant::now() });
            }
            Ok(geo)
        }
        Err(e) => {
            // Negative cache: remember the failure briefly so repeated
            // launches skip the doomed round-trip and fall back to the
            // cached snapshot / country tag path instantly.
            let msg = format!("{e:#}");
            if let Ok(mut guard) = geo_cache().lock() {
                guard.insert(key, GeoCacheEntry { result: Err(msg.clone()), at: Instant::now() });
            }
            Err(anyhow::anyhow!("{msg}"))
        }
    }
}

/// Non-blocking read of a fresh successful exit-geo result for this link so a
/// launch can skip the network probe entirely when a recent result is known.
pub fn geo_cache_hit(entry: Option<&ProxyEntry>) -> Option<GeoInfo> {
    let key = probe_key(entry);
    let guard = geo_cache().lock().ok()?;
    let c = guard.get(&key)?;
    if c.at.elapsed() < PROBE_TTL {
        c.result.clone().ok()
    } else {
        None
    }
}

/// Cached UDP relay probe. Returns Some(true) when the relay answered (fresh),
/// Some(false) when a recent probe proved it absent, and None only when the
/// entry is not a SOCKS5 proxy. Failures are remembered briefly (negative
/// cache) so a dead relay can't stall every launch with the full timeout.
pub async fn probe_udp_cached(entry: &ProxyEntry) -> Option<bool> {
    if !matches!(entry.kind, ProxyKind::Socks5) {
        return None;
    }
    let key = probe_key(Some(entry));
    {
        let guard = udp_cache().lock().unwrap_or_else(|p| p.into_inner());
        if let Some(c) = guard.get(&key) {
            let ttl = if c.ok { PROBE_TTL } else { PROBE_FAIL_TTL };
            if c.at.elapsed() < ttl {
                return Some(c.ok);
            }
        }
    }
    match probe_udp(entry).await {
        Ok(_ms) => {
            if let Ok(mut guard) = udp_cache().lock() {
                guard.insert(key, UdpCacheEntry { ok: true, at: Instant::now() });
            }
            Some(true)
        }
        Err(_e) => {
            if let Ok(mut guard) = udp_cache().lock() {
                guard.insert(key, UdpCacheEntry { ok: false, at: Instant::now() });
            }
            Some(false)
        }
    }
}

pub async fn probe_udp(entry: &ProxyEntry) -> Result<u128> {
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    use tokio::net::{TcpStream, UdpSocket};
    use tokio::time::{timeout, Duration, Instant};

    if !matches!(entry.kind, ProxyKind::Socks5) {
        anyhow::bail!("UDP probe only supported for SOCKS5");
    }
    let started = Instant::now();
    let mut tcp = timeout(
        Duration::from_secs(5),
        TcpStream::connect(format!("{}:{}", entry.host, entry.port)),
    )
    .await
    .context("connect timeout")??;

    let auth_method: u8 = if entry.username.is_empty() { 0x00 } else { 0x02 };
    tcp.write_all(&[0x05, 0x01, auth_method]).await?;
    let mut greet = [0u8; 2];
    tcp.read_exact(&mut greet).await?;
    if greet[1] == 0xFF {
        anyhow::bail!("no acceptable auth method");
    }
    if auth_method == 0x02 {
        // RFC 1929: one-byte length prefix — reject over-long credentials
        // instead of wrapping the length and failing mysteriously.
        for (name, v) in [("username", &entry.username), ("password", &entry.password)] {
            if v.len() > 255 {
                anyhow::bail!("proxy {name} is {} bytes — SOCKS5 allows at most 255", v.len());
            }
        }
        let mut buf = vec![0x01u8];
        buf.push(entry.username.len() as u8);
        buf.extend_from_slice(entry.username.as_bytes());
        buf.push(entry.password.len() as u8);
        buf.extend_from_slice(entry.password.as_bytes());
        tcp.write_all(&buf).await?;
        let mut ar = [0u8; 2];
        tcp.read_exact(&mut ar).await?;
        if ar[1] != 0x00 {
            anyhow::bail!("auth failed");
        }
    }
    // UDP_ASSOCIATE: cmd=0x03, ATYP=IPv4, addr=0.0.0.0, port=0
    tcp.write_all(&[0x05, 0x03, 0x00, 0x01, 0, 0, 0, 0, 0, 0])
        .await?;
    let mut hdr = [0u8; 4];
    tcp.read_exact(&mut hdr).await?;
    if hdr[1] != 0x00 {
        anyhow::bail!("UDP_ASSOCIATE refused (rep={:#x})", hdr[1]);
    }
    let bind_addr: SocketAddr = match hdr[3] {
        0x01 => {
            // IPv4
            let mut ip = [0u8; 4];
            tcp.read_exact(&mut ip).await?;
            let mut p = [0u8; 2];
            tcp.read_exact(&mut p).await?;
            let port = u16::from_be_bytes(p);
            let v4 = std::net::Ipv4Addr::from(ip);
            // 0.0.0.0 → fall back to TCP peer (where the relay lives).
            if v4.is_unspecified() {
                let peer = tcp.peer_addr()?;
                SocketAddr::new(peer.ip(), port)
            } else {
                SocketAddr::new(std::net::IpAddr::V4(v4), port)
            }
        }
        0x04 => {
            let mut ip = [0u8; 16];
            tcp.read_exact(&mut ip).await?;
            let mut p = [0u8; 2];
            tcp.read_exact(&mut p).await?;
            SocketAddr::new(std::net::IpAddr::V6(std::net::Ipv6Addr::from(ip)), u16::from_be_bytes(p))
        }
        _ => anyhow::bail!("unsupported ATYP in UDP reply"),
    };

    // Probe with STUN binding request (DNS-port-53 often blocked, STUN passes).
    let (stun_ip, stun_port) = resolve_stun_ipv4()
        .await
        .context("could not resolve a STUN server to probe UDP with")?;

    let udp = UdpSocket::bind("0.0.0.0:0").await?;
    udp.connect(bind_addr).await?;
    let mut pkt: Vec<u8> = Vec::with_capacity(32);
    // SOCKS5 UDP header: RSV(2)=0, FRAG=0, ATYP=IPv4, DST=<stun>, PORT.
    pkt.extend_from_slice(&[0, 0, 0, 0x01]);
    pkt.extend_from_slice(&stun_ip.octets());
    pkt.extend_from_slice(&stun_port.to_be_bytes());
    // STUN Binding Request (RFC 5389): type=0x0001, magic 0x2112A442, 12B txid.
    let mut stun = vec![0x00u8, 0x01, 0x00, 0x00, 0x21, 0x12, 0xA4, 0x42];
    stun.extend_from_slice(&uuid::Uuid::new_v4().as_bytes()[..12]);
    pkt.extend_from_slice(&stun);
    udp.send(&pkt).await?;

    let mut buf = vec![0u8; 1500];
    let n = timeout(Duration::from_secs(4), udp.recv(&mut buf))
        .await
        .context("UDP reply timeout — proxy doesn't relay UDP")??;
    if n < 20 {
        anyhow::bail!("UDP reply too short");
    }
    // RFC 1928: dropping TCP control tears down the relay; keep it alive.
    drop(tcp);
    Ok(started.elapsed().as_millis())
}

// ---- Geo lookup ----

#[derive(Debug, Clone, Serialize, Default)]
pub struct GeoInfo {
    pub ip: String,
    pub country: String,
    /// ISO 3166-1 alpha-2.
    pub country_code: String,
    pub region: String,
    pub city: String,
    pub isp: String,
    pub timezone: String,
    pub latitude: f64,
    pub longitude: f64,
    pub provider: String,
    // ---- IP purity / fraud risk (filled by ipwho.is security block and/or
    //      the optional IPQualityScore key in Settings) ----
    #[serde(default)]
    pub proxy: Option<bool>,
    /// "vpn" | "tor" | "hosting" | "datacenter" | ...
    #[serde(default)]
    pub proxy_type: Option<String>,
    #[serde(default)]
    pub is_vpn: Option<bool>,
    #[serde(default)]
    pub is_tor: Option<bool>,
    #[serde(default)]
    pub is_hosting: Option<bool>,
    #[serde(default)]
    pub fraud_score: Option<u32>,
    /// "low" | "medium" | "high" | "unknown".
    #[serde(default)]
    pub risk: String,
}

/// Probe IP/country the world sees when traffic exits the proxy.
pub async fn geo_check(entry: &ProxyEntry, provider_override: Option<String>) -> Result<GeoInfo> {
    geo_check_via(Some(entry), provider_override).await
}

/// Probe geo through `entry` if Some, else direct; provider default ip-api.com.
pub async fn geo_check_via(entry: Option<&ProxyEntry>, provider_override: Option<String>) -> Result<GeoInfo> {
    // SS cannot be dialled by reqwest directly; stand up the loopback relay and
    // probe through that socks5 hop (the exit IP is the SS server's egress).
    // The relay-backed entry is owned here so the rest of the fn borrows a local.
    let relayed: Option<ProxyEntry> = match entry {
        Some(e) if e.kind == ProxyKind::Ss => {
            let server = ss_server_from_entry(e)?;
            let port = crate::ss::start_or_reuse(&server).await?;
            Some(ProxyEntry {
                id: e.id.clone(),
                name: e.name.clone(),
                kind: ProxyKind::Socks5,
                host: "127.0.0.1".into(),
                port,
                username: String::new(),
                password: String::new(),
                country: String::new(),
                notes: String::new(),
                cipher: String::new(),
                use_upstream: false,
                source_id: String::new(),
            })
        }
        _ => None,
    };
    let entry = relayed.as_ref().or(entry);
    let provider = provider_override
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| settings::load().ok().and_then(|s| s.geo_checker).unwrap_or_else(|| "ip-api.com".into()));

    let url = match provider.as_str() {
        "ip-api.com" => "http://ip-api.com/json/?fields=status,message,query,country,countryCode,regionName,city,isp,timezone,lat,lon",
        "ipapi.co" => "https://ipapi.co/json/",
        "ipwho.is" => "https://ipwho.is/",
        "ippure" => "https://my.ippure.com/v1/info",
        _ => "http://ip-api.com/json/?fields=status,message,query,country,countryCode,regionName,city,isp,timezone,lat,lon",
    };

    let mut builder = reqwest::Client::builder()
        .timeout(std::time::Duration::from_secs(5));
    if let Some(entry) = entry {
        let proxy = reqwest::Proxy::all(proxy_url(entry)).context("bad proxy URL")?;
        builder = builder.proxy(proxy);
    } else {
        // Direct check: bypass any system proxy.
        builder = builder.no_proxy();
    }
    let client = builder.build()?;

    let body: serde_json::Value = client.get(url).send().await?.json().await?;

    let s = |v: &serde_json::Value, k: &str| {
        v.get(k).and_then(|x| x.as_str()).unwrap_or("").to_string()
    };
    let f = |v: &serde_json::Value, k: &str| {
        v.get(k).and_then(|x| x.as_f64()).unwrap_or(0.0)
    };
    let info = match provider.as_str() {
        "ip-api.com" => {
            if s(&body, "status") == "fail" {
                anyhow::bail!("ip-api.com: {}", s(&body, "message"));
            }
            GeoInfo {
                ip: s(&body, "query"),
                country: s(&body, "country"),
                country_code: s(&body, "countryCode"),
                region: s(&body, "regionName"),
                city: s(&body, "city"),
                isp: s(&body, "isp"),
                timezone: s(&body, "timezone"),
                latitude: f(&body, "lat"),
                longitude: f(&body, "lon"),
                provider,
                ..Default::default()
            }
        }
        "ipapi.co" => GeoInfo {
            ip: s(&body, "ip"),
            country: s(&body, "country_name"),
            country_code: s(&body, "country_code"),
            region: s(&body, "region"),
            city: s(&body, "city"),
            isp: s(&body, "org"),
            timezone: s(&body, "timezone"),
            latitude: f(&body, "latitude"),
            longitude: f(&body, "longitude"),
            provider,
            ..Default::default()
        },
        "ipwho.is" => {
            // Free "security" block: proxy / vpn / tor / hosting flags.
            let sec = body.get("security");
            let b = |k: &str| sec.and_then(|x| x.get(k)).and_then(|v| v.as_bool());
            let proxy = b("proxy");
            let is_vpn = b("vpn");
            let is_tor = b("tor");
            let is_hosting = b("hosting");
            let proxy_type = sec
                .and_then(|x| x.get("service"))
                .and_then(|v| v.as_str())
                .map(|x| x.to_string())
                .filter(|x| !x.is_empty())
                .or_else(|| if is_hosting == Some(true) { Some("hosting".into()) } else { None });
            GeoInfo {
                ip: s(&body, "ip"),
                country: s(&body, "country"),
                country_code: s(&body, "country_code"),
                region: s(&body, "region"),
                city: s(&body, "city"),
                isp: body.get("connection").and_then(|c| c.get("isp")).and_then(|x| x.as_str()).unwrap_or("").to_string(),
                timezone: body.get("timezone").and_then(|t| t.get("id")).and_then(|x| x.as_str()).unwrap_or("").to_string(),
                latitude: f(&body, "latitude"),
                longitude: f(&body, "longitude"),
                provider,
                proxy,
                proxy_type,
                is_vpn,
                is_tor,
                is_hosting,
                fraud_score: None,
                risk: String::new(),
            }
        },
        "ippure" => {
            // IPPure (my.ippure.com/v1/info): free, no key. Returns the
            // caller's egress IP with ASN + composite fraud score; lat/lon
            // come back as strings.
            let asn = body.get("asn").and_then(|v| v.as_u64()).map(|v| v.to_string()).unwrap_or_default();
            let as_org = s(&body, "asOrganization");
            let isp = if as_org.is_empty() {
                if asn.is_empty() { String::new() } else { format!("AS{}", asn) }
            } else if asn.is_empty() {
                as_org
            } else {
                format!("{} (AS{})", as_org, asn)
            };
            let lat = body.get("latitude").and_then(|v| v.as_str()).and_then(|v| v.parse::<f64>().ok()).unwrap_or(0.0);
            let lon = body.get("longitude").and_then(|v| v.as_str()).and_then(|v| v.parse::<f64>().ok()).unwrap_or(0.0);
            let fraud = body.get("fraudScore").and_then(|v| v.as_u64()).map(|v| v as u32);
            let residential = body.get("isResidential").and_then(|v| v.as_bool());
            GeoInfo {
                ip: s(&body, "ip"),
                country: s(&body, "country"),
                country_code: s(&body, "countryCode"),
                region: s(&body, "region"),
                city: s(&body, "city"),
                isp,
                timezone: s(&body, "timezone"),
                latitude: lat,
                longitude: lon,
                provider,
                proxy: match residential {
                    Some(true) => Some(false),
                    Some(false) => Some(true),
                    None => None,
                },
                proxy_type: match residential {
                    Some(false) => Some("datacenter".into()),
                    _ => None,
                },
                is_hosting: match residential {
                    Some(false) => Some(true),
                    Some(true) => Some(false),
                    None => None,
                },
                fraud_score: fraud,
                risk: String::new(),
                ..Default::default()
            }
        },
        _ => GeoInfo {
            ip: s(&body, "query"),
            country: s(&body, "country"),
            country_code: s(&body, "countryCode"),
            region: String::new(),
            city: String::new(),
            isp: String::new(),
            timezone: String::new(),
            latitude: 0.0,
            longitude: 0.0,
            provider,
            ..Default::default()
        },
    };
    let mut info = info;
    enrich_with_ipquality(entry, &mut info).await;
    info.risk = risk_of(&info);
    Ok(info)
}

/// "low" | "medium" | "high" | "unknown" from the collected risk signals.
fn risk_of(g: &GeoInfo) -> String {
    let fraud = g.fraud_score.unwrap_or(0);
    if g.is_tor.unwrap_or(false)
        || g.proxy_type.as_deref() == Some("tor")
        || fraud >= 80
    {
        "high".into()
    } else if g.is_vpn.unwrap_or(false)
        || g.is_hosting.unwrap_or(false)
        || g.proxy.unwrap_or(false)
        || fraud >= 40
    {
        "medium".into()
    } else if g.proxy == Some(false)
        && g.is_vpn == Some(false)
        && g.is_tor == Some(false)
        && g.is_hosting == Some(false)
    {
        "low".into()
    } else {
        "unknown".into()
    }
}

/// Optional IPQualityScore enrichment: fraud_score + proxy/vpn/tor/hosting.
/// Never fails — a missing key or a failed call just leaves the geo alone.
async fn enrich_with_ipquality(entry: Option<&ProxyEntry>, geo: &mut GeoInfo) {
    let key = settings::load()
        .map(|s| s.ip_quality_key)
        .unwrap_or_default();
    if key.trim().is_empty() || geo.ip.trim().is_empty() {
        return;
    }
    let url = format!(
        "https://ipqualityscore.com/api/json/ip/{}/{}?strictness=1&allow_public_access_points=true",
        key.trim(),
        geo.ip
    );
    let mut builder = reqwest::Client::builder()
        .timeout(std::time::Duration::from_secs(6));
    if let Some(entry) = entry {
        if let Ok(proxy) = reqwest::Proxy::all(proxy_url(entry)) {
            builder = builder.proxy(proxy);
        }
    } else {
        builder = builder.no_proxy();
    }
    let Ok(client) = builder.build() else { return };
    let Ok(resp) = client.get(url).send().await else {
        return;
    };
    let Ok(body) = resp.json::<serde_json::Value>().await else {
        return;
    };
    if body.get("success").and_then(|v| v.as_bool()) != Some(true) {
        return;
    }
    geo.fraud_score = body.get("fraud_score").and_then(|v| v.as_u64()).map(|v| v as u32);
    geo.proxy = body.get("proxy").and_then(|v| v.as_bool());
    geo.is_vpn = body.get("vpn").and_then(|v| v.as_bool());
    geo.is_tor = body.get("tor").and_then(|v| v.as_bool());
    geo.is_hosting = body.get("hosting").and_then(|v| v.as_bool());
    let t = body.get("proxy_type").and_then(|v| v.as_str()).unwrap_or("").to_string();
    if !t.is_empty() {
        geo.proxy_type = Some(t);
    }
}

/// Map ISO-3166 alpha-2 to BCP-47 locale (coarse).
pub fn country_to_locale(cc: &str) -> &'static str {
    match cc.to_ascii_uppercase().as_str() {
        "US" => "en-US",
        "GB" | "UK" => "en-GB",
        "CA" => "en-CA",
        "AU" => "en-AU",
        "NZ" => "en-NZ",
        "IE" => "en-IE",
        "ZA" => "en-ZA",
        "IN" => "en-IN",
        "DE" => "de-DE",
        "AT" => "de-AT",
        "CH" => "de-CH",
        "FR" => "fr-FR",
        "BE" => "fr-BE",
        "ES" => "es-ES",
        "MX" => "es-MX",
        "AR" => "es-AR",
        "CO" => "es-CO",
        "CL" => "es-CL",
        "IT" => "it-IT",
        "NL" => "nl-NL",
        "PL" => "pl-PL",
        "BR" => "pt-BR",
        "PT" => "pt-PT",
        "RO" => "ro-RO",
        "RU" => "ru-RU",
        "BY" => "be-BY",
        "UA" => "uk-UA",
        "TR" => "tr-TR",
        "GR" => "el-GR",
        "CZ" => "cs-CZ",
        "SK" => "sk-SK",
        "HU" => "hu-HU",
        "SE" => "sv-SE",
        "FI" => "fi-FI",
        "NO" => "nb-NO",
        "DK" => "da-DK",
        "BG" => "bg-BG",
        "HR" => "hr-HR",
        "SI" => "sl-SI",
        "RS" => "sr-RS",
        "IL" => "he-IL",
        "SA" | "AE" | "EG" => "ar-SA",
        "ID" => "id-ID",
        "MY" => "ms-MY",
        "PH" => "fil-PH",
        "VN" => "vi-VN",
        "TH" => "th-TH",
        "CN" => "zh-CN",
        "HK" => "zh-HK",
        "TW" => "zh-TW",
        "JP" => "ja-JP",
        "KR" => "ko-KR",
        _ => "en-US",
    }
}

// ---- Test history ----

/// One observation of a proxy's exit state; same-IP consecutive entries collapse.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct TestSnapshot {
    pub first_seen: String,
    pub last_seen: String,
    pub ip: String,
    pub country_code: String,
    pub country: String,
    pub region: String,
    pub city: String,
    pub isp: String,
    pub timezone: String,
    pub latitude: f64,
    pub longitude: f64,
    pub tcp_ms: Option<u128>,
    pub udp_ms: Option<u128>,
    pub udp_error: Option<String>,
    pub provider: String,
    // ---- IP purity / fraud risk ----
    #[serde(default)]
    pub proxy_type: Option<String>,
    #[serde(default)]
    pub is_vpn: Option<bool>,
    #[serde(default)]
    pub is_tor: Option<bool>,
    #[serde(default)]
    pub is_hosting: Option<bool>,
    #[serde(default)]
    pub fraud_score: Option<u32>,
    /// "low" | "medium" | "high" | "unknown".
    #[serde(default)]
    pub risk: String,
}

#[derive(Debug, Default, Serialize, Deserialize)]
struct HistoryStore {
    #[serde(default)]
    by_proxy: HashMap<String, Vec<TestSnapshot>>,
}

fn history_path() -> Result<PathBuf> {
    Ok(store::config_root()?.join("proxies-history.json"))
}

fn load_history() -> Result<HistoryStore> {
    let path = history_path()?;
    if !path.exists() {
        return Ok(HistoryStore::default());
    }
    let body = fs::read_to_string(&path)?;
    store::parse_json_or_backup(&path, &body)
}

fn save_history(s: &HistoryStore) -> Result<()> {
    let body = serde_json::to_string_pretty(s)?;
    store::atomic_write(&history_path()?, body.as_bytes())?;
    Ok(())
}

/// Persist a test result; same-IP entries collapse, capped at 50 per proxy.
fn record_test(proxy_id: &str, mut snap: TestSnapshot) -> Result<TestSnapshot> {
    if proxy_id.is_empty() {
        if snap.first_seen.is_empty() {
            snap.first_seen = snap.last_seen.clone();
        }
        return Ok(snap);
    }
    let mut hs = load_history()?;
    let entries = hs.by_proxy.entry(proxy_id.into()).or_default();
    if let Some(last) = entries.last_mut() {
        if !snap.ip.is_empty() && last.ip == snap.ip {
            last.last_seen = snap.last_seen.clone();
            last.tcp_ms = snap.tcp_ms;
            last.udp_ms = snap.udp_ms;
            last.udp_error = snap.udp_error.clone();
            let out = last.clone();
            save_history(&hs)?;
            return Ok(out);
        }
    }
    if snap.first_seen.is_empty() {
        snap.first_seen = snap.last_seen.clone();
    }
    entries.push(snap.clone());
    if entries.len() > 50 {
        let drop = entries.len() - 50;
        entries.drain(..drop);
    }
    save_history(&hs)?;
    Ok(snap)
}

pub fn history(proxy_id: &str) -> Result<Vec<TestSnapshot>> {
    let hs = load_history()?;
    Ok(hs.by_proxy.get(proxy_id).cloned().unwrap_or_default())
}

pub fn latest_test(proxy_id: &str) -> Option<TestSnapshot> {
    load_history()
        .ok()
        .and_then(|hs| hs.by_proxy.get(proxy_id).and_then(|v| v.last().cloned()))
}

/// Newest snapshot that actually carries location data.
///
/// `latest_test` returns the newest entry **even when that entry is a failed
/// probe** (empty `ip` / `country_code` / `timezone`). The launcher treats a
/// snapshot as an offline fallback, so handing it an empty one means it believes
/// a fallback exists, gets `None` from the snapshot and lands on the host's real
/// timezone — the exact leak `resolve_auto_fields` warns about. Scan newest →
/// oldest for the last usable observation instead.
pub fn latest_geo_test(proxy_id: &str) -> Option<TestSnapshot> {
    load_history().ok().and_then(|hs| {
        hs.by_proxy
            .get(proxy_id)
            .and_then(|v| {
                v.iter()
                    .rev()
                    .find(|s| !s.country_code.is_empty() || !s.timezone.is_empty())
            })
            .cloned()
    })
}

/// Proxy ids that have ever produced a usable exit snapshot.
///
/// The health sweep uses this to tell "known-good but slow" exits apart from
/// "never worked" ones: residential pools routinely need 8–24 s just to dial,
/// so a single fixed ceiling either kills slow-but-alive nodes or makes dead
/// ones wait forever. One disk read covers the whole sweep.
pub fn ids_with_geo_history() -> std::collections::HashSet<String> {
    load_history()
        .map(|hs| {
            hs.by_proxy
                .into_iter()
                .filter(|(_, v)| {
                    v.iter()
                        .any(|s| !s.country_code.is_empty() || !s.timezone.is_empty())
                })
                .map(|(id, _)| id)
                .collect()
        })
        .unwrap_or_default()
}

fn unix_now() -> String {
    use std::time::{SystemTime, UNIX_EPOCH};
    let s = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0);
    format!("@{s}")
}

/// Run TCP + UDP + geo, persist into history, auto-fill country tag.
pub async fn full_test(entry: &ProxyEntry) -> Result<TestSnapshot> {
    let now = unix_now();

    let tcp_res = probe(entry).await;
    let udp_res = if matches!(entry.kind, ProxyKind::Socks5) {
        Some(probe_udp(entry).await)
    } else {
        None
    };
    let geo_res = geo_check(entry, None).await;

    // TCP failure → zero geo so snapshot reads "Failed, no IP".
    let tcp_failed = tcp_res.is_err();
    let (ip, country_code, country, region, city, isp, tz, lat, lng, provider) =
        chain_geo_fields(&geo_res, tcp_failed);
    let (proxy_type, is_vpn, is_tor, is_hosting, fraud_score, risk) =
        chain_geo_purity(&geo_res);

    let snap = TestSnapshot {
        first_seen: String::new(),
        last_seen: now,
        ip,
        country_code,
        country,
        region,
        city,
        isp,
        timezone: tz,
        latitude: lat,
        longitude: lng,
        tcp_ms: tcp_res.ok(),
        udp_ms: udp_res
            .as_ref()
            .and_then(|r| r.as_ref().ok().copied()),
        udp_error: udp_res
            .as_ref()
            .and_then(|r| r.as_ref().err().map(|e| e.to_string())),
        provider,
        proxy_type,
        is_vpn,
        is_tor,
        is_hosting,
        fraud_score,
        risk,
    };

    finish_record(entry, snap)
}

/// Full test for a chained proxy (prepend from Settings → Network + this
/// entry): TCP + geo measured through the whole chain via a throwaway
/// loopback forwarder. Chain mode has no UDP relay yet, so udp stays empty
/// and the launcher forces QUIC off for the window.
pub async fn full_test_chain(
    entry: &ProxyEntry,
    upstream: &settings::UpstreamProxy,
) -> Result<TestSnapshot> {
    let now = unix_now();

    let chain = crate::chain::start(upstream, entry)
        .await
        .map_err(|e| anyhow::anyhow!("chain forwarder failed: {e}"))?;
    let local = ProxyEntry {
        id: entry.id.clone(),
        name: entry.name.clone(),
        kind: ProxyKind::Socks5,
        host: "127.0.0.1".into(),
        port: chain.port,
        username: String::new(),
        password: String::new(),
        country: entry.country.clone(),
        notes: entry.notes.clone(),
        cipher: String::new(),
        use_upstream: false,
        source_id: String::new(),
    };
    let tcp_res = probe(&local).await;
    let geo_res = geo_check(&local, None).await;
    chain.stop();

    let tcp_failed = tcp_res.is_err();
    let (ip, country_code, country, region, city, isp, tz, lat, lng, provider) =
        chain_geo_fields(&geo_res, tcp_failed);
    let (proxy_type, is_vpn, is_tor, is_hosting, fraud_score, risk) =
        chain_geo_purity(&geo_res);

    let snap = TestSnapshot {
        first_seen: String::new(),
        last_seen: now,
        ip,
        country_code,
        country,
        region,
        city,
        isp,
        timezone: tz,
        latitude: lat,
        longitude: lng,
        tcp_ms: tcp_res.ok(),
        udp_ms: None,
        udp_error: Some("chain mode: UDP relay not supported".into()),
        provider,
        proxy_type,
        is_vpn,
        is_tor,
        is_hosting,
        fraud_score,
        risk,
    };

    finish_record(entry, snap)
}

/// Shared destructure of a geo result, zeroing fields when TCP failed.
fn chain_geo_fields(
    geo_res: &Result<GeoInfo>,
    tcp_failed: bool,
) -> (String, String, String, String, String, String, String, f64, f64, String) {
    match (geo_res, tcp_failed) {
        (Ok(g), false) => (
            g.ip.clone(), g.country_code.clone(), g.country.clone(),
            g.region.clone(), g.city.clone(), g.isp.clone(),
            g.timezone.clone(), g.latitude, g.longitude, g.provider.clone(),
        ),
        _ => (String::new(), String::new(), String::new(),
              String::new(), String::new(), String::new(),
              String::new(), 0.0, 0.0, String::new()),
    }
}

/// Purity/fraud fields carried from a geo result into a TestSnapshot.
fn chain_geo_purity(
    geo_res: &Result<GeoInfo>,
) -> (Option<String>, Option<bool>, Option<bool>, Option<bool>, Option<u32>, String) {
    match geo_res {
        Ok(g) => (
            g.proxy_type.clone(),
            g.is_vpn,
            g.is_tor,
            g.is_hosting,
            g.fraud_score,
            g.risk.clone(),
        ),
        Err(_) => (None, None, None, None, None, String::new()),
    }
}

/// Persist a snapshot into history and backfill the entry country tag.
fn finish_record(entry: &ProxyEntry, snap: TestSnapshot) -> Result<TestSnapshot> {
    let recorded = record_test(&entry.id, snap)?;

    // Backfill empty country tag on the stored entry.
    if !recorded.country_code.is_empty() {
        let mut store_data = load()?;
        if let Some(p) = store_data.proxies.iter_mut().find(|p| p.id == entry.id) {
            if p.country.is_empty() || p.country == "—" {
                p.country = recorded.country_code.clone();
                save(&store_data)?;
            }
        }
    }

    Ok(recorded)
}

/// Fallback country → IANA timezone for providers that omit timezone.
pub fn country_to_timezone(cc: &str) -> &'static str {
    match cc.to_ascii_uppercase().as_str() {
        "US" => "America/New_York",
        "CA" => "America/Toronto",
        "GB" | "UK" => "Europe/London",
        "DE" => "Europe/Berlin",
        "FR" => "Europe/Paris",
        "ES" => "Europe/Madrid",
        "IT" => "Europe/Rome",
        "NL" => "Europe/Amsterdam",
        "PL" => "Europe/Warsaw",
        "PT" => "Europe/Lisbon",
        "RO" => "Europe/Bucharest",
        "RU" => "Europe/Moscow",
        "UA" => "Europe/Kyiv",
        "TR" => "Europe/Istanbul",
        "GR" => "Europe/Athens",
        "CZ" => "Europe/Prague",
        "HU" => "Europe/Budapest",
        "SE" => "Europe/Stockholm",
        "FI" => "Europe/Helsinki",
        "NO" => "Europe/Oslo",
        "DK" => "Europe/Copenhagen",
        "CH" => "Europe/Zurich",
        "AT" => "Europe/Vienna",
        "BR" => "America/Sao_Paulo",
        "AR" => "America/Argentina/Buenos_Aires",
        "MX" => "America/Mexico_City",
        "AU" => "Australia/Sydney",
        "NZ" => "Pacific/Auckland",
        "IN" => "Asia/Kolkata",
        "ID" => "Asia/Jakarta",
        "MY" => "Asia/Kuala_Lumpur",
        "SG" => "Asia/Singapore",
        "TH" => "Asia/Bangkok",
        "VN" => "Asia/Ho_Chi_Minh",
        "CN" => "Asia/Shanghai",
        "HK" => "Asia/Hong_Kong",
        "TW" => "Asia/Taipei",
        "JP" => "Asia/Tokyo",
        "KR" => "Asia/Seoul",
        "IL" => "Asia/Jerusalem",
        "SA" => "Asia/Riyadh",
        "AE" => "Asia/Dubai",
        _ => "UTC",
    }
}


#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn socks5h_alias_parses_as_socks5() {
        let p = parse_one("socks5h://127.0.0.1:10809", &ProxyKind::Socks5)
            .expect("socks5h:// must parse");
        assert_eq!(p.kind, ProxyKind::Socks5);
        assert_eq!(p.host, "127.0.0.1");
        assert_eq!(p.port, 10809);
        assert!(p.username.is_empty());
        assert!(p.password.is_empty());
    }

    #[test]
    fn socks5h_with_credentials_parses() {
        let p = parse_one("socks5h://user:pass@proxy.example.com:1080", &ProxyKind::Socks5)
            .expect("socks5h:// with credentials must parse");
        assert_eq!(p.kind, ProxyKind::Socks5);
        assert_eq!(p.host, "proxy.example.com");
        assert_eq!(p.port, 1080);
        assert_eq!(p.username, "user");
        assert_eq!(p.password, "pass");
    }

    #[test]
    fn parse_bulk_keeps_socks5h_lines() {
        let out = parse_bulk(
            "socks5://1.2.3.4:1080\nsocks5h://5.6.7.8:1081 # country=US\n",
            ProxyKind::Socks5,
        );
        assert_eq!(out.len(), 2, "socks5h lines must not be dropped");
        assert_eq!(out[1].host, "5.6.7.8");
        assert_eq!(out[1].port, 1081);
        assert_eq!(out[1].country, "US");
    }
}


