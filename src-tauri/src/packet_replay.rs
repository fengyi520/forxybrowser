//! Protocol replay (协议重放器): turn captured packets into reusable HTTP
//! templates and replay them *inside the profile's own browser session*.
//!
//! Why inside the page session:
//!   - the request leaves through the environment's real Chromium network
//!     stack, so TLS/JA3 fingerprint, proxy, header order and cookie jar are
//!     the profile's own (指纹/代理/登录态三件套) — this is the moat versus
//!     bare `requests` scripts.
//!   - `credentials: "include"` carries the profile's cookies for that
//!     origin, so the replay is indistinguishable from a tab's own fetch at
//!     the HTTP layer.
//!
//! Product surface covered here:
//!   - templates saved from captured packets (抓包 → 一键存模板)
//!   - dynamic params / signature: `params_js` + `{{var}}` placeholders in
//!     url/headers/body (sign/timestamp anti-replay fields)
//!   - captcha integration slot: optional `captcha_js` executed before the
//!     request, result merged into the variable pool
//!   - assertions (`expect_status` / `expect_contains`) + auto retry
//!   - batch replay over variable lists (multi-account / loop)
//!   - cookie freshness hint (401/302/403 → auth_required, UI opens browser)
//!   - export to curl / Python (投喂开发者)
//!
//! Storage mirrors scripts.rs: `replays.json` under the config dir,
//! vault-encrypted when the master key exists (fallback to plain text).
//! Cookie / set-cookie headers are stripped when importing from a packet;
//! the page session attaches the profile's cookies itself.

use std::collections::BTreeMap;
use std::path::PathBuf;

use anyhow::{anyhow, Result};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};

use crate::{cdp_min, packet_capture, store};

// ---- model ----

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ReplayTemplate {
    pub id: String,
    pub name: String,
    pub description: String,
    pub method: String,
    pub url: String,
    /// Header map. Cookie-ish headers are never stored: the browser attaches
    /// the profile's own cookies during replay (登录态保鲜).
    pub headers: BTreeMap<String, String>,
    /// Raw request body. `{{var}}` placeholders are resolved at replay time.
    pub body: String,
    /// Static variables pre-seeded for placeholder resolution.
    pub vars: BTreeMap<String, Value>,
    /// Optional JS (page context) evaluated before each replay; the returned
    /// object is merged into the variable pool. Use for sign/timestamp/加密参数.
    pub params_js: String,
    /// Built-in captcha pipeline (M0 打码平台层): when `captcha_kind` is a
    /// non-empty token kind, the pipeline solves it before `captcha_js` runs
    /// (so captcha_js can override the token with its own value).
    pub captcha_kind: String,
    pub captcha_site_key: String,
    pub captcha_page_url: String,
    /// Optional captcha/打码平台 integration: JS returning tokens merged into
    /// vars as `captcha` + extra keys. Leave empty to skip.
    pub captcha_js: String,
    /// HTTP statuses treated as success. Empty = any 2xx/3xx is success.
    pub expect_status: Vec<u16>,
    /// Optional substring that the response body must contain.
    pub expect_contains: String,
    /// Automatic retries when the assertions fail (0 = no retry).
    pub retry: u32,
    pub retry_delay_ms: u64,
    pub timeout_ms: u64,
    pub created_at: String,
    pub updated_at: String,
    pub run_count: u64,
    pub last_run_at: Option<String>,
    pub last_run_result: Option<String>,
    /// Provenance: which captured packet / profile this came from.
    pub source_packet_id: Option<String>,
    pub source_profile_id: Option<String>,
}

impl Default for ReplayTemplate {
    fn default() -> Self {
        let now = chrono::Utc::now().to_rfc3339();
        Self {
            id: String::new(),
            name: String::new(),
            description: String::new(),
            method: "GET".to_string(),
            url: String::new(),
            headers: BTreeMap::new(),
            body: String::new(),
            vars: BTreeMap::new(),
            params_js: String::new(),
            captcha_kind: String::new(),
            captcha_site_key: String::new(),
            captcha_page_url: String::new(),
            captcha_js: String::new(),
            expect_status: Vec::new(),
            expect_contains: String::new(),
            retry: 0,
            retry_delay_ms: 1_000,
            timeout_ms: 30_000,
            created_at: now.clone(),
            updated_at: now,
            run_count: 0,
            last_run_at: None,
            last_run_result: None,
            source_packet_id: None,
            source_profile_id: None,
        }
    }
}

/// User-editable payload for create / update.
#[derive(Debug, Clone, Serialize, Deserialize, Default)]
#[serde(default)]
pub struct ReplayTemplateInput {
    pub id: String,
    pub name: String,
    pub description: String,
    pub method: String,
    pub url: String,
    pub headers: BTreeMap<String, String>,
    pub body: String,
    pub vars: BTreeMap<String, Value>,
    pub params_js: String,
    pub captcha_kind: String,
    pub captcha_site_key: String,
    pub captcha_page_url: String,
    pub captcha_js: String,
    pub expect_status: Vec<u16>,
    pub expect_contains: String,
    pub retry: u32,
    pub retry_delay_ms: u64,
    pub timeout_ms: u64,
}

