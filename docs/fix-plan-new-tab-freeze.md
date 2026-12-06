# 新标签页冻结 — 修复方案

> 症状：profile 窗口里已打开的标签页正常，**新开/新弹出的标签页打不开**（空白页 / 一直转圈）。
> 状态：**P0-1 ~ P0-4 全部已实现并出包**（2026-12-05 02:21，`2.0.20` / exe 45.04 MB / 安装包 12.28 MB，`cargo check` 0 + 84 项一致性测试通过）；P1 / P2 与上机实测未做。
> 相关根因分析见 `.workbuddy/memory/2026-12-04.md`。

## 1. 结论

新标签页之所以打不开，是因为它在 Chromium 侧**一创建就被冻结**：

```
fetch_intercept.rs:1888
Target.setAutoAttach { autoAttach: true, waitForDebuggerOnStart: true, flatten: true }
```

冻结后必须由同一个 worker 走完安装流程再发 `Runtime.runIfWaitingForDebugger`（:2094-2149）才放行。而这条路径：

- 全仓唯一（`packet_capture.rs:1914`、`traffic_stats.rs:603` 都是 `false`，`cdp_min` 不 auto-attach）；
- 跑在一个**串行、无超时、会静默丢事件**的事件循环里；
- 循环出错后**不会被发现，也不会重建**。

已打开的标签页在 worker 启动时就放行过了，不再依赖这条路径 —— 这就是"只有新标签页受影响"的原因。

**目标（验收标准）**：任何情况下，新标签页都必须在 ≤5 秒内开始加载；worker 异常必须自愈；宁可少拦截，也不能挂页面。

## 2. 四个问题的定性

| 编号 | 问题 | 是否"永久" | 真实触发概率 | 证据 |
|---|---|---|---|---|
| ① | 事件总线 `Lagged` 静默丢事件 | 是（丢了就没人再发 resume） | 高（注册流一次上千事件） | `cdp_conn.rs:29-31`、`:273` |
| ② | 事件循环被 `Timeout::None` 串行 await 钉住 | 是（直到该调用返回） | 高（接管/响应改写路径） | `fetch_intercept.rs:1866`、`:2094-2149` |
| ③ | socket 死后 worker 变僵尸，永不重启 | 是（直到 profile 退出） | 中（长跑必然遇到） | 日志实证，见 §3 |
| ④ | 请求暂停/断点 park 无人放行 | 是（等人工判决） | 配置相关 | `fetch_intercept.rs:1266-1296` |

② 是**主因**（它直接让 resume 发不出去），① 是**最隐蔽**的一条（丢的那条事件恰好是 `attachedToTarget` 就永久冻结），③ 是**让故障不可恢复**的放大器，④ 是**配置层**的同症状副本。

## 3. 日志实证

`%APPDATA%\forxybrowser\logs\launcher-stderr.log`：

```
[net-intercept] worker 8b0b2c36-...: Network.enable unavailable, http-cache hit stats disabled: CDP Network.enable: "CDP socket closed"
[public-cache] fulfill failed for https://chatgpt.com/cdn/assets/root-g3zb83a1.css: CDP connection is closed   (×数十条)
[public-cache] fulfill failed for ...: CDP Fetch.fulfillRequest: {"code":-32001,"message":"Session with given id not found."}
```

关键：这些之后**没有任何 worker 重启日志**。说明 socket 已经死了，worker 还在把积压事件逐条处理（每次调用立即失败），处理完就永久卡在 `events.recv()` —— 一个没有任何人能叫醒的僵尸。

## 4. 方案总览

| 项 | 内容 | 改动文件 | 风险 | 阶段 |
|---|---|---|---|---|
| P0-1 | 连接收尾：真正关闭 socket + 事件总线可关闭 + 给 `packet_capture` 补终止条件 | `cdp_conn.rs`、`packet_capture.rs` | 中（影响 4 个订阅方，见 §5.1） | **P0 ✅ 已实现** |
| P0-2 | `Lagged` 不再吞：暴露给调用方，由 worker 主动重建 | `cdp_conn.rs`、`fetch_intercept.rs` | 低 | **P0 ✅ 已实现** |
| P0-3 | 控制面调用加短超时；`runIfWaitingForDebugger` 改 fire-and-forget | `cdp_conn.rs`、`fetch_intercept.rs` | 低 | **P0 ✅ 已实现** |
| P0-4 | worker 健康自检 + 退避复位 | `fetch_intercept.rs` | 低 | **P0 ✅ 已实现** |
| P1-1 | 断点 park 超时自动放行（**只对 Document 强制**） | `fetch_intercept.rs`、`settings.rs`、UI | 中（会削弱断点语义） | P1 |
| P1-2 | `reset_whitelist` 不再顺手改 scope | `public_cache.rs` | 低 | P1 |
| P2-1 | attach 安装移出主循环（并发 sessions） | `fetch_intercept.rs` | 中 | P2 |
| P2-2 | 控制事件走 mpsc 分流，彻底不丢 | `cdp_conn.rs` | 中 | P2 |

