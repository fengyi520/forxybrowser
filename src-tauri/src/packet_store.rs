//! packet_store.rs — 抓包记录的进程内主存储与索引（P0 数据面）.
//!
//! 主存储是 `BTreeMap<seq, PacketRecord>`：`seq` 是每个 profile 单调递增的
//! 稳定主键，既给出「按到达顺序」的天然排序，也让索引可以只存 seq —— 旧实现
//! 用 `VecDeque`，`pop_front` 之后任何基于下标的索引都会立刻失效。
//!
//! **索引不漂移的唯一保证**：`records` 与 `index` 都是私有字段，只能经由
//! [`PacketStore`] 的方法一起更新（`insert` / `remove_seq` / `clear` /
//! `replace_all`）。不要给外部留任何直接改 `records` 的口子。
//!
//! 查询分两段：「候选集」由索引给出，最终判定由调用方传入的 `matches` 谓词
//! 完成。索引只负责缩小到一个**必然包含全部真实命中**的超集，所以它永远不
//! 会改变查询语义——最坏情况只是退化成全扫。`QueryOutcome::scanned` 记录实际
//! 做过谓词判定的记录数，测试用它断言「索引生效」，而不是断言耗时（耗时会
//! flaky）。

use std::collections::{BTreeMap, BTreeSet, HashMap};

use serde::{Deserialize, Serialize};
use serde_json::Value;

// ======================= 数据模型 =======================

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct PacketRecord {
    /// CDP requestId (unique per attach session).
    pub id: String,
    /// 进程内单调递增序号，主存储与索引的稳定主键。旧 JSONL 无此字段：
    /// `serde(default)` 让它读成 0，装载时由 [`PacketStore`] 重新发号。
    #[serde(default)]
    pub seq: u64,
    pub profile_id: String,
    /// CDP targetId of the window/tab this request came from.
    pub target_id: Option<String>,
    /// Page title snapshot at attach time (window/tab distinguisher).
    pub target_title: Option<String>,
    /// RFC3339 UTC timestamp (Network.wallTime when available).
    pub ts: String,
    pub url: String,
    pub method: String,
    #[serde(rename = "type")]
    pub r#type: String,
    pub request_headers: Value,
    pub post_data: Option<String>,
    pub status: Option<u16>,
    pub mime_type: Option<String>,
    pub response_headers: Value,
    /// Response body when base64Encoded was false (text payloads).
    pub body_text: Option<String>,
    /// Response body as base64 when base64Encoded was true (binary payloads).
    pub response_body_b64: Option<String>,
    /// True when the stored body was truncated by max_body_bytes.
    pub body_truncated: bool,
    /// loadingFailed errorText / blockedReason.
    pub error: Option<String>,
    /// Network.loadingFinished encodedDataLength (not always present).
    pub encoded_data_length: Option<i64>,
    /// Wall-clock duration in ms: loadingFinished/loadingFailed timestamp
    /// minus requestWillBeSent timestamp. None when CDP timestamps are
    /// missing (older persisted JSONL lines).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub duration_ms: Option<i64>,
    /// Time to first byte in ms (responseReceived - requestWillBeSent).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub ttfb_ms: Option<i64>,
    /// HAR-shaped phase breakdown (blocked/dns/connect/ssl/send/wait/receive)
    /// derived from the CDP ResourceTiming on `Network.responseReceived`.
    /// Only present when Chromium actually reported timing for the request.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub timings: Option<Value>,
    /// Protocol as reported by Chromium ("http/1.1", "h2", "h3", ...).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub protocol: Option<String>,
    /// Remote IP address / port of the socket that served the response.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub remote_ip: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub remote_port: Option<i64>,
}

/// One row in the capture list (no body payload). Deliberately without `seq`:
/// the front-end contract must not change in P0.
#[derive(Clone, Debug, Serialize)]
pub struct PacketSummary {
    pub id: String,
    pub ts: String,
    pub url: String,
    pub method: String,
    #[serde(rename = "type")]
    pub r#type: String,
    pub status: Option<u16>,
    pub mime_type: Option<String>,
    pub error: Option<String>,
    pub target_id: Option<String>,
    pub target_title: Option<String>,
    pub has_body: bool,
    pub body_bytes: usize,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub duration_ms: Option<i64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub protocol: Option<String>,
}

