//! 轻量流量观察者（traffic_stats）的验收测试。
//!
//! 分两层：
//!
//! 1. **环回 CDP 服务器**驱动真实的 worker 代码路径 —— attach 到页面 target、
//!    `Network.enable`、记账一个页面加载（走网络 + 缓存命中 + 失败 + 非页面
//!    target 不记账），以及 `Network.enable` 失败时 worker 不该被打回重连。
//!    环回服务器只认命令名，不模拟真实引擎的时序；真实引擎那条路径由
//!    `traffic_stats_live.rs` 覆盖。
//! 2. 目标列表与生命周期口径：`maybe_spawn_worker` 只在全局采集开关打开时自动
//!    跟上新启动的环境（临时实例也是"新启动的环境"）；停掉 worker 后聚合仍可读
//!    —— 临时实例关闭后配置被删，这份内存聚合就是唯一还能看的东西。

use forxybrowser_lib::traffic_stats;
use serde_json::{json, Value};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};

use futures_util::{SinkExt, StreamExt};
use tokio_tungstenite::tungstenite::Message;

/// 环回 CDP 服务器：只做三件事 —— 回响应、按命令名推事件、记录收到的命令。
///
/// - `Target.setAutoAttach` → 回 `{}`，然后推一个 page target（`S1`）和一个
///   service_worker target（`S2`）的 `Target.attachedToTarget`。
/// - `Network.enable`（`S1`）→ 回 `{}`，然后推一次页面加载：
///   走网络 4096 字节的脚本 + 磁盘缓存命中的样式 + 一条失败请求。
/// - 其余命令回 `{}`。
struct FakeBrowser {
    url: String,
    commands: Arc<std::sync::Mutex<Vec<String>>>,
    connects: Arc<AtomicUsize>,
}

async fn fake_browser() -> FakeBrowser {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.expect("bind loopback");
    let addr = listener.local_addr().expect("addr");
    let commands = Arc::new(std::sync::Mutex::new(Vec::new()));
    let connects = Arc::new(AtomicUsize::new(0));
    let (cmds, conns) = (commands.clone(), connects.clone());

    tokio::spawn(async move {
        loop {
            let Ok((tcp, _)) = listener.accept().await else { break };
            conns.fetch_add(1, Ordering::SeqCst);
            let cmds = cmds.clone();
            tokio::spawn(async move {
                let Ok(mut ws) = tokio_tungstenite::accept_async(tcp).await else { return };
                while let Some(Ok(msg)) = ws.next().await {
                    let Message::Text(text) = msg else { continue };
                    let Ok(v) = serde_json::from_str::<Value>(&text) else { continue };
                    let Some(id) = v.get("id").cloned() else { continue };
                    let method = v.get("method").and_then(Value::as_str).unwrap_or("").to_string();
                    let session = v
                        .get("sessionId")
                        .and_then(Value::as_str)
                        .map(str::to_string);
                    cmds.lock()
                        .unwrap_or_else(|p| p.into_inner())
                        .push(match &session {
                            Some(s) => format!("{method}#{s}"),
                            None => method.clone(),
                        });
                    let mut reply = json!({ "id": id, "result": {} });
                    if let Some(s) = &session {
                        reply["sessionId"] = json!(s);
                    }
                    let _ = ws.send(Message::Text(reply.to_string().into())).await;

                    if method == "Target.setAutoAttach" {
                        for (sid, kind) in [("S1", "page"), ("S2", "service_worker")] {
                            let event = json!({
                                "method": "Target.attachedToTarget",
                                "params": {
                                    "sessionId": sid,
                                    "targetInfo": { "targetId": format!("T-{sid}"), "type": kind },
                                    "waitingForDebugger": false,
                                },
                            });
                            let _ = ws.send(Message::Text(event.to_string().into())).await;
                        }
                    }
                    if method == "Network.enable" && session.as_deref() == Some("S1") {
                        for event in page_load_events(session.as_deref().unwrap_or("S1")) {
                            let _ = ws.send(Message::Text(event.to_string().into())).await;
                        }
                    }
                }
            });
        }
    });

    FakeBrowser { url: format!("ws://{addr}"), commands, connects }
}

