# P1-CDP-CONNECTION-PLAN — CDP 连接层（长连接池）与查询分页游标

> 状态：**待评审（未改任何源码）**
> 提出：2026-09-17，源自抓包模块架构级差距评估（P1 项）
> 范围：**只做 P1**。不含 P2 Connection/Stream 领域模型、P3 解析器注册表、P4 聚合下沉、P5 可观测性。
> 硬约束：`PacketListResult` 现有字段（`profile_id`/`count`/`packets`）**只增不改**；REST 路由与 MCP 工具名不变。

## 0. 一句话结论

**要做，但必须拆成两片，不要按"三合一"做。**

- **P1-α（做）**：`cdp_min` 的请求/响应路径换成**每 profile 一条长连接 + 常驻 page session**；把两个 worker 里已经存在的那套「reader task + pending/oneshot 路由」抽成公共模块 `cdp_conn.rs` 承载它。**不合并** packet_capture / fetch_intercept 的连接。
- **P1-β（不做）**：三条连接合并成一条、共享一个 event bus、实现真正的「session 单一真相源」。**技术前提决定了它必须合并连接才成立**（见 §2.4），代价是把抓包、拦截、agent 工具绑进同一个故障域，收益只有"去重"。建议延后到 P4 真有需求时再评估。
- **P1-γ（做，独立）**：查询分页游标（`before_seq` + `has_more` + `next_cursor`）。

---

## 1. 现状取证（源码基线）

| # | 问题 | 证据 |
|---|------|------|
| 1 | **热循环里每秒建 3.3 次 CDP 连接** | `scripts.rs:767` `record_poll` 每 300ms 调一次 `cdp_min::evaluate`（`:778`）；`evaluate`（`cdp_min.rs:188`）每次 `attach()` → 新 WebSocket |
| 2 | `attach()` 的固定开销 | `cdp_min.rs:94`：`connect_async`（`:98`）→ `Target.getTargets`（`:104`）→ `Target.attachToTarget`（`:126`），用完即弃 |
| 3 | cdp_min 内部有 **3 种**独立连接写法 | `attach`（`:94`）、`browser_call`（`:511`/`:515`）、`attach_target`（`:720`/`:724`）各自 `connect_async` |
| 4 | 每个自动化步骤一次握手 | `agent_script.rs:80/92/107/112/116/128/137/172`；`scripts.rs:251/254/279/285/299/311/314/324`；`robot.rs:239/246/247/299/308`；`openai_api.rs:1141-1162/1659` —— 20 步脚本 = 20 次 WS 握手 + 20 次 `getTargets` + 20 次 `attachToTarget` |
| 5 | 调用面很大 | 全仓库 `cdp_min::` 调用点 **约 75 处** |
| 6 | 另有 2 处裸连接 | `sync_tabs.rs:114`、`:183`（跨 profile 标签同步） |
| 7 | **两个 worker 的 reader/路由近乎逐行重复** | `packet_capture.rs:1263` `struct Shared` / `:1277` `Worker::call` / `:1362-1381` reader task；`fetch_intercept.rs:987` / `:1005` `call_on` / `:1058-1077` —— 连注释都是同一套 |
| 8 | **Network 事件被投递两遍** | `packet_capture.rs:1444` 与 `fetch_intercept.rs:1241` 对**同一批 page target** 各自 `Network.enable` → 每个网络事件经两条连接各来一次 |
| 9 | session 视图散落 4 处 | `cdp_min::SELECTED_TARGET`（`:67`）、`packet_capture` 局部 `sessions: HashMap<session, TargetMeta>`（`:1401`）、`fetch_intercept` 局部 `sessions: HashSet<String>`（`:1122`）、`fetch_intercept` 的 `pending_resp`/`pending_cache`/`served_*`（`:1107-1120`）全是 `"{session}::{request_id}"` 前缀键 |
| 10 | UI 直接独占 worker 的 socket，不能自己发 CDP | 断点判决只能走 `bp_commands` 队列 + 250ms tick（`fetch_intercept`）；这是"没有可从外部调用的连接句柄"的后果 |
| 11 | 查询无游标 | `PacketQuery`（`packet_store.rs:110-130`）只有 `limit`；`list_query`（`packet_capture.rs:1088`）返回 `{profile_id, count, packets}`，**无 total / cursor / has_more** |
| 12 | 前端一次拉 2000 条 | `PacketsWindow.tsx:140` `limit: 2000`；`replays/index.tsx:847` `limit: 200` |

