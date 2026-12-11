// Local automation HTTP API (axum) for forxybrowser.
// 127.0.0.1:<api_port>; every endpoint except /health requires Bearer JWT (HS256).

use std::io::Write;
use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{OnceLock, RwLock};

use axum::{
    extract::{
        ws::{Message as WsMessage, WebSocket, WebSocketUpgrade},
        Extension, Path, Query, Request,
    },
    http::{header::{AUTHORIZATION, HOST}, StatusCode},
    middleware::{self, Next},
    response::{IntoResponse, Response},
    routing::{delete, get, patch, post, put},
    Json, Router,
};
use futures_util::{SinkExt, StreamExt};
use serde::Deserialize;
use serde_json::{json, Value};

// ---- HS256 secret (process-global so live rotation invalidates old tokens) ----

fn secret_cell() -> &'static RwLock<String> {
    static SECRET: OnceLock<RwLock<String>> = OnceLock::new();
    SECRET.get_or_init(|| RwLock::new(String::new()))
}

/// Install/replace the signing secret.
pub fn set_secret(s: &str) {
    if let Ok(mut g) = secret_cell().write() {
        *g = s.to_string();
    }
}

fn read_secret() -> String {
    secret_cell().read().map(|g| g.clone()).unwrap_or_default()
}

// ---- request logging (JSONL under <config_root>/api_logs) ----

static LOG_ENABLED: AtomicBool = AtomicBool::new(true);

/// Runtime switch — live-rotated by Settings and `POST /logs/enable`.
pub fn set_log_enabled(on: bool) {
    LOG_ENABLED.store(on, Ordering::Relaxed);
}

pub fn log_enabled() -> bool {
    LOG_ENABLED.load(Ordering::Relaxed)
}

/// <config_root>/api_logs — one JSONL file per day.
pub fn log_dir() -> Result<std::path::PathBuf, String> {
    crate::store::config_root()
        .map(|r| r.join("api_logs"))
        .map_err(|e| e.to_string())
}

/// Howard Hinnant's civil-from-days: epoch days -> (year, month, day).
fn civil_from_days(z: i64) -> (i64, i64, i64) {
    let z = z + 719_468;
    let era = if z >= 0 { z } else { z - 146_096 } / 146_097;
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let y = yoe + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    (if m <= 2 { y + 1 } else { y }, m, d)
}

/// UTC "YYYY-MM-DD" for the current log file name.
fn today_key() -> String {
    let ms = unix_now() as i128 * 1000;
    let secs = ms.div_euclid(1000);
    let days = secs.div_euclid(86_400);
    let (y, mo, d) = civil_from_days(days as i64);
    format!("{y:04}-{mo:02}-{d:02}")
}

/// UTC "YYYY-MM-DDTHH:MM:SS.mmmZ" timestamp, no chrono dependency.
fn fmt_ts() -> String {
    let ms = unix_now() as i128 * 1000;
    let secs = ms.div_euclid(1000);
    let millis = ms.rem_euclid(1000);
    let days = secs.div_euclid(86_400);
    let rem = secs.rem_euclid(86_400);
    let (h, m, s) = (rem / 3600, (rem % 3600) / 60, rem % 60);
    let (y, mo, d) = civil_from_days(days as i64);
    format!("{y:04}-{mo:02}-{d:02}T{h:02}:{m:02}:{s:02}.{millis:03}Z")
}

fn log_line(entry: &Value) {
    if !log_enabled() {
        return;
    }
    let Ok(dir) = log_dir() else { return };
    if std::fs::create_dir_all(&dir).is_err() {
        return;
    }
    let path = dir.join(format!("api-{}.jsonl", today_key()));
    if let Ok(mut f) = std::fs::OpenOptions::new().create(true).append(true).open(&path) {
        let _ = writeln!(f, "{entry}");
    }
}

async fn request_logger(req: Request, next: Next) -> Response {
    let started = std::time::Instant::now();
    let method = req.method().to_string();
    let path = req.uri().path().to_string();
    let resp = next.run(req).await;
    let status = resp.status().as_u16();
    let ms = started.elapsed().as_millis();
    let entry = json!({
        "ts": fmt_ts(),
        "method": method,
        "path": path,
        "status": status,
        "ms": ms,
    });
    log_line(&entry);
    resp
}

// ---- host allow-list + brute-force protection ----

/// Reject requests whose `Host` header is not loopback (DNS-rebinding / forged
/// cross-origin requests cannot reach the API through a browser). A missing
/// Host header (plain HTTP/1.0 clients, in-process tests) is allowed through.
async fn host_guard(req: Request, next: Next) -> Response {
    let allowed = match req.headers().get(HOST) {
        Some(h) => h.to_str().map(is_loopback_host).unwrap_or(false),
        None => true,
    };
    if allowed {
        next.run(req).await
    } else {
        (StatusCode::FORBIDDEN, "forbidden host").into_response()
    }
}

fn is_loopback_host(host_header: &str) -> bool {
    let h = host_header.trim().to_ascii_lowercase();
    let host = if let Some(rest) = h.strip_prefix('[') {
        // Bracket-wrapped IPv6, e.g. "[::1]:40326".
        rest.split(']').next().unwrap_or("")
    } else if h.matches(':').count() > 1 {
        // Unbracketed IPv6 literal (no port suffix).
        h.as_str()
    } else {
        // Hostname or IPv4, with an optional ":port" suffix.
        h.split(':').next().unwrap_or("")
    };
    host == "127.0.0.1" || host == "::1" || host == "localhost"
}

/// Windowed failed-auth counter: after `AUTH_FAIL_MAX` rejected credentials
/// within one window, protected routes return 429 until the window rolls
/// over. The API only binds loopback, so a single global bucket is correct.
const AUTH_FAIL_MAX: u32 = 10;
const AUTH_FAIL_WINDOW_SECS: u64 = 60;

struct AuthFailWindow {
    count: u32,
    window_start: std::time::Instant,
}

fn auth_fail_cell() -> &'static std::sync::Mutex<AuthFailWindow> {
    static FAILS: std::sync::OnceLock<std::sync::Mutex<AuthFailWindow>> =
        std::sync::OnceLock::new();
    FAILS.get_or_init(|| {
        std::sync::Mutex::new(AuthFailWindow {
            count: 0,
            window_start: std::time::Instant::now(),
        })
    })
}

fn auth_window_rolled(start: std::time::Instant) -> bool {
    start.elapsed().as_secs() >= AUTH_FAIL_WINDOW_SECS
}

fn auth_lockout_active() -> bool {
    if let Ok(mut g) = auth_fail_cell().lock() {
        if auth_window_rolled(g.window_start) {
            *g = AuthFailWindow {
                count: 0,
                window_start: std::time::Instant::now(),
            };
        }
        g.count >= AUTH_FAIL_MAX
    } else {
        false
    }
}

fn note_auth_failure() {
    if let Ok(mut g) = auth_fail_cell().lock() {
        if auth_window_rolled(g.window_start) {
            *g = AuthFailWindow {
                count: 0,
                window_start: std::time::Instant::now(),
            };
        }
        g.count += 1;
    }
}

// ---- JWT ----

#[derive(serde::Serialize, serde::Deserialize)]
struct Claims {
    sub: String,
    iat: u64,
    exp: u64,
}

fn unix_now() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
}

fn mint(secret: &str, ttl_secs: u64) -> Result<String, String> {
    use jsonwebtoken::{encode, Algorithm, EncodingKey, Header};
    let now = unix_now();
    let claims = Claims {
        sub: "forxybrowser-api".into(),
        iat: now,
        exp: now.saturating_add(ttl_secs),
    };
    encode(
        &Header::new(Algorithm::HS256),
        &claims,
        &EncodingKey::from_secret(secret.as_bytes()),
    )
    .map_err(|e| e.to_string())
}

fn verify(secret: &str, token: &str) -> bool {
    use jsonwebtoken::{decode, Algorithm, DecodingKey, Validation};
    decode::<Claims>(
        token,
        &DecodingKey::from_secret(secret.as_bytes()),
        &Validation::new(Algorithm::HS256),
    )
    .is_ok()
}

/// Mint a bearer token with an explicit lifetime (seconds). Callers read the
/// TTL from settings (`api_token_ttl`); default 30 days.
pub fn long_lived_token(secret: &str, ttl_secs: u64) -> Result<String, String> {
    mint(secret, ttl_secs)
}

// ---- error type ----

struct ApiError(StatusCode, String);

impl IntoResponse for ApiError {
    fn into_response(self) -> Response {
        (self.0, Json(json!({ "error": self.1 }))).into_response()
    }
}

impl std::fmt::Display for ApiError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{}", self.1)
    }
}

fn err(code: StatusCode, msg: impl Into<String>) -> ApiError {
    ApiError(code, msg.into())
}

type ApiResult = Result<Json<Value>, ApiError>;

// ---- auth middleware ----

/// Authenticated identity attached to the request by `auth`.
/// `Master` = the main JWT (full access); `Key` = a scoped API key.
#[derive(Clone)]
enum AuthCtx {
    Master,
    Key(crate::api_keys::VerifiedKey),
}

/// A browser's `WebSocket` constructor cannot set request headers, so `/ws/*`
/// endpoints also accept the bearer token as a `?token=` query parameter.
/// Every other route stays header-only.
fn websocket_query_token(req: &Request) -> Option<String> {
    if !req.uri().path().starts_with("/ws/") {
        return None;
    }
    let query = req.uri().query()?;
    for pair in query.split('&') {
        let Some((key, value)) = pair.split_once('=') else {
            continue;
        };
        if key == "token" && !value.is_empty() {
            return Some(value.to_string());
        }
    }
    None
}

/// Authentication: accepts either the master JWT (HS256, full access) or a
/// valid API key (hashed lookup + enabled + expiry). Failed identity -> 401.
async fn auth(mut req: Request, next: Next) -> Result<Response, StatusCode> {
    if auth_lockout_active() {
        return Err(StatusCode::TOO_MANY_REQUESTS);
    }
    let secret = read_secret();
    let token = req
        .headers()
        .get(AUTHORIZATION)
        .and_then(|h| h.to_str().ok())
        .and_then(|h| {
            h.strip_prefix("Bearer ")
                .or_else(|| h.strip_prefix("bearer "))
        })
        .map(|t| t.trim().to_string())
        .or_else(|| websocket_query_token(&req));
    let Some(token) = token else {
        note_auth_failure();
        return Err(StatusCode::UNAUTHORIZED);
    };
    if verify(&secret, &token) {
        req.extensions_mut().insert(AuthCtx::Master);
        Ok(next.run(req).await)
    } else if let Some(key) = crate::api_keys::verify(&token) {
        req.extensions_mut().insert(AuthCtx::Key(key));
        Ok(next.run(req).await)
    } else {
        note_auth_failure();
        Err(StatusCode::UNAUTHORIZED)
    }
}

/// Authorization for scoped API keys, applied after `auth`:
/// - `/api-keys*` management is master-JWT only (a key hitting it -> 403).
/// - Read-only keys may only issue GET requests.
/// - A project-bound key may only touch profiles belonging to that project.
/// The master JWT is always allowed through.
async fn authorize(req: Request, next: Next) -> Result<Response, StatusCode> {
    let Some(ctx) = req.extensions().get::<AuthCtx>().cloned() else {
        return Err(StatusCode::UNAUTHORIZED);
    };
    match ctx {
        AuthCtx::Master => Ok(next.run(req).await),
        AuthCtx::Key(key) => {
            let path = req.uri().path();
            if path == "/api-keys" || path.starts_with("/api-keys/") {
                return Err(StatusCode::FORBIDDEN);
            }
            let can_write = key.permissions.iter().any(|p| p == crate::api_keys::PERM_WRITE);
            if req.method() != axum::http::Method::GET && !can_write {
                return Err(StatusCode::FORBIDDEN);
            }
            if let Some(project) = key.project_id.as_deref() {
                if let Some(profile) = profile_for_path(path) {
                    if profile.meta.project_id.as_deref() != Some(project) {
                        return Err(StatusCode::FORBIDDEN);
                    }
                }
                // Project-scoped project routes: the :id in the path must be
                // the key's own project (covers /projects/:id/replays/run).
                if let Some(rest) = path.strip_prefix("/projects/") {
                    let id = rest.split('/').next().unwrap_or("");
                    if id != project {
                        return Err(StatusCode::FORBIDDEN);
                    }
                }
                // Body-borne profile ids on the known routes.
                if BODY_SCOPE_PREFIXES.iter().any(|p| path.starts_with(p)) {
                    return enforce_body_project_scope(project, req, next).await;
                }
            }
            Ok(next.run(req).await)
        }
    }
}

/// Extract the target profile of `/profiles/{id}...` paths, if any.
fn profile_for_path(path: &str) -> Option<crate::profile::StoredProfile> {
    let rest = path.strip_prefix("/profiles/")?;
    let id = rest.split('/').next()?;
    if id.is_empty() || id == "batch" {
        return None;
    }
    crate::profile::load_raw(id).ok()
}

/// 403 when a project-bound key reaches for a profile outside its project.
fn ensure_profile_in_scope(project: &str, id: &str) -> Result<(), StatusCode> {
    if let Ok(p) = crate::profile::load_raw(id) {
        if p.meta.project_id.as_deref() != Some(project) {
            return Err(StatusCode::FORBIDDEN);
        }
    }
    Ok(())
}

/// Routes whose JSON bodies carry profile ids outside the URL path, so
/// project binding must be enforced on the body too (batch launch/stop,
/// schedules, replays, UI replays, exports). Top-level fields only.
const BODY_SCOPE_PREFIXES: &[&str] = &[
    "/profiles/batch/",
    "/schedules",
    "/replays/",
    "/ui-replays/",
    "/profiles/export",
    "/backup/sync-dir/export",
    "/captcha/local/",
];

/// Buffer a JSON request body (2 MB cap), reject it when a top-level
/// `profile_id` / `profile_ids` / `profiles` field names a profile outside
/// the key's project, then rebuild the request for the handler.
async fn enforce_body_project_scope(
    project: &str,
    req: Request,
    next: Next,
) -> Result<Response, StatusCode> {
    let (parts, body) = req.into_parts();
    let is_json = parts
        .headers
        .get(axum::http::header::CONTENT_TYPE)
        .and_then(|v| v.to_str().ok())
        .map(|v| v.to_ascii_lowercase().contains("application/json"))
        .unwrap_or(false);
    if !is_json {
        return Ok(next.run(Request::from_parts(parts, body)).await);
    }
    let bytes = axum::body::to_bytes(body, 2 * 1024 * 1024)
        .await
        .map_err(|_| StatusCode::BAD_REQUEST)?;
    if let Ok(v) = serde_json::from_slice::<Value>(&bytes) {
        let mut ids: Vec<&str> = Vec::new();
        if let Some(s) = v.get("profile_id").and_then(|x| x.as_str()) {
            ids.push(s);
        }
        for field in ["profile_ids", "profiles"] {
            if let Some(arr) = v.get(field).and_then(|x| x.as_array()) {
                ids.extend(arr.iter().filter_map(|x| x.as_str()));
            }
        }
        for id in ids {
            ensure_profile_in_scope(project, id)?;
        }
    }
    Ok(next.run(Request::from_parts(parts, axum::body::Body::from(bytes))).await)
}

// ---- handlers ----

async fn health() -> Json<Value> {
    Json(json!({
        "ok": true,
        "name": "forxybrowser",
        "version": env!("CARGO_PKG_VERSION"),
    }))
}

/// Reflect the request headers that decide fingerprint consistency.
///
/// Public on purpose (like `/health`): the browser has to reach it from an
/// arbitrary page with no token. Only a whitelist is reflected — never cookies
/// or authorization — and the response is CORS-open so a page can read it.
///
/// Why it exists: `Sec-CH-UA-*` are produced in the network stack, so nothing
/// running in JS can observe them. A page that fetches this endpoint reports
/// exactly what a server sees, which is the only way to verify that a spoofed
/// platform/version also applies to HTTP.
async fn echo_headers(headers: axum::http::HeaderMap) -> Response {
    const KEEP_PREFIXES: &[&str] = &["sec-ch-", "sec-fetch-"];
    const KEEP_EXACT: &[&str] = &[
        "user-agent",
        "accept",
        "accept-language",
        "accept-encoding",
        "host",
        "referer",
        "origin",
        "dnt",
        "sec-gpc",
    ];
    let mut m = serde_json::Map::new();
    for (k, v) in headers.iter() {
        let name = k.as_str().to_lowercase();
        let kept = KEEP_EXACT.iter().any(|x| *x == name)
            || KEEP_PREFIXES.iter().any(|p| name.starts_with(p));
        if !kept {
            continue;
        }
        m.insert(name, Value::String(v.to_str().unwrap_or("").to_string()));
    }
    let mut resp = Json(json!({ "ok": true, "headers": m })).into_response();
    resp.headers_mut().insert(
        axum::http::header::ACCESS_CONTROL_ALLOW_ORIGIN,
        axum::http::HeaderValue::from_static("*"),
    );
    resp
}

async fn list_profiles() -> ApiResult {
    let metas = crate::profile::list_all().map_err(|e| err(StatusCode::INTERNAL_SERVER_ERROR, e.to_string()))?;
    let running = crate::process::Tracker::shared().running();
    let by_id: std::collections::HashMap<String, crate::process::RunningProfile> =
        running.into_iter().map(|r| (r.profile_id.clone(), r)).collect();
    let out: Vec<Value> = metas
        .into_iter()
        .map(|m| {
            let r = by_id.get(&m.id);
            json!({
                "id": m.id,
                "name": m.name,
                "notes": m.notes,
                "proxy_id": m.proxy_id,
                "last_launched_at": m.last_launched_at,
                "created_at": m.created_at,
                "pinned": m.pinned,
                "folder": m.folder,
                "color": m.color,
                "extensions": m.extensions,
                "project_id": m.project_id,
                "running": r.is_some(),
                "pid": r.map(|x| x.pid),
                "cdp": r.and_then(|x| x.cdp.clone()),
            })
        })
        .collect();
    Ok(Json(json!(out)))
}

async fn get_profile(Path(id): Path<String>) -> ApiResult {
    let stored = crate::profile::load_raw(&id)
        .map_err(|e| err(StatusCode::NOT_FOUND, e.to_string()))?;
    let mut val = serde_json::to_value(stored)
        .map_err(|e| err(StatusCode::INTERNAL_SERVER_ERROR, e.to_string()))?;
    if let Some(cdp) = crate::process::Tracker::shared().cdp(&id) {
        if let Some(obj) = val.as_object_mut() {
            obj.insert("running".into(), json!(true));
            obj.insert("cdp".into(), serde_json::to_value(cdp).unwrap_or(Value::Null));
        }
    }
    Ok(Json(val))
}

// ---- get-new-fingerprint ----

/// Uniquified fingerprint without persisting; create-profile stores verbatim.
async fn new_fingerprint() -> ApiResult {
    new_fingerprint_impl(None).await
}

async fn new_fingerprint_for(Path(platform): Path<String>) -> ApiResult {
    new_fingerprint_impl(Some(platform)).await
}

async fn new_fingerprint_impl(platform: Option<String>) -> ApiResult {
    let cfg = build_fresh_fingerprint(platform.as_deref())
        .map_err(|e| err(StatusCode::BAD_REQUEST, e.to_string()))?;
    Ok(Json(json!({ "fingerprint": cfg })))
}

// ---- create-profile ----

#[derive(Deserialize)]
struct CreateReq {
    name: Option<String>,
    notes: Option<String>,
    proxy_id: Option<String>,
    /// Proxy string: added to store + full-tested, bound by id.
    proxy: Option<String>,
    folder: Option<String>,
    /// Icon and omnibox-pill accent, `#rrggbb`. Omitted = derived from the name.
    color: Option<String>,
    /// Extension-library ids to load at launch (`GET /extensions`).
    extensions: Option<Vec<String>>,
    /// Profile-level network environment: "direct" | "system" | "custom".
    /// Omitted/empty = follow the global Settings -> Network environment.
    network: Option<String>,
    /// Custom upstream proxy string (host:port or scheme://user:pass@host:port),
    /// used when `network == "custom"`.
    network_proxy: Option<String>,
    /// Data-saver (save-data) mode: "off" | "images" | "images_video"
    /// | "images_video_font". Omitted/empty = off.
    save_data: Option<String>,
    /// Owning project (projects/); the profile then shares the project's
    /// HTTP disk cache and the project's data-saver becomes the default.
    /// The project is created automatically when it doesn't exist yet
    /// (idempotent: sending the same project_id later renews its TTL).
    project_id: Option<String>,
    /// Auto-create a NEW project by name and join it. The name is
    /// de-duplicated with a numeric suffix on collision so two batches never
    /// silently share one cache. Prefer `project_id` when you need to renew /
    /// re-join the same project across calls.
    project_name: Option<String>,
    /// TTL (seconds) for auto-created projects; default 1800 (30 min),
    /// 0 = keep forever. Joining an existing project with this set also
    /// overrides its lifetime.
    ttl_seconds: Option<u64>,
    fingerprint: Value,
}

/// Persist verbatim (enrich=false); proxy_id binds, proxy string upserts+tests.
async fn persist_created(folder_override: Option<String>, body: CreateReq) -> ApiResult {
    let mut cfg = body
        .fingerprint
        .as_object()
        .cloned()
        .ok_or_else(|| err(StatusCode::BAD_REQUEST, "`fingerprint` must be an object"))?;
    cfg.remove("_meta");
    if let Some(n) = body.name.as_ref() {
        cfg.insert("name".into(), json!(n));
    }
    if let Some(n) = body.notes.as_ref() {
        cfg.insert("notes".into(), json!(n));
    }

    let folder = folder_override.or(body.folder).unwrap_or_default();
    let mut meta = json!({ "id": "", "folder": folder });
    if let Some(c) = body.color.as_ref().filter(|c| !c.is_empty()) {
        meta["color"] = json!(c);
    }
    if let Some(ids) = body.extensions.as_ref() {
        validate_extension_ids(ids)?;
        meta["extensions"] = json!(ids);
    }
    if let Some(pid) = body.proxy_id.as_ref() {
        meta["proxy_id"] = json!(pid);
    } else if let Some(pstr) = body.proxy.as_ref() {
        let entry = crate::proxy::parse_single(pstr)
            .ok_or_else(|| err(StatusCode::BAD_REQUEST, format!("unparseable proxy: {pstr}")))?;
        let stored = crate::proxy::upsert_dedup(entry)
            .map_err(|e| err(StatusCode::INTERNAL_SERVER_ERROR, e.to_string()))?;
        // Best-effort full test (UDP + geo); launch re-probes UDP live anyway.
        let _ = crate::proxy::full_test(&stored).await;
        meta["proxy_id"] = json!(stored.id);
        crate::notify_store_changed("proxies");
    }
    // Profile-level network environment ("system" = OS proxy used as the
    // prepend/exit for this window regardless of API or UI launch).
    if let Some(n) = body.network.as_ref().filter(|s| !s.is_empty()) {
        meta["network"] = json!(n);
    }
    if let Some(nstr) = body.network_proxy.as_ref().filter(|s| !s.trim().is_empty()) {
        let up = crate::settings::UpstreamProxy::parse_proxy_string(nstr).ok_or_else(|| {
            err(StatusCode::BAD_REQUEST, format!("unparseable network_proxy: {nstr}"))
        })?;
        meta["network_proxy"] = serde_json::to_value(up).unwrap_or(Value::Null);
    }
    if let Some(s) = body.save_data.as_ref().filter(|s| !s.trim().is_empty()) {
        meta["save_data"] = json!(s.trim());
    }
    // Project membership: auto-create the project when missing, renew its
    // TTL, then stamp the profile so its launches share the project's HTTP
    // disk cache; the project's data-saver acts only as a default.
    let (resolved, created) = crate::projects::resolve(
        body.project_id.as_deref(),
        body.project_name.as_deref(),
        body.ttl_seconds,
    )
    .map_err(|e| err(StatusCode::BAD_REQUEST, e.to_string()))?;
    if created {
        crate::notify_store_changed("projects");
    }
    if let Some(pid) = resolved.as_deref() {
        meta["project_id"] = json!(pid);
        if meta.get("save_data").is_none() {
            if let Ok(Some(proj)) = crate::projects::get(pid) {
                if let Some(sd) = proj.save_data.as_ref().filter(|s| !s.trim().is_empty()) {
                    meta["save_data"] = json!(sd.trim());
                }
            }
        }
    }
    crate::ensure_default_noise(&mut cfg);
    cfg.insert("_meta".into(), meta);

    let pm = crate::save_profile_core(crate::main_window().as_ref(), Value::Object(cfg), false)
        .map_err(|e| err(StatusCode::BAD_REQUEST, e.to_string()))?;
    crate::notify_store_changed("profiles");
    Ok(Json(serde_json::to_value(pm).unwrap_or(Value::Null)))
}

async fn create_profile(Json(body): Json<CreateReq>) -> ApiResult {
    persist_created(None, body).await
}

