# P0-PACKET-STORE-PLAN — 抓包存储抽象层与索引

> 状态：**待评审（未改任何源码）**
> 提出：2026-09-16，源自抓包模块架构级差距评估（P0 项）
> 范围：**只做数据面**。不含 P1 CDP 连接层、P2 流/会话模型、P3 协议解码插件、P4 聚合下沉、P5 可观测性。
> 硬约束：Tauri 命令签名、REST 路由、MCP 工具、前端 `PacketSummary`/`PacketListResult` 契约 **零改动**。

## 0. 一句话目标

把抓包数据面从「一个全局 `Mutex` 包着 `HashMap<profile, VecDeque<PacketRecord>>` + 持锁全表扫描」
换成「**按 profile 分片的状态 + 带索引的主存储 + 可复用的持久化写入器**」，
使得 `get(id)` 从 O(n) 变 O(1)、带域名/状态过滤的查询不再扫全表、断言不再 O(n²)、落盘不再逐条 open。

---

## 1. 现状问题（源码基线，改造前）

| # | 问题 | 证据（`src-tauri/src/`） | 后果 |
|---|------|--------------------------|------|
| 1 | 单一全局锁，所有 profile 争用 | `packet_capture.rs:218` `static STATE: LazyLock<Mutex<State>>`；`State { captures: HashMap<String, ProfileCapture> }` | 任一 profile 的查询会阻塞其他 profile 的采集写入；查询持锁期间全文匹配，锁持有时间与数据量成正比 |
| 2 | 主存储无索引、无稳定主键 | `ProfileCapture.records: VecDeque<PacketRecord>`（`:205`） | 只能用下标；`pop_front` 后下标全部漂移，无法建索引 |
| 3 | `get(id)` 线性查找 | `:998` `cap.records.iter().find(\|r\| r.id == id)` | O(n)，且每次都要拿全局锁 |
| 4 | `list_query` 持锁全表扫描 | `:958` 锁内 `for r in cap.records.iter().rev()` + `record_matches`（含 `text_hit` 搜 body） | 每次查询 O(n)；全文搜索命中 body，锁持有时间被放大 |
| 5 | 查询无提前终止 | `:969` 先收集全部命中，再 `out.truncate(limit)` | 要 50 条也得扫完 n 条 |
| 6 | 落盘逐条 open/append | `:688`、`push_frame:339` 每条记录一次 `OpenOptions::new().append().open()` | 高频页面下 syscall 数量与记录数成正比 |
| 7 | 序列化在锁内 | `:679` `serde_json::to_string(r)` 在 `STATE` 锁内执行 | 拉长锁持有时间（大 body 尤其明显） |
| 8 | 内存无上限 | `DEFAULT_BUFFER_SIZE = 0`（`:42`），单条 body 上限 1 MiB（`:43`） | 内存随流量线性增长，无字节预算概念 |
| 9 | 重启后无法查历史 | `capture_targets`（`:712`）只列 JSONL 文件名与内存 key，**不读内容**；`list_query` 只看内存 | 重启后历史 profile 出现在下拉框里，点进去却是空的 |
| 10 | 断言路径 N+1 → O(n²) | `test_case.rs:545` `body_lookup` 闭包在断言评估中逐条调 `packet_capture::get()`；`MAX_OBSERVED = 5000`（`:29`） | 最坏 5000 次全表扫描 × 每次 O(n) |
| 11 | 归档整体克隆+序列化 | `archive_save:519-537` 先 `.cloned().collect()` 全量 records 与 frames，再整体 `to_string` | 大缓冲下内存峰值翻倍 |

**保留不动的好设计**：`push_record` 的广播在锁外 send（`:695`）；采集（只读 Network）与改写（Fetch）分属两个 worker；三出口都是薄封装。

---

## 2. 验收指标（可测，不靠感觉）

| 指标 | 现状 | 目标 | 测法 |
|------|------|------|------|
| `get(id)` 复杂度 | O(n) | O(1) | 单元测试断言比较次数（见 §7） |
| `list_query` 带 domain 过滤的比较次数 | = n | ≤ 候选集大小 | 测试注入计数器，断言 ≤ 命中数 + 常数 |
| `list_query` 提前终止 | 否 | 命中数达 limit 即停 | 计数器断言「未访问的记录数 > 0」 |
| 断言路径取 body 次数 | O(n²)（每次 O(n) 查找） | O(n)（一次取全量） | `test_case` 测试断言 `get` 调用次数 == 0 |
| 落盘 open 次数 | 每条 1 次 | 每会话 1 次 | 代码审查 + 单元测试用计数 sink |
| 内存上限 | 无 | records / 总字节 / frames 三阈值 | 逐出测试断言 `len()` 与字节数 |
| 重启后历史可查 | 否 | 尾部装载最近 N 条 | 集成测试写 JSONL → 装载 → 查询 |
| 前端契约 | — | 零改动 | `tsc --noEmit` 0 错 + `vite build` + `vitest` 全绿 |