/// 一次页面加载的 CDP 事件序列：一个走网络的脚本、一个磁盘缓存命中的样式、
/// 一个 `net::ERR_FAILED` 的请求。
fn page_load_events(session: &str) -> Vec<Value> {
    vec![
        json!({
            "method": "Network.requestWillBeSent",
            "sessionId": session,
            "params": {
                "requestId": "R1",
                "type": "Script",
                "request": {
                    "url": "https://cdn.example.test/app.js?v=build-1",
                    "method": "GET",
                    "headers": { "Content-Length": "0" },
                },
            },
        }),
        json!({
            "method": "Network.responseReceived",
            "sessionId": session,
            "params": {
                "requestId": "R1",
                "response": { "status": 200, "headers": { "Content-Length": "4096" }, "fromDiskCache": false },
            },
        }),
        json!({
            "method": "Network.loadingFinished",
            "sessionId": session,
            "params": { "requestId": "R1", "encodedDataLength": 4096 },
        }),
        json!({
            "method": "Network.requestWillBeSent",
            "sessionId": session,
            "params": {
                "requestId": "R2",
                "type": "Stylesheet",
                "request": { "url": "https://cdn.example.test/app.css?v=build-1", "method": "GET", "headers": {} },
            },
        }),
        json!({
            "method": "Network.requestServedFromCache",
            "sessionId": session,
            "params": { "requestId": "R2" },
        }),
        json!({
            "method": "Network.responseReceived",
            "sessionId": session,
            "params": {
                "requestId": "R2",
                "response": { "status": 200, "headers": { "Content-Length": "2048" }, "fromDiskCache": true },
            },
        }),
        json!({
            "method": "Network.loadingFinished",
            "sessionId": session,
            "params": { "requestId": "R2", "encodedDataLength": 0 },
        }),
        json!({
            "method": "Network.requestWillBeSent",
            "sessionId": session,
            "params": {
                "requestId": "R3",
                "type": "XHR",
                "request": {
                    "url": "https://api.example.test/collect",
                    "method": "POST",
                    "hasPostData": true,
                    "headers": { "Content-Length": "512" },
                },
            },
        }),
        json!({
            "method": "Network.loadingFailed",
            "sessionId": session,
            "params": { "requestId": "R3", "errorText": "net::ERR_FAILED" },
        }),
    ]
}

async fn wait_for(mut pred: impl FnMut() -> bool, timeout: Duration) -> bool {
    let deadline = Instant::now() + timeout;
    while Instant::now() < deadline {
        if pred() {
            return true;
        }
        tokio::time::sleep(Duration::from_millis(25)).await;
    }
    pred()
}

/// 观察者的状态（每个 profile 的 worker、全局采集开关）都是进程级的，而
/// `stop_all()` 会停掉**所有** worker —— 并行跑会互相拆台。与 coherence.rs 里
/// 「独占 data_root 的测试必须串行」同一个理由，这里也串行。
async fn exclusive() -> tokio::sync::MutexGuard<'static, ()> {
    static LOCK: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());
    LOCK.lock().await
}