P0 完成后，"新标签页永久冻结"应当不再出现；P1 处理配置层同症状；P2 是根治性重构，不阻塞发版。

## 5. P0 详细设计

### P0-1 连接收尾：socket 必须真的关，事件总线必须真的关

**问题**：`spawn_reader`（`cdp_conn.rs:348-379`）走到 `mark_dead` 只把未决调用失败掉，**不关 socket、不关事件总线**。而 `broadcast::Sender` 存在 `Arc<Shared>` 里，被 worker 自己的 `CdpHandle` 持着 → `EventStream::recv()` **永远拿不到 `Closed`** → `worker_once` 永不返回 → `run_worker` 永不重试。

**改动**：

1. `Shared.events` 改成 `Mutex<Option<broadcast::Sender<Value>>>`。
2. `mark_dead()` 里 `self.lock_events().take()` —— 发送端被 drop，所有 `Receiver::recv()` 立刻返回 `Closed`。
3. `spawn_writer`（`:381-391`）改成 `select!`，同时监听 `alive.changed()`；任一触发就 `drop(sink)`，**让 TCP 真的关掉**。这是关键：不关 socket，Chromium 侧会话可能还活着，`autoAttach + waitForDebuggerOnStart` 的语义就还在，新标签页会被冻在一个没人应答的连接上。
4. `spawn_reader` 的 `let Ok(Message::Text(text)) = msg else { continue }` 要区分：`Message::Err` / `None` → `break`；`Binary`/`Ping`/`Pong` → `continue`。现在的写法对读错误 `continue`，会在坏 stream 上**忙等自旋**（100% CPU）且永远不 mark_dead。

**连带影响（已逐行验证，见 §5.1）**：`packet_capture` 与 `traffic_stats` 的 `events.recv()` 会从"永不返回"变成"返回 Err"，但两者都有 `run_worker` 退避重试循环，**会重连，不会静默停摆**。代价是重连瞬间的状态缺口，见 §5.1 的三条残留项。

**不要顺手改的**：`refresh_worker()` / `stop_worker()` 的 abort 语义（`fetch_intercept.rs:1748-1763`）保持不变。注释里"重启会掐掉正停在断点上的请求"依然成立，这条只在**连接已死**时触发重建。

### 5.1 P0-1 对抓包面板 / 流量页的连带影响（已逐行验证）

`cdp_conn` 的事件总线是共享设施，`mark_dead` 改成"让总线关闭"会影响全部 4 个订阅方：

| 消费者 | 位置 | 连接死后行为 | 结论 |
|---|---|---|---|
| `fetch_intercept` | `:1867` `:2068` | 返回 Err → `run_worker` 重建 | 目标行为 |
| `packet_capture` | `:1899` `:1938` | `return Err("CDP event bus closed")` → `run_worker`（`:1743-1768`）退避 300ms→5s 重试 → 重新 open + `setAutoAttach` + 逐页 `Network.enable` | **不会停摆** |
| `traffic_stats` | `:598` `:616` | `event?` 直接冒泡 → `run_worker`（`:548-587`）退避重试，并带 `gone_streak>=3` 终止条件（匹配串 `no active CDP endpoint`，与 `:595` 的报错文案一致） | **不会停摆** |
| `cdp_min`（池化长连接） | `:77` `:341` `:1115` | `wait_event` 从"阻塞到超时"变成"立刻返回 Err"；池的 `retain` 本来就用 `is_closed()` 剔除（`:134`） | 更快失败，不算停摆；上层自动化操作会在该次失败 |

`packet_capture.rs:994` 的 `subscribe()` 是**另一条独立总线**（`bus_sender` → `Broadcast<PacketSummary>`，供 REST `/ws/packets`），不经过 `cdp_conn`，**不受影响**。

**改前/改后对比**：改前 socket 死后这两个 worker 永远卡在 `recv()`，既不报错也不重连 —— 抓包面板和流量页是"值停在那里不动"的真正静默停摆。改后变成"报一条日志 + 5 秒内重连"。**净改善，但要把下面三条残留项一起处理。**

#### 残留项 A：`packet_capture` 缺终止条件（✅ 已实现）

`packet_capture::run_worker`（`:1743-1768`）**没有** `is_profile_gone` 之类的终止判断（`traffic_stats` 有）。endpoint 永久消失时（profile 异常退出、`stop_worker` 没被调用）会每 5 秒刷一条 `[packet-capture] worker ...: profile not running with CDP`，永不停止。

改前这不会发生，因为根本不会有 Err。**这是 P0-1 新引入的噪声**，必须在同一个提交里补：照抄 `traffic_stats` 的 `gone_streak` 写法（报错含 `not running with CDP` 连续 3 次即退出）。

