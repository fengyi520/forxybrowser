//! 「从一个页面跳走之后，头几毫秒的请求抓不抓得到」的真机验收（默认忽略：需要装了
//! 引擎的机器）。
//!
//! 「头几毫秒」页面 = 主文档 + 解析器一开始就发现的 CSS / JS / 图片 + 首个内联脚本
//! 发的 fetch，共 5 个早期请求。每一种跳转方式都要求从主文档起全部抓到：
//!
//! - **同一个标签页里跳转**（地址栏 / 应用内 `Page.navigate`、页面内 `location.href`、
//!   服务端 302、跨站换渲染进程）：采集早就挂在这个标签页上，天然从头覆盖；
//! - **网页自己弹出的新标签页**（`window.open`、脚本点 `target="_blank"`、真实鼠标
//!   点击）：新标签页渲染进程侧的 Network 代理要到提交之后才开始发事件，第一波
//!   子资源靠首波兜网（`packet_capture` 的 `arm_first_wave_net`）才抓得到。这一条还
//!   盯着「点完多久主文档请求才发出」—— 曾经因为拦截 worker 等 UA 覆盖的回包，
//!   这种标签页要空白 6 秒（两个 3 秒超时）；
//! - **应用自己开的新标签页**（`cdp_min::open_tab`，预埋）：既看抓全不看全，也看
//!   调用快不快 —— 给预埋的 about:blank 标签页多 attach 一条会话，会让
//!   `Network.enable` 的回包拖过 1.5 秒（实测 10 次里 7 次），兜网必须避开。
//!
//! 另有一条兜网的安全前提单独验证：撤网（`Fetch.disable`）时引擎会把还暂停着的
//! 请求放走 —— 兜网丢了事件 / 放行任务出事时全靠它收场，否则页面会一直挂着。
//!
//! 跑法：
//!
//! ```text
//! set FORXY_LIVE_ENGINE=C:\Users\<you>\AppData\Roaming\forxybrowser\runtime\ShardX-Windows\chrome.exe
//! set FORXY_LIVE_TEMPLATE=C:\Users\<you>\AppData\Roaming\forxybrowser\profiles\<some>.json
//! cargo test --manifest-path src-tauri/Cargo.toml --test packet_nav_live -- --ignored --nocapture --test-threads=1
//! ```
//!
//! 临时实例用独立 scratch 配置根/数据根，不碰真实配置目录。`--test-threads=1`：
//! 几条用例共用进程内的 worker 注册表，串行才互不串扰。

use forxybrowser_lib::cdp_conn::{CdpConn, Timeout};
use forxybrowser_lib::cdp_min;
use forxybrowser_lib::packet_capture::{self, PacketCapturePatch};
use forxybrowser_lib::launch;
use serde_json::{json, Value};
use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

type Res<T> = Result<T, String>;

/// 验收线：点完到主文档请求离开浏览器。修复前实测 6.0 秒，修复后 40～550ms
/// （多出来的是拦截 worker 给 UA 覆盖留的 500ms 上限）。
const POPUP_BUDGET: Duration = Duration::from_millis(2500);
/// 验收线：预埋 `open_tab` 的调用耗时。正常 35～100ms；等满预埋等待的上限（1.5s）
/// 说明兜网拖慢了 `Network.enable` 的回包。
const OPEN_TAB_BUDGET: Duration = Duration::from_secs(1);