/// Structured capture query. The console's search box and the REST query
/// parameters both land here, so the two cannot drift apart.
#[derive(Clone, Debug, Default, Deserialize)]
pub struct PacketQuery {
    pub limit: Option<usize>,
    pub url: Option<String>,
    /// Exact status ("404"), class ("4xx"), or "error" (>=400 or failed).
    pub status: Option<String>,
    pub method: Option<String>,
    #[serde(rename = "type")]
    pub kind: Option<String>,
    /// Full-text over URL, request/response headers, request and response
    /// bodies. Whitespace-separated terms must all match (AND).
    pub q: Option<String>,
    /// Host only, e.g. "api.example.com". Substring match, so it is **not**
    /// indexable (see `PacketStore::candidate_seqs`).
    pub domain: Option<String>,
    /// Substring of the MIME type, e.g. "json".
    pub mime: Option<String>,
    /// Minimum response body size in bytes.
    pub min_size: Option<usize>,
    /// Minimum duration in ms.
    pub slower_than: Option<i64>,
}

// ======================= 内存预算 =======================

/// 逐出阈值。`PacketCaptureConfig::buffer_size`（UI「缓冲上限」）仍然是唯一口径：
/// `> 0` → `max_records` 就等于它；`== 0` → [`MemoryBudget::UNLIMITED`]，一条不逐。
/// 这个结构存在的意义是「把逐出决策集中到一处、可单测」，而不是偷偷加一层上限。
#[derive(Clone, Copy, Debug, Serialize, Deserialize)]
pub struct MemoryBudget {
    /// 记录的硬上限。
    pub max_records: usize,
    /// body / post_data / headers 的粗略总字节上限。
    pub max_total_bytes: usize,
    /// 保留字段：frames 的逐出仍由采集侧按 `buffer_size` 控制。
    pub max_frames: usize,
}

impl MemoryBudget {
    /// 不限制。对齐 `buffer_size == 0`（UI「缓冲上限」选「不限制」）的历史语义：
    /// 用户显式选择不限制时，不能让预算把记录悄悄逐掉 —— 静默丢数据比占内存更糟。
    pub const UNLIMITED: Self = Self {
        max_records: usize::MAX,
        max_total_bytes: usize::MAX,
        max_frames: usize::MAX,
    };
}

impl Default for MemoryBudget {
    fn default() -> Self {
        Self {
            max_records: 20_000,
            max_total_bytes: 64 << 20, // 64 MiB
            max_frames: 5_000,
        }
    }
}

/// 单条记录的内存占用估算。不做精确计量：只要与真实占用同量级、且**单调**
/// 地跟着 body 增长即可（逐出决策看的是相对大小）。
pub fn record_cost(r: &PacketRecord) -> usize {
    const BASE: usize = 192;
    BASE + r.url.len()
        + r.post_data.as_deref().map_or(0, str::len)
        + r.body_text.as_deref().map_or(0, str::len)
        + r.response_body_b64.as_deref().map_or(0, str::len)
        + headers_cost(&r.request_headers)
        + headers_cost(&r.response_headers)
}

fn headers_cost(h: &Value) -> usize {
    match h {
        Value::Object(m) => m
            .iter()
            .map(|(k, v)| k.len() + v.as_str().map_or(16, str::len))
            .sum(),
        Value::Array(a) => a.len() * 24,
        _ => 0,
    }
}

// ======================= 索引 =======================

/// 索引与主存储必须同步更新。字段私有 + 只经 `PacketStore` 方法访问是唯一保证。
#[derive(Default)]
struct PacketIndex {
    /// id → seq。消灭 `get(id)` 的线性查找。
    by_id: HashMap<String, u64>,
    /// 0..=4 = status 的 1xx..5xx；5 = 失败桶（`error.is_some()`）；6 = 越界
    /// 状态码（`<100` / `>=600`）。一条记录可以同时落在 status 桶与失败桶里
    /// （500 + error 是两个桶）。
    by_status_class: [BTreeSet<u64>; 7],
    /// 大写归一后的 method → seq 集合。
    by_method: HashMap<String, BTreeSet<u64>>,
    /// 小写归一后的 CDP resource type → seq 集合。
    by_kind: HashMap<String, BTreeSet<u64>>,
}

/// 状态码桶下标（`PacketIndex::by_status_class` 的 7 个桶）。
///
/// `0..=4` = 1xx..5xx，`5` = 请求失败（`error.is_some()`），`6` = 越界状态码。
///
/// 越界状态码（`<100` 或 `>=600`）必须单独成桶：理论上限是 599，但 HAR 导入与
/// CDP 异常都可能给出 0 或 6xx，而 `(c / 100) as usize - 1` 在 `c >= 600` 时会
/// 算出 5 以上、直接把 `[BTreeSet; N]` 越界 panic 掉。
fn status_class(c: u16) -> usize {
    match c / 100 {
        1..=5 => c as usize / 100 - 1,
        _ => 6,
    }
}