#### 残留项 B：重连瞬间的静默数据缺口（需接受，需写进 UI 说明）

`inflight` / `sessions` / `extra_headers` / `req_urls` 都是 `worker_once` 的**局部变量**，重连即清空：

- 死亡瞬间仍在飞的请求永远不会等到 `loadingFinished` → **不会入库**，请求直接从面板消失；
- 更隐蔽的是 WebSocket：帧事件的归属靠 `req_urls`（`:1924-1928`）。重连后，**页面已建立的 WS 不会重发 `requestWillBeSent`**（握手早完成了），该连接的后续帧全部找不到 URL → **整段 WS 帧静默丢失**，直到页面自己重连 WS。

影响：抓包面板会出现"时间轴上没有洞、但少了几条记录"的错觉。处理方式：重连时在 `captures` 里置一个 `reconnected_at` 标记，`status_json` 暴露出来，面板显示一条分隔提示（"此处 worker 重连，期间的 WS 帧可能缺失"）。不修也可以，但要让人知道。

#### 残留项 C：`stats.cdp` 计数归零（需接受）

`packet_capture.rs:1902` 每次重连都 `*cdp_stats = Some(worker.stats())` 覆盖旧值（注释已说明旧连接快照无意义）。面板上 `stats.cdp` 的 `connects/calls/events` 会从 0 重新计 —— 看起来像"采集重启了"，符合事实，不需要改，但验证时要预期到。

### P0-2 `Lagged` 不再静默吞



**问题**：`EVENT_BUS_CAP = 2048`，`EventStream::recv()` 遇 `Lagged` 直接 `continue`（`cdp_conn.rs:273`）。丢的是哪条不知道，但丢 `Target.attachedToTarget` = 新标签页永不 resume；丢 `Fetch.requestPaused` = 该请求永不 continue。

**改动（最小侵入，不动另外两个消费者）**：

```rust
// cdp_conn.rs：新增，不改 recv()
pub enum Recv { Event(Value), Lagged(u64) }

impl EventStream {
    pub async fn recv_strict(&mut self) -> Result<Recv> { ... }
}
```

`fetch_intercept` 主循环改用 `recv_strict`；收到 `Lagged` 立刻 `return Err(anyhow!("event bus lagged {n}"))`。

**理由**：一旦丢过事件，`sessions` 集合与"谁被冻结"的状态就都不可信，继续跑只会产出更诡异的行为。**重建连接是唯一安全的全量修复**——新连接 `setAutoAttach` 会把现存 target 全部重新 attach 一遍（对已在运行的 target 不会二次冻结），并把安装流程重跑一次。

同时把 `EVENT_BUS_CAP` 2048 → 8192（缓解，不是修复；让 `fetch_intercept` 的 `Network.*` 观察面少拖后腿）。

### P0-3 控制面加超时，resume 不等回包

**问题**：`CdpConn::open(..., Timeout::None)` 是**刻意为数据面**选的（Fetch 暂停的调用可能合法等很久）。但 attach 安装路径（`fetch_intercept.rs:2094-2149`）的 5 个调用全是控制面，本机回环毫秒级，却共用 `None` → 任一不返回，整个循环（包括所有后续新标签页的解冻）停摆。

**改动**：

1. `cdp_conn` 增加 `call_inner(session, method, params, timeout_override: Option<Duration>)`，`call()` 保持既有语义转调 `None`。
   **⚠️ 不要在外面用 `tokio::time::timeout` 包 `call()`**：超时会取消 future，而 `call()` 里 `self.shared.lock_pending().remove(&id)` 在 await 之后才执行 → **pending 泄漏**，且 `dropped_pending` 统计失真。清理必须留在被取消也一定执行的位置。
2. attach 路径用 `Some(3s)`：`setUserAgentOverride` / `Fetch.enable` / `Network.enable` / `emulateNetworkConditions`。失败只记日志，**不阻断 resume**。
3. `Runtime.runIfWaitingForDebugger` 改 fire-and-forget：

```rust
let h = w.conn.clone();
let s = session.to_string();
crate::spawn::detach(async move {
    let _ = h.call(Some(&s), "Runtime.runIfWaitingForDebugger", json!({})).await;
});
```

**顺序仍然安全**：writer 是单任务 FIFO mpsc，`Fetch.enable` 已经 await 完成（入队更早），所以拦截一定先装好再放行。resume 不等回包，就不会再有人能堵住它。

### P0-4 worker 健康自检

在 `worker_once` 的 `select!` 里加一路 5s 心跳：

```rust
_ = health.tick() => {
    if worker.conn.is_closed() {
        return Err(anyhow!("CDP connection died mid-session"));
    }
}
```

`CdpHandle::is_closed()` 已存在。这条是 P0-1 的兜底：即使某条收尾路径没接上，也一定能在 5 秒内发现并重建。

