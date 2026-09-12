//! Minimal browser-level CDP client, just enough for the OpenAI gateway's
//! page tools: attach to the (single) page target and call Runtime/Page on it.
//! One short-lived connection per command — the gateway's QPS is tiny, and
//! stateless calls survive engine restarts without bookkeeping.

use anyhow::{anyhow, Context, Result};
use futures_util::{SinkExt, StreamExt};
use serde_json::{json, Value};
use tokio_tungstenite::tungstenite::Message;

use crate::process::Tracker;

/// How long a single command may take (page loads included).
const CALL_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(30);

struct Attached {
    ws: tokio_tungstenite::WebSocketStream<
        tokio_tungstenite::MaybeTlsStream<tokio::net::TcpStream>,
    >,
    session: String,
    next_id: u64,
}

/// Connect to the profile's browser endpoint and attach (flattened) to the
/// first page target.
async fn attach(profile_id: &str) -> Result<Attached> {
    let cdp = Tracker::shared()
        .cdp(profile_id)
        .ok_or_else(|| anyhow!("profile {profile_id} is not running with CDP — start it first"))?;
    let (ws, _) = tokio_tungstenite::connect_async(&cdp.web_socket_debugger_url)
        .await
        .context("connect to browser CDP")?;
    let mut st = Attached { ws, session: String::new(), next_id: 1 };

    // List targets and attach to the first normal page.
    let targets = raw_call(&mut st, None, "Target.getTargets", json!({})).await?;
    let target_id = targets
        .pointer("/result/targetInfos")
        .and_then(|v| v.as_array())
        .and_then(|list| {
            list.iter()
                .find(|t| t.get("type").and_then(|x| x.as_str()) == Some("page"))
                .and_then(|t| t.get("targetId").and_then(|x| x.as_str()))
                .map(|s| s.to_string())
        })
        .ok_or_else(|| anyhow!("no page target found"))?;

    let attached = raw_call(
        &mut st,
        None,
        "Target.attachToTarget",
        json!({ "targetId": target_id, "flatten": true }),
    )
    .await?;
    st.session = attached
        .pointer("/result/sessionId")
        .and_then(|s| s.as_str())
        .unwrap_or_default()
        .to_string();
    if st.session.is_empty() {
        return Err(anyhow!("attach returned no sessionId"));
    }
    Ok(st)
}

/// One CDP command on the socket; `session` selects browser- vs page-level.
async fn raw_call(
    st: &mut Attached,
    session: Option<&str>,
    method: &str,
    params: Value,
) -> Result<Value> {
    st.next_id += 1;
    let id = st.next_id;
    let mut msg = json!({ "id": id, "method": method, "params": params });
    if let Some(s) = session {
        msg["sessionId"] = json!(s);
    }
    st.ws.send(Message::Text(msg.to_string())).await?;

    // Drain until the response with our id arrives; skip events.
    let deadline = tokio::time::Instant::now() + CALL_TIMEOUT;
    loop {
        let msg = tokio::time::timeout_at(deadline, st.ws.next())
            .await
            .map_err(|_| anyhow!("CDP {method} timed out"))?;
        let msg = msg.ok_or_else(|| anyhow!("CDP socket closed"))??;
        let Message::Text(text) = msg else { continue };
        let Ok(v) = serde_json::from_str::<Value>(&text) else { continue };
        if v.get("id").and_then(|i| i.as_u64()) == Some(id) {
            if let Some(err) = v.get("error") {
                return Err(anyhow!("CDP {method}: {err}"));
            }
            return Ok(v);
        }
    }
}

/// Run `method`/`params` on the attached page target.
async fn page_call(
    st: &mut Attached,
    method: &str,
    params: Value,
) -> Result<Value> {
    let session = st.session.clone();
    raw_call(st, Some(&session), method, params).await
}

/// Evaluate a JS expression on the page and return its value.
pub async fn evaluate(profile_id: &str, expression: &str) -> Result<Value> {
    let mut st = attach(profile_id).await?;
    let res = page_call(
        &mut st,
        "Runtime.evaluate",
        json!({
            "expression": expression,
            "returnByValue": true,
            "awaitPromise": true,
        }),
    )
    .await?;
    if let Some(detail) = res.pointer("/result/result/exceptionDetails") {
        return Err(anyhow!("page exception: {detail}"));
    }
    Ok(res
        .pointer("/result/result/value")
        .cloned()
        .unwrap_or(Value::Null))
}

