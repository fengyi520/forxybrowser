//! Minimal browser-level CDP client, just enough for the OpenAI gateway's
//! page tools: attach to the (single) page target and call Runtime/Page on it.
//!
//! 连接按 profile **池化**（见下面的 `POOL`）：一条浏览器级 WebSocket + 一个
//! 常驻 page session，命令与事件的路由交给 `cdp_conn`。
//!
//! 旧实现是「每条命令新建一次连接」（`connect_async` + `Target.getTargets`
//! + `Target.attachToTarget`，用完即弃），在自动化循环里等于每步一次握手：
//! 脚本录制的 300ms 轮询 `record_poll` 就是**每秒建 3.3 条 WebSocket**，
//! 20 步的 agent 脚本是 20 次握手。这里就是那个循环的修复点。

use anyhow::{anyhow, Context, Result};
use serde_json::{json, Value};

use crate::cdp_conn::{CdpConn, CdpHandle, Timeout};
use crate::process::Tracker;

/// How long a single command may take (page loads included).
const CALL_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(30);
/// Small non-cryptographic randomness helper for "human rhythm" jitter.
/// Uses OS entropy when available (Windows build), else a clock-seeded mix.
fn rand_u32() -> u32 {
    #[cfg(windows)]
    {
        let mut buf = [0u8; 4];
        if getrandom::getrandom(&mut buf).is_ok() {
            return u32::from_ne_bytes(buf);
        }
    }
    // Fallback: splitmix64-style mix of the monotonic clock.
    let t = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_nanos() as u64)
        .unwrap_or(0);
    let mut x = t ^ (t >> 30);
    x = x.wrapping_mul(0xBF58_476D_1CE4_E5B9);
    x ^= x >> 27;
    x = x.wrapping_mul(0x94D0_49BB_1331_11EB);
    x ^= x >> 31;
    x as u32
}

/// Uniform integer in [lo, hi] (inclusive).
fn rand_range(lo: u32, hi: u32) -> u32 {
    if hi <= lo {
        return lo;
    }
    lo + (rand_u32() % (hi - lo + 1))
}

/// Uniform float in [lo, hi).
fn rand_f64_range(lo: f64, hi: f64) -> f64 {
    if hi <= lo {
        return lo;
    }
    lo + ((rand_u32() as f64) / (u32::MAX as f64)) * (hi - lo)
}


/// 一个 profile 的常驻连接：浏览器级 socket 的句柄 + 当前 page session。
///
/// 句柄可以 clone 出去并发调用；旧结构把 socket 所有权攥在自己手里，所以只能
/// 由 `attach()` 的调用者在一条命令内用完即弃。
#[derive(Clone)]
struct Attached {
    handle: CdpHandle,
    /// 当前 page session。空 = 只连了浏览器端点、还没 attach 任何 target
    /// （浏览器级命令如 `Network.getCookies` 不需要 page session）。
    session: String,
    /// 当前 page session 对应的 target；空表示还没挂。
    target_id: String,
}

impl Attached {
    /// 订阅事件总线。**必须在触发事件的那条命令之前调用**（broadcast 不带历史）。
    fn subscribe(&self) -> crate::cdp_conn::EventStream {
        self.handle.subscribe()
    }
}

/// Per-profile page target chosen via `switch_tab`. 取池重建时优先用它，而不是
/// "第一个 page target"（Chromium 按创建顺序排），这样即使连接被重建，切过页
/// 之后页面工具还是打在选中的那一页。
static SELECTED_TARGET: std::sync::LazyLock<std::sync::Mutex<std::collections::HashMap<String, String>>> =
    std::sync::LazyLock::new(|| std::sync::Mutex::new(std::collections::HashMap::new()));

fn selected_target(profile_id: &str) -> Option<String> {
    SELECTED_TARGET
        .lock()
        .unwrap_or_else(|p| p.into_inner())
        .get(profile_id)
        .cloned()
}

fn remember_target(profile_id: &str, target_id: &str) {
    SELECTED_TARGET
        .lock()
        .unwrap_or_else(|p| p.into_inner())
        .insert(profile_id.to_string(), target_id.to_string());
}

fn forget_target(profile_id: &str, target_id: &str) {
    let mut g = SELECTED_TARGET.lock().unwrap_or_else(|p| p.into_inner());
    if g.get(profile_id).map(|v| v.as_str()) == Some(target_id) {
        g.remove(profile_id);
    }
}

// ======================= 连接池 =======================

/// 空闲多久就丢弃这条连接。profile 停止时 socket 会自己断（reader 会标记
/// dead），这里处理的是"浏览器还在、但这条连接已经没人用"的情况。
const POOL_IDLE_TTL: std::time::Duration = std::time::Duration::from_secs(300);

struct PoolEntry {
    handle: CdpHandle,
    session: String,
    target_id: String,
    last_used: std::time::Instant,
}

static POOL: std::sync::LazyLock<std::sync::Mutex<std::collections::HashMap<String, PoolEntry>>> =
    std::sync::LazyLock::new(|| std::sync::Mutex::new(std::collections::HashMap::new()));

