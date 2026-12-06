//! 新标签页解冻的真机验收（默认忽略：需要一台装了引擎的机器）。
//!
//! 「老标签页正常、新开/新弹出的标签页一直转圈」的根因在拦截 worker：它用
//! `Target.setAutoAttach { waitForDebuggerOnStart: true }` 把新 target 冻在起跑
//! 线上，自己是唯一能放行的人。
//!
//! **标签页怎么开很重要。** 实测（本内核 156）：页面自己打开的标签页
//! （`window.open`，等同点一个 `target=_blank` 的链接）会被真的冻住，直到有人发
//! `Runtime.runIfWaitingForDebugger`；而经 CDP `Target.createTarget` 开出来的虽然
//! 也上报 `waitingForDebugger=true`，主文档请求却在 9ms 内就发出了，不依赖放行。
//! 所以验收以**页面弹出**的标签页为准，`createTarget` 只作补充。
//!
//! 走**应用自己的启动路径**（`launch_profile_opts`，worker 随启动注册并等它
//! ready），再从页面里连开若干标签页，以「环回服务器真的收到了这个标签页的
//! 主文档请求」作为"标签页跑起来了"的硬证据 —— 冻住的标签页一个请求都发不出去。
//!
//! 跑法：
//!
//! ```text
//! set FORXY_LIVE_ENGINE=C:\Users\<you>\AppData\Roaming\forxybrowser\runtime\ShardX-Windows\chrome.exe
//! set FORXY_LIVE_TEMPLATE=C:\Users\<you>\AppData\Roaming\forxybrowser\profiles\<some>.json
//! cargo test --manifest-path src-tauri/Cargo.toml --test new_tab_live -- --ignored --nocapture --test-threads=1
//! ```
//!
//! 临时实例一律 headless + 独立 scratch 配置根/数据根，不碰真实配置目录，也不弹窗口。
//! `--test-threads=1`：几条用例共用进程内的规则表与 worker 注册表，串行才互不串扰。

use forxybrowser_lib::cdp_conn::{CdpConn, Timeout};
use forxybrowser_lib::{cdp_min, detect, fetch_intercept, launch};
use serde_json::{json, Value};
use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

/// 验收线：新标签页从创建到发出主文档请求的上限（见修复方案的验收标准）。
const TAB_BUDGET: Duration = Duration::from_secs(5);
/// 超过这条线就不再等了：再等下去也只是证明"永远不发"。
const FREEZE_DEADLINE: Duration = Duration::from_secs(12);
/// 完整指纹采集（`detect::run`）的验收线。脚本自身最长的一步是 WebRTC 的 1.5s，
/// 正常 2-3s 回话。取 10s 是为了远低于 CDP 的 30s 超时 —— 页面冻住时它要等满那个
/// 超时才报错，用户看到的就是检测页转半分钟圈然后失败。
const FINGERPRINT_BUDGET: Duration = Duration::from_secs(10);

struct Loopback {
    base: String,
    /// (到达时刻, 请求头原文) —— "请求确实发出来了" 的硬证据。
    requests: Arc<Mutex<Vec<(Instant, String)>>>,
    task: tokio::task::JoinHandle<()>,
}

impl Loopback {
    /// `since` 之后第一份含 `needle` 的请求距 `since` 多久到达。
    async fn wait_served(&self, needle: &str, since: Instant, timeout: Duration) -> Option<Duration> {
        let deadline = since + timeout;
        loop {
            let hit = self
                .requests
                .lock()
                .unwrap_or_else(|p| p.into_inner())
                .iter()
                .filter(|(t, head)| *t >= since && head.contains(needle))
                .map(|(t, _)| *t)
                .min();
            if let Some(t) = hit {
                return Some(t.saturating_duration_since(since));
            }
            if Instant::now() >= deadline {
                return None;
            }
            tokio::time::sleep(Duration::from_millis(25)).await;
        }
    }

    fn saw(&self, needle: &str) -> bool {
        self.requests
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .iter()
            .any(|(_, head)| head.to_ascii_lowercase().contains(needle))
    }
}

