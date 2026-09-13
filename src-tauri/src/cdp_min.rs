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

/// Open a URL in a new tab (browser-level `Target.createTarget`) and return
/// the new target id. Used by the AI agent's sync-windows matrix tool.
/// Engine-level init scripts registered for this profile are replayed onto
/// the fresh target (best-effort) so agent-opened tabs carry the same hooks.
pub async fn open_tab(profile_id: &str, url: &str) -> Result<Value> {
    let res = browser_call(
        profile_id,
        "Target.createTarget",
        json!({ "url": url, "newWindow": false }),
    )
    .await?;
    let target_id = res.pointer("/result/targetId").cloned().unwrap_or(Value::Null);
    let scripts: Vec<String> = INIT_SCRIPTS
        .lock()
        .map_err(|_| anyhow!("init-script registry poisoned"))?
        .get(profile_id)
        .cloned()
        .unwrap_or_default();
    if !scripts.is_empty() {
        if let Some(tid) = target_id.as_str() {
            for attempt in 0..3 {
                let mut st = match attach_target(profile_id, tid).await {
                    Ok(st) => st,
                    Err(e) => {
                        if attempt < 2 {
                            tokio::time::sleep(std::time::Duration::from_millis(150)).await;
                            continue;
                        }
                        eprintln!("[cdp_min] open_tab attach {tid} failed: {e}");
                        return Ok(target_id);
                    }
                };
                let mut ok = true;
                if let Err(e) = page_call(&mut st, "Page.enable", json!({})).await {
                    eprintln!("[cdp_min] open_tab Page.enable failed: {e}");
                    ok = false;
                }
                for source in &scripts {
                    if let Err(e) = page_call(
                        &mut st,
                        "Page.addScriptToEvaluateOnNewDocument",
                        json!({ "source": source }),
                    )
                    .await
                    {
                        eprintln!("[cdp_min] open_tab init-script replay failed: {e}");
                        ok = false;
                    }
                }
                if ok {
                    break;
                }
                if attempt < 2 {
                    tokio::time::sleep(std::time::Duration::from_millis(150)).await;
                }
            }
        }
    }
    Ok(target_id)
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

// ---- page automation primitives (agent) ----

/// List every page tab of a running profile (target id, url, title).
pub async fn list_tabs(profile_id: &str) -> Result<Value> {
    let res = browser_call(profile_id, "Target.getTargets", json!({})).await?;
    let infos = res.pointer("/result/targetInfos").cloned().unwrap_or(json!([]));
    let tabs: Vec<Value> = infos
        .as_array()
        .map(|arr| {
            arr.iter()
                .filter(|t| t.get("type").and_then(|x| x.as_str()) == Some("page"))
                .map(|t| {
                    json!({
                        "target_id": t.get("targetId").and_then(|v| v.as_str()).unwrap_or(""),
                        "url": t.get("url").and_then(|v| v.as_str()).unwrap_or(""),
                        "title": t.get("title").and_then(|v| v.as_str()).unwrap_or(""),
                    })
                })
                .collect()
        })
        .unwrap_or_default();
    Ok(json!({ "tabs": tabs, "count": tabs.len() }))
}

/// Attach to a specific page target instead of the first one.
async fn attach_target(profile_id: &str, target_id: &str) -> Result<Attached> {
    let cdp = Tracker::shared()
        .cdp(profile_id)
        .ok_or_else(|| anyhow!("profile {profile_id} is not running with CDP — start it first"))?;
    let (ws, _) = tokio_tungstenite::connect_async(&cdp.web_socket_debugger_url)
        .await
        .context("connect to browser CDP")?;
    let mut st = Attached { ws, session: String::new(), next_id: 1 };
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

/// Activate (focus) a tab by target id — the target that page tools attach to.
pub async fn switch_tab(profile_id: &str, target_id: &str) -> Result<Value> {
    let res = browser_call(
        profile_id,
        "Target.activateTarget",
        json!({ "targetId": target_id }),
    )
    .await?;
    if let Some(err) = res.get("error") {
        return Err(anyhow!("switch_tab: {err}"));
    }
    // Re-attach so subsequent page tools talk to this tab.
    let _ = attach_target(profile_id, target_id).await?;
    Ok(json!({ "switched": true, "target_id": target_id }))
}

/// Close a tab by target id; returns the remaining tab count.
pub async fn close_tab(profile_id: &str, target_id: &str) -> Result<Value> {
    let res = browser_call(
        profile_id,
        "Target.closeTarget",
        json!({ "targetId": target_id }),
    )
    .await?;
    if res.pointer("/result/success").and_then(|v| v.as_bool()) == Some(false) {
        return Err(anyhow!("close_tab failed for target {target_id}"));
    }
    list_tabs(profile_id).await
}

/// Poll until a selector matches (or disappears), with a per-attempt check.
/// `state` ∈ visible | hidden | present | absent.
pub async fn wait_for_element(
    profile_id: &str,
    selector: &str,
    state: &str,
    timeout_ms: u64,
) -> Result<Value> {
    if timeout_ms == 0 {
        return Err(anyhow!("timeout_ms must be > 0"));
    }
    let expr = format!(
        r#"(() => {{
            const el = document.querySelector({sel});
            const visible = !!el && !!(el.offsetWidth || el.offsetHeight || el.getClientRects().length);
            return {{ present: !!el, visible }};
        }})()"#,
        sel = json!(selector)
    );
    let deadline = std::time::Instant::now() + std::time::Duration::from_millis(timeout_ms);
    let mut last: Value = json!(null);
    loop {
        last = evaluate(profile_id, &expr).await?;
        let present = last.get("present").and_then(|v| v.as_bool()).unwrap_or(false);
        let visible = last.get("visible").and_then(|v| v.as_bool()).unwrap_or(false);
        let ok = match state {
            "visible" => present && visible,
            "hidden" => present && !visible,
            "present" => present,
            "absent" => !present,
            _ => return Err(anyhow!("state must be visible|hidden|present|absent")),
        };
        if ok {
            return Ok(json!({ "ok": true, "state": state, "selector": selector, "detail": last }));
        }
        if std::time::Instant::now() >= deadline {
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(300)).await;
    }
    Ok(json!({ "ok": false, "state": state, "selector": selector, "detail": last }))
}