/// Per-run override applied on top of a template.
#[derive(Debug, Clone, Serialize, Deserialize, Default)]
#[serde(default)]
pub struct ReplayOverrides {
    pub headers: BTreeMap<String, String>,
    pub body: Option<String>,
    pub timeout_ms: Option<u64>,
    /// Extra variables merged into the placeholder pool for this run/batch item.
    pub vars: BTreeMap<String, Value>,
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
pub struct ReplayStore {
    pub templates: Vec<ReplayTemplate>,
}

// ---- storage ----

pub fn path() -> Result<PathBuf> {
    Ok(store::config_root()?.join("replays.json"))
}

fn load() -> Result<ReplayStore> {
    let p = path()?;
    if !p.exists() {
        return Ok(ReplayStore::default());
    }
    let body = crate::vault::read_text(&p)
        .or_else(|_| std::fs::read_to_string(&p))
        .unwrap_or_default();
    crate::store::parse_json_or_backup(&p, &body)
}

fn save(st: &ReplayStore) -> Result<()> {
    let body = serde_json::to_string_pretty(st)?;
    crate::vault::write_text(&path()?, &body)?;
    Ok(())
}

fn new_id() -> String {
    uuid::Uuid::new_v4().simple().to_string()
}

// ---- public CRUD ----

/// All templates, newest first.
pub fn list() -> Result<Vec<ReplayTemplate>> {
    let mut st = load()?;
    st.templates.sort_by(|a, b| b.updated_at.cmp(&a.updated_at));
    Ok(st.templates)
}

pub fn get(id: &str) -> Result<ReplayTemplate> {
    load()?
        .templates
        .into_iter()
        .find(|t| t.id == id)
        .ok_or_else(|| anyhow!("no replay template `{id}`"))
}

pub fn save_entry(input: ReplayTemplateInput) -> Result<ReplayTemplate> {
    if input.name.trim().is_empty() {
        return Err(anyhow!("replay template needs a name"));
    }
    if input.url.trim().is_empty() {
        return Err(anyhow!("replay template needs a URL"));
    }
    let now = chrono::Utc::now().to_rfc3339();
    let mut st = load()?;
    if input.id.is_empty() {
        let id = new_id();
        let tpl = ReplayTemplate {
            id: id.clone(),
            name: input.name.trim().to_string(),
            description: input.description.trim().to_string(),
            method: input.method.trim().to_uppercase(),
            url: input.url.trim().to_string(),
            headers: sanitize_headers(input.headers),
            body: input.body,
            vars: input.vars,
            params_js: input.params_js,
            captcha_kind: input.captcha_kind,
            captcha_site_key: input.captcha_site_key,
            captcha_page_url: input.captcha_page_url,
            captcha_js: input.captcha_js,
            expect_status: input.expect_status,
            expect_contains: input.expect_contains,
            retry: input.retry,
            retry_delay_ms: if input.retry_delay_ms == 0 { 1_000 } else { input.retry_delay_ms },
            timeout_ms: if input.timeout_ms == 0 { 30_000 } else { input.timeout_ms },
            created_at: now.clone(),
            updated_at: now,
            ..ReplayTemplate::default()
        };
        st.templates.push(tpl.clone());
        save(&st)?;
        Ok(tpl)
    } else {
        let Some(tpl) = st.templates.iter_mut().find(|t| t.id == input.id) else {
            return Err(anyhow!("no replay template `{}`", input.id));
        };
        tpl.name = input.name.trim().to_string();
        tpl.description = input.description.trim().to_string();
        tpl.method = input.method.trim().to_uppercase();
        tpl.url = input.url.trim().to_string();
        tpl.headers = sanitize_headers(input.headers);
        tpl.body = input.body;
        tpl.vars = input.vars;
        tpl.params_js = input.params_js;
        tpl.captcha_kind = input.captcha_kind;
        tpl.captcha_site_key = input.captcha_site_key;
        tpl.captcha_page_url = input.captcha_page_url;
        tpl.captcha_js = input.captcha_js;
        tpl.expect_status = input.expect_status;
        tpl.expect_contains = input.expect_contains;
        tpl.retry = input.retry;
        if input.retry_delay_ms != 0 {
            tpl.retry_delay_ms = input.retry_delay_ms;
        }
        if input.timeout_ms != 0 {
            tpl.timeout_ms = input.timeout_ms;
        }
        tpl.updated_at = now;
        let out = tpl.clone();
        save(&st)?;
        Ok(out)
    }
}

/// Remove a template; returns whether one was removed.
pub fn delete(id: &str) -> Result<bool> {
    let mut st = load()?;
    let before = st.templates.len();
    st.templates.retain(|t| t.id != id);
    if st.templates.len() == before {
        return Ok(false);
    }
    save(&st)?;
    Ok(true)
}

/// Headers we never persist or send: the browser blocks these on page fetch
/// and/or they would desync with the environment's own cookie jar / TLS.
fn sanitize_headers(headers: BTreeMap<String, String>) -> BTreeMap<String, String> {
    const STRIP: &[&str] = &[
        "cookie",
        "set-cookie",
        "host",
        "connection",
        "content-length",
        "transfer-encoding",
        "accept-encoding",
        "upgrade",
        "keep-alive",
    ];
    headers
        .into_iter()
        .filter(|(k, _)| {
            let lk = k.to_ascii_lowercase();
            // HTTP/2 的伪头（`:authority` / `:method` / `:path` / `:scheme`）会出现在
            // 抓包记录的完整发送头里。fetch 不认这种头名，带上去整次重放直接报
            // 「invalid header name」。
            !STRIP.contains(&lk.as_str()) && !lk.starts_with(':')
        })
        .collect()
}

/// 抓包记录里被脱敏的头（值是 `********`）不带出去。原样重发等于带一个假
/// token：不如不带 —— 页面会话自己的 cookie 还在，很多接口反而能过。
/// 返回被丢掉的头名，调用方放进结果里让用户知道。
fn drop_masked_headers(
    mut headers: BTreeMap<String, String>,
) -> (BTreeMap<String, String>, Vec<String>) {
    let masked: Vec<String> = headers
        .iter()
        .filter(|(_, v)| !v.is_empty() && v.chars().all(|c| c == '*'))
        .map(|(k, _)| k.clone())
        .collect();
    for k in &masked {
        headers.remove(k);
    }
    (headers, masked)
}

// ---- create template from a captured packet ----

/// Import a captured packet as a new replay template (抓包 → 一键存模板).
/// Cookie / set-cookie headers are dropped; `auth_*` tokens are preserved so
/// the user can keep or strip them (the page session still attaches cookies).
pub fn from_packet(profile_id: &str, packet_id: &str, name: &str) -> Result<ReplayTemplate> {
    let rec = packet_capture::get(profile_id, packet_id)?;
    let method = rec
        .get("method")
        .and_then(|v| v.as_str())
        .unwrap_or("GET")
        .to_string();
    let url = rec
        .get("url")
        .and_then(|v| v.as_str())
        .unwrap_or("")
        .to_string();
    if url.is_empty() {
        return Err(anyhow!("packet has no URL to replay"));
    }
    let mut headers = BTreeMap::new();
    if let Some(obj) = rec.get("request_headers").and_then(|v| v.as_object()) {
        for (k, v) in obj {
            if let Some(s) = v.as_str() {
                headers.insert(k.clone(), s.to_string());
            }
        }
    }
    let body = rec
        .get("post_data")
        .and_then(|v| v.as_str())
        .unwrap_or("")
        .to_string();
    let default_name = if name.trim().is_empty() {
        format!("{} {}", method, url)
    } else {
        name.trim().to_string()
    };
    save_entry(ReplayTemplateInput {
        id: String::new(),
        name: default_name,
        description: format!("Imported from captured packet {packet_id} of profile {profile_id}"),
        method,
        url,
        headers: sanitize_headers(headers),
        body,
        ..ReplayTemplateInput::default()
    })
}

// ---- replay execution ----

fn header_map_to_js(headers: &BTreeMap<String, String>) -> Value {
    let mut obj = serde_json::Map::new();
    for (k, v) in headers {
        obj.insert(k.clone(), json!(v));
    }
    Value::Object(obj)
}

/// Statuses that imply the login state went stale (cookie 保鲜 hint).
/// 3xx 不算：重放是 `redirect: "follow"`，跟到底之后状态码不会是 3xx；真跟到了
/// 登录页也是 200，交给模板自己的断言去判。以前把 3xx 也标成「要重新登录」。
fn is_auth_status(status: u64) -> bool {
    matches!(status, 401 | 403 | 419 | 440)
}

/// 对象表达式写法的包装：源码整体当一个表达式。
///
/// 用户源码**单独占一行、后面跟换行**：界面给的示例是
/// `return { ts: Date.now() }  // {{ts}} 填入 URL/Header/Body`，行尾那个 `//` 会把同一行
/// 后面的收尾代码一起注释掉 —— 以前源码是内联进去的，照示例写就是语法错误，两种
/// 包装都过不了，整次重放直接失败。
const EVAL_EXPR_WRAP: &str = r#"(async () => {
  try {
    const __got = await (async () => (
__SRC__
))();
    return (__got && typeof __got === "object") ? __got : { value: __got };
  } catch (e) {
    return { __error: String((e && e.message) || e) };
  }
})()"#;