---

## 3. 设计决策

### 3.1 主存储：`BTreeMap<u64, PacketRecord>`（seq → record）

- **为什么不用 `VecDeque` 继续**：`pop_front` 使任何下标索引失效；要建索引就必须有**稳定主键**。
- **为什么不用 `HashMap<u64, _>` + 单独排序**：查询要「按 seq 倒序 + 提前终止 + 按 seq 范围裁剪」，
  `BTreeMap` 的 `range(..).rev()` / `pop_first()` 天然满足；`HashMap` 还得额外维护有序结构。
- **内存开销**：`BTreeMap` 每节点约 40 B 开销，2 万条 ≈ 800 KB，可接受（相对 1 MiB/条的 body）。
- **语义映射**：`VecDeque::push_back` → `BTreeMap::insert(seq, rec)`；
  `pop_front`（逐出最旧）→ `pop_first()`；`iter().rev()` → `range(..).rev()`；`len()` 不变。

### 3.2 不做 trait 多态（有意）

`PacketStore` 用**具体类型**，不用 `dyn PacketStore`。理由：

1. 存储后端只有一种（进程内），持久化是**旁路 sink**而不是"另一种后端"；
2. `dyn` 会把生命周期与锁边界复杂化（`Box<dyn ... + Send + Sync>` 与 `&mut` 借用冲突）；
3. 现有代码大量 `with_capture(profile_id, |c| ...)` 闭包模式，换成 trait object 要重写全部调用点。

**"统一"体现在**：内存主存储、JSONL sink、归档、基线**共用同一套序列化/反序列化函数与同一份索引重建逻辑**，
而不是共用同一个 trait 对象。

### 3.3 `seq` 的来源与兼容

```rust
pub struct PacketRecord {
    /// 进程内单调递增序号（同类内唯一），主存储与索引的稳定主键。
    /// 旧 JSONL 无此字段：serde default 0，装载时按文件行号回填。
    #[serde(default)]
    pub seq: u64,
    // ... 现有字段全部不变
}
```

- `seq` 由**每个 profile 独立的计数器**发号（`ProfileCapture.next_seq: u64`），不跨 profile 共享。
- 不写进 `PacketSummary` → **前端契约不变**。
- 装载旧文件时：`seq = 行号 + 1`（保证单调），并重排以保证与实际顺序一致。

### 3.4 索引结构（全部在主存储同一把锁内维护）

```rust
struct PacketIndex {
    /// id → seq，消灭 get(id) 的线性查找。
    by_id: HashMap<String, u64>,
    /// host → seq 集合（倒序取用），支持精确域名与后缀匹配。
    by_host: HashMap<String, BTreeSet<u64>>,
    /// 状态类 → seq 集合。0=1xx,1=2xx,2=3xx,3=4xx,4=5xx,5=error/failed。
    by_status: [BTreeSet<u64>; 6],
    by_method: HashMap<String, BTreeSet<u64>>,
    by_kind: HashMap<String, BTreeSet<u64>>,   // CDP resource type
}
```

**一致性铁律**：索引与主存储**只能在同一 `&mut PacketStore` 方法内**同时更新
（`insert` 同时写主存储 + 4 类索引；`evict` 同时删）。禁止外部直接操作 `records`。
这是用**类型可见性**保证的：`records` / `index` 字段私有，只暴露 `insert/get/query/evict/clear/len`。

**不进索引的谓词**（走候选集过滤）：`url` glob、`mime` 子串、`min_size`、`slower_than`、`q` 全文。
全文搜索需要 body 扫描，P0 不为它建倒排索引（见 §10）。

### 3.5 内存预算与逐出

```rust
pub struct MemoryBudget {
    max_records: usize,      // 默认 20_000
    max_total_bytes: usize,  // 默认 64 MiB（body + post_data 计费）
    max_frames: usize,       // 默认 5_000
}
```

