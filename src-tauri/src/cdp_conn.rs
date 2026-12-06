//! 可复用的 CDP 连接层：一条 WebSocket + 可从任意处调用的句柄。
//!
//! 一条连接拆成三个角色：
//!
//! - **writer 任务**：独占 `SplitSink`，从队列里取命令写出。`SplitSink::send`
//!   需要 `&mut`，所以必须走队列，句柄才能 clone 出去被并发调用（原先各
//!   worker 里的 `Worker::call(&mut self)` 只能被 worker 循环自己用，外部想
//!   发一条 CDP 命令只能往队列里塞"待办"再由 worker 代发）。
//! - **reader 任务**：独占 `SplitStream`。按 `id` 把响应路由回等待者，其余
//!   全部投到事件总线。socket 关闭时把还挂着的调用逐个失败掉，避免
//!   `pending` 泄漏、以及让 `call` 空等一个永不到来的响应。
//! - **事件总线**（broadcast）：`EventStream::wait_event` 与各模块的事件消费
//!   方都订阅这里；慢消费者收到 `Lagged` 时跳过，不会拖住 reader。
//!
//! 连接的生命周期与句柄引用计数绑定：最后一个 `CdpHandle` 消失、或任一句柄
//! 调 `close()`，reader 与 writer 都会收尾、socket 释放。

use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use anyhow::{anyhow, Result};
use futures_util::{SinkExt, StreamExt};
use serde_json::{json, Value};
use tokio::sync::{broadcast, mpsc, oneshot, watch};
use tokio_tungstenite::tungstenite::Message;

/// 事件总线容量。溢出时最老的订阅者收到 `Lagged`，`wait_event` 直接跳过 ——
/// 宁可漏掉过期事件，也不让慢消费者拖住 reader。
///
/// 容量只决定"多容易 lag"，不改变 lag 的后果：对 `fetch_intercept` 来说丢一条
/// `Target.attachedToTarget` 就是一个永久空白的标签页，所以它走
/// [`EventStream::recv_strict`] 而不是把 `Lagged` 吞掉。8192 只是把重建频率
/// 压下来，真正的兜底在调用方。
const EVENT_BUS_CAP: usize = 8192;

type WsStream = tokio_tungstenite::WebSocketStream<
    tokio_tungstenite::MaybeTlsStream<tokio::net::TcpStream>,
>;
type WsSink = futures_util::stream::SplitSink<WsStream, Message>;
type Pending = HashMap<u64, oneshot::Sender<Value>>;

/// 单次调用的超时策略。
///
/// 两个既有调用方的语义**刻意不同**，合并到一层时不要把两者统一：
/// `packet_capture` 用 10s（窗口关闭时不能把采集 worker 挂住），
/// `fetch_intercept` 刻意不设（带 Fetch 暂停的调用可能合法地等很久，它靠
/// reader 在 socket 死掉时 drain pending 兜底）。
#[derive(Clone, Copy, Debug)]
pub enum Timeout {
    /// 不设上限（只靠掉线收尾）。
    None,
    /// 单次调用上限。
    After(Duration),
}

/// 连接计数器。
///
/// 「一次录制只建一条连接」这种断言必须是**确定性**的 —— 靠它而不是靠耗时，
/// 否则测试会 flaky。同时也是 P5 可观测性的数据来源。
#[derive(Debug, Default)]
pub struct ConnStats {
    pub connects: AtomicU64,
    pub calls: AtomicU64,
    pub responses: AtomicU64,
    pub events: AtomicU64,
    pub errors: AtomicU64,
    pub timeouts: AtomicU64,
    /// 因掉线 / 关闭被一次性失败的未决调用数。
    pub dropped_pending: AtomicU64,
}

impl ConnStats {
    pub fn snapshot(&self) -> Value {
        json!({
            "connects": self.connects.load(Ordering::Relaxed),
            "calls": self.calls.load(Ordering::Relaxed),
            "responses": self.responses.load(Ordering::Relaxed),
            "events": self.events.load(Ordering::Relaxed),
            "errors": self.errors.load(Ordering::Relaxed),
            "timeouts": self.timeouts.load(Ordering::Relaxed),
            "dropped_pending": self.dropped_pending.load(Ordering::Relaxed),
        })
    }
}

