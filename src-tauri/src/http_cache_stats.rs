//! http_cache_stats.rs — 项目共享 HTTP 缓存（Chromium `--disk-cache-dir`）的真实命中统计.
//!
//! Chromium 自己管理项目磁盘缓存（blockfile 格式），不对外上报命中率；但
//! CDP 的 `Network.responseReceived` 每个响应都带 `fromDiskCache` /
//! `cachedTime`，fetch_intercept 的 worker 据此按项目归因计数：
//!   - `fromDiskCache == true`            -> 磁盘缓存命中（省了下载）
//!   - `cachedTime > 0` 且非磁盘命中       -> 内存缓存命中（Chromium 进程内）
//!   - 其余                               -> 未命中（真实网络下载）
//! 只统计静态资源类型，与全局公共缓存共用同一套判断（`public_cache`）。
//!
//! 流量口径（三层，互不重叠）：
//!   - `net_bytes`    实际消耗：`Network.loadingFinished.encodedDataLength`
//!                    累加（真实从网络收到的字节）。启动器公共缓存直接
//!                    fulfill 的请求没有网络传输，被排除在外。
//!   - `saved_bytes`  省下的：命中时按响应 `resourceSize` 近似（磁盘/内存
//!                    命中省下的重下载字节 + 公共缓存 fulfill 的 body 大小）。
//!   - `would_be`     不存在任何缓存时需要的流量 = net_bytes + saved_bytes。
//!
//! 生命周期：计数落在进程内 per-profile 会话；worker 停止（profile 退出）
//! 时把该 profile 的会话计数并入项目累计文件
//! `<data_root>/projects/<id>/http-cache-stats.json`，同时把「这一次运行」
//! 的快照覆盖写到 `http-cache-lastrun.json`（窗口关掉后仍可看本次消耗）。
//! 查询把「本会话（内存，未 flush 的）」「最近一次运行快照」「累计（文件）」
//! 一起返回：重启清零会话口径，累计口径一直保留。项目缓存被清空
//! （`projects::clear_cache`）时累计文件与最近一次快照一并重置
//! ——缓存没了，命中率/省流历史失去参照。

use crate::store;
use anyhow::Result;
use chrono::Utc;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::collections::HashMap;
use std::fs;
use std::path::PathBuf;
use std::sync::{Mutex, OnceLock};

/// 一个范围的命中计数。
#[derive(Debug, Default, Clone, Serialize, Deserialize)]
pub struct ScopeCounters {
    /// 磁盘缓存命中（真正省下载的命中）。
    pub hits: u64,
    /// 内存缓存命中（Chromium 进程内缓存，也算命中，单独计）。
    pub mem_hits: u64,
    /// 未命中（真实网络下载）。
    pub misses: u64,
    /// 命中时按响应 resourceSize 近似省下的下载字节。
    pub saved_bytes: u64,
    /// 启动器「全局公共缓存」直接 fulfill 的命中数：白名单静态资源在
    /// Fetch 请求阶段就被公共缓存接管，字节根本没进 Chromium 的 HTTP
    /// 缓存 —— 这批省流既不属于磁盘命中也不算未命中，单列一项，否则
    /// 项目命中率永远是 0。
    #[serde(default)]
    pub public_hits: u64,
    /// 本范围内真实从网络接收的字节数（CDP `Network.loadingFinished` 的
    /// `encodedDataLength` 累加）——即「实际消耗的流量」。公共缓存直接
    /// fulfill 的请求不产生网络传输，不计入。
    #[serde(default)]
    pub net_bytes: u64,
    /// `net_bytes` 按 CDP resourceType 的分解（Script/Stylesheet/Font/
    /// Image/other…）。静态大头能靠缓存压下去，动态大头只能靠少请求 ——
    /// 不分解就不知道下一步优化往哪打，只看总量看不出来。
    #[serde(default)]
    pub net_by_type: std::collections::BTreeMap<String, u64>,
}

fn to_mb(bytes: u64) -> f64 {
    ((bytes as f64) / (1024.0 * 1024.0) * 100.0).round() / 100.0
}

impl ScopeCounters {
    fn add(&mut self, hits: u64, mem_hits: u64, misses: u64, saved: u64) {
        self.hits += hits;
        self.mem_hits += mem_hits;
        self.misses += misses;
        self.saved_bytes += saved;
    }