- 保留现有 `buffer_size` 语义（`0` = 不限制），**`buffer_size` 优先于 `max_records`**，
  避免破坏 UI 上「不限制 / 500 / 2000 / 10000」四档的既有行为。
- 新增的两个阈值（字节、frames）是**兜底**，防止"不限制 + 大 body"打爆内存。
- 逐出顺序：`seq` 最小者优先（FIFO），直到同时满足两个阈值。
- 每次逐出必须同步从索引移除，并累加 `evicted_total` 计数（供 P5 可观测性使用，P0 先存着）。

### 3.6 持久化：每 profile 一个长驻 sink

```rust
struct JsonlSink {
    path: PathBuf,
    buf: BufWriter<File>,
    dirty: bool,
}
```

- 生命周期：随 `ProfileCapture` 创建/销毁；`clear()` 时关闭并删文件（语义与现在一致）。
- **写入顺序改为三段**（把锁持有时间压到最小）：
  1. 锁外：`serde_json::to_string(&rec)`（用 worker 局部的 config 快照判断要不要持久化）
  2. 锁内：`store.insert(seq, rec)`（更新主存储 + 索引，返回 evicted 列表）
  3. 锁外：`sink.write_line(&line)`（BufWriter，必要时 flush）
- **flush 策略**：每 64 行或每 250 ms（`tokio::time::interval`）flush 一次；`stop_worker` 时强制 flush。
  崩溃最多丢最后 ~250 ms 的抓包记录——对追加日志可接受。
- **worker 持 config 快照**：`configure()` 本来就 `refresh_worker()`（先 stop 再 spawn），
  所以 worker 内部缓存 `PacketCaptureConfig` 不会陈旧，可省掉每条的读锁。

### 3.7 历史装载：`PacketSource`

```rust
pub enum PacketSource {
    Live,                                    // 进程内缓冲
    Persisted { path: PathBuf, loaded: usize }, // 从 JSONL 尾部装载
}
```

- 新命令 `packet_load_persisted(profileId, limit?)` → Tauri 命令 + REST `POST /profiles/:id/packets/load-persisted` + MCP 工具。
- **尾部装载**：`file_len` → 从尾部按 64 KB 块回读 → 逆序按行切分 → 解析到 `limit` 条为止再正序入 store。
  避免把整个 JSONL 读进内存（一个跑了几天的 profile 文件可能上百 MB）。
- 装载后 `list_query` / `get` 对历史数据**一视同仁**（同一个 store），索引照常建立。
- 装载上来的记录 `source = Persisted`，UI 可标注"历史"（前端可选，P0 不强制）。

### 3.8 `frames` 处理

`frames` 同步换成 `BTreeMap<u64, WsFrame>` + frames 专用 seq（与 record 分开计数），
`by_ws_id: HashMap<String, BTreeSet<u64>>` 索引，让「按连接筛帧」（`packet_frames` 的 `ws_id` 参数，`:347`）
不再全表扫。

---

## 4. 查询执行计划

### 4.1 算法

```
fn query(store, q) -> Vec<PacketSummary>:
    limit = q.limit.unwrap_or(K)
    # 1) 选选择性最高的索引做候选集（返回 seq 的降序迭代器）
    cand = None
    if q.domain:      cand = pick_smallest(cand, by_host[domain] + 后缀匹配)
    if q.status:      cand = pick_smallest(cand, by_status[class])
    if q.method:      cand = pick_smallest(cand, by_method[method])
    if q.kind:        cand = pick_smallest(cand, by_kind[kind])

    # 2) 有索引：按 seq 降序遍历候选集；无索引（只有 q / url / mime / size）：按 seq 降序遍历全量
    out = []
    for seq in (cand or all).rev():
        r = store.get_by_seq(seq)
        if not remaining_predicates(r, q): continue      # url glob / mime / min_size / slower_than / q 全文
        out.push(summary(r))
        if out.len() == limit: break                      # ← 提前终止
    return out
```

### 4.2 复杂度对比

| 查询形态 | 现状 | 改造后 |
|---|---|---|
| `get(id)` | O(n) + 全局锁 | **O(1)** + 全局锁 |
| `domain=api.x.com`（命中 k 条） | O(n) | O(k·log n) |
| `status=4xx` | O(n) | O(k·log n) |
| 仅 `q=token`（必须扫 body） | O(n) | O(n)（**但支持提前终止**） |
| 无过滤 + limit 50 | O(n) | **O(50)** |
| 断言 n 条取 body | O(n²) | O(n) |

最后两行是体感差异最大的：**开面板就要列 50 条**，现状每次都得把整轮抓包全扫一遍。