#[tokio::test]
async fn worker_attaches_to_page_targets_and_counts_network_and_cache() {
    let _guard = exclusive().await;
    let fake = fake_browser().await;
    let pid = format!("prof-traffic-{}", uuid::Uuid::new_v4().simple());
    traffic_stats::set_cdp_endpoint_for_test(&pid, &fake.url);

    let started = traffic_stats::start(&pid).expect("start observer");
    assert_eq!(started["profile_running"], json!(true), "端点存在即可开始采集");
    assert_eq!(started["worker_alive"], json!(true));

    // 启动路径会等这个信号：自动化在 /start 返回后立刻导航，等不到就漏首屏请求。
    traffic_stats::wait_worker_ready(&pid, Duration::from_secs(5))
        .await
        .expect("auto-attach 应在超时内装好");
    // 没有观察者的 profile 不该让启动路径白等。
    let t0 = Instant::now();
    traffic_stats::wait_worker_ready("no-observer-for-this-profile", Duration::from_secs(5))
        .await
        .expect("无观察者时立即返回");
    assert!(t0.elapsed() < Duration::from_secs(1), "无观察者时不该等待");

    let ok = wait_for(
        || traffic_stats::status(&pid)["totals"]["requests"].as_u64().unwrap_or(0) == 3,
        Duration::from_secs(5),
    )
    .await;
    let status = traffic_stats::status(&pid);
    assert!(ok, "worker 未在超时内记账：{status}");

    let totals = &status["totals"];
    assert_eq!(totals["requests"], json!(3));
    assert_eq!(totals["completed_responses"], json!(2));
    assert_eq!(totals["failed_requests"], json!(1));
    assert_eq!(totals["network_responses"], json!(1), "只有走网络的响应计入网络字节");
    assert_eq!(totals["cache_hits"], json!(1));
    assert_eq!(totals["response_bytes"], json!(4096), "缓存命中的 0 字节不进网络口径");
    assert_eq!(totals["estimated_cached_bytes"], json!(2048));
    assert_eq!(totals["request_body_bytes_estimate"], json!(512));
    assert_eq!(totals["request_body_size_unknown_requests"], json!(0));

    // 只给 page target 发 `Network.enable`：service_worker 不该被 enable。
    let commands = fake.commands.lock().unwrap_or_else(|p| p.into_inner()).clone();
    assert!(
        commands.iter().any(|c| c == "Network.enable#S1"),
        "page target 必须被 enable：{commands:?}"
    );
    assert!(
        !commands.iter().any(|c| c == "Network.enable#S2"),
        "非页面 target 不该被 enable：{commands:?}"
    );

    // 查询串已脱敏；查询值不落进快照。
    let rows = status["urls"].as_array().expect("url rows");
    assert_eq!(rows.len(), 3, "三个 URL 各自一行：{rows:?}");
    let script = rows
        .iter()
        .find(|r| r["resource_types"]["Script"].as_u64() == Some(1))
        .expect("script row");
    assert_eq!(script["url"], json!("https://cdn.example.test/app.js?query-redacted"));
    assert!(!status.to_string().contains("build-1"));

    // 停掉之后聚合仍可读（临时实例关闭、配置被删后这是唯一还能看的东西）。
    let stopped = traffic_stats::stop(&pid);
    assert_eq!(stopped["worker_alive"], json!(false));
    assert_eq!(stopped["totals"]["requests"], json!(3));

    // 清空只清数据，不动运行状态。
    let cleared = traffic_stats::clear(&pid);
    assert_eq!(cleared["totals"]["requests"], json!(0));

    traffic_stats::clear_cdp_endpoint_for_test(&pid);
}

#[tokio::test]
async fn network_enable_failure_does_not_tear_down_the_connection() {
    let _guard = exclusive().await;
    // 目标在 attach 与 enable 之间被关掉（自动化开/关标签页很常见）时，CDP 会对
    // `Network.enable` 回错误。旧写法用 `?` 把整个 worker 打回重连 —— 重连期间
    // 所有页面的新请求都不记账。这里断言：连接只建一次，且后续请求照记。
    let fake = failing_enable_browser().await;
    let pid = format!("prof-traffic-{}", uuid::Uuid::new_v4().simple());
    traffic_stats::set_cdp_endpoint_for_test(&pid, &fake.url);

    traffic_stats::start(&pid).expect("start observer");
    let ok = wait_for(
        || traffic_stats::status(&pid)["totals"]["requests"].as_u64().unwrap_or(0) >= 1,
        Duration::from_secs(5),
    )
    .await;
    assert!(ok, "enable 失败后仍应继续收事件：{}", traffic_stats::status(&pid));

    tokio::time::sleep(Duration::from_millis(300)).await;
    assert_eq!(
        fake.connects.load(Ordering::SeqCst),
        1,
        "enable 失败不该触发重连"
    );
    traffic_stats::stop(&pid);
    traffic_stats::clear_cdp_endpoint_for_test(&pid);
}