/// 所有句柄共享的连接状态。
///
/// 注意这里**不持有** writer 的发送端：reader 任务持有 `Arc<Shared>`，若发送端
/// 也挂在里面，就等于"reader 让连接永远活着"，最后一个句柄消失后 socket 也不会
/// 关。发送端与存活凭据都放在 [`CdpHandle`] 上。
struct Shared {
    pending: Mutex<Pending>,
    next_id: AtomicU64,
    /// 事件总线的发送端。
    ///
    /// `Option` 不是摆设：连接一死就要把它 **take 掉**，让所有订阅者的
    /// `recv()` 立刻拿到 `Closed`。否则 socket 已经不会再产生任何事件，订阅者
    /// 却永远等在那里 —— 心跳再准也救不回来，因为 `worker_once` 会永久阻塞在
    /// `recv_strict()` 里，既不返回也不重建（"僵尸 worker"）。
    ///
    /// 用 `Mutex` 而不是 `Option` + 原子交换，是因为 `broadcast::Sender` 不能
    /// "只丢一份"：clone 出去的那份会把 `Closed` 一直拖到它消失。
    events: Mutex<Option<broadcast::Sender<Value>>>,
    stats: Arc<ConnStats>,
    timeout: Timeout,
    dead: AtomicBool,
}

impl Shared {
    /// socket 关闭 / 显式关闭时收尾：**先关事件总线**，再失败未决调用。
    ///
    /// 顺序有讲究：订阅者可能正是"要不要重建"的决策者，得先让它醒来；未决
    /// 调用只会拿到一个错误，晚一步无所谓。
    ///
    /// 用的错误文本与改这层之前的两个 worker 一致（`{"error": "CDP socket
    /// closed"}`），调用方的错误信息不会变。
    fn mark_dead(&self, reason: &str) {
        self.dead.store(true, Ordering::SeqCst);
        // `Closed` 是唯一能让阻塞中的 `recv()` 立刻返回的信号。
        let _ = self.lock_events().take();
        let leftovers: Vec<oneshot::Sender<Value>> = {
            let mut g = self.lock_pending();
            g.drain().map(|(_, tx)| tx).collect()
        };
        if leftovers.is_empty() {
            return;
        }
        self.stats
            .dropped_pending
            .fetch_add(leftovers.len() as u64, Ordering::Relaxed);
        for tx in leftovers {
            let _ = tx.send(json!({ "error": reason }));
        }
    }

    fn is_dead(&self) -> bool {
        self.dead.load(Ordering::SeqCst)
    }

    /// 锁中毒不当失败处理：与全仓库其它 `Mutex` 的取用方式保持一致。
    fn lock_pending(&self) -> std::sync::MutexGuard<'_, Pending> {
        self.pending.lock().unwrap_or_else(|p| p.into_inner())
    }

    fn lock_events(&self) -> std::sync::MutexGuard<'_, Option<broadcast::Sender<Value>>> {
        self.events.lock().unwrap_or_else(|p| p.into_inner())
    }
}

/// 可从任意处持有、并发调用的连接句柄。
#[derive(Clone)]
pub struct CdpHandle {
    shared: Arc<Shared>,
    /// 命令出口。
    tx: mpsc::UnboundedSender<Value>,
    /// 存活凭据：最后一个句柄消失（或被 `close()`）时通知 reader 收尾。
    alive: Arc<watch::Sender<bool>>,
}

impl CdpHandle {
    /// 发一条 CDP 命令并等它的响应。`session = None` 表示浏览器级命令。
    /// 超时取连接级策略（[`Timeout`]）。
    pub async fn call(&self, session: Option<&str>, method: &str, params: Value) -> Result<Value> {
        self.call_inner(session, method, params, None).await
    }

    /// 单次调用覆盖连接级超时。
    ///
    /// 给**控制面**命令用（attach 时的 `Fetch.enable` / `runIfWaitingForDebugger`
    /// 之类）：本机回环是毫秒级，一条不发回包的调用不该把调用方的事件循环
    /// 永久钉住。数据面（带 Fetch 暂停的 continue/fulfill）继续用连接级的
    /// `Timeout::None`，那里的等待可能合法地很长。
    pub async fn call_timeout(
        &self,
        session: Option<&str>,
        method: &str,
        params: Value,
        timeout: Duration,
    ) -> Result<Value> {
        self.call_inner(session, method, params, Some(timeout)).await
    }