---

## 5. 分步实施（每步独立可编译 + 可验证）

> 原则：每一步结束后 `cargo check` 干净、`cargo test --test coherence` 全绿、
> `tsc --noEmit` 0 错。**不追求一次改完**。

| Step | 内容 | 主要改动 | 新增测试 | 风险 |
|------|------|----------|----------|------|
| **S1** | 抽出 `packet_store.rs`：`seq` + `BTreeMap` 主存储 + `by_id` 索引；`ProfileCapture.records` 换成 `PacketStore` | 新文件 ~350 行；`packet_capture.rs` 全部 `records.*` 调用点 | `store_seq_is_monotonic_and_get_is_indexed` | 低（纯替换） |
| **S2** | 补齐 host/status/method/kind 索引 + `query()` 执行计划 + 提前终止 | `packet_store.rs` +`list_query` 改走 store | `query_uses_index_and_terminates_early` | 中（语义要对齐现有 `status_matches` / `url_match`） |
| **S3** | `JsonlSink`（BufWriter 长驻）+ worker 持 config 快照 + 序列化移出锁 | `packet_capture.rs` worker / `push_record` / `push_frame` | `sink_writes_once_per_session` | 中（落盘时序） |
| **S4** | `MemoryBudget`（records / 字节 / frames）+ 逐出同步清索引 | `packet_store.rs` | `eviction_keeps_indexes_consistent` | 低 |
| **S5** | JSONL 尾部装载 + `PacketSource` + 新命令/路由/MCP | `packet_capture.rs`、`lib.rs`、`api.rs`、`mcp/index.js`、前端 `api.ts` | `tail_load_reads_last_n_records` | 中（新增出口，三处要齐） |
| **S6** | `test_case` 一次取全量记录，消除 N+1 | `packet_capture.rs` 新增 `observe()`、`test_case.rs:288/544` | `test_case_observation_has_no_n_plus_one` | 低 |
| **S7**（可选） | 归档改为流式序列化（不整体 clone） | `archive_save`、`vault` 加 writer 接口 | `archive_save_streams_large_buffer` | 中（vault 接口变更） |

**建议落地顺序**：S1+S2 一起做（能立刻拿到查询收益）、S6 紧跟（独立且收益明显）、S3+S4 一起、
S5 单独、S7 视需要延后。

---

## 6. 文件级改动清单

| 文件 | 改动 | 估算 |
|------|------|------|
| `src-tauri/src/packet_store.rs` | **新增**：`PacketStore` / `PacketIndex` / `MemoryBudget` / `query()` / 序列化统一入口 | ~600 行 |
| `src-tauri/src/packet_capture.rs` | 采集与 worker 保留；存储相关迁出；`push_record` / `push_frame` / `list_query` / `get` / `clear` / `list_frames` / `archive_*` 改走 store | -400 / +150 行（2206 → ~1900） |
| `src-tauri/src/test_case.rs` | `collect_observed` 改一次取全量记录；`body_lookup` 改查 map | 改 ~30 行 |
| `src-tauri/src/lib.rs` | 注册 `packet_load_persisted` | +3 行 |
| `src-tauri/src/api.rs` | `POST /profiles/:id/packets/load-persisted` | +12 行 |
| `mcp/index.js` | 新工具 `load_persisted_packets` | +12 行 |
| `src/entities/packets/model/api.ts` | `packetLoadPersisted()` | +4 行 |
| `src-tauri/tests/coherence.rs` | 6 条新测试（见 §7） | +250 行 |
| 前端其余 | **不改** | 0 |

---

## 7. 测试与验证

### 7.1 新增 coherence 测试（沿用现有集成测试风格）

| 测试名 | 断言要点 |
|--------|----------|
| `store_seq_is_monotonic_and_get_is_indexed` | 插入 3 条 → `seq` 递增；`get(id)` 返回值正确；**注入计数器断言比较次数为 1** |
| `query_uses_index_and_terminates_early` | 造 2000 条（100 条 A 域名）→ `domain=A, limit=10`：断言「被 `record_matches` 访问的记录数 ≤ 100」且「槽位未满时即停止」 |
| `eviction_keeps_indexes_consistent` | 超预算插入 → 断言 `len()==max`、被逐出的 id 在 `by_id` 中消失、`query` 不再返回它 |
| `tail_load_reads_last_n_records` | 写 500 行 JSONL → `load(limit=50)` → 断言取到的是**最后** 50 行且顺序正确 |
| `legacy_jsonl_without_seq_is_backfilled` | 手写无 `seq` 字段的行 → 装载后 `seq` 单调且唯一 |
| `test_case_observation_has_no_n_plus_one` | 断言运行用例期间 `get()` 调用次数为 0（用计数器） |