fn index_insert(idx: &mut PacketIndex, seq: u64, r: &PacketRecord) {
    if !r.id.is_empty() {
        idx.by_id.insert(r.id.clone(), seq);
    }
    if let Some(c) = r.status {
        idx.by_status_class[status_class(c)].insert(seq);
    }
    if r.error.is_some() {
        idx.by_status_class[5].insert(seq);
    }
    let m = r.method.trim().to_uppercase();
    if !m.is_empty() {
        idx.by_method.entry(m).or_default().insert(seq);
    }
    let k = r.r#type.trim().to_lowercase();
    if !k.is_empty() {
        idx.by_kind.entry(k).or_default().insert(seq);
    }
}

fn index_remove(idx: &mut PacketIndex, seq: u64, r: &PacketRecord) {
    if !r.id.is_empty() {
        // 只在仍指向本 seq 时删除：同 id 被重新插入（HAR 导入）不会误删新条目。
        if idx.by_id.get(&r.id).copied() == Some(seq) {
            idx.by_id.remove(&r.id);
        }
    }
    if let Some(c) = r.status {
        idx.by_status_class[status_class(c)].remove(&seq);
    }
    if r.error.is_some() {
        idx.by_status_class[5].remove(&seq);
    }
    let m = r.method.trim().to_uppercase();
    let empty = match idx.by_method.get_mut(&m) {
        Some(set) => {
            set.remove(&seq);
            set.is_empty()
        }
        None => false,
    };
    if empty {
        idx.by_method.remove(&m);
    }
    let k = r.r#type.trim().to_lowercase();
    let empty = match idx.by_kind.get_mut(&k) {
        Some(set) => {
            set.remove(&seq);
            set.is_empty()
        }
        None => false,
    };
    if empty {
        idx.by_kind.remove(&k);
    }
}

// ======================= 查询结果 =======================

/// `scanned` = 实际做过谓词判定的记录数。索引生效时它应远小于 `len()`；
/// 这是「索引是否真的用上」的确定性证据（比断言耗时稳）。
pub struct QueryOutcome<'a> {
    pub rows: Vec<&'a PacketRecord>,
    pub scanned: usize,
}

// ======================= 主存储 =======================

pub struct PacketStore {
    next_seq: u64,
    records: BTreeMap<u64, PacketRecord>,
    index: PacketIndex,
    budget: MemoryBudget,
    bytes: usize,
    evicted: u64,
}

impl Default for PacketStore {
    fn default() -> Self {
        Self::new()
    }
}

impl PacketStore {
    pub fn new() -> Self {
        Self::with_budget(MemoryBudget::default())
    }

    pub fn with_budget(budget: MemoryBudget) -> Self {
        Self {
            next_seq: 0,
            records: BTreeMap::new(),
            index: PacketIndex::default(),
            budget,
            bytes: 0,
            evicted: 0,
        }
    }

    pub fn len(&self) -> usize {
        self.records.len()
    }

    pub fn is_empty(&self) -> bool {
        self.records.is_empty()
    }

    /// 当前估算占用（字节）。
    pub fn bytes(&self) -> usize {
        self.bytes
    }

    /// 累计被预算逐出的条数（P5 可观测性会消费它）。
    pub fn evicted(&self) -> u64 {
        self.evicted
    }

    pub fn next_seq(&self) -> u64 {
        self.next_seq
    }

    pub fn budget(&self) -> MemoryBudget {
        self.budget
    }

    /// 插入一条记录：**统一发号**（忽略传入的 `seq`）、写主存储、更新索引，
    /// 最后按预算逐出。返回本次逐出的条数。
    pub fn insert(&mut self, mut rec: PacketRecord) -> usize {
        self.next_seq += 1;
        rec.seq = self.next_seq;
        let seq = rec.seq;
        self.bytes += record_cost(&rec);
        index_insert(&mut self.index, seq, &rec);
        self.records.insert(seq, rec);
        self.evict_to_budget()
    }

    /// 按 id 取（O(1)：索引给出 seq，再 BTreeMap 查）。
    pub fn get(&self, id: &str) -> Option<&PacketRecord> {
        let seq = *self.index.by_id.get(id)?;
        self.records.get(&seq)
    }