/// 函数体写法的包装：源码整体当 async 函数体，可以是多条语句 + `return`。
const EVAL_BODY_WRAP: &str = r#"(async () => {
  try {
    const __got = await (async () => {
__SRC__
})();
    return (__got && typeof __got === "object") ? __got : { value: __got };
  } catch (e) {
    return { __error: String((e && e.message) || e) };
  }
})()"#;

/// Evaluate optional user JS (params_js / captcha_js) in the page session.
/// Returns the object it produced (or {} when the field is empty).
async fn eval_variables(profile_id: &str, source: &str) -> Result<Value> {
    let source = source.trim();
    if source.is_empty() {
        return Ok(json!({}));
    }
    // 两种写法都认：一个对象表达式（`{ ts: Date.now() }`），或者函数体
    // （`const ts = Date.now(); return { ts };` —— 界面占位符给的就是这种）。
    // 以前只按表达式包一层，写成函数体的直接语法错误，整次重放失败。
    //
    // 先试表达式：对象表达式当函数体在语法上是合法的（被当成语句块 + 标签），
    // 顺序反过来会把 `{ a: 1 }` 悄悄算成空。表达式写法过不了语法再按函数体试；
    // 运行期错误两种写法一样，返回的仍是报错。
    //
    // 必须用 `evaluate_strict`：普通的 `evaluate` 把页面里的异常当成 `Ok(null)`，
    // 语法错误也走到第一个分支，变量是空的、也不报错 —— 函数体写法等于从来没生效过
    // （真机实测 2026-12-05）。
    match cdp_min::evaluate_strict(profile_id, &EVAL_EXPR_WRAP.replace("__SRC__", source)).await {
        Ok(v) => Ok(v),
        Err(e) if e.to_string().contains("SyntaxError") => {
            cdp_min::evaluate_strict(profile_id, &EVAL_BODY_WRAP.replace("__SRC__", source)).await
        }
        Err(e) => Err(e),
    }
}

