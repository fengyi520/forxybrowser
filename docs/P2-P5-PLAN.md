# P2-P5-PLAN — Connection 领域模型 / 解析器注册表 / 聚合下沉 / 可观测性

> 状态：**已全部落地**（2026-09-17，B1-B5 五批全部提交，提交号见文末）。
> 前置：P0（存储+索引）与 P1（CDP 连接层 + seq 游标）已落地。
> 硬约束：现有字段只增不改；REST 路由、Tauri 命令名、MCP 工具名不变（只新增）；
> 每批独立可编译 + 过四项验证（cargo check --all-targets / coherence / tsc / vitest）。

## 落地记录（2026-09-17，与计划的差异见 §7）

| 批 | 提交 | 内容 |
|---|---|---|
| B1 | `82e077c` | `ws_id` 贯通：`PacketRecord`/`PacketSummary` 增 `ws_id`，`PacketFramesPanel` 优先按连接精确归属 |
| B2 | `f5335f3` | 重定向链：每跳一条记录（`{key}#r{n}` + `redirect_of` 回链），HAR 加 `_redirectOf`；顺手修 `har_timings` 两个存量 bug |
| B3 | `acb7c97` | 解码器注册表 `packet_decode.rs`（sse/json/msgpack/grpc/base64-text），REST `/:pid/decoded` + Tauri `packet_decode` + MCP `decode_packet`；WS text 分片重组（`FrameStore::append_continuation`） |
| B4 | `1fab490` | 聚合下沉 `packet_capture::aggregate`（host/method/type/status 四维），REST `?by=` + Tauri `packet_aggregate` + MCP `aggregate_packets` + CLI `aggregate` |
| B5 | `8d9209d` | 可观测性：store `inserted()` 计数 + per-profile `PACKET_STATS`（bus_dropped/sink_errors）+ `status_json.stats` 段（含 CDP ConnStats 快照）+ 前端状态条红色告示 |
| 收尾 | 本提交 | 文档 |

## 现状取证（写方案前逐点核实过）

| # | 事实 | 位置 |
|---|---|---|
| 1 | 记录 id = `"{session}::{requestId}"`，而帧的 `ws_id` = 裸 `requestId` → **两边对不上**，帧面板只能按 URL 归组（还是通配符匹配） | `packet_capture.rs` finalize(:1918) vs 帧事件(:1471) |
| 2 | `redirectResponse` 到来时 inflight **原地覆盖**：前一跳的 URL/method/headers 全丢，最终记录只剩最后一跳 → 重定向链不可见，HAR 里也只有一行 | `on_request_will_be_sent`(:1731-1762) |
| 3 | WS 帧事件带 `opcode`（0 = continuation），但落到 FrameStore 时分片各存各的 → 大消息被拆成多帧 | 帧事件分支(:1468-1505) |
| 4 | body 只有 text/base64 区分，无结构化解析；AI 分析走 LLM，本地结构化解码为零 | `packet_ai.rs` |
| 5 | 域名树/泳道/统计的聚合逻辑在前端 `PacketViews.tsx`，CLI/MCP 拿不到聚合结果 | `PacketViews.tsx:26-87` |
| 6 | 可观测性：store 有 `evicted()`，`CdpConn` 有 `ConnStats`（P1 顺手建的），但采集面的逐出/事件丢弃/落盘失败**没有汇总出口**，落盘失败只静默重开 | `status_json`(:201) / `sink_append`(:260) |

## B1（P2）`ws_id` 贯通 —— 帧按连接精确归属

- `PacketRecord` / `PacketSummary` 增加 `ws_id: Option<String>`（`#[serde(default)]` / `skip_serializing_if`）：`finalize` 里 `type ∈ {WebSocket, EventSource}` 时 = CDP `requestId`。旧 JSONL / HAR 导入无此字段 → `None`，前端自动退回 URL 匹配。
- `PacketFramesPanel` 查询优先带 `ws_id`（FrameStore 的 `by_ws_id` 索引，精确），无 `ws_id` 的老记录仍走 `url` 通配。
- 测试：JSONL 灌一条 `type: "WebSocket"` + `ws_id` 的记录 → `list_query` 断言 summary 带 `ws_id`（同时证明旧数据缺字段也能读）。

## B2（P2）重定向链 —— 每一跳都是一条记录