    /// 命中总数（磁盘 + 内存 + 公共缓存）。
    pub fn total_hits(&self) -> u64 {
        self.hits + self.mem_hits + self.public_hits
    }

    /// 净流量按资源类型记一笔（`net_bytes` 的分解账）。
    fn add_net(&mut self, rt: &str, bytes: u64) {
        self.net_bytes += bytes;
        let key = if rt.is_empty() { "other" } else { rt };
        *self.net_by_type.entry(key.to_string()).or_insert(0) += bytes;
    }

    /// 无任何可展示数据（既没有命中/未命中，也没有网络流量）。
    pub fn is_empty(&self) -> bool {
        self.total_hits() + self.misses + self.net_bytes == 0
    }

    fn to_json(&self) -> Value {
        let total = self.total_hits() + self.misses;
        let rate = if total > 0 { self.total_hits() as f64 / total as f64 } else { 0.0 };
        // 「完全没有缓存时需要多少流量」= 实际网络 + 节省；saved_ratio = 省下占比。
        let would_be = self.net_bytes + self.saved_bytes;
        let saved_ratio = if would_be > 0 { self.saved_bytes as f64 / would_be as f64 } else { 0.0 };
        let net_by_type_mb: serde_json::Map<String, Value> = self
            .net_by_type
            .iter()
            .map(|(k, v)| (k.clone(), json!(to_mb(*v))))
            .collect();
        json!({
            "hits": self.hits,
            "mem_hits": self.mem_hits,
            "misses": self.misses,
            "public_hits": self.public_hits,
            "hit_rate": (rate * 1000.0).round() / 1000.0,
            "saved_bytes": self.saved_bytes,
            "saved_mb": to_mb(self.saved_bytes),
            "net_bytes": self.net_bytes,
            "net_mb": to_mb(self.net_bytes),
            "net_by_type": self.net_by_type,
            "net_by_type_mb": net_by_type_mb,
            "would_be_bytes": would_be,
            "would_be_mb": to_mb(would_be),
            "saved_ratio": (saved_ratio * 1000.0).round() / 1000.0,
        })
    }
}

/// 无主 profile（未关联项目 / 项目已删）的内存会话视图桶 key。
pub const UNASSIGNED: &str = "unassigned";

/// 进程内计数：按 profile 记会话，worker 停止（profile 退出）时取走并入
/// 项目累计文件。会话视图按项目在查询时现算聚合——flush 走一个少一个，
/// 与合并视图（total + session）天然一致，不会重复计数。
struct State {
    /// profile_id -> (归属项目, 会话计数)。
    sessions: HashMap<String, (Option<String>, ScopeCounters)>,
}

fn state() -> &'static Mutex<State> {
    static ST: OnceLock<Mutex<State>> = OnceLock::new();
    ST.get_or_init(|| Mutex::new(State { sessions: HashMap::new() }))
}

/// 取（或新建）某 profile 的会话计数桶。
fn entry<'a>(
    st: &'a mut State,
    project: Option<&str>,
    profile: &str,
) -> &'a mut (Option<String>, ScopeCounters) {
    let e = st
        .sessions
        .entry(profile.to_string())
        .or_insert_with(|| (project.map(str::to_string), ScopeCounters::default()));
    e.0 = project.map(str::to_string);
    e
}

/// worker 收到一个静态资源响应时调用（hit=磁盘命中，mem=内存命中）。
pub fn bump(project: Option<&str>, profile: &str, hit: bool, mem: bool, saved: u64) {
    let (h, mh, miss, sv) = match (hit, mem) {
        (true, _) => (1, 0, 0, saved),
        (false, true) => (0, 1, 0, saved),
        _ => (0, 0, 1, 0),
    };
    if let Ok(mut st) = state().lock() {
        entry(&mut st, project, profile).1.add(h, mh, miss, sv);
    }
}

/// 启动器全局公共缓存 fulfill 命中时调用（白名单静态资源，未走网络）。
/// 单列 public_hits，不混进磁盘/内存命中。
pub fn bump_public(project: Option<&str>, profile: &str, saved: u64) {
    if let Ok(mut st) = state().lock() {
        let c = &mut entry(&mut st, project, profile).1;
        c.public_hits += 1;
        c.saved_bytes += saved;
    }
}