/// 串行化「首次建连 / 首次 attach」：并发调用不该为同一个 profile 各建一条
/// 连接、各挂一个 session。
static POOL_CREATE: std::sync::LazyLock<tokio::sync::Mutex<()>> =
    std::sync::LazyLock::new(|| tokio::sync::Mutex::new(()));

/// 取池里的可用连接，顺手清掉已死 / 空闲超时的条目。
fn pool_get(profile_id: &str) -> Option<Attached> {
    let now = std::time::Instant::now();
    let mut g = POOL.lock().unwrap_or_else(|p| p.into_inner());
    g.retain(|_, e| !e.handle.is_closed() && now.duration_since(e.last_used) < POOL_IDLE_TTL);
    let e = g.get_mut(profile_id)?;
    e.last_used = now;
    Some(Attached { handle: e.handle.clone(), session: e.session.clone(), target_id: e.target_id.clone() })
}

fn pool_put(profile_id: &str, st: &Attached) {
    let mut g = POOL.lock().unwrap_or_else(|p| p.into_inner());
    g.insert(
        profile_id.to_string(),
        PoolEntry {
            handle: st.handle.clone(),
            session: st.session.clone(),
            target_id: st.target_id.clone(),
            last_used: std::time::Instant::now(),
        },
    );
}

/// 丢掉某 profile 的常驻连接（profile 退出时调用；连接随最后一个句柄消失而关闭）。
pub fn forget_profile(profile_id: &str) {
    POOL.lock().unwrap_or_else(|p| p.into_inner()).remove(profile_id);
    SELECTED_TARGET.lock().unwrap_or_else(|p| p.into_inner()).remove(profile_id);
}

/// 测试用：把某 profile 的 CDP 端点改写成指定 URL。
///
/// 池化之后 `attach()` 不再自己去连浏览器，集成测试要验证「多次调用只建一条
/// 连接」就必须能把端点指到环回服务器上。与 `set_data_root` /
/// `set_config_root_for_test` 同一个套路：**pub 而不是 `#[cfg(test)]`** ——
/// `#[cfg(test)]` 的函数在 `tests/` 里不可见（lib 以非 test 模式编译）。
static ENDPOINT_OVERRIDE: std::sync::LazyLock<std::sync::Mutex<std::collections::HashMap<String, String>>> =
    std::sync::LazyLock::new(|| std::sync::Mutex::new(std::collections::HashMap::new()));

pub fn set_cdp_endpoint_for_test(profile_id: &str, url: &str) {
    ENDPOINT_OVERRIDE
        .lock()
        .unwrap_or_else(|p| p.into_inner())
        .insert(profile_id.to_string(), url.to_string());
}

pub fn clear_cdp_endpoint_for_test(profile_id: &str) {
    ENDPOINT_OVERRIDE.lock().unwrap_or_else(|p| p.into_inner()).remove(profile_id);
}

/// 连上浏览器端点（不 attach 任何 target）。
async fn open_handle(profile_id: &str) -> Result<CdpHandle> {
    let url = match ENDPOINT_OVERRIDE.lock().unwrap_or_else(|p| p.into_inner()).get(profile_id) {
        Some(u) => u.clone(),
        None => Tracker::shared()
            .cdp(profile_id)
            .ok_or_else(|| anyhow!("profile {profile_id} is not running with CDP — start it first"))?
            .web_socket_debugger_url,
    };
    let conn = CdpConn::open(&url, Timeout::After(CALL_TIMEOUT))
        .await
        .context("connect to browser CDP")?;
    // `conn` 随作用域结束被丢掉没关系：只要还有句柄活着，socket 就活着。
    Ok(conn.handle())
}

/// 只要浏览器级连接（不要求存在 page target）。
/// 浏览器级命令（`Network.*Cookies`、`Target.getTargets`、`Target.createTarget`）
/// 走这条路径 —— 它们必须在还没有任何标签页时也能用。
async fn browser_handle(profile_id: &str) -> Result<Attached> {
    if let Some(st) = pool_get(profile_id) {
        return Ok(st);
    }
    let _guard = POOL_CREATE.lock().await;
    // 双重检查：等锁期间别人可能已经建好了。
    if let Some(st) = pool_get(profile_id) {
        return Ok(st);
    }
    let st = Attached {
        handle: open_handle(profile_id).await?,
        session: String::new(),
        target_id: String::new(),
    };
    pool_put(profile_id, &st);
    Ok(st)
}

/// 取一条**带 page session** 的常驻连接；池里那条还没挂 page 就挂上选中的
/// （或第一个）target。
async fn attach(profile_id: &str) -> Result<Attached> {
    if let Some(st) = pool_get(profile_id) {
        if !st.session.is_empty() {
            return Ok(st);
        }
    }
    let _guard = POOL_CREATE.lock().await;
    if let Some(st) = pool_get(profile_id) {
        if !st.session.is_empty() {
            return Ok(st);
        }
    }
    let handle = match pool_get(profile_id) {
        Some(st) => st.handle,
        None => open_handle(profile_id).await?,
    };
    let target_id = pick_page_target(profile_id, &handle).await?;
    let session = attach_session(&handle, &target_id).await?;
    let st = Attached { handle, session, target_id };
    pool_put(profile_id, &st);
    Ok(st)
}