`run_worker`（`:1765-1803`）再加一点：`worker_once` 存活超过 30s 后把 `backoff_ms` 复位到 300ms，避免"每半小时挂一次"的 worker 退避到 5s。

## 6. P1 详细设计

### P1-1 断点 park 超时自动放行

**问题**：断点命中后请求就一直挂着等判决（`park_request_breakpoint` 返回 true 后调用方不再发任何 CDP 命令）。若命中的是新标签页的 document 请求，页面就永远打不开，而 UI 可能根本没被打开。

**已有先例**：`park_hold`（`:1266-1296`）在 holds ≥ 64 时会把最老的一条 `BpCommand::Fail { reason: "TimedOut" }` 放掉。本方案沿用同一套。

**改动**：

1. 设置项 `intercept.park_timeout_secs`（默认 **30**，`0` = 永不超时）。跟随 `settings.rs` 既有访问器写法。
2. `bp_tick`（250ms，`:1986`）在 drain 之后加一轮 sweep：遍历 `STATE.holds[profile]`，用 `held_at`（RFC3339，已有字段）算年龄；
   - 超过阈值 **且** `stage == "request"` **且** `resource_type == "Document"` → 入队 `BpCommand::Continue { key, 无改写 }`，记 `bp_auto_released` 计数；
   - 其它类型保持悬挂（保留断点语义，避免把用户想看的 XHR 悄悄放掉）。
3. 只对 Document 强制的理由：**只有 document 卡住会导致"整页打不开"**；子资源卡住只表现为局部残缺，用户还能自己处理。
4. UI 在断点列表上标一行"超时自动放行（N 秒）"，并把自动放行的 hold 用不同状态显示，避免用户以为规则没生效。

### P1-2 `reset_whitelist` 不再改 scope

`public_cache.rs:523-527` 的 `reset_whitelist()` 在恢复默认前缀后会 `set_cache_scope("global")`。这不是"恢复默认白名单"的应有副作用，而且会把 12-04 的风控止血（`scope: profile`）静默回滚 —— 本机 `cache-whitelist.json` 已在 2026-12-04 21:40 被回滚成 `global`，高度疑似点过这个按钮。

**改动**：删掉 `set_cache_scope("global")`，scope 保持原值；文档/文案同步说明"只重置前缀列表"。

## 7. P2（结构性，不阻塞发版）

### P2-1 attach 安装移出主循环

把 `Target.attachedToTarget` 的处理拆成"登记 + spawn 任务安装"。`sessions` 由 `HashSet<String>` 改为 `Arc<Mutex<HashSet<String>>>`（tick 里的 `for s in sessions.iter()` 先取快照）。这样某个新标签页的安装再慢，也不会挡住其它新标签页的解冻。

### P2-2 控制事件走 mpsc 分流

reader 分发时按 method 分流：`Target.attachedToTarget` / `Target.detachedFromTarget` / `Fetch.requestPaused` → `mpsc::UnboundedSender`（永不丢）；`Network.*` → 仍走 broadcast（丢几帧只影响统计）。P0-2 的"Lagged 即重建"在 P2 之后可以退化为告警。

## 8. 验证计划

### 8.1 四件套（本机硬约束）

```powershell
cargo check --all-targets
cargo test --test coherence
tsc --noEmit
vitest run
```
（`--manifest-path src-tauri/Cargo.toml`；**不要跑 `cargo test --lib`**，Windows 必崩）

### 8.2 新增测试

| 测试 | 断言 |
|---|---|
| `event_stream_lagged_is_surfaced` | 用小 cap 的 broadcast 灌溢出，`recv_strict` 必须返回 `Lagged(n)` 而不是静默跳过 |
| `call_timeout_releases_pending` | 超时返回 Err 后，`pending` 长度为 0（防 P0-3 的泄漏回归） |
| `park_sweep_releases_document_only` | 造两条 hold（Document / XHR），sweep 只放 Document |
| `writer_closes_socket_on_dead` | `mark_dead` 后 writer 任务退出（用 stats/channel 探测，不碰真 socket） |
| coherence 新增静态守卫 | 每个 `waitForDebuggerOnStart: true` 站点必须在同文件里有对应的 `runIfWaitingForDebugger`，防止以后再加一处冻结源 |

### 8.3 手工复现矩阵

| 场景 | 期望 |
|---|---|
| 单标签页正常访问 | 无变化 |
| 连续新开 10 个标签页 | 全部 ≤5s 开始加载 |
| 长跑 30 分钟后新开标签页 | 正常（覆盖 ③） |
| 断网 30s 恢复后新开标签页 | 正常（覆盖 ①③） |
| 强制杀掉 worker 的 CDP socket（模拟 ③） | 5s 内重建，新标签页正常，日志有一条重建记录 |
| 断点规则 `url=*` 时新开标签页 | P1 后 30s 自动放行；P1 前必然卡死（用来确认 ④ 的因果） |
| 公共缓存命中（chatgpt cdn 资源）时新开标签页 | 正常，且 `fulfill failed` 不出现 |

