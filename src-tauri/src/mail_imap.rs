// Minimal IMAP client, sized for the one job the mailbox pool needs: list the
// newest messages in a folder and read one message's body.
//
// The app already hand-rolls its CDP client (`cdp_min.rs`) rather than pulling
// a framework in, and the same trade applies here: the surface we need is four
// commands (LOGIN, SELECT, FETCH, LOGOUT) against a read-only folder, so the
// dependency would cost more than the protocol it hides.
//
// Deliberately unsupported: STARTTLS on port 143 (every provider that still
// requires it also still offers 993), IDLE, and every write operation — a
// mailbox the pool reads must never be mutated by the pool.
//
// Response reading is literal-aware. IMAP inlines payloads after a `{N}`
// marker, so a naive line reader would splice a header block into the response
// text and then mistake a `* ` inside a body for a new untagged response. The
// reader records where each literal sat and the parser only scans the
// non-literal spans for markers.

use anyhow::{Context, Result};
use base64::Engine as _;
use std::sync::Arc;
use std::time::Duration;
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt};
use tokio::net::TcpStream;
use tokio_rustls::rustls::pki_types::ServerName;
use tokio_rustls::rustls::{ClientConfig, RootCertStore};
use tokio_rustls::TlsConnector;

use crate::mail::{ImapConfig, MailMessage};

/// Connect/command ceiling. Reading a mailbox is interactive; a bulk export
/// against a 50 GB folder is not what this is for.
const TIMEOUT: Duration = Duration::from_secs(30);

trait Stream: AsyncRead + AsyncWrite + Unpin + Send {}
impl<T: AsyncRead + AsyncWrite + Unpin + Send> Stream for T {}

/// One IMAP session. Dropped without LOGOUT on error; the server times it out.
pub struct Session {
    stream: Box<dyn Stream>,
    buf: Vec<u8>,
    tag: usize,
}

/// A response plus the byte ranges of the literal payloads it carried.
struct Response {
    text: String,
    /// Half-open `(start, end)` spans into `text` holding literal payloads.
    literals: Vec<(usize, usize)>,
}

impl Response {
    /// `* <seq> FETCH` markers that appear outside a literal, in order.
    fn fetch_markers(&self) -> Vec<usize> {
        let mut out = Vec::new();
        let bytes = self.text.as_bytes();
        let mut pos = 0usize;
        while let Some(rel) = self.text[pos..].find("* ") {
            let at = pos + rel;
            pos = at + 2;
            if self.in_literal(at) || (at > 0 && bytes[at - 1] != b'\n') {
                continue;
            }
            let rest = &self.text[at + 2..];
            let digits = rest
                .find(|c: char| !c.is_ascii_digit())
                .map(|n| &rest[..n])
                .unwrap_or(rest);
            if digits.is_empty() || !rest[digits.len()..].starts_with(" FETCH") {
                continue;
            }
            out.push(at);
        }
        out
    }

    fn in_literal(&self, at: usize) -> bool {
        self.literals.iter().any(|(s, e)| at >= *s && at < *e)
    }

    /// The literal payload inside a slice shaped `… {N}\r\n<payload>`.
    fn literal_in(slice: &str) -> Option<&str> {
        let open = slice.find('{')?;
        let close = slice[open..].find('}')? + open;
        let inner = slice[open + 1..close].trim_end_matches('+');
        let n: usize = inner.trim().parse().ok()?;
        let start = close + 1;
        let data_start = if slice[start..].starts_with("\r\n") {
            start + 2
        } else if slice[start..].starts_with('\n') {
            start + 1
        } else {
            start
        };
        slice.get(data_start..data_start + n)
    }

    /// The literal payload belonging to the response, from `from` onward.
    fn literal_after(&self, from: usize) -> Option<&str> {
        Self::literal_in(self.text.get(from..)?)
    }
}