async fn wait_until<T>(what: &str, timeout: Duration, mut f: impl FnMut() -> Option<T>) -> Res<T> {
    let deadline = Instant::now() + timeout;
    loop {
        if let Some(v) = f() {
            return Ok(v);
        }
        if Instant::now() >= deadline {
            return Err(format!("等不到：{what}"));
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
}

// ---------------------------------------------------------------- 本地服务

#[derive(Clone)]
struct ReqLog {
    path: String,
    at: Instant,
}

struct Loopback {
    base: String,
    port: u16,
    log: Arc<Mutex<Vec<ReqLog>>>,
    task: tokio::task::JoinHandle<()>,
}

impl Loopback {
    /// 某个路径的请求最早一次是何时到的（弹出的标签页多久才发出主文档请求）。
    fn first_seen(&self, path: &str) -> Option<Instant> {
        self.log
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .iter()
            .find(|r| r.path == path)
            .map(|r| r.at)
    }
}

fn respond(status: &str, ctype: &str, extra: &[(&str, &str)], body: &[u8]) -> Vec<u8> {
    let mut out = format!(
        "HTTP/1.1 {status}\r\nContent-Type: {ctype}\r\nContent-Length: {}\r\nCache-Control: no-store\r\nConnection: close\r\n",
        body.len()
    );
    for (k, v) in extra {
        out.push_str(&format!("{k}: {v}\r\n"));
    }
    out.push_str("\r\n");
    let mut bytes = out.into_bytes();
    bytes.extend_from_slice(body);
    bytes
}

const PAGE_JS: &str = r#"window.go = (path) => { const p = fetch(path); p.catch(() => {}); return p.then(() => true); };"#;

/// 五个早期请求的路径（不带开头的斜杠，和 `url_path` 的口径一致）。
const EARLY_PATHS: [&str; 5] = ["early", "early-js", "early-css", "early-img", "early-api"];

/// 「头几毫秒」页面：主文档 + 解析器立刻发现的三类子资源 + 内联脚本同步发出的 fetch。
fn early_html(tag: &str) -> String {
    format!(
        "<!doctype html><html><head><link rel=\"stylesheet\" href=\"/early-css?t={tag}\"><script src=\"/early-js?t={tag}\"></script></head><body><img src=\"/early-img?t={tag}\"><script>fetch('/early-api?t={tag}');</script></body></html>"
    )
}

async fn serve(mut sock: tokio::net::TcpStream, log: Arc<Mutex<Vec<ReqLog>>>) {
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    let mut buf = Vec::new();
    let mut chunk = [0u8; 16 * 1024];
    let head_end = loop {
        let n = match tokio::time::timeout(Duration::from_secs(5), sock.read(&mut chunk)).await {
            Ok(Ok(0)) | Ok(Err(_)) | Err(_) => return,
            Ok(Ok(n)) => n,
        };
        buf.extend_from_slice(&chunk[..n]);
        if let Some(i) = buf.windows(4).position(|w| w == b"\r\n\r\n") {
            break i + 4;
        }
        if buf.len() > 256 * 1024 {
            return;
        }
    };
    let head = String::from_utf8_lossy(&buf[..head_end]).to_string();
    let content_length: usize = head
        .lines()
        .find_map(|l| {
            let (k, v) = l.split_once(':')?;
            k.trim().eq_ignore_ascii_case("content-length").then(|| v.trim().parse().ok())?
        })
        .unwrap_or(0);
    while buf.len() < head_end + content_length {
        let n = match tokio::time::timeout(Duration::from_secs(5), sock.read(&mut chunk)).await {
            Ok(Ok(0)) | Ok(Err(_)) | Err(_) => return,
            Ok(Ok(n)) => n,
        };
        buf.extend_from_slice(&chunk[..n]);
    }
    let mut lines = head.lines();
    let first = lines.next().unwrap_or("");
    let path = first.split_whitespace().nth(1).unwrap_or("").to_string();
    eprintln!("  [loopback] {}", &path[..path.len().min(70)]);
    log.lock().unwrap_or_else(|p| p.into_inner()).push(ReqLog { path: path.clone(), at: Instant::now() });

    let only = path.split('?').next().unwrap_or("").to_string();
    let out = match only.as_str() {
        "/page" => respond(
            "200 OK",
            "text/html; charset=utf-8",
            &[],
            format!(
                "<!doctype html><title>nav</title><p>start</p><a id=\"blank\" target=\"_blank\" href=\"#\">go</a><script>{PAGE_JS}</script>"
            )
            .as_bytes(),
        ),
        "/early" => respond("200 OK", "text/html; charset=utf-8", &[], early_html(&path).as_bytes()),
        "/early-js" => respond("200 OK", "application/javascript", &[], b"// early"),
        "/early-css" => respond("200 OK", "text/css", &[], b"body{margin:0}"),
        "/early-img" => respond(
            "200 OK",
            "image/gif",
            &[],
            b"GIF89a\x01\x00\x01\x00\x80\x00\x00\x00\x00\x00\xff\xff\xff!\xf9\x04\x00\x00\x00\x00\x00,\x00\x00\x00\x00\x01\x00\x01\x00\x00\x02\x02D\x01\x00;",
        ),
        "/early-api" => respond("200 OK", "application/json", &[], b"{\"ok\":\"early\"}"),
        "/held" => respond("200 OK", "text/html; charset=utf-8", &[], b"<!doctype html><title>held</title>ok"),
        "/probe" => respond("200 OK", "application/json", &[], b"{\"ok\":true}"),
        // 服务端跳转：302 到「头几毫秒」页面，查询串原样带过去。
        "/redirect" => {
            let query = path.split_once('?').map(|(_, q)| format!("?{q}")).unwrap_or_default();
            respond("302 Found", "text/html", &[("Location", &format!("/early{query}"))], b"")
        }
        _ => respond("404 Not Found", "application/json", &[], b"{\"err\":\"nf\"}"),
    };
    let _ = sock.write_all(&out).await;
    let _ = sock.flush().await;
}

async fn loopback_server() -> Loopback {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.expect("bind");
    let addr = listener.local_addr().expect("addr");
    let log: Arc<Mutex<Vec<ReqLog>>> = Arc::default();
    let sink = log.clone();
    let task = tokio::spawn(async move {
        loop {
            let Ok((stream, _)) = listener.accept().await else { break };
            tokio::spawn(serve(stream, sink.clone()));
        }
    });
    Loopback {
        base: format!("http://127.0.0.1:{}", addr.port()),
        port: addr.port(),
        log,
        task,
    }
}

// ---------------------------------------------------------------- 引擎

fn kill_tree(pid: u32) {
    let _ = std::process::Command::new("taskkill")
        .args(["/PID", &pid.to_string(), "/T", "/F"])
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .status();
}

struct EngineGuard(u32);

impl Drop for EngineGuard {
    fn drop(&mut self) {
        if self.0 != 0 {
            kill_tree(self.0);
        }
    }
}

/// 建一个一次性的配置根目录（settings.json 指向测试用的内核）。
fn prepare_root(engine: &str) -> PathBuf {
    let root: PathBuf =
        std::env::temp_dir().join(format!("forxy-nav-live-{}", uuid::Uuid::new_v4().simple()));
    std::fs::create_dir_all(root.join("profiles")).expect("scratch config root");
    std::fs::write(
        root.join("settings.json"),
        json!({
            "browser_path": engine,
            "first_screen_enabled": false,
            "network_mode": "direct",
            "api_enabled": false,
            "helper_enabled": false,
            "camera_enabled": false,
        })
        .to_string(),
    )
    .expect("write settings");
    forxybrowser_lib::set_config_root_for_test(Some(root.clone()));
    forxybrowser_lib::set_data_root(Some(root.clone()));
    root
}

/// 在配置根下写一份临时 profile 并启动它。
async fn launch_one(template: &str, root: &std::path::Path) -> (String, launch::LaunchOutcome) {
    let id = uuid::Uuid::new_v4().to_string();
    let mut cfg: Value =
        serde_json::from_str(&std::fs::read_to_string(template).expect("read template")).expect("parse template");
    let meta = cfg.as_object_mut().expect("template object").entry("_meta").or_insert_with(|| json!({}));
    meta["id"] = json!(id);
    meta["temporary"] = json!(true);
    meta["network"] = json!("direct");
    meta["project_id"] = Value::Null;
    meta["proxy_id"] = Value::Null;
    if let Some(map) = meta.as_object_mut() {
        map.remove("inline_proxy");
    }
    std::fs::write(
        root.join("profiles").join(format!("{id}.json")),
        serde_json::to_string_pretty(&cfg).expect("serialize profile"),
    )
    .expect("write profile");
    let outcome = launch::launch_profile_opts(
        &id,
        true,
        true,
        launch::LaunchOptions { first_screen: Some(false) },
    )
    .await
    .expect("launch temporary profile");
    assert!(outcome.cdp.is_some(), "临时窗口必须带 CDP 起来");
    (id, outcome)
}

async fn cleanup(root: &std::path::Path, id: &str, pid: u32, probe: &Loopback) {
    packet_capture::stop_worker(id);
    forxybrowser_lib::fetch_intercept::stop_worker(id);
    kill_tree(pid);
    probe.task.abort();
    tokio::time::sleep(Duration::from_millis(800)).await;
    forxybrowser_lib::set_data_root(None);
    forxybrowser_lib::set_config_root_for_test(None);
    for _ in 0..20 {
        if std::fs::remove_dir_all(root).is_ok() {
            return;
        }
        tokio::time::sleep(Duration::from_millis(250)).await;
    }
}

// ---------------------------------------------------------------- CDP / 抓包小工具

async fn connect(outcome: &launch::LaunchOutcome) -> CdpConn {
    let endpoint = outcome.cdp.as_ref().expect("cdp endpoint").web_socket_debugger_url.clone();
    CdpConn::open(&endpoint, Timeout::After(Duration::from_secs(10)))
        .await
        .expect("connect the launched engine")
}

async fn attach(conn: &CdpConn, target: &str) -> String {
    let attached = conn
        .handle()
        .call(None, "Target.attachToTarget", json!({ "targetId": target, "flatten": true }))
        .await
        .unwrap_or_else(|e| panic!("attach {target}: {e}"));
    attached["sessionId"].as_str().expect("sessionId").to_string()
}

async fn evaluate(conn: &CdpConn, session: &str, expression: &str) -> Value {
    conn.handle()
        .call(
            Some(session),
            "Runtime.evaluate",
            json!({ "expression": expression, "returnByValue": true, "awaitPromise": true }),
        )
        .await
        .map(|o| o["result"]["value"].clone())
        .unwrap_or(Value::Null)
}

async fn close_tab(conn: &CdpConn, target: &str) {
    let _ = conn.handle().call(None, "Target.closeTarget", json!({ "targetId": target })).await;
}

/// 等起点页就绪（加载完、`window.go` 可用）。
async fn wait_page_script(conn: &CdpConn, session: &str) -> Res<()> {
    let deadline = Instant::now() + Duration::from_secs(10);
    loop {
        if evaluate(conn, session, "document.readyState === 'complete' && typeof window.go === 'function'").await
            == json!(true)
        {
            return Ok(());
        }
        if Instant::now() >= deadline {
            return Err("起点页 10 秒内没就绪".into());
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
}

/// 等标签页跳到地址以 `suffix` 结尾、并且加载完。
async fn wait_url_and_load(conn: &CdpConn, session: &str, suffix: &str) -> Res<()> {
    let deadline = Instant::now() + Duration::from_secs(12);
    loop {
        let state = evaluate(conn, session, "JSON.stringify([location.href, document.readyState])").await;
        if let Some(s) = state.as_str() {
            if let Ok(v) = serde_json::from_str::<Value>(s) {
                if v[0].as_str().is_some_and(|u| u.ends_with(suffix)) && v[1] == json!("complete") {
                    return Ok(());
                }
            }
        }
        if Instant::now() >= deadline {
            return Err(format!("12 秒内没有跳到 …{suffix} 并加载完（当前 {state}）"));
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
}

fn rows(id: &str) -> Vec<Value> {
    packet_capture::list(id, Some(500), None, None, None, None)["packets"]
        .as_array()
        .cloned()
        .unwrap_or_default()
}

/// URL 的路径（不带开头的斜杠、不带查询串）：`http://h/early-css?t=…` → `early-css`。
fn url_path(p: &Value) -> String {
    p["url"]
        .as_str()
        .unwrap_or("")
        .splitn(4, '/')
        .nth(3)
        .unwrap_or("")
        .split('?')
        .next()
        .unwrap_or("")
        .to_string()
}

/// 抓包列表里和 `tag` 这次跳转有关的记录：五个早期请求各有没有、主文档记录、302 那一跳。
fn seen_for(id: &str, tag: &str) -> (usize, Vec<String>, Option<Value>, Option<Value>) {
    let all = rows(id);
    let mine: Vec<Value> = all
        .iter()
        .filter(|p| p["url"].as_str().is_some_and(|u| u.contains(&format!("t={tag}"))))
        .cloned()
        .collect();
    let paths: Vec<String> = mine.iter().map(url_path).collect();
    let seen: Vec<String> = EARLY_PATHS
        .iter()
        .filter(|p| paths.iter().any(|x| x.as_str() == **p))
        .map(|p| p.to_string())
        .collect();
    let doc = mine
        .iter()
        .find(|p| url_path(p) == "early" && p["type"] == json!("Document"))
        .cloned();
    let hop = mine.iter().find(|p| url_path(p) == "redirect").cloned();
    (mine.len(), seen, doc, hop)
}

async fn wait_cdp(id: &str) -> Res<()> {
    wait_until("采集 worker 建连", Duration::from_secs(15), || {
        packet_capture::status(id)["stats"]["cdp"].is_object().then_some(())
    })
    .await
}

/// 确认采集 worker 在这个标签页上能看到请求：从页面发一个小请求，直到它出现在列表里。
async fn wait_capture_live(id: &str, conn: &CdpConn, session: &str, tag: &str) -> Res<()> {
    wait_page_script(conn, session).await?;
    let deadline = Instant::now() + Duration::from_secs(15);
    let mut n = 0u32;
    while Instant::now() < deadline {
        n += 1;
        let marker = format!("/probe?tag={tag}&n={n}");
        let _ = evaluate(conn, session, &format!("window.go('{marker}')")).await;
        let got = tokio::time::timeout(Duration::from_millis(1500), async {
            loop {
                if rows(id).iter().any(|p| p["url"].as_str().is_some_and(|u| u.ends_with(&marker))) {
                    return true;
                }
                tokio::time::sleep(Duration::from_millis(50)).await;
            }
        })
        .await;
        if got.unwrap_or(false) {
            return Ok(());
        }
    }
    Err(format!("采集 worker 15 秒内没有在当前标签页上看到请求（tag={tag}）"))
}

/// 在 `session` 上发 `Page.navigate`（等同地址栏输入），等地址以 `suffix` 结尾且加载完。
async fn goto(conn: &CdpConn, session: &str, url: &str, suffix: &str) -> Res<()> {
    conn.handle()
        .call(Some(session), "Page.navigate", json!({ "url": url }))
        .await
        .map_err(|e| format!("Page.navigate {url}：{e}"))?;
    wait_url_and_load(conn, session, suffix).await
}

/// 一次「同标签页跳转」：先回到起点页，按 `how` 跳到 `target_url`，看抓包结果。
async fn nav_case(
    id: &str,
    conn: &CdpConn,
    session: &str,
    page_url: &str,
    target_url: &str,
    tag: &str,
    how: &str,
    expect_hop: bool,
) -> Res<Vec<String>> {
    goto(conn, session, page_url, "t=start").await.map_err(|e| format!("回到起点页：{e}"))?;
    wait_capture_live(id, conn, session, tag).await?;
    let t0 = Instant::now();
    match how {
        "navigate" => goto(conn, session, target_url, &format!("t={tag}")).await?,
        _ => {
            evaluate(conn, session, &format!("location.href = {}", json!(target_url))).await;
            wait_url_and_load(conn, session, &format!("t={tag}")).await?;
        }
    }
    tokio::time::sleep(Duration::from_millis(900)).await;
    let (total, seen, doc, hop) = seen_for(id, tag);
    let doc_status = doc.as_ref().map(|d| format!("{} / pending={}", d["status"], d["pending"])).unwrap_or_else(|| "没有主文档记录".into());
    let hop_status = hop.as_ref().map(|h| format!("{} / error={}", h["status"], h["error"])).unwrap_or_else(|| "没有 302 那一跳的记录".into());
    let line = format!(
        "跳转后 {:?} 加载完；相关记录 {total} 条；早期请求抓到 {}/5 {:?}；主文档：{}；302 那一跳：{}",
        t0.elapsed(),
        seen.len(),
        seen,
        doc_status,
        hop_status
    );
    eprintln!("  [{tag}] {line}");
    let mut problems = Vec::new();
    if seen.len() != EARLY_PATHS.len() {
        problems.push(format!("早期请求只抓到 {} 个：{:?}", seen.len(), seen));
    }
    match &doc {
        Some(d) if d["status"] == json!(200) && d["pending"] != json!(true) => {}
        Some(d) => problems.push(format!("主文档记录不对：{d}")),
        None => problems.push("没有主文档记录".into()),
    }
    if expect_hop {
        match &hop {
            Some(h) if h["status"] == json!(302) => {}
            Some(h) => problems.push(format!("302 那一跳的记录不对：{h}")),
            None => problems.push("没有 302 那一跳的记录".into()),
        }
    }
    if problems.is_empty() {
        Ok(vec![line])
    } else {
        Err(format!("{line}；问题：{}", problems.join("；")))
    }
}

/// 对照：网页自己弹出的新标签页。`how` = `open`（`window.open`）或 `link`（点
/// `target="_blank"` 的链接）。返回（早期请求抓到几个，主文档有没有抓到，一行实况）。
/// 让页面弹出 `url` 的三种方式，返回要点发的 CDP 命令：`open`（`window.open`）、
/// `link`（脚本点 `target="_blank"` 的链接）、`real`（真实鼠标事件按下、松开，等同
/// 用户点击）。前两种带 userGesture：没有用户手势的 window.open / 链接点击会被
/// 弹窗拦截器拦掉。
///
/// 注意主文档若被拦着，`Runtime.evaluate` / `Input.*` 的回包也可能被扣住，
/// 调用方别把它们当同步指令等。
async fn click_commands(
    conn: &CdpConn,
    session: &str,
    how: &str,
    url: &str,
) -> Res<Vec<(&'static str, Value)>> {
    Ok(match how {
        "real" => {
            let rect = evaluate(
                conn,
                session,
                &format!(
                    "document.getElementById('blank').href = {}; JSON.stringify(document.getElementById('blank').getBoundingClientRect())",
                    json!(url)
                ),
            )
            .await;
            let r: Value = rect.as_str().and_then(|s| serde_json::from_str(s).ok()).unwrap_or(Value::Null);
            let x = r["x"].as_f64().unwrap_or(0.0) + r["width"].as_f64().unwrap_or(0.0) / 2.0;
            let y = r["y"].as_f64().unwrap_or(0.0) + r["height"].as_f64().unwrap_or(0.0) / 2.0;
            vec![
                ("Input.dispatchMouseEvent", json!({ "type": "mouseMoved", "x": x, "y": y })),
                (
                    "Input.dispatchMouseEvent",
                    json!({ "type": "mousePressed", "x": x, "y": y, "button": "left", "clickCount": 1 }),
                ),
                (
                    "Input.dispatchMouseEvent",
                    json!({ "type": "mouseReleased", "x": x, "y": y, "button": "left", "clickCount": 1 }),
                ),
            ]
        }
        "link" => vec![(
            "Runtime.evaluate",
            json!({
                "expression": format!(
                    "document.getElementById('blank').href = {}; document.getElementById('blank').click();",
                    json!(url)
                ),
                "userGesture": true
            }),
        )],
        _ => vec![(
            "Runtime.evaluate",
            json!({ "expression": format!("window.open({}, '_blank')", json!(url)), "userGesture": true }),
        )],
    })
}

/// 一次弹出的结果。
struct Popup {
    /// 早期请求抓到几个（满额 5）。
    seen: usize,
    /// 主文档记录的状态码。
    doc: Option<String>,
    /// 还卡在「进行中」的记录数。
    stuck: usize,
    /// 记成失败的记录数。
    errored: usize,
    /// 点完到主文档请求到达服务器。
    wait: Option<Duration>,
    line: String,
}

/// 让页面弹出一个新标签页（`how` 见 [`click_commands`]），看这个标签页从头抓到没有、
/// 多久才发出主文档请求。
async fn popup_case(
    id: &str,
    conn: &CdpConn,
    session: &str,
    base: &str,
    probe: &Loopback,
    tag: &str,
    how: &str,
) -> Res<Popup> {
    goto(conn, session, &format!("{base}/page?t=start"), "t=start").await?;
    wait_page_script(conn, session).await?;
    let url = format!("{base}/early?t={tag}");
    let clicks = click_commands(conn, session, how, &url).await?;
    // 点击指令连着发、不等回包：按下和放行之间不该有间隔，回包也不是这里要考察的东西。
    // 回包只拿来记一笔「引擎多久处理完点击指令」；卡着不回也不打断 —— 弹出的标签页靠
    // Target.getTargets 找，弹出快不快以服务器看到主文档请求的时刻算。
    let t_click = Instant::now();
    let mut replies = Vec::new();
    for (method, params) in clicks {
        let handle = conn.handle();
        let session = session.to_string();
        replies.push(tokio::spawn(async move {
            let res = handle.call(Some(&session), method, params).await;
            (method, t_click.elapsed(), res.map(|_| ()).map_err(|e| e.to_string()))
        }));
    }
    let popped = tokio::time::timeout(Duration::from_secs(10), async {
        loop {
            let targets = conn.handle().call(None, "Target.getTargets", json!({})).await.unwrap_or(Value::Null);
            if let Some(list) = targets["targetInfos"].as_array() {
                if let Some(t) = list.iter().find(|t| {
                    t["url"].as_str().is_some_and(|u| u.contains(&format!("t={tag}"))) && t["type"].as_str() == Some("page")
                }) {
                    break t["targetId"].as_str().map(str::to_string);
                }
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
    })
    .await;
    let popped = match popped {
        Ok(Some(t)) => t,
        _ => return Err(format!("{how}：10 秒内没看到弹出的新标签页")),
    };
    let popped_session = attach(conn, &popped).await;
    wait_url_and_load(conn, &popped_session, &format!("t={tag}")).await?;
    // 等够「渲染进程侧没看见」的记录超时收尾（状态得知后 2 秒 + tick）。
    tokio::time::sleep(Duration::from_millis(3300)).await;
    let (total, seen, doc, _) = seen_for(id, tag);
    let mine: Vec<Value> = rows(id)
        .into_iter()
        .filter(|p| p["url"].as_str().is_some_and(|u| u.contains(&format!("t={tag}"))))
        .collect();
    let stuck = mine.iter().filter(|p| p["pending"].as_bool().unwrap_or(false)).count();
    let errored = mine
        .iter()
        .filter(|p| p["error"].as_str().is_some_and(|e| !e.is_empty()))
        .count();
    let wait = probe
        .first_seen(&format!("/early?t={tag}"))
        .map(|at| at.saturating_duration_since(t_click));
    // 到这里（点完 3 秒多）点击指令早该回包了。回得慢、回得晚的只记进结果，不算不合格：
    // 弹出慢不慢已经由上面的等待时间衡量，这里只留下「引擎当时卡没卡」的线索。
    let deadline = tokio::time::Instant::now() + Duration::from_millis(500);
    let mut late = Vec::new();
    for r in replies {
        match tokio::time::timeout_at(deadline, r).await {
            Ok(Ok((method, took, Err(e)))) => late.push(format!("{method} 失败（{took:?}）：{e}")),
            Ok(Ok((method, took, Ok(())))) if took > Duration::from_millis(300) => {
                late.push(format!("{method} {took:?} 才回包"))
            }
            Ok(Err(_)) => late.push("点击指令的任务异常结束".to_string()),
            Err(_) => late.push(format!("点击指令点完 {:?} 还没回包", t_click.elapsed())),
            _ => {}
        }
    }
    close_tab(conn, &popped).await;
    let doc = doc.as_ref().map(|d| d["status"].to_string());
    let mut line = format!(
        "{how}：相关记录 {total} 条；早期请求抓到 {} 个；主文档记录：{}；进行中 {stuck} 条；失败 {errored} 条；点完 {:?} 主文档请求才发出",
        seen.len(),
        doc.as_deref().unwrap_or("没有"),
        wait.map(|d| format!("{d:?}")).unwrap_or_else(|| "（服务器没收到）".into())
    );
    if !late.is_empty() {
        line.push_str(&format!("；注：{}", late.join("，")));
    }
    eprintln!("  [{tag}] {line}");
    Ok(Popup { seen: seen.len(), doc, stuck, errored, wait, line })
}

// ---------------------------------------------------------------- 主流程

#[tokio::test]
#[ignore = "需要真实引擎：设置 FORXY_LIVE_ENGINE 与 FORXY_LIVE_TEMPLATE"]
async fn same_tab_navigation_is_captured_from_the_start() {
    let engine = std::env::var("FORXY_LIVE_ENGINE").expect("FORXY_LIVE_ENGINE");
    let template = std::env::var("FORXY_LIVE_TEMPLATE").expect("FORXY_LIVE_TEMPLATE");
    let probe = loopback_server().await;
    let base = probe.base.clone();
    // 第二个源：同一个服务、换个主机名 —— 跨站跳转会换渲染进程。
    let cross = format!("http://localhost:{}", probe.port);
    let root = prepare_root(&engine);
    let (id, outcome) = launch_one(&template, &root).await;
    let _guard = EngineGuard(outcome.pid);
    let conn = connect(&outcome).await;

    packet_capture::configure(
        &id,
        &PacketCapturePatch { enabled: Some(true), body_capture: Some(true), persist: Some(false), ..Default::default() },
    )
    .expect("enable capture");
    wait_cdp(&id).await.expect("capture worker");
    tokio::time::sleep(Duration::from_millis(1500)).await;
    packet_capture::clear(&id);
    let mut report: Vec<(&str, Res<Vec<String>>)> = Vec::new();

    // N0：应用自己的「打开网址并等加载」（`cdp_min::navigate`，wait_load = true —— 脚本的
    // 打开网址步骤、AI 导航、工作流跳转节点都这么调）在刚启动、没注册过初始化脚本的
    // profile 上能不能用。它等的是 `Page.loadEventFired`，而这个事件只在会话上开过
    // Page 域才会发。
    let mut n0 = Vec::new();
    let t0 = Instant::now();
    match cdp_min::navigate(&id, &format!("{base}/page?t=n0a"), true).await {
        Ok(v) => n0.push(format!("刚启动就调：成功（{:?}）{v}", t0.elapsed())),
        Err(e) => n0.push(format!("刚启动就调：失败（{:?}）{e}", t0.elapsed())),
    }
    let _ = cdp_min::page_command(&id, "Page.enable", json!({})).await;
    let t1 = Instant::now();
    match cdp_min::navigate(&id, &format!("{base}/page?t=n0b"), true).await {
        Ok(v) => n0.push(format!("手动开过 Page 域再调：成功（{:?}）{v}", t1.elapsed())),
        Err(e) => n0.push(format!("手动开过 Page 域再调：失败（{:?}）{e}", t1.elapsed())),
    }
    // 修好之后第一次就该直接成功：失败或明显拖时间都算问题。
    if n0[0].contains("失败") || t0.elapsed() > Duration::from_secs(5) {
        report.push(("N0 应用内 navigate 等加载（刚启动的 profile）", Err(n0.join("；"))));
    } else {
        report.push(("N0 应用内 navigate 等加载（刚启动的 profile）", Ok(n0)));
    }

    let page_url = format!("{base}/page?t=start");
    let opened = cdp_min::open_tab(&id, &page_url).await.expect("open start tab");
    let target = opened.as_str().expect("targetId").to_string();
    let session = attach(&conn, &target).await;
    cdp_min::switch_tab(&id, &target).await.expect("switch_tab");

    report.push((
        "N1 地址栏 / 应用内跳转（同一个标签页）",
        nav_case(&id, &conn, &session, &page_url, &format!("{base}/early?t=nav-1"), "nav-1", "navigate", false).await,
    ));
    report.push((
        "N2 页面内点链接（location.href）",
        nav_case(&id, &conn, &session, &page_url, &format!("{base}/early?t=nav-2"), "nav-2", "href", false).await,
    ));
    report.push((
        "N3 服务端 302 跳转",
        nav_case(&id, &conn, &session, &page_url, &format!("{base}/redirect?t=nav-3"), "nav-3", "navigate", true).await,
    ));
    report.push((
        "N4 跨站跳转（127.0.0.1 → localhost，换渲染进程）",
        nav_case(&id, &conn, &session, &page_url, &format!("{cross}/early?t=nav-4"), "nav-4", "navigate", false).await,
    ));
    // N5：网页自己弹出的新标签页（window.open / 脚本点链接 / 真实鼠标点击轮换，共 12 次）。
    // 每次 6 个请求（主文档 + 5 个早期请求）都得有记录，没有一条卡在「进行中」或记成
    // 失败，主文档请求必须在 POPUP_BUDGET 内发出。
    let mut pop_lines: Vec<String> = Vec::new();
    let ways = ["open", "link", "real"];
    for n in 1..=12u32 {
        let how = ways[((n - 1) % 3) as usize];
        let tag = format!("pop-{n}");
        let got = match popup_case(&id, &conn, &session, &base, &probe, &tag, how).await {
            Ok(p) => p,
            Err(e) => {
                pop_lines.push(format!("{tag} {how}：{e}"));
                continue;
            }
        };
        let mut problems = Vec::new();
        if got.seen != 5 {
            problems.push(format!("早期请求只抓到 {}/5", got.seen));
        }
        if got.doc.as_deref() != Some("200") {
            problems.push(format!("主文档记录：{}", got.doc.as_deref().unwrap_or("没有")));
        }
        if got.stuck > 0 || got.errored > 0 {
            problems.push(format!("进行中 {} 条、失败 {} 条", got.stuck, got.errored));
        }
        match got.wait {
            Some(w) if w <= POPUP_BUDGET => {}
            Some(w) => problems.push(format!("点完 {w:?} 主文档请求才发出（上限 {POPUP_BUDGET:?}）")),
            None => problems.push("服务器一直没收到主文档请求".to_string()),
        }
        if problems.is_empty() {
            pop_lines.push(got.line);
        } else {
            pop_lines.push(format!("{tag} {}；问题：{}", got.line, problems.join("；")));
        }
    }
    let bad = pop_lines.iter().filter(|l| l.contains("问题：") || l.contains("：10 秒内")).count();
    pop_lines.insert(0, format!("12 次弹出，不合格 {bad} 次"));
    report.push((
        "N5 网页弹出的新标签页（window.open / 脚本点击 / 真实点击）",
        if bad == 0 { Ok(pop_lines) } else { Err(pop_lines.join("\n  ")) },
    ));

    cleanup(&root, &id, outcome.pid, &probe).await;

    let mut failed: Vec<&str> = Vec::new();
    for (name, result) in &report {
        match result {
            Ok(lines) => {
                eprintln!("== {name}");
                for l in lines {
                    eprintln!("  ✔ {l}");
                }
            }
            Err(e) => {
                eprintln!("== {name}\n  ✘ {e}");
                failed.push(name);
            }
        }
    }
    assert!(failed.is_empty(), "未通过：{failed:?}");
}

/// 兜网的安全前提：撤网（`Fetch.disable`）时，引擎会把还暂停着的请求自己放走。
/// 兜网的所有兜底（丢事件 / 放行任务出事 / 开太久）都压在这一条上，所以直接验证：
/// 拦下主文档不放，400ms 后撤网，页面必须自己加载完。
#[tokio::test]
#[ignore = "需要真实引擎：设置 FORXY_LIVE_ENGINE 与 FORXY_LIVE_TEMPLATE"]
async fn fetch_disable_releases_a_paused_request() {
    let engine = std::env::var("FORXY_LIVE_ENGINE").expect("FORXY_LIVE_ENGINE");
    let template = std::env::var("FORXY_LIVE_TEMPLATE").expect("FORXY_LIVE_TEMPLATE");
    let probe = loopback_server().await;
    let root = prepare_root(&engine);
    let (id, outcome) = launch_one(&template, &root).await;
    let _guard = EngineGuard(outcome.pid);
    let conn = connect(&outcome).await;

    let opened = cdp_min::open_tab(&id, &format!("{}/page?t=start", probe.base)).await.expect("open tab");
    let target = opened.as_str().expect("targetId").to_string();
    let session = attach(&conn, &target).await;
    let handle = conn.handle();
    // 订阅要早于导航；拦下所有文档请求。
    let mut stream = handle.subscribe();
    handle
        .call(
            Some(&session),
            "Fetch.enable",
            json!({ "patterns": [{ "urlPattern": "*/held*", "resourceType": "Document" }] }),
        )
        .await
        .expect("Fetch.enable");
    // 主文档被拦着的时候 `Page.navigate` 不回包（引擎等请求放行之后才回），所以
    // 不在这里等它 —— 这也正是「放行必须快」的原因。
    let t0 = Instant::now();
    let _nav = {
        let (h, s) = (handle.clone(), session.clone());
        let url = format!("{}/held?t=1", probe.base);
        tokio::spawn(async move { h.call(Some(&s), "Page.navigate", json!({ "url": url })).await })
    };
    let paused = tokio::time::timeout(Duration::from_secs(10), async {
        loop {
            match stream.recv().await {
                Ok(ev) if ev["method"] == "Fetch.requestPaused" => {
                    break ev["params"]["requestId"].as_str().unwrap_or("").to_string();
                }
                Ok(_) => continue,
                Err(_) => break String::new(),
            }
        }
    })
    .await
    .expect("10 秒内没有 requestPaused");
    assert!(!paused.is_empty(), "requestPaused 没带 requestId");
    eprintln!("  [held] +{:?} 请求被拦下（{}），不放行", t0.elapsed(), &paused[..paused.len().min(24)]);
    // 这期间不能在这个会话上 evaluate（导航挂着时它也不回包），只等。
    tokio::time::sleep(Duration::from_millis(400)).await;
    handle.call(Some(&session), "Fetch.disable", json!({})).await.expect("Fetch.disable");
    eprintln!("  [held] +{:?} 撤网", t0.elapsed());
    let loaded = wait_url_and_load(&conn, &session, "/held?t=1").await;
    cleanup(&root, &id, outcome.pid, &probe).await;
    assert!(loaded.is_ok(), "撤网之后页面没有自己加载完：{loaded:?}");
    eprintln!("  [held] +{:?} 页面加载完：撤网会放走暂停着的请求 ✔", t0.elapsed());
}

/// 应用自己开的新标签页（预埋）：每一次都从头抓全，而且调用要快。后一条是给兜网
/// 的回归线 —— 给预埋的 about:blank 标签页多 attach 一条会话，`Network.enable` 的回包
/// 会拖过预埋等待的上限（实测 10 次里 7 次），调用就从几十毫秒变成 1.5 秒。
#[tokio::test]
#[ignore = "需要真实引擎：设置 FORXY_LIVE_ENGINE 与 FORXY_LIVE_TEMPLATE"]
async fn open_tab_is_fast_and_captures_from_the_start() {
    let engine = std::env::var("FORXY_LIVE_ENGINE").expect("FORXY_LIVE_ENGINE");
    let template = std::env::var("FORXY_LIVE_TEMPLATE").expect("FORXY_LIVE_TEMPLATE");
    let probe = loopback_server().await;
    let root = prepare_root(&engine);
    let (id, outcome) = launch_one(&template, &root).await;
    let _guard = EngineGuard(outcome.pid);
    let conn = connect(&outcome).await;

    packet_capture::configure(
        &id,
        &PacketCapturePatch { enabled: Some(true), body_capture: Some(true), persist: Some(false), ..Default::default() },
    )
    .expect("enable capture");
    wait_cdp(&id).await.expect("capture worker");
    tokio::time::sleep(Duration::from_millis(1500)).await;

    // 刚启动后的第一次可能要等渲染进程冷启动（偶发到过 4 秒），不计；之后每一次都要快。
    let mut rows = Vec::new();
    let mut slow = 0usize;
    let mut incomplete = Vec::new();
    for n in 1..=10u32 {
        let tag = format!("lat-{n}");
        packet_capture::clear(&id);
        let t0 = Instant::now();
        let opened = cdp_min::open_tab(&id, &format!("{}/early?t={tag}", probe.base)).await;
        let took = t0.elapsed();
        let target = match opened {
            Ok(v) => v.as_str().expect("targetId").to_string(),
            Err(e) => {
                incomplete.push(format!("#{n}：open_tab 失败：{e}"));
                continue;
            }
        };
        tokio::time::sleep(Duration::from_millis(1200)).await;
        let (total, seen, doc, _) = seen_for(&id, &tag);
        let doc = doc.as_ref().map(|d| d["status"].to_string());
        rows.push(format!(
            "#{n}：{took:>9.1?}；早期请求 {}/5；主文档 {}；相关记录 {total} 条",
            seen.len(),
            doc.as_deref().unwrap_or("没有"),
        ));
        if n > 1 && took > OPEN_TAB_BUDGET {
            slow += 1;
        }
        if seen.len() != 5 || doc.as_deref() != Some("200") {
            incomplete.push(format!("#{n}：早期请求 {}/5、主文档 {}", seen.len(), doc.as_deref().unwrap_or("没有")));
        }
        close_tab(&conn, &target).await;
        tokio::time::sleep(Duration::from_millis(250)).await;
    }
    cleanup(&root, &id, outcome.pid, &probe).await;
    eprintln!("== 预埋 open_tab × 10");
    for r in &rows {
        eprintln!("  {r}");
    }
    eprintln!("  超过 {OPEN_TAB_BUDGET:?} 的（第 2 次起）：{slow} 次");
    assert!(incomplete.is_empty(), "有标签页没从头抓全：{incomplete:?}");
    assert_eq!(slow, 0, "预埋 open_tab 等满了预埋等待的上限（第 2 次起有 {slow} 次超过 {OPEN_TAB_BUDGET:?}）：{rows:?}");
}