/// `Network.enable` 回错误，但连接保持；随后仍推一条可记账的请求。
async fn failing_enable_browser() -> FakeBrowser {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.expect("bind loopback");
    let addr = listener.local_addr().expect("addr");
    let commands = Arc::new(std::sync::Mutex::new(Vec::new()));
    let connects = Arc::new(AtomicUsize::new(0));
    let (cmds, conns) = (commands.clone(), connects.clone());

    tokio::spawn(async move {
        let Ok((tcp, _)) = listener.accept().await else { return };
        conns.fetch_add(1, Ordering::SeqCst);
        let Ok(mut ws) = tokio_tungstenite::accept_async(tcp).await else { return };
        while let Some(Ok(msg)) = ws.next().await {
            let Message::Text(text) = msg else { continue };
            let Ok(v) = serde_json::from_str::<Value>(&text) else { continue };
            let Some(id) = v.get("id").cloned() else { continue };
            let method = v.get("method").and_then(Value::as_str).unwrap_or("").to_string();
            let session = v.get("sessionId").and_then(Value::as_str).map(str::to_string);
            cmds.lock().unwrap_or_else(|p| p.into_inner()).push(method.clone());
            match method.as_str() {
                // 会话已消失：CDP 的典型回法。
                "Network.enable" => {
                    let mut reply = json!({
                        "id": id,
                        "error": { "code": -32001, "message": "Session with given id not found." },
                    });
                    if let Some(s) = &session {
                        reply["sessionId"] = json!(s);
                    }
                    let _ = ws.send(Message::Text(reply.to_string().into())).await;
                    // enable 被拒之后照旧推一条可记账的请求：worker 若因这次失败
                    // 把连接拆了重连，这条就收不到（断言的是"不拆连接"）。
                    if session.as_deref() == Some("S9") {
                        for event in page_load_events(session.as_deref().unwrap_or("S1")) {
                            let _ = ws.send(Message::Text(event.to_string().into())).await;
                        }
                    }
                }
                "Target.setAutoAttach" => {
                    let _ = ws
                        .send(Message::Text(
                            json!({ "id": id, "result": {} }).to_string().into(),
                        ))
                        .await;
                    let attach = json!({
                        "method": "Target.attachedToTarget",
                        "params": {
                            "sessionId": "S9",
                            "targetInfo": { "targetId": "T9", "type": "page" },
                            "waitingForDebugger": false,
                        },
                    });
                    let _ = ws.send(Message::Text(attach.to_string().into())).await;
                    // 第二个页面会话正常 enable，用来证明 worker 还活着。
                    let attach2 = json!({
                        "method": "Target.attachedToTarget",
                        "params": {
                            "sessionId": "S10",
                            "targetInfo": { "targetId": "T10", "type": "page" },
                            "waitingForDebugger": false,
                        },
                    });
                    let _ = ws.send(Message::Text(attach2.to_string().into())).await;
                }
                _ => {
                    let mut reply = json!({ "id": id, "result": {} });
                    if let Some(s) = &session {
                        reply["sessionId"] = json!(s);
                    }
                    let _ = ws.send(Message::Text(reply.to_string().into())).await;
                }
            }
        }
    });

    FakeBrowser { url: format!("ws://{addr}"), commands, connects }
}

