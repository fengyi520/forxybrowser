// Proxy subscription sources (代理订阅源).
//
// A subscription is a URL — or a pasted body — that yields a list of proxy
// nodes. Refreshing one diffs the freshly parsed nodes against what is already
// stored, so a node that disappears upstream is retired here too. The
// subscription is the source of truth **only** for the nodes that carry its
// id: everything hand-added, or owned by another subscription, is left alone.
//
// Accepted bodies, in the shapes providers actually serve:
//   plain     `host:port[:user:pass]` / `scheme://user:pass@host:port`, one per line
//   base64    a base64 blob wrapping any of the other formats
//   clash     a Clash / mihomo config; the `proxies:` list is read
//   share     vmess:// vless:// trojan:// ss:// hysteria2:// anytls:// links
//
// Only http / https / socks5 nodes, and Shadowsocks (`ss`) nodes with a
// supported AEAD cipher, become usable proxies. The launcher hands Chromium a
// single `--proxy-server` value; SS is bridged through a loopback SOCKS5 relay
// (`ss.rs`) so Chromium never sees the encrypted protocol directly. Other
// encrypted protocols (vmess / trojan / hysteria / …) would need a local relay
// this build does not ship, so those nodes are counted and reported
// per-protocol instead of being silently dropped, so "0 usable" on a
// subscription is explained rather than mysterious.

use anyhow::{Context, Result};
use base64::Engine as _;
use serde::{Deserialize, Serialize};
use std::collections::HashSet;
use std::path::PathBuf;
use std::time::Duration;

use crate::proxy::{ProxyEntry, ProxyKind};
use crate::store;

/// How to read a subscription body. `Auto` sniffs the body and is what the
/// UI defaults to; the others force a reader when sniffing guesses wrong.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SubFormat {
    Auto,
    Plain,
    Base64,
    Clash,
    Share,
}

impl Default for SubFormat {
    fn default() -> Self {
        SubFormat::Auto
    }
}

impl SubFormat {
    pub fn as_str(&self) -> &'static str {
        match self {
            SubFormat::Auto => "auto",
            SubFormat::Plain => "plain",
            SubFormat::Base64 => "base64",
            SubFormat::Clash => "clash",
            SubFormat::Share => "share",
        }
    }
}

/// A node that was understood but cannot be used, with the reason why. Kept on
/// the subscription so the UI can explain an import that produced nothing.
#[derive(Debug, Clone, Serialize, Deserialize, Default)]
pub struct SkippedNode {
    /// Protocol as written upstream: "vmess", "ss", "hysteria2", …
    pub scheme: String,
    pub name: String,
    /// Stable identifier the UI renders in the user's language:
    /// "unsupported" | "malformed" | "unmatched".
    #[serde(default)]
    pub code: String,
    /// Positional arguments for `code`, in template order.
    #[serde(default)]
    pub params: Vec<String>,
    /// English rendering, kept for logs and for callers without a translator.
    pub reason: String,
}

impl SkippedNode {
    fn unsupported(scheme: &str, name: &str) -> Self {
        Self {
            scheme: scheme.to_string(),
            name: name.to_string(),
            code: "unsupported".into(),
            params: vec![scheme.to_string()],
            reason: format!(
                "{scheme} needs a local protocol relay (xray / sing-box) to reach the browser; \
                 this build only launches http, https and socks5 exits"
            ),
        }
    }

    fn malformed(scheme: &str, name: &str, what: &str) -> Self {
        Self {
            scheme: scheme.to_string(),
            name: name.to_string(),
            code: "malformed".into(),
            params: vec![scheme.to_string(), what.to_string()],
            reason: format!("malformed {scheme} node: {what}"),
        }
    }