/// Navigate and wait for the load event (or timeout — then report readyState).
pub async fn navigate(profile_id: &str, url: &str, wait_load: bool) -> Result<Value> {
    let mut st = attach(profile_id).await?;
    let session = st.session.clone();
    let res = page_call(&mut st, "Page.navigate", json!({ "url": url })).await?;
    if let Some(err) = res.get("error") {
        return Err(anyhow!("navigate: {err}"));
    }
    if !wait_load {
        return Ok(json!({ "started": true, "url": url }));
    }
    // Wait for loadEventFired on this session (up to 20s), then read the state.
    let deadline = tokio::time::Instant::now() + std::time::Duration::from_secs(20);
    loop {
        let msg = tokio::time::timeout_at(deadline, st.ws.next())
            .await
            .map_err(|_| anyhow!("load timeout"))?;
        let msg = msg.ok_or_else(|| anyhow!("CDP socket closed"))??;
        let Message::Text(text) = msg else { continue };
        let Ok(v) = serde_json::from_str::<Value>(&text) else { continue };
        if v.get("sessionId").and_then(|s| s.as_str()) == Some(session.as_str())
            && v.get("method").and_then(|m| m.as_str()) == Some("Page.loadEventFired")
        {
            break;
        }
    }
    let state = page_call(&mut st, "Runtime.evaluate", json!({
        "expression": "document.readyState",
        "returnByValue": true,
    }))
    .await?;
    let ready = state.pointer("/result/result/value").cloned().unwrap_or(json!("unknown"));
    Ok(json!({ "loaded": true, "url": url, "readyState": ready }))
}

/// Page content: "text" → innerText, "html" → outerHTML.
pub async fn content(profile_id: &str, mode: &str) -> Result<Value> {
    let expr = if mode == "html" {
        "document.documentElement.outerHTML"
    } else {
        "document.body ? document.body.innerText : ''"
    };
    let text = evaluate(profile_id, expr).await?;
    let raw = text.as_str().unwrap_or("");
    // Cap the payload — LLM context is not a dumping ground.
    let capped: String = raw.chars().take(20_000).collect();
    Ok(json!({ "mode": mode, "length": raw.chars().count(), "content": capped }))
}

/// Click the first element matching a CSS selector (via the page's own events).
pub async fn click(profile_id: &str, selector: &str) -> Result<Value> {
    let expr = format!(
        "(() => {{ const el = document.querySelector({sel}); \
         if (!el) return {{ ok: false, error: 'not found' }}; \
         el.scrollIntoView({{ block: 'center' }}); el.click(); \
         return {{ ok: true, tag: el.tagName, text: (el.innerText||'').slice(0,80) }}; }})()",
        sel = json!(selector)
    );
    let v = evaluate(profile_id, &expr).await?;
    if v.get("ok").and_then(|b| b.as_bool()) == Some(false) {
        return Err(anyhow!("selector not found: {selector}"));
    }
    Ok(v)
}

/// Fill a field matching a CSS selector (value events included for React).
pub async fn fill(profile_id: &str, selector: &str, value: &str) -> Result<Value> {
    let expr = format!(
        "(() => {{ const el = document.querySelector({sel}); \
         if (!el) return {{ ok: false, error: 'not found' }}; \
         const proto = el instanceof HTMLTextAreaElement ? HTMLTextAreaElement.prototype \
                      : HTMLInputElement.prototype; \
         const setter = Object.getOwnPropertyDescriptor(proto, 'value').set; \
         el.focus(); setter.call(el, {val}); \
         el.dispatchEvent(new Event('input', {{ bubbles: true }})); \
         el.dispatchEvent(new Event('change', {{ bubbles: true }})); \
         return {{ ok: true, tag: el.tagName }}; }})()",
        sel = json!(selector),
        val = json!(value)
    );
    let v = evaluate(profile_id, &expr).await?;
    if v.get("ok").and_then(|b| b.as_bool()) == Some(false) {
        return Err(anyhow!("selector not found: {selector}"));
    }
    Ok(v)
}

// ---- Network domain (browser-level cookies + per-page commands) ----

/// Run a command directly on the browser endpoint (no page-target session).
/// Used for browser-level Network.* methods (getCookies / setCookies / ...),
/// which are only meaningful with an empty sessionId.
async fn browser_call(profile_id: &str, method: &str, params: Value) -> Result<Value> {
    let cdp = Tracker::shared()
        .cdp(profile_id)
        .ok_or_else(|| anyhow!("profile {profile_id} is not running with CDP — start it first"))?;
    let (ws, _) = tokio_tungstenite::connect_async(&cdp.web_socket_debugger_url)
        .await
        .context("connect to browser CDP")?;
    let mut st = Attached { ws, session: String::new(), next_id: 0 };
    raw_call(&mut st, None, method, params).await
}

