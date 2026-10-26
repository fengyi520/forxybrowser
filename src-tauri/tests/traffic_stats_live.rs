//! 轻量流量观察者的真实引擎验收。
//!
//! 默认忽略（需要一台装了引擎的机器）。两条测试分别覆盖：
//!
//! 1. `temporary_window_launched_by_the_app_is_observed`：走**应用自己的启动
//!    路径**起一个临时实例（`launch_profile_opts`，与 `POST /profiles/:id/start`
//!    同一条路），验证观察者无需任何人点按钮就会跟上它、把它的请求记进聚合，
//!    并且在窗口关闭（临时实例被删）之后聚合仍然可读。这正是批量注册时
//!    "临时窗口抓不到" 的那条链路。
//! 2. `live_window_traffic_is_observed`：把观察者挂到一个**已经在跑**的窗口上
//!    （CDP 端点由环境变量给出），验证真实引擎上的记账口径。
//!
//! 跑法：
//!
//! ```text
//! set FORXY_TRAFFIC_ENGINE=C:\Users\<you>\AppData\Roaming\forxybrowser\runtime\ShardX-Windows\chrome.exe
//! set FORXY_TRAFFIC_TEMPLATE=C:\Users\<you>\AppData\Roaming\forxybrowser\profiles\<some>.json
//! cargo test --manifest-path src-tauri/Cargo.toml --test traffic_stats_live -- --ignored --nocapture
//! ```
//!
//! 临时实例一律 headless + 独立 scratch 配置根，不碰真实配置目录，也不弹窗口。

use forxybrowser_lib::cdp_conn::{CdpConn, Timeout};
use forxybrowser_lib::{launch, traffic_stats};
use serde_json::{json, Value};
use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

/// 环回服务器：记录它真正服务过的请求行 —— "请求确实发出来了" 的硬证据。
struct Loopback {
    url: String,
    requests: Arc<Mutex<Vec<String>>>,
    task: tokio::task::JoinHandle<()>,
}

impl Loopback {
    fn served(&self, needle: &str) -> bool {
        self.requests
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .iter()
            .any(|line| line.contains(needle))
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
            let body = b"probe-ok";
            let head = format!(
                "HTTP/1.1 200 OK\r\nContent-Type: text/plain\r\nAccess-Control-Allow-Origin: *\r\nContent-Length: {}\r\n\r\n",
                body.len()
            );
            let mut buf = [0u8; 1024];
            if tokio::time::timeout(Duration::from_secs(2), sock.read(&mut buf))
                .await
                .is_ok()
            {
                if let Some(line) = String::from_utf8_lossy(&buf).lines().next() {
                    seen.lock()
                        .unwrap_or_else(|p| p.into_inner())
                        .push(line.to_string());
                }
            }
            let _ = sock.write_all(head.as_bytes()).await;
            let _ = sock.write_all(body).await;
            let _ = sock.flush().await;
        }
    });
    Loopback {
        url: format!("http://127.0.0.1:{}/live-probe", addr.port()),
        requests,
        task,
    }
}