### 7.2 现有验证四连（回归）

```powershell
# 前端（应零改动、零错误）
& $node node_modules\typescript\bin\tsc --noEmit
& $node node_modules\vitest\vitest.mjs run --reporter=basic
& $node node_modules\vite\bin\vite.js build

# Rust（先注 MSVC 环境）
& cargo check --message-format short          # 期望 0 error、无新增 warning
& cargo test --test coherence                 # 期望 17 + 6 = 23 passed
```

### 7.3 为什么用"比较次数"而不是"耗时"做断言

集成测试里计时抖动大（CI/本机负载），断言毫秒数会变成 flaky 测试。
改为**注入计数器**统计 `record_matches` / `get` 的调用次数，是确定性的等价证明。

### 7.4 实机验证（打包后，需用户双击）

- 跑一轮注册（约 600~2000 请求），观察任务管理器 RSS 是否稳定（不再随流量线性涨）。
- 抓包台打开后立刻可用（不再有"首次列出卡一下"）。
- 重启应用 → 选历史 profile → 点「装载历史」→ 能看到上一轮数据。

---

## 8. 兼容性与回滚

| 项 | 处理 |
|----|------|
| 旧 JSONL 文件 | `seq` 用 `#[serde(default)]`，装载时按行号回填；**不需要迁移脚本** |
| 归档文件格式 | **不改**（P0 内）。S7 若做，读取侧保留旧格式分支 |
| `buffer_size` 语义 | 保留原义（0=不限制），`max_records` 仅作兜底 |
| 前端契约 | `PacketSummary` / `PacketListResult` 字段不变；`PacketRecord` 多一个可选 `seq` |
| Tauri / REST / MCP | 现有签名不变，仅**新增**装载命令 |
| 回滚 | 改动集中在 `packet_store.rs`（新文件）+ `packet_capture.rs`。回滚 = `git revert` 对应提交；S1~S4 与 S5 分属不同提交，可只回滚 S5 |

---

## 9. 默认参数建议

| 参数 | 建议值 | 理由 |
|------|--------|------|
| `max_records`（兜底） | 20 000 | 单轮注册 ~2000 条，留 10 倍余量 |
| `max_total_bytes`（兜底） | 64 MiB | 约等于 64 条满额 1 MiB body，正常页面远低于此 |
| `max_frames` | 5 000 | 维持现状（`DEFAULT_FRAME_CAP`） |
| JSONL flush 间隔 | 64 行 / 250 ms | 崩溃最多丢 250 ms |
| tail 装载块大小 | 64 KB | 兼顾 syscall 次数与内存 |
| tail 装载默认条数 | 2 000 | 与前端一次拉取量一致 |

---

## 10. 明确不做（留待后续）

| 项 | 归属 | 原因 |
|----|------|------|
| `q` 全文倒排索引 | P3+ | body 不入倒排；P0 只做提前终止。倒排需要分词与词表管理，成本高于收益 |
| 磁盘二级索引 / SQLite 后端 | P1+ | P0 的"重启可查"用尾部装载即可满足内嵌场景；真要按任意条件检索历史再引入 |
| CDP 连接层（三处连接合一） | P1 | 与数据面正交，独立价值更高 |
| `Connection`/`Stream` 领域模型 | P2 | 会改变 `WsFrame` 归属语义，需与 P1 同批 |
| 聚合下沉后端 | P4 | 需要新领域模型先行 |
| 前端 `PacketsWindow` 领域 store | P4 | 与聚合下沉同批做更省事 |

---

## 11. 决策点（需老张拍板）

1. **`buffer_size` 与 `max_records` 的关系**：本方案定「`buffer_size` 优先，`max_records` 仅兜底」。
   另一种做法是「直接去掉 `buffer_size` 选项，统一用字节预算」——更干净，但会改变 UI 上的四档下拉。
2. **是否现在做 S5（历史装载）**：它让"重启后能看到上一轮"成立，但要动 Tauri/REST/MCP 三处出口。
   若近期不做，S1~S4+S6 仍是完整可交付的一批。
3. **S7（归档流式化）是否纳入 P0**：不做也不影响正确性，只影响超大缓冲下的内存峰值。