async fn loopback_server() -> Loopback {
    use tokio::io::{AsyncReadExt, AsyncWriteExt};

    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.expect("bind");
    let addr = listener.local_addr().expect("addr");
    let requests = Arc::new(Mutex::new(Vec::new()));
    let seen = requests.clone();
    let task = tokio::spawn(async move {
        loop {
            let Ok((mut sock, _)) = listener.accept().await else { break };
            let body = b"<!doctype html><title>live</title><p>ok</p>";
            let head = format!(
                "HTTP/1.1 200 OK\r\nContent-Type: text/html\r\nContent-Length: {}\r\nCache-Control: no-store\r\nConnection: close\r\n\r\n",
                body.len()
            );
            let mut buf = [0u8; 4096];
            let n = tokio::time::timeout(Duration::from_secs(2), sock.read(&mut buf))
                .await
                .ok()
                .and_then(|r| r.ok())
                .unwrap_or(0);
            if let Some(head) = String::from_utf8_lossy(&buf[..n]).split("\r\n\r\n").next() {
                seen.lock().unwrap_or_else(|p| p.into_inner()).push((Instant::now(), head.to_string()));
            }
            let _ = sock.write_all(head.as_bytes()).await;
            let _ = sock.write_all(body).await;
            let _ = sock.flush().await;
        }
    });
    Loopback {
        base: format!("http://127.0.0.1:{}", addr.port()),
        requests,
        task,
    }
}

/// `taskkill /T /F`：连同引擎的子进程一起收掉（测试里不等优雅退出）。
fn kill_tree(pid: u32) {
    let _ = std::process::Command::new("taskkill")
        .args(["/PID", &pid.to_string(), "/T", "/F"])
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .status();
}

/// 断言失败时也要收掉引擎：测试 panic 后留一个 headless 浏览器在跑是灾难。
struct EngineGuard(u32);

impl Drop for EngineGuard {
    fn drop(&mut self) {
        if self.0 != 0 {
            kill_tree(self.0);
        }
    }
}

/// (env::var("FORXY_LIVE_ENGINE"), env::var("FORXY_LIVE_TEMPLATE"))，缺一个返回 None。
fn live_env() -> Option<(String, String)> {
    Some((std::env::var("FORXY_LIVE_ENGINE").ok()?, std::env::var("FORXY_LIVE_TEMPLATE").ok()?))
}

/// 走应用自己的启动路径起一个临时实例：headless + CDP，不弹窗。返回
/// (scratch 根, profile id, 启动结果)。
async fn launch_scratch(engine: &str, template: &str) -> (PathBuf, String, launch::LaunchOutcome) {
    let root: PathBuf =
        std::env::temp_dir().join(format!("forxy-newtab-live-{}", uuid::Uuid::new_v4().simple()));
    std::fs::create_dir_all(root.join("profiles")).expect("scratch config root");
    // 明文 settings.json 会被照常读取（vault 只在有 magic 时解密）。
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

    // 临时实例：复用一份真实 profile 的指纹配置，只换 _meta。
    let id = uuid::Uuid::new_v4().to_string();
    let mut cfg: Value =
        serde_json::from_str(&std::fs::read_to_string(template).expect("read template"))
            .expect("parse template");
    let meta = cfg
        .as_object_mut()
        .expect("template object")
        .entry("_meta")
        .or_insert_with(|| json!({}));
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
    assert!(outcome.pid != 0, "启动应返回 pid");
    (root, id, outcome)
}