**保留不动的好设计**：`packet_capture` / `fetch_intercept` **各自独占连接**（一个慢的 Fetch park 不会拖住 Network 观测）；两个 reader task 都把"命令响应"和"事件"分流干净；socket 关闭时把 pending 全部失败掉（`:1376-1380`）。

---

## 2. 设计

### 2.1 新模块 `src-tauri/src/cdp_conn.rs`

抽出的公共实现。**它存在的第一理由不是消重，而是池化需要它**——"可从任意处调用、并发安全的长连接句柄"这个能力目前不存在。

```
CdpConn（由池持有，独占 reader）
 ├─ writer task : mpsc<Value> → sink.send()        ← 命令出口，天然顺序化，不需要 async Mutex
 ├─ reader task : stream.next() → pending(id) 路由 → 其余进 events broadcast
 └─ events      : tokio::sync::broadcast<Value>   ← 支持多方订阅（navigate 等事件驱动逻辑）

CdpHandle（Clone，可从任意处持有）
 ├─ call(session: Option<&str>, method, params) -> Result<Value>
 ├─ browser(method, params)                       ← session = None 的语法糖
 ├─ wait_event(session, method, predicate, timeout) <- 建立在 broadcast 上
 └─ stats() -> { connects, calls, errors, events }  ← 给 P5 与测试用
```

要点：
- `pending` 用 `Arc<Mutex<HashMap<u64, oneshot::Sender<Value>>>>` + `AtomicU64` 发号，`CdpHandle` 才能 clone 后并发调用（现在 `Worker::call` 是 `&mut self`，锁在了 worker 循环里）。
- **超时策略保持现状语义**：packet_capture 的 `call` 有 30s 上限（`cdp_min::CALL_TIMEOUT`），fetch_intercept 刻意**无超时**（靠 reader 掉线时 drain pending 兜底）。抽公共实现时把「有超时 / 无超时」做成参数，别默认统一。
- socket 关闭 → reader drain `pending` 逐个 `error` → `CdpConn` 标记 `dead` → `CdpHandle` 的后续 `call` 返回明确错误（不挂死、不静默）。

### 2.2 池：`cdp_min` 一侧（P1-α 的主体）

```
CdpPool: LazyLock<Mutex<HashMap<String /*profile_id*/, PoolEntry>>>
PoolEntry { handle: CdpHandle, session: String, target_id: String, last_used: Instant }
```

- **取用**：`pool_for(profile_id)` → 有活连接直接返回；无 / `dead` → 重建（`connect_async` + 记住的或第一个 page target + `attachToTarget`）。
- **page session 跟着 `switch_tab` 走**：`switch_tab` 成功后更新 `PoolEntry.{session,target_id}`；老的 `Target.detachFromTarget`。
- **`navigate(wait_load=true)`** 现在靠自己读 socket 等 `Page.loadEventFired`（`cdp_min.rs:222-234`）→ 改为 `handle.wait_event(session, "Page.loadEventFired", ..)`。
- **回收**：`last_used` 超时（建议 5 分钟）或 profile 停止时移除；复用 `Tracker::shared().cdp(profile_id) == None` 作为"浏览器已退出"的判据。
- **不保留旧路径**：不搞"池化 + 每次新建"双路径开关——一旦并存，两种时序会交替出现，排查成本远大于收益。（`RawCall` 的旧实现整体删掉。）

**预期收益**：`record_poll` 从 **3.3 次握手/秒** 降到**整段录制 1 次**；20 步脚本从 20 次降到 1 次；`evaluate` 的往返从「握手 + getTargets + attach + 命令」降到「命令」。