/// 真实网络传输字节（`Network.loadingFinished.encodedDataLength`）入账。
pub fn bump_net(project: Option<&str>, profile: &str, bytes: u64) {
    if bytes == 0 {
        return;
    }
    if let Ok(mut st) = state().lock() {
        entry(&mut st, project, profile).1.net_bytes += bytes;
    }
}

/// 同 `bump_net`，额外按 CDP resourceType 记一笔分解账。分解结果就在
/// `ScopeCounters::net_by_type` 里，随 stats()/lastrun/累计文件一起出去，
/// 不再是只往 stderr 打一句就丢的旁路数据。
pub fn bump_net_typed(project: Option<&str>, profile: &str, bytes: u64, rt: &str) {
    if bytes == 0 {
        return;
    }
    if let Ok(mut st) = state().lock() {
        entry(&mut st, project, profile).1.add_net(rt, bytes);
    }
}

/// 会话视图（本进程内未 flush 的计数，按项目聚合）。键 = project_id
/// （无主 profile 归入 UNASSIGNED）。
pub fn session_by_project() -> HashMap<String, ScopeCounters> {
    let Ok(st) = state().lock() else { return HashMap::new() };
    let mut out: HashMap<String, ScopeCounters> = HashMap::new();
    for (project, c) in st.sessions.values() {
        let bucket = project.clone().unwrap_or_else(|| UNASSIGNED.to_string());
        let e = out.entry(bucket).or_default();
        e.hits += c.hits;
        e.mem_hits += c.mem_hits;
        e.misses += c.misses;
        e.saved_bytes += c.saved_bytes;
        e.public_hits += c.public_hits;
        e.net_bytes += c.net_bytes;
        for (rt, bytes) in c.net_by_type.iter() {
            *e.net_by_type.entry(rt.clone()).or_insert(0) += bytes;
        }
    }
    out
}

/// worker 停止时调用：取走该 profile 的会话计数并并入项目累计文件，
/// 同时把「这一次运行」的快照写入 lastrun 文件。无会话 / 无归属项目
/// （含 UNASSIGNED）时是 no-op。
pub fn flush_profile(profile_id: &str) {
    let taken = state()
        .lock()
        .ok()
        .and_then(|mut st| st.sessions.remove(profile_id));
    let Some((Some(project), counters)) = taken else { return };
    if counters.is_empty() {
        return;
    }
    // 诊断：每次 profile 退出把各口径打进 launcher-stderr.log，
    // 现场就能分辨「磁盘命中/内存命中/公共缓存命中/未命中/实际流量/省流」。
    eprintln!(
        "[http-cache-stats] flush {profile_id} -> {project}: disk_hits={} mem_hits={} public_hits={} misses={} net_mb={:.2} saved_mb={:.2}",
        counters.hits,
        counters.mem_hits,
        counters.public_hits,
        counters.misses,
        counters.net_bytes as f64 / (1024.0 * 1024.0),
        counters.saved_bytes as f64 / (1024.0 * 1024.0),
    );
    // 诊断：净流量按资源类型分解——静态大头可以靠缓存压，动态大头
    // 只能靠少请求；不分解就不知道下一步优化往哪打。
    if !counters.net_by_type.is_empty() {
        let mut parts: Vec<String> = counters
            .net_by_type
            .iter()
            .map(|(t, b)| format!("{t}={:.2}MB", *b as f64 / (1024.0 * 1024.0)))
            .collect();
        parts.sort();
        eprintln!("[http-cache-stats] net-by-type {profile_id}: {}", parts.join(" "));
    }
    if let Err(e) = merge_into_total(&project, &counters) {
        eprintln!("[http-cache-stats] flush {profile_id} -> {project}: {e}");
    }
    write_last_run(&project, profile_id, &counters);
}

fn project_dir(project_id: &str) -> Result<PathBuf> {
    Ok(store::data_root()?.join("projects").join(project_id))
}

fn total_path(project_id: &str) -> Result<PathBuf> {
    Ok(project_dir(project_id)?.join("http-cache-stats.json"))
}