    /// `call` 与 `call_timeout` 的唯一实现。
    ///
    /// 超时**必须**在这里做：从外面用 `tokio::time::timeout` 包 `call()` 会在
    /// 取消时跳过下面那行 `lock_pending().remove(&id)`，`pending` 里就留下一个
    /// 永远等不到响应的 id（还会让 `dropped_pending` 的统计失真）。
    async fn call_inner(
        &self,
        session: Option<&str>,
        method: &str,
        params: Value,
        timeout_override: Option<Duration>,
    ) -> Result<Value> {
        if self.shared.is_dead() {
            return Err(anyhow!("CDP connection is closed"));
        }
        let id = self.shared.next_id.fetch_add(1, Ordering::SeqCst) + 1;
        let (tx, rx) = oneshot::channel();
        self.shared.lock_pending().insert(id, tx);
        self.shared.stats.calls.fetch_add(1, Ordering::Relaxed);

        let mut msg = json!({ "id": id, "method": method, "params": params });
        if let Some(s) = session {
            msg["sessionId"] = json!(s);
        }
        if self.tx.send(msg).is_err() {
            // 写不出去就永远不会有响应：立刻摘掉 oneshot，否则 `pending` 会一直
            // 挂着一个等不到的 id（`pending` 只在响应到达时移除）。
            self.shared.lock_pending().remove(&id);
            self.shared.stats.errors.fetch_add(1, Ordering::Relaxed);
            return Err(anyhow!("send {method}: CDP writer is gone"));
        }

        // 单次覆盖优先；否则落回连接级策略。
        let effective = match timeout_override {
            Some(d) => Some(d),
            None => match self.shared.timeout {
                Timeout::None => None,
                Timeout::After(d) => Some(d),
            },
        };
        let awaited = match effective {
            None => Ok(rx.await),
            Some(d) => tokio::time::timeout(d, rx).await,
        };
        // 超时 / 响应者被丢这两种情况都要摘掉 —— 同上，不能只靠 reader。
        self.shared.lock_pending().remove(&id);

        let resp = match awaited {
            Ok(Ok(v)) => v,
            Ok(Err(_)) => {
                self.shared.stats.errors.fetch_add(1, Ordering::Relaxed);
                return Err(anyhow!("no CDP response for {method}"));
            }
            Err(_) => {
                self.shared.stats.timeouts.fetch_add(1, Ordering::Relaxed);
                return Err(anyhow!("timeout waiting for CDP {method}"));
            }
        };
        if let Some(err) = resp.get("error") {
            self.shared.stats.errors.fetch_add(1, Ordering::Relaxed);
            return Err(anyhow!("CDP {method}: {err}"));
        }
        Ok(resp.get("result").cloned().unwrap_or(json!({})))
    }

    /// 浏览器级命令（省略 `sessionId`）。
    pub async fn browser(&self, method: &str, params: Value) -> Result<Value> {
        self.call(None, method, params).await
    }

    /// 页级命令。`session` 为空直接报错 —— 比悄悄降级成浏览器级命令安全：
    /// 浏览器级调用 `Runtime.evaluate` 会打到 browser target 上，报错难查。
    pub async fn page(&self, session: &str, method: &str, params: Value) -> Result<Value> {
        if session.is_empty() {
            return Err(anyhow!("CDP {method}: no attached page session"));
        }
        self.call(Some(session), method, params).await
    }

    /// 订阅事件。
    ///
    /// **必须在触发目标事件的那条命令之前订阅**：broadcast 不带历史，命令发出去
    /// 之后再订阅就可能漏掉已经到达的事件（`navigate` 等 `Page.loadEventFired`
    /// 就是这种时序）。
    pub fn subscribe(&self) -> EventStream {
        let rx = match self.shared.lock_events().as_ref() {
            Some(tx) => tx.subscribe(),
            None => {
                // 连接已经死了：给一个"立刻 Closed"的订阅者。调用方会马上收到
                // `CDP event bus closed` 并去重建，而不是永远等一条不会来的事件。
                let (tx, rx) = broadcast::channel(1);
                drop(tx);
                rx
            }
        };
        EventStream { rx }
    }

    /// 该连接的计数快照（拷出来，连接关掉后仍可读）。
    pub fn stats(&self) -> Arc<ConnStats> {
        self.shared.stats.clone()
    }

    pub fn is_closed(&self) -> bool {
        self.shared.is_dead()
    }

    /// 主动关闭：reader 立刻收尾，socket 释放。
    pub fn close(&self) {
        let _ = self.alive.send(true);
    }
}

/// 事件订阅者。由 [`CdpHandle::subscribe`] 创建。
pub struct EventStream {
    rx: broadcast::Receiver<Value>,
}