/// Scroll the page. `amount` in px (negative = up); `to` ∈ top|bottom overrides.
pub async fn scroll(profile_id: &str, amount: i64, to: &str) -> Result<Value> {
    let expr = match to {
        "top" => "window.scrollTo({ top: 0, behavior: 'auto' }); true".to_string(),
        "bottom" => "window.scrollTo({ top: document.body.scrollHeight, behavior: 'auto' }); true".to_string(),
        _ => format!("window.scrollBy({{ top: {amount}, behavior: 'auto' }}); true"),
    };
    let v = evaluate(profile_id, &expr).await?;
    Ok(json!({
        "scrolled": v.as_bool().unwrap_or(false),
        "amount": amount,
        "to": if to.is_empty() { "delta" } else { to },
    }))
}

/// Extract a table (or first matching table) into rows. format=json returns an
/// array of objects keyed by header; csv returns a CSV string with a header row.
pub async fn extract_table(profile_id: &str, selector: &str, format: &str) -> Result<Value> {
    let expr = format!(
        r#"(() => {{
            const table = document.querySelector({sel}) || document.querySelector('table');
            if (!table) return {{ ok: false, error: 'no table found' }};
            const rows = Array.from(table.querySelectorAll('tr'));
            const headers = Array.from(rows[0]?.querySelectorAll('th,td') || [])
                .map(c => (c.innerText||'').trim());
            const data = rows.slice(1).map(r =>
                Array.from(r.querySelectorAll('td,th')).map(c => (c.innerText||'').trim())
            ).filter(r => r.length);
            return {{ ok: true, headers, rows: data }};
        }})()"#,
        sel = json!(selector)
    );
    let v = evaluate(profile_id, &expr).await?;
    if v.get("ok").and_then(|b| b.as_bool()) == Some(false) {
        let msg = v
            .get("error")
            .and_then(|e| e.as_str())
            .unwrap_or("table extraction failed")
            .to_string();
        return Err(anyhow!(msg));
    }
    let headers: Vec<String> = v
        .get("headers")
        .and_then(|h| h.as_array())
        .map(|a| a.iter().filter_map(|x| x.as_str().map(String::from)).collect())
        .unwrap_or_default();
    let rows = v.get("rows").and_then(|r| r.as_array()).cloned().unwrap_or_default();
    let out = if format == "csv" {
        let mut csv = String::new();
        csv.push_str(&headers.join(","));
        csv.push('\n');
        for r in &rows {
            let cells: Vec<String> = r
                .as_array()
                .map(|a| {
                    a.iter()
                        .map(|c| {
                            let s = c.as_str().unwrap_or("").to_string();
                            if s.contains(',') || s.contains('"') || s.contains('\n') {
                                format!("\"{}\"", s.replace('"', "\"\""))
                            } else {
                                s
                            }
                        })
                        .collect()
                })
                .unwrap_or_default();
            csv.push_str(&cells.join(","));
            csv.push('\n');
        }
        json!({ "format": "csv", "rows": rows.len(), "csv": csv })
    } else {
        let objects: Vec<Value> = rows
            .iter()
            .filter_map(|r| r.as_array())
            .map(|r| {
                let mut obj = serde_json::Map::new();
                for (i, h) in headers.iter().enumerate() {
                    let cell = r.get(i).cloned().unwrap_or(json!(""));
                    let key = if h.is_empty() { format!("col_{}", i + 1) } else { h.clone() };
                    obj.insert(key, cell);
                }
                json!(obj)
            })
            .collect();
        json!({ "format": "json", "rows": objects.len(), "data": objects })
    };
    Ok(out)
}