/// Create a profile with a fresh random fingerprint — minimal path used by
/// the OpenAI gateway. Returns the stored profile JSON (contains `id`).
pub(crate) async fn create_with_fingerprint(
    name: Option<String>,
    proxy: Option<String>,
) -> Result<Value, (StatusCode, String)> {
    let Json(fp_resp) = new_fingerprint_impl(None)
        .await
        .map_err(|e| (e.0, e.1))?;
    let body = CreateReq {
        name,
        notes: None,
        proxy_id: None,
        // Parsed, stored, full-tested and bound by id inside persist_created.
        proxy,
        folder: None,
        color: None,
        extensions: None,
        network: None,
        network_proxy: None,
        save_data: None,
        project_id: None,
        project_name: None,
        ttl_seconds: None,
        fingerprint: fp_resp.get("fingerprint").cloned().unwrap_or(Value::Null),
    };
    let Json(created) = persist_created(None, body).await.map_err(|e| (e.0, e.1))?;
    Ok(created)
}

async fn create_profile_in_folder(Path(folder): Path<String>, Json(body): Json<CreateReq>) -> ApiResult {
    persist_created(Some(folder), body).await
}

// ---- temporary profiles ----

#[derive(Deserialize)]
struct TempReq {
    fingerprint_id: Option<String>,
    platform: Option<String>,
    /// Inline proxy (not stored).
    proxy: Option<String>,
    name: Option<String>,
    folder: Option<String>,
    /// Profile-level network environment: "direct" | "system" | "custom".
    network: Option<String>,
    /// Custom upstream proxy string, used when `network == "custom"`.
    network_proxy: Option<String>,
    /// Data-saver mode: "off" | "images" | "images_video" | "images_video_font".
    save_data: Option<String>,
    /// Owning project (projects/). When the project is bound to a fingerprint
    /// template, that template wins over `fingerprint_id` so every profile in
    /// a batch shares the same platform + version + timezone combo. The
    /// project is created automatically when it doesn't exist yet.
    project_id: Option<String>,
    /// Auto-create a NEW project by name and join it (de-duplicated name).
    project_name: Option<String>,
    /// TTL (seconds) for auto-created projects; default 1800, 0 = forever.
    ttl_seconds: Option<u64>,
    /// Per vector: `{"canvas": true}` or a full block. Omitted vectors stay off.
    noise: Option<Value>,
}

/// Temporary profile (hidden, auto-deleted on close); pair with /start.
async fn create_temporary(Json(body): Json<TempReq>) -> ApiResult {
    let (resolved, created) = crate::projects::resolve(
        body.project_id.as_deref(),
        body.project_name.as_deref(),
        body.ttl_seconds,
    )
    .map_err(|e| err(StatusCode::BAD_REQUEST, e.to_string()))?;
    if created {
        crate::notify_store_changed("projects");
    }
    let project = match resolved.as_deref() {
        Some(pid) => crate::projects::get(pid)
            .map_err(|e| err(StatusCode::INTERNAL_SERVER_ERROR, e.to_string()))?,
        None => None,
    };

    // A bound project template wins over an explicit fingerprint_id so every
    // profile in a batch gets the same platform + version + timezone combo.
    let mut cfg;
    let fingerprint_id: Option<String>;
    if let Some(proj) = project.as_ref() {
        if let Some(tid) = proj.fingerprint_template_id.as_deref() {
            let t = crate::fingerprint_templates::get(tid)
                .map_err(|e| err(StatusCode::INTERNAL_SERVER_ERROR, e.to_string()))?
                .ok_or_else(|| {
                    err(StatusCode::BAD_REQUEST, format!("unknown fingerprint template id: {tid}"))
                })?;
            cfg = crate::build_profile_from_template(&t, body.name.as_deref());
            fingerprint_id = Some(tid.to_string());
        } else {
            // Unbound project: a fresh random fingerprint per profile.
            let fid = match body.fingerprint_id {
                Some(f) => f,
                None => random_fingerprint_for(body.platform.as_deref())?,
            };
            fingerprint_id = Some(fid.clone());
            cfg = crate::build_fingerprint_config(crate::main_window().as_ref(), &fid)
                .map_err(|e| err(StatusCode::BAD_REQUEST, e.to_string()))?;
            cfg.remove("_meta");
            if let Some(n) = body.name.as_ref() {
                cfg.insert("name".into(), json!(n));
            }
        }
    } else {
        let fid = match body.fingerprint_id {
            Some(f) => f,
            None => random_fingerprint_for(body.platform.as_deref())?,
        };
        fingerprint_id = Some(fid.clone());
        cfg = crate::build_fingerprint_config(crate::main_window().as_ref(), &fid)
            .map_err(|e| err(StatusCode::BAD_REQUEST, e.to_string()))?;
        cfg.remove("_meta");
        if let Some(n) = body.name.as_ref() {
            cfg.insert("name".into(), json!(n));
        }
    }
    crate::ensure_default_noise(&mut cfg);
    if let Some(n) = body.noise.as_ref() {
        apply_noise_overrides(&mut cfg, n)
            .map_err(|e| err(StatusCode::BAD_REQUEST, e.to_string()))?;
    }
    let mut meta = json!({ "id": "", "folder": body.folder.unwrap_or_default(), "temporary": true });
    if let Some(pstr) = body.proxy.as_ref() {
        let entry = crate::proxy::parse_single(pstr)
            .ok_or_else(|| err(StatusCode::BAD_REQUEST, format!("unparseable proxy: {pstr}")))?;
        meta["inline_proxy"] = serde_json::to_value(entry).unwrap_or(Value::Null);
    }
    if let Some(n) = body.network.as_ref().filter(|s| !s.is_empty()) {
        meta["network"] = json!(n);
    }
    if let Some(nstr) = body.network_proxy.as_ref().filter(|s| !s.trim().is_empty()) {
        let up = crate::settings::UpstreamProxy::parse_proxy_string(nstr).ok_or_else(|| {
            err(StatusCode::BAD_REQUEST, format!("unparseable network_proxy: {nstr}"))
        })?;
        meta["network_proxy"] = serde_json::to_value(up).unwrap_or(Value::Null);
    }
    if let Some(s) = body.save_data.as_ref().filter(|s| !s.trim().is_empty()) {
        meta["save_data"] = json!(s.trim());
    } else if let Some(proj) = project.as_ref() {
        if let Some(sd) = proj.save_data.as_ref().filter(|s| !s.trim().is_empty()) {
            meta["save_data"] = json!(sd.trim());
        }
    }
    if let Some(pid) = resolved.as_deref() {
        meta["project_id"] = json!(pid);
    }
    cfg.insert("_meta".into(), meta);

    let pm = crate::save_profile_core(crate::main_window().as_ref(), Value::Object(cfg), false)
        .map_err(|e| err(StatusCode::BAD_REQUEST, e.to_string()))?;
    Ok(Json(json!({
        "id": pm.id,
        "name": pm.name,
        "fingerprint_id": fingerprint_id,
        "temporary": true,
        "proxy_inline": body.proxy.is_some(),
    })))
}

/// Merge a caller's noise request into the config's block. Merged, not
/// replaced: `{"webgl": true}` must not zero its intensity.
fn apply_noise_overrides(
    cfg: &mut serde_json::Map<String, Value>,
    req: &Value,
) -> Result<(), String> {
    const VECTORS: &[&str] = &["canvas", "webgl", "audio", "client_rects", "sensors", "fonts"];
    let req = req.as_object().ok_or("`noise` must be an object")?;
    let noise = cfg
        .get_mut("noise")
        .and_then(|n| n.as_object_mut())
        .ok_or("profile has no noise block")?;

    for (key, val) in req {
        let key = key.as_str();
        if !VECTORS.contains(&key) {
            return Err(format!("unknown noise vector `{key}`"));
        }
        let slot = noise
            .entry(key.to_string())
            .or_insert_with(|| json!({ "enabled": false, "seed": 0 }));
        let Some(slot) = slot.as_object_mut() else { continue };
        match val {
            Value::Bool(on) => {
                slot.insert("enabled".into(), json!(on));
                // The defaults the UI writes for the two vectors that carry a
                // strength; turning one on with a zero strength is a no-op.
                if *on && key == "webgl" && slot.get("intensity").and_then(|v| v.as_f64()) == Some(0.0) {
                    slot.insert("intensity".into(), json!(0.0005));
                }
                if *on && key == "client_rects" && slot.get("max_offset").and_then(|v| v.as_f64()) == Some(0.0) {
                    slot.insert("max_offset".into(), json!(1));
                }
            }
            Value::Object(fields) => {
                for (k, v) in fields {
                    slot.insert(k.clone(), v.clone());
                }
            }
            _ => return Err(format!("`noise.{key}` must be a bool or an object")),
        }
    }
    Ok(())
}

/// Into the trash, like the UI's delete. Temporary profiles are torn down by
/// the Tracker when the engine exits, so their DELETE arrives with the JSON
/// already gone and answers `already_gone` instead of failing.
async fn delete_profile(Path(id): Path<String>) -> ApiResult {
    match crate::trash::move_to_trash(&id)
        .map_err(|e| err(StatusCode::INTERNAL_SERVER_ERROR, e.to_string()))?
    {
        Some(_) => {
            crate::notify_store_changed("profiles");
            Ok(Json(json!({ "deleted": true, "id": id, "trashed": true })))
        }
        None => Ok(Json(json!({
            "deleted": false,
            "already_gone": true,
            "id": id,
            "trashed": false
        }))),
    }
}

#[derive(Deserialize)]
struct EditReq {
    name: Option<String>,
    notes: Option<String>,
    /// "" unfiles.
    folder: Option<String>,
    /// "" unbinds.
    proxy_id: Option<String>,
    /// Proxy string: stored + tested, then bound.
    proxy: Option<String>,
    /// `#rrggbb`; "" goes back to the name-derived colour.
    color: Option<String>,
    /// Replaces the whole list; `[]` loads none.
    extensions: Option<Vec<String>>,
    /// Profile-level network environment; "" clears back to "follow global".
    network: Option<String>,
    /// Custom upstream proxy string, used when `network == "custom"`.
    network_proxy: Option<String>,
    /// Data-saver mode; "" clears back to off.
    save_data: Option<String>,
    /// Replace stored fingerprint verbatim.
    fingerprint: Option<Value>,
}

/// Reject unknown ids rather than writing a profile that launches without them.
fn validate_extension_ids(ids: &[String]) -> Result<(), ApiError> {
    let known: std::collections::HashSet<String> = crate::extensions::list()
        .map_err(|e| err(StatusCode::INTERNAL_SERVER_ERROR, e.to_string()))?
        .into_iter()
        .map(|e| e.id)
        .collect();
    let missing: Vec<&str> = ids
        .iter()
        .filter(|id| !known.contains(*id))
        .map(|s| s.as_str())
        .collect();
    if missing.is_empty() {
        Ok(())
    } else {
        Err(err(
            StatusCode::BAD_REQUEST,
            format!("no such extension: {}", missing.join(", ")),
        ))
    }
}

/// Edit profile; only provided fields change. Returns the updated profile.
async fn edit_profile(Path(id): Path<String>, Json(body): Json<EditReq>) -> ApiResult {
    let mut stored = crate::profile::load_raw(&id)
        .map_err(|e| err(StatusCode::NOT_FOUND, e.to_string()))?;

    if let Some(fp) = body.fingerprint {
        let mut cfg = fp
            .as_object()
            .cloned()
            .ok_or_else(|| err(StatusCode::BAD_REQUEST, "`fingerprint` must be an object"))?;
        cfg.remove("_meta");
        stored.config = cfg;
    }
    if let Some(n) = body.name.as_ref() {
        stored.config.insert("name".into(), json!(n));
    }
    if let Some(n) = body.notes.as_ref() {
        stored.config.insert("notes".into(), json!(n));
    }
    if let Some(pid) = body.proxy_id.as_ref() {
        stored.meta.proxy_id = if pid.is_empty() { None } else { Some(pid.clone()) };
        stored.meta.inline_proxy = None;
    } else if let Some(pstr) = body.proxy.as_ref() {
        let entry = crate::proxy::parse_single(pstr)
            .ok_or_else(|| err(StatusCode::BAD_REQUEST, format!("unparseable proxy: {pstr}")))?;
        let s = crate::proxy::upsert_dedup(entry)
            .map_err(|e| err(StatusCode::INTERNAL_SERVER_ERROR, e.to_string()))?;
        let _ = crate::proxy::full_test(&s).await;
        stored.meta.proxy_id = Some(s.id);
        stored.meta.inline_proxy = None;
        crate::notify_store_changed("proxies");
    }
    if let Some(c) = body.color.as_ref() {
        // "" is how a caller asks for the derived colour back.
        stored.meta.color = (!c.is_empty()).then(|| c.clone());
    }
    if let Some(ids) = body.extensions.as_ref() {
        validate_extension_ids(ids)?;
        stored.meta.extensions = ids.clone();
    }
    // Profile-level network environment: "" clears back to "follow global".
    if let Some(n) = body.network.as_ref() {
        stored.meta.network = (!n.is_empty()).then(|| n.clone());
        if stored.meta.network.is_none() {
            stored.meta.network_proxy = None;
        }
    }
    if let Some(nstr) = body.network_proxy.as_ref().filter(|s| !s.trim().is_empty()) {
        let up = crate::settings::UpstreamProxy::parse_proxy_string(nstr).ok_or_else(|| {
            err(StatusCode::BAD_REQUEST, format!("unparseable network_proxy: {nstr}"))
        })?;
        stored.meta.network_proxy = Some(up);
    }
    // Data-saver (save-data) mode: "" clears back to off.
    if let Some(s) = body.save_data.as_ref() {
        stored.meta.save_data = (!s.is_empty()).then(|| s.clone());
    }

    crate::profile::save_raw(&mut stored)
        .map_err(|e| err(StatusCode::INTERNAL_SERVER_ERROR, e.to_string()))?;
    // set_folder handles unfile; save_raw keeps the existing folder when empty.
    if let Some(f) = body.folder.as_ref() {
        crate::profile::set_folder(&id, f)
            .map_err(|e| err(StatusCode::INTERNAL_SERVER_ERROR, e.to_string()))?;
    }

    // Hot-apply the (possibly changed) data-saver mode to the live worker.
    let save_mode = stored.meta.save_data.as_deref().unwrap_or("off");
    let _ = crate::fetch_intercept::set_save_data(&id, save_mode);

    let updated = crate::profile::load_raw(&id)
        .map_err(|e| err(StatusCode::INTERNAL_SERVER_ERROR, e.to_string()))?;
    crate::notify_store_changed("profiles");
    Ok(Json(serde_json::to_value(updated).unwrap_or(Value::Null)))
}

#[derive(Deserialize)]
struct RenameFolderReq {
    name: String,
}

async fn rename_folder_ep(Path(folder): Path<String>, Json(body): Json<RenameFolderReq>) -> ApiResult {
    let n = crate::profile::rename_folder(&folder, &body.name)
        .map_err(|e| err(StatusCode::INTERNAL_SERVER_ERROR, e.to_string()))?;
    crate::notify_store_changed("profiles");
    Ok(Json(json!({ "renamed_to": body.name, "profiles": n })))
}

#[derive(Deserialize)]
struct DeleteFolderQuery {
    /// true → delete profiles; false (default) → unfile.
    #[serde(default)]
    delete_profiles: bool,
}

async fn delete_folder_ep(Path(folder): Path<String>, Query(q): Query<DeleteFolderQuery>) -> ApiResult {
    let n = crate::profile::delete_folder(&folder, q.delete_profiles)
        .map_err(|e| err(StatusCode::INTERNAL_SERVER_ERROR, e.to_string()))?;
    crate::notify_store_changed("profiles");
    Ok(Json(json!({
        "deleted_folder": folder,
        "delete_profiles": q.delete_profiles,
        "profiles": n,
    })))
}

#[derive(Deserialize, Default)]
struct StartReq {
    #[serde(default)]
    headless: bool,
    /// Skip the startup environment dashboard for this launch only, so the
    /// window opens its restored session (or the engine's own welcome page)
    /// instead. Mirrors the global Settings -> first screen option.
    #[serde(default)]
    first_screen: Option<bool>,
}

/// Launch with CDP; body `{ "headless": true }` opt-in.
async fn start_profile(Path(id): Path<String>, body: Option<Json<StartReq>>) -> ApiResult {
    let (headless, first_screen) = match body {
        Some(Json(b)) => (b.headless, b.first_screen),
        None => (false, None),
    };
    let outcome = crate::launch::launch_profile_opts(
        &id,
        true,
        headless,
        crate::launch::LaunchOptions { first_screen },
    )
    .await
    .map_err(|e| err(StatusCode::INTERNAL_SERVER_ERROR, e.to_string()))?;
    // `cdp: null` means "the engine is up but its DevTools port was not ready
    // within the wait window" — never "the launch failed". Say so explicitly:
    // an automation client that saw only `cdp: null` assumed the start had
    // failed, while every retry answered 500 "already running". The launcher
    // now arms a background backfill, so `cdp_pending: true` means "poll
    // /running (or this profile's DevToolsActivePort) instead of retrying".
    let cdp_ready = outcome.cdp.is_some();
    if !cdp_ready {
        eprintln!(
            "[api] start {id}: engine is up but CDP is not ready yet; returning 200 with \
             cdp: null + cdp_pending: true"
        );
    }
    Ok(Json(json!({
        "profile_id": id,
        "pid": outcome.pid,
        "headless": headless,
        "cdp": outcome.cdp,
        "cdp_pending": !cdp_ready,
    })))
}

async fn stop_profile(Path(id): Path<String>) -> ApiResult {
    let stopped = crate::process::Tracker::shared()
        .kill(&id)
        .await
        .map_err(|e| err(StatusCode::INTERNAL_SERVER_ERROR, e.to_string()))?;
    Ok(Json(json!({ "profile_id": id, "stopped": stopped })))
}

async fn export_cookies(Path(id): Path<String>) -> ApiResult {

    // Live browser when it is up, otherwise the bound account snapshot.
    let cookies = if crate::is_profile_running(&id) {
        match crate::cdp_min::network_get_cookies(&id).await {
            Ok(list) => list,
            Err(_) => crate::cookies::account_list(&id)
                .map_err(|e| err(StatusCode::INTERNAL_SERVER_ERROR, e.to_string()))?,
        }
    } else {
        crate::cookies::account_list(&id)
            .map_err(|e| err(StatusCode::INTERNAL_SERVER_ERROR, e.to_string()))?
    };
    Ok(Json(json!({ "cookies": cookies })))
}
#[derive(Deserialize, Default)]
struct BatchStartReq {
    profile_ids: Vec<String>,
    #[serde(default)]
    headless: bool,
    /// How many launches may run at once (1..=8; default 2).
    #[serde(default)]
    concurrency: Option<usize>,
    /// Extra delay between launch attempts in ms (default 800).
    #[serde(default)]
    stagger_ms: Option<u64>,
    /// Extra attempts per failed profile (default 1 -> up to 2 tries).
    #[serde(default)]
    retries: Option<u32>,
    /// Warm-up pre-flight (default true): validate every profile up front —
    /// loadable, engine binary present, user-data dir writable, proxy entry
    /// resolvable — and fail fast without launching the doomed ones.
    #[serde(default = "default_true")]
    preflight: bool,
}

fn default_true() -> bool {
    true
}

/// Deterministic warm check for one profile — no network, just "could this
/// possibly launch". Shared with the batch endpoint so a broken set fails
/// fast instead of N doomed spawn attempts each burning a stagger slot.
fn preflight_check(profile_id: &str) -> anyhow::Result<()> {
    use anyhow::Context;
    let stored = crate::profile::load_raw(profile_id)
        .with_context(|| format!("profile `{profile_id}` unreadable"))?;
    let bin = crate::launch::resolve_binary_for(stored.meta.engine_id.as_deref())
        .with_context(|| format!("profile `{profile_id}` engine unresolvable"))?;
    if !bin.exists() {
        anyhow::bail!(
            "profile `{profile_id}` engine binary missing: {}",
            bin.display()
        );
    }
    let udd = crate::profile::user_data_dir(profile_id)
        .with_context(|| format!("profile `{profile_id}` user-data dir unavailable"))?;
    std::fs::create_dir_all(&udd)
        .with_context(|| format!("profile `{profile_id}` user-data dir unwritable"))?;
    if let Some(pid) = stored.meta.proxy_id.as_deref() {
        if crate::proxy::get(pid)
            .with_context(|| format!("profile `{profile_id}` proxy store unreadable"))?
            .is_none()
        {
            anyhow::bail!("profile `{profile_id}` proxy `{pid}` no longer exists");
        }
    } else if let Some(ip) = stored.meta.inline_proxy.as_ref() {
        if ip.host.is_empty() || ip.port == 0 {
            anyhow::bail!("profile `{profile_id}` inline proxy has no host/port");
        }
    }
    Ok(())
}

#[derive(Deserialize, Default)]
struct BatchStopReq {
    profile_ids: Vec<String>,
}

/// Launch several profiles in one request. Each profile reports its own
/// outcome; a failure in one does not abort the rest. Launches are throttled
/// by `concurrency` and staggered by `stagger_ms` so a big batch does not
/// spike the CPU; each failed profile gets up to `retries` extra attempts.
async fn batch_start_profiles(Json(body): Json<BatchStartReq>) -> ApiResult {
    let headless = body.headless;
    let concurrency = body.concurrency.unwrap_or(2).clamp(1, 8);
    let stagger_ms = body.stagger_ms.unwrap_or(800);
    let retries = body.retries.unwrap_or(1).min(5);

    // Dedupe while keeping the caller's order.
    let mut seen = std::collections::HashSet::new();
    let mut ids: Vec<String> = body
        .profile_ids
        .into_iter()
        .filter(|id| seen.insert(id.clone()))
        .collect();

    // Warm-up pre-flight: nothing is spawned until every launchable profile
    // has passed a cheap local check, so a broken batch (missing engine,
    // dangling proxy, unwritable dir) fails fast instead of consuming the
    // whole stagger window on doomed attempts. Turn off with `preflight:false`.
    let preflight_failed: Vec<serde_json::Value>;
    if body.preflight {
        let mut ok = Vec::with_capacity(ids.len());
        let mut bad = Vec::new();
        for id in ids.drain(..) {
            match preflight_check(&id) {
                Ok(()) => ok.push(id),
                Err(e) => bad.push(json!({ "profile_id": id, "error": e.to_string() })),
            }
        }
        ids = ok;
        preflight_failed = bad;
    } else {
        preflight_failed = Vec::new();
    }

    let sem = std::sync::Arc::new(tokio::sync::Semaphore::new(concurrency));
    let mut handles = Vec::new();
    for (idx, id) in ids.into_iter().enumerate() {
        let permit = match sem.clone().acquire_owned().await {
            Ok(p) => p,
            Err(_) => break,
        };
        let slot = idx % concurrency;
        handles.push(tokio::spawn(async move {
            let _permit = permit;
            if stagger_ms > 0 && slot > 0 {
                tokio::time::sleep(std::time::Duration::from_millis(slot as u64 * stagger_ms)).await;
            }
            let mut last_err: Option<String> = None;
            for attempt in 0..=retries {
                match crate::launch::launch_profile(&id, true, headless).await {
                    Ok(outcome) => return (id.clone(), Ok(outcome), attempt),
                    Err(e) => {
                        last_err = Some(e.to_string());
                        if attempt < retries {
                            tokio::time::sleep(std::time::Duration::from_millis(stagger_ms)).await;
                        }
                    }
                }
            }
            (id.clone(), Err(last_err.unwrap_or_default()), retries)
        }));
    }
    let mut started = Vec::new();
    let mut failed = Vec::new();
    for h in handles {
        if let Ok((id, res, attempt)) = h.await {
            match res {
                Ok(outcome) => started.push(json!({
                    "profile_id": id,
                    "pid": outcome.pid,
                    "headless": headless,
                    "cdp": outcome.cdp,
                    "attempts": attempt + 1,
                })),
                Err(e) => failed.push(json!({
                    "profile_id": id,
                    "error": e,
                    "attempts": retries + 1,
                })),
            }
        }
    }
    crate::notify_store_changed("profiles");
    Ok(Json(json!({
        "started": started,
        "failed": failed,
        "preflight_failed": preflight_failed,
        "started_count": started.len(),
        "failed_count": failed.len(),
        "preflight_failed_count": preflight_failed.len(),
        "requested_count": started.len() + failed.len() + preflight_failed.len(),
        "concurrency": concurrency,
        "stagger_ms": stagger_ms,
        "retries": retries,
        "preflight": body.preflight,
    })))
}