- `Inflight.hops: u32` 计跳数。`redirectResponse` 到来时：
  1. 把当前 inflight **收尾成一条完整的 hop 记录**（id = `"{key}#r{n}"`，status/mime/headers/timing 来自 `redirectResponse`，无 body —— 响应已经交出去了，getResponseBody 拿不到）；
  2. inflight 原地更新为下一跳（`p.request` 的 URL/method/headers），`hops += 1`。
- `PacketRecord.redirect_of: Option<String>`：最终记录指向前一跳，hop 记录指向前一跳（链可倒着走 `get()`）。id 规则：最终记录仍是原来的 `session::requestId`（**id 不变，下游全兼容**），hop 记录加 `#r{n}` 后缀。
- HAR：`_redirectOf` 扩展字段（Chrome 的 `_redirect*` 风格）；`redirectURL` 本来取自响应 Location，不动。
- 抽出 `pub fn redirect_hop_record(...)` 纯函数供 worker 与集成测试共同使用。

## B3（P3）解析器注册表 —— 本地结构化解码插件点

- 新模块 `src-tauri/src/packet_decode.rs`：
  ```rust
  pub trait BodyDecoder: Send + Sync {
      fn id(&self) -> &'static str;
      fn probe(&self, rec: &PacketRecord) -> bool;
      fn decode(&self, rec: &PacketRecord) -> Option<Value>;
  }
  pub fn decode_record(rec: &PacketRecord) -> Option<Value>;  // 注册表按序 probe
  pub fn decoders() -> Vec<&'static str>;                     // 前端/MCP 可枚举
  ```
- 内置解码器（probe → decode）：
  - `sse`：mime `text/event-stream` 或 body 有 `event:`/`data:` 行 → 事件数组（event/data/id/retry）；
  - `json`：mime json 或 body 以 `{`/`[` 开头且能解析 → 键数/深度/类型分布 + pretty（截断）；
  - `msgpack`：b64 body 首字节是 msgpack marker → `rmp` 解码为 `Value`（新依赖 `rmp = "0.8"`，纯 Rust）；
  - `grpc`：b64 body 首字节 `0x00` + 4 字节大端长度吻合 → 报"gRPC 长度前缀帧，无 schema 不解字段"；
  - `base64-text`：b64 且解码后是合法 UTF-8 → 解码文本（兜底，最后试）。
- WS continuation 重组：`push_frame` 对 `opcode == 0` 的 text 帧，追加到同 `ws_id` 的最后一个 text 帧（`FrameStore::append_to_last`，尊重 `MAX_FRAME_BYTES`）；binary 分片只落独立帧（b64 无法安全拼接）。persist 行保持原样（落盘是事件日志，重组是读时语义）。
- 出口：REST `GET /profiles/:id/packets/:id/decoded`、Tauri `packet_decode`、MCP `decode_packet`；detail 面板「响应」Tab 底部加「结构化解析」块。

## B4（P4）聚合下沉 —— 无 UI 消费方能拿聚合结果

- `packet_capture::aggregate(profile_id, by) -> Value`：锁内一次遍历 store，`by ∈ {host, method, type, status}`（host 用 `url::Url::host_str()`，status 按类目）。每桶 `{key, count, errors, bytes, total_ms, avg_ms, max_ms}`，按 count 降序；`bytes = encoded_data_length ?? body 长度`。
- 出口：REST `GET /profiles/:id/packets/aggregate?by=host`、Tauri `packet_aggregate`、MCP `aggregate_packets`、CLI `aggregate`。
- **前端分组树不改**：它需要组内明细联动，且只看"已加载的页"；后端聚合是全量口径，服务 CLI/MCP。两份数据口径不同是刻意的，文档里写明。

## B5（P5）可观测性 —— 把"丢了多少"变成可查的数

- 计数器分两层：
  - **存储层**（可测）：`PacketStore` / `FrameStore` 增加 `inserted()`（`AtomicU64`），与既有 `evicted()` / `bytes()` 并列 → `store.stats()`；
  - **采集层**（真实 worker 路径）：per-profile `CaptureCounters{bus_dropped, sink_errors}`（`PACKET_STATS` 静态表，AtomicU64）。`push_record/push_frame` 的 bus `send` 返回 `Lagged(m)` → `bus_dropped += m`；`sink_append` 打不开/写失败 → `sink_errors += 1`（替换静默重试）。