fn vars_from_json(v: Value) -> BTreeMap<String, Value> {
    v.as_object()
        .map(|o| o.iter().map(|(k, x)| (k.clone(), x.clone())).collect())
        .unwrap_or_default()
}

#[derive(Clone, Copy)]
enum FetchMode {
    Template,
    Inline,
}

/// Build the page-context fetch IIFE. Templates always resolve `{{name}}`
/// placeholders; inline requests preserve literal text unless vars are supplied.
fn build_fetch_js(
    url: &str,
    method: &str,
    headers: &BTreeMap<String, String>,
    body: Option<&str>,
    vars: &BTreeMap<String, Value>,
    timeout_ms: u64,
    mode: FetchMode,
) -> Result<String> {
    if url.trim().is_empty() {
        return Err(anyhow!("template has no URL"));
    }
    let url_lit = serde_json::to_string(url)?;
    let method_lit = serde_json::to_string(method)?;
    let headers_lit = serde_json::to_string(&header_map_to_js(headers))?;
    let body_lit = body.map(|b| serde_json::to_string(b)).transpose()?;
    let vars_lit = serde_json::to_string(&Value::Object(
        vars.iter().map(|(k, v)| (k.clone(), v.clone())).collect(),
    ))?;

    let apply_js = if matches!(mode, FetchMode::Template) || !vars.is_empty() {
        r#"const missing = new Set();
  const apply = (s) => String(s).replace(/\{\{(\w+)\}\}/g, (_, k) => {
    const v = vars[k];
    if (v === undefined) { missing.add(k); return ""; }
    return (typeof v === "object") ? JSON.stringify(v) : String(v);
  });"#
    } else {
        "const missing = new Set();\n  const apply = (s) => String(s);"
    };
    let timeout_lit = timeout_ms.to_string();
    let body_arg = match body_lit {
        Some(b) => format!("body: apply({b}),"),
        None => String::new(),
    };

    Ok(format!(
        r#"(async () => {{
  const vars = {vars_lit};
  {apply_js}
  const headers = {headers_lit};
  const out = {{}};
  for (const k of Object.keys(headers)) out[k] = apply(headers[k]);
  const ctrl = new AbortController();
  const timer = setTimeout(() => ctrl.abort(), {timeout_lit});
  try {{
    const resp = await fetch(apply({url_lit}), {{
      method: {method_lit},
      headers: out,
      credentials: "include",
      redirect: "follow",
      {body_arg}
      signal: ctrl.signal,
    }});
    const raw = await resp.text();
    const h = {{}};
    resp.headers.forEach((v, k) => {{ h[k] = v; }});
    const MAX = 2 * 1024 * 1024;
    return {{
      ok: resp.ok,
      status: resp.status,
      statusText: resp.statusText,
      headers: h,
      body: raw.slice(0, MAX),
      bodyTruncated: raw.length > MAX,
      finalUrl: resp.url,
      usedVars: vars,
      // 占位符写了、变量表里却没有的：仍然按空值发出（可选参数靠这个），但把名字
      // 带回来 —— 以前是悄悄发空的，接口报「签名错误」时根本想不到是这里。
      missingVars: [...missing],
    }};
  }} catch (e) {{
    return {{ error: String((e && e.message) || e) }};
  }} finally {{
    clearTimeout(timer);
  }}
}})()"#
    ))
}