/// Stop several profiles in one request. Profiles that were not running are
/// reported under `not_running` rather than an error.
async fn batch_stop_profiles(Json(body): Json<BatchStopReq>) -> ApiResult {
    let tracker = crate::process::Tracker::shared();
    let mut stopped = Vec::new();
    let mut not_running = Vec::new();
    for id in body.profile_ids {
        match tracker.kill(&id).await {
            Ok(true) => stopped.push(json!({ "profile_id": id, "stopped": true })),
            Ok(false) => not_running.push(json!({ "profile_id": id, "stopped": false })),
            Err(e) => stopped.push(json!({ "profile_id": id, "stopped": false, "error": e.to_string() })),
        }
    }
    crate::notify_store_changed("profiles");
    Ok(Json(json!({
        "stopped": stopped,
        "not_running": not_running,
        "stopped_count": stopped.len(),
        "not_running_count": not_running.len(),
    })))
}

/// Start a profile by its short quick-start code; body `{ "headless": true }`.
#[derive(Deserialize, Default)]
struct StartByCodeReq {
    #[serde(default)]
    headless: bool,
}

async fn start_profile_by_code(
    Path(code): Path<String>,
    body: Option<Json<StartByCodeReq>>,
) -> ApiResult {
    let headless = body.map(|Json(b)| b.headless).unwrap_or(false);
    let profiles = crate::profile::list_all()
        .map_err(|e| err(StatusCode::INTERNAL_SERVER_ERROR, e.to_string()))?;
    let target = profiles
        .into_iter()
        .find(|p| {
            p.quick_code
                .as_deref()
                .map(|c| c.eq_ignore_ascii_case(&code))
                .unwrap_or(false)
        });
    let Some(target) = target else {
        return Err(err(
            StatusCode::NOT_FOUND,
            format!("no profile with quick code `{code}`"),
        ));
    };
    let outcome = crate::launch::launch_profile(&target.id, true, headless)
        .await
        .map_err(|e| err(StatusCode::INTERNAL_SERVER_ERROR, e.to_string()))?;
    crate::notify_store_changed("profiles");
    Ok(Json(json!({
        "profile_id": target.id,
        "name": target.name,
        "quick_code": code,
        "pid": outcome.pid,
        "headless": headless,
        "cdp": outcome.cdp,
    })))
}

#[derive(Deserialize)]
struct ImportCookiesReq {
    cookies: Vec<crate::cookies::Cookie>,
}

async fn import_cookies(Path(id): Path<String>, Json(body): Json<ImportCookiesReq>) -> ApiResult {
    // Bound account cookies: hot-apply to a running window, persist the
    // snapshot always, and mirror into the Chromium DB when stopped.
    let n = crate::cookies::account_save(&id, &body.cookies)
        .map_err(|e| err(StatusCode::INTERNAL_SERVER_ERROR, e.to_string()))?;
    if crate::is_profile_running(&id) {
        crate::cdp_min::network_set_cookies(&id, &body.cookies)
            .await
            .map_err(|e| err(StatusCode::INTERNAL_SERVER_ERROR, e.to_string()))?;
    } else {
        crate::cookies::replace(&id, &body.cookies)
            .map_err(|e| err(StatusCode::INTERNAL_SERVER_ERROR, e.to_string()))?;
    }
    Ok(Json(json!({ "imported": n, "applied_live": crate::is_profile_running(&id) })))
}

// ---- cookies robot ----

async fn robot_get(Path(id): Path<String>) -> ApiResult {
    let cfg = crate::robot::load(&id)
        .map_err(|e| err(StatusCode::INTERNAL_SERVER_ERROR, e.to_string()))?;
    Ok(Json(json!(cfg)))
}

#[derive(Deserialize)]
struct RobotSaveReq {
    config: crate::robot::RobotConfig,
}

async fn robot_save(Path(id): Path<String>, Json(body): Json<RobotSaveReq>) -> ApiResult {
    crate::robot::save(&id, &body.config)
        .map_err(|e| err(StatusCode::INTERNAL_SERVER_ERROR, e.to_string()))?;
    Ok(Json(json!({ "saved": true, "enabled": body.config.enabled })))
}

async fn robot_start(Path(id): Path<String>) -> ApiResult {
    let started = crate::robot::start(&id)
        .map_err(|e| err(StatusCode::INTERNAL_SERVER_ERROR, e.to_string()))?;
    Ok(Json(json!({ "profile_id": id, "started": started })))
}

async fn robot_stop(Path(id): Path<String>) -> ApiResult {
    let stopped = crate::robot::stop(&id);
    Ok(Json(json!({ "profile_id": id, "stopped": stopped })))
}

async fn robot_status(Path(id): Path<String>) -> ApiResult {
    Ok(Json(json!({
        "profile_id": id,
        "running": crate::robot::is_running(&id),
    })))
}

// ---- scheduled tasks (定时任务：定时跑 cookies 机器人养号) ----

#[derive(Deserialize)]
struct ScheduleBody {
    #[serde(default)]
    action: crate::scheduler::TaskAction,
    name: String,
    #[serde(default)]
    enabled: bool,
    profile_ids: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    account_scope: Option<crate::scheduler::AccountScope>,
    trigger: crate::scheduler::Trigger,
    #[serde(default)]
    start_date: String,
    #[serde(default)]
    end_date: String,
}

impl ScheduleBody {
    fn into_input(self) -> crate::scheduler::TaskInput {
        crate::scheduler::TaskInput {
            action: self.action,
            name: self.name,
            enabled: self.enabled,
            profile_ids: self.profile_ids,
            account_scope: self.account_scope,
            trigger: self.trigger,
            start_date: self.start_date,
            end_date: self.end_date,
        }
    }
}

async fn list_schedules() -> ApiResult {
    let tasks = crate::scheduler::list()
        .map_err(|e| err(StatusCode::INTERNAL_SERVER_ERROR, e.to_string()))?;
    Ok(Json(json!(tasks)))
}

async fn create_schedule(Json(body): Json<ScheduleBody>) -> ApiResult {
    let task = crate::scheduler::upsert(body.into_input(), None)
        .map_err(|e| err(StatusCode::BAD_REQUEST, e.to_string()))?;
    crate::notify_store_changed("schedules");
    Ok(Json(json!(task)))
}

async fn update_schedule(Path(id): Path<String>, Json(body): Json<ScheduleBody>) -> ApiResult {
    let task = crate::scheduler::upsert(body.into_input(), Some(&id))
        .map_err(|e| {
            if e.to_string().starts_with("no schedule") {
                err(StatusCode::NOT_FOUND, e.to_string())
            } else {
                err(StatusCode::BAD_REQUEST, e.to_string())
            }
        })?;
    crate::notify_store_changed("schedules");
    Ok(Json(json!(task)))
}

async fn delete_schedule(Path(id): Path<String>) -> ApiResult {
    let removed = crate::scheduler::delete(&id)
        .map_err(|e| err(StatusCode::INTERNAL_SERVER_ERROR, e.to_string()))?;
    crate::notify_store_changed("schedules");
    Ok(Json(json!({ "deleted": removed })))
}

async fn run_schedule(
    Extension(ctx): Extension<AuthCtx>,
    Path(id): Path<String>,
) -> ApiResult {
    // The run endpoint carries no body: a project-bound key must not fire a
    // schedule whose stored profile list reaches outside its project.
    if let AuthCtx::Key(key) = &ctx {
        if let Some(project) = key.project_id.as_deref() {
            if let Some(task) = crate::scheduler::list()
                .ok()
                .and_then(|ts| ts.into_iter().find(|t| t.id == id))
            {
                for pid in &task.profile_ids {
                    ensure_profile_in_scope(project, pid)
                        .map_err(|c| err(c, "schedule targets profiles outside this API key's project scope"))?;
                }
            }
        }
    }
    let reports = crate::scheduler::run_now(&id)
        .await
        .map_err(|e| err(StatusCode::NOT_FOUND, e.to_string()))?;
    crate::notify_store_changed("schedules");
    Ok(Json(json!({
        "schedule_id": id,
        "reports": reports.iter().map(|r| json!({
            "profile_id": r.profile_id,
            "started": r.started,
            "already_running": r.already_running,
            "error": r.error,
        })).collect::<Vec<_>>(),
    })))
}

/// Fingerprint coherence report for one profile (static + live when running).
async fn fingerprint_coherence_ep(Path(id): Path<String>) -> ApiResult {
    let report = crate::coherence::run_for(&id)
        .await
        .map_err(|e| err(StatusCode::INTERNAL_SERVER_ERROR, e.to_string()))?;
    let v = serde_json::to_value(report)
        .map_err(|e| err(StatusCode::INTERNAL_SERVER_ERROR, e.to_string()))?;
    Ok(Json(v))
}

/// POST a real webhook now; `event` defaults to "robot.started" when absent.
#[derive(Deserialize, Default)]
struct WebhookTestReq {
    #[serde(default)]
    channel: String,
    #[serde(default)]
    url: String,
    #[serde(default)]
    secret: String,
    #[serde(default)]
    serverchan_key: String,
    #[serde(default)]
    pushplus_token: String,
    #[serde(default)]
    wecom_url: String,
    #[serde(default)]
    events: Vec<String>,
    #[serde(default)]
    timeout_ms: u64,
    #[serde(default)]
    event: String,
}

async fn webhook_test_ep(Json(body): Json<WebhookTestReq>) -> ApiResult {
    let cfg = crate::webhook::WebhookSettings {
        enabled: true,
        channel: if body.channel.is_empty() { "generic".into() } else { body.channel },
        url: body.url,
        secret: body.secret,
        serverchan_key: body.serverchan_key,
        pushplus_token: body.pushplus_token,
        wecom_url: body.wecom_url,
        events: body.events,
        timeout_ms: body.timeout_ms.max(500),
    };
    let event = if body.event.is_empty() { "robot.started".to_string() } else { body.event };
    let out = crate::webhook::test(&cfg, &event)
        .await
        .map_err(|e| err(StatusCode::BAD_GATEWAY, format!("webhook test failed: {e}")))?;
    Ok(Json(out))
}

// ---- api keys (API Key 管理) ----

#[derive(Deserialize)]
struct CreateApiKeyReq {
    name: String,
    /// raw tokens: "read" / "write" ("all" == write). Empty/omitted = read-only.
    #[serde(default)]
    permissions: Vec<String>,
    /// Bound project id; set to limit this key to one project's profiles.
    #[serde(default)]
    project_id: Option<String>,
    /// Relative lifetime in seconds; omitted/0 = never expires.
    #[serde(default)]
    expires_in_secs: Option<u64>,
}

async fn list_api_keys() -> ApiResult {
    let keys = crate::api_keys::list()
        .map_err(|e| err(StatusCode::INTERNAL_SERVER_ERROR, e.to_string()))?;
    let out: Vec<Value> = keys.iter().map(crate::api_keys::public_view).collect();
    Ok(Json(json!(out)))
}

async fn create_api_key(Json(body): Json<CreateApiKeyReq>) -> ApiResult {
    let (key, secret) =
        crate::api_keys::create(crate::api_keys::CreateReq {
            name: body.name,
            permissions: body.permissions,
            project_id: body.project_id,
            expires_in_secs: body.expires_in_secs,
        })
        .map_err(|e| err(StatusCode::BAD_REQUEST, e.to_string()))?;
    // The plaintext secret is single-use: returned exactly once.
    let mut view = crate::api_keys::public_view(&key);
    if let Value::Object(m) = &mut view {
        m.insert("secret".into(), Value::String(secret));
    }
    Ok(Json(view))
}

#[derive(Deserialize)]
struct ApiKeyPatchReq {
    #[serde(default)]
    name: Option<String>,
    #[serde(default)]
    permissions: Option<Vec<String>>,
    /// Some(None) clears the project binding.
    #[serde(default)]
    project_id: Option<Option<String>>,
    /// Some(None) clears the expiry.
    #[serde(default)]
    expires_at: Option<Option<u64>>,
    #[serde(default)]
    enabled: Option<bool>,
}

async fn update_api_key(Path(id): Path<String>, Json(body): Json<ApiKeyPatchReq>) -> ApiResult {
    let key = crate::api_keys::update(
        &id,
        body.name,
        body.permissions,
        body.project_id,
        body.expires_at,
        body.enabled,
    )
    .map_err(|e| err(StatusCode::BAD_REQUEST, e.to_string()))?;
    Ok(Json(crate::api_keys::public_view(&key)))
}

async fn delete_api_key(Path(id): Path<String>) -> ApiResult {
    let removed = crate::api_keys::delete(&id)
        .map_err(|e| err(StatusCode::INTERNAL_SERVER_ERROR, e.to_string()))?;
    if !removed {
        return Err(err(StatusCode::NOT_FOUND, "api key not found"));
    }
    Ok(Json(json!({ "ok": true, "deleted": id })))
}

/// The prepend hop a chained launch/test would use, resolved from the
/// current Settings -> Network environment exactly like `launch` does.
/// `None` means no upstream is configured (chaining stays off). Shared by the
/// HTTP endpoint and the `proxy_chain_test` Tauri command.
pub fn resolve_current_upstream() -> anyhow::Result<Option<crate::settings::UpstreamProxy>> {
    let settings = crate::settings::load()?;
    Ok(match settings.network_mode.as_str() {
        "custom" => settings.network_proxy.clone(),
        "system" => crate::settings::system_proxy()
            .and_then(|raw| crate::settings::UpstreamProxy::parse_proxy_string(&raw)),
        _ => None,
    })
}

// ---- chained proxy link test (链式代理测试) ----

/// `POST /proxies/:id/test/chain`: probe hop1 (Settings network env -> bound
/// proxy), hop2 (bound proxy -> example.com), and the full chain through a
/// temporary loopback forwarder. Resolves the prepend hop exactly like
/// `launch::launch_profile_synced_inner` does.
async fn test_proxy_chain(Path(id): Path<String>) -> ApiResult {
    let entry = crate::proxy::get(&id)
        .map_err(|e| err(StatusCode::INTERNAL_SERVER_ERROR, e.to_string()))?
        .ok_or_else(|| err(StatusCode::NOT_FOUND, format!("proxy not found: {id}")))?;
    if !entry.use_upstream {
        return Err(err(
            StatusCode::BAD_REQUEST,
            "this proxy has 'use network environment as upstream' off; a chained launch would not apply",
        ));
    }
    let upstream = resolve_current_upstream()
        .map_err(|e| err(StatusCode::INTERNAL_SERVER_ERROR, e.to_string()))?;
    let Some(upstream) = upstream else {
        return Err(err(
            StatusCode::BAD_REQUEST,
            "no upstream network environment configured (Settings -> Network); set it to System or Custom to test a chain",
        ));
    };
    let outcome = crate::chain::test(&upstream, &entry).await;
    let value = serde_json::to_value(outcome)
        .map_err(|e| err(StatusCode::INTERNAL_SERVER_ERROR, e.to_string()))?;
    Ok(Json(value))
}

/// Profiles that are open right now, enriched with the profile name, folder,
/// bound proxy label and whether the cookies robot is running on it.
async fn list_running() -> ApiResult {
    let running = crate::process::Tracker::shared().running();
    let profiles = crate::profile::list_all().unwrap_or_default();
    let by_id: HashMap<&str, &crate::profile::ProfileMeta> =
        profiles.iter().map(|p| (p.id.as_str(), p)).collect();
    let proxies = crate::proxy::list().unwrap_or_default();
    let out: Vec<Value> = running
        .into_iter()
        .map(|r| {
            let meta = by_id.get(r.profile_id.as_str());
            let proxy_label = meta
                .and_then(|m| m.proxy_id.as_deref())
                .and_then(|pid| proxies.iter().find(|pr| pr.id == pid))
                .map(|pr| {
                    if !pr.name.trim().is_empty() {
                        pr.name.clone()
                    } else {
                        format!("{}:{}", pr.host, pr.port)
                    }
                });
            json!({
                "profile_id": r.profile_id,
                "name": meta.map(|m| m.name.clone()).unwrap_or_default(),
                "pid": r.pid,
                "cdp": r.cdp,
                "uptime_ms": r.uptime_ms,
                "robot_running": crate::robot::is_running(&r.profile_id),
                "folder": meta.map(|m| m.folder.clone()).unwrap_or_default(),
                "proxy": proxy_label,
                // Chain bridge port when this launch applied a chained proxy
                // (Settings network env -> bound proxy).
                "chain_port": crate::chain::port_for(&r.profile_id),
                "project_id": meta.and_then(|m| m.project_id.clone()),
                "engine_id": meta.and_then(|m| m.engine_id.clone()),
            })
        })
        .collect();
    Ok(Json(json!(out)))
}

async fn list_fingerprints() -> ApiResult {
    let all = crate::fingerprints::list_all()
        .map_err(|e| err(StatusCode::INTERNAL_SERVER_ERROR, e.to_string()))?;
    let out: Vec<Value> = all
        .into_iter()
        .map(|e| {
            json!({
                "id": e.id,
                "label": e.label,
                "platform": e.platform,
                "chrome": e.chrome,
                "gpu": e.gpu,
                "builtin": e.builtin,
            })
        })
        .collect();
    Ok(Json(json!(out)))
}

#[derive(Deserialize)]
struct AddProxyReq {
    /// "scheme://user:pass@host:port" or "host:port:user:pass"; wins over fields.
    proxy: Option<String>,
    /// socks5 | http | https | ss (default socks5).
    kind: Option<String>,
    /// Shadowsocks cipher/method; required when `kind` is "ss".
    cipher: Option<String>,
    host: Option<String>,
    port: Option<u16>,
    username: Option<String>,
    password: Option<String>,
    name: Option<String>,
    country: Option<String>,
    notes: Option<String>,
}

/// Add proxy (deduped by endpoint); returns summary.
async fn add_proxy(Json(body): Json<AddProxyReq>) -> ApiResult {
    let mut entry = if let Some(s) = body.proxy.as_ref() {
        crate::proxy::parse_single(s)
            .ok_or_else(|| err(StatusCode::BAD_REQUEST, format!("unparseable proxy: {s}")))?
    } else {
        let host = body
            .host
            .clone()
            .ok_or_else(|| err(StatusCode::BAD_REQUEST, "`proxy` string or host+port required"))?;
        let port = body
            .port
            .ok_or_else(|| err(StatusCode::BAD_REQUEST, "`port` required"))?;
        let kind = match body.kind.as_deref() {
            Some("http") => crate::proxy::ProxyKind::Http,
            Some("https") => crate::proxy::ProxyKind::Https,
            Some("ss") => {
                let cipher = body.cipher.clone().unwrap_or_default();
                if crate::ss::Cipher::from_method(&cipher).is_none() {
                    return Err(err(
                        StatusCode::BAD_REQUEST,
                        format!("kind=ss needs a supported cipher (aes-128-gcm, aes-256-gcm, chacha20-ietf-poly1305); got `{cipher}`"),
                    ));
                }
                crate::proxy::ProxyKind::Ss
            }
            _ => crate::proxy::ProxyKind::Socks5,
        };
        crate::proxy::ProxyEntry {
            id: String::new(),
            name: String::new(),
            kind,
            host,
            port,
            username: body.username.clone().unwrap_or_default(),
            password: body.password.clone().unwrap_or_default(),
            country: String::new(),
            notes: String::new(),
            cipher: body.cipher.clone().unwrap_or_default(),
            use_upstream: false,
            source_id: String::new(),
        }
    };
    // metadata overrides (applied to parsed entries too).
    if let Some(n) = body.name.filter(|s| !s.is_empty()) {
        entry.name = n;
    }
    if let Some(c) = body.country {
        entry.country = c;
    }
    if let Some(nt) = body.notes {
        entry.notes = nt;
    }
    let stored = crate::proxy::upsert_dedup(entry)
        .map_err(|e| err(StatusCode::INTERNAL_SERVER_ERROR, e.to_string()))?;
    crate::notify_store_changed("proxies");
    Ok(Json(json!({
        "id": stored.id,
        "name": stored.name,
        "kind": stored.kind,
        "host": stored.host,
        "port": stored.port,
        "country": stored.country,
    })))
}

async fn delete_proxy(Path(id): Path<String>) -> ApiResult {
    crate::proxy::delete(&id).map_err(|e| err(StatusCode::INTERNAL_SERVER_ERROR, e.to_string()))?;
    crate::notify_store_changed("proxies");
    Ok(Json(json!({ "deleted": true, "id": id })))
}

async fn list_proxies() -> ApiResult {
    let list = crate::proxy::list().map_err(|e| err(StatusCode::INTERNAL_SERVER_ERROR, e.to_string()))?;
    // Credentials never exposed over API.
    let out: Vec<Value> = list
        .into_iter()
        .map(|p| {
            json!({
                "id": p.id,
                "name": p.name,
                "kind": p.kind,
                "host": p.host,
                "port": p.port,
                "country": p.country,
            })
        })
        .collect();
    Ok(Json(json!(out)))
}

// ---- extensions ----

fn extension_json(e: &crate::extensions::ExtensionEntry, with_icon: bool) -> Value {
    json!({
        "id": e.id,
        "name": e.name,
        "version": e.version,
        "description": e.description,
        "size_bytes": e.size_bytes,
        "added_at": e.added_at,
        // Data URLs run to hundreds of kilobytes each; a listing of thirty
        // extensions is not the place for them.
        "icon": with_icon.then(|| e.icon.clone()),
    })
}

async fn list_extensions() -> ApiResult {
    let list = crate::extensions::list()
        .map_err(|e| err(StatusCode::INTERNAL_SERVER_ERROR, e.to_string()))?;
    let out: Vec<Value> = list.iter().map(|e| extension_json(e, false)).collect();
    Ok(Json(json!(out)))
}

#[derive(Deserialize)]
struct AddExtensionReq {
    /// Web Store page, a bare extension id, or a direct .crx / .zip link.
    url: Option<String>,
    /// Local .crx / .zip file, or an unpacked folder, on this machine.
    path: Option<String>,
}

/// Add to the library. The response carries the icon, since the caller has
/// just asked for exactly this one.
async fn add_extension(Json(body): Json<AddExtensionReq>) -> ApiResult {
    let entry = match (body.url.as_deref(), body.path.as_deref()) {
        (Some(u), _) if !u.is_empty() => crate::extensions::import_url(u)
            .await
            .map_err(|e| err(StatusCode::BAD_REQUEST, format!("{e:#}")))?,
        (_, Some(p)) if !p.is_empty() => {
            crate::extensions::import(std::path::Path::new(p))
                .map_err(|e| err(StatusCode::BAD_REQUEST, format!("{e:#}")))?
        }
        _ => return Err(err(StatusCode::BAD_REQUEST, "`url` or `path` required")),
    };
    crate::notify_store_changed("extensions");
    Ok(Json(extension_json(&entry, true)))
}

async fn delete_extension(Path(id): Path<String>) -> ApiResult {
    crate::extensions::delete(&id)
        .map_err(|e| err(StatusCode::INTERNAL_SERVER_ERROR, e.to_string()))?;
    crate::notify_store_changed("extensions");
    Ok(Json(json!({ "deleted": true, "id": id })))
}

// ---- bookmarks ----

async fn list_bookmarks() -> ApiResult {
    let list = crate::bookmarks::list()
        .map_err(|e| err(StatusCode::INTERNAL_SERVER_ERROR, e.to_string()))?;
    Ok(Json(serde_json::to_value(list).unwrap_or(Value::Null)))
}

#[derive(Deserialize)]
struct BookmarkReq {
    /// Present = update that bookmark; absent = a new one.
    id: Option<String>,
    url: String,
    /// Blank uses the address itself.
    title: Option<String>,
    /// Launcher folder; "" (or absent) means every profile.
    folder: Option<String>,
}

/// Upsert. Profiles pick the change up on their next launch, not immediately —
/// the bookmarks file is written just before the browser reads it.
async fn save_bookmark(Json(body): Json<BookmarkReq>) -> ApiResult {
    let saved = crate::bookmarks::save(crate::bookmarks::Bookmark {
        id: body.id.unwrap_or_default(),
        title: body.title.unwrap_or_default(),
        url: body.url,
        folder: body.folder.unwrap_or_default(),
    })
    .map_err(|e| err(StatusCode::BAD_REQUEST, e.to_string()))?;
    crate::notify_store_changed("bookmarks");
    Ok(Json(serde_json::to_value(saved).unwrap_or(Value::Null)))
}

async fn delete_bookmark(Path(id): Path<String>) -> ApiResult {
    crate::bookmarks::delete(&id)
        .map_err(|e| err(StatusCode::INTERNAL_SERVER_ERROR, e.to_string()))?;
    crate::notify_store_changed("bookmarks");
    Ok(Json(json!({ "deleted": true, "id": id })))
}

// ---- trash ----

async fn list_trash() -> ApiResult {
    let list = crate::trash::list()
        .map_err(|e| err(StatusCode::INTERNAL_SERVER_ERROR, e.to_string()))?;
    Ok(Json(serde_json::to_value(list).unwrap_or(Value::Null)))
}

/// Puts the profile back under its own id, so anything that referenced it
/// still points at it.
async fn restore_trash(Path(id): Path<String>) -> ApiResult {
    let meta = crate::trash::restore(&id)
        .map_err(|e| err(StatusCode::NOT_FOUND, e.to_string()))?;
    crate::notify_store_changed("profiles");
    Ok(Json(serde_json::to_value(meta).unwrap_or(Value::Null)))
}