/// [`EventStream::recv_strict`] 的读取结果。
#[derive(Debug)]
pub enum Recv {
    /// 一条正常事件。
    Event(Value),
    /// 消费者跟不上，`n` 条事件已经被丢弃。
    ///
    /// **不要当"跳过继续"处理。** 丢掉的可能是 `Target.attachedToTarget`
    /// （那些 target 会永久停在 `waitForDebuggerOnStart` 的冻结态）或
    /// `Fetch.requestPaused`（那个请求永远等不到 continue）。拿到这个值时，
    /// 唯一安全的动作是重建连接、重新枚举 target。
    Lagged(u64),
}

impl EventStream {
    /// 等下一条 `method` 事件（可选限定 `session`）。`pred` 为假就继续等。
    pub async fn wait_event<F>(
        &mut self,
        session: Option<&str>,
        method: &str,
        mut pred: F,
        timeout: Duration,
    ) -> Result<Value>
    where
        F: FnMut(&Value) -> bool,
    {
        let deadline = tokio::time::Instant::now() + timeout;
        loop {
            match tokio::time::timeout_at(deadline, self.rx.recv()).await {
                Ok(Ok(v)) => {
                    if v.get("method").and_then(|m| m.as_str()) != Some(method) {
                        continue;
                    }
                    if let Some(s) = session {
                        if v.get("sessionId").and_then(|x| x.as_str()) != Some(s) {
                            continue;
                        }
                    }
                    if pred(&v) {
                        return Ok(v);
                    }
                }
                // 跟不上被丢弃的事件：跳过继续等，不把慢消费者变成 reader 的阻塞源。
                Ok(Err(broadcast::error::RecvError::Lagged(_))) => continue,
                Ok(Err(broadcast::error::RecvError::Closed)) => {
                    return Err(anyhow!("CDP event bus closed"))
                }
                Err(_) => return Err(anyhow!("timeout waiting for {method}")),
            }
        }
    }

    /// 下一条事件（不过滤）。**`Lagged` 会被静默跳过** —— 只适合"丢几条无所谓"
    /// 的消费者（抓包统计、流量聚合）。需要每条控制事件都处理的地方用
    /// [`EventStream::recv_strict`]。
    pub async fn recv(&mut self) -> Result<Value> {
        loop {
            match self.rx.recv().await {
                Ok(v) => return Ok(v),
                Err(broadcast::error::RecvError::Lagged(_)) => continue,
                Err(broadcast::error::RecvError::Closed) => {
                    return Err(anyhow!("CDP event bus closed"))
                }
            }
        }
    }

    /// 读一条事件，但**不把 `Lagged` 藏起来**。
    ///
    /// 给 `fetch_intercept` 用：那条循环负责给 `waitForDebuggerOnStart` 冻结的
    /// 新标签页解冻，丢掉一条 `Target.attachedToTarget` 的后果是"这个标签页永远
    /// 空白，且没有任何人会发现"。把 `Lagged` 交回调用方，它才能做唯一正确的
    /// 事 —— 断开重连、重新 `setAutoAttach` 枚举一遍现存 target。
    pub async fn recv_strict(&mut self) -> Result<Recv> {
        match self.rx.recv().await {
            Ok(v) => Ok(Recv::Event(v)),
            Err(broadcast::error::RecvError::Lagged(n)) => Ok(Recv::Lagged(n)),
            Err(broadcast::error::RecvError::Closed) => Err(anyhow!("CDP event bus closed")),
        }
    }
}

/// 一条已建立的 CDP 连接。
pub struct CdpConn {
    handle: CdpHandle,
    stats: Arc<ConnStats>,
}

impl CdpConn {
    /// 连上 `url` 并起好 reader / writer。
    ///
    /// `stats.connects` 每调用一次加一 —— 「一次录制 / 一次脚本只建一条连接」
    /// 这类断言就是靠它。
    pub async fn open(url: &str, timeout: Timeout) -> Result<CdpConn> {
        // 握手单独限时。`timeout` 参数只作用于建连之后的命令调用，握手本身
        // 原来是裸 await：引擎的 CDP 端口已被 accept 但浏览器还没起好（或进程
        // 已经半死）时，connect_async 可以无限期挂着，调用方的 worker 既不
        // 报错也不重试，表现为「启动后 CDP 就绪永远等不到」。
        const HANDSHAKE_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(10);
        let (ws, _) = tokio::time::timeout(HANDSHAKE_TIMEOUT, tokio_tungstenite::connect_async(url))
            .await
            .map_err(|_| anyhow!("connect {url}: handshake timed out after {HANDSHAKE_TIMEOUT:?}"))?
            .map_err(|e| anyhow!("connect {url}: {e}"))?;
        let (sink, stream) = ws.split();

        let stats = Arc::new(ConnStats::default());
        stats.connects.fetch_add(1, Ordering::Relaxed);
        // 第一个返回值是需要保留的发送端；没有订阅者时 `send` 返回 Err，忽略即可。
        let (events, _) = broadcast::channel(EVENT_BUS_CAP);
        let (tx, rx) = mpsc::unbounded_channel::<Value>();
        let (alive_tx, alive_rx) = watch::channel(false);

        let shared = Arc::new(Shared {
            pending: Mutex::new(HashMap::new()),
            next_id: AtomicU64::new(0),
            events: Mutex::new(Some(events)),
            stats: stats.clone(),
            timeout,
            dead: AtomicBool::new(false),
        });

        spawn_reader(stream, shared.clone(), alive_rx.clone());
        spawn_writer(sink, rx, shared.clone(), alive_rx);

        Ok(CdpConn {
            handle: CdpHandle { shared, tx, alive: Arc::new(alive_tx) },
            stats,
        })
    }