**P0-1 专项验证（抓包面板 / 流量页不能停摆）**：

| 场景 | 期望 |
|---|---|
| 正常抓包 5 分钟 | 面板持续出包；`status_json.stats.cdp.events` 单调递增 |
| 采集过程中杀掉该 profile 的 CDP socket | 日志出现一条 `[packet-capture] worker ...: CDP event bus closed`；≤5s 后新记录继续进来；面板不停在旧值 |
| 同上，看流量页 | 出现一条 `[traffic-stats] worker ...: CDP event bus closed`；聚合继续增长 |
| 同上，看 WS 帧 | 重连前建立的 WS 后续帧可能缺失（残留项 B，预期内）；重连后**新建**的 WS 帧必须正常归属 |
| 杀掉 socket 后立刻退出 profile | 日志**最多 1~2 条**报错后安静（残留项 A 的 `gone_streak` guard 生效），不出现每 5s 刷屏 |
| 采集过程中重启抓包（`packet_configure`） | `stats.cdp` 归零（残留项 C，预期内），记录不断档 |

### 8.4 发版后二进制取证

在 release exe 里搜新日志串确认代码真的进了包：`lagged`, `connection died mid-session`, `park auto-released`, `worker health`。注意 exe 字符串池会拆常量，要抽连续 ASCII 串表看，别只搜整串。

## 9. 风险与回滚

| 风险 | 说明 | 缓解 |
|---|---|---|
| 改事件总线关闭语义 → 抓包/流量统计停摆 | **已逐行排除**：两者 `run_worker` 都有退避重试，改后是"报错 + 重连"（§5.1） | 仍需按 §8.3 专项矩阵实测一轮；若出现意外，单独回退 `events.take()`，保留 P0-4 心跳兜底 |
| `packet_capture` 重连刷屏 | 它缺 `gone_streak` 终止条件，endpoint 永久消失时每 5s 一条日志 | 与 P0-1 同一提交补上（§5.1 残留项 A） |
| 自动放行削弱断点功能 | 用户"要看"的请求被放掉 | 默认只对 Document；可设 0 关闭；UI 明确标注 |
| 3s 超时误杀慢调用 | 控制面是本机回环，正常毫秒级 | 只用于控制面；数据面维持 `Timeout::None` |
| 频繁重建导致统计断点 | 每次重建 `sessions` 清空 | 重建后立刻重发 `setAutoAttach`，现有 target 会自动重 attach |

回滚粒度：P0-1~P0-4 彼此独立可单独回退；P1 两项互不依赖。

## 10. 实施顺序

1. P0-3（最小、立即见效：resume 不再被堵）
2. P0-1 + P0-4（收尾语义 + 心跳，配套一起上）
3. P0-2（Lagged 重建）
4. P1-2（一行改动，先把配置止血）
5. P1-1（要动设置与 UI）
6. P2（择期）

## 11. 代码位置索引

| 位置 | 内容 |
|---|---|
| `fetch_intercept.rs:1888` | 唯一 `waitForDebuggerOnStart: true` |
| `fetch_intercept.rs:2094-2149` | attach 安装 5 连 + resume |
| `fetch_intercept.rs:1949-2150` | 主事件循环 select |
| `fetch_intercept.rs:1986-2067` | `bp_tick`（重发 Fetch.enable / 断点判决） |
| `fetch_intercept.rs:1765-1803` | `run_worker` 重试与退避 |
| `fetch_intercept.rs:1266-1296` | `park_hold`（已有 64 条淘汰先例） |
| `fetch_intercept.rs:2913-2921` | 已记录该症状的注释 |
| `cdp_conn.rs:29-31, 269-279` | 事件总线容量与 `Lagged` 吞掉 |
| `cdp_conn.rs:348-379` | reader 收尾 / 不发 Close |
| `cdp_conn.rs:381-391` | writer 不监听 alive |
| `public_cache.rs:523-527` | `reset_whitelist` 改 scope |

## 12. 实现记录（2026-12-04）

### P0-3 —— 已完成

- `cdp_conn.rs`
  - `CdpHandle::call()` 拆为 `call_inner(session, method, params, timeout_override: Option<Duration>)`；`call()` 语义不变。
  - 新增 `CdpHandle::call_timeout(session, method, params, Duration)`。
  - 超时判定在 `call_inner` 内部完成：`timeout_override` 优先，否则落回连接级 `Timeout`。**没有**用外层 `tokio::time::timeout` 包 `call()`（那会跳过 `pending.remove(&id)`，造成泄漏）。