impl Session {
    pub async fn connect(cfg: &ImapConfig) -> Result<Self> {
        let host = cfg.host.trim();
        if host.is_empty() {
            anyhow::bail!("no IMAP host configured");
        }
        let port = cfg.effective_port();
        let tcp = tokio::time::timeout(TIMEOUT, TcpStream::connect((host, port)))
            .await
            .with_context(|| format!("connecting to {host}:{port} timed out"))?
            .with_context(|| format!("cannot reach {host}:{port}"))?;
        let _ = tcp.set_nodelay(true);

        let stream: Box<dyn Stream> = if cfg.tls {
            let mut roots = RootCertStore::empty();
            roots.extend(webpki_roots::TLS_SERVER_ROOTS.iter().cloned());
            let config = ClientConfig::builder()
                .with_root_certificates(roots)
                .with_no_client_auth();
            let connector = TlsConnector::from(Arc::new(config));
            let name = ServerName::try_from(host.to_string())
                .with_context(|| format!("{host} is not a valid TLS server name"))?;
            let tls = tokio::time::timeout(TIMEOUT, connector.connect(name, tcp))
                .await
                .context("TLS handshake timed out")?
                .context("TLS handshake failed")?;
            Box::new(tls)
        } else {
            Box::new(tcp)
        };

        let mut session = Session {
            stream,
            buf: Vec::with_capacity(8192),
            tag: 0,
        };
        // The greeting is an untagged line; read exactly one.
        let greeting = session.read_response(None).await?;
        if greeting.text.starts_with("* BYE") || greeting.text.starts_with("* PREAUTH BYE") {
            anyhow::bail!(
                "server refused the connection: {}",
                first_line(&greeting.text)
            );
        }
        Ok(session)
    }

    fn next_tag(&mut self) -> String {
        self.tag += 1;
        format!("a{}", self.tag)
    }

    async fn send(&mut self, line: &str) -> Result<()> {
        let payload = format!("{line}\r\n");
        tokio::time::timeout(TIMEOUT, self.stream.write_all(payload.as_bytes()))
            .await
            .context("IMAP write timed out")??;
        tokio::time::timeout(TIMEOUT, self.stream.flush())
            .await
            .context("IMAP flush timed out")??;
        Ok(())
    }

    /// Run one command and read until its tagged completion.
    async fn command(&mut self, cmd: &str) -> Result<Response> {
        let tag = self.next_tag();
        self.send(&format!("{tag} {cmd}")).await?;
        let resp = self.read_response(Some(&tag)).await?;
        let marker = format!("{tag} ");
        let verdict = resp
            .text
            .lines()
            .find(|l| l.starts_with(&marker))
            .map(|l| l[marker.len()..].trim().to_string());
        match verdict {
            Some(v) if v.to_ascii_uppercase().starts_with("OK") => Ok(resp),
            Some(v) => anyhow::bail!("{}", clean_error(&v)),
            None => anyhow::bail!("server closed the connection mid-command"),
        }
    }

    /// Read a complete response: logical lines (with literals inlined and
    /// recorded) until the tagged completion line, or one line when `tag` is
    /// None (the greeting).
    async fn read_response(&mut self, tag: Option<&str>) -> Result<Response> {
        let mut text = String::new();
        let mut literals: Vec<(usize, usize)> = Vec::new();
        loop {
            let mark = text.len();
            self.read_line_into(&mut text, &mut literals).await?;
            let line = text[mark..].trim_end_matches(['\r', '\n']);
            match tag {
                None => return Ok(Response { text, literals }),
                Some(t) => {
                    if line.starts_with(t) && line[t.len()..].starts_with(' ') {
                        return Ok(Response { text, literals });
                    }
                }
            }
            if text.len() > 8 * 1024 * 1024 {
                anyhow::bail!("IMAP response exceeded 8 MB; refusing to buffer more");
            }
        }
    }

    /// Read one logical line, keeping on while the line ends in a literal
    /// marker (the rest of that line follows the payload).
    async fn read_line_into(
        &mut self,
        text: &mut String,
        literals: &mut Vec<(usize, usize)>,
    ) -> Result<()> {
        loop {
            let line = self.read_raw_line().await?;
            let literal_len = trailing_literal_len(&line);
            text.push_str(&line);
            let Some(n) = literal_len else {
                return Ok(());
            };
            let start = text.len();
            let data = self.read_exact(n).await?;
            // Bodies are not necessarily UTF-8; a lossy copy keeps the byte
            // offsets honest and the code extractor only wants ASCII digits.
            text.push_str(&String::from_utf8_lossy(&data));
            literals.push((start, text.len()));
        }
    }

    async fn read_raw_line(&mut self) -> Result<String> {
        loop {
            if let Some(pos) = find_crlf(&self.buf) {
                let line: Vec<u8> = self.buf.drain(..pos).collect();
                let skip = 2.min(self.buf.len());
                self.buf.drain(..skip);
                return Ok(String::from_utf8_lossy(&line).to_string());
            }
            self.fill().await?;
            if self.buf.is_empty() {
                anyhow::bail!("IMAP connection closed");
            }
        }
    }