/// Deletes the archive for good. There is nothing after this.
async fn purge_trash(Path(id): Path<String>) -> ApiResult {
    crate::trash::purge(&id)
        .map_err(|e| err(StatusCode::INTERNAL_SERVER_ERROR, e.to_string()))?;
    crate::notify_store_changed("trash");
    Ok(Json(json!({ "purged": true, "id": id })))
}

async fn list_folders() -> ApiResult {
    let metas = crate::profile::list_all().map_err(|e| err(StatusCode::INTERNAL_SERVER_ERROR, e.to_string()))?;
    let mut set = std::collections::BTreeSet::new();
    for m in metas {
        if !m.folder.is_empty() {
            set.insert(m.folder);
        }
    }
    Ok(Json(json!(set.into_iter().collect::<Vec<_>>())))
}

/// Normalize platform string to library tag vocabulary.
fn normalize_platform(p: &str) -> String {
    match p.trim().to_lowercase().as_str() {
        "windows" | "win" => "Windows".into(),
        "linux" => "Linux".into(),
        "mac" | "macos" | "osx" | "darwin" => "macOS".into(),
        other => other.to_string(),
    }
}

/// Random fingerprint id for platform (host OS when None); falls back to all.
fn random_fingerprint_for(platform: Option<&str>) -> Result<String, ApiError> {
    let want = platform
        .map(normalize_platform)
        .unwrap_or_else(crate::host_platform);
    let all = crate::fingerprints::list_all()
        .map_err(|e| err(StatusCode::INTERNAL_SERVER_ERROR, e.to_string()))?;
    if all.is_empty() {
        return Err(err(StatusCode::NOT_FOUND, "fingerprint library is empty"));
    }
    let matching: Vec<crate::fingerprints::LibraryEntry> = all
        .iter()
        .filter(|e| e.platform.eq_ignore_ascii_case(&want))
        .cloned()
        .collect();
    let pool = if matching.is_empty() { all } else { matching };
    let idx = (uuid::Uuid::new_v4().as_bytes()[0] as usize) % pool.len();
    Ok(pool[idx].id.clone())
}

/// Fingerprint id matching a platform (normalised) and, when given, a
/// Chrome major (from the template's client-hints brand version). Falls back
/// to platform-only, then to the whole library, so a request never hard-fails
/// just because no exact template exists. Used by the AI agent for custom
/// profile creation.
pub(crate) fn pick_fingerprint(
    platform: Option<&str>,
    chrome_major: Option<&str>,
) -> Result<String, ApiError> {
    let want = platform
        .map(normalize_platform)
        .unwrap_or_else(crate::host_platform);
    let all = crate::fingerprints::list_all()
        .map_err(|e| err(StatusCode::INTERNAL_SERVER_ERROR, e.to_string()))?;
    if all.is_empty() {
        return Err(err(StatusCode::NOT_FOUND, "fingerprint library is empty"));
    }
    let same_platform = |e: &crate::fingerprints::LibraryEntry| {
        let plat = e.platform.trim();
        !plat.is_empty() && (plat.contains(&want) || want.contains(plat))
    };
    let wants_chrome = chrome_major.and_then(|c| c.trim().parse::<u32>().ok());
    let matching_chrome = |e: &crate::fingerprints::LibraryEntry| {
        match wants_chrome {
            Some(v) => {
                e.chrome.trim().parse::<u32>().map(|c| c == v).unwrap_or(false)
            }
            None => true,
        }
    };
    let mut pool: Vec<&crate::fingerprints::LibraryEntry> = all
        .iter()
        .filter(|e| same_platform(e) && matching_chrome(e))
        .collect();
    if pool.is_empty() {
        // No exact platform+version template: relax to platform only. If that
        // is still empty (mostly bare imports), fall back to everything.
        pool = all.iter().filter(|e| same_platform(e)).collect();
    }
    if pool.is_empty() {
        pool = all.iter().collect();
    }
    let idx = (uuid::Uuid::new_v4().as_bytes()[0] as usize) % pool.len();
    Ok(pool[idx].id.clone())
}

/// Fresh fingerprint config for a platform (host default when None) — used by
/// the AI agent for custom creation and one-click repair. Fills default noise
/// and strips the `_meta` envelope like `new_fingerprint_impl`.
pub(crate) fn build_fresh_fingerprint(
    platform: Option<&str>,
) -> Result<serde_json::Map<String, Value>, String> {
    build_fresh_fingerprint_ver(platform, None)
}

/// Same as `build_fresh_fingerprint`, but also lets the AI agent request a
/// specific Chrome major (e.g. "138"). Falls back gracefully (platform-only,
/// then whole library) when no exact template exists.
pub(crate) fn build_fresh_fingerprint_ver(
    platform: Option<&str>,
    chrome_major: Option<&str>,
) -> Result<serde_json::Map<String, Value>, String> {
    let fid = pick_fingerprint(platform, chrome_major).map_err(|e| e.to_string())?;
    let mut cfg = crate::build_fingerprint_config(crate::main_window().as_ref(), &fid)
        .map_err(|e| e.to_string())?;
    cfg.remove("_meta");
    crate::ensure_default_noise(&mut cfg);
    Ok(cfg)
}


// ---- request-log endpoints ----

#[derive(Deserialize)]
struct LogsTailReq {
    lines: Option<usize>,
}

/// Latest log lines (last file only) + the log directory.
async fn logs_tail(Query(q): Query<LogsTailReq>) -> ApiResult {
    let dir = log_dir().map_err(|e| err(StatusCode::INTERNAL_SERVER_ERROR, e))?;
    let mut lines: Vec<String> = Vec::new();
    if let Ok(rd) = std::fs::read_dir(&dir) {
        let mut files: Vec<_> = rd.filter_map(|e| e.ok()).collect();
        files.sort_by_key(|e| e.file_name());
        if let Some(last) = files.last() {
            if let Ok(body) = std::fs::read_to_string(last.path()) {
                lines = body.lines().map(|l| l.to_string()).collect();
            }
        }
    }
    let want = q.lines.unwrap_or(200).min(2000);
    let start = lines.len().saturating_sub(want);
    Ok(Json(json!({
        "enabled": log_enabled(),
        "dir": dir.display().to_string(),
        "lines": lines[start..].to_vec(),
    })))
}

#[derive(Deserialize)]
struct LogsEnableReq {
    enabled: bool,
}

/// Live toggle: `POST /logs/enable` with {"enabled": true|false}.
/// Persists to Settings so the next app start keeps the choice.
async fn logs_enable(Json(body): Json<LogsEnableReq>) -> ApiResult {
    set_log_enabled(body.enabled);
    let _ = crate::settings::update(|s| {
        s.api_log_enabled = body.enabled;
        Ok(())
    });
    Ok(Json(json!({ "enabled": log_enabled(), "dir": log_dir().map(|d| d.display().to_string()).unwrap_or_default() })))
}

// ---- automation scripts (自动化脚本引擎) ----

#[derive(Deserialize)]
struct ScriptBody {
    id: Option<String>,
    name: String,
    #[serde(default)]
    description: String,
    #[serde(default)]
    steps: Vec<crate::scripts::Step>,
}

#[derive(Deserialize)]
struct ScriptRunBody {
    profile_id: String,
    #[serde(default)]
    headless: bool,
}

#[derive(Deserialize)]
struct ProfileActionBody {
    profile_id: String,
}

#[derive(Deserialize)]
struct ScriptTestBody {
    profile_id: String,
    step: crate::scripts::Step,
}

async fn list_scripts() -> ApiResult {
    let scripts = crate::scripts::list()
        .map_err(|e| err(StatusCode::INTERNAL_SERVER_ERROR, e.to_string()))?;
    Ok(Json(json!(scripts)))
}

async fn create_script(Json(body): Json<ScriptBody>) -> ApiResult {
    let input = crate::scripts::ScriptInput {
        id: body.id.unwrap_or_default(),
        name: body.name,
        description: body.description,
        steps: body.steps,
    };
    let script = crate::scripts::save_entry(input)
        .map_err(|e| err(StatusCode::BAD_REQUEST, e.to_string()))?;
    crate::notify_store_changed("scripts");
    Ok(Json(json!(script)))
}

async fn update_script(Path(id): Path<String>, Json(body): Json<ScriptBody>) -> ApiResult {
    let input = crate::scripts::ScriptInput {
        id,
        name: body.name,
        description: body.description,
        steps: body.steps,
    };
    let script = crate::scripts::save_entry(input)
        .map_err(|e| {
            if e.to_string().starts_with("no script") {
                err(StatusCode::NOT_FOUND, e.to_string())
            } else {
                err(StatusCode::BAD_REQUEST, e.to_string())
            }
        })?;
    crate::notify_store_changed("scripts");
    Ok(Json(json!(script)))
}

async fn delete_script(Path(id): Path<String>) -> ApiResult {
    let removed = crate::scripts::delete(&id)
        .map_err(|e| err(StatusCode::INTERNAL_SERVER_ERROR, e.to_string()))?;
    crate::notify_store_changed("scripts");
    Ok(Json(json!({ "deleted": removed })))
}

/// POST /scripts/:id/run — replay a saved script on one profile.
async fn run_script_ep(Path(id): Path<String>, Json(body): Json<ScriptRunBody>) -> ApiResult {
    let started = crate::scripts::start(&body.profile_id, &id, body.headless)
        .map_err(|e| err(StatusCode::BAD_REQUEST, e.to_string()))?;
    Ok(Json(json!({
        "script_id": id,
        "profile_id": body.profile_id,
        "started": started,
    })))
}

async fn stop_script_ep(Path(id): Path<String>) -> ApiResult {
    let stopped = crate::scripts::stop(&id);
    Ok(Json(json!({ "profile_id": id, "stopped": stopped })))
}

async fn script_status_ep(Path(id): Path<String>) -> ApiResult {
    let st = crate::scripts::status(&id);
    Ok(Json(json!(st)))
}

/// POST /scripts/record/start — instrument a live profile and capture steps.
async fn script_record_start(Json(body): Json<ProfileActionBody>) -> ApiResult {
    crate::scripts::record_start(&body.profile_id)
        .await
        .map_err(|e| err(StatusCode::BAD_REQUEST, e.to_string()))?;
    Ok(Json(json!({ "profile_id": body.profile_id, "recording": true })))
}

/// POST /scripts/record/stop — flush captured steps and return them.
async fn script_record_stop(Json(body): Json<ProfileActionBody>) -> ApiResult {
    let steps = crate::scripts::record_stop(&body.profile_id)
        .await
        .map_err(|e| err(StatusCode::BAD_REQUEST, e.to_string()))?;
    Ok(Json(json!({ "profile_id": body.profile_id, "steps": steps })))
}

async fn script_record_status(Path(id): Path<String>) -> ApiResult {
    let info = crate::scripts::record_status(&id);
    Ok(Json(json!(info)))
}

/// POST /profiles/:id/script/test — run a single step and report the outcome.
async fn script_test_ep(Json(body): Json<ScriptTestBody>) -> ApiResult {
    let step_desc = body.step.describe();
    crate::scripts::test_step(&body.profile_id, &body.step)
        .await
        .map_err(|e| err(StatusCode::BAD_REQUEST, e.to_string()))?;
    Ok(Json(json!({ "ok": true, "profile_id": body.profile_id, "step": step_desc })))
}


// ---- engine-level network interception & init-script injection (external agents) ----
// These bridge the built-in agent capabilities (fetch_intercept rules; CDP
// Page.addScriptToEvaluateOnNewDocument init scripts) to external REST
// clients / the MCP server. net-rules live in backend memory and are
// re-applied on profile launch; init-scripts require a RUNNING profile.

/// PUT /profiles/:id/net-rules — upsert one protocol-level interception rule.
/// Body is a NetRule JSON: { id, url (glob, * wildcard), method?, block?,
/// request?{url,method,headers,post_data}, response?{status,headers,
/// content_type,body,mock,mock_status} }.
async fn set_net_rule(Path(id): Path<String>, Json(rule): Json<Value>) -> ApiResult {
    let rule: crate::fetch_intercept::NetRule = serde_json::from_value(rule)
        .map_err(|e| err(StatusCode::BAD_REQUEST, format!("invalid network rule: {e}")))?;
    let out = crate::fetch_intercept::set_rule(&id, &rule)
        .map_err(|e| err(StatusCode::BAD_REQUEST, e.to_string()))?;
    Ok(Json(out))
}

/// GET /profiles/:id/net-rules — list active interception rules for a profile.
async fn list_net_rules(Path(id): Path<String>) -> ApiResult {
    let out = crate::fetch_intercept::list_rules(&id)
        .map_err(|e| err(StatusCode::INTERNAL_SERVER_ERROR, e.to_string()))?;
    Ok(Json(out))
}

/// DELETE /profiles/:id/net-rules/:rule_id — remove one rule and refresh worker.
async fn delete_net_rule(Path((id, rule_id)): Path<(String, String)>) -> ApiResult {
    let out = crate::fetch_intercept::remove_rule(&id, &rule_id)
        .map_err(|e| err(StatusCode::NOT_FOUND, e.to_string()))?;
    Ok(Json(out))
}

/// DELETE /profiles/:id/net-rules — clear every rule and stop the worker.
async fn clear_net_rules(Path(id): Path<String>) -> ApiResult {
    let out = crate::fetch_intercept::clear_rules(&id)
        .map_err(|e| err(StatusCode::INTERNAL_SERVER_ERROR, e.to_string()))?;
    Ok(Json(out))
}

// ---- WebSocket / SSE frames ----

/// GET /profiles/:id/ws-frames — captured WebSocket / SSE frames, oldest
/// first. Without this the only trace of a socket is its HTTP upgrade.
///
/// 查询参数直接用 `packet_capture::FrameQuery`（REST 与 Tauri 命令共用一个
/// 结构，字段名不会漂移）：`limit` / `ws_id` / `direction` / `url`，P1-γ 起
/// 多一个 `before_seq` 游标用于"加载更早"。
async fn list_frames_ep(
    Path(id): Path<String>,
    Query(q): Query<crate::packet_capture::FrameQuery>,
) -> ApiResult {
    Ok(Json(crate::packet_capture::list_frames(&id, &q)))
}

/// DELETE /profiles/:id/ws-frames — drop every captured frame.
async fn clear_frames_ep(Path(id): Path<String>) -> ApiResult {
    Ok(Json(crate::packet_capture::clear_frames(&id)))
}

// ---- interactive breakpoints (断点) ----

/// GET /profiles/:id/breakpoint — rules（带命中数）+ parked requests, oldest first.
async fn get_breakpoint_ep(Path(id): Path<String>) -> ApiResult {
    let holds = crate::fetch_intercept::list_holds(&id);
    Ok(Json(json!({
        "profile_id": id,
        "rules": crate::fetch_intercept::list_breakpoint_rules(&id)["rules"],
        "count": holds["count"],
        "holds": holds["holds"],
    })))
}

/// PUT /profiles/:id/breakpoint — 整表替换规则。停用/删除规则不会动已停住的
/// 请求：把它们丢掉等于让页面永挂。
async fn set_breakpoint_ep(
    Path(id): Path<String>,
    Json(rules): Json<Vec<crate::fetch_intercept::BreakpointRule>>,
) -> ApiResult {
    let out = crate::fetch_intercept::set_breakpoint_rules(&id, rules)
        .map_err(|e| err(StatusCode::BAD_REQUEST, e.to_string()))?;
    Ok(Json(out))
}

#[derive(Deserialize)]
struct BpRuleBody {
    rule: crate::fetch_intercept::BreakpointRule,
}

/// POST /profiles/:id/breakpoint/rules — 新增或替换一条规则。
async fn upsert_bp_rule_ep(
    Path(id): Path<String>,
    Json(body): Json<BpRuleBody>,
) -> ApiResult {
    let out = crate::fetch_intercept::upsert_breakpoint_rule(&id, body.rule)
        .map_err(|e| err(StatusCode::BAD_REQUEST, e.to_string()))?;
    Ok(Json(out))
}

/// DELETE /profiles/:id/breakpoint/rules/:rule_id
async fn delete_bp_rule_ep(Path((id, rule_id)): Path<(String, String)>) -> ApiResult {
    let out = crate::fetch_intercept::delete_breakpoint_rule(&id, &rule_id)
        .map_err(|e| err(StatusCode::BAD_REQUEST, e.to_string()))?;
    Ok(Json(out))
}

#[derive(Deserialize)]
struct BpResetBody {
    rule_id: Option<String>,
}

/// POST /profiles/:id/breakpoint/reset-hits — 清零命中计数（单条或全部）。
async fn bp_reset_hits_ep(Path(id): Path<String>, body: Option<Json<BpResetBody>>) -> ApiResult {
    let rule_id = body.and_then(|b| b.0.rule_id);
    let out = crate::fetch_intercept::reset_breakpoint_hits(&id, rule_id)
        .map_err(|e| err(StatusCode::BAD_REQUEST, e.to_string()))?;
    Ok(Json(out))
}

#[derive(Deserialize)]
struct BpTestBody {
    url: String,
    method: Option<String>,
    resource_type: Option<String>,
    status: Option<u16>,
}

/// POST /profiles/:id/breakpoint/test — 干跑一次匹配，回答「会不会停、停在哪条」。
async fn bp_test_ep(Path(id): Path<String>, Json(body): Json<BpTestBody>) -> ApiResult {
    let out = crate::fetch_intercept::bp_test(
        &id,
        &body.url,
        body.method.as_deref().unwrap_or("GET"),
        body.resource_type.as_deref().unwrap_or(""),
        body.status,
    )
    .map_err(|e| err(StatusCode::BAD_REQUEST, e.to_string()))?;
    Ok(Json(out))
}

#[derive(Deserialize)]
struct BpContinueResponseBody {
    status: Option<u16>,
    headers: Option<std::collections::BTreeMap<String, String>>,
}

/// POST /profiles/:id/breakpoint/holds/:key/continue-response — 响应侧放行
/// （只能改状态码 + 响应头）。
async fn bp_continue_response_ep(
    Path((id, key)): Path<(String, String)>,
    Json(body): Json<BpContinueResponseBody>,
) -> ApiResult {
    let out = crate::fetch_intercept::bp_continue_response(&id, &key, body.status, body.headers)
        .map_err(|e| err(StatusCode::BAD_REQUEST, e.to_string()))?;
    Ok(Json(out))
}

#[derive(Deserialize)]
struct BpFulfillBody {
    status: Option<u16>,
    headers: Option<std::collections::BTreeMap<String, String>>,
    body: String,
    mime: Option<String>,
}

/// POST /profiles/:id/breakpoint/holds/:key/fulfill — 响应侧伪造整体响应。
async fn bp_fulfill_ep(
    Path((id, key)): Path<(String, String)>,
    Json(body): Json<BpFulfillBody>,
) -> ApiResult {
    let out = crate::fetch_intercept::bp_fulfill(&id, &key, body.status, body.headers, body.body, body.mime)
        .map_err(|e| err(StatusCode::BAD_REQUEST, e.to_string()))?;
    Ok(Json(out))
}

/// GET /profiles/:id/breakpoint/holds — parked requests only.
async fn list_holds_ep(Path(id): Path<String>) -> ApiResult {
    Ok(Json(crate::fetch_intercept::list_holds(&id)))
}

#[derive(Deserialize)]
struct BpContinueBody {
    url: Option<String>,
    method: Option<String>,
    headers: Option<std::collections::BTreeMap<String, String>>,
    post_data: Option<String>,
}

/// POST /profiles/:id/breakpoint/holds/:key/continue — release, optionally
/// with edits applied on the way out.
async fn bp_continue_ep(
    Path((id, key)): Path<(String, String)>,
    Json(body): Json<BpContinueBody>,
) -> ApiResult {
    let out = crate::fetch_intercept::bp_continue(&id, &key, body.url, body.method, body.headers, body.post_data)
        .map_err(|e| err(StatusCode::BAD_REQUEST, e.to_string()))?;
    Ok(Json(out))
}

#[derive(Deserialize)]
struct BpFailBody {
    reason: Option<String>,
}

/// POST /profiles/:id/breakpoint/holds/:key/fail — fail the parked request.
async fn bp_fail_ep(Path((id, key)): Path<(String, String)>, Json(body): Json<BpFailBody>) -> ApiResult {
    let out = crate::fetch_intercept::bp_fail(&id, &key, body.reason)
        .map_err(|e| err(StatusCode::BAD_REQUEST, e.to_string()))?;
    Ok(Json(out))
}

/// POST /profiles/:id/breakpoint/holds/continue-all — release everything.
async fn bp_continue_all_ep(Path(id): Path<String>) -> ApiResult {
    let out = crate::fetch_intercept::bp_continue_all(&id)
        .map_err(|e| err(StatusCode::INTERNAL_SERVER_ERROR, e.to_string()))?;
    Ok(Json(out))
}

// ---- HAR import & session archives ----

/// POST /profiles/:id/packets/import-har — import a HAR document into the
/// buffer (rows are marked type "Imported").
async fn import_har_ep(Path(id): Path<String>, Json(har): Json<Value>) -> ApiResult {
    let out = crate::packet_capture::import_har(&id, &har)
        .map_err(|e| err(StatusCode::BAD_REQUEST, e.to_string()))?;
    Ok(Json(out))
}

#[derive(Deserialize)]
struct TailLoadBody {
    /// 装载条数（缺省 2000，上限 50000）。
    limit: Option<usize>,
}

/// POST /profiles/:id/packets/load-persisted — pull the tail of the profile's
/// persisted JSONL into the in-memory buffer so history is queryable like live
/// traffic (same store, same indexes).
async fn load_persisted_ep(Path(id): Path<String>, body: Option<Json<TailLoadBody>>) -> ApiResult {
    let limit = body.and_then(|b| b.0.limit);
    let out = crate::packet_capture::load_persisted(&id, limit)
        .map_err(|e| err(StatusCode::BAD_REQUEST, format!("{e:#}")))?;
    Ok(Json(out))
}

#[derive(Deserialize)]
struct ArchiveSaveBody {
    name: String,
}

/// POST /profiles/:id/packet-archives — snapshot the current capture.
async fn archive_save_ep(Path(id): Path<String>, Json(body): Json<ArchiveSaveBody>) -> ApiResult {
    let out = crate::packet_capture::archive_save(&id, &body.name)
        .map_err(|e| err(StatusCode::BAD_REQUEST, e.to_string()))?;
    Ok(Json(out))
}

/// GET /packet-archives — saved archives, newest first.
async fn archive_list_ep() -> ApiResult {
    let out = crate::packet_capture::archive_list()
        .map_err(|e| err(StatusCode::INTERNAL_SERVER_ERROR, e.to_string()))?;
    Ok(Json(out))
}

/// POST /profiles/:id/packet-archives/:name/load — load back, replacing the
/// profile's current buffer.
async fn archive_load_ep(Path((id, name)): Path<(String, String)>) -> ApiResult {
    let out = crate::packet_capture::archive_load(&id, &name)
        .map_err(|e| err(StatusCode::NOT_FOUND, e.to_string()))?;
    Ok(Json(out))
}

/// DELETE /packet-archives/:name — drop an archive.
async fn archive_delete_ep(Path(name): Path<String>) -> ApiResult {
    let out = crate::packet_capture::archive_delete(&name)
        .map_err(|e| err(StatusCode::INTERNAL_SERVER_ERROR, e.to_string()))?;
    Ok(Json(out))
}

/// GET /test-cases/:case_id/report — render + save the HTML report, return
/// the file path.
async fn test_case_report_ep(Path(case_id): Path<String>) -> ApiResult {
    let out = crate::test_case::save_report(&case_id, None)
        .map_err(|e| err(StatusCode::BAD_REQUEST, e.to_string()))?;
    Ok(Json(out))
}

// ---- reusable rule sets (可复用规则组) ----

/// GET /net-rule-sets — every saved rule set, newest first.
async fn list_rule_sets_ep() -> ApiResult {
    let out = crate::fetch_intercept::list_rule_sets()
        .map_err(|e| err(StatusCode::INTERNAL_SERVER_ERROR, e.to_string()))?;
    Ok(Json(out))
}

#[derive(Deserialize)]
struct RuleSetBody {
    name: String,
    rules: Vec<crate::fetch_intercept::NetRule>,
}

/// POST /net-rule-sets — create or replace a named rule set.
async fn save_rule_set_ep(Json(body): Json<RuleSetBody>) -> ApiResult {
    let out = crate::fetch_intercept::save_rule_set(&body.name, body.rules)
        .map_err(|e| err(StatusCode::BAD_REQUEST, e.to_string()))?;
    Ok(Json(out))
}

/// DELETE /net-rule-sets/:name — drop a saved rule set.
async fn delete_rule_set_ep(Path(name): Path<String>) -> ApiResult {
    let out = crate::fetch_intercept::delete_rule_set(&name)
        .map_err(|e| err(StatusCode::INTERNAL_SERVER_ERROR, e.to_string()))?;
    Ok(Json(out))
}

#[derive(Deserialize)]
struct ApplyRuleSetBody {
    name: String,
}