fn assert_ok(tpl: &ReplayTemplate, status: u64, body: &str) -> bool {
    // 状态和「响应包含」两个断言都要过。以前填了期望状态码就直接 return，
    // 「响应包含」那条形同虚设 —— 状态码对了就算通过。
    let status_ok = if !tpl.expect_status.is_empty() {
        tpl.expect_status.contains(&(status as u16))
    } else {
        status < 400
    };
    if !status_ok {
        return false;
    }
    if !tpl.expect_contains.is_empty() {
        return body.contains(tpl.expect_contains.as_str());
    }
    true
}

/// Replay a template inside the profile's own page session with retry +
/// assertions + variable computation. Returns a structured result.
pub async fn run(
    profile_id: &str,
    template_id: &str,
    overrides: &ReplayOverrides,
) -> Result<Value> {
    let tpl = get(template_id)?;
    run_template(profile_id, &tpl, overrides).await
}

/// Shared runner: template + overrides -> result, including retry loop and
/// persisted run outcome.
async fn run_template(
    profile_id: &str,
    tpl: &ReplayTemplate,
    overrides: &ReplayOverrides,
) -> Result<Value> {
    if crate::process::Tracker::shared().cdp(profile_id).is_none() {
        return Err(anyhow!(
            "profile `{profile_id}` is not running with CDP — start the environment first (重放需要先启动环境)"
        ));
    }

    // Merge headers / body / timeout.
    let mut headers = tpl.headers.clone();
    for (k, v) in &overrides.headers {
        headers.insert(k.clone(), v.clone());
    }
    headers = sanitize_headers(headers);
    let (headers, masked_headers) = drop_masked_headers(headers);
    let body = overrides.body.clone().unwrap_or_else(|| tpl.body.clone());
    let method = if tpl.method.trim().is_empty() { "GET".to_string() } else { tpl.method.to_uppercase() };
    let timeout_ms = overrides.timeout_ms.unwrap_or(tpl.timeout_ms).max(1_000);
    let has_body = !matches!(method.as_str(), "GET" | "HEAD") && !body.is_empty();

    // Variable pool: static vars <- extra run vars <- captcha (打码) <- params (签名).
    let mut vars: BTreeMap<String, Value> = tpl.vars.clone();
    for (k, v) in &overrides.vars {
        vars.insert(k.clone(), v.clone());
    }
    if !tpl.captcha_js.trim().is_empty() {
        let got = eval_variables(profile_id, &tpl.captcha_js).await?;
        if let Some(err) = got.get("__error") {
            return Err(anyhow!("captcha_js failed: {err}"));
        }
        for (k, v) in vars_from_json(got) {
            vars.insert(k, v);
        }
    }
    // Built-in captcha pipeline (M0 打码平台层): token kinds are solved here,
    // before captcha_js/params_js so user JS may override the value. Bad
    // kinds (text/滑块/点选) surface as an explicit error instead of silently
    // replaying an unauthenticated request.
    if !tpl.captcha_kind.trim().is_empty()
        && tpl.captcha_kind.trim() != "none"
    {
        let task = crate::captcha::task_from_template(
            &tpl.captcha_kind,
            &tpl.captcha_site_key,
            &tpl.captcha_page_url,
        )?;
        let res = crate::captcha::solve(&task).await?;
        vars.insert("captcha".to_string(), json!(res.value));
        vars.insert("captcha_value".to_string(), json!(res.value));
        vars.insert("captcha_source".to_string(), json!(res.source));
        vars.insert("captcha_record_id".to_string(), json!(res.record_id));
    }
    if !tpl.params_js.trim().is_empty() {
        let got = eval_variables(profile_id, &tpl.params_js).await?;
        if let Some(err) = got.get("__error") {
            return Err(anyhow!("params_js failed: {err}"));
        }
        for (k, v) in vars_from_json(got) {
            vars.insert(k, v);
        }
    }

    let js = build_fetch_js(
        &tpl.url,
        &method,
        &headers,
        has_body.then_some(body.as_str()),
        &vars,
        timeout_ms,
        FetchMode::Template,
    )?;

    let mut last: Value = json!({});
    let max_attempts = tpl.retry.saturating_add(1).max(1);
    let mut attempts = 0u32;
    loop {
        attempts += 1;
        let started = std::time::Instant::now();
        // 页面里的 fetch 最多跑 `timeout_ms`，这边的 CDP 调用要比它多等一会儿 ——
        // 连接级默认 30s 会把用户设成 60s / 120s 的请求提前判死。
        let call_budget = std::time::Duration::from_millis(timeout_ms) + std::time::Duration::from_secs(10);
        let out = cdp_min::evaluate_with_timeout(profile_id, &js, call_budget).await?;
        let elapsed_ms = started.elapsed().as_millis() as u64;
        let mut res = out;
        if let Some(obj) = res.as_object_mut() {
            obj.insert("profile_id".to_string(), json!(profile_id));
            obj.insert("template_id".to_string(), json!(tpl.id));
            obj.insert("attempt".to_string(), json!(attempts));
            obj.insert("time_ms".to_string(), json!(elapsed_ms));
            let status = obj.get("status").and_then(|v| v.as_u64()).unwrap_or(0);
            if is_auth_status(status) {
                obj.insert("auth_required".to_string(), json!(true));
            }
            if !masked_headers.is_empty() {
                obj.insert(
                    "dropped_headers".to_string(),
                    json!({
                        "names": masked_headers,
                        "reason": "抓包记录里这些头的值已脱敏（********），没有发出；需要的话在模板里补上真实值或 {{变量}}",
                    }),
                );
            }
            // 占位符没取到变量：仍然发出去了（按空值），但要让人看见 —— 带签名的
            // 接口报「签名错误 / 未登录」时，原因经常是这里。
            let missing: Vec<String> = obj
                .get("missingVars")
                .and_then(|v| v.as_array())
                .map(|a| a.iter().filter_map(|x| x.as_str().map(str::to_string)).collect())
                .unwrap_or_default();
            if !missing.is_empty() {
                obj.insert(
                    "missing_vars_hint".to_string(),
                    json!(format!(
                        "这些占位符没有对应的变量，已按空值发送：{}（在变量表或 params_js 里补上，或删掉占位符）",
                        missing.join(", ")
                    )),
                );
            }
            if obj.get("error").is_none() || obj.get("ok").is_some() {
                let body_str = obj.get("body").and_then(|v| v.as_str()).unwrap_or("");
                let passed = assert_ok(tpl, status, body_str);
                obj.insert("ok".to_string(), json!(passed));
                if !passed && attempts < max_attempts {
                    obj.insert("retrying".to_string(), json!(true));
                } else if !passed {
                    obj.insert("retrying".to_string(), json!(false));
                }
            }
        }
        last = res;

        let done = !last.get("retrying").map(|v| v.as_bool().unwrap_or(false)).unwrap_or(false)
            || attempts >= max_attempts;
        if done {
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(tpl.retry_delay_ms)).await;
    }

    // Persist a short run outcome on the template.
    let failed_js = last.get("error").is_some();
    let ok_flag = last
        .get("ok")
        .map(|v| v.as_bool().unwrap_or(false))
        .unwrap_or(!failed_js);
    let status = last.get("status").and_then(|v| v.as_u64()).unwrap_or(0);
    let summary = if failed_js {
        last.get("error")
            .and_then(|v| v.as_str())
            .unwrap_or("failed")
            .chars()
            .take(300)
            .collect()
    } else {
        format!("HTTP {status} · {} 次 · {} ms", attempts, last.get("time_ms").and_then(|v| v.as_u64()).unwrap_or(0))
    };
    mark_run(tpl.id.as_str(), ok_flag, summary);
    Ok(last)
}