async fn wait_for(mut pred: impl FnMut() -> bool, timeout: Duration) -> bool {
    let deadline = Instant::now() + timeout;
    while Instant::now() < deadline {
        if pred() {
            return true;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    pred()
}

/// 聚合里有没有这条 URL（查询串已脱敏，所以按路径匹配）。
fn observed(pid: &str, path: &str) -> bool {
    traffic_stats::status(pid)["urls"]
        .as_array()
        .map(|rows| {
            rows.iter()
                .any(|r| r["url"].as_str().unwrap_or("").contains(path))
        })
        .unwrap_or(false)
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

/// 在已建好的标签页里 fetch 一个同源路径：请求真的会打到环回服务器，而且是在
/// 观察者已经 enable Network 之后才发出（CDP 不带请求历史，先发就漏）。
async fn fetch_in_tab(conn: &CdpConn, target_id: &str, path: &str) {
    let attached = conn
        .handle()
        .call(
            None,
            "Target.attachToTarget",
            json!({ "targetId": target_id, "flatten": true }),
        )
        .await
        .expect("attach probe tab");
    let session = attached
        .get("sessionId")
        .and_then(|v| v.as_str())
        .expect("probe session")
        .to_string();
    conn.handle()
        .call(
            Some(&session),
            "Runtime.evaluate",
            json!({
                "expression": format!("fetch('{path}').then(r => r.text()).catch(e => 'ERR:' + e)"),
                "returnByValue": true,
            }),
        )
        .await
        .unwrap_or_else(|e| panic!("fetch {path}: {e}"));
}

#[tokio::test]
#[ignore = "需要真实引擎：设置 FORXY_TRAFFIC_ENGINE 与 FORXY_TRAFFIC_TEMPLATE"]
async fn temporary_window_launched_by_the_app_is_observed() {
    let (Ok(engine), Ok(template)) = (
        std::env::var("FORXY_TRAFFIC_ENGINE"),
        std::env::var("FORXY_TRAFFIC_TEMPLATE"),
    ) else {
        eprintln!("FORXY_TRAFFIC_ENGINE / FORXY_TRAFFIC_TEMPLATE 未设置，跳过");
        return;
    };

    let root: PathBuf = std::env::temp_dir().join(format!(
        "forxy-traffic-live-{}",
        uuid::Uuid::new_v4().simple()
    ));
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

    // 临时实例：复用一份真实 profile 的指纹配置，只换 _meta。
    let id = uuid::Uuid::new_v4().to_string();
    let mut cfg: Value =
        serde_json::from_str(&std::fs::read_to_string(&template).expect("read template"))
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

    let probe = loopback_server().await;

    // 应用自己的启动路径：headless + CDP，不弹窗。
    let outcome = launch::launch_profile_opts(
        &id,
        true,
        true,
        launch::LaunchOptions { first_screen: Some(false) },
    )
    .await
    .expect("launch temporary profile");
    let _engine = EngineGuard(outcome.pid);
    assert!(outcome.cdp.is_some(), "临时窗口必须带 CDP 起来");
    assert!(outcome.pid != 0, "启动应返回 pid");

    // 观察者默认跟随：不需要任何人点「采集全部运行环境」。
    assert_eq!(
        traffic_stats::status(&id)["auto_capture_all"],
        json!(true),
        "观察者应默认跟随运行中的环境"
    );
    assert!(
        wait_for(
            || traffic_stats::status(&id)["worker_alive"] == json!(true),
            Duration::from_secs(10)
        )
        .await,
        "临时窗口起来后观察者应自动挂上：{}",
        traffic_stats::status(&id)
    );

    // 一次可确定的请求。headless 下后台标签页的 `Page.navigate` 不回响应，所以用
    // 顶栏导航建标签页（观察者在这一步拿到新 target 并 enable Network），停一下
    // 等 attach 落地，再让页面自己 fetch 另一个路径。
    let endpoint = outcome
        .cdp
        .as_ref()
        .map(|c| c.web_socket_debugger_url.clone())
        .expect("cdp endpoint");
    let conn = CdpConn::open(&endpoint, Timeout::After(Duration::from_secs(10)))
        .await
        .expect("connect the launched engine");
    let created = conn
        .handle()
        .call(
            None,
            "Target.createTarget",
            json!({ "url": probe.url, "background": true }),
        )
        .await
        .expect("create probe tab");
    let target_id = created
        .get("targetId")
        .and_then(|v| v.as_str())
        .expect("targetId")
        .to_string();
    tokio::time::sleep(Duration::from_millis(1500)).await;
    fetch_in_tab(&conn, &target_id, "/live-probe-2").await;

    let counted = wait_for(|| observed(&id, "/live-probe-2"), Duration::from_secs(20)).await;
    let status = traffic_stats::status(&id);
    assert!(
        probe.served("/live-probe-2"),
        "环回服务器应收到页面发出的 /live-probe-2（请求确实发出来了）：{status}"
    );
    assert!(counted, "观察者应记下 /live-probe-2 这条请求：{status}");
    assert!(
        status["totals"]["requests"].as_u64().unwrap_or(0) >= 1,
        "应至少记到一次请求：{status}"
    );

    let _ = conn
        .handle()
        .call(None, "Target.closeTarget", json!({ "targetId": target_id }))
        .await;
    drop(conn);

    // 关掉窗口：临时实例的配置 + user-data-dir 会被清理，聚合必须留下。
    kill_tree(outcome.pid);
    assert!(
        wait_for(
            || traffic_stats::status(&id)["profile_running"] == json!(false),
            Duration::from_secs(20)
        )
        .await,
        "窗口退出后 tracker 条目应消失：{}",
        traffic_stats::status(&id)
    );
    assert!(
        !root.join("profiles").join(format!("{id}.json")).exists(),
        "临时实例关闭后配置应被删除"
    );
    let after = traffic_stats::status(&id);
    assert!(
        after["totals"]["requests"].as_u64().unwrap_or(0) >= 1,
        "关闭后聚合仍应可读（这是临时实例唯一还能看的数据）：{after}"
    );
    assert!(
        traffic_stats::capture_targets().contains(&id),
        "临时实例关闭后仍应能从目标列表里选到它"
    );

    traffic_stats::stop(&id);
    probe.task.abort();
    let _ = std::fs::remove_dir_all(&root);
}

#[tokio::test]
#[ignore = "需要一台正在跑窗口的机器：设置 FORXY_TRAFFIC_WS 指向该窗口的 CDP 端点"]
async fn live_window_traffic_is_observed() {
    let Ok(ws) = std::env::var("FORXY_TRAFFIC_WS") else {
        eprintln!("FORXY_TRAFFIC_WS 未设置，跳过");
        return;
    };
    let pid = "prof-traffic-live";
    traffic_stats::set_cdp_endpoint_for_test(pid, &ws);

    let probe = loopback_server().await;

    // 与面板上「开始当前环境」走的是同一条路径。
    let started = traffic_stats::start(pid).expect("start observer");
    assert_eq!(started["worker_alive"], json!(true));

    // 观察者先挂上去，再制造请求（它 attach 已有的页面 target、enable Network）。
    tokio::time::sleep(Duration::from_millis(800)).await;

    // 后台标签页：不抢目标窗口的活动标签页（自动化可能正在用它）。
    let conn = CdpConn::open(&ws, Timeout::After(Duration::from_secs(10)))
        .await
        .expect("connect live engine");
    let created = conn
        .handle()
        .call(
            None,
            "Target.createTarget",
            json!({ "url": probe.url, "background": true }),
        )
        .await
        .expect("create background tab");
    let target_id = created
        .get("targetId")
        .and_then(|v| v.as_str())
        .expect("targetId")
        .to_string();
    tokio::time::sleep(Duration::from_millis(1500)).await;
    fetch_in_tab(&conn, &target_id, "/live-probe-live").await;

    let counted = wait_for(|| observed(pid, "/live-probe-live"), Duration::from_secs(20)).await;
    let status = traffic_stats::status(pid);
    let served = probe.served("/live-probe-live");

    let _ = conn
        .handle()
        .call(None, "Target.closeTarget", json!({ "targetId": target_id }))
        .await;
    drop(conn);
    traffic_stats::stop(pid);
    traffic_stats::clear_cdp_endpoint_for_test(pid);
    probe.task.abort();

    assert!(served, "环回服务器应收到 /live-probe-live：{status}");
    assert!(counted, "真实引擎上没记到环回请求；当前聚合：{status}");
    eprintln!("观察者记账：/live-probe-live -> {}", status["totals"]);
}