/// POST /profiles/:id/net-rules/apply-set — copy a saved set onto a profile,
/// replacing its current rules. This is what makes an interception setup
/// reusable across environments and runs.
async fn apply_rule_set_ep(Path(id): Path<String>, Json(body): Json<ApplyRuleSetBody>) -> ApiResult {
    let out = crate::fetch_intercept::apply_rule_set(&id, &body.name)
        .map_err(|e| err(StatusCode::NOT_FOUND, e.to_string()))?;
    Ok(Json(out))
}

// ---- network shaping (限速 / 弱网 / 离线) ----

/// GET /profiles/:id/throttle — current shaping, or null (real network).
async fn get_throttle_ep(Path(id): Path<String>) -> ApiResult {
    Ok(Json(json!({
        "profile_id": id,
        "throttle": crate::fetch_intercept::throttle_of(&id),
    })))
}

/// PUT /profiles/:id/throttle — inject slow-network conditions into a live
/// browser. Body: { latency_ms?, download_bps?, upload_bps?, offline? }.
/// An empty body (or `null`) clears the shaping.
async fn set_throttle_ep(Path(id): Path<String>, Json(body): Json<Value>) -> ApiResult {
    let th: Option<crate::fetch_intercept::Throttle> = if body.is_null() {
        None
    } else {
        serde_json::from_value(body)
            .map_err(|e| err(StatusCode::BAD_REQUEST, format!("invalid throttle: {e}")))?
    };
    let out = crate::fetch_intercept::set_throttle(&id, th)
        .map_err(|e| err(StatusCode::BAD_REQUEST, e.to_string()))?;
    Ok(Json(out))
}

// ---- HAR baselines (接口契约回归) ----

#[derive(Deserialize)]
struct BaselineBody {
    name: String,
}

/// POST /profiles/:id/har-baselines — snapshot the current capture as a
/// baseline.
async fn create_baseline_ep(Path(id): Path<String>, Json(body): Json<BaselineBody>) -> ApiResult {
    let out = crate::packet_diff::create_baseline(&id, &body.name)
        .map_err(|e| err(StatusCode::BAD_REQUEST, e.to_string()))?;
    Ok(Json(out))
}

/// GET /profiles/:id/har-baselines — saved baselines for a profile.
async fn list_baselines_ep(Path(id): Path<String>) -> ApiResult {
    let out = crate::packet_diff::list_baselines(&id)
        .map_err(|e| err(StatusCode::INTERNAL_SERVER_ERROR, e.to_string()))?;
    Ok(Json(out))
}

/// GET /profiles/:id/har-baselines/:name/diff — compare the current capture
/// against a baseline: added / removed endpoints, status changes, request and
/// response field changes, latency regressions.
async fn diff_baseline_ep(Path((id, name)): Path<(String, String)>) -> ApiResult {
    let out = crate::packet_diff::diff(&id, &name)
        .map_err(|e| err(StatusCode::NOT_FOUND, e.to_string()))?;
    Ok(Json(out))
}

/// DELETE /profiles/:id/har-baselines/:name — drop a baseline.
async fn delete_baseline_ep(Path((id, name)): Path<(String, String)>) -> ApiResult {
    let out = crate::packet_diff::delete_baseline(&id, &name)
        .map_err(|e| err(StatusCode::INTERNAL_SERVER_ERROR, e.to_string()))?;
    Ok(Json(out))
}

// ---- packet compare (两次抓包运行对比) ----

/// GET /packet-archives/:name/snapshot — a comparable summary of one archive.
async fn archive_snapshot_ep(Path(name): Path<String>) -> ApiResult {
    let out = crate::packet_compare::snapshot(&name)
        .map_err(|e| err(StatusCode::NOT_FOUND, e.to_string()))?;
    Ok(Json(serde_json::to_value(out).unwrap_or(json!({}))))
}

/// GET /packet-compares?baseline=&current= — compare two archives
/// request by request: added / removed endpoints, status changes, latency
/// regressions, response-body growth.
///
/// 与 `/har-baselines/:name/diff` 的分工：那是**契约**对比（字段结构），
/// 这是**运行时**对比（状态 / 耗时 / 体积）。
///
/// 路径用独立前缀而不是 `/packet-archives/compare` —— 后者会和
/// `/packet-archives/:name` 的参数段抢同一层路由。
async fn compare_archives_ep(Query(q): Query<CompareQuery>) -> ApiResult {
    let out = crate::packet_compare::compare_archives(&q.baseline, &q.current)
        .map_err(|e| err(StatusCode::BAD_REQUEST, e.to_string()))?;
    Ok(Json(out))
}

#[derive(serde::Deserialize)]
struct CompareQuery {
    baseline: String,
    current: String,
}

#[derive(serde::Deserialize)]
struct FindingsQuery {
    limit: Option<usize>,
    /// 给一个归档名才做相对判断（新域名 / 延迟劣化 / 尖峰）。
    baseline: Option<String>,
}

/// GET /profiles/:id/packet-findings?limit=&baseline= — 扫当前抓包缓冲的异常。
///
/// 与用例里的 findings 同一个引擎，区别是**不用建用例**：跑完一轮流程随手
/// 问一句"哪里有不对劲"。findings 不判成败，所以这里也永远返回 200。
async fn packet_findings_ep(Path(id): Path<String>, Query(q): Query<FindingsQuery>) -> ApiResult {
    let out = crate::packet_findings::scan(&id, q.limit.unwrap_or(500), q.baseline.as_deref())
        .map_err(|e| err(StatusCode::BAD_REQUEST, e.to_string()))?;
    Ok(Json(out))
}// ---- saved capture views (保存的搜索视图) ----
/// GET /packet-views — saved reusable search filters.
async fn views_list_ep() -> ApiResult {
    let out = crate::packet_views::list_json()
        .map_err(|e| err(StatusCode::INTERNAL_SERVER_ERROR, e.to_string()))?;
    Ok(Json(out))
}

/// POST /packet-views — save the current search filters under a name.
async fn views_save_ep(
    Json(body): Json<SaveViewBody>,
) -> ApiResult {
    let v = crate::packet_views::save_view(&body.name, body.query)
        .map_err(|e| err(StatusCode::BAD_REQUEST, e.to_string()))?;
    Ok(Json(serde_json::to_value(v).unwrap_or(json!({}))))
}

/// DELETE /packet-views/:id — drop a saved view.
async fn views_delete_ep(Path(id): Path<String>) -> ApiResult {
    let removed = crate::packet_views::delete(&id)
        .map_err(|e| err(StatusCode::INTERNAL_SERVER_ERROR, e.to_string()))?;
    Ok(Json(json!({ "ok": true, "removed": removed })))
}

#[derive(serde::Deserialize)]
struct SaveViewBody {
    name: String,
    query: crate::packet_store::PacketQuery,
}

// ---- test cases (用例与断言) ----

/// GET /test-cases — every saved case, newest first.
async fn list_test_cases_ep() -> ApiResult {
    let cases = crate::test_case::list()
        .map_err(|e| err(StatusCode::INTERNAL_SERVER_ERROR, e.to_string()))?;
    Ok(Json(json!({ "count": cases.len(), "cases": cases })))
}

/// GET /test-cases/kinds — assertion kinds the runner understands.
async fn test_case_kinds_ep() -> ApiResult {
    Ok(Json(crate::test_case::kinds()))
}

/// POST /test-cases — create or update a case.
async fn save_test_case_ep(Json(body): Json<crate::test_case::CaseInput>) -> ApiResult {
    let case = crate::test_case::save(body)
        .map_err(|e| err(StatusCode::BAD_REQUEST, e.to_string()))?;
    Ok(Json(json!(case)))
}

/// DELETE /test-cases/:id — drop a case.
async fn delete_test_case_ep(Path(id): Path<String>) -> ApiResult {
    let out = crate::test_case::delete(&id)
        .map_err(|e| err(StatusCode::INTERNAL_SERVER_ERROR, e.to_string()))?;
    Ok(Json(out))
}

/// POST /profiles/:id/test-cases/:case_id/run — run a case against a profile.
/// Blocks for the case's observation window, so callers should use a generous
/// client timeout (window_ms + a few seconds).
async fn run_test_case_ep(Path((id, case_id)): Path<(String, String)>) -> ApiResult {
    let out = crate::test_case::run(&id, &case_id)
        .await
        .map_err(|e| err(StatusCode::BAD_REQUEST, e.to_string()))?;
    Ok(Json(out))
}

#[derive(Deserialize)]
struct MatrixBody {
    profile_ids: Vec<String>,
    timeout_ms: Option<u64>,
}

/// POST /profiles/:id/test-cases/:case_id/run-vars — run a case once per
/// variable combination.
///
/// Orthogonal to the environment matrix: the matrix changes *where* the case
/// runs, variable sets change *what* it runs against.
async fn run_test_case_vars_ep(
    Path((id, case_id)): Path<(String, String)>,
    Json(body): Json<RunVarsBody>,
) -> ApiResult {
    let out = crate::test_case::run_vars(&id, &case_id, body.var_sets.as_ref(), body.timeout_ms)
        .await
        .map_err(|e| err(StatusCode::BAD_REQUEST, e.to_string()))?;
    Ok(Json(out))
}

#[derive(Deserialize)]
struct RunVarsBody {
    /// Each entry is one variable combination. Omit to run the case once.
    #[serde(default)]
    var_sets: Option<Vec<std::collections::BTreeMap<String, String>>>,
    #[serde(default)]
    timeout_ms: Option<u64>,
}

/// POST /test-cases/:case_id/run-matrix — run one case across several
/// environments, serially, and compare. CI-friendly: `all_passed` gates a
/// pipeline.
async fn run_test_case_matrix_ep(Path(case_id): Path<String>, Json(body): Json<MatrixBody>) -> ApiResult {
    let out = crate::test_case::run_matrix(
        &case_id,
        &crate::test_case::MatrixInput {
            profile_ids: body.profile_ids,
            timeout_ms: body.timeout_ms,
        },
    )
    .await
    .map_err(|e| err(StatusCode::BAD_REQUEST, e.to_string()))?;
    Ok(Json(out))
}

/// GET /profiles/:id/save-data — current data-saver mode for a profile.
async fn get_save_data_ep(Path(id): Path<String>) -> ApiResult {
    let mode = crate::fetch_intercept::save_data_mode(&id)
        .unwrap_or_else(|| "off".to_string());
    Ok(Json(json!({ "profile_id": id, "save_data": mode })))
}

#[derive(Deserialize)]
struct SaveDataBody {
    mode: String,
}

/// PUT /profiles/:id/save-data — persist + live-apply a data-saver mode.
/// mode: "off" | "images" | "images_video" | "images_video_font".
async fn set_save_data_ep(Path(id): Path<String>, Json(body): Json<SaveDataBody>) -> ApiResult {
    let mut stored = crate::profile::load_raw(&id)
        .map_err(|e| err(StatusCode::NOT_FOUND, e.to_string()))?;
    let m = body.mode.trim();
    if !matches!(m, "off" | "" | "images" | "images_video" | "images_video_font") {
        return Err(err(StatusCode::BAD_REQUEST, format!("invalid save-data mode: {m}")));
    }
    stored.meta.save_data = if m.is_empty() || m == "off" {
        None
    } else {
        Some(m.to_string())
    };
    crate::profile::save_raw(&mut stored)
        .map_err(|e| err(StatusCode::INTERNAL_SERVER_ERROR, e.to_string()))?;
    let out = crate::fetch_intercept::set_save_data(&id, if m.is_empty() { "off" } else { m })
        .map_err(|e| err(StatusCode::BAD_REQUEST, e.to_string()))?;
    crate::notify_store_changed("profiles");
    Ok(Json(out))
}

#[derive(Deserialize)]
struct InitScriptBody {
    source: String,
}

/// POST /profiles/:id/init-scripts — engine-level injection (runs now + every
/// future document; replayed on relaunch within this session). Requires the
/// profile to be running with CDP so the script can be validated live.
async fn inject_init_script_ep(Path(id): Path<String>, Json(body): Json<InitScriptBody>) -> ApiResult {
    let source = body.source.trim();
    if source.is_empty() {
        return Err(err(StatusCode::BAD_REQUEST, "source must not be empty"));
    }
    let out = crate::cdp_min::inject_init_script(&id, source)
        .await
        .map_err(|e| {
            let m = e.to_string();
            if m.contains("not running with CDP") || m.starts_with("profile ") && m.contains("start it first") {
                err(StatusCode::CONFLICT, m)
            } else if m.contains("exception") || m.contains("failed") {
                err(StatusCode::BAD_REQUEST, m)
            } else {
                err(StatusCode::BAD_GATEWAY, m)
            }
        })?;
    Ok(Json(out))
}

/// GET /profiles/:id/init-scripts — list registered init scripts (index/preview).
async fn list_init_scripts_ep(Path(id): Path<String>) -> ApiResult {
    let out = crate::cdp_min::list_init_scripts(&id)
        .map_err(|e| err(StatusCode::INTERNAL_SERVER_ERROR, e.to_string()))?;
    Ok(Json(out))
}

/// DELETE /profiles/:id/init-scripts/:index — stop injecting script at index.
async fn delete_init_script_ep(Path((id, index)): Path<(String, usize)>) -> ApiResult {
    let out = crate::cdp_min::remove_init_script(&id, index).map_err(|e| {
        let m = e.to_string();
        if m.contains("no init scripts") {
            err(StatusCode::NOT_FOUND, m)
        } else if m.contains("out of range") {
            err(StatusCode::BAD_REQUEST, m)
        } else {
            err(StatusCode::INTERNAL_SERVER_ERROR, m)
        }
    })?;
    Ok(Json(out))
}

// ---- packet capture (抓包面板) ----

// GET /profiles/:id/packets takes `crate::packet_capture::PacketQuery` directly:
// limit / url / status ("404" | "4xx" | "error" | ">=500" | "<300") / method /
// type / q (full-text AND terms) / domain / mime / min_size / slower_than.

/// GET /profiles/:id/packets — list captured packets, newest first, with
/// optional query filters ?limit=&url=&status=&method=&type=.
async fn list_packets_ep(Path(id): Path<String>, Query(q): Query<crate::packet_capture::PacketQuery>) -> ApiResult {
    Ok(Json(crate::packet_capture::list_query(&id, &q)))
}

/// GET /profiles/:id/packets/:pid — one full record incl. headers + body.
async fn get_packet_ep(Path((id, pid)): Path<(String, String)>) -> ApiResult {
    match crate::packet_capture::get(&id, &pid) {
        Ok(v) => Ok(Json(v)),
        Err(e) => Err(err(StatusCode::NOT_FOUND, e.to_string())),
    }
}

/// GET /profiles/:id/packets/:pid/decoded — locally decode the response body
/// into structured form (SSE events, JSON shape, msgpack, gRPC frames, or
/// base64-to-text). Runs on the machine, no AI involved.
async fn decode_packet_ep(Path((id, pid)): Path<(String, String)>) -> ApiResult {
    match crate::packet_capture::decode(&id, &pid) {
        Ok(v) => Ok(Json(v)),
        Err(e) => Err(err(StatusCode::NOT_FOUND, e.to_string())),
    }
}

/// DELETE /profiles/:id/packets — clear the in-memory buffer + JSONL file.
async fn clear_packets_ep(Path(id): Path<String>) -> ApiResult {
    Ok(Json(crate::packet_capture::clear(&id)))
}

/// POST /profiles/:id/packets/capture — apply a partial capture-config patch
/// ({ enabled, body_capture, max_body_bytes, persist, filter_urls,
///   capture_types, skip_data, buffer_size, redact_sensitive }) and restart
/// the worker.
async fn set_packet_capture_ep(Path(id): Path<String>, Json(patch): Json<Value>) -> ApiResult {
    let patch: crate::packet_capture::PacketCapturePatch = serde_json::from_value(patch)
        .map_err(|e| err(StatusCode::BAD_REQUEST, format!("invalid capture config: {e}")))?;
    let out = crate::packet_capture::configure(&id, &patch)
        .map_err(|e| err(StatusCode::BAD_REQUEST, e.to_string()))?;
    Ok(Json(out))
}

/// GET /profiles/:id/packets/status — worker liveness + config snapshot.
async fn packet_status_ep(Path(id): Path<String>) -> ApiResult {
    Ok(Json(crate::packet_capture::status(&id)))
}

/// GET /profiles/:id/packets/aggregate?by=host — full-buffer aggregation for
/// CLI / MCP / automation consumers (the UI group tree intentionally keeps its
/// own loaded-page semantics).
async fn aggregate_packets_ep(
    Path(id): Path<String>,
    Query(q): Query<std::collections::HashMap<String, String>>,
) -> ApiResult {
    let by = q.get("by").map(String::as_str).unwrap_or("host");
    match crate::packet_capture::aggregate(&id, by) {
        Ok(v) => Ok(Json(v)),
        Err(e) => Err(err(StatusCode::BAD_REQUEST, e.to_string())),
    }
}

/// GET /profiles/:id/packets/export.har — all captured packets as an
/// HTTP Archive (HAR 1.2) document. Sensitive headers are already masked
/// when the profile's redact_sensitive config is on.
/// POST /profiles/:id/packets/analyze — ask the AI gateway to explain the given
/// captured requests (protocol reverse-engineering). Requires the
/// `ai_packet_analysis` opt-in; payloads are masked and capped before leaving
/// the machine.
async fn packet_analyze_ep(
    Path(id): Path<String>,
    Json(body): Json<crate::packet_ai::AnalyzeInput>,
) -> ApiResult {
    let out = crate::packet_ai::analyze(&id, &body)
        .await
        .map_err(|e| err(StatusCode::BAD_REQUEST, e.to_string()))?;
    Ok(Json(out))
}

async fn export_packets_har_ep(Path(id): Path<String>) -> ApiResult {
    let har = crate::packet_capture::export_har(&id)
        .map_err(|e| err(StatusCode::BAD_REQUEST, e.to_string()))?;
    Ok(Json(har))
}

#[derive(Deserialize)]
struct PacketExportBody {
    path: String,
    format: String,
    #[serde(default = "default_scope_all")]
    scope: String,
    query: Option<crate::packet_capture::PacketQuery>,
    ids: Option<Vec<String>>,
    #[serde(default)]
    bodies: Option<bool>,
    #[serde(default)]
    redact: Option<bool>,
    #[serde(default)]
    dedupe: Option<bool>,
}

fn default_scope_all() -> String {
    "all".to_string()
}

/// POST /profiles/:id/packets/export — 多格式导出到文件（har / jsonl / csv / urls）。
async fn export_packets_ep(Path(id): Path<String>, Json(body): Json<PacketExportBody>) -> ApiResult {
    let opts = crate::packet_capture::ExportOptions {
        bodies: body.bodies.unwrap_or(true),
        redact: body.redact.unwrap_or(true),
        dedupe: body.dedupe.unwrap_or(false),
    };
    let out = crate::packet_capture::export_to_file(
        &id,
        &body.path,
        &body.format,
        &body.scope,
        body.query.as_ref(),
        body.ids.as_deref(),
        &opts,
    )
    .map_err(|e| err(StatusCode::BAD_REQUEST, e.to_string()))?;
    Ok(Json(out))
}

// ---- live packet stream (websocket) ----

#[derive(Debug, Deserialize)]
struct PacketWsQuery {
    /// Profile to follow for this connection. Re-connect to follow another.
    profile_id: String,
}

/// GET /ws/packets?profile_id=<id>[&token=<jwt>] — push captured packets as
/// they finish instead of polling `/profiles/:id/packets`.
///
/// Frames are JSON objects:
/// - `{"type":"hello","profile_id":...}` immediately after the handshake
/// - `{"type":"packet","profile_id":...,"packet":<PacketSummary>}` per request
/// - `{"type":"lag","profile_id":...,"dropped":n}` when this consumer fell more
///   than the 1024-frame bus capacity behind (the connection stays open).
///
/// Bodies are never pushed: fetch the full record with
/// `GET /profiles/:id/packets/:pid` when you need headers/body.
async fn packets_ws_ep(ws: WebSocketUpgrade, Query(q): Query<PacketWsQuery>) -> Response {
    ws.on_upgrade(move |socket| async move { packets_ws_stream(socket, q.profile_id).await })
}

async fn packets_ws_stream(socket: WebSocket, profile_id: String) {
    use tokio::sync::broadcast::error::RecvError;

    let mut rx = crate::packet_capture::subscribe(&profile_id);
    let (mut sink, mut source) = socket.split();

    let hello = json!({ "type": "hello", "profile_id": profile_id });
    if sink.send(WsMessage::Text(hello.to_string())).await.is_err() {
        return;
    }

    // `break` inside `select!` only leaves the select, so the outer loop is
    // labelled and every exit path breaks out of it explicitly.
    'stream: loop {
        tokio::select! {
            // Client side: only close/ping matter; anything else is ignored so
            // a chatty client cannot wedge the stream.
            inbound = source.next() => match inbound {
                Some(Ok(WsMessage::Close(_))) | None => break 'stream,
                Some(Ok(WsMessage::Ping(data))) => {
                    if sink.send(WsMessage::Pong(data)).await.is_err() { break 'stream; }
                }
                Some(Ok(_)) => {}
                Some(Err(_)) => break 'stream,
            },
            outbound = rx.recv() => {
                let payload = match outbound {
                    Ok(summary) => json!({
                        "type": "packet",
                        "profile_id": profile_id,
                        "packet": summary,
                    }),
                    Err(RecvError::Lagged(n)) => {
                        // P5：消费者落后 = 有条数被丢，记进 per-profile 计数器，
                        // status 的 stats.bus_dropped 可查。
                        crate::packet_capture::count_bus_dropped(&profile_id, n);
                        json!({
                            "type": "lag",
                            "profile_id": profile_id,
                            "dropped": n,
                        })
                    }
                    Err(RecvError::Closed) => break 'stream,
                };
                if sink.send(WsMessage::Text(payload.to_string())).await.is_err() {
                    break 'stream;
                }
            }
        }
    }
}

// ---- protocol replay (协议重放器) ----

/// GET /replays — all replay templates, newest first.
async fn list_replays_ep() -> ApiResult {
    let list = crate::packet_replay::list()
        .map_err(|e| err(StatusCode::INTERNAL_SERVER_ERROR, e.to_string()))?;
    Ok(Json(json!(list)))
}

/// GET /replays/:id — one replay template.
async fn get_replay_ep(Path(id): Path<String>) -> ApiResult {
    match crate::packet_replay::get(&id) {
        Ok(t) => Ok(Json(json!(t))),
        Err(e) => Err(err(StatusCode::NOT_FOUND, e.to_string())),
    }
}

/// POST /replays — create a replay template (抓包 → 存模板 / 手写).
async fn create_replay_ep(Json(body): Json<crate::packet_replay::ReplayTemplateInput>) -> ApiResult {
    let tpl = crate::packet_replay::save_entry(body)
        .map_err(|e| err(StatusCode::BAD_REQUEST, e.to_string()))?;
    Ok(Json(json!(tpl)))
}

/// PUT /replays/:id — update an existing replay template.
async fn update_replay_ep(Path(id): Path<String>, Json(body): Json<crate::packet_replay::ReplayTemplateInput>) -> ApiResult {
    let mut input = body;
    input.id = id;
    let tpl = crate::packet_replay::save_entry(input)
        .map_err(|e| {
            if e.to_string().starts_with("no replay template") {
                err(StatusCode::NOT_FOUND, e.to_string())
            } else {
                err(StatusCode::BAD_REQUEST, e.to_string())
            }
        })?;
    Ok(Json(json!(tpl)))
}

/// DELETE /replays/:id — remove a replay template.
async fn delete_replay_ep(Path(id): Path<String>) -> ApiResult {
    let removed = crate::packet_replay::delete(&id)
        .map_err(|e| err(StatusCode::INTERNAL_SERVER_ERROR, e.to_string()))?;
    Ok(Json(json!({ "deleted": removed })))
}

#[derive(Deserialize)]
struct ReplayImportBody {
    packet_id: String,
    #[serde(default)]
    name: String,
}

/// POST /profiles/:id/replays/import — turn a captured packet into a template.
async fn import_packet_replay_ep(Path(id): Path<String>, Json(body): Json<ReplayImportBody>) -> ApiResult {
    let tpl = crate::packet_replay::from_packet(&id, &body.packet_id, &body.name)
        .map_err(|e| err(StatusCode::BAD_REQUEST, e.to_string()))?;
    Ok(Json(json!(tpl)))
}

#[derive(Deserialize)]
struct ReplayRunBody {
    profile_id: String,
    #[serde(default)]
    overrides: crate::packet_replay::ReplayOverrides,
}

/// POST /replays/:id/run — replay a template inside the profile's own page
/// session (自动带环境指纹/代理/登录态三件套).
async fn run_replay_ep(Path(id): Path<String>, Json(body): Json<ReplayRunBody>) -> ApiResult {
    let out = crate::packet_replay::run(&body.profile_id, &id, &body.overrides)
        .await
        .map_err(|e| err(StatusCode::BAD_REQUEST, e.to_string()))?;
    Ok(Json(out))
}