/// Run a command on the first page target (attaches per call).
/// Exposed for the cookies robot (Network.setBlockedURLs, Input.dispatch*).
pub async fn page_command(profile_id: &str, method: &str, params: Value) -> Result<Value> {
    let mut st = attach(profile_id).await?;
    page_call(&mut st, method, params).await
}

/// Normalise a stored sameSite value to what CDP's CookieParam accepts.
/// Chromium's enum is Strict/Lax/None; "unspecified"/empty maps to None.
fn cdp_same_site(v: Option<&str>) -> Option<String> {
    match v.map(|s| s.to_ascii_lowercase()).as_deref() {
        Some("strict") => Some("Strict".into()),
        Some("lax") => Some("Lax".into()),
        Some("none") | Some("unspecified") | None => Some("None".into()),
        Some(_) => None,
    }
}

/// CDP Network.Cookie → our tool-friendly Cookie shape.
fn cdp_cookie_to_local(c: &Value) -> crate::cookies::Cookie {
    let session = c.get("session").and_then(|v| v.as_bool()).unwrap_or(false);
    let expires = c
        .get("expires")
        .and_then(|v| v.as_f64())
        .filter(|e| *e > 0.0);
    crate::cookies::Cookie {
        domain: c.get("domain").and_then(|v| v.as_str()).unwrap_or("").to_string(),
        name: c.get("name").and_then(|v| v.as_str()).unwrap_or("").to_string(),
        value: c.get("value").and_then(|v| v.as_str()).unwrap_or("").to_string(),
        path: c.get("path").and_then(|v| v.as_str()).unwrap_or("/").to_string(),
        expires: if session { None } else { expires },
        secure: c.get("secure").and_then(|v| v.as_bool()).unwrap_or(false),
        http_only: c.get("httpOnly").and_then(|v| v.as_bool()).unwrap_or(false),
        same_site: c.get("sameSite").and_then(|v| v.as_str()).map(|s| s.to_string()),
    }
}

/// Every cookie currently stored in the running browser.
pub async fn network_get_cookies(profile_id: &str) -> Result<Vec<crate::cookies::Cookie>> {
    let res = browser_call(profile_id, "Network.getCookies", json!({})).await?;
    let list = res.pointer("/result/cookies").and_then(|v| v.as_array());
    let mut out = Vec::new();
    if let Some(list) = list {
        for c in list {
            out.push(cdp_cookie_to_local(c));
        }
    }
    Ok(out)
}

/// Insert/update cookies in the running browser — immediate, no restart.
/// Returns how many of the calls reported success.
pub async fn network_set_cookies(
    profile_id: &str,
    cookies: &[crate::cookies::Cookie],
) -> Result<usize> {
    if cookies.is_empty() {
        return Ok(0);
    }
    let params: Vec<Value> = cookies
        .iter()
        .map(|c| {
            let mut o = serde_json::Map::new();
            o.insert("name".into(), json!(c.name));
            o.insert("value".into(), json!(c.value));
            o.insert("domain".into(), json!(c.domain));
            o.insert("path".into(), json!(c.path));
            o.insert("expires".into(), json!(c.expires.unwrap_or(-1.0)));
            o.insert("secure".into(), json!(c.secure));
            o.insert("httpOnly".into(), json!(c.http_only));
            if let Some(ss) = cdp_same_site(c.same_site.as_deref()) {
                o.insert("sameSite".into(), json!(ss));
            }
            Value::Object(o)
        })
        .collect();
    let res = browser_call(profile_id, "Network.setCookies", json!({ "cookies": params })).await?;
    let results = res
        .pointer("/result/cookies")
        .and_then(|v| v.as_array())
        .cloned()
        .unwrap_or_default();
    Ok(results
        .iter()
        .filter(|r| {
            r.get("success").and_then(|v| v.as_bool()).unwrap_or(false)
        })
        .count())
}

/// Remove cookies from the running browser (name + domain + path match).
pub async fn network_delete_cookies(
    profile_id: &str,
    cookies: &[crate::cookies::Cookie],
) -> Result<usize> {
    for c in cookies {
        browser_call(
            profile_id,
            "Network.deleteCookies",
            json!({ "name": c.name, "domain": c.domain, "path": c.path }),
        )
        .await?;
    }
    Ok(cookies.len())
}

/// Wipe every cookie in the running browser.
pub async fn network_clear_cookies(profile_id: &str) -> Result<()> {
    browser_call(profile_id, "Network.clearBrowserCookies", json!({})).await?;
    Ok(())
}