async fn cleanup(root: PathBuf, id: &str, pid: u32, probe: &Loopback) {
    fetch_intercept::clear_rules(id).ok();
    fetch_intercept::stop_worker(id);
    kill_tree(pid);
    probe.task.abort();
    // 进程跟踪器是异步才发现退出的：等它把 "engine exited" 记进 scratch 日志之后再
    // 还原配置根，否则那一行会写进**真实**的日志目录。
    let deadline = Instant::now() + Duration::from_secs(5);
    while Instant::now() < deadline && !engine_exit_logged(&root, id) {
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    forxybrowser_lib::set_data_root(None);
    forxybrowser_lib::set_config_root_for_test(None);
    // 引擎的子进程释放 user-data-dir 里的句柄要一小会儿：只删一次会剩一地文件。
    for _ in 0..20 {
        if std::fs::remove_dir_all(&root).is_ok() {
            return;
        }
        tokio::time::sleep(Duration::from_millis(250)).await;
    }
    eprintln!("  scratch root {} could not be removed — engine files still locked", root.display());
}

/// scratch 根下的 `logs/app-*.jsonl` 里是否已经有了这个实例的退出记录。
fn engine_exit_logged(root: &std::path::Path, id: &str) -> bool {
    let Ok(entries) = std::fs::read_dir(root.join("logs")) else {
        return false;
    };
    entries
        .filter_map(Result::ok)
        .filter(|e| e.file_name().to_string_lossy().starts_with("app-"))
        .any(|e| {
            std::fs::read_to_string(e.path())
                .map(|t| t.contains("profile engine exited") && t.contains(id))
                .unwrap_or(false)
        })
}

async fn connect(outcome: &launch::LaunchOutcome) -> CdpConn {
    let endpoint = outcome.cdp.as_ref().expect("cdp endpoint").web_socket_debugger_url.clone();
    // 这条连接自带的超时只约束本测试自己的调用（冻住的标签页上 evaluate 会挂）。
    CdpConn::open(&endpoint, Timeout::After(Duration::from_secs(5)))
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

/// 经 CDP 开一个标签页。**这条路不会被 `waitForDebuggerOnStart` 冻住**（见文件头），
/// 只用来放"开标签页的页面"本身。
async fn create_tab(conn: &CdpConn, url: &str) -> String {
    let created = conn
        .handle()
        .call(None, "Target.createTarget", json!({ "url": url, "background": false }))
        .await
        .expect("Target.createTarget");
    created["targetId"].as_str().expect("targetId").to_string()
}

/// 标签页里的 JS 能跑并回话 = 渲染进程没被冻住。
async fn evaluate(conn: &CdpConn, session: &str, expression: &str) -> Result<String, String> {
    let out = conn
        .handle()
        .call(
            Some(session),
            "Runtime.evaluate",
            json!({ "expression": expression, "returnByValue": true }),
        )
        .await
        .map_err(|e| format!("evaluate on session {session}: {e}"))?;
    Ok(out["result"]["value"]
        .as_str()
        .unwrap_or(&out.to_string())
        .to_string())
}

/// "开标签页的页面"：一个已加载完的普通页面，后面的新标签页都从它 `window.open`。
async fn opener_page(conn: &CdpConn, probe: &Loopback) -> String {
    let target = create_tab(conn, &format!("{}/opener", probe.base)).await;
    let session = attach(conn, &target).await;
    for _ in 0..50 {
        if evaluate(conn, &session, "document.readyState").await.as_deref() == Ok("complete") {
            return session;
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    panic!("opener page never finished loading");
}

/// 页面自己打开一个新标签页（等同点一个 `target=_blank` 的链接）。返回开始打开的
/// 时刻。`window.open` 要等弹窗被放行才回包：**回包本身就是"弹窗已解冻"的证据**。
async fn open_tab_from_page(
    conn: &CdpConn,
    opener: &str,
    url: &str,
) -> Result<Instant, String> {
    let started = Instant::now();
    let handle = conn.handle();
    let call = handle.call(
        Some(opener),
        "Runtime.evaluate",
        json!({
            "expression": format!(
                "window.open({}, '_blank') ? 'opened' : 'blocked'",
                serde_json::to_string(url).expect("quote url")
            ),
            "returnByValue": true,
            "userGesture": true,
        }),
    );
    match tokio::time::timeout(FREEZE_DEADLINE, call).await {
        Ok(Ok(_)) => Ok(started),
        // 这条连接自带 5s 调用超时：window.open 要等弹窗被放行才回包，超时即弹窗还冻着。
        Ok(Err(e)) => Err(format!("window.open did not return in time — the popup is still frozen ({e})")),
        Err(_) => Err("window.open did not return — the popup is still frozen".into()),
    }
}

/// 冻住时把现场打出来，并试试**换一条连接手动放行**能不能救活它 —— 能救活就说明
/// worker 自己的放行没送到。
async fn diagnose(conn: &CdpConn, needle: &str, probe: &Loopback) {
    let targets = conn
        .handle()
        .call(None, "Target.getTargets", json!({}))
        .await
        .unwrap_or_else(|e| json!({ "error": e.to_string() }));
    let mut pages = Vec::new();
    for t in targets["targetInfos"].as_array().cloned().unwrap_or_default() {
        eprintln!(
            "  target {} type={} attached={} url={} title={:?}",
            t["targetId"], t["type"], t["attached"], t["url"], t["title"]
        );
        if t["type"] == "page" {
            if let (Some(id), Some(url)) = (t["targetId"].as_str(), t["url"].as_str()) {
                pages.push((id.to_string(), url.to_string()));
            }
        }
    }
    let since = Instant::now();
    let mut resumed = 0;
    for (id, url) in &pages {
        // 只放行还没导航出去的（url 为空）—— 其余的早就在跑了。
        if !url.is_empty() {
            continue;
        }
        let Ok(session) = conn
            .handle()
            .call(None, "Target.attachToTarget", json!({ "targetId": id, "flatten": true }))
            .await
        else {
            continue;
        };
        let session = session["sessionId"].as_str().unwrap_or("").to_string();
        let _ = conn
            .handle()
            .call(Some(&session), "Runtime.runIfWaitingForDebugger", json!({}))
            .await;
        resumed += 1;
    }
    match probe.wait_served(needle, since, Duration::from_secs(5)).await {
        Some(d) => eprintln!(
            "  !! a manual runIfWaitingForDebugger from this test connection unblocked the tab after {d:?} — the worker's own resume never landed"
        ),
        None => eprintln!("  manual runIfWaitingForDebugger on {resumed} parked page(s) did not unblock the tab either"),
    }
}

/// 从页面里连开一串标签页，每个都必须在 `TAB_BUDGET` 内把主文档请求发到环回服务器。
async fn open_tabs_from_page(
    conn: &CdpConn,
    opener: &str,
    probe: &Loopback,
    label: &str,
    from: usize,
    count: usize,
) {
    for i in from..from + count {
        let path = format!("/{label}/tab/{i}");
        let started = match open_tab_from_page(conn, opener, &format!("{}{path}", probe.base)).await {
            Ok(t) => t,
            Err(e) => {
                eprintln!("{label} tab {i}: {e} — frozen");
                diagnose(conn, &path, probe).await;
                panic!("{label} tab {i} is frozen: {e}");
            }
        };
        match probe.wait_served(&path, started, FREEZE_DEADLINE).await {
            Some(d) => {
                eprintln!("  {label} tab {i}: document request after {d:?}");
                assert!(
                    d <= TAB_BUDGET,
                    "{label} tab {i} took {d:?} to start loading (budget {TAB_BUDGET:?})"
                );
            }
            None => {
                eprintln!("{label} tab {i}: window.open returned but the loopback server never saw {path}");
                diagnose(conn, &path, probe).await;
                panic!("{label} tab {i} never sent its document request");
            }
        }
    }
}

/// 指纹检测（`fingerprint_detect`）走的就是这条路：attach 到实例的第一个页面并
/// 求值。这个页面若还冻着，检测页就一直转圈。
async fn initial_tab_answers(id: &str) {
    let t0 = Instant::now();
    let ua = tokio::time::timeout(TAB_BUDGET, cdp_min::evaluate(id, "navigator.userAgent"))
        .await
        .ok()
        .and_then(|r| r.ok())
        .and_then(|v| v.as_str().map(str::to_string));
    eprintln!("  initial tab answered cdp_min::evaluate with {ua:?} after {:?}", t0.elapsed());
    assert!(
        ua.as_deref().is_some_and(|s| !s.is_empty()),
        "the initial tab never answered Runtime.evaluate — the fingerprint check would spin forever"
    );
}

/// 指纹检测页点「开始检测」走的就是 `detect::run`：attach 到实例的第一个页面，跑
/// 完整段采集脚本（canvas / WebGL / 音频 / 字体 / WebRTC / WebGPU …）。带着关键
/// 字段在验收线内回来才算过。
async fn fingerprint_check_answers(id: &str, stage: &str) {
    let t0 = Instant::now();
    let out = tokio::time::timeout(FINGERPRINT_BUDGET, detect::run(id))
        .await
        .unwrap_or_else(|_| {
            panic!("fingerprint check ({stage}) did not return within {FINGERPRINT_BUDGET:?} — the page would keep spinning")
        });
    let out = out.unwrap_or_else(|e| panic!("fingerprint check ({stage}) failed after {:?}: {e}", t0.elapsed()));
    let field = |name: &str| out.get(name).cloned().unwrap_or(Value::Null);
    eprintln!(
        "  fingerprint check ({stage}) returned {} fields after {:?}: userAgent={:?} canvas={:?} webgl={:?}",
        out.as_object().map(|m| m.len()).unwrap_or(0),
        t0.elapsed(),
        field("userAgent"),
        field("canvas"),
        field("webgl"),
    );
    assert!(
        field("userAgent").as_str().is_some_and(|s| !s.is_empty()),
        "fingerprint check ({stage}) came back without a user agent: {out}"
    );
    assert!(
        field("canvas").as_str().is_some_and(|s| !s.is_empty() && !s.starts_with("error")),
        "fingerprint check ({stage}) could not read the canvas: {out}"
    );
}

#[tokio::test]
#[ignore = "需要真实引擎：设置 FORXY_LIVE_ENGINE 与 FORXY_LIVE_TEMPLATE"]
async fn page_opened_tabs_load_while_the_intercept_worker_is_running() {
    let Some((engine, template)) = live_env() else {
        eprintln!("FORXY_LIVE_ENGINE / FORXY_LIVE_TEMPLATE 未设置，跳过");
        return;
    };
    let (root, id, outcome) = launch_scratch(&engine, &template).await;
    let _engine = EngineGuard(outcome.pid);
    let probe = loopback_server().await;

    // 启动路径已经等过 worker ready；这里再确认一次它确实在。
    fetch_intercept::wait_worker_ready(&id, Duration::from_secs(5))
        .await
        .expect("intercept worker should be ready right after launch");

    initial_tab_answers(&id).await;
    // 检测页默认的用法：窗口刚起来就点「开始检测」。
    fingerprint_check_answers(&id, "right after launch").await;
    let conn = connect(&outcome).await;
    let opener = opener_page(&conn, &probe).await;

    open_tabs_from_page(&conn, &opener, &probe, "popup", 0, 10).await;

    // 经 CDP 开的标签页不依赖放行，但同样得能跑。
    for i in 0..3 {
        let path = format!("/cdp/tab/{i}");
        let t0 = Instant::now();
        create_tab(&conn, &format!("{}{path}", probe.base)).await;
        let d = probe
            .wait_served(&path, t0, FREEZE_DEADLINE)
            .await
            .unwrap_or_else(|| panic!("createTarget tab {i} never loaded"));
        assert!(d <= TAB_BUDGET, "createTarget tab {i} took {d:?} to start loading");
    }

    // 没有地址的新标签页（Ctrl+T）与浏览器自己的页面：没有主文档请求可等，
    // 以"页面里的 JS 能回话"为准。
    for url in ["about:blank", "chrome://newtab/", "chrome://version/"] {
        let target = create_tab(&conn, url).await;
        let t0 = Instant::now();
        let session = attach(&conn, &target).await;
        let ready = tokio::time::timeout(TAB_BUDGET, evaluate(&conn, &session, "document.readyState"))
            .await
            .ok()
            .and_then(|r| r.ok());
        eprintln!("  blank tab {url} ({target}) -> readyState {ready:?} after {:?}", t0.elapsed());
        assert!(
            ready.is_some(),
            "new tab {url} ({target}) never answered Runtime.evaluate — its renderer is frozen"
        );
    }

    // 开过一堆标签页之后，检测仍然要及时回话。
    fingerprint_check_answers(&id, "after 16 more tabs").await;

    cleanup(root, &id, outcome.pid, &probe).await;
}

/// worker 重建连接（规则变更 / 事件总线 lag / 心跳失败之后都走这条路）：新连接
/// 重新 setAutoAttach 一遍现存 target。此后新开的标签页同样必须能跑。
#[tokio::test]
#[ignore = "需要真实引擎：设置 FORXY_LIVE_ENGINE 与 FORXY_LIVE_TEMPLATE"]
async fn page_opened_tabs_load_after_the_worker_rebuilds_its_connection() {
    let Some((engine, template)) = live_env() else {
        eprintln!("FORXY_LIVE_ENGINE / FORXY_LIVE_TEMPLATE 未设置，跳过");
        return;
    };
    let (root, id, outcome) = launch_scratch(&engine, &template).await;
    let _engine = EngineGuard(outcome.pid);
    let probe = loopback_server().await;
    let conn = connect(&outcome).await;
    let opener = opener_page(&conn, &probe).await;

    open_tabs_from_page(&conn, &opener, &probe, "before-rebuild", 0, 2).await;

    fetch_intercept::refresh_all_workers();
    fetch_intercept::wait_worker_ready(&id, Duration::from_secs(5))
        .await
        .expect("worker ready again after the rebuild");

    open_tabs_from_page(&conn, &opener, &probe, "after-rebuild", 100, 6).await;
    fingerprint_check_answers(&id, "after the worker rebuilt its connection").await;

    cleanup(root, &id, outcome.pid, &probe).await;
}

/// 新标签页的主文档请求被 Fetch 暂停时的两条路：请求阶段改写后放行、响应阶段
/// 改写后放行。一条 `*` 规则把每个请求（主文档也在内）都拦下来，标签页照样
/// 必须在验收线内开始加载。
#[tokio::test]
#[ignore = "需要真实引擎：设置 FORXY_LIVE_ENGINE 与 FORXY_LIVE_TEMPLATE"]
async fn page_opened_tabs_load_when_a_rule_pauses_their_document_request() {
    let Some((engine, template)) = live_env() else {
        eprintln!("FORXY_LIVE_ENGINE / FORXY_LIVE_TEMPLATE 未设置，跳过");
        return;
    };
    let (root, id, outcome) = launch_scratch(&engine, &template).await;
    let _engine = EngineGuard(outcome.pid);
    let probe = loopback_server().await;
    let conn = connect(&outcome).await;

    fetch_intercept::set_rule(
        &id,
        &fetch_intercept::NetRule {
            id: "live-catch-all".into(),
            url: "*".into(),
            request: Some(fetch_intercept::RequestMod {
                headers: [("x-live-probe".to_string(), "1".to_string())].into_iter().collect(),
                ..Default::default()
            }),
            response: Some(fetch_intercept::ResponseMod {
                headers: [("x-live-rewrite".to_string(), "1".to_string())].into_iter().collect(),
                ..Default::default()
            }),
            ..Default::default()
        },
    )
    .expect("install the catch-all rule");
    // 规则变更会停掉旧 worker 再起一个新的。
    fetch_intercept::wait_worker_ready(&id, Duration::from_secs(5))
        .await
        .expect("worker ready after the rule change");

    let opener = opener_page(&conn, &probe).await;
    open_tabs_from_page(&conn, &opener, &probe, "ruled", 200, 6).await;
    assert!(
        probe.saw("x-live-probe: 1"),
        "the documents should have gone through the request-stage rewrite"
    );

    cleanup(root, &id, outcome.pid, &probe).await;
}