### 2.3 两个 worker 改用 `cdp_conn`

`packet_capture::worker_once` / `fetch_intercept::worker_once` 里的 `Shared` + `Worker` + reader task 替换为 `CdpConn::open(url)` + `CdpHandle`。
- **连接仍然各开各的**（保持故障隔离，§0）。
- 局部状态（`inflight`/`req_urls`/`pending_resp`/`sessions`）**保持局部**——它们已经修过一轮（`req_urls` 必须独立于 `inflight`、session 前缀键），别在这次重构里动语义。
- **附带简化**：`fetch_intercept` 的断点判决可以从 `bp_commands` 队列 + tick 改成直接 `handle.call(...)`（有句柄了）。建议**先不动**，作为独立小批，避免和连接层重构的风险叠加。

### 2.4 为什么「session 单一真相源」不是一个可以单独做的项

**CDP 的 `sessionId` 是 per-connection 的**：在连接 A 上 `attachToTarget` 拿到的 session，无法在连接 B 上寻址。所以只要三个模块各自开连接，就不存在"共享的 session 视图"可言——能共享的只有 `target_id`（那个是浏览器全局的）。

想要真·单一真相源，**必须先合并成一条连接**，那就是 P1-β。P1-β 的账：

| 项 | 收益 | 代价 |
|---|------|------|
| Network 事件不再投递两遍 | 事件量约减半 | 一条 socket 断 = 抓包 + 拦截 + agent 工具全断 |
| session 视图唯一 | 消除 `cdp_min` 与两 worker 的 target 认知分歧 | 需要真正的 event fan-out（多方订阅同一 reader），`fetch_intercept` 的 `Fetch.requestPaused` 与 agent 的 `Runtime.evaluate` 必须共用分发 |
| 少一份 reader/路由代码 | ~80 行去重 | 重构两个已稳定的核心 worker，回归面覆盖整条抓包/拦截链路 |

**判断**：收益是"更省"，代价是"更脆"。P1-α 已经能拿到这次 P1 的**全部用户可感收益**（握手消失），β 只优化资源占用却放大故障域。**建议不做**，除非出现下面任一信号：
- 实测发现 Network 事件重复投递已成为 CPU 瓶颈（现在没有这个数据，应先补 P5 的计数）；
- P4 聚合下沉需要一个"跨模块的实时事件流"（届时再评估，且建议先做成只读旁路，而不是让所有模块共用一条 socket）。

### 2.5 分页游标（P1-γ）

**为什么用 seq 游标而不是 offset**：`seq` 单调递增且**新记录只往高端追加**（`packet_store::insert` 统一发号），所以「从某个 seq 往前往后翻」在并发写入下位置稳定；offset 会因为新包插入而错位、导致重复或漏读。逐出只发生在**低端**（`evict_to_cap` 从最小 seq 删），所以游标失效只会表现为"翻到的页已经没了"，可以显式告知。

**游标定义**：`before_seq`（不含）。遍历时：
- 索引分支：`cands.range(..before)` （`by_*` 都是 `BTreeSet<u64>`，天然支持）
- 全扫分支：`records.range(..before).rev()`

**响应（只增不改）**：
```json
{ "profile_id": "...", "count": 300, "packets": [ ... ],
  "next_cursor": 12345, "has_more": true, "stale": false }
```
- `next_cursor` = 本页最后一条的 `seq`；无更多时 `null`。
- `has_more`：**取 `limit + 1` 条，多出来就说明还有** —— 保持"提前终止"（不加 `total` 的语义，见下）。
- `stale`：`before_seq` 小于当前最小 seq（该页已被缓冲上限逐出）→ 前端重置游标并提示。

**关于 `total`**：**不加**。算准 `total` 就得扫完全部候选，直接摧毁 P0 刚拿到的"凑够 limit 立即停"。UI 的"已过滤 N 条"改为「已加载 N 条（还有更多）」。若确实需要总数，另开一个**显式**的 `packet_count` 命令（谁调谁承担全扫），不要挂在列表路径上。