#[tokio::test]
async fn observer_follows_new_windows_by_default_and_stops_on_opt_out() {
    let _guard = exclusive().await;
    let fake = fake_browser().await;
    let pid = format!("prof-traffic-{}", uuid::Uuid::new_v4().simple());
    traffic_stats::set_cdp_endpoint_for_test(&pid, &fake.url);

    // 默认跟随：新启动的窗口（含 API/临时实例）自动被盯上 —— 临时实例存活
    // 几分钟就被删掉，没人能在它活着的这段时间里逐个点「开始采集」。
    assert_eq!(
        traffic_stats::status(&pid)["auto_capture_all"],
        json!(true),
        "观察者默认跟随每个运行中的环境"
    );
    traffic_stats::maybe_spawn_worker(&pid);
    assert_eq!(traffic_stats::status(&pid)["worker_alive"], json!(true));

    // 目标列表包含已被观察过的环境 —— 临时实例关闭、配置删除后仍要在列表里，
    // 否则那份内存聚合就没有入口了。
    assert!(
        traffic_stats::capture_targets().contains(&pid),
        "capture_targets 必须包含已被观察的 profile"
    );

    // 显式退出（面板上的「停止全部环境」）：不再跟随新窗口。
    let stopped = traffic_stats::stop_all();
    assert_eq!(stopped["auto_capture_all"], json!(false));
    traffic_stats::maybe_spawn_worker(&pid);
    assert_eq!(
        traffic_stats::status(&pid)["worker_alive"],
        json!(false),
        "退出后新窗口不该再被自动盯上"
    );
    // 聚合仍然可读 —— 退出采集不等于丢数据。
    traffic_stats::clear(&pid);
    assert_eq!(traffic_stats::status(&pid)["totals"]["requests"], json!(0));

    // 「恢复全环境采集」：回到默认跟随。
    let resumed = traffic_stats::start_all();
    assert_eq!(resumed["auto_capture_all"], json!(true));
    traffic_stats::maybe_spawn_worker(&pid);
    assert_eq!(traffic_stats::status(&pid)["worker_alive"], json!(true));

    traffic_stats::stop(&pid);
    traffic_stats::clear_cdp_endpoint_for_test(&pid);
}

#[tokio::test]
async fn retained_aggregates_are_capped_but_never_while_running() {
    // 批量注册一天能起几十个临时实例，每个都留一份内存聚合 —— 必须有上界，
    // 否则 launcher 开几天就攒成几十上百 MB。但"有活着的 worker"的条目不能丢
    // （那是用户正在看的那个窗口）。
    let _guard = exclusive().await;
    let fake = fake_browser().await;
    let ids: Vec<String> = (0..70)
        .map(|i| format!("prof-retain-{i}-{}", uuid::Uuid::new_v4().simple()))
        .collect();
    for id in &ids {
        traffic_stats::set_cdp_endpoint_for_test(id, &fake.url);
        traffic_stats::maybe_spawn_worker(id);
    }
    // 全部 70 个都还有活着的 worker → 一个都不该被淘汰（上限只在"停下"的条目上生效）。
    let targets = traffic_stats::capture_targets();
    let mine: Vec<&String> = ids.iter().filter(|id| targets.contains(id)).collect();
    assert_eq!(
        mine.len(),
        ids.len(),
        "有活 worker 的条目不该被淘汰；实际保留 {} / {}",
        mine.len(),
        ids.len()
    );

    // 停掉最老的 60 个，再启动一个新环境 → 溢出的部分只会从"已停止"的那批里丢。
    for id in ids.iter().take(60) {
        traffic_stats::stop(id);
    }
    let fresh = format!("prof-retain-new-{}", uuid::Uuid::new_v4().simple());
    traffic_stats::set_cdp_endpoint_for_test(&fresh, &fake.url);
    traffic_stats::maybe_spawn_worker(&fresh);
    let targets = traffic_stats::capture_targets();
    assert!(targets.contains(&fresh), "新环境必须被保留");
    assert!(
        targets.contains(&ids[69]),
        "最近启动、worker 还活着的条目必须被保留"
    );
    assert!(
        !targets.contains(&ids[0]),
        "最老的、已经停下的条目应被淘汰出列表"
    );
    assert!(
        targets.len() <= 66,
        "保留条目应有上界（含运行中的例外）：{}",
        targets.len()
    );

    for id in ids.iter().chain(std::iter::once(&fresh)) {
        traffic_stats::stop(id);
        traffic_stats::clear(id);
        traffic_stats::clear_cdp_endpoint_for_test(id);
    }
}