#[derive(Deserialize)]
struct ReplayBatchBody {
    profile_id: String,
    #[serde(default)]
    items: Vec<crate::packet_replay::ReplayOverrides>,
    #[serde(default)]
    stop_on_error: bool,
}

/// POST /replays/:id/batch — run the template once per override item
/// (按变量循环 / 多账号批量).
async fn run_replay_batch_ep(Path(id): Path<String>, Json(body): Json<ReplayBatchBody>) -> ApiResult {
    let out = crate::packet_replay::run_batch(&body.profile_id, &id, body.items, body.stop_on_error)
        .await
        .map_err(|e| err(StatusCode::BAD_REQUEST, e.to_string()))?;
    Ok(Json(out))
}

#[derive(Deserialize)]
struct ReplayExportBody {
    id: String,
    #[serde(default = "default_export_lang")]
    lang: String,
}

fn default_export_lang() -> String {
    "curl".to_string()
}

/// POST /replays/export-code — render a template as curl / Python code.
async fn export_replay_code_ep(Json(body): Json<ReplayExportBody>) -> ApiResult {
    let code = crate::packet_replay::export_code(&body.id, &body.lang)
        .map_err(|e| err(StatusCode::BAD_REQUEST, e.to_string()))?;
    Ok(Json(json!({ "id": body.id, "lang": body.lang, "code": code })))
}

#[derive(Deserialize)]
struct ReplayInlineBody {
    profile_id: String,
    #[serde(default = "default_replay_method")]
    method: String,
    url: String,
    #[serde(default)]
    headers: std::collections::BTreeMap<String, String>,
    #[serde(default)]
    body: Option<String>,
    #[serde(default)]
    vars: std::collections::BTreeMap<String, Value>,
    #[serde(default)]
    timeout_ms: Option<u64>,
}

fn default_replay_method() -> String {
    "GET".to_string()
}

/// POST /replays/inline — ad-hoc replay without a saved template. The request
/// leaves through the profile's own page session, so 指纹/代理/登录态三件套
/// are exactly the environment's real ones.
async fn inline_replay_ep(Json(body): Json<ReplayInlineBody>) -> ApiResult {
    let out = crate::packet_replay::replay_inline(
        &body.profile_id,
        &body.method,
        &body.url,
        body.headers,
        body.body,
        body.vars,
        body.timeout_ms.unwrap_or(30_000),
    )
    .await
    .map_err(|e| err(StatusCode::BAD_REQUEST, e.to_string()))?;
    Ok(Json(out))
}
// ---- Agent documentation index (文档索引导入) ----

/// GET /agents/docs — all documents (builtin knowledge + user imports) with counts.
async fn docs_list_ep() -> ApiResult {
    let docs = crate::agent_docs::list()
        .map_err(|e| err(StatusCode::INTERNAL_SERVER_ERROR, e.to_string()))?;
    let builtin = docs.iter().filter(|d| d.source == "builtin").count();
    Ok(Json(json!({
        "docs": docs,
        "builtin_count": builtin,
        "user_count": docs.len() - builtin,
    })))
}

#[derive(Deserialize)]
struct DocBody {
    #[serde(default)]
    id: String,
    title: String,
    #[serde(default)]
    category: String,
    #[serde(default)]
    tags: Vec<String>,
    content: String,
}

/// POST /agents/docs — import a document into the Agent's searchable index.
async fn docs_create_ep(Json(body): Json<DocBody>) -> ApiResult {
    let doc = crate::agent_docs::save_entry(
        &body.id,
        &body.title,
        &body.category,
        &body.tags,
        &body.content,
    )
    .map_err(|e| err(StatusCode::BAD_REQUEST, e.to_string()))?;
    crate::notify_store_changed("agent-docs");
    let v = serde_json::to_value(&doc).map_err(|e| err(StatusCode::INTERNAL_SERVER_ERROR, e.to_string()))?;
    Ok(Json(v))
}

/// DELETE /agents/docs/:id — remove an imported document (builtin = read-only).
async fn docs_delete_ep(Path(id): Path<String>) -> ApiResult {
    let removed = crate::agent_docs::remove(&id)
        .map_err(|e| {
            let m = e.to_string();
            if m.contains("not found") {
                err(StatusCode::NOT_FOUND, m)
            } else {
                err(StatusCode::BAD_REQUEST, m)
            }
        })?;
    crate::notify_store_changed("agent-docs");
    Ok(Json(json!({ "deleted": removed })))
}

/// GET /agents/docs/search?q=… — ranked keyword search; also used by the
/// MCP / OpenAI `docs_search` tool so external agents can locate fixes.
async fn docs_search_ep(Query(q): Query<HashMap<String, String>>) -> ApiResult {
    let query = q.get("q").cloned().unwrap_or_default();
    let out = crate::agent_docs::search(&query, 20)
        .map_err(|e| err(StatusCode::INTERNAL_SERVER_ERROR, e.to_string()))?;
    Ok(Json(out))
}

// ---- proactive reports (主动报告/周报) ----

/// GET /agents/reports?kind=weekly|health|fired&limit=N — saved weekly
/// reports, health snapshots and the fired alert log, newest first.
async fn reports_history_ep(Query(q): Query<HashMap<String, String>>) -> ApiResult {
    let kind = q.get("kind").cloned();
    let limit = q
        .get("limit")
        .and_then(|v| v.parse::<usize>().ok())
        .unwrap_or(20);
    let out = crate::alerts::report_history(kind, limit)
        .map_err(|e| err(StatusCode::INTERNAL_SERVER_ERROR, e.to_string()))?;
    Ok(Json(out))
}

/// POST /agents/reports/weekly — generate + persist the weekly report now
/// (webhook push follows the existing `report.weekly` subscription).
async fn reports_weekly_ep() -> ApiResult {
    let text = crate::alerts::weekly_report()
        .map_err(|e| err(StatusCode::INTERNAL_SERVER_ERROR, e.to_string()))?;
    let mut v = serde_json::to_value(crate::alerts::report_history(
        Some("weekly".into()),
        1,
    ))
    .map_err(|e| err(StatusCode::INTERNAL_SERVER_ERROR, e.to_string()))?;
    v["markdown"] = json!(text);
    Ok(Json(v))
}

/// POST /agents/reports/health — run the proactive scan, fire alert webhooks
/// and persist a full health snapshot.
async fn reports_health_ep() -> ApiResult {
    let out = crate::alerts::health_scan_and_snapshot()
        .map_err(|e| err(StatusCode::INTERNAL_SERVER_ERROR, e.to_string()))?;
    Ok(Json(out))
}

// ---- SMS verification-code center (接码中心) ----

/// GET /sms/settings — active 5sim-style prefs (normalised).
async fn sms_settings_get_ep() -> ApiResult {
    let prefs = crate::sms::settings_get()
        .map_err(|e| err(StatusCode::INTERNAL_SERVER_ERROR, e.to_string()))?;
    Ok(Json(json!(prefs)))
}

/// PUT /sms/settings — persist provider prefs.
async fn sms_settings_set_ep(Json(body): Json<crate::settings::SmsPrefs>) -> ApiResult {
    let prefs = crate::sms::settings_set(body)
        .map_err(|e| err(StatusCode::BAD_REQUEST, e.to_string()))?;
    Ok(Json(json!(prefs)))
}

/// GET /sms/profile — provider account / balance.
async fn sms_profile_ep() -> ApiResult {
    let out = crate::sms::profile()
        .await
        .map_err(|e| err(StatusCode::BAD_GATEWAY, e.to_string()))?;
    Ok(Json(out))
}

/// GET /sms/countries — provider country list with products (rent form).
async fn sms_countries_ep() -> ApiResult {
    let out = crate::sms::countries()
        .await
        .map_err(|e| err(StatusCode::BAD_GATEWAY, e.to_string()))?;
    Ok(Json(json!(out)))
}

/// GET /sms/prices?country=rus&product=instagram — operator/price list.
async fn sms_prices_ep(Query(q): Query<HashMap<String, String>>) -> ApiResult {
    let country = q.get("country").cloned().unwrap_or_default();
    let product = q.get("product").cloned().unwrap_or_default();
    let out = crate::sms::prices(&country, &product)
        .await
        .map_err(|e| err(StatusCode::BAD_GATEWAY, e.to_string()))?;
    Ok(Json(out))
}

/// GET /sms/orders — local order history, newest first.
async fn sms_history_ep() -> ApiResult {
    let list = crate::sms::history()
        .map_err(|e| err(StatusCode::INTERNAL_SERVER_ERROR, e.to_string()))?;
    Ok(Json(json!(list)))
}

#[derive(Deserialize)]
struct SmsOrderBody {
    country: String,
    #[serde(default)]
    operator: String,
    product: String,
}

/// POST /sms/orders — rent a number for country/product.
async fn sms_order_ep(Json(body): Json<SmsOrderBody>) -> ApiResult {
    let out = crate::sms::order(&body.country, &body.operator, &body.product)
        .await
        .map_err(|e| err(StatusCode::BAD_GATEWAY, e.to_string()))?;
    Ok(Json(json!(out)))
}

/// DELETE /sms/orders/:id — drop the local order record.
async fn sms_delete_ep(Path(id): Path<String>) -> ApiResult {
    crate::sms::delete(&id)
        .map_err(|e| err(StatusCode::INTERNAL_SERVER_ERROR, e.to_string()))?;
    Ok(Json(json!({ "deleted": true })))
}

/// POST /sms/orders/:id/check|finish|cancel — poll / finish / cancel.
async fn sms_check_ep(Path(id): Path<String>) -> ApiResult {
    let out = crate::sms::check(&id)
        .await
        .map_err(|e| err(StatusCode::BAD_GATEWAY, e.to_string()))?;
    Ok(Json(json!(out)))
}

async fn sms_finish_ep(Path(id): Path<String>) -> ApiResult {
    let out = crate::sms::finish(&id)
        .await
        .map_err(|e| err(StatusCode::BAD_GATEWAY, e.to_string()))?;
    Ok(Json(json!(out)))
}

async fn sms_cancel_ep(Path(id): Path<String>) -> ApiResult {
    let out = crate::sms::cancel(&id)
        .await
        .map_err(|e| err(StatusCode::BAD_GATEWAY, e.to_string()))?;
    Ok(Json(json!(out)))
}

// ---- UI-level replay (UI 级操作录制回放) ----
// REST mirror of the Tauri ui_replay_* commands: record a login / signup flow
// once (CDP input instrumentation), save it as a reusable UI replay, then
// replay the identical steps in every window of a project — batch
// registration / account warming with the shared cache hitting on every run.

/// GET /ui-replays — all saved UI replays, newest first.
async fn ui_replays_list_ep() -> ApiResult {
    let list = crate::ui_replay::list()
        .map_err(|e| err(StatusCode::INTERNAL_SERVER_ERROR, e.to_string()))?;
    let out: Vec<Value> = list.iter().map(|r| crate::ui_replay::as_value(r)).collect();
    Ok(Json(json!(out)))
}

/// POST /ui-replays — create / update (empty id = new).
async fn ui_replays_create_ep(Json(body): Json<crate::ui_replay::UiReplayInput>) -> ApiResult {
    let out = crate::ui_replay::save_entry(body)
        .map_err(|e| err(StatusCode::BAD_REQUEST, e.to_string()))?;
    crate::notify_store_changed("ui_replays");
    Ok(Json(json!(crate::ui_replay::as_value(&out))))
}

/// GET /ui-replays/:id — one UI replay.
async fn get_ui_replay_ep(Path(id): Path<String>) -> ApiResult {
    let r = crate::ui_replay::get(&id)
        .map_err(|e| err(StatusCode::NOT_FOUND, e.to_string()))?;
    Ok(Json(json!(crate::ui_replay::as_value(&r))))
}

/// PATCH /ui-replays/:id — update an existing UI replay.
async fn update_ui_replay_ep(
    Path(id): Path<String>,
    Json(body): Json<crate::ui_replay::UiReplayInput>,
) -> ApiResult {
    let mut input = body;
    input.id = id;
    let out = crate::ui_replay::save_entry(input).map_err(|e| {
        if e.to_string().starts_with("no ui replay") {
            err(StatusCode::NOT_FOUND, e.to_string())
        } else {
            err(StatusCode::BAD_REQUEST, e.to_string())
        }
    })?;
    crate::notify_store_changed("ui_replays");
    Ok(Json(json!(crate::ui_replay::as_value(&out))))
}

/// DELETE /ui-replays/:id — remove a UI replay.
async fn delete_ui_replay_ep(Path(id): Path<String>) -> ApiResult {
    let removed = crate::ui_replay::delete(&id)
        .map_err(|e| err(StatusCode::INTERNAL_SERVER_ERROR, e.to_string()))?;
    Ok(Json(json!({ "deleted": removed })))
}

/// POST /ui-replays/record/start — instrument a live profile and capture
/// click / fill / scroll / navigation steps.
async fn ui_replay_record_start_ep(Json(body): Json<ProfileActionBody>) -> ApiResult {
    crate::ui_replay::record_start(&body.profile_id)
        .await
        .map_err(|e| err(StatusCode::BAD_REQUEST, e.to_string()))?;
    Ok(Json(json!({ "profile_id": body.profile_id, "recording": true })))
}

/// POST /ui-replays/record/status — is the profile recording right now?
async fn ui_replay_record_status_ep(Json(body): Json<ProfileActionBody>) -> ApiResult {
    let info = crate::ui_replay::record_status(&body.profile_id);
    Ok(Json(json!(info)))
}

#[derive(Deserialize)]
struct UiReplayRecordStopBody {
    profile_id: String,
    name: String,
    description: Option<String>,
    project_id: Option<String>,
}

/// POST /ui-replays/record/stop — flush captured steps and save the flow as a
/// reusable UI replay template.
async fn ui_replay_record_stop_ep(Json(body): Json<UiReplayRecordStopBody>) -> ApiResult {
    let out = crate::ui_replay::record_stop(
        &body.profile_id,
        &body.name,
        body.description.as_deref().unwrap_or(""),
        body.project_id.as_deref(),
    )
    .await
    .map_err(|e| err(StatusCode::BAD_REQUEST, e.to_string()))?;
    crate::notify_store_changed("ui_replays");
    Ok(Json(json!(crate::ui_replay::as_value(&out))))
}

#[derive(Deserialize)]
struct UiReplayRunBody {
    profile_id: String,
    #[serde(default)]
    headless: bool,
}

/// POST /ui-replays/:id/run — replay a saved UI flow on one profile (starts
/// an async run; poll /profiles/:id/ui-replay/status).
async fn run_ui_replay_ep(Path(id): Path<String>, Json(body): Json<UiReplayRunBody>) -> ApiResult {
    let started = crate::ui_replay::start(&body.profile_id, &id, body.headless)
        .map_err(|e| err(StatusCode::BAD_REQUEST, e.to_string()))?;
    Ok(Json(json!({
        "replay_id": id,
        "profile_id": body.profile_id,
        "started": started,
    })))
}

/// GET /profiles/:id/ui-replay/status — poll a single-profile run.
async fn ui_replay_status_ep(Path(id): Path<String>) -> ApiResult {
    let st = crate::ui_replay::status(&id);
    Ok(Json(json!(st)))
}

/// POST /profiles/:id/ui-replay/stop — abort a single-profile run.
async fn stop_ui_replay_ep(Path(id): Path<String>) -> ApiResult {
    let stopped = crate::ui_replay::stop(&id);
    Ok(Json(json!({ "profile_id": id, "stopped": stopped })))
}

#[derive(Deserialize)]
struct UiReplayBatchBody {
    profiles: Vec<String>,
    #[serde(default)]
    concurrency: Option<usize>,
}

/// POST /ui-replays/:id/batch — replay across an explicit profile list,
/// capped by `concurrency` (1..16 windows at once).
async fn run_ui_replay_batch_ep(
    Path(id): Path<String>,
    Json(body): Json<UiReplayBatchBody>,
) -> ApiResult {
    let out = crate::ui_replay::start_batch(&id, None, body.profiles, body.concurrency.unwrap_or(2))
        .map_err(|e| err(StatusCode::BAD_REQUEST, e.to_string()))?;
    Ok(Json(json!(out)))
}

/// GET /ui-replays/:id/batch/status — poll a batch run (live progress).
async fn ui_replay_batch_status_ep(Path(id): Path<String>) -> ApiResult {
    let st = crate::ui_replay::batch_status(&id);
    Ok(Json(json!(st)))
}

/// POST /ui-replays/:id/batch/stop — abort the running batch.
async fn stop_ui_replay_batch_ep(Path(id): Path<String>) -> ApiResult {
    let stopped = crate::ui_replay::stop_batch(&id);
    Ok(Json(json!({ "replay_id": id, "stopped": stopped })))
}

#[derive(Deserialize)]
struct ProjectReplayRunBody {
    replay_id: String,
    #[serde(default)]
    concurrency: Option<usize>,
}

// ---- projects (shared-cache groups) ----

#[derive(Deserialize)]
struct ProjectReq {
    name: String,
    notes: Option<String>,
    fingerprint_template_id: Option<String>,
    save_data: Option<String>,
    max_concurrency: Option<u32>,
    cache_budget_mb: Option<u32>,
    /// Auto-delete TTL in seconds since last use; omitted/0 = keep forever.
    /// Auto-created projects (via project_id/project_name on profiles) get
    /// 1800 by default instead and are swept when idle past the TTL.
    ttl_seconds: Option<u64>,
}

#[derive(Deserialize)]
struct ProjectPatch {
    name: Option<String>,
    notes: Option<String>,
    fingerprint_template_id: Option<String>,
    save_data: Option<String>,
    max_concurrency: Option<u32>,
    cache_budget_mb: Option<u32>,
    /// Auto-delete TTL in seconds since last use; 0 = keep forever.
    ttl_seconds: Option<u64>,
}

#[derive(Deserialize)]
struct ProjectProfilesReq {
    count: Option<u32>,
    name_prefix: Option<String>,
}

/// POST /projects/:id/clone — 项目级模板: clone a tuned project into N new
/// projects (config only, no disk cache). `clone_profiles` additionally
/// re-clones the source project's profiles into each new project.
#[derive(Deserialize)]
struct ProjectCloneReq {
    /// Number of clones, clamped 1..=50.
    count: Option<u32>,
    /// Name prefix for clones; defaults to the source project name.
    name_prefix: Option<String>,
    /// Override TTL for the clones; 0 = keep forever, None = inherit source.
    ttl_seconds: Option<u64>,
    /// Also clone the source project's profiles (re-randomized fingerprints).
    clone_profiles: Option<bool>,
}

#[derive(Deserialize)]
struct SetProjectReq {
    project_id: Option<String>,
    /// TTL for an auto-created project; default 1800, 0 = forever.
    ttl_seconds: Option<u64>,
}

async fn list_projects_ep() -> ApiResult {
    let list = crate::projects::summary_list()
        .map_err(|e| err(StatusCode::INTERNAL_SERVER_ERROR, e.to_string()))?;
    Ok(Json(json!(list)))
}

/// Live shared-cache geometry: capacity and shard count adapt to the current
/// concurrency (effective_shards = clamp(running, 1, max_concurrency)).
async fn projects_stats_ep() -> ApiResult {
    let list = crate::projects::list()
        .map_err(|e| err(StatusCode::INTERNAL_SERVER_ERROR, e.to_string()))?;
    let out: Vec<Value> = list
        .into_iter()
        .map(|p| {
            let cache_mb = crate::projects::cache_bytes(&p.id) as f64 / (1024.0 * 1024.0);
            // 项目共享 HTTP 缓存的真实命中统计（CDP fromDiskCache 归因）：
            // 本会话（内存）+ 累计（文件）合并视图。
            let http_cache = crate::http_cache_stats::project_stats(&p.id);
            json!({
                "id": p.id,
                "name": p.name,
                "notes": p.notes,
                "fingerprint_template_id": p.fingerprint_template_id,
                "save_data": p.save_data,
                "max_concurrency": p.max_concurrency,
                "cache_budget_mb": p.cache_budget_mb,
                "cache_mb": (cache_mb * 100.0).round() / 100.0,
                "http_cache": http_cache,
                "running": crate::projects::running_count(&p.id),
                "profiles": crate::projects::profile_count(&p.id),
                "effective_shards": crate::projects::effective_shards(&p.id),
                "created_at": p.created_at,
                "updated_at": p.updated_at,
            })
        })
        .collect();
    Ok(Json(json!(out)))
}

/// Global public-asset cache stats: cross-project shared disk cache for
/// whitelisted public CDN static resources (hits / misses / saved bytes /
/// disk size / whitelist prefixes).
async fn global_cache_stats_ep() -> ApiResult {
    Ok(Json(crate::public_cache::stats()))
}

/// Clear the global public-asset cache (frees disk; project caches untouched).
async fn clear_global_cache_ep() -> ApiResult {
    let freed = crate::public_cache::clear()
        .map_err(|e| err(StatusCode::INTERNAL_SERVER_ERROR, e.to_string()))?;
    crate::public_cache::reset_counters();
    Ok(Json(json!({ "ok": true, "freed_bytes": freed })))
}

/// GET /projects/cache-entries?q= — URL-level listing of the global
/// public-asset cache (the per-project blockfile cache has no recoverable
/// URLs; file-level view lives at /projects/:id/cache/files).
async fn global_cache_entries_ep(
    Query(q): Query<HashMap<String, String>>,
) -> ApiResult {
    let entries = crate::public_cache::entries(q.get("q").map(|s| s.trim()).filter(|s| !s.is_empty()))
        .map_err(|e| err(StatusCode::INTERNAL_SERVER_ERROR, e.to_string()))?;
    Ok(Json(json!({ "count": entries.len(), "entries": entries })))
}

/// DELETE /projects/:id/traffic-stats — 只重置流量统计（累计 + 最近一次快照），
/// 不动项目的磁盘缓存。
async fn reset_traffic_stats_ep(Path(id): Path<String>) -> ApiResult {
    Ok(Json(crate::http_cache_stats::reset_stats(&id)))
}

/// GET /cache-whitelist — 当前全局公共缓存白名单（手填/默认 + 自动学习）。
async fn cache_whitelist_list_ep() -> ApiResult {
    Ok(Json(json!({
        "prefixes": crate::public_cache::whitelist_prefixes(),
        "defaults": crate::public_cache::DEFAULT_WHITELIST_PREFIXES,
        "learned_prefixes": crate::public_cache::learned_prefixes(),
        "auto_learn": crate::public_cache::auto_learn_enabled(),
        "enabled": crate::public_cache::cache_enabled(),
        "scope": crate::public_cache::cache_scope(),
    })))
}

/// PUT /cache-whitelist/enabled — 公共缓存总开关。关掉之后既不缓存也不回放，
/// 而且 CDP 侧一个 pattern 都不挂，静态资源恢复 Chromium 的并发预取与 HTTP
/// 缓存查找（与原生 Chrome 对齐）。
async fn cache_whitelist_enabled_ep(Json(body): Json<Value>) -> ApiResult {
    let enabled = body
        .get("enabled")
        .and_then(|v| v.as_bool())
        .ok_or_else(|| err(StatusCode::BAD_REQUEST, "body needs enabled: true|false"))?;
    let out = crate::public_cache::set_cache_enabled(enabled)
        .map_err(|e| err(StatusCode::BAD_REQUEST, e.to_string()))?;
    crate::fetch_intercept::refresh_all_workers();
    Ok(Json(out))
}

/// PUT /cache-whitelist/scope — 缓存作用域。`profile` = 同一个 profile 内复用、
/// 跨 profile 隔离（批量注册场景的正确值，ChatGPT 的 bundle 按 AB 实验组
/// 编译，跨账号复用等于聚类）；`global` = 回到跨 profile 共享。
async fn cache_whitelist_scope_ep(Json(body): Json<Value>) -> ApiResult {
    let scope = body
        .get("scope")
        .and_then(|v| v.as_str())
        .ok_or_else(|| err(StatusCode::BAD_REQUEST, "body needs scope: global|profile"))?;
    let out = crate::public_cache::set_cache_scope(scope)
        .map_err(|e| err(StatusCode::BAD_REQUEST, e.to_string()))?;
    crate::fetch_intercept::refresh_all_workers();
    Ok(Json(out))
}

/// POST /net-rules/unblock-signals — 一键解除所有 profile 上「掐断 OpenAI
/// 风控信号线」的拦截（Statsig 事件上报 / AB 实验分流 / 遥测 / sentinel）。
/// 这类规则省下的流量只有几 KB，代价是服务端完全看不到客户端的行为事件。
async fn net_rules_unblock_signals_ep() -> ApiResult {
    let out = crate::fetch_intercept::unblock_signal_domains_all()
        .map_err(|e| err(StatusCode::INTERNAL_SERVER_ERROR, e.to_string()))?;
    Ok(Json(out))
}