    async fn read_exact(&mut self, n: usize) -> Result<Vec<u8>> {
        while self.buf.len() < n {
            let before = self.buf.len();
            self.fill().await?;
            if self.buf.len() == before {
                anyhow::bail!(
                    "IMAP connection closed mid-literal ({before} of {n} bytes)"
                );
            }
        }
        Ok(self.buf.drain(..n).collect())
    }

    async fn fill(&mut self) -> Result<()> {
        let mut chunk = [0u8; 8192];
        let n = tokio::time::timeout(TIMEOUT, self.stream.read(&mut chunk))
            .await
            .context("IMAP read timed out")??;
        if n > 0 {
            self.buf.extend_from_slice(&chunk[..n]);
        }
        Ok(())
    }

    /// `fallback_user` is the mailbox address: a config that leaves the login
    /// name blank still has to log in as somebody.
    pub async fn login(&mut self, cfg: &ImapConfig, fallback_user: &str) -> Result<()> {
        let user = if cfg.username.trim().is_empty() {
            fallback_user.trim()
        } else {
            cfg.username.trim()
        };
        if user.is_empty() {
            anyhow::bail!("IMAP mailbox has no username and no address to fall back on");
        }

        if !cfg.access_token.trim().is_empty() {
            let tag = self.next_tag();
            let blob = base64::engine::general_purpose::STANDARD.encode(format!(
                "user={user}\x01auth=Bearer {}\x01\x01",
                cfg.access_token.trim()
            ));
            // SASL-IR form: the initial response rides along with the command,
            // which is what every XOAUTH2 server advertises. A server without
            // it answers `+` and waits, so that case sends an empty line to
            // abort the exchange cleanly instead of hanging until timeout.
            self.send(&format!("{tag} AUTHENTICATE XOAUTH2 {blob}")).await?;
            let marker = format!("{tag} ");
            let mut verdict: Option<String> = None;
            for _ in 0..6 {
                let line = self.read_response(None).await?.text.trim().to_string();
                if line.starts_with('+') {
                    self.send("").await?;
                    continue;
                }
                if line.starts_with(&marker) {
                    verdict = Some(line[marker.len()..].to_string());
                    break;
                }
                if line.to_ascii_uppercase().starts_with("* BYE") {
                    verdict = Some(line);
                    break;
                }
            }
            match verdict {
                Some(v) if v.to_ascii_uppercase().starts_with("OK") => return Ok(()),
                Some(v) => anyhow::bail!(
                    "IMAP rejected the OAuth token at {}: {}",
                    cfg.host,
                    clean_error(&v)
                ),
                None => anyhow::bail!(
                    "IMAP server at {} did not complete XOAUTH2 (it may not support SASL-IR)",
                    cfg.host
                ),
            }
        }

        if cfg.password.is_empty() {
            anyhow::bail!("IMAP mailbox has neither a password nor an access token");
        }
        let cmd = format!("LOGIN {} {}", quote_arg(user), quote_arg(&cfg.password));
        match self.command(&cmd).await {
            Ok(_) => Ok(()),
            Err(e) => {
                // The server echoes what it was sent, so scrub the password
                // before this reaches a log or a toast.
                let msg = format!("{e:#}").replace(&cfg.password, "***");
                anyhow::bail!("IMAP login failed at {}: {msg}", cfg.host)
            }
        }
    }

    /// SELECT a folder and return its message count.
    pub async fn select(&mut self, folder: &str) -> Result<u32> {
        let resp = self.command(&format!("SELECT {}", quote_arg(folder))).await?;
        for line in resp.text.lines() {
            let upper = line.trim().to_ascii_uppercase();
            if let Some(rest) = upper.strip_prefix("* ") {
                if let Some(num) = rest.trim().strip_suffix("EXISTS") {
                    if let Ok(n) = num.trim().parse::<u32>() {
                        return Ok(n);
                    }
                }
            }
        }
        // An existing but empty folder may omit EXISTS; treat as empty.
        Ok(0)
    }

    /// The newest `limit` messages, headers only.
    ///
    /// Headers are one round trip; bodies would be one per message, so the
    /// caller fetches a body only when the subject had no code in it.
    pub async fn recent(&mut self, folder: &str, limit: usize) -> Result<Vec<MailMessage>> {
        let total = self.select(folder).await?;
        if total == 0 {
            return Ok(Vec::new());
        }
        let limit = limit.max(1).min(u32::MAX as usize) as u32;
        let lo = total.saturating_sub(limit - 1).max(1);
        let cmd = format!(
            "FETCH {lo}:{total} (UID INTERNALDATE BODY.PEEK[HEADER.FIELDS (FROM SUBJECT DATE MESSAGE-ID)])"
        );
        let resp = self.command(&cmd).await?;
        Ok(parse_fetch_headers(&resp))
    }