    /// A whole body that matched no reader at all — the count is the point.
    fn unmatched(lines: usize) -> Self {
        Self {
            scheme: "line".into(),
            name: String::new(),
            code: "unmatched".into(),
            params: vec![lines.to_string()],
            reason: format!("{lines} line(s) did not match any known proxy format"),
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct Subscription {
    pub id: String,
    pub name: String,
    /// Remote source. Empty when the nodes were pasted rather than fetched.
    pub url: String,
    /// Pasted body, used when `url` is empty. Kept so a pasted source can be
    /// re-parsed (after switching `format`) without asking for it again.
    pub body: String,
    pub format: SubFormat,
    pub enabled: bool,
    /// Seconds between automatic refreshes; 0 means refresh by hand only.
    pub interval_secs: u64,
    pub user_agent: String,
    pub last_refresh_at: Option<String>,
    /// "never" | "ok" | "error"
    pub last_status: String,
    pub last_error: String,
    pub last_added: usize,
    pub last_updated: usize,
    pub last_removed: usize,
    /// Nodes parsed on the last refresh, usable or not.
    pub node_count: usize,
    pub usable_count: usize,
    pub skipped: Vec<SkippedNode>,
    pub created_at: String,
}

impl Default for Subscription {
    fn default() -> Self {
        Self {
            id: String::new(),
            name: String::new(),
            url: String::new(),
            body: String::new(),
            format: SubFormat::Auto,
            enabled: true,
            interval_secs: 0,
            user_agent: String::new(),
            last_refresh_at: None,
            last_status: "never".into(),
            last_error: String::new(),
            last_added: 0,
            last_updated: 0,
            last_removed: 0,
            node_count: 0,
            usable_count: 0,
            skipped: Vec::new(),
            created_at: now(),
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
pub struct SubStore {
    pub subscriptions: Vec<Subscription>,
}

/// What one refresh changed. Mirrored to the UI so a refresh reports numbers
/// instead of a bare "done".
#[derive(Debug, Clone, Serialize, Deserialize, Default)]
pub struct RefreshSummary {
    pub source_id: String,
    pub name: String,
    pub added: usize,
    pub updated: usize,
    pub removed: usize,
    pub usable: usize,
    pub skipped: usize,
    /// Protocol → count, for the skipped nodes only.
    pub skipped_by_scheme: Vec<(String, usize)>,
    pub error: Option<String>,
}

// ---- storage ----

pub fn path() -> Result<PathBuf> {
    Ok(store::config_root()?.join("proxy_subs.json"))
}

fn load() -> Result<SubStore> {
    let p = path()?;
    if !p.exists() {
        return Ok(SubStore::default());
    }
    let body = crate::vault::read_text(&p)
        .or_else(|_| std::fs::read_to_string(&p))
        .unwrap_or_default();
    store::parse_json_or_backup(&p, &body)
}

fn save(s: &SubStore) -> Result<()> {
    let body = serde_json::to_string_pretty(s)?;
    crate::vault::write_text(&path()?, &body)?;
    Ok(())
}

pub fn list() -> Result<Vec<Subscription>> {
    let mut st = load()?;
    st.subscriptions.sort_by(|a, b| a.name.cmp(&b.name));
    Ok(st.subscriptions)
}

pub fn get(id: &str) -> Result<Option<Subscription>> {
    Ok(load()?.subscriptions.into_iter().find(|s| s.id == id))
}

pub fn save_entry(mut sub: Subscription) -> Result<Subscription> {
    if sub.name.trim().is_empty() {
        sub.name = if sub.url.is_empty() {
            "Pasted nodes".to_string()
        } else {
            sub.url.clone()
        };
    }
    let mut st = load()?;
    if sub.id.is_empty() {
        sub.id = uuid::Uuid::new_v4().simple().to_string();
        sub.created_at = now();
        st.subscriptions.push(sub.clone());
    } else if let Some(slot) = st.subscriptions.iter_mut().find(|s| s.id == sub.id) {
        // Preserve the fields produced by a refresh: the editor does not send
        // them back, and a save from the UI must not wipe the last result.
        // `save_runtime_state` is the writer for those.
        sub.created_at = slot.created_at.clone();
        sub.last_refresh_at = slot.last_refresh_at.clone();
        sub.last_status = slot.last_status.clone();
        sub.last_error = slot.last_error.clone();
        sub.last_added = slot.last_added;
        sub.last_updated = slot.last_updated;
        sub.last_removed = slot.last_removed;
        sub.node_count = slot.node_count;
        sub.usable_count = slot.usable_count;
        sub.skipped = slot.skipped.clone();
        *slot = sub.clone();
    } else {
        st.subscriptions.push(sub.clone());
    }
    save(&st)?;
    Ok(sub)
}

/// Write back what a refresh produced: the cached body plus the result fields
/// `save_entry` deliberately leaves alone. Kept separate so the two writers do
/// not fight over the same record.
fn save_runtime_state(sub: &Subscription) -> Result<()> {
    let mut st = load()?;
    let Some(slot) = st.subscriptions.iter_mut().find(|s| s.id == sub.id) else {
        return Ok(());
    };
    slot.body = sub.body.clone();
    slot.last_refresh_at = sub.last_refresh_at.clone();
    slot.last_status = sub.last_status.clone();
    slot.last_error = sub.last_error.clone();
    slot.last_added = sub.last_added;
    slot.last_updated = sub.last_updated;
    slot.last_removed = sub.last_removed;
    slot.node_count = sub.node_count;
    slot.usable_count = sub.usable_count;
    slot.skipped = sub.skipped.clone();
    save(&st)
}

/// Delete a subscription and retire the proxies it owns. Returns how many
/// proxies went with it, so the UI can say so before the user commits.
pub fn delete(id: &str) -> Result<usize> {
    let mut st = load()?;
    st.subscriptions.retain(|s| s.id != id);
    save(&st)?;
    let mut ps = crate::proxy::load()?;
    let before = ps.proxies.len();
    ps.proxies.retain(|p| p.source_id != id);
    let removed = before - ps.proxies.len();
    if removed > 0 {
        crate::proxy::replace_all(ps.proxies)?;
    }
    Ok(removed)
}

/// How many proxies a subscription currently owns, for the delete confirmation.
pub fn owned_count(id: &str) -> usize {
    crate::proxy::list()
        .map(|l| l.iter().filter(|p| p.source_id == id).count())
        .unwrap_or(0)
}

// ---- body acquisition ----

/// Fetch a subscription body. Direct connection on purpose: the subscription
/// usually has to be reachable *before* any proxy exists to reach it through.
async fn fetch(url: &str, user_agent: &str) -> Result<String> {
    let ua = if user_agent.trim().is_empty() {
        "clash-verge/v1.5.0"
    } else {
        user_agent.trim()
    };
    let client = reqwest::Client::builder()
        .timeout(Duration::from_secs(30))
        .user_agent(ua)
        .build()
        .context("build http client")?;
    let resp = client.get(url).send().await.context("request failed")?;
    let status = resp.status();
    let text = resp.text().await.context("read body")?;
    if !status.is_success() {
        anyhow::bail!("HTTP {} from subscription", status.as_u16());
    }
    if text.trim().is_empty() {
        anyhow::bail!("subscription returned an empty body");
    }
    Ok(text)
}

// ---- format sniffing ----

/// Base64 alphabet check; tolerates the newlines and missing padding that
/// providers emit. Also rejects anything short enough to be a plain line.
fn looks_like_base64(body: &str) -> bool {
    let compact: String = body.chars().filter(|c| !c.is_whitespace()).collect();
    if compact.len() < 24 {
        return false;
    }
    if !compact
        .chars()
        .all(|c| c.is_ascii_alphanumeric() || c == '+' || c == '/' || c == '=' || c == '-' || c == '_')
    {
        return false;
    }
    decode_base64(&compact).is_some()
}

/// Decode standard or URL-safe base64, with or without padding.
pub fn decode_base64(s: &str) -> Option<String> {
    let compact: String = s.chars().filter(|c| !c.is_whitespace()).collect();
    let padded = match compact.len() % 4 {
        0 => compact.clone(),
        2 => format!("{compact}=="),
        3 => format!("{compact}="),
        _ => return None,
    };
    for engine in [
        &base64::engine::general_purpose::STANDARD,
        &base64::engine::general_purpose::URL_SAFE,
    ] {
        if let Ok(bytes) = engine.decode(padded.as_bytes()) {
            if let Ok(text) = String::from_utf8(bytes) {
                return Some(text);
            }
        }
    }
    None
}

/// Parse a `ss://` Shadowsocks share link into a usable `Ss` entry.
///
/// Two on-the-wire shapes exist:
///  - SIP002: `ss://<base64url(method:password)>@host:port#name`, or the same
///    with the userinfo written plainly (`method:password`) and percent-encoded.
///  - legacy: `ss://<base64(method:password@host:port)>#name`.
///
/// Returns `Ok(None)` when the node is well-formed but uses a cipher this build
/// does not implement (so the caller reports it as unsupported, not dropped).
/// Returns `Err(reason)` when the shape itself is malformed.
fn parse_ss_link(line: &str) -> Result<Option<ProxyEntry>, String> {
    let body = line
        .split_once("://")
        .map(|(_, r)| r)
        .ok_or_else(|| "missing scheme".to_string())?;
    // Drop the `#name` fragment before parsing.
    let (body, name_part) = match body.split_once('#') {
        Some((b, n)) => (b, percent_decode(n.trim())),
        None => (body, String::new()),
    };
    // Strip any trailing `/?plugin=` (plugins are unsupported; we keep the core).
    let body = body.split("/?").next().unwrap_or(body).trim();
    let body = body.split("?").next().unwrap_or(body).trim();

    // Try SIP002 first: `userinfo@host:port`.
    let (method, password, host, port) = if let Some((userinfo, hostport)) = body.rsplit_once('@') {
        // userinfo is either base64(method:password) or plain method:password.
        let decoded = decode_base64(userinfo).unwrap_or_else(|| percent_decode(userinfo));
        let (m, p) = decoded
            .split_once(':')
            .ok_or_else(|| "userinfo is not method:password".to_string())?;
        let (h, po) = split_host_port(hostport)?;
        (m.to_string(), p.to_string(), h, po)
    } else {
        // Legacy whole-blob base64: method:password@host:port
        let decoded =
            decode_base64(body).ok_or_else(|| "not base64 and no userinfo".to_string())?;
        let (userinfo, hostport) = decoded
            .rsplit_once('@')
            .ok_or_else(|| "decoded payload has no @".to_string())?;
        let (m, p) = userinfo
            .split_once(':')
            .ok_or_else(|| "decoded userinfo is not method:password".to_string())?;
        let (h, po) = split_host_port(hostport)?;
        (m.to_string(), p.to_string(), h, po)
    };

    // Only AEAD ciphers this build implements become usable entries.
    if crate::ss::Cipher::from_method(&method).is_none() {
        return Ok(None);
    }
    let name = if name_part.is_empty() {
        format!("{host}:{port}")
    } else {
        name_part
    };
    Ok(Some(ProxyEntry {
        id: uuid::Uuid::new_v4().to_string(),
        name,
        kind: ProxyKind::Ss,
        host,
        port,
        username: String::new(),
        password,
        country: String::new(),
        notes: String::new(),
        cipher: method,
        use_upstream: false,
        source_id: String::new(),
    }))
}

/// Split `host:port` handling `[ipv6]:port`. Returns (host, port).
fn split_host_port(s: &str) -> Result<(String, u16), String> {
    let s = s.trim();
    let (host, port_s) = if let Some(rest) = s.strip_prefix('[') {
        let (h, after) = rest
            .split_once(']')
            .ok_or_else(|| "unterminated ipv6".to_string())?;
        let port = after
            .strip_prefix(':')
            .ok_or_else(|| "ipv6 missing port".to_string())?;
        (h.to_string(), port.to_string())
    } else {
        let (h, p) = s
            .rsplit_once(':')
            .ok_or_else(|| "missing port".to_string())?;
        (h.to_string(), p.to_string())
    };
    let port = port_s
        .parse::<u16>()
        .map_err(|_| format!("port `{port_s}` is not a number"))?;
    if host.trim().is_empty() {
        return Err("empty host".to_string());
    }
    Ok((host, port))
}

/// Decide how to read a body. Clash is checked first because a Clash config is/// itself valid-looking text; base64 before plain because a base64 blob is
/// also "plain text with no scheme".
pub fn detect_format(body: &str) -> SubFormat {
    let trimmed = body.trim_start();
    if looks_like_clash(trimmed) {
        return SubFormat::Clash;
    }
    if has_share_scheme(trimmed) {
        return SubFormat::Share;
    }
    if looks_like_base64(trimmed) {
        return SubFormat::Base64;
    }
    SubFormat::Plain
}

fn has_share_scheme(text: &str) -> bool {
    const SCHEMES: [&str; 9] = [
        "vmess://",
        "vless://",
        "trojan://",
        "ss://",
        "ssr://",
        "hysteria://",
        "hysteria2://",
        "hy2://",
        "anytls://",
    ];
    text.lines()
        .take(40)
        .any(|l| SCHEMES.iter().any(|s| l.trim_start().starts_with(s)))
}

fn looks_like_clash(text: &str) -> bool {
    text.lines().take(40).any(|l| {
        let t = l.trim_end();
        t == "proxies:" || t.starts_with("proxies: ") || t == "proxy-providers:"
    })
}

// ---- parsing ----

/// Result of reading one body: the nodes we can use, and the ones we cannot.
#[derive(Debug, Default)]
pub struct ParsedSub {
    pub entries: Vec<ProxyEntry>,
    pub skipped: Vec<SkippedNode>,
}

/// Read a subscription body. `Auto` sniffs first, and falls back to trying
/// every reader when sniffing produced nothing — providers are inconsistent
/// enough that one wrong guess should not cost the user an import.
pub fn parse_body(body: &str, format: SubFormat) -> ParsedSub {
    let fmt = if format == SubFormat::Auto {
        detect_format(body)
    } else {
        format
    };

    let mut out = parse_as(body, fmt);
    if out.entries.is_empty() && out.skipped.is_empty() && format == SubFormat::Auto {
        for alt in [SubFormat::Clash, SubFormat::Share, SubFormat::Base64, SubFormat::Plain] {
            if alt == fmt {
                continue;
            }
            let candidate = parse_as(body, alt);
            if !candidate.entries.is_empty() || !candidate.skipped.is_empty() {
                out = candidate;
                break;
            }
        }
    }
    dedup_entries(&mut out.entries);
    out
}

fn parse_as(body: &str, fmt: SubFormat) -> ParsedSub {
    match fmt {
        SubFormat::Clash => parse_clash(body),
        SubFormat::Share => parse_share(body),
        SubFormat::Base64 => match decode_base64(body) {
            Some(decoded) => {
                let inner = detect_format(&decoded);
                if inner == SubFormat::Base64 {
                    // Two layers is enough; a third is a provider bug, not a format.
                    parse_plain(&decoded)
                } else {
                    parse_as(&decoded, inner)
                }
            }
            None => ParsedSub::default(),
        },
        SubFormat::Plain => parse_plain(body),
        SubFormat::Auto => {
            let inner = detect_format(body);
            parse_as(body, inner)
        }
    }
}

/// A line is only accepted as plain when it parses; the failure is reported
/// rather than dropped, because a body of 200 unparseable lines usually means
/// the provider changed the format and the user should hear about it.
fn parse_plain(body: &str) -> ParsedSub {
    let mut out = ParsedSub::default();
    let mut unparseable = 0usize;
    for raw in body.lines() {
        let line = raw.trim();
        if line.is_empty() || line.starts_with('#') || line.starts_with("//") {
            continue;
        }
        if let Some(e) = crate::proxy::parse_single(line) {
            out.entries.push(e);
        } else if has_share_scheme(line) {
            parse_share_line(line, &mut out);
        } else {
            unparseable += 1;
        }
    }
    if out.entries.is_empty() && out.skipped.is_empty() && unparseable > 0 {
        out.skipped.push(SkippedNode::unmatched(unparseable));
    }
    out
}

/// Share links, one per line.
fn parse_share(body: &str) -> ParsedSub {
    let mut out = ParsedSub::default();
    for raw in body.lines() {
        let line = raw.trim();
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        parse_share_line(line, &mut out);
    }
    out
}

fn parse_share_line(line: &str, out: &mut ParsedSub) {
    let scheme = line
        .split_once("://")
        .map(|(s, _)| s.to_ascii_lowercase())
        .unwrap_or_default();
    // `#name` is the display name on every share link format.
    let name = line
        .split_once('#')
        .map(|(_, n)| percent_decode(n.trim()))
        .unwrap_or_default();

    match scheme.as_str() {
        // The three the launcher can hand straight to Chromium.
        "http" | "https" | "socks5" | "socks5h" => {
            if let Some(e) = crate::proxy::parse_single(line) {
                out.entries.push(e);
            } else {
                out.skipped
                    .push(SkippedNode::malformed(&scheme, &name, "host/port did not parse"));
            }
        }
        "ss" => {
            // Native Shadowsocks. Parse the node fully; if the cipher is
            // unsupported the line is reported (unsupported), not dropped.
            match parse_ss_link(line) {
                Ok(Some(e)) => out.entries.push(e),
                Ok(None) => out.skipped.push(SkippedNode::unsupported("ss", &name)),
                Err(what) => out
                    .skipped
                    .push(SkippedNode::malformed("ss", &name, &what)),
            }
        }
        "vmess" | "vless" | "trojan" | "ssr" | "hysteria" | "hysteria2" | "hy2"
        | "anytls" => {
            // Shape is validated only far enough to tell "a real node of this
            // protocol" from "a stray line"; either way it is unusable here.
            let body = line.split_once("://").map(|(_, r)| r).unwrap_or("");
            if body.trim().is_empty() {
                out.skipped
                    .push(SkippedNode::malformed(&scheme, &name, "empty payload"));
            } else {
                out.skipped.push(SkippedNode::unsupported(&scheme, &name));
            }
        }
        _ => {}
    }
}

/// Minimal reader for the `proxies:` list of a Clash / mihomo config.
///
/// Deliberately not a YAML parser: subscription configs use one flat shape
/// (`- key: value` entries under the `proxies:` key), and pulling a YAML
/// dependency in for that would cost more than it buys. Both block style and
/// the inline flow style (`- {name: x, type: socks5, …}`) are handled, since
/// hand-written configs use the latter.
fn parse_clash(body: &str) -> ParsedSub {
    let mut out = ParsedSub::default();
    let mut in_block = false;
    let mut block_indent = 0usize;
    let mut item: Vec<(String, String)> = Vec::new();

    let flush = |item: &mut Vec<(String, String)>, out: &mut ParsedSub| {
        if item.is_empty() {
            return;
        }
        let take = |item: &Vec<(String, String)>, key: &str| -> String {
            item.iter()
                .find(|(k, _)| k.eq_ignore_ascii_case(key))
                .map(|(_, v)| v.clone())
                .unwrap_or_default()
        };
        let ty = take(item, "type").to_ascii_lowercase();
        let name = {
            let n = take(item, "name");
            if n.is_empty() { take(item, "server") } else { n }
        };
        let server = take(item, "server");
        let port_s = take(item, "port");

        let kind = match ty.as_str() {
            "http" => Some(ProxyKind::Http),
            "https" => Some(ProxyKind::Https),
            "socks5" | "socks5h" => Some(ProxyKind::Socks5),
            "ss" => {
                // Native Shadowsocks: usable only when the cipher is supported.
                let cipher = take(item, "cipher");
                if crate::ss::Cipher::from_method(&cipher).is_some() {
                    Some(ProxyKind::Ss)
                } else {
                    // Well-formed node, unsupported cipher → report, don't drop.
                    out.skipped
                        .push(SkippedNode::unsupported("ss", &name));
                    None
                }
            }
            "vmess" | "vless" | "trojan" | "ssr" | "hysteria" | "hysteria2" | "anytls"
            | "direct" | "reject" => {
                if ty != "direct" && ty != "reject" {
                    out.skipped.push(SkippedNode::unsupported(&ty, &name));
                }
                None
            }
            "" => {
                out.skipped
                    .push(SkippedNode::malformed("clash", &name, "no `type`"));
                None
            }
            other => {
                out.skipped.push(SkippedNode::unsupported(
                    other,
                    if name.is_empty() { other } else { &name },
                ));
                None
            }
        };
        let Some(kind) = kind else {
            item.clear();
            return;
        };
        let Ok(port) = port_s.parse::<u16>() else {
            out.skipped.push(SkippedNode::malformed(
                &ty,
                &name,
                &format!("port `{port_s}` is not a number"),
            ));
            item.clear();
            return;
        };
        if server.trim().is_empty() {
            out.skipped
                .push(SkippedNode::malformed(&ty, &name, "no `server`"));
            item.clear();
            return;
        }
        out.entries.push(ProxyEntry {
            id: uuid::Uuid::new_v4().to_string(),
            name: if name.is_empty() {
                format!("{server}:{port}")
            } else {
                name
            },
            kind,
            host: server,
            port,
            username: take(item, "username"),
            password: take(item, "password"),
            country: {
                // Clash providers commonly carry the exit country here.
                let cc = take(item, "country");
                if cc.is_empty() { take(item, "country-code") } else { cc }
            },
            notes: String::new(),
            cipher: take(item, "cipher"),
            use_upstream: false,
            source_id: String::new(),
        });
        item.clear();
    };

    for raw in body.lines() {
        let line = strip_yaml_comment(raw);
        let trimmed = line.trim();
        if trimmed.is_empty() {
            continue;
        }
        let indent = line.len() - line.trim_start().len();

        if !in_block {
            if trimmed == "proxies:" || trimmed.starts_with("proxies:") {
                in_block = true;
                block_indent = indent;
                // `proxies: []` / `proxies: null` means an empty list.
                if let Some(rest) = trimmed.strip_prefix("proxies:") {
                    let rest = rest.trim();
                    if !rest.is_empty() && rest != "[]" && rest != "null" && rest != "~" {
                        // Inline list on the key itself: parse the flow maps.
                        parse_flow_list(rest, &mut out);
                    }
                }
            }
            continue;
        }

        // A line at or left of the block indent that is not a list item ends it.
        if indent <= block_indent && !trimmed.starts_with('-') {
            in_block = false;
            continue;
        }
        if let Some(rest) = trimmed.strip_prefix('-') {
            flush(&mut item, &mut out);
            let rest = rest.trim();
            if rest.starts_with('{') {
                // Flow style: `- {name: x, type: socks5, server: h, port: 1}`
                for (k, v) in parse_flow_map(rest) {
                    item.push((k, v));
                }
                flush(&mut item, &mut out);
            } else if !rest.is_empty() {
                if let Some((k, v)) = split_kv(rest) {
                    item.push((k, v));
                }
            }
            continue;
        }
        if let Some((k, v)) = split_kv(trimmed) {
            item.push((k, v));
        }
    }
    flush(&mut item, &mut out);
    out
}

/// `proxies: [{name: a, …}, {name: b, …}]`
fn parse_flow_list(rest: &str, out: &mut ParsedSub) {
    let inner = rest.trim().trim_start_matches('[').trim_end_matches(']');
    let mut depth = 0usize;
    let mut current = String::new();
    for ch in inner.chars() {
        match ch {
            '{' => {
                depth += 1;
                current.push(ch);
            }
            '}' => {
                depth -= 1;
                current.push(ch);
                if depth == 0 {
                    let item = parse_flow_map(&current);
                    if !item.is_empty() {
                        flow_item_to_entry(&item, out);
                    }
                    current.clear();
                }
            }
            _ => current.push(ch),
        }
    }
}

fn parse_flow_map(s: &str) -> Vec<(String, String)> {
    let inner = s.trim().trim_start_matches('{').trim_end_matches('}');
    let mut out = Vec::new();
    for part in split_top_level(inner, ',') {
        if let Some((k, v)) = split_kv(part.trim()) {
            out.push((k, v));
        }
    }
    out
}

/// Split on `sep`, ignoring separators inside quotes.
fn split_top_level(s: &str, sep: char) -> Vec<String> {
    let mut out = Vec::new();
    let mut cur = String::new();
    let mut quote: Option<char> = None;
    for ch in s.chars() {
        match quote {
            Some(q) => {
                cur.push(ch);
                if ch == q {
                    quote = None;
                }
            }
            None => {
                if ch == '"' || ch == '\'' {
                    quote = Some(ch);
                    cur.push(ch);
                } else if ch == sep {
                    out.push(std::mem::take(&mut cur));
                } else {
                    cur.push(ch);
                }
            }
        }
    }
    out.push(cur);
    out
}

fn split_kv(s: &str) -> Option<(String, String)> {
    let (k, v) = s.split_once(':')?;
    let k = k.trim().to_string();
    if k.is_empty() {
        return None;
    }
    Some((k, unquote(v.trim())))
}

fn unquote(s: &str) -> String {
    let s = s.trim();
    if s.len() >= 2 {
        let bytes = s.as_bytes();
        let (first, last) = (bytes[0], bytes[s.len() - 1]);
        if (first == b'"' && last == b'"') || (first == b'\'' && last == b'\'') {
            return s[1..s.len() - 1].to_string();
        }
    }
    s.to_string()
}

/// Drop a trailing `# comment` unless the `#` sits inside quotes.
fn strip_yaml_comment(line: &str) -> &str {
    let mut quote: Option<char> = None;
    for (i, ch) in line.char_indices() {
        match quote {
            Some(q) => {
                if ch == q {
                    quote = None;
                }
            }
            None => {
                if ch == '"' || ch == '\'' {
                    quote = Some(ch);
                } else if ch == '#' && (i == 0 || line.as_bytes()[i - 1].is_ascii_whitespace()) {
                    return &line[..i];
                }
            }
        }
    }
    line
}

fn flow_item_to_entry(item: &[(String, String)], out: &mut ParsedSub) {
    // Same mapping the block reader uses; kept as a separate entry point so
    // the flow list can reuse it without exposing the closure.
    let take = |key: &str| -> String {
        item.iter()
            .find(|(k, _)| k.eq_ignore_ascii_case(key))
            .map(|(_, v)| v.clone())
            .unwrap_or_default()
    };
    let ty = take("type").to_ascii_lowercase();
    let name = {
        let n = take("name");
        if n.is_empty() { take("server") } else { n }
    };
    let server = take("server");
    let kind = match ty.as_str() {
        "http" => Some(ProxyKind::Http),
        "https" => Some(ProxyKind::Https),
        "socks5" | "socks5h" => Some(ProxyKind::Socks5),
        "ss" => {
            let cipher = take("cipher");
            if crate::ss::Cipher::from_method(&cipher).is_some() {
                Some(ProxyKind::Ss)
            } else {
                out.skipped.push(SkippedNode::unsupported("ss", &name));
                None
            }
        }
        "direct" | "reject" | "" => None,
        other => {
            out.skipped.push(SkippedNode::unsupported(other, &name));
            None
        }
    };
    let Some(kind) = kind else { return };
    let Ok(port) = take("port").parse::<u16>() else {
        out.skipped
            .push(SkippedNode::malformed(&ty, &name, "port is not a number"));
        return;
    };
    if server.trim().is_empty() {
        out.skipped
            .push(SkippedNode::malformed(&ty, &name, "no `server`"));
        return;
    }
    out.entries.push(ProxyEntry {
        id: uuid::Uuid::new_v4().to_string(),
        name: if name.is_empty() {
            format!("{server}:{port}")
        } else {
            name
        },
        kind,
        host: server,
        port,
        username: take("username"),
        password: take("password"),
        country: {
            let cc = take("country");
            if cc.is_empty() { take("country-code") } else { cc }
        },
        notes: String::new(),
        cipher: take("cipher"),
        use_upstream: false,
        source_id: String::new(),
    });
}

fn dedup_entries(entries: &mut Vec<ProxyEntry>) {
    let mut seen = HashSet::new();
    entries.retain(|e| seen.insert(e.fingerprint()));
}

/// Percent-decode a share-link fragment (`#US%201` → `US 1`).
fn percent_decode(s: &str) -> String {
    let bytes = s.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%' && i + 2 < bytes.len() {
            let hex = std::str::from_utf8(&bytes[i + 1..i + 3]).unwrap_or("");
            if let Ok(b) = u8::from_str_radix(hex, 16) {
                out.push(b);
                i += 3;
                continue;
            }
        }
        out.push(bytes[i]);
        i += 1;
    }
    String::from_utf8_lossy(&out).to_string()
}

// ---- refresh ----

/// Re-read a subscription and reconcile the store with it.
///
/// Existing nodes keep their `id`, so profile bindings, pool membership and
/// test history survive a refresh; only nodes that vanished upstream are
/// removed, and only from this subscription's own slice of the store.
pub async fn refresh(id: &str) -> Result<RefreshSummary> {
    let Some(mut sub) = get(id)? else {
        anyhow::bail!("subscription not found: {id}");
    };

    let body = if !sub.url.trim().is_empty() {
        match fetch(&sub.url, &sub.user_agent).await {
            Ok(b) => b,
            Err(e) => {
                let msg = format!("{e:#}");
                sub.last_status = "error".into();
                sub.last_error = msg.clone();
                sub.last_refresh_at = Some(now());
                let _ = save_runtime_state(&sub);
                return Ok(RefreshSummary {
                    source_id: sub.id.clone(),
                    name: sub.name.clone(),
                    error: Some(msg),
                    ..Default::default()
                });
            }
        }
    } else if !sub.body.trim().is_empty() {
        sub.body.clone()
    } else {
        anyhow::bail!("subscription has neither a URL nor a pasted body");
    };

    // Cache what we fetched so switching `format` does not need the network.
    if !sub.url.trim().is_empty() {
        sub.body = body.clone();
    }

    let parsed = parse_body(&body, sub.format);
    let summary = reconcile(&mut sub, parsed)?;
    save_runtime_state(&sub)?;
    Ok(summary)
}

/// Diff parsed nodes against the store and apply. Split out from `refresh` so
/// the reconciliation is testable without a network round trip.
fn reconcile(sub: &mut Subscription, parsed: ParsedSub) -> Result<RefreshSummary> {
    let mut proxies = crate::proxy::load()?.proxies;

    let mut by_fp: std::collections::HashMap<String, usize> = std::collections::HashMap::new();
    for (i, p) in proxies.iter().enumerate() {
        by_fp.entry(p.fingerprint()).or_insert(i);
    }

    let mut wanted: HashSet<String> = HashSet::new();
    let mut added = 0usize;
    let mut updated = 0usize;

    for node in parsed.entries {
        let fp = node.fingerprint();
        wanted.insert(fp.clone());
        match by_fp.get(&fp).copied() {
            Some(idx) => {
                let existing = &mut proxies[idx];
                // Only entries this subscription already owns are rewritten.
                // A hand-added entry that happens to point at the same exit
                // stays as it is: the user named it, and a vendor rename is
                // not a reason to rewrite their pool. It is still found by
                // fingerprint, so the node is not duplicated either.
                if existing.source_id == sub.id {
                    let mut changed = false;
                    if !node.name.is_empty() && existing.name != node.name {
                        existing.name = node.name.clone();
                        changed = true;
                    }
                    if !node.password.is_empty() && existing.password != node.password {
                        existing.password = node.password.clone();
                        changed = true;
                    }
                    if !node.country.is_empty() && existing.country != node.country {
                        existing.country = node.country.clone();
                        changed = true;
                    }
                    if changed {
                        updated += 1;
                    }
                }
            }
            None => {
                let mut node = node;
                if node.id.is_empty() {
                    node.id = uuid::Uuid::new_v4().to_string();
                }
                node.source_id = sub.id.clone();
                by_fp.insert(fp, proxies.len());
                proxies.push(node);
                added += 1;
            }
        }
    }

    let before = proxies.len();
    proxies.retain(|p| p.source_id != sub.id || wanted.contains(&p.fingerprint()));
    let removed = before - proxies.len();

    if added > 0 || updated > 0 || removed > 0 {
        crate::proxy::replace_all(proxies)?;
    }

    let mut counts: std::collections::HashMap<String, usize> = std::collections::HashMap::new();
    for s in &parsed.skipped {
        *counts.entry(s.scheme.clone()).or_insert(0) += 1;
    }
    let mut skipped_by_scheme: Vec<(String, usize)> = counts.into_iter().collect();
    skipped_by_scheme.sort_by(|a, b| b.1.cmp(&a.1).then(a.0.cmp(&b.0)));

    let summary = RefreshSummary {
        source_id: sub.id.clone(),
        name: sub.name.clone(),
        added,
        updated,
        removed,
        usable: wanted.len(),
        skipped: parsed.skipped.len(),
        skipped_by_scheme,
        error: None,
    };

    sub.last_status = "ok".into();
    sub.last_error = String::new();
    sub.last_refresh_at = Some(now());
    sub.last_added = added;
    sub.last_updated = updated;
    sub.last_removed = removed;
    sub.node_count = wanted.len() + parsed.skipped.len();
    sub.usable_count = wanted.len();
    sub.skipped = parsed.skipped;
    Ok(summary)
}

/// Refresh every enabled subscription that is due. Called by the background
/// loop; returns one summary per source that was touched.
pub async fn refresh_due() -> Vec<RefreshSummary> {
    let subs = match list() {
        Ok(s) => s,
        Err(_) => return Vec::new(),
    };
    let mut out = Vec::new();
    for sub in subs {
        if !sub.enabled || sub.interval_secs == 0 {
            continue;
        }
        let due = match &sub.last_refresh_at {
            None => true,
            Some(ts) => {
                let age = seconds_since(ts).unwrap_or(u64::MAX);
                age >= sub.interval_secs
            }
        };
        if !due {
            continue;
        }
        if let Ok(s) = refresh(&sub.id).await {
            out.push(s);
        }
    }
    out
}

fn now() -> String {
    chrono::Utc::now().to_rfc3339()
}

// ---- preview ----

/// One parsed node, flattened for display. Passwords are deliberately absent:
/// a preview travels to the UI and into screenshots, and the point of the
/// screen is "are these the right exits", not the credentials.
#[derive(Debug, Clone, Serialize, Deserialize, Default)]
pub struct PreviewSample {
    pub name: String,
    pub kind: String,
    pub host: String,
    pub port: u16,
    pub username: String,
    pub country: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
pub struct PreviewResult {
    /// The reader that was actually used (after auto-detection).
    pub format: SubFormat,
    pub usable: usize,
    pub skipped: usize,
    pub skipped_by_scheme: Vec<(String, usize)>,
    /// First few usable nodes, enough to sanity-check the parse.
    pub samples: Vec<PreviewSample>,
    pub skipped_samples: Vec<SkippedNode>,
    pub error: Option<String>,
}

const PREVIEW_LIMIT: usize = 50;

/// Parse a body without touching the store. Used by the import dialog so the
/// user sees the node count and protocol mix before committing.
pub fn preview(body: &str, format: SubFormat) -> PreviewResult {
    let effective = if format == SubFormat::Auto {
        detect_format(body)
    } else {
        format
    };
    let parsed = parse_body(body, format);
    summarize(effective, parsed)
}

/// Fetch a URL and preview its body, without saving the source or its nodes.
pub async fn fetch_preview(
    url: &str,
    format: SubFormat,
    user_agent: &str,
) -> Result<PreviewResult> {
    let body = fetch(url, user_agent).await?;
    Ok(preview(&body, format))
}

fn summarize(effective: SubFormat, parsed: ParsedSub) -> PreviewResult {
    let mut counts: std::collections::HashMap<String, usize> = std::collections::HashMap::new();
    for s in &parsed.skipped {
        *counts.entry(s.scheme.clone()).or_insert(0) += 1;
    }
    let mut skipped_by_scheme: Vec<(String, usize)> = counts.into_iter().collect();
    skipped_by_scheme.sort_by(|a, b| b.1.cmp(&a.1).then(a.0.cmp(&b.0)));

    let samples = parsed
        .entries
        .iter()
        .take(PREVIEW_LIMIT)
        .map(|e| PreviewSample {
            name: e.name.clone(),
            kind: e.kind.to_string(),
            host: e.host.clone(),
            port: e.port,
            username: e.username.clone(),
            country: e.country.clone(),
        })
        .collect();
    let skipped_samples = parsed
        .skipped
        .iter()
        .take(PREVIEW_LIMIT)
        .cloned()
        .collect();

    PreviewResult {
        format: effective,
        usable: parsed.entries.len(),
        skipped: parsed.skipped.len(),
        skipped_by_scheme,
        samples,
        skipped_samples,
        error: None,
    }
}

/// Age of an RFC 3339 stamp in seconds. `None` when it does not parse.
fn seconds_since(ts: &str) -> Option<u64> {
    let t = chrono::DateTime::parse_from_rfc3339(ts).ok()?;
    let delta = chrono::Utc::now().signed_duration_since(t.with_timezone(&chrono::Utc));
    u64::try_from(delta.num_seconds()).ok()
}