/// PUT /cache-whitelist/auto-learn — 打开/关闭自动学习。Body: { enabled: bool }。
async fn cache_whitelist_auto_learn_ep(Json(body): Json<Value>) -> ApiResult {
    let enabled = body
        .get("enabled")
        .and_then(|v| v.as_bool())
        .ok_or_else(|| err(StatusCode::BAD_REQUEST, "body needs enabled: true|false"))?;
    Ok(Json(crate::public_cache::set_auto_learn(enabled).map_err(|e| err(StatusCode::BAD_REQUEST, e.to_string()))?))
}

/// POST /cache-whitelist/learned/forget — 忘掉一条已学习前缀。Body: { prefix }。
async fn cache_whitelist_forget_ep(Json(body): Json<Value>) -> ApiResult {
    let prefix = body
        .get("prefix")
        .and_then(|v| v.as_str())
        .ok_or_else(|| err(StatusCode::BAD_REQUEST, "body needs prefix"))?;
    let out = crate::public_cache::forget_learned(prefix)
        .map_err(|e| err(StatusCode::BAD_REQUEST, e.to_string()))?;
    crate::fetch_intercept::refresh_all_workers();
    Ok(Json(out))
}

/// DELETE /cache-whitelist/learned — 清空全部已学习前缀。
async fn cache_whitelist_clear_learned_ep() -> ApiResult {
    let out = crate::public_cache::clear_learned()
        .map_err(|e| err(StatusCode::BAD_REQUEST, e.to_string()))?;
    crate::fetch_intercept::refresh_all_workers();
    Ok(Json(out))
}

/// PUT /cache-whitelist — 整体设置白名单（校验 + 持久化 + 刷新 worker）。
/// Body: { "prefixes": ["https://cdn.example.com/", ...] }。
async fn cache_whitelist_set_ep(Json(body): Json<Value>) -> ApiResult {
    let prefixes: Vec<String> = body
        .get("prefixes")
        .and_then(|v| v.as_array())
        .map(|arr| arr.iter().filter_map(|x| x.as_str().map(String::from)).collect())
        .ok_or_else(|| err(StatusCode::BAD_REQUEST, "body needs prefixes: [...]"))?;
    let out = crate::public_cache::set_whitelist(prefixes)
        .map_err(|e| err(StatusCode::BAD_REQUEST, e.to_string()))?;
    crate::fetch_intercept::refresh_all_workers();
    Ok(Json(out))
}

/// POST /cache-whitelist/reset — 恢复默认白名单。
async fn cache_whitelist_reset_ep() -> ApiResult {
    let out = crate::public_cache::reset_whitelist()
        .map_err(|e| err(StatusCode::BAD_REQUEST, e.to_string()))?;
    crate::fetch_intercept::refresh_all_workers();
    Ok(Json(out))
}

/// DELETE /projects/:id/cache — wipe a project's shared HTTP cache (shard
/// directories recreated empty). Refused with 409 while any profile of the
/// project is running.
async fn clear_project_cache_ep(Path(id): Path<String>) -> ApiResult {
    match crate::projects::clear_cache(&id) {
        Ok(freed) => Ok(Json(json!({ "ok": true, "freed_bytes": freed }))),
        Err(e) => {
            let msg = e.to_string();
            let code = if msg.contains("running profile") {
                StatusCode::CONFLICT
            } else if msg.contains("not found") || msg.contains("invalid project id") {
                StatusCode::NOT_FOUND
            } else {
                StatusCode::INTERNAL_SERVER_ERROR
            };
            Err(err(code, msg))
        }
    }
}

/// GET /projects/:id/cache/files — file-level view of a project's shared
/// HTTP cache (Chromium blockfile: shard / path / bytes / modified).
async fn project_cache_files_ep(Path(id): Path<String>) -> ApiResult {
    crate::projects::cache_files(&id)
        .map(|v| Json(v))
        .map_err(|e| err(StatusCode::INTERNAL_SERVER_ERROR, e.to_string()))
}

async fn get_project_ep(Path(id): Path<String>) -> ApiResult {
    let p = crate::projects::get(&id)
        .map_err(|e| err(StatusCode::INTERNAL_SERVER_ERROR, e.to_string()))?
        .ok_or_else(|| err(StatusCode::NOT_FOUND, "project not found"))?;
    Ok(Json(serde_json::to_value(p).unwrap_or(Value::Null)))
}

async fn create_project_ep(Json(body): Json<ProjectReq>) -> ApiResult {
    let mut p = crate::projects::Project::default();
    p.name = body.name.trim().to_string();
    p.notes = body.notes.unwrap_or_default();
    p.fingerprint_template_id =
        body.fingerprint_template_id.filter(|s| !s.trim().is_empty());
    p.save_data = body.save_data.filter(|s| !s.trim().is_empty());
    p.max_concurrency = body
        .max_concurrency
        .unwrap_or(crate::projects::DEFAULT_MAX_CONCURRENCY);
    p.cache_budget_mb = body
        .cache_budget_mb
        .unwrap_or(crate::projects::DEFAULT_CACHE_BUDGET_MB);
    p.ttl_seconds = match body.ttl_seconds {
        Some(0) | None => None,
        Some(t) => Some(t),
    };
    let out = crate::projects::save_entry(p)
        .map_err(|e| err(StatusCode::BAD_REQUEST, e.to_string()))?;
    crate::notify_store_changed("projects");
    Ok(Json(serde_json::to_value(out).unwrap_or(Value::Null)))
}

async fn update_project_ep(Path(id): Path<String>, Json(body): Json<ProjectPatch>) -> ApiResult {
    let mut p = crate::projects::get(&id)
        .map_err(|e| err(StatusCode::INTERNAL_SERVER_ERROR, e.to_string()))?
        .ok_or_else(|| err(StatusCode::NOT_FOUND, "project not found"))?;
    if let Some(name) = body.name {
        if !name.trim().is_empty() {
            p.name = name.trim().to_string();
        }
    }
    if let Some(notes) = body.notes {
        p.notes = notes;
    }
    if let Some(t) = body.fingerprint_template_id {
        p.fingerprint_template_id = if t.trim().is_empty() {
            None
        } else {
            Some(t.trim().to_string())
        };
    }
    if let Some(sd) = body.save_data {
        p.save_data = if sd.trim().is_empty() {
            None
        } else {
            Some(sd.trim().to_string())
        };
    }
    if let Some(mc) = body.max_concurrency {
        p.max_concurrency = mc;
    }
    if let Some(cb) = body.cache_budget_mb {
        p.cache_budget_mb = cb;
    }
    if let Some(ttl) = body.ttl_seconds {
        p.ttl_seconds = if ttl == 0 { None } else { Some(ttl) };
    }
    let out = crate::projects::save_entry(p)
        .map_err(|e| err(StatusCode::BAD_REQUEST, e.to_string()))?;
    crate::notify_store_changed("projects");
    Ok(Json(serde_json::to_value(out).unwrap_or(Value::Null)))
}

async fn delete_project_ep(Path(id): Path<String>) -> ApiResult {
    crate::projects::delete(&id).map_err(|e| {
        // A running profile holds the cache open on Windows -> conflict.
        err(StatusCode::CONFLICT, e.to_string())
    })?;
    crate::notify_store_changed("projects");
    crate::notify_store_changed("profiles");
    Ok(Json(json!({ "deleted": true })))
}

async fn create_project_profiles_ep(
    Path(id): Path<String>,
    Json(body): Json<ProjectProfilesReq>,
) -> ApiResult {
    let metas = crate::create_in_project_core(
        crate::main_window().as_ref(),
        &id,
        body.count.unwrap_or(1),
        body.name_prefix.as_deref(),
        None,
    )
    .map_err(|e| err(StatusCode::BAD_REQUEST, e.to_string()))?;
    crate::notify_store_changed("profiles");
    Ok(Json(serde_json::to_value(metas).unwrap_or(Value::Null)))
}
/// 项目模板克隆: config (绑定指纹模板 + 省流默认 + 并发/缓存预算 + TTL)
/// + 可选 profiles 一起复制成 N 个新项目; 各克隆从空共享缓存起步.
async fn clone_project_ep(Path(id): Path<String>, Json(body): Json<ProjectCloneReq>) -> ApiResult {
    let out = crate::projects::clone_project(
        &id,
        body.name_prefix.as_deref(),
        body.count.unwrap_or(1),
        body.ttl_seconds,
        body.clone_profiles.unwrap_or(false),
    )
    .map_err(|e| match e.to_string() {
        s if s.contains("project not found") => err(StatusCode::NOT_FOUND, s),
        s => err(StatusCode::BAD_REQUEST, s),
    })?;
    crate::notify_store_changed("projects");
    if body.clone_profiles.unwrap_or(false) {
        crate::notify_store_changed("profiles");
    }
    Ok(Json(serde_json::to_value(out).unwrap_or(Value::Null)))
}
/// 项目健康分快照 (最近一次指纹一致性巡检)。还没跑过时返回
/// `{ "project_id": ..., "checked": false }`。
async fn project_health_ep(Path(id): Path<String>) -> ApiResult {
    match crate::project_health::get_snapshot(&id) {
        Some(snap) => Ok(Json(snap)),
        None => Ok(Json(json!({
            "project_id": id,
            "checked": false,
        }))),
    }
}

/// 对项目内正在运行的 profile 实时跑一次指纹一致性巡检并更新快照。
async fn project_health_check_ep(Path(id): Path<String>) -> ApiResult {
    let report = crate::project_health::run_check(&id)
        .await
        .map_err(|e| err(StatusCode::INTERNAL_SERVER_ERROR, e.to_string()))?;
    Ok(Json(report))
}

/// POST /projects/:id/replays/run — 项目级批量回放: replay a saved UI flow in
/// every profile window of a project (新窗口逐个回放, 共享缓存全命中).
async fn project_replay_run_ep(Path(id): Path<String>, Json(body): Json<ProjectReplayRunBody>) -> ApiResult {
    let out = crate::ui_replay::start_project(&id, &body.replay_id, body.concurrency.unwrap_or(2))
        .map_err(|e| err(StatusCode::BAD_REQUEST, e.to_string()))?;
    Ok(Json(json!(out)))
}

async fn set_profile_project_ep(Path(id): Path<String>, Json(body): Json<SetProjectReq>) -> ApiResult {
    let (resolved, created) = crate::projects::resolve(
        body.project_id.as_deref(),
        None,
        body.ttl_seconds,
    )
    .map_err(|e| err(StatusCode::BAD_REQUEST, e.to_string()))?;
    if created {
        crate::notify_store_changed("projects");
    }
    crate::profile::set_project(&id, resolved.as_deref())
        .map_err(|e| err(StatusCode::INTERNAL_SERVER_ERROR, e.to_string()))?;
    crate::notify_store_changed("profiles");
    Ok(Json(json!({ "ok": true })))
}

async fn clear_profile_project_ep(Path(id): Path<String>) -> ApiResult {
    crate::profile::set_project(&id, None)
        .map_err(|e| err(StatusCode::INTERNAL_SERVER_ERROR, e.to_string()))?;
    crate::notify_store_changed("profiles");
    Ok(Json(json!({ "ok": true })))
}


// ---- data assets: profile export/import, one-file backup, sync dir ----

#[derive(Deserialize)]
struct ProfileExportReq {
    profile_id: String,
    path: String,
}

/// POST /profiles/export — pack one profile into a portable `.fxprofile` archive.
async fn profile_export_ep(Json(body): Json<ProfileExportReq>) -> ApiResult {
    let m = crate::profile_pack::export_profile(&body.profile_id, std::path::Path::new(&body.path))
        .map_err(|e| err(StatusCode::BAD_REQUEST, format!("{e:#}")))?;
    Ok(Json(json!(m)))
}

#[derive(Deserialize)]
struct ProfileImportReq {
    paths: Vec<String>,
    #[serde(default)]
    name_hint: Option<String>,
}

/// POST /profiles/import — import one or more `.fxprofile` archives. Returns a
/// result per archive; failures are reported in `errors` and do not abort the rest.
async fn profile_import_ep(Json(body): Json<ProfileImportReq>) -> ApiResult {
    let mut out = Vec::new();
    let mut errs = Vec::new();
    for p in &body.paths {
        match crate::profile_pack::import_profile(std::path::Path::new(p), body.name_hint.as_deref()) {
            Ok(r) => out.push(json!(r)),
            Err(e) => errs.push(format!("{p}: {e:#}")),
        }
    }
    if out.is_empty() && !errs.is_empty() {
        return Err(err(StatusCode::BAD_REQUEST, errs.join("; ")));
    }
    crate::notify_store_changed("profiles");
    Ok(Json(json!({ "imported": out, "errors": errs, "count": out.len() })))
}

#[derive(Deserialize)]
struct BackupPathReq {
    path: String,
}

/// POST /backup — one-file whole-data backup (profiles + user-data + config).
async fn backup_create_ep(Json(body): Json<BackupPathReq>) -> ApiResult {
    let m = crate::backup::backup_all(std::path::Path::new(&body.path))
        .map_err(|e| err(StatusCode::INTERNAL_SERVER_ERROR, format!("{e:#}")))?;
    Ok(Json(json!(m)))
}

/// POST /backup/restore — restore from a one-file backup (never clobbers local state).
async fn backup_restore_ep(Json(body): Json<BackupPathReq>) -> ApiResult {
    let r = crate::backup::restore_backup(std::path::Path::new(&body.path))
        .map_err(|e| err(StatusCode::BAD_REQUEST, format!("{e:#}")))?;
    crate::notify_store_changed("profiles");
    Ok(Json(json!(r)))
}

fn default_cookie_format() -> String {
    "json".into()
}

#[derive(Deserialize)]
struct CookieStdExportReq {
    path: String,
    #[serde(default = "default_cookie_format")]
    format: String,
}

/// POST /profiles/:id/cookies/export — standard cookie file ("netscape" | "json").
async fn cookies_export_standard_ep(Path(id): Path<String>, Json(body): Json<CookieStdExportReq>) -> ApiResult {
    let cookies = crate::cookies::export(&id)
        .map_err(|e| err(StatusCode::INTERNAL_SERVER_ERROR, e.to_string()))?;
    let body_text = match body.format.to_ascii_lowercase().as_str() {
        "netscape" => crate::cookie_formats::to_netscape(&cookies),
        "json" | "jar" => crate::cookie_formats::to_json_jar(&cookies),
        other => return Err(err(StatusCode::BAD_REQUEST, format!("unknown format `{other}` (use netscape|json)"))),
    };
    if let Some(parent) = std::path::Path::new(&body.path).parent() {
        std::fs::create_dir_all(parent).map_err(|e| err(StatusCode::INTERNAL_SERVER_ERROR, e.to_string()))?;
    }
    std::fs::write(&body.path, body_text).map_err(|e| err(StatusCode::INTERNAL_SERVER_ERROR, e.to_string()))?;
    Ok(Json(json!({ "exported": cookies.len(), "path": body.path, "format": body.format.to_ascii_lowercase() })))
}

/// POST /profiles/:id/cookies/import — read a standard cookie file into the profile.
async fn cookies_import_standard_ep(Path(id): Path<String>, Json(body): Json<CookieStdExportReq>) -> ApiResult {
    if crate::is_profile_running(&id) {
        return Err(err(StatusCode::CONFLICT, "stop the profile before importing cookies"));
    }
    let raw = std::fs::read_to_string(&body.path).map_err(|e| err(StatusCode::BAD_REQUEST, e.to_string()))?;
    let cookies = match body.format.to_ascii_lowercase().as_str() {
        "netscape" => crate::cookie_formats::from_netscape(&raw),
        "json" | "jar" => crate::cookie_formats::from_json_jar(&raw).map_err(|e| err(StatusCode::BAD_REQUEST, e.to_string()))?,
        other => return Err(err(StatusCode::BAD_REQUEST, format!("unknown format `{other}` (use netscape|json)"))),
    };
    let n = crate::cookies::import(&id, &cookies).map_err(|e| err(StatusCode::INTERNAL_SERVER_ERROR, e.to_string()))?;
    let _ = crate::cookies::account_save(&id, &cookies);
    Ok(Json(json!({ "imported": n, "format": body.format.to_ascii_lowercase() })))
}

/// GET /backup/sync-dir — the configured backup / sync directory (null = disabled).
async fn sync_dir_get_ep() -> ApiResult {
    let s = crate::settings::load().map_err(|e| err(StatusCode::INTERNAL_SERVER_ERROR, e.to_string()))?;
    Ok(Json(json!({ "path": s.sync_backup_dir })))
}

#[derive(Deserialize)]
struct SyncDirSetReq {
    #[serde(default)]
    path: Option<String>,
}

/// PUT /backup/sync-dir — set (or clear, when `path` is null) the sync directory.
async fn sync_dir_set_ep(Json(body): Json<SyncDirSetReq>) -> ApiResult {
    crate::settings::update(|s| {
        s.sync_backup_dir = body.path.clone();
        Ok(())
    })
    .map_err(|e| err(StatusCode::INTERNAL_SERVER_ERROR, e.to_string()))?;
    Ok(Json(json!({ "ok": true })))
}

/// GET /backup/sync-dir/scan — list `.fxprofile` archives waiting in the sync dir.
async fn sync_dir_scan_ep() -> ApiResult {
    let s = crate::settings::load().map_err(|e| err(StatusCode::INTERNAL_SERVER_ERROR, e.to_string()))?;
    let Some(dir) = s.sync_backup_dir else {
        return Ok(Json(json!({ "path": null, "archives": [] })));
    };
    let mut out = Vec::new();
    for p in crate::profile_pack::list_archives(std::path::Path::new(&dir))
        .map_err(|e| err(StatusCode::INTERNAL_SERVER_ERROR, e.to_string()))?
    {
        let md = std::fs::metadata(&p).map_err(|e| err(StatusCode::INTERNAL_SERVER_ERROR, e.to_string()))?;
        let modified_ms = md
            .modified()
            .ok()
            .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
            .map(|d| d.as_millis() as u64)
            .unwrap_or(0);
        out.push(json!({
            "name": p.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default(),
            "path": p.display().to_string(),
            "size_bytes": md.len(),
            "modified_ms": modified_ms,
        }));
    }
    Ok(Json(json!({ "path": dir, "archives": out })))
}

#[derive(Deserialize)]
struct SyncDirExportReq {
    #[serde(default)]
    profile_ids: Vec<String>,
}

/// POST /backup/sync-dir/export — export profiles (empty list = all) into the sync dir.
async fn sync_dir_export_ep(Json(body): Json<SyncDirExportReq>) -> ApiResult {
    let s = crate::settings::load().map_err(|e| err(StatusCode::INTERNAL_SERVER_ERROR, e.to_string()))?;
    let dir = s
        .sync_backup_dir
        .ok_or_else(|| err(StatusCode::BAD_REQUEST, "no sync directory configured"))?;
    let dir = std::path::PathBuf::from(&dir);
    std::fs::create_dir_all(&dir).map_err(|e| err(StatusCode::INTERNAL_SERVER_ERROR, e.to_string()))?;
    let ids: Vec<String> = if body.profile_ids.is_empty() {
        crate::profile::list_all()
            .map_err(|e| err(StatusCode::INTERNAL_SERVER_ERROR, e.to_string()))?
            .into_iter()
            .map(|p| p.id)
            .collect()
    } else {
        body.profile_ids
    };
    let mut out = Vec::new();
    for id in ids {
        let name = crate::profile::load_raw(&id)
            .ok()
            .and_then(|p| p.config.get("name").and_then(|v| v.as_str()).map(|s| s.to_string()))
            .unwrap_or_else(|| id.clone());
        let safe_name: String = name
            .chars()
            .map(|c| if c.is_ascii_alphanumeric() || c == '-' || c == '_' { c } else { '_' })
            .collect();
        let dest = dir.join(format!("{safe_name}-{id}.{}", crate::profile_pack::PACKAGE_EXT));
        let m = crate::profile_pack::export_profile(&id, &dest)
            .map_err(|e| err(StatusCode::INTERNAL_SERVER_ERROR, format!("{id}: {e:#}")))?;
        out.push(json!(m));
    }
    Ok(Json(json!({ "exported": out, "count": out.len() })))
}

/// POST /backup/sync-dir/import — import every archive currently in the sync dir.
async fn sync_dir_import_ep() -> ApiResult {
    let s = crate::settings::load().map_err(|e| err(StatusCode::INTERNAL_SERVER_ERROR, e.to_string()))?;
    let dir = s
        .sync_backup_dir
        .ok_or_else(|| err(StatusCode::BAD_REQUEST, "no sync directory configured"))?;
    let paths = crate::profile_pack::list_archives(std::path::Path::new(&dir))
        .map_err(|e| err(StatusCode::INTERNAL_SERVER_ERROR, e.to_string()))?;
    let mut out = Vec::new();
    let mut errs = Vec::new();
    for p in paths {
        match crate::profile_pack::import_profile(&p, None) {
            Ok(r) => out.push(json!(r)),
            Err(e) => errs.push(format!("{}: {e:#}", p.display())),
        }
    }
    crate::notify_store_changed("profiles");
    Ok(Json(json!({ "imported": out, "errors": errs, "count": out.len() })))
}

// ---- Captcha pipeline (验证码闭环 · 打码平台) ----

/// GET /captcha/providers — provider catalog incl. masked keys.
async fn captcha_providers_ep() -> ApiResult {
    Ok(Json(json!(crate::captcha::provider_infos())))
}

/// GET /captcha/prefs — masked prefs (keys never leave the app in full).
async fn captcha_prefs_get_ep() -> ApiResult {
    let prefs = crate::captcha::prefs_view()
        .map_err(|e| err(StatusCode::INTERNAL_SERVER_ERROR, e.to_string()))?;
    Ok(Json(json!(prefs)))
}

/// PUT /captcha/prefs — persist keys / timeout; empty & "masked:" keys ignored.
async fn captcha_prefs_set_ep(Json(body): Json<crate::captcha::CaptchaPrefsInput>) -> ApiResult {
    let prefs = crate::captcha::update_prefs(body)
        .map_err(|e| err(StatusCode::BAD_REQUEST, e.to_string()))?;
    Ok(Json(json!(prefs)))
}

/// POST /captcha/solve — solve through the configured pipeline.
async fn captcha_solve_ep(Json(body): Json<crate::captcha::CaptchaTask>) -> ApiResult {
    let out = crate::captcha::solve(&body)
        .await
        .map_err(|e| err(StatusCode::BAD_GATEWAY, e.to_string()))?;
    Ok(Json(json!(out)))
}

/// POST /captcha/test/:provider — solve with one explicit provider.
async fn captcha_test_ep(
    Path(provider): Path<String>,
    Json(body): Json<crate::captcha::CaptchaTask>,
) -> ApiResult {
    let out = crate::captcha::test(&provider, &body)
        .await
        .map_err(|e| err(StatusCode::BAD_GATEWAY, e.to_string()))?;
    Ok(Json(json!(out)))
}

// ---- Local captcha checkbox helper (本地勾选助手) ----
// Scope: checkbox-style challenges only. Never claims a solved puzzle.

/// POST /captcha/local/click — locate + optionally click a checkbox challenge.
async fn captcha_local_click_ep(
    Json(body): Json<crate::captcha_local::LocalClickRequest>,
) -> ApiResult {
    let out = crate::captcha_local::click(body)
        .await
        .map_err(|e| err(StatusCode::BAD_GATEWAY, e.to_string()))?;
    Ok(Json(json!(out)))
}

/// POST /captcha/local/template — crop a region of the current viewport into
/// an operator-supplied template PNG for later matching.
async fn captcha_local_template_create_ep(
    Json(body): Json<crate::captcha_local::TemplateCreateRequest>,
) -> ApiResult {
    let out = crate::captcha_local::create_template(body)
        .await
        .map_err(|e| err(StatusCode::BAD_REQUEST, e.to_string()))?;
    Ok(Json(out))
}

/// GET /captcha/local/templates — list operator-supplied template PNGs.
async fn captcha_local_templates_ep() -> ApiResult {
    let out = crate::captcha_local::list_templates()
        .map_err(|e| err(StatusCode::INTERNAL_SERVER_ERROR, e.to_string()))?;
    Ok(Json(json!(out)))
}

// ---- server ----