/// Handle a currently-open JavaScript dialog (alert/confirm/prompt/beforeunload).
/// Enables Page events, waits briefly for a dialog, then accepts/dismisses it.
pub async fn handle_dialog(profile_id: &str, accept: bool, prompt_text: &str) -> Result<Value> {
    let mut st = attach(profile_id).await?;
    let _ = page_call(&mut st, "Page.enable", json!({})).await;
    // Wait up to 2s for Page.javascriptDialogOpening.
    let deadline = tokio::time::Instant::now() + std::time::Duration::from_secs(2);
    let mut dialog = Value::Null;
    loop {
        let msg = tokio::time::timeout_at(deadline, st.ws.next())
            .await
            .map_err(|_| anyhow!("no dialog appeared within 2s"))?;
        let msg = msg.ok_or_else(|| anyhow!("CDP socket closed"))??;
        let Message::Text(text) = msg else { continue };
        let Ok(v) = serde_json::from_str::<Value>(&text) else { continue };
        if v.get("method").and_then(|m| m.as_str()) == Some("Page.javascriptDialogOpening") {
            dialog = v.get("params").cloned().unwrap_or(Value::Null);
            break;
        }
    }
    let message = dialog
        .get("message")
        .and_then(|m| m.as_str())
        .unwrap_or("")
        .to_string();
    let kind = dialog.get("type").and_then(|t| t.as_str()).unwrap_or("").to_string();
    let mut params = json!({ "accept": accept });
    if accept && !prompt_text.is_empty() {
        params["promptText"] = json!(prompt_text);
    }
    page_call(&mut st, "Page.handleJavaScriptDialog", params).await?;
    Ok(json!({ "handled": true, "type": kind, "message": message, "accept": accept }))
}

// ---- engine-level init-script injection (agent) ----
//
// Lets the agent install a script that runs on the *current* document
// immediately (Runtime.evaluate) and on every *future* document via
// `Page.addScriptToEvaluateOnNewDocument`, so hooks survive navigations within
// the browser target. Registered scripts live in backend memory and are
// replayed on the next launch of the same profile (see launch.rs), which makes
// them survive profile stop/start as long as this backend process is alive.
//
// Removal stops future/next-launch injection; code already executed on an open
// document cannot be un-run.

static INIT_SCRIPTS: std::sync::LazyLock<
    std::sync::Mutex<std::collections::HashMap<String, Vec<String>>>,
> = std::sync::LazyLock::new(|| std::sync::Mutex::new(std::collections::HashMap::new()));

/// Install a future-document hook on the profile's page target. The Page
/// domain MUST be enabled on the attached session first: when talking through a
/// flattened `Target.attachToTarget` session (which is how `attach()` works),
/// Chromium records `Page.addScriptToEvaluateOnNewDocument` but does not run
/// it on later documents until `Page.enable` has been issued on that session.
async fn register_on_new_document(profile_id: &str, source: &str) -> Result<()> {
    let mut st = attach(profile_id).await?;
    page_call(&mut st, "Page.enable", json!({})).await?;
    page_call(
        &mut st,
        "Page.addScriptToEvaluateOnNewDocument",
        json!({ "source": source }),
    )
    .await?;
    Ok(())
}