- `fetch_intercept.rs`
  - 新增 `const CONTROL_TIMEOUT: Duration = 3s`。
  - 新增 `fn resume_target(&CdpHandle, &str)`：`runIfWaitingForDebugger` 走 `spawn::detach` **不等回包**；空 session 直接返回。
  - `Ctx::call_on_timeout(...)` 透传到 `CdpHandle::call_timeout`。
  - attach 路径的 `setUserAgentOverride` / `Fetch.enable` / `Network.enable` / `emulateNetworkConditions` 全部改用 `CONTROL_TIMEOUT`。
  - 4 处放行（非 page target / 重复 session / `Fetch.enable` 失败兜底 / 安装成功后放行）统一改为 `resume_target`。全文件现在只剩 **1 处** `runIfWaitingForDebugger` 调用点。
  - `Fetch.enable` 失败仍是 `sessions.remove` + 放行，不阻断。

顺序安全性：writer 是单任务 FIFO mpsc，`Fetch.enable` 已 await 完成（入队更早），所以"先装拦截再放行"不变；`runIfWaitingForDebugger` 幂等。

### §5.1 残留项 A —— 已完成

- `packet_capture.rs`
  - `run_worker` 增加 `gone_streak`：错误串含 `not running with CDP` 连续 3 次即终止；其它错误重置计数。
  - 新增 `fn clear_worker_handle(profile_id)`：终止前把 `captures[profile].worker` 置 `None`。**这是关键** —— 不清的话 `maybe_spawn_worker` 会一直看到 `worker.is_some()` 而拒绝重建，等于把"刷屏"换成"采集再也起不来"。
  - 只清字段不 abort（当前任务正在自行退出）。

### P0-2 —— 已完成

- `cdp_conn.rs`
  - `EVENT_BUS_CAP` 2048 → 8192（只降重建频率，不是修复）。
  - 新增 `pub enum Recv { Event(Value), Lagged(u64) }`。
  - 新增 `EventStream::recv_strict()`：`Lagged` 不再 `continue`，原样交回调用方。`recv()` 语义不变，抓包 / 流量 / `cdp_min` 继续用它（丢几条不影响统计）。
  - `spawn_writer` 增加 `alive.changed()` 分支 + 收尾 `sink.close()`。**这是 P0-2 的必要依赖**：重建时若 socket 被后台 capture 任务手里的 clone 拖住十几秒，旧连接的 `autoAttach` 还挂着，新标签页会被新旧两条连接同时冻结，而旧连接已经没人处理事件了。
  - `CdpConn::open` 把 `alive_rx` 同时交给 reader 与 writer。
- `fetch_intercept.rs`
  - 主循环改 `events.recv_strict()`；`Recv::Lagged(n)` → 直接 `return Err("event bus lagged, {n} events dropped — rebuilding to re-attach every target")` → `run_worker` 退避重连 → 新连接用 `setAutoAttach` 重新枚举现存 target，逐个重新安装拦截 + 放行。
  - 新增 `CloseConnOnDrop(CdpConn)`：`worker_once` 的**任意**返回路径都确定性 `close()`，消除"旧连接还挂着 autoAttach、但已无人处理事件"的窗口。
  - `Ctx` 构造改用 `conn.0.handle()`。

### P0-1（剩余半）—— 已完成

- `cdp_conn.rs`
  - `Shared.events` 改 `Mutex<Option<broadcast::Sender<Value>>>`，新增 `Shared::lock_events()`。
  - `mark_dead()` **先 take 掉发送端**再加锁失败未决调用：`take` 让所有订阅者的 `recv()` 立刻拿到 `Closed`，顺序上先叫醒"要不要重建"的决策者。
  - `subscribe()` 在发送端已被 take 时返回一个**立刻 Closed** 的订阅者（`broadcast::channel(1)` + drop sender），不再永久阻塞。这是必须的：`worker_once` 先 open 再 subscribe，中间死掉就会走到这里。
  - `spawn_reader` 的读分支重写：`Some(Ok(Text))` 正常处理；`Close` / `Err` / `None` → `break`；其余帧 `continue`。原来读错误走 `continue`，会在坏 stream 上**忙等自旋**且永不 `mark_dead`。
  - 事件投递改为**持锁 send、不 clone Sender**（clone 会把 `Closed` 一直拖到 clone 消失）。

### P0-4 —— 已完成

- `fetch_intercept.rs`
  - `worker_once` 加 5s `health` tick（`MissedTickBehavior::Delay`）。
  - 心跳做两件事：① `conn.is_closed()` 快速判定（reader/writer 已报死的情形）；② **主动发 `Target.getTargets` 探针**（1.5s 上限），连丢 2 次判定连接不可用 → `return Err`。
  - **只查 `is_closed()` 是不够的**：那只在 reader 退出后才为真，而真正的半开连接上 reader 正安静地卡在 `stream.next()`。没有探针，P0-4 会漏掉"静默死亡"这一整类。
  - 探针只把 `timeout waiting for CDP` 计为失败；协议错误（引擎不认这条命令）重置计数，避免变成无脑重启。
  - `run_worker` 记 `attempt_started`，存活 ≥30s 则把 `backoff_ms` 复位到 300（原来只涨不落，一次抖动之后每次重连都白等 5s）。