    pub fn get_seq(&self, seq: u64) -> Option<&PacketRecord> {
        self.records.get(&seq)
    }

    /// 按到达顺序正序迭代（最旧在前）。
    pub fn iter(&self) -> impl Iterator<Item = &PacketRecord> + '_ {
        self.records.values()
    }

    /// 按到达顺序倒序迭代（最新在前）——列表展示用的方向。
    pub fn iter_rev(&self) -> impl DoubleEndedIterator<Item = &PacketRecord> + '_ {
        self.records.values().rev()
    }

    /// 结构化查询：索引选候选集 → seq 降序 → `matches` 兜底 → 凑够 limit 即停。
    ///
    /// `matches` 由调用方传入（`packet_capture::record_matches`），因此本模块
    /// 不含任何 HTTP 语义，只负责「缩小范围 + 提前终止」。
    pub fn query<F>(&self, q: &PacketQuery, matches: F) -> QueryOutcome<'_>
    where
        F: Fn(&PacketRecord) -> bool,
    {
        let limit = q.limit.unwrap_or(usize::MAX);
        let mut out: Vec<&PacketRecord> = Vec::new();
        let mut scanned = 0usize;
        if limit == 0 || self.records.is_empty() {
            return QueryOutcome { rows: out, scanned };
        }

        match self.candidate_seqs(q) {
            Some(cands) => {
                out.reserve(limit.min(cands.len()));
                for seq in cands.iter().rev() {
                    let Some(r) = self.records.get(seq) else { continue };
                    scanned += 1;
                    if matches(r) {
                        out.push(r);
                        if out.len() >= limit {
                            break;
                        }
                    }
                }
            }
            None => {
                out.reserve(limit.min(self.records.len()));
                for r in self.records.values().rev() {
                    scanned += 1;
                    if matches(r) {
                        out.push(r);
                        if out.len() >= limit {
                            break;
                        }
                    }
                }
            }
        }
        QueryOutcome { rows: out, scanned }
    }

    /// 哪些过滤条件能翻译成索引候选集？
    ///
    /// 返回 `None` = 没有可用索引（调用方退化为全扫）；返回 `Some(空集)` =
    /// 索引断言「不可能有命中」，这是合法的立即返回。
    ///
    /// `url` / `q` / `domain` / `mime` / `min_size` / `slower_than` **刻意不进
    /// 索引**：`domain` 的语义是 host 子串包含（`contains`），任何按 host 建的
    /// 精确/后缀索引都会漏掉 `example.com` 命中 `example.com.cn` 这类情况。
    /// 要为它建 n-gram 倒排才有保证，留给 P0.5。
    fn candidate_seqs(&self, q: &PacketQuery) -> Option<BTreeSet<u64>> {
        let mut acc: Option<BTreeSet<u64>> = None;

        if let Some(s) = q.status.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
            let set = self.status_candidates(s)?;
            acc = Some(merge(acc, set));
        }

        if let Some(m) = q.method.as_deref().map(str::trim).filter(|m| !m.is_empty()) {
            let key = m.to_uppercase();
            let set = self.index.by_method.get(&key).cloned().unwrap_or_default();
            acc = Some(merge(acc, set));
        }

        if let Some(k) = q.kind.as_deref().map(str::trim).filter(|k| !k.is_empty()) {
            let key = k.to_lowercase();
            let set = self.index.by_kind.get(&key).cloned().unwrap_or_default();
            acc = Some(merge(acc, set));
        }

        acc
    }

    /// 把 `PacketQuery::status` 的语法翻译成候选桶。
    ///
    /// 与 `packet_capture::status_matches` 必须保持"索引是超集"的关系：
    /// 这里只需保证不漏（可以多），最终判定仍由 `status_matches` 做。**拿不准
    /// 的写法一律返回 `None`，退回全扫** —— 少一个索引只会慢，多裁一条就是错。
    fn status_candidates(&self, s: &str) -> Option<BTreeSet<u64>> {
        /// 越界状态码桶（`<100` / `>=600`）。
        const OTHER: usize = 6;

        if s.eq_ignore_ascii_case("error") {
            // error = failed || status >= 400 → 4xx/5xx + 失败 + 越界（6xx 也 >=400）
            return Some(self.buckets(&[3, 4, 5, OTHER]));
        }
        // 类目语法在 `status_matches` 里是**区分大小写**的（`ends_with("xx")`），
        // 于是 "5XX" 会一路落到「无法识别 → 忽略该条过滤」，等价于全中。这里必须
        // 照抄这个行为：曾经写成 eq_ignore_ascii_case("xx")，把本该全中的查询裁成
        // 只剩 5xx。
        if s.len() == 3 && s.ends_with("xx") && s.as_bytes()[0].is_ascii_digit() {
            let class = (s.as_bytes()[0] - b'0') as usize;
            return match class {
                // "1xx".."5xx" → 对应桶。
                1..=5 => Some(self.buckets(&[class - 1])),
                // "0xx"（命中 status < 100）与 "6xx"（命中 600..699）没有对应桶 → 全扫
                _ => None,
            };
        }
        if let Some(rest) = s.strip_prefix(">=") {
            return match rest.parse::<u16>() {
                // st >= n，n <= 100 时 1xx..5xx 与越界桶都可能命中：全扫更省心。
                Ok(n) if n <= 100 => None,
                Ok(n) => {
                    let start = ((n / 100) as usize).saturating_sub(1).min(4);
                    let mut idxs: Vec<usize> = (start..=4).collect();
                    idxs.push(OTHER); // 6xx 及以上
                    Some(self.buckets(&idxs))
                }
                Err(_) => None,
            };
        }
        if let Some(rest) = s.strip_prefix('<') {
            return match rest.parse::<u16>() {
                // st < 100 只可能落在越界桶。
                Ok(n) if n <= 100 => Some(self.buckets(&[OTHER])),
                Ok(n) => {
                    // st < n ⟹ 最大 class = (n-1)/100
                    let hi = ((n - 1) / 100) as usize;
                    let mut idxs: Vec<usize> = (0..hi.min(5)).collect();
                    idxs.push(OTHER);
                    Some(self.buckets(&idxs))
                }
                Err(_) => None,
            };
        }
        match s.parse::<u16>() {
            // 精确状态码：命中必在它所属的 class 桶里（超集）。
            Ok(n) if (100..=599).contains(&n) => Some(self.buckets(&[n as usize / 100 - 1])),
            // 可解析但越界（0 / 6xx+）：没有对应精度的桶，全扫。
            Ok(_) => None,
            // 无法解析：`status_matches` 会忽略它，所以这里也不能用索引。
            Err(_) => None,
        }
    }

    fn buckets(&self, idxs: &[usize]) -> BTreeSet<u64> {
        let mut out = BTreeSet::new();
        for &i in idxs {
            if let Some(set) = self.index.by_status_class.get(i) {
                out.extend(set.iter().copied());
            }
        }
        out
    }

    /// 清空记录与索引（不动 `next_seq`，保证 seq 在 profile 生命周期内单调）。
    pub fn clear(&mut self) {
        self.records.clear();
        self.index = PacketIndex::default();
        self.bytes = 0;
    }

    /// 用给定集合整体替换（归档装载）。按给定顺序重新发号，返回被逐出的条数。
    pub fn replace_all(&mut self, recs: Vec<PacketRecord>) -> usize {
        self.clear();
        let mut evicted = 0;
        for r in recs {
            evicted += self.insert(r);
        }
        evicted
    }

    /// 调整预算并按需逐出，返回本次逐出的条数。
    pub fn set_budget(&mut self, budget: MemoryBudget) -> usize {
        self.budget = budget;
        self.evict_to_budget()
    }

    fn over_budget(&self) -> bool {
        // 至少保留一条：单条超大 body 不应把存储清空。
        self.records.len() > self.budget.max_records
            || (self.bytes > self.budget.max_total_bytes && self.records.len() > 1)
    }

    fn evict_to_budget(&mut self) -> usize {
        let mut n = 0;
        while self.over_budget() {
            let Some(seq) = self.records.keys().next().copied() else {
                break;
            };
            if !self.remove_seq(seq) {
                break;
            }
            n += 1;
        }
        self.evicted += n as u64;
        n
    }

    /// 删一条并同步清索引。索引与主存储的唯一删除出口。
    fn remove_seq(&mut self, seq: u64) -> bool {
        let Some(rec) = self.records.remove(&seq) else {
            return false;
        };
        self.bytes = self.bytes.saturating_sub(record_cost(&rec));
        index_remove(&mut self.index, seq, &rec);
        true
    }
}

/// 两个候选集的交集：`None` 表示"此前没有约束"，直接采用新集合。
fn merge(acc: Option<BTreeSet<u64>>, next: BTreeSet<u64>) -> BTreeSet<u64> {
    match acc {
        Some(a) => a.intersection(&next).copied().collect(),
        None => next,
    }
}