    /// Raw message text for one UID (the id `recent` hands out).
    pub async fn body(&mut self, uid: &str) -> Result<String> {
        let uid = uid.trim();
        if uid.is_empty() || !uid.chars().all(|c| c.is_ascii_digit()) {
            anyhow::bail!("not a message uid: {uid}");
        }
        let resp = self
            .command(&format!("UID FETCH {uid} (BODY.PEEK[])"))
            .await?;
        let at = *resp
            .fetch_markers()
            .first()
            .context("server returned no message for that uid")?;
        let raw = resp
            .literal_after(at)
            .context("server returned no body for that message")?;
        Ok(extract_text_part(raw))
    }
}

// ---- one-shot helpers ----
//
// Each call opens its own session and closes it. The pool polls on an interval
// rather than holding a connection open, so a long-lived socket would only be
// a thing to keep alive between polls — and a provider that idles a session
// out would surface as a mysterious failure later instead of a clean
// reconnect now.

async fn with_session<T, F>(cfg: &ImapConfig, fallback_user: &str, f: F) -> Result<T>
where
    F: for<'a> FnOnce(
        &'a mut Session,
    ) -> std::pin::Pin<Box<dyn std::future::Future<Output = Result<T>> + Send + 'a>>,
{
    let mut session = Session::connect(cfg).await?;
    session.login(cfg, fallback_user).await?;
    let out = f(&mut session).await;
    // Best-effort LOGOUT so the provider does not accumulate open sessions.
    let _ = session.command("LOGOUT").await;
    out
}

/// Newest `limit` messages in the configured folder.
pub async fn recent(cfg: &ImapConfig, fallback_user: &str, limit: usize) -> Result<Vec<MailMessage>> {
    let folder = cfg.effective_folder().to_string();
    with_session(cfg, fallback_user, |s| {
        Box::pin(async move { s.recent(&folder, limit).await })
    })
    .await
}

/// Read one message by UID.
pub async fn body(cfg: &ImapConfig, fallback_user: &str, uid: &str) -> Result<String> {
    let uid = uid.to_string();
    with_session(cfg, fallback_user, |s| {
        Box::pin(async move { s.body(&uid).await })
    })
    .await
}

// ---- free functions ----

fn find_crlf(buf: &[u8]) -> Option<usize> {
    buf.windows(2).position(|w| w == b"\r\n")
}

/// Length of a trailing `{N}` / `{N+}` literal marker.
fn trailing_literal_len(line: &str) -> Option<usize> {
    let line = line.trim_end();
    if !line.ends_with('}') {
        return None;
    }
    let open = line.rfind('{')?;
    line[open + 1..line.len() - 1]
        .trim_end_matches('+')
        .trim()
        .parse::<usize>()
        .ok()
}

/// IMAP quoted string. Backslash and quote are the only escapes.
fn quote_arg(s: &str) -> String {
    let escaped = s.replace('\\', "\\\\").replace('"', "\\\"");
    format!("\"{escaped}\"")
}

fn first_line(s: &str) -> String {
    s.lines().next().unwrap_or("").trim().to_string()
}

fn clean_error(v: &str) -> String {
    let v = v.trim();
    if v.chars().count() > 400 {
        format!("{}…", v.chars().take(400).collect::<String>())
    } else {
        v.to_string()
    }
}

fn parse_fetch_headers(resp: &Response) -> Vec<MailMessage> {
    let mut out = Vec::new();
    let markers = resp.fetch_markers();
    for (i, at) in markers.iter().enumerate() {
        let end = markers.get(i + 1).copied().unwrap_or(resp.text.len());
        let Some(block) = resp.text.get(*at..end) else {
            continue;
        };
        let Some(headers) = Response::literal_in(block) else {
            continue;
        };
        out.push(MailMessage {
            id: block_field(block, "UID ").unwrap_or_default(),
            from: header_value(headers, "From"),
            subject: decode_encoded_words(&header_value(headers, "Subject")),
            // Headers carry no preview: IMAP would need a second round trip
            // per message. The subject is what a subject filter matches on,
            // and the body is fetched on demand when it holds no code.
            intro: String::new(),
            received_at: parse_internal_date(&block_field(block, "INTERNALDATE ").unwrap_or_default()),
            seen: false,
            code: None,
        });
    }
    out
}