/// Short persisted run outcome (kept on the template record).
fn mark_run(template_id: &str, ok: bool, summary: String) {
    let Ok(mut st) = load() else { return };
    let Some(tpl) = st.templates.iter_mut().find(|t| t.id == template_id) else {
        return;
    };
    tpl.run_count += 1;
    tpl.last_run_at = Some(chrono::Utc::now().to_rfc3339());
    tpl.last_run_result = Some(if ok {
        format!("✅ {summary}")
    } else {
        format!("❌ {summary}")
    });
    tpl.updated_at = chrono::Utc::now().to_rfc3339();
    let _ = save(&st);
}

/// Batch replay: run the same template once per override item (按变量循环 /
/// 多账号), returning one row per item plus an overall summary.
pub async fn run_batch(
    profile_id: &str,
    template_id: &str,
    items: Vec<ReplayOverrides>,
    stop_on_error: bool,
) -> Result<Value> {
    let tpl = get(template_id)?;
    let mut rows = Vec::new();
    let mut failed = 0usize;
    for (i, item) in items.iter().enumerate() {
        let rc = run_template(profile_id, &tpl, item).await;
        match rc {
            Ok(v) => {
                let ok = v.get("ok").and_then(|x| x.as_bool()).unwrap_or(false);
                if !ok {
                    failed += 1;
                }
                let mut row = v;
                if let Some(obj) = row.as_object_mut() {
                    obj.insert("index".to_string(), json!(i));
                }
                rows.push(row);
                if stop_on_error && !ok {
                    break;
                }
            }
            Err(e) => {
                failed += 1;
                rows.push(json!({
                    "index": i,
                    "ok": false,
                    "error": e.to_string(),
                }));
                if stop_on_error {
                    break;
                }
            }
        }
    }
    Ok(json!({
        "template_id": template_id,
        "profile_id": profile_id,
        "count": rows.len(),
        "failed": failed,
        "rows": rows,
    }))
}