### 验证

- `cargo check --all-targets` → exit 0（11.55s，日志 `_tmp/check-2208.log`）
- `cargo test --test coherence` → **84 passed / 0 failed**（日志 `_tmp/coh-2208.log`）
- 未跑 tsc / vitest：本次无前端改动。

新增两条静态守卫（`tests/coherence.rs`）：
- `intercept_never_swallows_lagged_events`：`fetch_intercept` 必须 `events.recv_strict()`、**不得**出现 `events.recv()`、必须显式处理 `Recv::Lagged(n)`、`resume_target` 存在且放行点 ≥3。
- `cdp_worker_has_a_death_signal_and_a_watchdog`：`mark_dead` 必须 `lock_events().take()`；worker 必须有心跳、必须发 `Target.getTargets` 探针、必须返回 `Err` 触发重建、必须有 `CloseConnOnDrop`。

### 未做（下一步）

- **上机实测**（§8.3 矩阵）：本次只做到编译 + 静态守卫，真实 CDP 行为（探针延迟、重建后的 target 重枚举）没有跑过。
- `call_timeout` / `recv_strict` 的运行时单测：需要一个假 CDP 服务器（可考虑 `tokio_tungstenite::accept_async` 起个回环）。
- P1-1（断点 park 超时自动放行）、P1-2（`reset_whitelist` 不改 scope）、P2（attach 移出主循环 / mpsc 分流）。
- 已知未覆盖：**`recv_strict` 的重建是"整条连接重来"** —— 重建瞬间在飞的请求和已建立的 WS 帧归属会丢（§5.1 残留项 B），这是设计取舍，不是遗漏。

## 13. 实现记录（2026-12-05）—— 上机实测 + 循环体卡死看门狗

### 13.1 报障来自旧版，不是修复无效

- 报障时机器上在跑的是 `D:\forxybrowser\forxybrowser.exe` **2.0.19**（PID 39852，2026-12-04 18:21 启动，至今没重启过）。
- 二进制取证：`rebuilding to re-attach` / `died mid-session` / `event bus lagged` / `unresponsive` 四个标记串在 2.0.19 里**一条都没有** —— §12 的 P0 修复它一个都不含。
- 02:21 打出来的 2.0.20（`src-tauri/target/release/forxybrowser.exe`）含这四条标记，但**从未运行过**；它也不含本节的看门狗标记 `closing the connection so it is rebuilt`。
- 真实日志里的现场（`launcher-stderr.log`，配置 `7b1a192e…`，一次启动之后紧接着出现）：

  ```text
  [traffic-stats] worker …: Network.enable C72D…: timeout waiting for CDP Network.enable
  [packet-capture] Network.enable … session 7DBB…: timeout waiting for CDP Network.enable
  [net-intercept] worker …: setUserAgentOverride D727…: CDP Emulation.setUserAgentOverride: "CDP socket closed"
  [net-intercept] worker …: Fetch.enable D727…: CDP connection is closed
  ```

  读法：一个新 target 被冻住了（另外两个 worker 对它的 `Network.enable` 都超时 —— 被冻的渲染进程不回包），而唯一能放行它的拦截 worker 恰好在给它装拦截时连接断了，放行发进了已关闭的连接。叠加下面 13.2 的第 3 条（冻结它的客户端断开并不会自动解冻），这个标签页永久转圈，旧版 worker 也不重建。指纹检测页同理：它是对实例第一个页面求值，页面冻住就只能等满 CDP 的 30s 超时。

### 13.2 引擎实测行为（内核 156，headless，2026-12-05）

1. **页面打开的标签页**（`window.open`，等同点 `target=_blank` 的链接）会被 `waitForDebuggerOnStart` 真的冻住，直到有人发 `Runtime.runIfWaitingForDebugger`；开着它的 `window.open()` 调用本身也会阻塞到弹窗被放行。
2. **经 CDP `Target.createTarget` 开的标签页**虽然也上报 `waitingForDebugger=true`，却**没有真的被冻**：主文档请求约 9ms 就发出。所以验收必须以页面弹出的标签页为准，拿 `createTarget` 做负对照会「通过」得毫无意义。
3. **冻结它的客户端断开，不会自动解冻**；任何一条会话显式发 `runIfWaitingForDebugger` 都能解冻（约 5–12ms）。
4. **新连接 `setAutoAttach` 会重新 attach 所有现存 target**，包括还冻着的那个 —— 这是「worker 重建即自愈」的根据。
5. 给还在等待的 target 发渲染进程类命令（实验里是 `Runtime.evaluate`）会顺带把它放出来，而这条命令本身可能永远不回包。排查时看到「第一个弹窗正常、第二个冻住」多半是这个假象，产品代码不走这条路。