/// 选要挂的 page target：`switch_tab` 记住的那个还在就用它，否则第一个 page。
async fn pick_page_target(profile_id: &str, handle: &CdpHandle) -> Result<String> {
    let targets = handle.call(None, "Target.getTargets", json!({})).await?;
    let pages: Vec<String> = targets
        .pointer("/targetInfos")
        .and_then(|v| v.as_array())
        .map(|list| {
            list.iter()
                .filter(|t| t.get("type").and_then(|x| x.as_str()) == Some("page"))
                .filter_map(|t| t.get("targetId").and_then(|x| x.as_str()).map(String::from))
                .collect()
        })
        .ok_or_else(|| anyhow!("no page target found"))?;
    if pages.is_empty() {
        return Err(anyhow!("no page target found"));
    }
    // 记住的那个可能已经被关掉了（陈旧条目），退回第一个 page。
    Ok(match selected_target(profile_id) {
        Some(id) if pages.iter().any(|p| *p == id) => id,
        _ => pages[0].clone(),
    })
}

/// 在既有连接上 flatten-attach 到某个 target，返回 sessionId。
async fn attach_session(handle: &CdpHandle, target_id: &str) -> Result<String> {
    let res = handle
        .call(None, "Target.attachToTarget", json!({ "targetId": target_id, "flatten": true }))
        .await?;
    let session = res
        .pointer("/sessionId")
        .and_then(|s| s.as_str())
        .unwrap_or_default()
        .to_string();
    if session.is_empty() {
        return Err(anyhow!("attach returned no sessionId"));
    }
    Ok(session)
}

/// 保持改动前的返回形态：**整条响应消息**（调用方仍用 `/result/...` 取字段）。
/// `cdp_conn::CdpHandle::call` 只返回 `result` 本身，这里包一层，几十处
/// pointer 路径就不用动。
async fn raw_call(
    st: &Attached,
    session: Option<&str>,
    method: &str,
    params: Value,
) -> Result<Value> {
    let result = st.handle.call(session, method, params).await?;
    Ok(json!({ "result": result }))
}

/// Run `method`/`params` on the attached page target.
async fn page_call(
    st: &Attached,
    method: &str,
    params: Value,
) -> Result<Value> {
    let session = st.session.clone();
    raw_call(st, Some(&session), method, params).await
}

/// Evaluate a JS expression on the page and return its value.
pub async fn evaluate(profile_id: &str, expression: &str) -> Result<Value> {
    evaluate_inner(profile_id, expression, None).await
}

/// 同 [`evaluate`]，但这一次调用可以等得比连接级默认的 30s 更久。
///
/// 重放模板里用户能把超时设到 60s / 120s：页面里的 fetch 还没放弃，这边不能先
/// 判死 —— 以前超过 30s 的请求一律报成 CDP 超时，模板上的超时设置等于摆设。
pub async fn evaluate_with_timeout(
    profile_id: &str,
    expression: &str,
    timeout: std::time::Duration,
) -> Result<Value> {
    evaluate_inner(profile_id, expression, Some(timeout)).await
}

async fn evaluate_inner(
    profile_id: &str,
    expression: &str,
    timeout: Option<std::time::Duration>,
) -> Result<Value> {
    let st = attach(profile_id).await?;
    let params = json!({
        "expression": expression,
        "returnByValue": true,
        "awaitPromise": true,
    });
    let res = match timeout {
        // 单次调用覆盖连接级超时（见 `CdpHandle::call_timeout`）。
        Some(t) => {
            let session = st.session.clone();
            let result = st.handle.call_timeout(Some(&session), "Runtime.evaluate", params, t).await?;
            json!({ "result": result })
        }
        None => page_call(&st, "Runtime.evaluate", params).await?,
    };
    // 页面里的 JS 抛异常时**仍然返回 `Ok(null)`** —— 这是历史行为，全应用约 50 处调用
    // （轮询等待、条件判断、「取到没有」）都建立在它上面，整体改成报错要逐处核对。
    // 要分辨「没值」和「出错了」的调用用 [`evaluate_strict`]。
    // （以前这里查的是 `/result/result/exceptionDetails`，路径多了一层，从来没匹配上。）
    Ok(res
        .pointer("/result/result/value")
        .cloned()
        .unwrap_or(Value::Null))
}

/// 同 [`evaluate`]，但页面里的 JS 抛异常时返回 `Err`（带异常文本），不和「值就是
/// null」混在一起。重放模板的 `params_js` / `captcha_js` 用它：算签名的代码报错了，
/// 要让这次重放失败，而不是带着空变量把请求发出去。
pub async fn evaluate_strict(profile_id: &str, expression: &str) -> Result<Value> {
    let st = attach(profile_id).await?;
    let res = page_call(
        &st,
        "Runtime.evaluate",
        json!({
            "expression": expression,
            "returnByValue": true,
            "awaitPromise": true,
        }),
    )
    .await?;
    if let Some(detail) = res.pointer("/result/exceptionDetails") {
        return Err(anyhow!("page exception: {}", exception_text(detail)));
    }
    Ok(res
        .pointer("/result/result/value")
        .cloned()
        .unwrap_or(Value::Null))
}