/// Replay an ad-hoc request through the page session without a template
/// (agent / MCP quick path). Same 三件套 protection as template replay.
pub async fn replay_inline(
    profile_id: &str,
    method: &str,
    url: &str,
    headers: BTreeMap<String, String>,
    body: Option<String>,
    vars: BTreeMap<String, Value>,
    timeout_ms: u64,
) -> Result<Value> {
    if crate::process::Tracker::shared().cdp(profile_id).is_none() {
        return Err(anyhow!(
            "profile `{profile_id}` is not running with CDP — start the environment first"
        ));
    }
    let method = method.to_uppercase();
    let (headers, masked_headers) = drop_masked_headers(sanitize_headers(headers));
    let body_owned = body.unwrap_or_default();
    let has_body = !matches!(method.as_str(), "GET" | "HEAD") && !body_owned.is_empty();
    let timeout_ms = timeout_ms.max(1_000);
    let js = build_fetch_js(
        url,
        &method,
        &headers,
        has_body.then_some(body_owned.as_str()),
        &vars,
        timeout_ms,
        FetchMode::Inline,
    )?;
    let started = std::time::Instant::now();
    let call_budget = std::time::Duration::from_millis(timeout_ms) + std::time::Duration::from_secs(10);
    let out = cdp_min::evaluate_with_timeout(profile_id, &js, call_budget).await?;
    let elapsed_ms = started.elapsed().as_millis() as u64;
    let mut result = out;
    if let Some(obj) = result.as_object_mut() {
        obj.insert("profile_id".to_string(), json!(profile_id));
        obj.insert("time_ms".to_string(), json!(elapsed_ms));
        let status = obj.get("status").and_then(|v| v.as_u64()).unwrap_or(0);
        if is_auth_status(status) {
            obj.insert("auth_required".to_string(), json!(true));
        }
        if !masked_headers.is_empty() {
            obj.insert(
                "dropped_headers".to_string(),
                json!({ "names": masked_headers, "reason": "值已脱敏（********），没有发出" }),
            );
        }
    }
    Ok(result)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn placeholder_script(mode: FetchMode, vars: &BTreeMap<String, Value>) -> String {
        let headers = BTreeMap::from([("X-Literal".to_string(), "{{name}} {{missing}}".to_string())]);
        build_fetch_js(
            "https://example.invalid/{{name}}?literal={{missing}}",
            "POST",
            &headers,
            Some(" \n{\"value\":\"{{name}}\",\"literal\":\"{{missing}}\"}\t "),
            vars,
            30_000,
            mode,
        )
        .unwrap()
    }

    fn assert_placeholder_resolution(js: &str) {
        assert!(js.contains(r#"const apply = (s) => String(s).replace(/\{\{(\w+)\}\}/g"#));
        // 缺失的变量仍然按空值发出（可选参数靠这个），但名字记进 `missing`
        // 随结果带回；对象值照旧序列化成 JSON。
        assert!(js.contains(r#"if (v === undefined) { missing.add(k); return ""; }"#));
        assert!(js.contains("const missing = new Set();"));
        assert!(js.contains("missingVars: [...missing],"));
        assert!(js.contains(r#"(typeof v === "object") ? JSON.stringify(v) : String(v)"#));
    }

    #[test]
    fn inline_without_vars_preserves_literal_placeholders_in_all_fields() {
        let js = placeholder_script(FetchMode::Inline, &BTreeMap::new());
        assert!(js.contains("const apply = (s) => String(s);"));
        assert!(!js.contains(".replace("));
        assert!(js.contains(r#"fetch(apply("https://example.invalid/{{name}}?literal={{missing}}")"#));
        assert!(js.contains(r#"const headers = {"X-Literal":"{{name}} {{missing}}"};"#));
        assert!(js.contains("out[k] = apply(headers[k]);"));
        assert!(js.contains(r#"body: apply(" \n{\"value\":\"{{name}}\",\"literal\":\"{{missing}}\"}\t "),"#));
    }

    #[test]
    fn template_without_vars_still_resolves_placeholders() {
        let js = placeholder_script(FetchMode::Template, &BTreeMap::new());
        assert_placeholder_resolution(&js);
        assert!(js.contains("const vars = {};"));
    }

    #[test]
    fn inline_with_vars_keeps_template_resolution_semantics() {
        let vars = BTreeMap::from([
            ("name".to_string(), json!("replacement")),
            ("object".to_string(), json!({"value": 1})),
        ]);
        let inline = placeholder_script(FetchMode::Inline, &vars);
        assert_placeholder_resolution(&inline);
        assert!(inline.contains(r#"const vars = {"name":"replacement","object":{"value":1}};"#));
        assert_eq!(inline, placeholder_script(FetchMode::Template, &vars));
    }
}

// ---- export to developer code (投喂开发者) ----

/// Render a template as curl or Python requests code. Dynamic placeholders
/// stay as `{{var}}` so developers see exactly what to fill.
pub fn export_code(template_id: &str, lang: &str) -> Result<String> {
    let tpl = get(template_id)?;
    let body = if tpl.body.is_empty() { None } else { Some(tpl.body.as_str()) };
    let has_body = !matches!(tpl.method.as_str(), "GET" | "HEAD") && body.is_some();
    match lang {
        "python" => Ok(render_python(&tpl, body, has_body)),
        _ => Ok(render_curl(&tpl, body, has_body)),
    }
}

/// POSIX shell 的单引号字面量：`'` → `'\''`。
fn sh_quote(s: &str) -> String {
    format!("'{}'", s.replace('\'', r"'\''"))
}

/// Python 字面量：JSON 字符串转义出来的就是合法的 Python 字符串（换行 / 引号 /
/// 反斜杠都处理了）。以前只转义双引号，体里带换行或反斜杠就是语法错误。
fn py_str(s: &str) -> String {
    serde_json::to_string(s).unwrap_or_else(|_| "\"\"".to_string())
}

fn render_curl(tpl: &ReplayTemplate, body: Option<&str>, has_body: bool) -> String {
    // 一条命令拆多行写，行尾必须用 `\` 续行 —— 以前各写各的、没有续行符，整段粘进
    // 终端后第一行就单独发出去了（不带请求头 / 请求体），第二行起全是
    // `-H: command not found`。
    let mut parts: Vec<String> = vec![format!("curl -X {} {}", tpl.method, sh_quote(&tpl.url))];
    let mut has_content_type = false;
    for (k, v) in &tpl.headers {
        has_content_type |= k.eq_ignore_ascii_case("content-type");
        parts.push(format!("-H {}", sh_quote(&format!("{k}: {v}"))));
    }
    parts.push("--compressed".to_string());
    let mut guessed_content_type = false;
    if has_body {
        if let Some(b) = body {
            // 以前无条件补一行 `Content-Type: application/json`：模板自己带了
            // content-type 就成了重复头，表单体还会被服务端按 JSON 拒掉。
            if !has_content_type {
                let ct = if b.trim_start().starts_with('{') || b.trim_start().starts_with('[') {
                    "application/json"
                } else {
                    "application/octet-stream"
                };
                parts.push(format!("-H {}", sh_quote(&format!("Content-Type: {ct}"))));
                guessed_content_type = true;
            }
            parts.push(format!("--data-raw {}", sh_quote(b)));
        }
    }
    let mut out = parts.join(" \\\n  ");
    out.push('\n');
    if guessed_content_type {
        out.push_str("# Content-Type 是按请求体猜的（模板没写），按需调整。\n");
    }
    out.push_str(&format!(
        "# bash / zsh 可以整段粘贴执行（行尾的 \\ 是续行符）；PowerShell 不认这种续行，先拼成一行再跑。\n# 提示: 在指纹浏览器环境内重放会自动带该环境的指纹/代理/登录态 cookie。\n# 动态占位符: 按模板 params_js 计算后替换 {{var}}。\n"
    ));
    out
}

fn render_python(tpl: &ReplayTemplate, body: Option<&str>, has_body: bool) -> String {
    let mut out = String::new();
    out.push_str("import requests\n\n");
    out.push_str(&format!("url = {}\n", py_str(&tpl.url)));
    if !tpl.headers.is_empty() {
        out.push_str("headers = {\n");
        for (k, v) in &tpl.headers {
            out.push_str(&format!("    {}: {},\n", py_str(k), py_str(v)));
        }
        out.push_str("}\n");
    } else {
        out.push_str("headers = {}\n");
    }
    if let Some(b) = body {
        if has_body {
            out.push_str(&format!("payload = {}\n\n", py_str(b)));
        }
    }
    out.push_str(&format!(
        "resp = requests.{}(url, headers=headers",
        tpl.method.to_lowercase()
    ));
    if has_body {
        out.push_str(", data=payload");
    }
    // 跟模板上的超时保持一致（秒）。
    let timeout_secs = (tpl.timeout_ms.max(1_000) as f64 / 1000.0).max(1.0);
    out.push_str(&format!(", timeout={timeout_secs}"));
    out.push_str(")\n");
    out.push_str("print(resp.status_code, resp.text[:2000])\n");
    out.push_str(
        "# 注意: 裸 requests 不带浏览器 TLS/指纹，风控可识别。\n# 安全姿势: 在指纹浏览器页面会话内重放（本工具页面内重放）。\n# 动态占位符: 先运行 params_js 得到变量再替换 {{var}}。\n",
    );
    out
}