fn init_script_preview(source: &str) -> String {
    let s: String = source.chars().take(200).collect();
    let ellipsis = if source.chars().count() > 200 { "…" } else { "" };
    format!("{s}{ellipsis}")
}

/// Register + inject `source` at engine level:
/// 1. evaluate it on the current document (validates it runs without a page
///    exception — on failure the script is NOT registered);
/// 2. install it for every future document via addScriptToEvaluateOnNewDocument.
/// Idempotent: registering the exact same source twice is a no-op.
pub async fn inject_init_script(profile_id: &str, source: &str) -> Result<Value> {
    let source = source.trim();
    if source.is_empty() {
        return Err(anyhow!("inject_init_script: source must not be empty"));
    }
    // Quick idempotency check — lock is dropped before any await.
    {
        let g = INIT_SCRIPTS
            .lock()
            .map_err(|_| anyhow!("init-script registry poisoned"))?;
        if let Some(list) = g.get(profile_id) {
            if list.iter().any(|s| s == source) {
                return Ok(json!({
                    "ok": true,
                    "already_registered": true,
                    "count": list.len(),
                }));
            }
        }
    }
    // Validate by evaluating on the current document first. A page exception
    // (syntax/runtime error) makes the whole call fail so the agent can fix
    // the script; a broken script is never registered for future documents.
    let cur = evaluate(profile_id, source).await?;
    // Every future document while the target lives. Page.enable must precede
    // the registration (see register_on_new_document).
    register_on_new_document(profile_id, source)
        .await
        .map_err(|e| anyhow!("register for future documents failed: {e}"))?;
    // Re-check + record under the lock (no await while held).
    let mut g = INIT_SCRIPTS
        .lock()
        .map_err(|_| anyhow!("init-script registry poisoned"))?;
    let list = g.entry(profile_id.to_string()).or_default();
    if !list.iter().any(|s| s == source) {
        list.push(source.to_string());
    }
    Ok(json!({
        "ok": true,
        "already_registered": false,
        "count": list.len(),
        "current_document_value": cur,
    }))
}

/// All init scripts registered for a profile in this backend run. `preview`
/// is the first 200 chars, enough to tell scripts apart without flooding the
/// model context with full sources.
pub fn list_init_scripts(profile_id: &str) -> Result<Value> {
    let g = INIT_SCRIPTS
        .lock()
        .map_err(|_| anyhow!("init-script registry poisoned"))?;
    let scripts: Vec<Value> = g
        .get(profile_id)
        .map(|list| {
            list.iter()
                .enumerate()
                .map(|(i, s)| {
                    json!({
                        "index": i,
                        "chars": s.chars().count(),
                        "preview": init_script_preview(s),
                    })
                })
                .collect()
        })
        .unwrap_or_default();
    Ok(json!({ "profile_id": profile_id, "count": scripts.len(), "scripts": scripts }))
}

/// Stop injecting the script at `index` on future documents / next launches.
/// Already-executed code on open documents cannot be un-run.
pub fn remove_init_script(profile_id: &str, index: usize) -> Result<Value> {
    let mut g = INIT_SCRIPTS
        .lock()
        .map_err(|_| anyhow!("init-script registry poisoned"))?;
    let (removed, remaining) = {
        let list = g
            .get_mut(profile_id)
            .ok_or_else(|| anyhow!("no init scripts registered for profile {profile_id}"))?;
        if index >= list.len() {
            return Err(anyhow!(
                "index {index} out of range ({} registered)",
                list.len()
            ));
        }
        let removed = list.remove(index);
        (removed, list.len())
    };
    if remaining == 0 {
        g.remove(profile_id);
    }
    Ok(json!({
        "ok": true,
        "removed_index": index,
        "removed_chars": removed.chars().count(),
        "remaining": remaining,
    }))
}

/// Reinstall every registered init script onto a freshly launched browser
/// (future-document hook only — the opener page is the built-in dashboard).
/// Returns how many scripts were installed. Used after launch so engine-level
/// hooks survive profile stop/start while this backend process is alive.
pub async fn replay_init_scripts(profile_id: &str) -> Result<usize> {
    let list: Vec<String> = INIT_SCRIPTS
        .lock()
        .map_err(|_| anyhow!("init-script registry poisoned"))?
        .get(profile_id)
        .cloned()
        .unwrap_or_default();
    for s in &list {
        // Same Page.enable requirement as fresh injection.
        register_on_new_document(profile_id, s).await?;
    }
    Ok(list.len())
}