/// `UID 123` / `INTERNALDATE "01-Jan-2024 10:00:00 +0000"` inside a FETCH block.
fn block_field(block: &str, key: &str) -> Option<String> {
    let at = block.find(key)? + key.len();
    let rest = &block[at..];
    if let Some(stripped) = rest.strip_prefix('"') {
        let end = stripped.find('"')?;
        return Some(stripped[..end].to_string());
    }
    let token: String = rest
        .chars()
        .take_while(|c| !c.is_whitespace() && *c != ')')
        .collect();
    (!token.is_empty()).then_some(token)
}

/// `01-Jan-2024 10:00:00 +0000` → RFC 3339, so IMAP timestamps sort next to
/// every other provider's.
fn parse_internal_date(raw: &str) -> String {
    let raw = raw.trim();
    if raw.is_empty() {
        return String::new();
    }
    match chrono::DateTime::parse_from_str(raw, "%d-%b-%Y %H:%M:%S %z") {
        Ok(dt) => dt.to_rfc3339(),
        Err(_) => raw.to_string(),
    }
}

/// Header value, with continuation lines unfolded.
fn header_value(headers: &str, name: &str) -> String {
    let mut out: Option<String> = None;
    for raw in headers.lines() {
        let line = raw.trim_end_matches('\r');
        if (line.starts_with(' ') || line.starts_with('\t')) && out.is_some() {
            if let Some(v) = out.as_mut() {
                v.push(' ');
                v.push_str(line.trim());
            }
            continue;
        }
        if let Some((k, v)) = line.split_once(':') {
            if k.trim().eq_ignore_ascii_case(name) {
                out = Some(v.trim().to_string());
            } else if out.is_some() {
                break;
            }
        }
    }
    out.unwrap_or_default()
}

/// RFC 2047 encoded words: `=?UTF-8?B?…?=` and `=?UTF-8?Q?…?=`. Without this a
/// Chinese or accented subject arrives as base64 noise, and a subject filter
/// would silently never match the mail it was written for.
pub fn decode_encoded_words(s: &str) -> String {
    if !s.contains("=?") {
        return s.to_string();
    }
    let mut out = String::with_capacity(s.len());
    let mut i = 0usize;
    while i < s.len() {
        let Some(rel) = s[i..].find("=?") else {
            out.push_str(&s[i..]);
            break;
        };
        let start = i + rel;
        out.push_str(&s[i..start]);

        // charset?encoding?payload?=
        let after = &s[start + 2..];
        let parsed = after
            .find('?')
            .and_then(|c1| {
                let enc_rest = &after[c1 + 1..];
                enc_rest.find('?').map(|c2| (c1, enc_rest, c2))
            })
            .and_then(|(c1, enc_rest, c2)| {
                let payload_rest = &enc_rest[c2 + 1..];
                payload_rest
                    .find("?=")
                    .map(|end| (c1, enc_rest[..c2].to_ascii_uppercase(), &payload_rest[..end], end))
            });

        let Some((c1, enc, payload, end)) = parsed else {
            // Not actually an encoded word: emit `=?` and carry on scanning
            // from just after it, so a later real one is still decoded.
            out.push_str(&s[start..start + 2]);
            i = start + 2;
            continue;
        };

        let decoded = match enc.as_str() {
            "B" => base64::engine::general_purpose::STANDARD
                .decode(payload.as_bytes())
                .ok()
                .map(|b| String::from_utf8_lossy(&b).to_string()),
            // In Q encoding, `_` stands for a space.
            "Q" => Some(decode_quoted_printable(&payload.replace('_', " "))),
            _ => None,
        };
        match decoded {
            Some(d) => {
                out.push_str(&d);
                // Past start+2, the charset, `?`, the encoding, `?`, the
                // payload and `?=`.
                i = start + 2 + c1 + 1 + enc.len() + 1 + end + 2;
            }
            None => {
                // Unknown encoding: keep the text rather than lose it.
                out.push_str(&s[start..start + 2]);
                i = start + 2;
            }
        }
    }
    out
}