fn api_router() -> Router {
    Router::new()
        .route("/profiles", get(list_profiles).post(create_profile))
        .route("/profiles/temporary", post(create_temporary))
        .route("/profiles/:id", get(get_profile).patch(edit_profile).delete(delete_profile))
        .route("/profiles/:id/start", post(start_profile))
        .route("/profiles/start-by-code/:code", post(start_profile_by_code))
        .route("/profiles/batch/start", post(batch_start_profiles))
        .route("/profiles/batch/stop", post(batch_stop_profiles))
        .route("/profiles/:id/stop", post(stop_profile))
        .route("/profiles/:id/cookies", get(export_cookies).post(import_cookies))
        .route("/profiles/:id/robot", get(robot_get).post(robot_save))
        .route("/profiles/:id/robot/start", post(robot_start))
        .route("/profiles/:id/robot/stop", post(robot_stop))
        .route("/profiles/:id/robot/status", get(robot_status))
        .route("/schedules", get(list_schedules).post(create_schedule))
        .route("/schedules/:id", patch(update_schedule).delete(delete_schedule))
        .route("/schedules/:id/run", post(run_schedule))
        .route("/folders", get(list_folders))
        .route("/folders/:folder", patch(rename_folder_ep).delete(delete_folder_ep))
        .route("/folders/:folder/profiles", post(create_profile_in_folder))
        .route("/fingerprint/new", get(new_fingerprint))
        .route("/fingerprint/new/:platform", get(new_fingerprint_for))
        .route("/fingerprints", get(list_fingerprints))
        .route("/running", get(list_running))
        .route("/proxies", get(list_proxies).post(add_proxy))
        .route("/proxies/:id", delete(delete_proxy))
        .route("/proxies/:id/test/chain", post(test_proxy_chain))
        .route("/api-keys", get(list_api_keys).post(create_api_key))
        .route("/api-keys/:id", patch(update_api_key).delete(delete_api_key))
        .route("/extensions", get(list_extensions).post(add_extension))
        .route("/extensions/:id", delete(delete_extension))
        .route("/bookmarks", get(list_bookmarks).post(save_bookmark))
        .route("/bookmarks/:id", delete(delete_bookmark))
        .route("/trash", get(list_trash))
        .route("/trash/:id", delete(purge_trash))
        .route("/trash/:id/restore", post(restore_trash))
        .route("/logs", get(logs_tail))
        .route("/logs/enable", post(logs_enable))
        .route("/profiles/:id/fingerprint/coherence", get(fingerprint_coherence_ep))
        .route("/webhooks/test", post(webhook_test_ep))
        .route("/scripts", get(list_scripts).post(create_script))
        .route("/scripts/:id", patch(update_script).delete(delete_script))
        .route("/scripts/:id/run", post(run_script_ep))
        .route("/scripts/record/start", post(script_record_start))
        .route("/scripts/record/stop", post(script_record_stop))
        .route("/profiles/:id/script/stop", post(stop_script_ep))
        .route("/profiles/:id/script/status", get(script_status_ep))
        .route("/profiles/:id/script/record", get(script_record_status))
        .route("/profiles/:id/script/test", post(script_test_ep))
        .route("/profiles/:id/net-rules", get(list_net_rules).put(set_net_rule).delete(clear_net_rules))
        .route("/profiles/:id/net-rules/:rule_id", delete(delete_net_rule))
        .route("/profiles/:id/net-rules/apply-set", post(apply_rule_set_ep))
        .route("/net-rule-sets", get(list_rule_sets_ep).post(save_rule_set_ep))
        .route("/net-rule-sets/:name", delete(delete_rule_set_ep))
        .route("/profiles/:id/throttle", get(get_throttle_ep).put(set_throttle_ep))
        .route(
            "/profiles/:id/har-baselines",
            get(list_baselines_ep).post(create_baseline_ep),
        )
        .route("/profiles/:id/har-baselines/:name", delete(delete_baseline_ep))
        .route("/profiles/:id/har-baselines/:name/diff", get(diff_baseline_ep))
        .route("/test-cases", get(list_test_cases_ep).post(save_test_case_ep))
        .route("/test-cases/kinds", get(test_case_kinds_ep))
        .route("/test-cases/:id", delete(delete_test_case_ep))
        .route("/profiles/:id/test-cases/:case_id/run", post(run_test_case_ep))
        .route("/test-cases/:case_id/run-matrix", post(run_test_case_matrix_ep))
        .route(
            "/profiles/:id/test-cases/:case_id/run-vars",
            post(run_test_case_vars_ep),
        )
        .route("/profiles/:id/save-data", get(get_save_data_ep).put(set_save_data_ep))
        .route("/profiles/:id/project", put(set_profile_project_ep).delete(clear_profile_project_ep))
        .route("/profiles/:id/init-scripts", get(list_init_scripts_ep).post(inject_init_script_ep))
        .route("/profiles/:id/init-scripts/:index", delete(delete_init_script_ep))
        .route("/profiles/:id/packets", get(list_packets_ep).delete(clear_packets_ep))
        .route("/profiles/:id/packets/status", get(packet_status_ep))
        .route("/profiles/:id/packets/aggregate", get(aggregate_packets_ep))
        .route("/profiles/:id/packets/capture", post(set_packet_capture_ep))
        .route("/profiles/:id/packets/analyze", post(packet_analyze_ep))
        .route("/profiles/:id/packets/export.har", get(export_packets_har_ep))
        .route("/profiles/:id/packets/export", post(export_packets_ep))
        .route("/profiles/:id/packets/:pid", get(get_packet_ep))
        .route("/profiles/:id/packets/:pid/decoded", get(decode_packet_ep))
        .route("/profiles/:id/ws-frames", get(list_frames_ep).delete(clear_frames_ep))
        .route(
            "/profiles/:id/breakpoint",
            get(get_breakpoint_ep).put(set_breakpoint_ep),
        )
        .route("/profiles/:id/breakpoint/rules", post(upsert_bp_rule_ep))
        .route(
            "/profiles/:id/breakpoint/rules/:rule_id",
            delete(delete_bp_rule_ep),
        )
        .route("/profiles/:id/breakpoint/reset-hits", post(bp_reset_hits_ep))
        .route("/profiles/:id/breakpoint/test", post(bp_test_ep))
        .route("/profiles/:id/breakpoint/holds", get(list_holds_ep))
        .route(
            "/profiles/:id/breakpoint/holds/continue-all",
            post(bp_continue_all_ep),
        )
        .route(
            "/profiles/:id/breakpoint/holds/:key/continue",
            post(bp_continue_ep),
        )
        .route(
            "/profiles/:id/breakpoint/holds/:key/continue-response",
            post(bp_continue_response_ep),
        )
        .route(
            "/profiles/:id/breakpoint/holds/:key/fulfill",
            post(bp_fulfill_ep),
        )
        .route("/profiles/:id/breakpoint/holds/:key/fail", post(bp_fail_ep))
        .route("/profiles/:id/packets/import-har", post(import_har_ep))
        .route(
            "/profiles/:id/packets/load-persisted",
            post(load_persisted_ep),
        )
        .route("/profiles/:id/packet-archives", post(archive_save_ep))
        .route(
            "/profiles/:id/packet-archives/:name/load",
            post(archive_load_ep),
        )
        .route(
            "/profiles/:id/packet-findings",
            get(packet_findings_ep),
        )
        .route("/packet-archives", get(archive_list_ep))
        .route("/packet-archives/:name", delete(archive_delete_ep))
        .route("/packet-archives/:name/snapshot", get(archive_snapshot_ep))
        .route("/packet-compares", get(compare_archives_ep))
        .route("/packet-views", get(views_list_ep).post(views_save_ep))
        .route("/packet-views/:id", delete(views_delete_ep))
        .route("/test-cases/:case_id/report", get(test_case_report_ep))
        .route("/ws/packets", get(packets_ws_ep))
        .route("/replays", get(list_replays_ep).post(create_replay_ep))
        .route("/replays/export-code", post(export_replay_code_ep))
        .route("/replays/inline", post(inline_replay_ep))
        .route("/replays/:id", get(get_replay_ep).put(update_replay_ep).delete(delete_replay_ep))
        .route("/replays/:id/run", post(run_replay_ep))
        .route("/replays/:id/batch", post(run_replay_batch_ep))
        .route("/projects", get(list_projects_ep).post(create_project_ep))
        .route("/projects/stats", get(projects_stats_ep))
        .route("/projects/cache-stats", get(global_cache_stats_ep))
        .route("/projects/cache-entries", get(global_cache_entries_ep))
        .route("/projects/cache", delete(clear_global_cache_ep))
        .route("/cache-whitelist", get(cache_whitelist_list_ep).put(cache_whitelist_set_ep))
        .route("/cache-whitelist/enabled", put(cache_whitelist_enabled_ep))
        .route("/cache-whitelist/scope", put(cache_whitelist_scope_ep))
        .route("/net-rules/unblock-signals", post(net_rules_unblock_signals_ep))
        .route("/cache-whitelist/reset", post(cache_whitelist_reset_ep))
        .route("/cache-whitelist/auto-learn", put(cache_whitelist_auto_learn_ep))
        .route("/projects/:id/traffic-stats", delete(reset_traffic_stats_ep))
        .route("/cache-whitelist/learned/forget", post(cache_whitelist_forget_ep))
        .route("/cache-whitelist/learned", delete(cache_whitelist_clear_learned_ep))
        .route("/projects/:id", get(get_project_ep).patch(update_project_ep).delete(delete_project_ep))
        .route("/projects/:id/profiles", post(create_project_profiles_ep))
        .route("/projects/:id/clone", post(clone_project_ep))
        .route("/projects/:id/health", get(project_health_ep))
        .route("/projects/:id/cache", delete(clear_project_cache_ep))
        .route("/projects/:id/cache/files", get(project_cache_files_ep))

        .route("/projects/:id/health/check", post(project_health_check_ep))
        .route("/profiles/export", post(profile_export_ep))
        .route("/profiles/import", post(profile_import_ep))
        .route("/backup", post(backup_create_ep))
        .route("/backup/restore", post(backup_restore_ep))
        .route("/profiles/:id/cookies/export", post(cookies_export_standard_ep))
        .route("/profiles/:id/cookies/import", post(cookies_import_standard_ep))
        .route("/backup/sync-dir", get(sync_dir_get_ep).put(sync_dir_set_ep))
        .route("/backup/sync-dir/scan", get(sync_dir_scan_ep))
        .route("/backup/sync-dir/export", post(sync_dir_export_ep))
        .route("/backup/sync-dir/import", post(sync_dir_import_ep))
    .route("/ui-replays", get(ui_replays_list_ep).post(ui_replays_create_ep))
    .route("/ui-replays/:id", get(get_ui_replay_ep).patch(update_ui_replay_ep).delete(delete_ui_replay_ep))
    .route("/ui-replays/record/start", post(ui_replay_record_start_ep))
    .route("/ui-replays/record/status", post(ui_replay_record_status_ep))
    .route("/ui-replays/record/stop", post(ui_replay_record_stop_ep))
    .route("/ui-replays/:id/run", post(run_ui_replay_ep))
    .route("/ui-replays/:id/batch", post(run_ui_replay_batch_ep))
    .route("/ui-replays/:id/batch/status", get(ui_replay_batch_status_ep))
    .route("/ui-replays/:id/batch/stop", post(stop_ui_replay_batch_ep))
    .route("/profiles/:id/ui-replay/status", get(ui_replay_status_ep))
    .route("/profiles/:id/ui-replay/stop", post(stop_ui_replay_ep))
    .route("/projects/:id/replays/run", post(project_replay_run_ep))
        .route("/profiles/:id/replays/import", post(import_packet_replay_ep))
        .route("/agents/docs", get(docs_list_ep).post(docs_create_ep))
        .route("/agents/docs/search", get(docs_search_ep))
        .route("/agents/docs/:id", delete(docs_delete_ep))
        .route("/agents/reports", get(reports_history_ep))
        .route("/agents/reports/weekly", post(reports_weekly_ep))
        .route("/agents/reports/health", post(reports_health_ep))
        .route("/sms/settings", get(sms_settings_get_ep).put(sms_settings_set_ep))
        .route("/sms/profile", get(sms_profile_ep))
        .route("/sms/prices", get(sms_prices_ep))
        .route("/sms/countries", get(sms_countries_ep))
        .route("/sms/orders", get(sms_history_ep).post(sms_order_ep))
        .route("/sms/orders/:id", delete(sms_delete_ep))
        .route("/sms/orders/:id/check", post(sms_check_ep))
        .route("/sms/orders/:id/finish", post(sms_finish_ep))
        .route("/sms/orders/:id/cancel", post(sms_cancel_ep))
        .route("/captcha/providers", get(captcha_providers_ep))
        .route("/captcha/prefs", get(captcha_prefs_get_ep).put(captcha_prefs_set_ep))
        .route("/captcha/solve", post(captcha_solve_ep))
        .route("/captcha/test/:provider", post(captcha_test_ep))
        .route("/captcha/local/click", post(captcha_local_click_ep))
        .route(
            "/captcha/local/template",
            post(captcha_local_template_create_ep).get(captcha_local_templates_ep),
        )
        .nest("/v1", crate::openai_api::router())
        // auth (identity) runs first, then authorize (scoped API-key rules).
        .route_layer(middleware::from_fn(authorize))
        .route_layer(middleware::from_fn(auth))
}

pub async fn serve(secret: String, port: u16) {
    set_secret(&secret);
    if let Ok(s) = crate::settings::load() {
        set_log_enabled(s.api_log_enabled);
    }

    let protected = api_router();

    let app = Router::new()
        .route("/health", get(health))
        .route("/__echo_headers", get(echo_headers))
        .merge(protected)
        .layer(middleware::from_fn(host_guard))
        .layer(middleware::from_fn(request_logger));

    let addr = std::net::SocketAddr::from(([127, 0, 0, 1], port));
    match tokio::net::TcpListener::bind(addr).await {
        Ok(listener) => {
            eprintln!("[launcher] automation API listening on http://{addr}");
            if let Err(e) = axum::serve(listener, app).await {
                eprintln!("[launcher] API server error: {e}");
            }
        }
        Err(e) => eprintln!("[launcher] API bind {addr} failed: {e}"),
    }
}


#[cfg(test)]
mod tests {
    use super::*;
    use axum::body::Body;
    use axum::http::Request as HttpRequest;
    use tower::ServiceExt;

    fn app() -> Router {
        Router::new()
            .route("/health", get(health))
            .merge(api_router())
            .layer(middleware::from_fn(request_logger))
    }

    fn bearer(secret: &str) -> String {
        format!("Bearer {}", mint(secret, 60).unwrap())
    }

    fn req_get(uri: &str, token: Option<&str>) -> HttpRequest<Body> {
        let mut b = HttpRequest::builder().uri(uri);
        if let Some(t) = token {
            b = b.header(AUTHORIZATION, t);
        }
        b.body(Body::empty()).unwrap()
    }

    fn json_req(method: &str, uri: &str, token: &str, body: &str) -> HttpRequest<Body> {
        HttpRequest::builder()
            .method(method)
            .uri(uri)
            .header("content-type", "application/json")
            .header(AUTHORIZATION, token)
            .body(Body::from(body.to_string()))
            .unwrap()
    }

    #[tokio::test]
    async fn health_is_public() {
        set_secret("t");
        let res = app().oneshot(req_get("/health", None)).await.unwrap();
        assert_eq!(res.status(), StatusCode::OK);
    }

    #[tokio::test]
    async fn protected_routes_require_token() {
        set_secret("t");
        let res = app().oneshot(req_get("/profiles", None)).await.unwrap();
        assert_eq!(res.status(), StatusCode::UNAUTHORIZED);
    }

    #[tokio::test]
    async fn net_rules_crud_roundtrip() {
        set_secret("t");
        let tok = bearer("t");
        let pid = "test-net-rules-admin";

        // invalid rule (no block/request/response side effect) -> 400
        let res = app()
            .oneshot(json_req(
                "PUT",
                &format!("/profiles/{pid}/net-rules"),
                &tok,
                r#"{"id":"r1","url":"*"}"#,
            ))
            .await
            .unwrap();
        assert_eq!(res.status(), StatusCode::BAD_REQUEST);

        // valid rule -> 200 and listed
        let res = app()
            .oneshot(json_req(
                "PUT",
                &format!("/profiles/{pid}/net-rules"),
                &tok,
                r#"{"id":"admin-r1","url":"https://example.com/*","block":true}"#,
            ))
            .await
            .unwrap();
        assert_eq!(res.status(), StatusCode::OK);

        let res = app()
            .oneshot(req_get(&format!("/profiles/{pid}/net-rules"), Some(&tok)))
            .await
            .unwrap();
        assert_eq!(res.status(), StatusCode::OK);
        let v: Value = serde_json::from_slice(&axum::body::to_bytes(res.into_body(), usize::MAX).await.unwrap())
            .unwrap();
        assert_eq!(v["count"], json!(1));

        // DELETE all -> ok, list empty again
        let res = app()
            .oneshot(json_req("DELETE", &format!("/profiles/{pid}/net-rules"), &tok, ""))
            .await
            .unwrap();
        assert_eq!(res.status(), StatusCode::OK);
        let res = app()
            .oneshot(req_get(&format!("/profiles/{pid}/net-rules"), Some(&tok)))
            .await
            .unwrap();
        let v: Value = serde_json::from_slice(&axum::body::to_bytes(res.into_body(), usize::MAX).await.unwrap())
            .unwrap();
        assert_eq!(v["count"], json!(0));
    }

    #[tokio::test]
    async fn remove_net_rule_404_when_gone() {
        set_secret("t");
        let tok = bearer("t");
        let pid = "test-net-rules-gone";
        let res = app()
            .oneshot(json_req("DELETE", &format!("/profiles/{pid}/net-rules/nope"), &tok, ""))
            .await
            .unwrap();
        assert_eq!(res.status(), StatusCode::NOT_FOUND);
    }

    #[tokio::test]
    async fn init_scripts_require_running_profile() {
        set_secret("t");
        let tok = bearer("t");
        let pid = "test-init-script-not-running";
        let res = app()
            .oneshot(json_req(
                "POST",
                &format!("/profiles/{pid}/init-scripts"),
                &tok,
                r#"{"source":"window.__x=1"}"#,
            ))
            .await
            .unwrap();
        assert_eq!(res.status(), StatusCode::CONFLICT);
    }

    #[tokio::test]
    async fn agent_docs_crud_and_search() {
        set_secret("t");
        let tok = bearer("t");
        // `/agents/docs` persists under `config_root()`, which is a
        // process-global test override. Hold the shared store lock and point
        // it at a private temp dir so this test cannot race (or be clobbered
        // by) `agent_docs::tests` / other config-root tests.
        let _serial = crate::store::DATA_ROOT_TEST_SERIAL.lock().unwrap_or_else(|p| p.into_inner());
        let docs_dir = std::env::temp_dir().join(format!(
            "forxy-api-docs-{}",
            uuid::Uuid::new_v4().simple()
        ));
        std::fs::create_dir_all(&docs_dir).unwrap();
        crate::store::set_config_root_for_test(Some(docs_dir.clone()));

        // create a doc -> 200, source user, has id
        let res = app()
            .oneshot(json_req(
                "POST",
                "/agents/docs",
                &tok,
                r#"{"title":"测试文档","category":"代理","tags":["socks5h"],"content":"body mentions socks5h import drop"}"#,
            ))
            .await
            .unwrap();
        assert_eq!(res.status(), StatusCode::OK);
        let v: Value = serde_json::from_slice(&axum::body::to_bytes(res.into_body(), usize::MAX).await.unwrap())
            .unwrap();
        assert_eq!(v["source"], json!("user"));
        let id = v["id"].as_str().unwrap().to_string();

        // visible in the list
        let res = app()
            .oneshot(req_get("/agents/docs", Some(&tok)))
            .await
            .unwrap();
        assert_eq!(res.status(), StatusCode::OK);
        let v: Value = serde_json::from_slice(&axum::body::to_bytes(res.into_body(), usize::MAX).await.unwrap())
            .unwrap();
        assert!(v["user_count"].as_u64().unwrap() >= 1);
        assert!(v["docs"]
            .as_array()
            .unwrap()
            .iter()
            .any(|d| d["id"] == id));

        // ranked search finds it
        let res = app()
            .oneshot(req_get("/agents/docs/search?q=socks5h", Some(&tok)))
            .await
            .unwrap();
        assert_eq!(res.status(), StatusCode::OK);
        let v: Value = serde_json::from_slice(&axum::body::to_bytes(res.into_body(), usize::MAX).await.unwrap())
            .unwrap();
        assert!(v["results"]
            .as_array()
            .unwrap()
            .iter()
            .any(|r| r["id"] == id));

        // delete -> gone
        let res = app()
            .oneshot(json_req("DELETE", &format!("/agents/docs/{id}"), &tok, ""))
            .await
            .unwrap();
        assert_eq!(res.status(), StatusCode::OK);
        let res = app()
            .oneshot(req_get("/agents/docs", Some(&tok)))
            .await
            .unwrap();
        let v: Value = serde_json::from_slice(&axum::body::to_bytes(res.into_body(), usize::MAX).await.unwrap())
            .unwrap();
        assert!(!v["docs"]
            .as_array()
            .unwrap()
            .iter()
            .any(|d| d["id"] == id));

        // builtin docs are read-only -> 400
        let res = app()
            .oneshot(json_req("DELETE", "/agents/docs/builtin-1", &tok, ""))
            .await
            .unwrap();
        assert_eq!(res.status(), StatusCode::BAD_REQUEST);

        crate::store::set_config_root_for_test(None);
        let _ = std::fs::remove_dir_all(&docs_dir);
    }
    #[tokio::test]
    async fn init_scripts_list_empty_for_unknown_profile() {
        set_secret("t");
        let tok = bearer("t");
        let pid = "test-init-script-unknown";
        let res = app()
            .oneshot(req_get(&format!("/profiles/{pid}/init-scripts"), Some(&tok)))
            .await
            .unwrap();
        assert_eq!(res.status(), StatusCode::OK);
        let v: Value = serde_json::from_slice(&axum::body::to_bytes(res.into_body(), usize::MAX).await.unwrap())
            .unwrap();
        assert_eq!(v["count"], json!(0));
    }

    #[tokio::test]
    async fn packets_status_configure_list_clear() {
        set_secret("t");
        let tok = bearer("t");
        let pid = "test-packets-admin";

        // default status: capture enabled, no worker (no CDP), empty buffer
        let res = app()
            .oneshot(req_get(&format!("/profiles/{pid}/packets/status"), Some(&tok)))
            .await
            .unwrap();
        assert_eq!(res.status(), StatusCode::OK);
        let v: Value = serde_json::from_slice(&axum::body::to_bytes(res.into_body(), usize::MAX).await.unwrap())
            .unwrap();
        assert_eq!(v["profile_id"], json!(pid));
        assert_eq!(v["config"]["enabled"], json!(true));
        assert_eq!(v["config"]["body_capture"], json!(true));
        assert_eq!(v["worker_alive"], json!(false));
        assert_eq!(v["count"], json!(0));

        // list is empty for an unknown profile
        let res = app()
            .oneshot(req_get(&format!("/profiles/{pid}/packets?limit=10"), Some(&tok)))
            .await
            .unwrap();
        assert_eq!(res.status(), StatusCode::OK);
        let v: Value = serde_json::from_slice(&axum::body::to_bytes(res.into_body(), usize::MAX).await.unwrap())
            .unwrap();
        assert_eq!(v["count"], json!(0));
        assert_eq!(v["packets"].as_array().unwrap().len(), 0);

        // invalid patch -> 400
        let res = app()
            .oneshot(json_req(
                "POST",
                &format!("/profiles/{pid}/packets/capture"),
                &tok,
                r#"{"buffer_size":0}"#,
            ))
            .await
            .unwrap();
        assert_eq!(res.status(), StatusCode::BAD_REQUEST);

        // valid partial patch -> fresh status reflects it
        let res = app()
            .oneshot(json_req(
                "POST",
                &format!("/profiles/{pid}/packets/capture"),
                &tok,
                r#"{"enabled":false,"persist":true,"body_capture":false}"#,
            ))
            .await
            .unwrap();
        assert_eq!(res.status(), StatusCode::OK);
        let v: Value = serde_json::from_slice(&axum::body::to_bytes(res.into_body(), usize::MAX).await.unwrap())
            .unwrap();
        assert_eq!(v["config"]["enabled"], json!(false));
        assert_eq!(v["config"]["persist"], json!(true));
        assert_eq!(v["config"]["body_capture"], json!(false));

        // clear on an empty buffer -> ok
        let res = app()
            .oneshot(json_req("DELETE", &format!("/profiles/{pid}/packets"), &tok, ""))
            .await
            .unwrap();
        assert_eq!(res.status(), StatusCode::OK);
        let v: Value = serde_json::from_slice(&axum::body::to_bytes(res.into_body(), usize::MAX).await.unwrap())
            .unwrap();
        assert_eq!(v["ok"], json!(true));
        assert_eq!(v["removed"], json!(0));

        // fetching a nonexistent record -> 404
        let res = app()
            .oneshot(req_get(&format!("/profiles/{pid}/packets/nope"), Some(&tok)))
            .await
            .unwrap();
        assert_eq!(res.status(), StatusCode::NOT_FOUND);

        // HAR export -> valid HAR 1.2 shell (empty entries for this profile)
        let res = app()
            .oneshot(req_get(&format!("/profiles/{pid}/packets/export.har"), Some(&tok)))
            .await
            .unwrap();
        assert_eq!(res.status(), StatusCode::OK);
        let v: Value = serde_json::from_slice(&axum::body::to_bytes(res.into_body(), usize::MAX).await.unwrap())
            .unwrap();
        assert_eq!(v["log"]["version"], json!("1.2"));
        assert_eq!(v["log"]["creator"]["name"], json!("forxybrowser"));
        assert_eq!(v["log"]["entries"].as_array().unwrap().len(), 0);
    }
}