/// 最近一次运行（窗口已关闭也能看到「本次运行消耗了多少流量」）的快照文件。
fn last_run_path(project_id: &str) -> Result<PathBuf> {
    Ok(project_dir(project_id)?.join("http-cache-lastrun.json"))
}

/// 项目累计计数文件的读写都走 `<data_root>/projects/<id>/`，与项目本体
/// 一起随可移动数据根迁移。项目不存在时读不到文件，返回默认值即可。
fn read_total(project_id: &str) -> ScopeCounters {
    fs::read_to_string(total_path(project_id).unwrap_or_default())
        .ok()
        .and_then(|body| serde_json::from_str::<ScopeCounters>(&body).ok())
        .unwrap_or_default()
}

fn read_last_run(project_id: &str) -> Option<Value> {
    let body = fs::read_to_string(last_run_path(project_id).ok()?).ok()?;
    let raw: Value = serde_json::from_str(&body).ok()?;
    // 归一化：旧版 write_last_run 落的是裸结构体（只有 *_bytes，没有
    // *_mb 衍生字段），这里统一重投影成 to_json() 视图 —— 旧快照文件
    // 不用迁移也能安全回退成 `current`。
    let counters: ScopeCounters = serde_json::from_value(raw.clone()).ok()?;
    let mut out = counters.to_json();
    if let (Some(src), Some(dst)) = (raw.as_object(), out.as_object_mut()) {
        if let Some(ended) = src.get("ended_at") {
            dst.insert("ended_at".into(), ended.clone());
        }
        // 快照属于哪一次运行（哪个 profile）。`write_last_run` 靠它判断
        // "同一次运行的后续 flush"是不是该累加。
        if let Some(pid) = src.get("profile_id") {
            dst.insert("profile_id".into(), pid.clone());
        }
    }
    Some(out)
}

/// 落盘走 `to_json()`（带 `saved_mb`/`net_mb`/`hit_rate` 等衍生字段）而不是
/// 裸结构体 —— 曾经只序列化结构体，`current` 回退到这种快照时前端拿不到
/// `net_mb`，`undefined.toFixed(2)` 直接把项目页渲染打崩（实测 2026-09-18）。
fn write_last_run(project_id: &str, profile_id: &str, counters: &ScopeCounters) {
    // worker 中途重启会把**同一次运行**的计数分几次 flush（每次 stop_worker 都
    // flush）：直接覆盖的话快照只剩最后半份 —— 实测症状是 lastrun 里
    // `public_hits=0`、`misses` 只有后半段，于是 UI 上「缓存一直在命中，消耗却和
    // 命中量同量级」，看着像统计造假。同一 profile 的后续 flush 累加，换 profile
    // （新的一次运行）才覆盖。
    let prev = read_last_run(project_id);
    let same_run = prev
        .as_ref()
        .and_then(|p| p.get("profile_id").and_then(|v| v.as_str()))
        .map(|p| p == profile_id)
        .unwrap_or(false);
    let mut merged = counters.clone();
    if same_run {
        if let Some(prev) = prev.as_ref() {
            if let Ok(old) = serde_json::from_value::<ScopeCounters>(prev.clone()) {
                merged.hits += old.hits;
                merged.mem_hits += old.mem_hits;
                merged.misses += old.misses;
                merged.saved_bytes += old.saved_bytes;
                merged.public_hits += old.public_hits;
                merged.net_bytes += old.net_bytes;
                for (rt, bytes) in old.net_by_type {
                    *merged.net_by_type.entry(rt).or_insert(0) += bytes;
                }
            }
        }
    }
    let mut v = merged.to_json();
    if let Some(obj) = v.as_object_mut() {
        obj.insert("ended_at".into(), json!(Utc::now().to_rfc3339()));
        obj.insert("profile_id".into(), json!(profile_id));
    }
    let Ok(path) = last_run_path(project_id) else { return };
    if let Ok(bytes) = serde_json::to_vec_pretty(&v) {
        let _ = store::atomic_write(&path, bytes.as_slice());
    }
}