/// `=XX` escapes plus soft line breaks.
pub fn decode_quoted_printable(s: &str) -> String {
    let bytes = s.as_bytes();
    let mut out: Vec<u8> = Vec::with_capacity(bytes.len());
    let mut i = 0usize;
    while i < bytes.len() {
        if bytes[i] == b'=' {
            if i + 2 < bytes.len() && bytes[i + 1] == b'\r' && bytes[i + 2] == b'\n' {
                i += 3;
                continue;
            }
            if i + 1 < bytes.len() && bytes[i + 1] == b'\n' {
                i += 2;
                continue;
            }
            if i + 2 < bytes.len() {
                let hex = std::str::from_utf8(&bytes[i + 1..i + 3]).unwrap_or("");
                if let Ok(b) = u8::from_str_radix(hex, 16) {
                    out.push(b);
                    i += 3;
                    continue;
                }
            }
        }
        out.push(bytes[i]);
        i += 1;
    }
    String::from_utf8_lossy(&out).to_string()
}

/// Pull the readable text out of a raw RFC 822 message: the first text/plain
/// part, else the first text/html part stripped of tags, with the transfer
/// encoding undone either way.
///
/// A verification code is short and plain, so a full MIME implementation
/// (nested multiparts, charsets, attachments) would be overkill; what matters
/// is that the digits are not left hidden behind base64 or quoted-printable.
pub fn extract_text_part(raw: &str) -> String {
    let (head, body) = split_headers(raw);
    // Keep the raw header as well: the media type is matched case-insensitively
    // but a multipart boundary is case-SENSITIVE, so lowercasing the whole
    // header would stop the parts from being found at all.
    let content_type_raw = header_value(head, "Content-Type");
    let content_type = content_type_raw.to_ascii_lowercase();
    let encoding = header_value(head, "Content-Transfer-Encoding").to_ascii_lowercase();

    if let Some(boundary) = boundary_of(&content_type_raw) {
        let parts = split_multipart(body, &boundary);
        // Prefer text/plain over text/html: a code in the plain part is
        // already isolated from the markup that surrounds it in HTML.
        for want_html in [false, true] {
            for part in &parts {
                let (phead, pbody) = split_headers(part);
                let ptype = header_value(phead, "Content-Type").to_ascii_lowercase();
                let matches = if want_html {
                    ptype.contains("text/html")
                } else {
                    ptype.contains("text/plain")
                };
                if !matches {
                    continue;
                }
                let penc = header_value(phead, "Content-Transfer-Encoding").to_ascii_lowercase();
                let text = decode_body(pbody, &penc);
                return if ptype.contains("text/html") {
                    crate::mail::strip_html(&text)
                } else {
                    text
                };
            }
        }
        return String::new();
    }

    let text = decode_body(body, &encoding);
    if content_type.contains("text/html") {
        crate::mail::strip_html(&text)
    } else {
        text
    }
}

fn split_headers(s: &str) -> (&str, &str) {
    if let Some((h, b)) = s.split_once("\r\n\r\n") {
        return (h, b);
    }
    match s.split_once("\n\n") {
        Some((h, b)) => (h, b),
        None => (s, ""),
    }
}

fn boundary_of(content_type: &str) -> Option<String> {
    let at = content_type.find("boundary=")? + "boundary=".len();
    let rest = &content_type[at..];
    let value = if let Some(stripped) = rest.strip_prefix('"') {
        stripped.split('"').next().unwrap_or("")
    } else {
        rest.split([';', ' ', '\r', '\n']).next().unwrap_or("")
    };
    (!value.trim().is_empty()).then(|| value.trim().to_string())
}

fn split_multipart(body: &str, boundary: &str) -> Vec<String> {
    let delimiter = format!("--{boundary}");
    let mut out = Vec::new();
    let mut current = String::new();
    let mut started = false;
    for line in body.split_inclusive('\n') {
        if line.trim_end_matches(['\r', '\n']).trim_end() == delimiter {
            if started {
                out.push(std::mem::take(&mut current));
            }
            started = true;
            continue;
        }
        if started {
            current.push_str(line);
        }
    }
    if started && !current.trim().is_empty() {
        out.push(current);
    }
    out
}

fn decode_body(body: &str, encoding: &str) -> String {
    if encoding.contains("base64") {
        let compact: String = body.chars().filter(|c| !c.is_whitespace()).collect();
        return base64::engine::general_purpose::STANDARD
            .decode(compact.as_bytes())
            .ok()
            .map(|b| String::from_utf8_lossy(&b).to_string())
            .unwrap_or_else(|| body.to_string());
    }
    if encoding.contains("quoted-printable") {
        return decode_quoted_printable(body);
    }
    body.to_string()
}