    /// 取一个句柄（clone 出去给任意调用方）。
    pub fn handle(&self) -> CdpHandle {
        self.handle.clone()
    }

    pub fn stats(&self) -> Arc<ConnStats> {
        self.stats.clone()
    }

    pub fn is_closed(&self) -> bool {
        self.handle.is_closed()
    }

    pub fn close(&self) {
        self.handle.close();
    }
}

fn spawn_reader(
    mut stream: futures_util::stream::SplitStream<WsStream>,
    shared: Arc<Shared>,
    mut alive: watch::Receiver<bool>,
) {
    tokio::spawn(async move {
        loop {
            tokio::select! {
                // 句柄全部消失或有人 close()：`changed()` 在发送端被 drop 时返回
                // Err，正好就是"没有句柄了"这个条件。
                _ = alive.changed() => break,
                msg = stream.next() => {
                    // 读错误 / 对端 Close / 流结束：socket 已经不可用。
                    //
                    // 这里原来只有 `let Some(msg) = msg else { break }`，读错误走
                    // `continue` —— 在已经坏掉的 stream 上会**忙等自旋**（100% CPU），
                    // 而且永远走不到下面的 `mark_dead`，连接就一直"半死"着。
                    let text = match msg {
                        Some(Ok(Message::Text(t))) => t,
                        Some(Ok(Message::Close(_))) | Some(Err(_)) | None => break,
                        _ => continue,
                    };
                    let Ok(v) = serde_json::from_str::<Value>(&text) else { continue };
                    if let Some(idv) = v.get("id").and_then(|x| x.as_u64()) {
                        let waiter = shared.lock_pending().remove(&idv);
                        if let Some(tx) = waiter {
                            shared.stats.responses.fetch_add(1, Ordering::Relaxed);
                            let _ = tx.send(v);
                            continue;
                        }
                    }
                    shared.stats.events.fetch_add(1, Ordering::Relaxed);
                    // 没有订阅者时返回 Err —— 事件没人听是正常情况，不是错误。
                    // 持锁 send、不 clone：clone 会让 `mark_dead` 里的 take 拖不到
                    // 订阅者（Sender 的 clone 还在，`Closed` 就不会发出）。
                    if let Some(tx) = shared.lock_events().as_ref() {
                        let _ = tx.send(v);
                    }
                }
            }
        }
        shared.mark_dead("CDP socket closed");
    });
}

fn spawn_writer(
    mut sink: WsSink,
    mut rx: mpsc::UnboundedReceiver<Value>,
    shared: Arc<Shared>,
    mut alive: watch::Receiver<bool>,
) {
    crate::spawn::detach(async move {
        loop {
            tokio::select! {
                // 任一句柄 `close()`、或最后一个句柄被丢弃：立刻收尾。
                //
                // **socket 必须由 writer 来关。** 只靠 `rx.recv()` 返回 None 的话，
                // 后台 capture 任务手里的 `CdpHandle` clone 能把 socket 多拖十几秒
                // —— 旧连接的 `autoAttach` 还挂着，重建出来的新连接就会和它并行
                // 冻结同一个 target，而旧连接已经没人处理事件了。
                _ = alive.changed() => break,
                v = rx.recv() => {
                    let Some(v) = v else { break };
                    if sink.send(Message::Text(v.to_string())).await.is_err() {
                        // 写不出去 = socket 已经坏了。立刻收尾，不等 reader 从下一帧才发现。
                        shared.mark_dead("CDP socket closed");
                        break;
                    }
                }
            }
        }
        // 显式发 Close 帧再 drop，让对端立刻知道我们走了。
        let _ = sink.close().await;
    });
}
