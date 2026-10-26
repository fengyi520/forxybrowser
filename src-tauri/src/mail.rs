// Mailbox pool (邮箱池).
//
// Registration and login flows need a verification code that arrives by mail,
// and a batch run needs *many* of them without a human in the loop. This
// module keeps a pool of mailboxes that a workflow can rent, wait on and
// return:
//
//   allocate  -> hand a free mailbox to an account/profile pair
//   poll      -> pull new messages and extract the code
//   wait_code -> block until a matching code shows up or the deadline passes
//   release   -> put it back for the next run
//
// Four providers, because there is no single protocol that covers the field:
//   imap    any IMAP server (Gmail, Outlook, QQ, 163, self-hosted); the
//           workhorse, see `mail_imap` for the minimal client
//   graph   Microsoft Graph, for Microsoft-hosted mailboxes reached with an
//           app registration or a refresh token instead of a password
//   temp    a disposable-address API (mail.tm shape) — no credentials, so a
//           workflow can mint an address mid-run
//   manual  no protocol at all: the code is typed or pasted in. Kept as a
//           first-class provider so a flow is not blocked on a provider the
//           user has not set up yet, and so tests can drive the pool
//
// Credentials live in the same vault-sealed file as the rest of the app
// (`mail.json`), and every log line about a mailbox goes through
// `redact_address` — a batch log with 500 real addresses in it is a liability.

use anyhow::{Context, Result};
use serde::{Deserialize, Serialize};
use std::path::PathBuf;
use std::sync::Mutex;
use std::time::Duration;

use crate::store;

// ---- model ----

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum MailProvider {
    Imap,
    Graph,
    Temp,
    Manual,
}

impl Default for MailProvider {
    fn default() -> Self {
        MailProvider::Manual
    }
}

impl MailProvider {
    pub fn as_str(&self) -> &'static str {
        match self {
            MailProvider::Imap => "imap",
            MailProvider::Graph => "graph",
            MailProvider::Temp => "temp",
            MailProvider::Manual => "manual",
        }
    }
}

/// Pool state. `InUse` is the interesting one: it means a running flow owns
/// this mailbox and another allocation must not hand it out again.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum MailStatus {
    Available,
    InUse,
    Disabled,
    Error,
}