**帧同理**：`list_frames` 加 `before_seq` / `next_cursor` / `has_more`（`FrameStore::query` 已经在 indexes + 全扫两条路径上）。

**出口改动面**：
- Tauri `packet_list` 已经是 `{ profileId, query }` 整体透传 → 加字段即可；
- REST `GET /profiles/:id/packets` 直接吃 `PacketQuery`（`api.rs:2675`）→ 自动支持；
- MCP `list_packets` 增加 `before_seq` 参数。

**前端（`PacketsWindow.tsx`）**：
- 首屏 `limit: 300`（现在是 2000）；底部「加载更多」按钮 + 触底自动加载。
- 与 **WS 实时流**的组合要理清：首屏是"最新 N 条"，新包 seq 更高 → **前插**，不影响游标；"加载更多"才向后（更老）取。需要显式状态：`loadedOldestSeq`。
- `stale` 时提示「更早的抓包已被缓冲上限逐出」，把游标重置为最新页。

---

## 3. 验收指标（可测）

| 指标 | 现状 | 目标 | 测法 |
|------|------|------|------|
| `record_poll` 的连接建立次数 | 每 300ms 一次 | 整段 1 次 | `CdpConn` 的连接计数（`AtomicU64`）断言 `connects == 1` |
| 20 步 agent 脚本的连接建立次数 | 20 | 1 | 同上 |
| 断线后行为 | 无（每次新建，看不出） | 下一次 `call` 重连一次；旧 pending 全部失败，不挂死 | 注入 socket 关闭 → 断言 pending 被 drain 且 `call` 返回 Err |
| profile 退出后池状态 | — | 池条目被回收 | 断言 `pool.len() == 0` |
| `switch_tab` 语义 | 生效 | 不变（回归） | 切 tab 后 `evaluate` 打到新 target |
| 分页遍历完整性 | 无游标 | 10 页恰好覆盖全量、无重无漏 | 与 `iter().filter(predicate)` 暴力全扫逐条对比 |
| 游标稳定性 | — | 取第一页 → 插 100 条 → 用 cursor 取第二页仍无重无漏 | 确定性断言 |
| 逐出后游标 | — | `stale = true` | 逐出后再用旧 cursor 查询 |
| `has_more` 判定 | — | `limit+1`，且 `scanned` 语义不变 | 复用 P0 的 `scanned` 断言风格 |

---

## 4. 分批提交

1. `feat(cdp): add a reusable cdp connection with a callable handle` — 新模块 + 单测（不发号冲突、pending 不泄漏、掉线 drain、无超时模式）
2. `refactor(capture): move the packet worker onto the shared connection` — 只换实现，行为不变（coherence 必须全绿）
3. `refactor(intercept): move the fetch worker onto the shared connection` — 同上
4. `perf(cdp): pool one long-lived connection per profile` — 池 + 回收 + `switch_tab` 跟随 + `navigate` 改 `wait_event`
5. `test(cdp): assert one connection per recording and per script run` — 连接计数门禁
6. `feat(packet): add a seq cursor to the packet list` — `PacketQuery.before_seq` + `next_cursor`/`has_more`/`stale`
7. `feat(packet): add a seq cursor to the ws frame list` — 帧侧同款
8. `chore(packet): register the cursor params on the rest route and mcp tools`
9. `feat(packets-ui): load the capture list in pages`

每批独立可编译；1 必须在 2 之前，4 必须在 2、3 之后（池要用到公共实现）。9 依赖 6。

---

## 5. 待拍板

1. **P1-α 够不够**（池化但不合并），还是要 P1-β（真合并一条连接）？→ 我建议 α。
2. **首屏分页大小**：建议 300（现在 2000）。
3. **`total`**：建议不加（会毁掉提前终止）；确实要就单开 `packet_count` 命令。
4. **旧路径是否保留**：建议删掉——不留"池化/非池化"开关。