### 13.3 新增：循环体卡死看门狗（`fetch_intercept.rs`）

- **问题**：P0-4 的心跳只在循环回到 `select!` 时才被评估。循环体里不设超时的数据面调用（`Fetch.continueRequest` / `failRequest` / `fulfillRequest` / `continueResponse`）一旦等不到回包，心跳永远轮不到 —— worker 不报错、不重建，之后每个被拦下的请求、连同新标签页的 attach + 放行，全部排在它后面。真实日志里流量/抓包两个 worker 的 `Network.enable` 超时说明「会话不回包」在这台机器上确实会发生。
- **做法**：独立任务每 5s 检查「循环有多久没转完一圈」。循环每圈在圈头报时；空等时由 1s 的 `alive_tick` 报时。超过 20s 没动就 `conn.close()`：卡住的那次调用立刻拿到错误返回，循环体走完回到 `select!`，看到总线已关闭（P0-1）才去重建。`StallWatchdog` 随 `worker_once` 返回自动停。
- **判定线为什么是 20s**：审过循环体里全部 await 点 —— 控制面 4 个调用各 3s 上限；数据面只有上面 4 个判决调用，正常毫秒级（回包只表示网络服务已受理，不等真正的网络 I/O）；缓存回填的响应体读取在后台任务里（`spawn_public_cache`）。没有合法超过 20s 的迭代。
- **代价**：触发时这条连接上已暂停的请求会丢掉判决、按原样放行（同 §5.1 残留项 B），换来的是之后的一切恢复。
- 顺带修掉：`bp_tick` 里重发 `Fetch.enable` 原来没带超时，现在是 `call_on_timeout(…, CONTROL_TIMEOUT)`。
- 静态守卫：`tests/coherence.rs` 的 `intercept_loop_has_a_stall_watchdog`。

### 13.4 真机验证（`tests/new_tab_live.rs`）

走应用自己的启动路径（`launch_profile_opts`）起临时实例，以「环回服务器收到了这个标签页的主文档请求」为硬证据。两个负对照和「卡死」「连接中途断」两种故障靠临时钩子注入，验证完已全部移除，不进仓库。

| 场景 | 结果 | 证据 |
|---|---|---|
| 关闭 worker 的放行（负对照） | **失败**，符合预期：弹出的标签页一个请求都发不出；测试连接手动放行后 8.6ms 解冻 | `newtab-negA.log` |
| 正常：10 个弹窗 + 3 个 `createTarget` + 空白页 | **通过**：弹窗 23–32ms，空白页 JS 17–22ms 回话 | `final-live.log` |
| worker 重建连接之后再开 6 个 | **通过**：23–32ms | `final-live.log` |
| `*` 规则把每个请求（含主文档）拦下 | **通过**：22–52ms，请求头改写生效 | `final-live.log` |
| 循环体卡死 + 看门狗 | **自愈**：24.6s 关连接 → 重建 → 卡住期间打开的标签页 24.96s 自行加载，之后 38–44ms | `m-stall3.log` |
| 循环体卡死 + 关掉看门狗（负对照） | **失败**，符合预期：45s 内没恢复，手动放行 7.9ms 解冻 | `m-negB4-1.log` |
| 重放 13.1 的日志事故（装拦截时连接断） | **自愈**：`CDP event bus closed` → 重建 → 那个放行丢失的标签页 23.9ms 开始加载 | `m-inc1.log` |

**指纹检测这条路径**（`fingerprint_detect` → `detect::run`，完整采集脚本）：窗口刚启动约 4.5s 回 33 个字段，worker 重建后约 4.3s，开过 16 个标签页之后 0.5–0.8s。也就是说健康状态下检测页本来就会转 4–5 秒（音频 / GPU / WebRTC 探测的固有耗时），不是卡死。`detect::run` 及其下游每个等待都有上限（握手 10s、单次调用 30s），不存在无限转圈的可能；页面冻住时表现为转 30s 后报错。

以上日志在 `_tmp/`（已 gitignore，仅作本机证据）：`final-live.log`、`newtab-negA.log`、`m-stall3.log`、`m-negB4-1.log`、`m-inc1.log`。

测试卫生：收尾时先等进程跟踪器把「engine exited」记进 scratch 日志，再还原配置根 —— 否则那一行会写进**真实**的日志目录（修之前今天写进去过 4 条）。

### 13.5 仍未做

- P1-1（断点 park 超时自动放行）、P1-2（`reset_whitelist` 不改 scope）、P2。
- §8.3 的手工项：界面里 Ctrl+T / 「+」开的标签页无法在 headless 下自动化（推断与页面弹出的同类）；长跑 30 分钟、断网恢复。
- 带界面的实测（本次全部 headless）。