/// 异常的可读文本：优先 `exception.description`（「TypeError: xxx」+ 调用栈）。
fn exception_text(detail: &Value) -> String {
    detail
        .pointer("/exception/description")
        .and_then(|v| v.as_str())
        .or_else(|| detail.pointer("/exception/value").and_then(|v| v.as_str()))
        .or_else(|| detail.get("text").and_then(|v| v.as_str()))
        .unwrap_or("page exception")
        .to_string()
}

/// Navigate and wait for the load event (or timeout — then report readyState).
pub async fn navigate(profile_id: &str, url: &str, wait_load: bool) -> Result<Value> {
    let st = attach(profile_id).await?;
    let session = st.session.clone();
    // 订阅必须早于 navigate：事件总线不带历史，先发命令再订阅就可能漏掉已经
    // 在路上的 loadEventFired（拿到 20s 超时是这里唯一的表现）。
    let mut events = if wait_load { Some(st.subscribe()) } else { None };
    // `Page.loadEventFired` 只在这个会话开过 Page 域之后才会发 —— 而常驻会话上只有注册
    // 初始化脚本等少数路径会开它。以前这里不开就等：没注册过初始化脚本的 profile、以及
    // `switch_tab` / `open_tab` 换过会话之后，「打开网址并等加载」一律空等 20 秒报
    // `load timeout`（页面其实早就打开了）。真机实测 2026-12-05。Page.enable 幂等，
    // 每次要等加载就先开一遍。
    if wait_load {
        let _ = page_call(&st, "Page.enable", json!({})).await;
    }
    let res = page_call(&st, "Page.navigate", json!({ "url": url })).await?;
    if let Some(err) = res.get("error") {
        return Err(anyhow!("navigate: {err}"));
    }
    let Some(events) = events.as_mut() else {
        return Ok(json!({ "started": true, "url": url }));
    };
    // Wait for loadEventFired on this session (up to 20s), then read the state.
    events
        .wait_event(
            Some(&session),
            "Page.loadEventFired",
            |_| true,
            std::time::Duration::from_secs(20),
        )
        .await
        .map_err(|_| anyhow!("load timeout"))?;
    let state = page_call(&st, "Runtime.evaluate", json!({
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

/// Click the first element matching a CSS selector with real CDP input events
/// (`Input.dispatchMouseEvent`, so the browser commits an isTrusted=true click
/// chain) when the element is visible; falls back to the page's own `.click()`
/// for hidden/zero-size elements and other edge cases.
pub async fn click(profile_id: &str, selector: &str) -> Result<Value> {
    // Phase 1: locate + scroll into view + read geometry (viewport coords),
    // which Input.dispatchMouseEvent expects.
    let expr = format!(
        "(() => {{ const el = document.querySelector({sel}); \
         if (!el) return {{ ok: false, error: 'not found' }}; \
         el.scrollIntoView({{ block: 'center', inline: 'center' }}); \
         const r = el.getBoundingClientRect(); \
         return {{ ok: true, tag: el.tagName, \
                    text: (el.innerText||'').slice(0,80), \
                    cx: r.left + r.width / 2, cy: r.top + r.height / 2, \
                    w: r.width, h: r.height, \
                    vw: window.innerWidth, vh: window.innerHeight, \
                    visible: r.width > 0 && r.height > 0 }}; }})()",
        sel = json!(selector)
    );
    let v = evaluate(profile_id, &expr).await?;
    if v.get("ok").and_then(|b| b.as_bool()) == Some(false) {
        return Err(anyhow!("selector not found: {selector}"));
    }
    let tag = v.get("tag").and_then(|s| s.as_str()).unwrap_or("").to_string();
    let text = v.get("text").and_then(|s| s.as_str()).unwrap_or("").to_string();

    if v.get("visible").and_then(|b| b.as_bool()).unwrap_or(false) {
        let cx = v.get("cx").and_then(|n| n.as_f64()).unwrap_or(0.0);
        let cy = v.get("cy").and_then(|n| n.as_f64()).unwrap_or(0.0);
        let w = v.get("w").and_then(|n| n.as_f64()).unwrap_or(0.0);
        let h = v.get("h").and_then(|n| n.as_f64()).unwrap_or(0.0);
        let vw = v.get("vw").and_then(|n| n.as_f64()).unwrap_or(1920.0);
        let vh = v.get("vh").and_then(|n| n.as_f64()).unwrap_or(1080.0);

        // Human rhythm: start the pointer off the element (20-60px away,
        // clamped to the viewport), trace a slightly curved path in several
        // small steps (8-25ms apart), hover briefly, then press + release —
        // the renderer commits a real (isTrusted=true) click chain.
        let dist = (w.max(h) / 2.0) + rand_f64_range(20.0, 60.0);
        let ang = rand_f64_range(0.0, 2.0 * std::f64::consts::PI);
        let sx = (cx + dist * ang.cos()).clamp(4.0, (vw - 4.0).max(4.0));
        let sy = (cy + dist * ang.sin()).clamp(4.0, (vh - 4.0).max(4.0));
        // End point stays inside the element, with a tiny random offset.
        let off = (w.min(h) * 0.25).min(4.0);
        let ex = cx + rand_f64_range(-off, off);
        let ey = cy + rand_f64_range(-off, off);

        let mut st = attach(profile_id).await?;
        // 1) move to the off-element start.
        let _ = page_call(&mut st, "Input.dispatchMouseEvent", json!({
            "type": "mouseMoved", "x": sx, "y": sy,
            "button": "none", "pointerType": "mouse"
        })).await;

        // 2) curved approach: quadratic Bézier with a perpendicular control
        //    point, sampled a few times, small jitter between samples.
        let steps = rand_range(4, 7) as usize;
        let dx = ex - sx;
        let dy = ey - sy;
        let len = (dx * dx + dy * dy).sqrt().max(1.0);
        let (px, py) = (-dy / len, dx / len); // perpendicular unit vector
        let curve = rand_f64_range(8.0, 40.0)
            * if rand_u32() & 1 == 0 { 1.0 } else { -1.0 };
        let (ctrl_x, ctrl_y) =
            ((sx + ex) / 2.0 + px * curve, (sy + ey) / 2.0 + py * curve);
        for i in 1..=steps {
            let t = i as f64 / (steps + 1) as f64;
            let it = 1.0 - t;
            let x = (it * it * sx + 2.0 * it * t * ctrl_x + t * t * ex)
                + rand_f64_range(-1.5, 1.5);
            let y = (it * it * sy + 2.0 * it * t * ctrl_y + t * t * ey)
                + rand_f64_range(-1.5, 1.5);
            let _ = page_call(&mut st, "Input.dispatchMouseEvent", json!({
                "type": "mouseMoved", "x": x, "y": y,
                "button": "none", "pointerType": "mouse"
            })).await;
            tokio::time::sleep(std::time::Duration::from_millis(rand_range(8, 25) as u64)).await;
        }
        // 3) final settle on the click point, then hover before pressing.
        let _ = page_call(&mut st, "Input.dispatchMouseEvent", json!({
            "type": "mouseMoved", "x": ex, "y": ey,
            "button": "none", "pointerType": "mouse"
        })).await;
        tokio::time::sleep(std::time::Duration::from_millis(rand_range(50, 150) as u64)).await;

        // 4) press + release: press tolerates only fatal errors; release
        //    tolerates errors too (a navigation from the click may close the
        //    socket mid-flight — press + release is what actually commits).
        let pressed = page_call(&mut st, "Input.dispatchMouseEvent", json!({
            "type": "mousePressed", "x": ex, "y": ey,
            "button": "left", "buttons": 1, "clickCount": 1, "pointerType": "mouse"
        }))
        .await
        .or_else(|e| Err(anyhow!("cdp click: {e:#}")))?;
        tokio::time::sleep(std::time::Duration::from_millis(rand_range(60, 120) as u64)).await;
        let _ = page_call(&mut st, "Input.dispatchMouseEvent", json!({
            "type": "mouseReleased", "x": ex, "y": ey,
            "button": "left", "buttons": 0, "clickCount": 1, "pointerType": "mouse"
        })).await;
        if let Some(err) = pressed.get("error") {
            return Err(anyhow!("cdp click: {err}"));
        }
        return Ok(json!({
            "ok": true, "tag": tag, "text": text, "input": "cdp",
            "moves": steps + 2,
        }));
    }

    // Hidden/zero-size element: only the page's own .click() reaches it.
    let expr = format!(
        "(() => {{ const el = document.querySelector({sel}); \
         if (!el) return {{ ok: false }}; \
         el.click(); \
         return {{ ok: true, tag: el.tagName, text: (el.innerText||'').slice(0,80) }}; }})()",
        sel = json!(selector)
    );
    let v = evaluate(profile_id, &expr).await?;
    if v.get("ok").and_then(|b| b.as_bool()) == Some(false) {
        return Err(anyhow!("selector not found: {selector}"));
    }
    Ok(json!({
        "ok": true,
        "tag": v.get("tag").and_then(|s| s.as_str()).unwrap_or("").to_string(),
        "text": v.get("text").and_then(|s| s.as_str()).unwrap_or("").to_string(),
        "input": "js",
    }))
}

/// Fill a field matching a CSS selector with real CDP input (`Input.insertText`
/// after focus, producing isTrusted=true text-input events) when the element is
/// editable; `<select>` and other non-editable elements fall back to a native
/// value-setter + synthetic input/change events path (React-safe).
pub async fn fill(profile_id: &str, selector: &str, value: &str) -> Result<Value> {
    // Phase 1: focus + select existing content, report editability.
    let expr = format!(
        "(() => {{ const el = document.querySelector({sel}); \
         if (!el) return {{ ok: false, error: 'not found' }}; \
         const t = (el && el.type) || ''; \
         const editable = (el instanceof HTMLInputElement && !['checkbox','radio','file','submit','button','reset','image'].includes(t)) \
                        || el instanceof HTMLTextAreaElement \
                        || el.isContentEditable; \
         const isSelect = el instanceof HTMLSelectElement; \
         el.focus(); \
         try {{ if (el.select) el.select(); }} catch (e) {{}} \
         return {{ ok: true, tag: el.tagName, editable, isSelect, \
                    old: (el.value !== undefined && el.value !== null) ? el.value : (el.innerText || '') }}; }})()",
        sel = json!(selector)
    );
    let v = evaluate(profile_id, &expr).await?;
    if v.get("ok").and_then(|b| b.as_bool()) == Some(false) {
        return Err(anyhow!("selector not found: {selector}"));
    }
    let tag = v.get("tag").and_then(|s| s.as_str()).unwrap_or("").to_string();
    let editable = v.get("editable").and_then(|b| b.as_bool()).unwrap_or(false);
    let is_select = v.get("isSelect").and_then(|b| b.as_bool()).unwrap_or(false);
    let old = v.get("old").and_then(|s| s.as_str()).unwrap_or("").to_string();

    let mut st = attach(profile_id).await?;

    // Phase 2: select element — value setter + change (no typed-input path).
    if is_select {
        let expr = format!(
            "(() => {{ const el = document.querySelector({sel}); \
             if (!el) return {{ ok: false }}; \
             const proto = HTMLSelectElement.prototype; \
             const setter = Object.getOwnPropertyDescriptor(proto, 'value').set; \
             setter.call(el, {val}); \
             el.dispatchEvent(new Event('change', {{ bubbles: true }})); \
             return {{ ok: true }}; }})()",
            sel = json!(selector),
            val = json!(value)
        );
        let _ = page_call(&mut st, "Runtime.evaluate", json!({
            "expression": expr, "returnByValue": true, "awaitPromise": true
        })).await;
        return Ok(json!({ "ok": true, "tag": tag, "input": "js" }));
    }

    // Phase 3: editable field — human-paced trusted input: send the value
    // character by character (`Input.insertText` per char, so each keystroke
    // commits its own isTrusted=true input event), with pauses that mimic a
    // real typist (spaces/punctuation take a little longer). Empty values
    // fall through to the fallback path, which clears the field cleanly.
    if editable && !value.is_empty() {
        let mut ok_types = true;
        let mut typed = 0usize;
        for ch in value.chars() {
            let pause = if ch.is_whitespace() || ch.is_ascii_punctuation() {
                rand_range(90, 210)
            } else {
                rand_range(40, 120)
            };
            tokio::time::sleep(std::time::Duration::from_millis(pause as u64)).await;
            let ins = page_call(&mut st, "Input.insertText", json!({ "text": ch.to_string() })).await;
            if ins.is_err() {
                ok_types = false;
                break;
            }
            typed += 1;
        }
        if ok_types {
            // Verify the value landed; number-like inputs may normalise the
            // string, so only report the change, never fail the fill.
            let expr = format!(
                "(() => {{ const el = document.querySelector({sel}); \
                 if (!el) return {{ ok: false }}; \
                 const cur = (el.value !== undefined && el.value !== null) ? el.value : (el.innerText || ''); \
                 return {{ ok: true, changed: cur !== {old} }}; }})()",
                sel = json!(selector),
                old = json!(old)
            );
            let chk = page_call(&mut st, "Runtime.evaluate", json!({
                "expression": expr, "returnByValue": true, "awaitPromise": true
            }))
            .await
            .unwrap_or(Value::Null);
            let changed = chk
                .pointer("/result/result/value/changed")
                .and_then(|b| b.as_bool())
                .unwrap_or(true);
            return Ok(json!({
                "ok": true, "tag": tag, "input": "cdp", "changed": changed,
                "chars": typed,
            }));
        }
    }

    // Phase 4: fallback — native setter + input/change events (React-safe).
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
    let _ = page_call(&mut st, "Runtime.evaluate", json!({
        "expression": expr, "returnByValue": true, "awaitPromise": true
    })).await;
    Ok(json!({ "ok": true, "tag": tag, "input": "js" }))
}

// ---- Network domain (browser-level cookies + per-page commands) ----

/// Run a command directly on the browser endpoint (no page-target session).
/// Used for browser-level Network.* methods (getCookies / setCookies / ...),
/// which are only meaningful with an empty sessionId.
async fn browser_call(profile_id: &str, method: &str, params: Value) -> Result<Value> {
    let st = browser_handle(profile_id).await?;
    raw_call(&st, None, method, params).await
}

/// Open a URL in a new tab (browser-level `Target.createTarget`) and return
/// the new target id. Used by the AI agent's sync-windows matrix tool, the
/// script step and the workflow node.
/// Engine-level init scripts registered for this profile are replayed onto
/// the fresh target (best-effort) so agent-opened tabs carry the same hooks.
///
/// 标签页是**先开空白页、再跳转**的，不直接带地址创建。带地址创建时主文档请求在创建
/// 那一刻就发出去了，而抓包 worker 要十几到几十毫秒后才 attach 得上，后开的
/// `Network.enable` 也不会补报进行中的请求 —— 那一条永远抓不到（真机时间线实测
/// 2026-12-05，见 [`crate::packet_capture::wait_target_ready`]）。空白页没有请求可漏：
/// 等采集在它身上就位再跳转，整页从头到尾都在抓包范围内。初始化脚本也因此是在第一个
/// 文档之前注册好的 —— 以前页面可能都已经开跑了才补注册，首个文档上不生效。
///
/// 抓包没开、或者等不到就位：照常跳转，最多是头几毫秒的请求抓不到，标签页不会打不开。
pub async fn open_tab(profile_id: &str, url: &str) -> Result<Value> {
    let res = browser_call(
        profile_id,
        "Target.createTarget",
        json!({ "url": "about:blank", "newWindow": false }),
    )
    .await?;
    let target_id = res.pointer("/result/targetId").cloned().unwrap_or(Value::Null);
    let Some(tid) = target_id.as_str().map(str::to_string) else {
        return Ok(target_id);
    };
    let armed =
        crate::packet_capture::wait_target_ready(profile_id, &tid, OPEN_TAB_ARM_TIMEOUT).await;
    if armed == Some(false) {
        eprintln!(
            "[cdp_min] open_tab: capture not ready on {tid} within {OPEN_TAB_ARM_TIMEOUT:?} — navigating anyway"
        );
    }
    let mut st = match attach_target(profile_id, &tid).await {
        Ok(st) => st,
        Err(e) => {
            // 空白页上挂不上去（极少见）：退回老办法 —— 关掉它，直接带地址再开一个，
            // 至少保证标签页是带着地址打开的。
            eprintln!("[cdp_min] open_tab attach {tid} failed: {e} — falling back to createTarget(url)");
            let _ = browser_call(profile_id, "Target.closeTarget", json!({ "targetId": tid })).await;
            return browser_call(
                profile_id,
                "Target.createTarget",
                json!({ "url": url, "newWindow": false }),
            )
            .await
            .map(|res| res.pointer("/result/targetId").cloned().unwrap_or(Value::Null));
        }
    };
    let scripts: Vec<String> = INIT_SCRIPTS
        .lock()
        .map_err(|_| anyhow!("init-script registry poisoned"))?
        .get(profile_id)
        .cloned()
        .unwrap_or_default();
    if !scripts.is_empty() {
        for attempt in 0..3 {
            let mut ok = true;
            if let Err(e) = page_call(&st, "Page.enable", json!({})).await {
                eprintln!("[cdp_min] open_tab Page.enable failed: {e}");
                ok = false;
            }
            for source in &scripts {
                if let Err(e) = page_call(
                    &st,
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
                match attach_target(profile_id, &tid).await {
                    Ok(s) => st = s,
                    Err(e) => {
                        eprintln!("[cdp_min] open_tab re-attach {tid} failed: {e}");
                        break;
                    }
                }
            }
        }
    }
    // 跳转放在最后：采集和初始化脚本都已就位，目标页的第一个请求就在覆盖范围内。
    let target_url = url.trim();
    if !target_url.is_empty() && target_url != "about:blank" {
        page_call(&st, "Page.navigate", json!({ "url": target_url })).await?;
    }
    Ok(target_id)
}

/// 开新标签页时等「采集就位」的上限。实测 attach + `Network.enable` 回包在创建后
/// 50ms 内；真等了这么久说明采集 worker 自己卡住了，不该再拖住开标签页。
const OPEN_TAB_ARM_TIMEOUT: std::time::Duration = std::time::Duration::from_millis(1500);

/// Open a throwaway tab on `url`, read the JSON body it renders, close it.
///
/// Used to observe what the browser actually puts on the wire: a page served
/// from 127.0.0.1 is a secure context, so the engine attaches its real
/// `Sec-CH-UA-*` headers and a loopback echo endpoint can hand them straight
/// back. The tab is created in the background so the user's page keeps focus.
pub async fn probe_json_page(profile_id: &str, url: &str) -> Result<Value> {
    let res = browser_call(
        profile_id,
        "Target.createTarget",
        json!({ "url": url, "background": true }),
    )
    .await?;
    let Some(target_id) = res
        .pointer("/result/targetId")
        .and_then(|v| v.as_str())
        .map(|s| s.to_string())
    else {
        return Err(anyhow!("Target.createTarget returned no targetId"));
    };

    let read = async {
        let st = attach_target(profile_id, &target_id).await?;
        // The interception worker auto-attaches new targets with
        // waitForDebuggerOnStart, so a fresh tab can be parked. Resuming is
        // idempotent and makes this probe independent of that worker's timing.
        let _ = page_call(&st, "Runtime.runIfWaitingForDebugger", json!({})).await;
        // The tab starts loading on create; poll the body until the echo JSON
        // lands (4s cap — a loopback page is instant when it works at all).
        let mut last = String::new();
        for _ in 0..40 {
            let v = page_call(
                &st,
                "Runtime.evaluate",
                json!({
                    "expression": "(document.body && document.body.innerText) || ''",
                    "returnByValue": true,
                }),
            )
            .await?;
            let text = v
                .pointer("/result/result/value")
                .and_then(|x| x.as_str())
                .unwrap_or("")
                .trim()
                .to_string();
            if !text.is_empty() && text != last {
                if let Ok(parsed) = serde_json::from_str::<Value>(&text) {
                    return Ok(parsed);
                }
                last = text;
            }
            tokio::time::sleep(std::time::Duration::from_millis(100)).await;
        }
        Err(anyhow!("echo page produced no JSON body within 4s"))
    }
    .await;

    forget_target(profile_id, &target_id);
    let _ = browser_call(
        profile_id,
        "Target.closeTarget",
        json!({ "targetId": target_id }),
    )
    .await;
    read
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
            // 会话 cookie 不带 expires：CDP 用省略表示会话，传 -1 会被当成
            // 1970 年过期而立刻丢弃。
            if let Some(exp) = c.expires {
                o.insert("expires".into(), json!(exp));
            }
            o.insert("secure".into(), json!(c.secure));
            o.insert("httpOnly".into(), json!(c.http_only));
            if let Some(ss) = cdp_same_site(c.same_site.as_deref()) {
                o.insert("sameSite".into(), json!(ss));
            }
            Value::Object(o)
        })
        .collect();
    // Chromium 152 没有实现 browser 级的 Network.setCookies（-32601 "wasn't
    // found"），它让 POST /profiles/:id/cookies 对运行中的 profile 直接 500。
    // Storage.setCookies 在 browser endpoint 上可用，且返回值不带 success 字段，
    // 所以成功数就是返回的 cookies 数组长度。
    match browser_call(profile_id, "Storage.setCookies", json!({ "cookies": params.clone() })).await {
        Ok(res) => {
            let n = res
                .pointer("/result/cookies")
                .and_then(|v| v.as_array())
                .map(|a| a.len())
                .unwrap_or(cookies.len());
            Ok(n)
        }
        Err(_) => {
            // 兜底：逐个 Network.setCookie（最老也最兼容，返回 {success: bool}）。
            let mut ok = 0usize;
            let mut last_err: Option<anyhow::Error> = None;
            for p in &params {
                match browser_call(profile_id, "Network.setCookie", p.clone()).await {
                    Ok(res) => {
                        if res
                            .pointer("/result/success")
                            .and_then(|v| v.as_bool())
                            .unwrap_or(true)
                        {
                            ok += 1;
                        }
                    }
                    Err(e) => last_err = Some(e),
                }
            }
            if ok == 0 {
                return Err(last_err
                    .unwrap_or_else(|| anyhow!("set cookies failed: no cookie accepted")));
            }
            Ok(ok)
        }
    }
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

/// Attach to a specific page target instead of the pooled one. Uses a **second
/// session on the same pooled connection** — no extra WebSocket. Used by
/// `open_tab` to install init scripts on a freshly created tab without
/// disturbing the session page tools are using.
async fn attach_target(profile_id: &str, target_id: &str) -> Result<Attached> {
    let st = browser_handle(profile_id).await?;
    let session = attach_session(&st.handle, target_id).await?;
    Ok(Attached { handle: st.handle, session, target_id: target_id.to_string() })
}

/// Activate (focus) a tab by target id and remember it — the target that
/// page tools attach to from now on (until another switch or tab close).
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
    // Validate the target is really attachable, then make it the tab page tools
    // talk to from now on: 记住它（连接重建后仍选它）+ 把池里那条连接的 session
    // 切过去（否则后续命令还打在旧标签页上）。
    let st = attach_target(profile_id, target_id).await?;
    remember_target(profile_id, target_id);
    pool_put(profile_id, &st);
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
    forget_target(profile_id, target_id);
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
    let st = attach(profile_id).await?;
    let session = st.session.clone();
    // 订阅必须早于 `Page.enable`：对话框如果已经弹出来了，`Page.enable` 本身就会
    // 补发一条 `javascriptDialogOpening`，而事件总线不带历史。
    let mut events = st.subscribe();
    let _ = page_call(&st, "Page.enable", json!({})).await;
    // Wait up to 2s for Page.javascriptDialogOpening.
    let opened = events
        .wait_event(
            Some(&session),
            "Page.javascriptDialogOpening",
            |_| true,
            std::time::Duration::from_secs(2),
        )
        .await
        .map_err(|_| anyhow!("no dialog appeared within 2s"))?;
    let dialog = opened.get("params").cloned().unwrap_or(Value::Null);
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
    page_call(&st, "Page.handleJavaScriptDialog", params).await?;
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