- `status_json` 增加 `stats` 段：`{store:{inserted,evicted,bytes}, frames:{inserted,evicted}, bus_dropped, sink_errors, cdp:{worker 的 ConnStats 快照 | null}}`。
- 前端状态条在数值 > 0 时显示「已逐出 N」「事件丢弃 N」（红色，提示调大缓冲上限）；MCP `packet_status` 的描述补 stats 说明。
- 测试：store/frames 的 `inserted/evicted` 用现有 coherence 模式直测；bus/sink 计数在真实 worker 路径里，注明不覆盖。

## 批次与提交顺序

| 批 | 提交 | 依赖 |
|---|---|---|
| B1 | `feat(packets): attach socket frames to their connection via ws_id` | — |
| B2 | `feat(packets): keep every redirect hop as its own record` | — |
| B3 | `feat(packet-decode): add a body decoder registry with sse/json/msgpack/grpc` | — |
| B4 | `feat(packets): aggregate captured traffic on the backend` | — |
| B5 | `feat(packets): expose capture observability counters` | — |
| 收尾 | `docs(p2-p5): record what shipped` | 全部 |

## 待确认的取舍（已按建议执行，可随时改）

1. 重定向 hop 记录**不取 body**（响应已交出，CDP 拿不到）——hop 记录 `has_body=false`。
2. HAR 的 WS 帧导出**不在本批**（HAR 1.2 无标准字段，Chrome 的 `_webSocketMessages` 是私有扩展）→ 留给归档格式（已有 frames JSONL）。
3. 前端分组树**不吃后端聚合**（需要组内明细 + 只看已加载页），后端聚合面向 CLI/MCP。
4. `rmp` 是本轮唯一新增依赖。

## §7 实施时发现的计划偏差（全部已按实际语义落地）

1. **msgpack 用 `rmpv` 而不是 `rmp`**：`rmp` 0.8 只有底层编解码原语，带类型的 `Value` 枚举和 `read_value` 在伴生 crate `rmpv` 里。`rmpv::decode::read_value` + 剩余字节检查给出"全量消费单一值"的严格语义 —— 这是 sse→json→msgpack→grpc 兜底链不被误吞的关键。
2. **B2 顺手修了 `har_timings` 两个存量 bug**：(a) `wait` 找 `receiveHeadersStart`，但 CDP `ResourceTiming` 只有 `receiveHeadersEnd` → wait 恒为 -1；(b) `ms()` 把 CDP 毫秒字段再 ×1000 → 所有阶段被放大 1000 倍。存量测试从未断言过 timings，所以一直没暴露。
3. **`bus_dropped` 计数挂在 websocket 接收端**（`api.rs` 泵的 `RecvError::Lagged(n)` 分支），不是计划里写的"push_record 的 bus send 返回 Lagged" —— tokio broadcast 的发送端 `send` 只在无接收者时报错（不算丢），Lagged 是接收端语义。没有消费者的 profile 恒为 0。
4. **store 计数器用普通 `u64`**（与既有 `evicted` 字段一致，访问都在 STATE 锁内），不是计划里的 AtomicU64；只有跨锁的 `PACKET_STATS`（bus_dropped/sink_errors）才是 atomic。
5. **`avg_ms` 的分母是有 duration 的记录数**（`timed`），error/未完成记录不稀释平均值 —— 计划没写这个口径，实施时定下的。
6. **sink 失败保留"下次 append 重开句柄"的恢复行为**，只加计数，不改成 fail-fast —— 落盘是尽力而为的日志，主存储在内存，fail-fast 反而伤采集。
7. **B5 的 `stats.cdp`** 通过 `WorkerHandle.cdp_stats`（`Arc<Mutex<Option<Arc<ConnStats>>>>`）共享 worker 独占连接的计数器，重连时覆盖 —— 计划只说"worker 的 ConnStats 快照"，机制是实施时定的。
8. **WS 分片重组的落盘口径**：persist 行保持分片原样（事件日志），重组只是内存读时语义；归档装载回的分片也不再拼 —— `push_frame` 只在实时路径做重组（`FrameStore::insert` 本身不做，否则 `replace_all` 装载归档时会误拼）。