fn merge_into_total(project_id: &str, add: &ScopeCounters) -> Result<()> {
    let mut total = read_total(project_id);
    total.hits += add.hits;
    total.mem_hits += add.mem_hits;
    total.misses += add.misses;
    total.saved_bytes += add.saved_bytes;
    total.public_hits += add.public_hits;
    total.net_bytes += add.net_bytes;
    for (rt, bytes) in add.net_by_type.iter() {
        *total.net_by_type.entry(rt.clone()).or_insert(0) += bytes;
    }
    let mut v = serde_json::to_value(&total)?;
    if let Some(obj) = v.as_object_mut() {
        obj.insert("updated_at".into(), json!(Utc::now().to_rfc3339()));
    }
    store::atomic_write(&total_path(project_id)?, serde_json::to_vec_pretty(&v)?.as_slice())?;
    Ok(())
}

/// 单项目的合并视图：session（本进程内存）+ total（累计文件），外加
/// `last_run`（最近一次运行快照）与 `current`（= session 有数据则 session，
/// 否则 last_run —— 前端展示「本次运行」用这一个字段即可）。
pub fn project_stats(project_id: &str) -> Value {
    let total = read_total(project_id);
    let session = session_by_project()
        .get(project_id)
        .cloned()
        .unwrap_or_default();
    let last_run = read_last_run(project_id);
    let mut merged = ScopeCounters {
        hits: total.hits + session.hits,
        mem_hits: total.mem_hits + session.mem_hits,
        misses: total.misses + session.misses,
        saved_bytes: total.saved_bytes + session.saved_bytes,
        public_hits: total.public_hits + session.public_hits,
        net_bytes: total.net_bytes + session.net_bytes,
        net_by_type: total.net_by_type.clone(),
    };
    for (rt, bytes) in session.net_by_type.iter() {
        *merged.net_by_type.entry(rt.clone()).or_insert(0) += bytes;
    }
    let current = if !session.is_empty() {
        session.to_json()
    } else {
        last_run
            .clone()
            .unwrap_or_else(|| ScopeCounters::default().to_json())
    };
    let merged_json = merged.to_json();
    json!({
        "session": session.to_json(),
        "last_run": last_run,
        "current": current,
        "total": total.to_json(),
        "hits": merged.hits,
        "mem_hits": merged.mem_hits,
        "misses": merged.misses,
        "public_hits": merged.public_hits,
        "hit_rate": merged_json["hit_rate"],
        "saved_bytes": merged.saved_bytes,
        "saved_mb": merged_json["saved_mb"],
        "net_bytes": merged.net_bytes,
        "net_mb": merged_json["net_mb"],
        "net_by_type": merged_json["net_by_type"],
        "net_by_type_mb": merged_json["net_by_type_mb"],
        "would_be_mb": merged_json["would_be_mb"],
        "saved_ratio": merged_json["saved_ratio"],
    })
}

/// 只重置**流量统计**，不动缓存：删累计文件 + lastrun 快照。
///
/// 场景：统计口径修好之后，历史累计里那批虚增的数字没有参考价值，需要一个
/// 干净基线。和「清空项目缓存」分开——后者会连 Chromium 的磁盘缓存一起删，
/// 代价是下一轮全量重下（热态成果全毁）。内存里正在跑的会话不动：那条运行
/// 的真实计数继续往新基线里累加。
pub fn reset_stats(project_id: &str) -> Value {
    let total = total_path(project_id).ok().filter(|p| p.exists());
    let last = last_run_path(project_id).ok().filter(|p| p.exists());
    let mut removed = 0;
    for p in [total, last].into_iter().flatten() {
        if fs::remove_file(&p).is_ok() {
            removed += 1;
        }
    }
    json!({ "ok": true, "removed_files": removed, "project_id": project_id })
}

/// 清空项目缓存时一并重置：删累计文件 + lastrun 快照 + 丢掉内存里该项目的会话。
pub fn reset_project(project_id: &str) {
    if let Ok(path) = total_path(project_id) {
        let _ = fs::remove_file(path);
    }
    if let Ok(path) = last_run_path(project_id) {
        let _ = fs::remove_file(path);
    }
    if let Ok(mut st) = state().lock() {
        st.sessions.retain(|_, (p, _)| p.as_deref() != Some(project_id));
    }
}

// 本模块的往返测试在 tests/coherence.rs（[lib] test = false：lib 内
// #[cfg(test)] 在本仓库永远不跑，不要在这里加测试）。