impl Default for MailStatus {
    fn default() -> Self {
        MailStatus::Available
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
#[serde(default)]
pub struct ImapConfig {
    pub host: String,
    pub port: u16,
    /// Implicit TLS (993). Plain 143 + STARTTLS is not supported: providers
    /// that still require it also still allow 993.
    pub tls: bool,
    pub username: String,
    pub password: String,
    /// Mailbox to read; empty means INBOX.
    pub folder: String,
    /// Optional OAuth2 access token; when set it is used instead of the
    /// password, which is how Gmail/Outlook want it for app passwords to be
    /// avoided.
    pub access_token: String,
}

impl ImapConfig {
    /// Sensible port when the user has not picked one.
    pub fn effective_port(&self) -> u16 {
        if self.port != 0 {
            self.port
        } else {
            993
        }
    }

    pub fn effective_folder(&self) -> &str {
        if self.folder.trim().is_empty() {
            "INBOX"
        } else {
            self.folder.trim()
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
#[serde(default)]
pub struct GraphConfig {
    pub tenant: String,
    pub client_id: String,
    pub client_secret: String,
    /// Set for delegated (refresh-token) auth; when empty, client credentials
    /// are used, which needs an application permission on the app registration.
    pub refresh_token: String,
    /// UPN of the mailbox to read. Empty = `/me` (delegated auth only).
    pub mailbox: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
#[serde(default)]
pub struct TempConfig {
    pub base_url: String,
    pub password: String,
    /// Bearer token from the last successful login, reused while valid.
    pub token: String,
    pub account_id: String,
}

impl TempConfig {
    pub fn effective_base(&self) -> &str {
        let b = self.base_url.trim();
        if b.is_empty() {
            "https://api.mail.tm"
        } else {
            b.trim_end_matches('/')
        }
    }
}

/// The most recent code taken out of this mailbox's mail.
#[derive(Debug, Clone, Serialize, Deserialize, Default)]
pub struct MailCode {
    pub code: String,
    pub subject: String,
    pub from: String,
    pub received_at: String,
    pub message_id: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
#[serde(default)]
pub struct Mailbox {
    pub id: String,
    pub name: String,
    pub address: String,
    pub provider: MailProvider,
    pub status: MailStatus,
    pub tags: Vec<String>,
    pub notes: String,
    /// Optional regex applied before the built-in heuristics, for providers
    /// whose codes do not sit next to a keyword.
    pub code_pattern: String,
    pub assigned_account_id: Option<String>,
    pub assigned_profile_id: Option<String>,
    pub assigned_at: Option<String>,
    pub created_at: String,
    pub updated_at: String,
    pub imap: Option<ImapConfig>,
    pub graph: Option<GraphConfig>,
    pub temp: Option<TempConfig>,
    pub last_check_at: Option<String>,
    pub last_error: String,
    pub message_count: usize,
    pub last_code: Option<MailCode>,
}

impl Mailbox {
    /// Display form for logs: `a***@example.com`. Keeps enough to tell two
    /// mailboxes apart in a batch log without writing a usable address.
    pub fn redacted(&self) -> String {
        redact_address(&self.address)
    }

    fn touch(&mut self) {
        self.updated_at = now();
    }
}

/// `jane.doe@example.com` → `j***e@example.com`.
pub fn redact_address(addr: &str) -> String {
    match addr.split_once('@') {
        None => "***".into(),
        Some((local, domain)) => {
            let mut chars = local.chars();
            let head = chars.next().unwrap_or('*');
            let tail = local.chars().last().unwrap_or('*');
            if local.chars().count() <= 2 {
                format!("{head}***@{domain}")
            } else {
                format!("{head}***{tail}@{domain}")
            }
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
pub struct MailStore {
    #[serde(default)]
    pub mailboxes: Vec<Mailbox>,
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
pub struct MailStats {
    pub total: usize,
    pub available: usize,
    pub in_use: usize,
    pub disabled: usize,
    pub error: usize,
    pub by_provider: Vec<(String, usize)>,
}

// ---- storage ----

pub fn path() -> Result<PathBuf> {
    Ok(store::config_root()?.join("mail.json"))
}

fn lock() -> &'static Mutex<()> {
    static L: std::sync::OnceLock<Mutex<()>> = std::sync::OnceLock::new();
    L.get_or_init(|| Mutex::new(()))
}

fn load() -> Result<MailStore> {
    let p = path()?;
    if !p.exists() {
        return Ok(MailStore::default());
    }
    let body = crate::vault::read_text(&p)
        .or_else(|_| std::fs::read_to_string(&p))
        .unwrap_or_default();
    store::parse_json_or_backup(&p, &body)
}

fn save(s: &MailStore) -> Result<()> {
    let body = serde_json::to_string_pretty(s)?;
    crate::vault::write_text(&path()?, &body)?;
    Ok(())
}

pub fn list() -> Result<Vec<Mailbox>> {
    let mut st = load()?;
    st.mailboxes.sort_by(|a, b| a.name.cmp(&b.name));
    Ok(st.mailboxes)
}

pub fn get(id: &str) -> Result<Option<Mailbox>> {
    Ok(load()?.mailboxes.into_iter().find(|m| m.id == id))
}

pub fn save_entry(mut mbox: Mailbox) -> Result<Mailbox> {
    if mbox.address.trim().is_empty() {
        anyhow::bail!("a mailbox needs an address");
    }
    if mbox.name.trim().is_empty() {
        mbox.name = mbox.address.clone();
    }
    let _g = lock().lock().unwrap_or_else(|p| p.into_inner());
    let mut st = load()?;
    mbox.touch();
    if mbox.id.is_empty() {
        mbox.id = uuid::Uuid::new_v4().simple().to_string();
        mbox.created_at = now();
        // A duplicate address would make allocation ambiguous.
        if st
            .mailboxes
            .iter()
            .any(|m| m.address.eq_ignore_ascii_case(&mbox.address))
        {
            anyhow::bail!("{} is already in the pool", redact_address(&mbox.address));
        }
        st.mailboxes.push(mbox.clone());
    } else if let Some(slot) = st.mailboxes.iter_mut().find(|m| m.id == mbox.id) {
        mbox.created_at = slot.created_at.clone();
        // Allocation state is owned by allocate/release, not by the editor.
        mbox.status = slot.status;
        mbox.assigned_account_id = slot.assigned_account_id.clone();
        mbox.assigned_profile_id = slot.assigned_profile_id.clone();
        mbox.assigned_at = slot.assigned_at.clone();
        mbox.last_check_at = slot.last_check_at.clone();
        mbox.message_count = slot.message_count;
        mbox.last_code = slot.last_code.clone();
        *slot = mbox.clone();
    } else {
        st.mailboxes.push(mbox.clone());
    }
    save(&st)?;
    Ok(mbox)
}

pub fn delete(id: &str) -> Result<()> {
    let _g = lock().lock().unwrap_or_else(|p| p.into_inner());
    let mut st = load()?;
    st.mailboxes.retain(|m| m.id != id);
    save(&st)
}

pub fn stats() -> MailStats {
    let st = match load() {
        Ok(s) => s,
        Err(_) => return MailStats::default(),
    };
    let mut out = MailStats {
        total: st.mailboxes.len(),
        ..Default::default()
    };
    let mut by_provider: std::collections::HashMap<String, usize> = std::collections::HashMap::new();
    for m in &st.mailboxes {
        match m.status {
            MailStatus::Available => out.available += 1,
            MailStatus::InUse => out.in_use += 1,
            MailStatus::Disabled => out.disabled += 1,
            MailStatus::Error => out.error += 1,
        }
        *by_provider.entry(m.provider.as_str().to_string()).or_insert(0) += 1;
    }
    let mut pairs: Vec<(String, usize)> = by_provider.into_iter().collect();
    pairs.sort_by(|a, b| b.1.cmp(&a.1).then(a.0.cmp(&b.0)));
    out.by_provider = pairs;
    out
}

fn update<F: FnOnce(&mut Mailbox)>(id: &str, f: F) -> Result<Mailbox> {
    let _g = lock().lock().unwrap_or_else(|p| p.into_inner());
    let mut st = load()?;
    let Some(slot) = st.mailboxes.iter_mut().find(|m| m.id == id) else {
        anyhow::bail!("mailbox not found: {id}");
    };
    f(slot);
    slot.touch();
    let out = slot.clone();
    save(&st)?;
    Ok(out)
}

// ---- pool allocation ----

/// Hand a mailbox to an account/profile pair.
///
/// `wanted` picks a specific mailbox; otherwise the first available one is
/// taken (oldest-created first, so a fresh batch drains the pool in a stable
/// order instead of randomly reusing the newest address).
pub fn allocate(
    wanted: Option<&str>,
    account_id: Option<&str>,
    profile_id: Option<&str>,
) -> Result<Mailbox> {
    let _g = lock().lock().unwrap_or_else(|p| p.into_inner());
    let mut st = load()?;
    let candidates: Vec<usize> = st
        .mailboxes
        .iter()
        .enumerate()
        .filter(|(_, m)| match wanted {
            // Asking for one by id does not make it free: a rented mailbox must
            // not be double-booked just because the caller named it.
            Some(id) => m.id == id && m.status == MailStatus::Available,
            // Auto-allocation skips manual mailboxes: those are a debugging aid
            // the user drives by hand, not pool inventory.
            None => m.status == MailStatus::Available && m.provider != MailProvider::Manual,
        })
        .map(|(i, _)| i)
        .collect();

    let Some(&idx) = candidates.first() else {
        match wanted {
            Some(id) => anyhow::bail!(
                "mailbox {id} cannot be allocated (in use, disabled, or missing)"
            ),
            None => anyhow::bail!(
                "the mailbox pool has no available address ({} in use, {} disabled)",
                st.mailboxes.iter().filter(|m| m.status == MailStatus::InUse).count(),
                st.mailboxes.iter().filter(|m| m.status == MailStatus::Disabled).count()
            ),
        };
    };

    let mbox = &mut st.mailboxes[idx];
    mbox.status = MailStatus::InUse;
    mbox.assigned_account_id = account_id.map(|s| s.to_string());
    mbox.assigned_profile_id = profile_id.map(|s| s.to_string());
    mbox.assigned_at = Some(now());
    mbox.touch();
    let out = mbox.clone();
    save(&st)?;
    Ok(out)
}

/// Return a mailbox to the pool. Its message history is kept so a later run
/// can still see the code that arrived during the previous one.
pub fn release(id: &str) -> Result<Mailbox> {
    update(id, |m| {
        m.status = MailStatus::Available;
        m.assigned_account_id = None;
        m.assigned_profile_id = None;
        m.assigned_at = None;
    })
}

/// Release every mailbox held by an account (called when a run ends).
pub fn release_account(account_id: &str) -> Result<usize> {
    let _g = lock().lock().unwrap_or_else(|p| p.into_inner());
    let mut st = load()?;
    let mut n = 0usize;
    for m in st.mailboxes.iter_mut() {
        if m.assigned_account_id.as_deref() == Some(account_id) {
            m.status = MailStatus::Available;
            m.assigned_account_id = None;
            m.assigned_profile_id = None;
            m.assigned_at = None;
            m.touch();
            n += 1;
        }
    }
    if n > 0 {
        save(&st)?;
    }
    Ok(n)
}

/// Return every rented mailbox to the pool (the "reset the batch" action).
pub fn release_all() -> Result<usize> {
    let _g = lock().lock().unwrap_or_else(|p| p.into_inner());
    let mut st = load()?;
    let mut n = 0usize;
    for m in st.mailboxes.iter_mut() {
        if m.status == MailStatus::InUse {
            m.status = MailStatus::Available;
            m.assigned_account_id = None;
            m.assigned_profile_id = None;
            m.assigned_at = None;
            m.touch();
            n += 1;
        }
    }
    if n > 0 {
        save(&st)?;
    }
    Ok(n)
}

/// Mailboxes an account currently holds.
pub fn held_by_account(account_id: &str) -> Vec<Mailbox> {
    load()
        .map(|s| {
            s.mailboxes
                .into_iter()
                .filter(|m| m.assigned_account_id.as_deref() == Some(account_id))
                .collect()
        })
        .unwrap_or_default()
}

// ---- messages ----

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
#[serde(default)]
pub struct MailMessage {
    /// Provider-side id, stable enough to dedup within a mailbox.
    pub id: String,
    pub from: String,
    pub subject: String,
    /// Short preview; the full body is fetched separately.
    pub intro: String,
    pub received_at: String,
    pub seen: bool,
    /// Extracted code, when one was found in this message.
    pub code: Option<String>,
}

/// Newest-first, capped so a long-lived mailbox does not stream hundreds of
/// rows into the UI.
pub async fn messages(id: &str, limit: usize) -> Result<Vec<MailMessage>> {
    let mbox = get(id)?.context("mailbox not found")?;
    let limit = limit.clamp(1, 200);
    let out = match mbox.provider {
        MailProvider::Temp => temp_messages(&mbox, limit).await,
        MailProvider::Graph => graph_messages(&mbox, limit).await,
        MailProvider::Imap => {
            let cfg = mbox.imap.clone().unwrap_or_default();
            crate::mail_imap::recent(&cfg, &mbox.address, limit).await
        }
        // Nothing to fetch: the user supplies the code by hand.
        MailProvider::Manual => Ok(Vec::new()),
    };
    match out {
        Ok(mut msgs) => {
            msgs.sort_by(|a, b| b.received_at.cmp(&a.received_at));
            msgs.truncate(limit);
            Ok(msgs)
        }
        Err(e) => {
            let msg = format!("{e:#}");
            let _ = update(id, |m| {
                m.last_error = msg.clone();
                m.last_check_at = Some(now());
                if m.status == MailStatus::Available {
                    m.status = MailStatus::Error;
                }
            });
            Err(e)
        }
    }
}

/// The most recent verification code visible in a mailbox.
///
/// `subject_filter` / `from_filter` are substring matches applied
/// case-insensitively; `since` (RFC 3339) skips mail older than the run start,
/// which is what keeps a second run from picking up the first run's code.
#[derive(Debug, Clone, Serialize, Deserialize, Default)]
#[serde(default)]
pub struct FindCode {
    pub subject_filter: String,
    pub from_filter: String,
    pub since: Option<String>,
    /// Regex override; empty uses the built-in heuristics.
    pub pattern: String,
}

/// A code pulled out of a message body.
#[derive(Debug, Clone, Serialize, Deserialize, Default)]
pub struct FoundCode {
    pub code: String,
    pub message: MailMessage,
}

pub async fn find_code(id: &str, query: FindCode) -> Result<Option<FoundCode>> {
    let msgs = messages(id, 50).await?;
    let mut candidates: Vec<MailMessage> = msgs.into_iter().filter(|m| message_matches(m, &query)).collect();
    if candidates.is_empty() {
        return Ok(None);
    }
    // Newest first: a resend must win over the original.
    candidates.sort_by(|a, b| b.received_at.cmp(&a.received_at));
    // Only the newest few get a body fetch. Providers that put the code in the
    // preview cost nothing, but a protocol like IMAP pays one round trip per
    // body, and a verification mail is never seven messages deep.
    candidates.truncate(BODY_FETCH_LIMIT);

    for m in candidates {
        // The intro is the provider's own preview; for temp mail it is often
        // the only text available without a second request.
        if let Some(code) = extract_code_with(&m.intro, &query.pattern) {
            return Ok(Some(FoundCode { code, message: m }));
        }
        if let Some(code) = extract_code_with(&m.subject, &query.pattern) {
            return Ok(Some(FoundCode { code, message: m }));
        }
        // Fall back to the full body, which some providers only serve on
        // demand (Graph, and temp mail's /messages/{id}).
        if let Ok(body) = body_text(id, &m.id).await {
            if let Some(code) = extract_code_with(&body, &query.pattern) {
                return Ok(Some(FoundCode { code, message: m }));
            }
        }
    }
    Ok(None)
}

/// How many messages a `find_code` will fetch a full body for.
const BODY_FETCH_LIMIT: usize = 5;

/// Whether a message satisfies a code query's filters.
pub fn message_matches(m: &MailMessage, q: &FindCode) -> bool {
    if !q.subject_filter.trim().is_empty()
        && !m
            .subject
            .to_lowercase()
            .contains(&q.subject_filter.trim().to_lowercase())
    {
        return false;
    }
    if !q.from_filter.trim().is_empty()
        && !m
            .from
            .to_lowercase()
            .contains(&q.from_filter.trim().to_lowercase())
    {
        return false;
    }
    if let Some(since) = q.since.as_deref().filter(|s| !s.trim().is_empty()) {
        // String compare is enough for RFC 3339 with the same offset, which is
        // what every provider here returns; anything unparseable is kept so a
        // strict `since` cannot silently hide the only message.
        if let (Ok(a), Ok(b)) = (
            chrono::DateTime::parse_from_rfc3339(&m.received_at),
            chrono::DateTime::parse_from_rfc3339(since),
        ) {
            if a < b {
                return false;
            }
        }
    }
    true
}

/// Full text of one message, for the "show me the mail" view and for code
/// extraction when the preview had nothing.
pub async fn body_text(id: &str, message_id: &str) -> Result<String> {
    let mbox = get(id)?.context("mailbox not found")?;
    match mbox.provider {
        MailProvider::Temp => temp_body(&mbox, message_id).await,
        MailProvider::Graph => graph_body(&mbox, message_id).await,
        MailProvider::Imap => {
            let cfg = mbox.imap.clone().unwrap_or_default();
            crate::mail_imap::body(&cfg, &mbox.address, message_id).await
        }
        MailProvider::Manual => Ok(String::new()),
    }
}

/// Poll until a code shows up or the deadline passes.
///
/// This is the call a workflow's "wait for email code" node makes. Polling
/// (rather than IMAP IDLE) keeps every provider on one code path, and mail
/// arrival is fast enough that the interval is not the bottleneck.
pub async fn wait_code(
    id: &str,
    query: FindCode,
    timeout_secs: u64,
    interval_ms: u64,
) -> Result<FoundCode> {
    let deadline = std::time::Instant::now() + Duration::from_secs(timeout_secs.clamp(5, 3600));
    let interval = Duration::from_millis(interval_ms.clamp(500, 60_000));
    let mut last_error = String::new();

    loop {
        match find_code(id, query.clone()).await {
            Ok(Some(found)) => {
                let _ = update(id, |m| {
                    m.last_error = String::new();
                    m.last_check_at = Some(now());
                    m.last_code = Some(MailCode {
                        code: found.code.clone(),
                        subject: found.message.subject.clone(),
                        from: found.message.from.clone(),
                        received_at: found.message.received_at.clone(),
                        message_id: found.message.id.clone(),
                    });
                });
                return Ok(found);
            }
            Ok(None) => {}
            // A transient provider error should not end a 2-minute wait; the
            // last one is reported if the deadline is reached.
            Err(e) => last_error = format!("{e:#}"),
        }
        if std::time::Instant::now() >= deadline {
            let base = match query.subject_filter.trim() {
                "" => "no verification code arrived".to_string(),
                s => format!("no verification code arrived matching subject `{s}`"),
            };
            let detail = if last_error.is_empty() {
                String::new()
            } else {
                format!(" (last provider error: {last_error})")
            };
            let mbox = get(id)?;
            let addr = mbox
                .map(|m| m.redacted())
                .unwrap_or_else(|| "unknown".into());
            anyhow::bail!("{base} in {timeout_secs}s at {addr}{detail}");
        }
        tokio::time::sleep(interval).await;
    }
}

/// Record a code the user typed, so a manual mailbox behaves like a polled one
/// in the run history.
pub fn set_manual_code(id: &str, code: &str, note: &str) -> Result<Mailbox> {
    let code = code.trim().to_string();
    if code.is_empty() {
        anyhow::bail!("code is empty");
    }
    update(id, |m| {
        m.last_code = Some(MailCode {
            code,
            subject: if note.trim().is_empty() {
                "manual entry".into()
            } else {
                note.trim().to_string()
            },
            from: String::new(),
            received_at: now(),
            message_id: String::new(),
        });
        m.last_check_at = Some(now());
        m.last_error = String::new();
        if m.status == MailStatus::Error {
            m.status = MailStatus::Available;
        }
    })
}

// ---- code extraction ----

/// Same shape as the SMS extractor: a keyword followed by digits wins, and a
/// lone 4-8 digit token is the fallback. Mail bodies are much noisier than SMS
/// (unsubscribe footers, order numbers, tracking ids), so the fallback is
/// narrowed to tokens that are not part of a longer number.
pub fn extract_code(text: &str) -> Option<String> {
    extract_code_with(text, "")
}

pub fn extract_code_with(text: &str, pattern: &str) -> Option<String> {
    if text.trim().is_empty() {
        return None;
    }
    if !pattern.trim().is_empty() {
        if let Ok(re) = regex::Regex::new(pattern.trim()) {
            // A capture group wins when the pattern has one, so users can
            // write `code=(\d{6})` and get just the digits.
            if let Some(c) = re.captures(text) {
                if let Some(g) = c.get(1).or_else(|| c.get(0)) {
                    let v = g.as_str().trim().to_string();
                    if !v.is_empty() {
                        return Some(v);
                    }
                }
            }
        }
        // A user-supplied pattern that matches nothing falls through to the
        // built-in heuristics rather than reporting "no code" — a typo in the
        // pattern should not make the mailbox look empty.
    }

    let lower = text.to_lowercase();
    const KEYWORDS: [&str; 14] = [
        "code",
        "otp",
        "pin",
        "verification",
        "verify",
        "confirm",
        "confirmation",
        "passcode",
        "security",
        "验证码",
        "校验码",
        "动态码",
        "密码",
        "код",
    ];
    let bytes = text.as_bytes();
    for kw in KEYWORDS {
        let mut from = 0usize;
        while let Some(rel) = lower[from..].find(kw) {
            let at = from + rel;
            from = at + kw.len();
            // Digits within 40 chars after the keyword, stopping at a newline.
            let window_end = (at + kw.len() + 40).min(bytes.len());
            let window = &text[at + kw.len()..nearest_char_boundary(text, window_end)];
            let stop = window.find(['\n', '\r']).unwrap_or(window.len());
            if let Some(code) = first_code_token(&window[..stop], 3, 8) {
                return Some(code);
            }
        }
    }

    // No keyword: a standalone 4-8 digit token, on a line that does not look
    // like a footer (unsubscribe/address) and is not part of a longer number.
    for line in text.lines() {
        let l = line.trim();
        if l.is_empty() {
            continue;
        }
        let low = l.to_lowercase();
        if low.contains("unsubscribe")
            || low.contains("退订")
            || low.contains("©")
            || low.contains("copyright")
        {
            continue;
        }
        if let Some(code) = first_code_token(l, 4, 8) {
            return Some(code);
        }
    }
    None
}

/// First code-like token in `s`, within `[min,max]` digits.
///
/// A code is often written with separators inside it (`821-347`,
/// `1 2 3 4 5 6`), so a run of digits is extended across separator runs while
/// digits keep following. The token must not be part of a longer alphanumeric
/// word: `12345678901` is a phone number or an order id, not a code.
fn first_code_token(s: &str, min: usize, max: usize) -> Option<String> {
    let chars: Vec<char> = s.chars().collect();
    let mut i = 0usize;
    while i < chars.len() {
        if !chars[i].is_ascii_digit() {
            i += 1;
            continue;
        }
        // Starting mid-word (`abc123456`) is never a code.
        if i > 0 && chars[i - 1].is_alphanumeric() {
            while i < chars.len() && chars[i].is_alphanumeric() {
                i += 1;
            }
            continue;
        }
        let start = i;
        let mut digits = String::new();
        let mut j = i;
        loop {
            while j < chars.len() && chars[j].is_ascii_digit() {
                digits.push(chars[j]);
                j += 1;
            }
            // A separator run directly followed by more digits continues the
            // same token; anything else ends it.
            let mut k = j;
            while k < chars.len() && matches!(chars[k], ' ' | '-' | '.') {
                k += 1;
            }
            if k > j && k < chars.len() && chars[k].is_ascii_digit() {
                j = k;
                continue;
            }
            break;
        }
        let end = j;
        let trailing_alnum = end < chars.len() && chars[end].is_alphanumeric();
        let len = digits.chars().count();
        if !trailing_alnum && len >= min && len <= max {
            return Some(digits);
        }
        i = end.max(start + 1);
    }
    None
}

fn nearest_char_boundary(s: &str, mut i: usize) -> usize {
    i = i.min(s.len());
    while i > 0 && !s.is_char_boundary(i) {
        i -= 1;
    }
    i
}

// ---- provider: disposable addresses (mail.tm shape) ----

fn http() -> Result<reqwest::Client> {
    reqwest::Client::builder()
        .timeout(Duration::from_secs(25))
        .user_agent("forxybrowser/mail")
        .build()
        .context("build http client")
}

/// Log in to a disposable-address provider and cache the bearer token.
async fn temp_token(mbox: &Mailbox) -> Result<String> {
    let cfg = mbox.temp.clone().unwrap_or_default();
    if !cfg.token.trim().is_empty() {
        return Ok(cfg.token.clone());
    }
    if cfg.password.trim().is_empty() {
        anyhow::bail!("disposable mailbox has no password recorded; re-create it");
    }
    let url = format!("{}/token", cfg.effective_base());
    let resp = http()?
        .post(&url)
        .json(&serde_json::json!({
            "address": mbox.address,
            "password": cfg.password,
        }))
        .send()
        .await
        .with_context(|| format!("POST {url}"))?;
    let status = resp.status();
    let body: serde_json::Value = resp.json().await.unwrap_or(serde_json::Value::Null);
    if !status.is_success() {
        let msg = body
            .get("message")
            .and_then(|m| m.as_str())
            .unwrap_or("login failed");
        anyhow::bail!("disposable provider rejected the login: {msg}");
    }
    let token = body
        .get("token")
        .and_then(|t| t.as_str())
        .context("disposable provider returned no token")?
        .to_string();
    let account_id = body
        .get("id")
        .and_then(|t| t.as_str())
        .unwrap_or_default()
        .to_string();
    let _ = update(&mbox.id, |m| {
        let mut c = m.temp.clone().unwrap_or_default();
        c.token = token.clone();
        if !account_id.is_empty() {
            c.account_id = account_id.clone();
        }
        m.temp = Some(c);
        m.last_error = String::new();
    });
    Ok(token)
}

async fn temp_messages(mbox: &Mailbox, limit: usize) -> Result<Vec<MailMessage>> {
    let cfg = mbox.temp.clone().unwrap_or_default();
    let token = temp_token(mbox).await?;
    let url = format!("{}/messages?page=1", cfg.effective_base());
    let resp = http()?
        .get(&url)
        .bearer_auth(&token)
        .send()
        .await
        .with_context(|| format!("GET {url}"))?;
    let status = resp.status();
    let raw: serde_json::Value = resp.json().await.unwrap_or(serde_json::Value::Null);
    if !status.is_success() {
        // A stale token is the common case: drop it so the next call re-logs in.
        if status.as_u16() == 401 {
            let _ = update(&mbox.id, |m| {
                if let Some(mut c) = m.temp.clone() {
                    c.token = String::new();
                    m.temp = Some(c);
                }
            });
        }
        anyhow::bail!("disposable provider returned HTTP {}", status.as_u16());
    }
    let arr = raw
        .as_array()
        .cloned()
        .or_else(|| raw.get("hydra:member").and_then(|m| m.as_array()).cloned())
        .unwrap_or_default();
    let mut out = Vec::new();
    for m in arr.into_iter().take(limit) {
        let intro = str_field(&m, "intro");
        let subject = str_field(&m, "subject");
        let code = extract_code(&intro).or_else(|| extract_code(&subject));
        out.push(MailMessage {
            id: str_field(&m, "id"),
            from: from_field(&m),
            subject,
            intro,
            received_at: str_field(&m, "createdAt"),
            seen: m.get("seen").and_then(|s| s.as_bool()).unwrap_or(false),
            code,
        });
    }
    Ok(out)
}

async fn temp_body(mbox: &Mailbox, message_id: &str) -> Result<String> {
    let cfg = mbox.temp.clone().unwrap_or_default();
    let token = temp_token(mbox).await?;
    let url = format!("{}/messages/{}", cfg.effective_base(), urlencode(message_id));
    let resp = http()?
        .get(&url)
        .bearer_auth(&token)
        .send()
        .await
        .with_context(|| format!("GET {url}"))?;
    let raw: serde_json::Value = resp.json().await.unwrap_or(serde_json::Value::Null);
    let text = str_field(&raw, "text");
    if !text.trim().is_empty() {
        return Ok(text);
    }
    // HTML-only messages: strip tags so the extractor sees the text.
    Ok(strip_html(&str_field(&raw, "html")))
}

/// Mint a fresh disposable address and add it to the pool.
///
/// This is the one place a mailbox is created by the app rather than by the
/// user, which is what lets a registration workflow run end to end without
/// anyone provisioning addresses by hand.
pub async fn create_temp(name: &str, base_url: &str, password: &str) -> Result<Mailbox> {
    let base = {
        let b = base_url.trim();
        if b.is_empty() {
            "https://api.mail.tm"
        } else {
            b.trim_end_matches('/')
        }
    };
    let client = http()?;

    let domains_url = format!("{base}/domains");
    let domains: serde_json::Value = client
        .get(&domains_url)
        .send()
        .await
        .with_context(|| format!("GET {domains_url}"))?
        .json()
        .await
        .unwrap_or(serde_json::Value::Null);
    let list = domains
        .as_array()
        .cloned()
        .or_else(|| domains.get("hydra:member").and_then(|m| m.as_array()).cloned())
        .unwrap_or_default();
    let domain = list
        .iter()
        .find(|d| d.get("isActive").and_then(|a| a.as_bool()).unwrap_or(true))
        .and_then(|d| d.get("domain").and_then(|v| v.as_str()))
        .context("disposable provider published no active domain")?;

    let local = format!("fx{}", &uuid::Uuid::new_v4().simple().to_string()[..12]);
    let address = format!("{local}@{domain}");
    let password = if password.trim().is_empty() {
        uuid::Uuid::new_v4().simple().to_string()
    } else {
        password.to_string()
    };

    let accounts_url = format!("{base}/accounts");
    let resp = client
        .post(&accounts_url)
        .json(&serde_json::json!({ "address": address, "password": password }))
        .send()
        .await
        .with_context(|| format!("POST {accounts_url}"))?;
    let status = resp.status();
    if !status.is_success() {
        let body = resp.text().await.unwrap_or_default();
        anyhow::bail!(
            "disposable provider refused to create {address}: HTTP {} {}",
            status.as_u16(),
            body.chars().take(200).collect::<String>()
        );
    }

    let mbox = save_entry(Mailbox {
        id: String::new(),
        name: if name.trim().is_empty() {
            address.clone()
        } else {
            name.trim().to_string()
        },
        address: address.clone(),
        provider: MailProvider::Temp,
        status: MailStatus::Available,
        tags: vec!["temp".into()],
        notes: "created by the mailbox pool".into(),
        code_pattern: String::new(),
        assigned_account_id: None,
        assigned_profile_id: None,
        assigned_at: None,
        created_at: String::new(),
        updated_at: String::new(),
        imap: None,
        graph: None,
        temp: Some(TempConfig {
            base_url: base.to_string(),
            password,
            token: String::new(),
            account_id: String::new(),
        }),
        last_check_at: None,
        last_error: String::new(),
        message_count: 0,
        last_code: None,
    })?;
    eprintln!("[mail] created disposable mailbox {}", mbox.redacted());
    Ok(mbox)
}

// ---- provider: Microsoft Graph ----

async fn graph_token(cfg: &GraphConfig) -> Result<String> {
    let tenant = if cfg.tenant.trim().is_empty() {
        "common"
    } else {
        cfg.tenant.trim()
    };
    let url = format!("https://login.microsoftonline.com/{tenant}/oauth2/v2.0/token");
    let client = http()?;
    let mut form: Vec<(&str, String)> = Vec::new();
    if !cfg.refresh_token.trim().is_empty() {
        form.push(("grant_type", "refresh_token".into()));
        form.push(("refresh_token", cfg.refresh_token.trim().into()));
        form.push(("client_id", cfg.client_id.trim().into()));
        form.push(("scope", "https://graph.microsoft.com/.default offline_access".into()));
        if !cfg.client_secret.trim().is_empty() {
            form.push(("client_secret", cfg.client_secret.trim().into()));
        }
    } else {
        form.push(("grant_type", "client_credentials".into()));
        form.push(("client_id", cfg.client_id.trim().into()));
        form.push(("client_secret", cfg.client_secret.trim().into()));
        form.push(("scope", "https://graph.microsoft.com/.default".into()));
    }
    let resp = client
        .post(&url)
        .form(&form)
        .send()
        .await
        .with_context(|| format!("POST {url}"))?;
    let status = resp.status();
    let body: serde_json::Value = resp.json().await.unwrap_or(serde_json::Value::Null);
    if !status.is_success() {
        let detail = body
            .get("error_description")
            .or_else(|| body.get("error"))
            .and_then(|v| v.as_str())
            .unwrap_or("token request failed");
        anyhow::bail!("Graph auth failed: {}", detail.chars().take(300).collect::<String>());
    }
    Ok(body
        .get("access_token")
        .and_then(|t| t.as_str())
        .context("Graph returned no access_token")?
        .to_string())
}

fn graph_base(cfg: &GraphConfig) -> String {
    if cfg.mailbox.trim().is_empty() {
        "https://graph.microsoft.com/v1.0/me".to_string()
    } else {
        format!(
            "https://graph.microsoft.com/v1.0/users/{}",
            urlencode(cfg.mailbox.trim())
        )
    }
}

async fn graph_messages(mbox: &Mailbox, limit: usize) -> Result<Vec<MailMessage>> {
    let cfg = mbox.graph.clone().unwrap_or_default();
    let token = graph_token(&cfg).await?;
    let url = format!(
        "{}/mailFolders/inbox/messages?$top={}&$select=id,subject,from,receivedDateTime,bodyPreview,isRead",
        graph_base(&cfg),
        limit.clamp(1, 100)
    );
    let resp = http()?
        .get(&url)
        .bearer_auth(&token)
        .send()
        .await
        .with_context(|| "GET Graph messages")?;
    let status = resp.status();
    let raw: serde_json::Value = resp.json().await.unwrap_or(serde_json::Value::Null);
    if !status.is_success() {
        let msg = raw
            .get("error")
            .and_then(|e| e.get("message"))
            .and_then(|m| m.as_str())
            .unwrap_or("request failed");
        anyhow::bail!("Graph mail read failed (HTTP {}): {msg}", status.as_u16());
    }
    let mut out = Vec::new();
    for m in raw
        .get("value")
        .and_then(|v| v.as_array())
        .cloned()
        .unwrap_or_default()
    {
        let intro = str_field(&m, "bodyPreview");
        let subject = str_field(&m, "subject");
        out.push(MailMessage {
            id: str_field(&m, "id"),
            from: m
                .get("from")
                .and_then(|f| f.get("emailAddress"))
                .and_then(|a| a.get("address"))
                .and_then(|v| v.as_str())
                .unwrap_or_default()
                .to_string(),
            subject: subject.clone(),
            intro: intro.clone(),
            received_at: str_field(&m, "receivedDateTime"),
            seen: m.get("isRead").and_then(|v| v.as_bool()).unwrap_or(false),
            code: extract_code(&subject).or_else(|| extract_code(&intro)),
        });
    }
    Ok(out)
}

async fn graph_body(mbox: &Mailbox, message_id: &str) -> Result<String> {
    let cfg = mbox.graph.clone().unwrap_or_default();
    let token = graph_token(&cfg).await?;
    let url = format!("{}/messages/{}?$select=body", graph_base(&cfg), urlencode(message_id));
    let resp = http()?
        .get(&url)
        .bearer_auth(&token)
        .send()
        .await
        .with_context(|| "GET Graph message body")?;
    let raw: serde_json::Value = resp.json().await.unwrap_or(serde_json::Value::Null);
    let content = raw
        .get("body")
        .and_then(|b| b.get("content"))
        .and_then(|c| c.as_str())
        .unwrap_or_default();
    let kind = raw
        .get("body")
        .and_then(|b| b.get("contentType"))
        .and_then(|c| c.as_str())
        .unwrap_or("text");
    if kind.eq_ignore_ascii_case("html") {
        Ok(strip_html(content))
    } else {
        Ok(content.to_string())
    }
}

// ---- provider test ----

/// Probe a mailbox: does the provider answer for this configuration?
#[derive(Debug, Clone, Serialize, Deserialize, Default)]
pub struct MailTest {
    pub ok: bool,
    pub address: String,
    pub message_count: usize,
    pub took_ms: u128,
    pub error: String,
    /// Sample of what the provider returned, so a misconfigured folder or an
    /// empty inbox is distinguishable from a broken login.
    pub sample: Vec<MailMessage>,
}

pub async fn test(id: &str) -> MailTest {
    let started = std::time::Instant::now();
    let mbox = match get(id) {
        Ok(Some(m)) => m,
        Ok(None) => {
            return MailTest {
                ok: false,
                error: "mailbox not found".into(),
                ..Default::default()
            }
        }
        Err(e) => {
            return MailTest {
                ok: false,
                error: format!("{e:#}"),
                ..Default::default()
            }
        }
    };
    let address = mbox.redacted();
    match mbox.provider {
        MailProvider::Manual => MailTest {
            ok: true,
            address,
            message_count: 0,
            took_ms: started.elapsed().as_millis(),
            error: String::new(),
            sample: Vec::new(),
        },
        _ => match messages(id, 10).await {
            Ok(msgs) => {
                let _ = update(id, |m| {
                    m.last_check_at = Some(now());
                    m.last_error = String::new();
                    m.message_count = msgs.len();
                    if m.status == MailStatus::Error {
                        m.status = MailStatus::Available;
                    }
                });
                MailTest {
                    ok: true,
                    address,
                    message_count: msgs.len(),
                    took_ms: started.elapsed().as_millis(),
                    error: String::new(),
                    sample: msgs.into_iter().take(5).collect(),
                }
            }
            Err(e) => MailTest {
                ok: false,
                address,
                message_count: 0,
                took_ms: started.elapsed().as_millis(),
                error: format!("{e:#}"),
                sample: Vec::new(),
            },
        },
    }
}

/// Test a configuration that has not been saved yet (the editor's Test button
/// before the first save).
pub async fn test_draft(mbox: Mailbox) -> MailTest {
    // `messages` reads from the store, so a draft is tested through a
    // throwaway entry: saved under a temp id, tested, then removed.
    let mut probe = mbox.clone();
    if probe.id.is_empty() {
        probe.id = format!("__draft-{}", uuid::Uuid::new_v4().simple());
    }
    let id = probe.id.clone();
    let replacing = get(&id).ok().flatten();
    let result = match save_entry(probe) {
        Ok(_) => test(&id).await,
        Err(e) => MailTest {
            ok: false,
            error: format!("{e:#}"),
            ..Default::default()
        },
    };
    // Restore whatever was there before, so testing a draft never mutates the
    // pool.
    let _ = delete(&id);
    if let Some(prev) = replacing {
        let _ = save_entry(prev);
    }
    result
}

// ---- provider presets ----

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ImapPreset {
    pub id: String,
    pub label: String,
    pub host: String,
    pub port: u16,
    pub notes: String,
}

/// Known-good IMAP endpoints, so a user does not have to look them up. The
/// list is short on purpose: a wrong preset is worse than none.
pub fn imap_presets() -> Vec<ImapPreset> {
    let mk = |id: &str, label: &str, host: &str, port: u16, notes: &str| ImapPreset {
        id: id.into(),
        label: label.into(),
        host: host.into(),
        port,
        notes: notes.into(),
    };
    vec![
        mk("gmail", "Gmail / Google Workspace", "imap.gmail.com", 993, "needs an app password (or OAuth token)"),
        mk("outlook", "Outlook / Hotmail / Live", "outlook.office365.com", 993, "needs an app password; consumer accounts may require OAuth"),
        mk("qq", "QQ 邮箱", "imap.qq.com", 993, "在设置→账户中开启 IMAP 并使用授权码"),
        mk("163", "网易 163", "imap.163.com", 993, "在设置中开启 IMAP 并使用授权码"),
        mk("126", "网易 126", "imap.126.com", 993, "在设置中开启 IMAP 并使用授权码"),
        mk("aliyun", "阿里云邮箱", "imap.aliyun.com", 993, "使用授权码而非登录密码"),
        mk("icloud", "iCloud", "imap.mail.me.com", 993, "needs an app-specific password"),
        mk("yahoo", "Yahoo", "imap.mail.yahoo.com", 993, "needs an app password"),
        mk("zoho", "Zoho", "imap.zoho.com", 993, ""),
        mk("yandex", "Yandex", "imap.yandex.com", 993, "needs an app password"),
        mk("gmx", "GMX", "imap.gmx.com", 993, ""),
        mk("custom", "Custom / self-hosted", "", 993, "enter host and port"),
    ]
}

// ---- helpers ----

fn str_field(v: &serde_json::Value, key: &str) -> String {
    v.get(key)
        .and_then(|x| x.as_str())
        .unwrap_or_default()
        .to_string()
}

fn from_field(v: &serde_json::Value) -> String {
    if let Some(s) = v.get("from").and_then(|f| f.as_str()) {
        return s.to_string();
    }
    // mail.tm nests it: {"from": {"address": "...", "name": "..."}}
    if let Some(a) = v
        .get("from")
        .and_then(|f| f.get("address"))
        .and_then(|a| a.as_str())
    {
        return a.to_string();
    }
    String::new()
}

fn urlencode(s: &str) -> String {
    url::form_urlencoded::byte_serialize(s.as_bytes()).collect()
}

/// Crude tag strip for HTML-only mail, enough to feed the code extractor.
/// `<style>`/`<script>` bodies go too — a verification mail that embeds CSS
/// should not contribute digits from a hex colour.
pub(crate) fn strip_html(html: &str) -> String {
    let mut out = String::with_capacity(html.len());
    let bytes = html.as_bytes();
    let lower = html.to_lowercase();
    let mut i = 0usize;
    while i < bytes.len() {
        if bytes[i] == b'<' {
            // Skip a whole <style>/<script> element.
            let mut skipped_script = false;
            for tag in ["<style", "<script"] {
                if lower[i..].starts_with(tag) {
                    let close = format!("</{}>", &tag[1..]);
                    match lower[i..].find(&close) {
                        Some(rel) => {
                            i += rel + close.len();
                        }
                        None => i = bytes.len(),
                    }
                    skipped_script = true;
                    break;
                }
            }
            if skipped_script {
                continue;
            }
            match html[i..].find('>') {
                Some(rel) => {
                    // Block-level tags become newlines so lines stay separate.
                    let tag = &lower[i..i + rel];
                    if tag.starts_with("<br")
                        || tag.starts_with("<p")
                        || tag.starts_with("<div")
                        || tag.starts_with("<tr")
                        || tag.starts_with("<li")
                        || tag.starts_with("<h")
                    {
                        out.push('\n');
                    }
                    i += rel + 1;
                }
                None => break,
            }
            continue;
        }
        let ch = html[i..].chars().next().unwrap_or(' ');
        out.push(ch);
        i += ch.len_utf8();
    }
    // Entities that commonly wrap or fragment a code.
    out.replace("&nbsp;", " ")
        .replace("&amp;", "&")
        .replace("&lt;", "<")
        .replace("&gt;", ">")
        .replace("&#39;", "'")
        .replace("&quot;", "\"")
}

fn now() -> String {
    chrono::Utc::now().to_rfc3339()
}
