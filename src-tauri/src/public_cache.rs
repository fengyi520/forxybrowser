//! public_cache.rs — 全局公共缓存（cross-project shared disk cache）.
//!
//! 把与账号指纹无关的公开 CDN 静态资源（如 chatgpt.com/cdn/ 下的 JS/CSS）
//! 跨项目共享到同一份磁盘缓存，避免每次新建临时 Profile 都重新下载。
//! 与项目缓存不同，它不属于任何项目：删除项目不会影响它，也不会因为项目
//! TTL 过期而丢失——第一次某个项目下载过的公开资源，之后任何项目都能直接命中。
//!
//! 安全边界（防止跨 profile/账号污染）：
//!   - 仅 GET 请求
//!   - URL 必须以白名单前缀开头（公开 CDN 静态资源目录）
//!   - CDP resourceType 必须为静态类型（Script/Stylesheet/Font/Image/Imageset），
//!     绝不含 Document/XHR/Fetch（动态数据会夹带账号/会话信息，永不缓存）
//!   - 含 Set-Cookie 的响应：技术性 cookie（__cf_bm 等 Cloudflare bot 管理，
//!     每个响应都下发且不含账号数据）剥离后照常缓存；其余一律拒绝
//!   - 响应 Content-Type 必须是静态资源类型
//!   - TTL 默认 7 天（尊重 Cache-Control: max-age，取较小值），过期定期清理
//!
//! 磁盘布局（<data_root>/global-cache/…，不属于任何项目）：
//!   <key 前 2 位>/<key 后 62 位>.meta.json   元数据（状态码 + 白名单响应头 + 过期时间）
//!   <key 前 2 位>/<key 后 62 位>.bin         原始响应 body（含 Content-Encoding 原始字节）

use crate::store;
use anyhow::Result;
use chrono::Utc;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::Mutex;

/// 默认 TTL：7 天。
pub const DEFAULT_TTL_SECS: u64 = 7 * 24 * 60 * 60;
/// 单条 body 上限（超过即放弃缓存，避免撑爆内存/磁盘）。
pub const MAX_BODY_BYTES: u64 = 16 * 1024 * 1024;

/// 白名单前缀：命中这些公开 CDN 静态资源目录的 GET 请求才会进出缓存。
/// 只放行与账号指纹无关的公开静态文件；动态/私有接口永远不在名单内。
/// - `chatgpt.com/cdn/`：ChatGPT 主站静态资源（盘上项目缓存 584 条证据）。
/// - `cdn.oaistatic.com/`：ChatGPT 另一批静态包的域名（项目缓存另有 49 条）。
pub static WHITELIST_PREFIXES: &[&str] = &[
    "https://chatgpt.com/cdn/",
    "https://cdn.oaistatic.com/",
];

/// 这些技术性 cookie 不含账号/会话数据，带它们的响应仍可缓存。
/// 背景：Cloudflare 对 chatgpt.com **每个**响应都刷新 `__cf_bm`（含静态 JS，
/// 实测带有效 cookie 二次请求仍下发）——一票否决 Set-Cookie 会把整域静态
/// 资源全部杀掉，导致全局缓存恒为空。安全名单内的 cookie 直接剥离：
/// 回放响应头白名单（`is_whitelisted_header`）本来就不含 set-cookie，
/// 缓存条目回放时永远不会带任何 Cookie。
/// 出现名单之外的 cookie（session/账号类）仍然一票否决。
const SAFE_COOKIE_NAMES: &[&str] = &["__cf_bm", "__cf_chl_tk", "cf_chl_seq"];

/// 从 Set-Cookie 值中取 cookie name（`;` 前的第一段、`=` 前的部分）。
fn cookie_name_of(set_cookie_value: &str) -> &str {
    set_cookie_value
        .split(';')
        .next()
        .unwrap_or("")
        .split('=')
        .next()
        .unwrap_or("")
        .trim()
}

/// 响应头里是否存在**安全名单之外**的 Set-Cookie。存在于捕获/落盘两个
/// 阶段共用的判断，规则必须完全一致。
pub fn has_disallowed_set_cookie(headers: &[Value]) -> bool {
    for h in headers {
        let Some(name) = h.get("name").and_then(|v| v.as_str()) else {
            continue;
        };
        if !name.eq_ignore_ascii_case("set-cookie") {
            continue;
        }
        let value = h.get("value").and_then(|v| v.as_str()).unwrap_or("");
        if !SAFE_COOKIE_NAMES.contains(&cookie_name_of(value)) {
            return true;
        }
    }
    false
}

/// 缓存回放时允许保留的响应头白名单（其余一律丢弃，杜绝泄漏）。
fn is_whitelisted_header(name: &str) -> bool {
    matches!(
        name.to_ascii_lowercase().as_str(),
        "content-type"
            | "content-encoding"
            | "cache-control"
            | "etag"
            | "last-modified"
            | "age"
            | "accept-ranges"
            | "access-control-allow-origin"
            | "access-control-allow-methods"
            | "access-control-allow-headers"
            | "access-control-expose-headers"
            | "access-control-max-age"
    )
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CachedEntry {
    pub url: String,
    pub status: u16,
    pub fetched_at: u64,
    pub expires_at: u64,
    pub bytes: u64,
    /// 白名单响应头 [name, value]。
    pub headers: Vec<[String; 2]>,
}

pub struct CachedResponse {
    pub entry: CachedEntry,
    pub body: Vec<u8>,
}

/// 请求阶段放行条件：GET + 白名单前缀 + 静态 resourceType。
/// URL / resourceType 在请求阶段已知，据此决定是否走缓存路径。
pub fn eligible(url: &str, method: &str, resource_type: &str) -> bool {
    if !method.eq_ignore_ascii_case("GET") {
        return false;
    }
    if !WHITELIST_PREFIXES.iter().any(|p| url.starts_with(p)) {
        return false;
    }
    is_static_resource_type(resource_type)
}

/// CDP resourceType 是否为静态资源类型。动态请求（Document/XHR/Fetch/
/// WebSocket/EventSource/Manifest 等）一律不缓存。
pub fn is_static_resource_type(rt: &str) -> bool {
    matches!(rt, "Script" | "Stylesheet" | "Font" | "Image" | "Imageset")
}

/// 响应 Content-Type 是否为可缓存的静态资源类型。
pub fn is_static_content_type(ct: &str) -> bool {
    let ct = ct.split(';').next().unwrap_or("").trim().to_ascii_lowercase();
    ct == "text/css"
        || ct == "application/javascript"
        || ct == "text/javascript"
        || ct == "application/x-javascript"
        || ct == "application/wasm"
        || ct.starts_with("font/")
        || ct.starts_with("image/")
}

// ======================= disk layout =======================

fn root() -> Result<PathBuf> {
    let p = store::data_root()?.join("global-cache");
    fs::create_dir_all(&p)?;
    Ok(p)
}

fn hex(bytes: &[u8]) -> String {
    const HEX: &[u8; 16] = b"0123456789abcdef";
    let mut s = String::with_capacity(bytes.len() * 2);
    for b in bytes {
        s.push(HEX[(b >> 4) as usize] as char);
        s.push(HEX[(b & 0x0f) as usize] as char);
    }
    s
}

/// sha256(url) 作为缓存键；前 2 位做目录分片，避免单目录文件过多。
pub fn cache_key(url: &str) -> String {
    let mut h = Sha256::new();
    h.update(url.as_bytes());
    hex(&h.finalize())
}

fn entry_paths(key: &str) -> (PathBuf, PathBuf) {
    let base = store::data_root()
        .map(|r| r.join("global-cache"))
        .unwrap_or_else(|_| PathBuf::from("global-cache"));
    let dir = base.join(&key[..2]);
    (dir.join(format!("{}.meta.json", &key[2..])), dir.join(format!("{}.bin", &key[2..])))
}

// ======================= read / write =======================

fn now_secs() -> u64 {
    Utc::now().timestamp().max(0) as u64
}

/// 命中缓存：返回合成响应所需的状态码/白名单头/body。过期条目顺手清理。
pub fn lookup(url: &str) -> Option<CachedResponse> {
    let key = cache_key(url);
    let (meta_path, body_path) = entry_paths(&key);
    let meta_str = fs::read_to_string(&meta_path).ok()?;
    let entry: CachedEntry = serde_json::from_str(&meta_str).ok()?;
    let now = now_secs();
    if entry.expires_at <= now {
        let _ = fs::remove_file(&meta_path);
        let _ = fs::remove_file(&body_path);
        return None;
    }
    let body = fs::read(&body_path).ok()?;
    Some(CachedResponse { entry, body })
}

/// 落盘一条缓存。任何条件不满足（非静态类型 / 带非白名单 Set-Cookie /
/// max-age=0 / body 过大等）都返回 Ok(false)，绝不缓存。成功时返回 Ok(true)。
/// 所有拒绝都会记入诊断事件（全局 + 按项目归因 + per-profile 会话日志）。
pub fn store(
    url: &str,
    status: u16,
    response_headers: &[Value],
    body: &[u8],
    project: Option<&str>,
    profile: &str,
) -> Result<bool> {
    if body.is_empty() {
        bump_event("reject:empty-body", project, profile);
        return Ok(false);
    }
    if body.len() as u64 > MAX_BODY_BYTES {
        bump_event("reject:too-big", project, profile);
        return Ok(false);
    }
    // 提取白名单头 + 探测 Set-Cookie / Content-Type / Cache-Control。
    let mut headers: Vec<[String; 2]> = Vec::new();
    let mut content_type: Option<String> = None;
    let mut max_age: Option<u64> = None;
    for h in response_headers {
        let Some(name) = h.get("name").and_then(|v| v.as_str()) else { continue };
        let name = name.trim();
        if name.is_empty() {
            continue;
        }
        let value = h.get("value").and_then(|v| v.as_str()).unwrap_or("").trim();
        if name.eq_ignore_ascii_case("set-cookie") {
            // 技术性 cookie（__cf_bm 等）剥离后照常缓存：会话数据不得跨
            // profile/账号泄漏的边界由「名单外的 cookie 一律拒绝」守住，
            // 且缓存条目回放时本来就不会带任何 Set-Cookie。
            if !SAFE_COOKIE_NAMES.contains(&cookie_name_of(value)) {
                bump_event("reject:set-cookie", project, profile);
                return Ok(false);
            }
            continue;
        }
        if name.eq_ignore_ascii_case("content-type") && !value.is_empty() {
            content_type = Some(value.to_string());
        }
        if name.eq_ignore_ascii_case("cache-control") {
            if has_no_store(value) {
                bump_event("reject:no-store", project, profile);
                return Ok(false);
            }
            if let Some(secs) = parse_max_age(value) {
                if secs == 0 {
                    bump_event("reject:max-age-0", project, profile);
                    return Ok(false);
                }
                max_age = Some(max_age.map_or(secs, |m: u64| m.min(secs)));
            }
        }
        if is_whitelisted_header(name) && !value.is_empty() {
            headers.push([name.to_string(), value.to_string()]);
        }
    }
    if !is_static_content_type(content_type.as_deref().unwrap_or("")) {
        bump_event("reject:content-type", project, profile);
        return Ok(false);
    }
    let fetched_at = now_secs();
    let ttl = max_age.unwrap_or(DEFAULT_TTL_SECS).min(DEFAULT_TTL_SECS).max(60);
    let entry = CachedEntry {
        url: url.to_string(),
        status,
        fetched_at,
        expires_at: fetched_at + ttl,
        bytes: body.len() as u64,
        headers,
    };
    let key = cache_key(url);
    let (meta_path, body_path) = entry_paths(&key);
    if let Some(dir) = meta_path.parent() {
        fs::create_dir_all(dir)?;
    }
    // 原子生效：先写 body，再写 meta（meta 存在 = 条目有效）。
    fs::write(&body_path, body)?;
    let tmp = meta_path.with_extension("json.tmp");
    fs::write(&tmp, serde_json::to_vec(&entry)?)?;
    fs::rename(&tmp, &meta_path)?;
    Ok(true)
}

fn has_no_store(cache_control: &str) -> bool {
    cache_control.split(',').any(|p| p.trim().eq_ignore_ascii_case("no-store"))
}

fn parse_max_age(cache_control: &str) -> Option<u64> {
    for part in cache_control.split(',') {
        let part = part.trim();
        for prefix in ["max-age=", "s-maxage="] {
            if let Some(rest) = part.to_ascii_lowercase().strip_prefix(prefix) {
                let rest = rest.split(';').next().unwrap_or("").trim();
                if let Ok(secs) = rest.parse::<u64>() {
                    return Some(secs);
                }
            }
        }
    }
    None
}

// ======================= counters =======================

/// 单个归因范围（项目 / 进行中的 profile 会话）的计数。
#[derive(Default, Clone)]
struct ScopeCounters {
    hits: u64,
    misses: u64,
    saved_bytes: u64,
    stored: u64,
    events: std::collections::BTreeMap<String, u64>,
}

impl ScopeCounters {
    fn add(&mut self, hits: u64, misses: u64, saved: u64, stored: u64, event: Option<&str>) {
        self.hits += hits;
        self.misses += misses;
        self.saved_bytes += saved;
        self.stored += stored;
        if let Some(name) = event {
            *self.events.entry(name.to_string()).or_insert(0) += 1;
        }
    }

    fn to_json(&self) -> Value {
        let total = self.hits + self.misses;
        let rate = if total > 0 { self.hits as f64 / total as f64 } else { 0.0 };
        json!({
            "hits": self.hits,
            "misses": self.misses,
            "hit_rate": (rate * 1000.0).round() / 1000.0,
            "saved_bytes": self.saved_bytes,
            "saved_mb": ((self.saved_bytes as f64) / (1024.0 * 1024.0) * 100.0).round() / 100.0,
            "stored": self.stored,
            "events": self.events,
        })
    }
}

/// 无主 profile（未关联项目 / 项目已被删）在 by_project 里的桶 key。
pub const UNASSIGNED: &str = "unassigned";

#[derive(Default, Clone)]
struct CacheCounters {
    hits: u64,
    misses: u64,
    saved_bytes: u64,
    stored: u64,
    /// 诊断事件（拒绝原因 / 捕获阶段轨迹），键如 "reject:set-cookie"。
    /// 拒绝路径历史上完全静默，一次「为什么没缓存」要翻遍磁盘取证；
    /// 这份计数让 GlobalCacheCard 一眼看到死在哪。
    events: std::collections::BTreeMap<String, u64>,
    /// 项目维度计数（键 = project_id）。同一个全局缓存条目可能被 A 项目
    /// 存入、B 项目命中——这里按「事件发生时该 profile 所属项目」归因。
    by_project: std::collections::BTreeMap<String, ScopeCounters>,
    /// 进行中的 per-profile 会话计数：worker 停止（profile 退出）时取走，
    /// 落一行 activity.log（单次运行的命中/未命中/拒绝原因）。
    sessions: std::collections::BTreeMap<String, ScopeCounters>,
}

static COUNTERS: Mutex<Option<CacheCounters>> = Mutex::new(None);

fn counters() -> &'static Mutex<Option<CacheCounters>> {
    &COUNTERS
}

/// 命中：记录省下的下载字节数。project/profile 用于按项目归因 + 会话日志。
pub fn bump_hit(project: Option<&str>, profile: &str, saved_bytes: u64) {
    if let Ok(mut c) = counters().lock() {
        let c = c.get_or_insert_with(CacheCounters::default);
        c.hits += 1;
        c.saved_bytes += saved_bytes;
        let saved = saved_bytes;
        c.by_project.entry(project.unwrap_or(UNASSIGNED).to_string()).or_default().add(1, 0, saved, 0, None);
        c.sessions.entry(profile.to_string()).or_default().add(1, 0, saved, 0, None);
    }
}

/// 未命中（符合缓存条件但缓存里没有）。
pub fn bump_miss(project: Option<&str>, profile: &str) {
    if let Ok(mut c) = counters().lock() {
        let c = c.get_or_insert_with(CacheCounters::default);
        c.misses += 1;
        c.by_project.entry(project.unwrap_or(UNASSIGNED).to_string()).or_default().add(0, 1, 0, 0, None);
        c.sessions.entry(profile.to_string()).or_default().add(0, 1, 0, 0, None);
    }
}

/// 成功落盘一条。
pub fn bump_stored(project: Option<&str>, profile: &str) {
    if let Ok(mut c) = counters().lock() {
        let c = c.get_or_insert_with(CacheCounters::default);
        c.stored += 1;
        c.by_project.entry(project.unwrap_or(UNASSIGNED).to_string()).or_default().add(0, 0, 0, 1, None);
        c.sessions.entry(profile.to_string()).or_default().add(0, 0, 0, 1, None);
    }
}

/// 记一条诊断事件（拒绝原因 / 捕获阶段轨迹），聚合进 stats() 与项目归因。
pub fn bump_event(name: &str, project: Option<&str>, profile: &str) {
    if let Ok(mut c) = counters().lock() {
        let c = c.get_or_insert_with(CacheCounters::default);
        *c.events.entry(name.to_string()).or_insert(0) += 1;
        c.by_project.entry(project.unwrap_or(UNASSIGNED).to_string()).or_default().add(0, 0, 0, 0, Some(name));
        c.sessions.entry(profile.to_string()).or_default().add(0, 0, 0, 0, Some(name));
    }
}

/// 丢弃进程内计数（供测试/重置）。
pub fn reset_counters() {
    if let Ok(mut c) = counters().lock() {
        *c = None;
    }
}

// ======================= stats / maintenance =======================

fn walk_bytes(dir: &Path, acc: &mut u64) {
    let Ok(rd) = fs::read_dir(dir) else { return };
    for e in rd.flatten() {
        let p = e.path();
        if p.is_dir() {
            walk_bytes(&p, acc);
        } else if let Ok(md) = e.metadata() {
            *acc += md.len();
        }
    }
}

/// 全局缓存当前磁盘占用（字节），遍历目录统计。
pub fn disk_bytes() -> u64 {
    let Ok(r) = root() else { return 0 };
    let mut total = 0u64;
    walk_bytes(&r, &mut total);
    total
}

fn counters_snapshot() -> CacheCounters {
    let mut g = counters().lock().unwrap_or_else(|e| e.into_inner());
    g.get_or_insert_with(CacheCounters::default).clone()
}

/// 聚合统计：命中/未命中/命中率/已省流量/磁盘占用/白名单/按项目归因。
pub fn stats() -> Value {
    let c = counters_snapshot();
    let total = c.hits + c.misses;
    let hit_rate = if total > 0 { c.hits as f64 / total as f64 } else { 0.0 };
    let bytes = disk_bytes();
    let by_project: std::collections::BTreeMap<String, Value> = c
        .by_project
        .iter()
        .map(|(k, s)| (k.clone(), s.to_json()))
        .collect();
    json!({
        "hits": c.hits,
        "misses": c.misses,
        "hit_rate": (hit_rate * 1000.0).round() / 1000.0,
        "saved_bytes": c.saved_bytes,
        "saved_mb": ((c.saved_bytes as f64) / (1024.0 * 1024.0) * 100.0).round() / 100.0,
        "stored": c.stored,
        "cache_size_bytes": bytes,
        "cache_size_mb": ((bytes as f64) / (1024.0 * 1024.0) * 100.0).round() / 100.0,
        "whitelist_prefixes": WHITELIST_PREFIXES,
        "events": c.events,
        "by_project": by_project,
    })
}

// ======================= per-run session log =======================

/// activity.log 单文件上限，超过轮转为 activity.log.1（只保留一代）。
const ACTIVITY_LOG_MAX_BYTES: u64 = 2 * 1024 * 1024;

/// 取走该 profile 的会话计数（供落盘与测试）；无任何活动时返回 None。
pub fn take_session_summary(profile_id: &str) -> Option<Value> {
    let mut g = counters().lock().unwrap_or_else(|e| e.into_inner());
    let c = g.get_or_insert_with(CacheCounters::default);
    let s = c.sessions.remove(profile_id)?;
    let mut v = s.to_json();
    if let Some(obj) = v.as_object_mut() {
        obj.insert("profile_id".into(), json!(profile_id));
        obj.insert("ts".into(), json!(Utc::now().to_rfc3339()));
    }
    Some(v)
}

/// 取走该 profile 的会话计数并落一行 JSONL 到 <global-cache>/activity.log
/// （worker 停止 = profile 退出时由 fetch_intercept::stop_worker 调用）。
/// 每行形如 {"ts","profile_id","hits","misses","hit_rate","saved_bytes",
/// "stored","events"}——单次运行的命中率与未命中/拒绝原因都在里面。
/// 该 profile 没有任何缓存活动时不写行。整个 global-cache 被 clear() 清空
/// 时日志一并重置。
pub fn flush_session_log(profile_id: &str) {
    let Some(summary) = take_session_summary(profile_id) else {
        return;
    };
    let result = (|| -> Result<()> {
        let r = root()?;
        let path = r.join("activity.log");
        if let Ok(md) = fs::metadata(&path) {
            if md.len() > ACTIVITY_LOG_MAX_BYTES {
                let _ = fs::remove_file(r.join("activity.log.1"));
                let _ = fs::rename(&path, r.join("activity.log.1"));
            }
        }
        use std::io::Write as _;
        let mut f = fs::OpenOptions::new().create(true).append(true).open(&path)?;
        f.write_all(serde_json::to_string(&summary)?.as_bytes())?;
        f.write_all(b"\n")?;
        Ok(())
    })();
    if let Err(e) = result {
        eprintln!("[public-cache] append activity log: {e}");
    }
}

/// 清理全部全局缓存（删除整个目录）。返回删除的字节数。
pub fn clear() -> Result<u64> {
    let bytes = disk_bytes();
    if let Ok(r) = root() {
        if r.exists() {
            fs::remove_dir_all(&r)?;
        }
        fs::create_dir_all(&r)?;
    }
    Ok(bytes)
}

/// 列出当前全局缓存的全部条目（只读 meta，不读 body）。`q` 为 URL 大小写
/// 不敏感子串过滤；None = 全量。按 fetched_at 倒序返回，最多 2000 条防载荷
/// 失控。过期条目仍在盘上（等 sweep 清理）也照常列出，用 expired 标注。
pub fn entries(q: Option<&str>) -> Result<Vec<Value>> {
    let r = root()?;
    let needle = q.map(|s| s.to_ascii_lowercase());
    let mut out: Vec<Value> = Vec::new();
    let Ok(rd) = fs::read_dir(&r) else { return Ok(out) };
    'outer: for e in rd.flatten() {
        let dir = e.path();
        if !dir.is_dir() {
            continue;
        }
        let Ok(rd2) = fs::read_dir(&dir) else { continue };
        for f in rd2.flatten() {
            let path = f.path();
            let Some(name) = path.file_name().and_then(|n| n.to_str()) else { continue };
            let Some(stem) = name.strip_suffix(".meta.json") else { continue };
            let Ok(meta_str) = fs::read_to_string(&path) else { continue };
            let Ok(entry) = serde_json::from_str::<CachedEntry>(&meta_str) else { continue };
            if let Some(n) = &needle {
                if !entry.url.to_ascii_lowercase().contains(n) {
                    continue 'outer;
                }
            }
            out.push(json!({
                "key": format!("{}{}", dir.file_name().and_then(|n| n.to_str()).unwrap_or(""), stem),
                "url": entry.url,
                "status": entry.status,
                "bytes": entry.bytes,
                "fetched_at": entry.fetched_at,
                "expires_at": entry.expires_at,
                "expired": entry.expires_at <= now_secs(),
            }));
            if out.len() >= 2000 {
                break 'outer;
            }
        }
    }
    out.sort_by(|a, b| {
        let ka = a.get("fetched_at").and_then(|v| v.as_u64()).unwrap_or(0);
        let kb = b.get("fetched_at").and_then(|v| v.as_u64()).unwrap_or(0);
        kb.cmp(&ka)
    });
    Ok(out)
}

/// 清理过期条目：遍历 meta，删除 expires_at <= now 的 meta+bin。返回清理条数。
pub fn sweep_expired() -> Result<u64> {
    let Ok(r) = root() else { return Ok(0) };
    let now = now_secs();
    let mut removed = 0u64;
    let Ok(rd) = fs::read_dir(&r) else { return Ok(0) };
    for e in rd.flatten() {
        let dir = e.path();
        if !dir.is_dir() {
            continue;
        }
        let Ok(rd2) = fs::read_dir(&dir) else { continue };
        for f in rd2.flatten() {
            let path = f.path();
            let Some(name) = path.file_name().and_then(|n| n.to_str()) else { continue };
            let Some(stem) = name.strip_suffix(".meta.json") else { continue };
            if let Ok(meta_str) = fs::read_to_string(&path) {
                if let Ok(entry) = serde_json::from_str::<CachedEntry>(&meta_str) {
                    if entry.expires_at <= now {
                        let _ = fs::remove_file(&path);
                        let _ = fs::remove_file(dir.join(format!("{stem}.bin")));
                        removed += 1;
                    }
                }
            }
        }
    }
    Ok(removed)
}

// ======================= tests =======================

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn eligible_requires_get_prefix_static_type() {
        assert!(eligible("https://chatgpt.com/cdn/assets/foo.js", "GET", "Script"));
        assert!(eligible("https://cdn.oaistatic.com/assets/foo.js", "GET", "Script"));
        assert!(eligible("https://chatgpt.com/cdn/assets/app.css", "GET", "Stylesheet"));
        assert!(!eligible("https://chatgpt.com/cdn/foo.js", "POST", "Script"));
        assert!(!eligible("https://chatgpt.com/cdn/foo.js", "GET", "XHR"));
        assert!(!eligible("https://chatgpt.com/cdn/foo.js", "GET", "Document"));
        assert!(!eligible("https://chatgpt.com/cdn/foo.js", "GET", "Fetch"));
        assert!(!eligible("https://other.com/foo.js", "GET", "Script"));
        assert!(!eligible("https://chatgpt.com/cdn-assets/foo.js", "GET", "Script"));
    }

    #[test]
    fn static_content_type_matches() {
        assert!(is_static_content_type("text/css"));
        assert!(is_static_content_type("application/javascript; charset=utf-8"));
        assert!(is_static_content_type("font/woff2"));
        assert!(is_static_content_type("image/png"));
        assert!(!is_static_content_type("application/json"));
        assert!(!is_static_content_type("text/html"));
    }

    #[test]
    fn cache_key_is_stable_and_pathable() {
        let k1 = cache_key("https://chatgpt.com/cdn/assets/a.js");
        let k2 = cache_key("https://chatgpt.com/cdn/assets/a.js");
        assert_eq!(k1, k2);
        assert_eq!(k1.len(), 64);
        let (meta, bin) = entry_paths(&k1);
        assert!(meta.to_string_lossy().contains(&k1[..2]));
        assert!(bin.to_string_lossy().contains(&k1[..2]));
    }

    #[test]
    fn parse_max_age_handles_common_forms() {
        assert_eq!(parse_max_age("public, max-age=3600"), Some(3600));
        assert_eq!(parse_max_age("max-age=0"), Some(0));
        assert_eq!(parse_max_age("no-cache"), None);
        assert_eq!(parse_max_age("s-maxage=60"), Some(60));
    }

    #[test]
    fn set_cookie_allowlist_only_blocks_non_technical_cookies() {
        let sc = |v: &str| json!({ "name": "set-cookie", "value": v });
        // 只有 Cloudflare 技术 cookie：允许缓存（落盘时剥离，回放永不带）
        assert!(!has_disallowed_set_cookie(&[sc("__cf_bm=abc; Path=/; Domain=chatgpt.com")]));
        // 会话类 cookie：拒绝
        assert!(has_disallowed_set_cookie(&[sc("sessionid=xyz; Path=/")]));
        // 技术 cookie 与会话 cookie 并存：仍然拒绝
        assert!(has_disallowed_set_cookie(&[
            sc("__cf_bm=abc; Path=/"),
            sc("sessionid=xyz; Path=/"),
        ]));
        // 没有 Set-Cookie：不拒绝
        assert!(has_disallowed_set_cookie(&[]));
        // cookie name 按 RFC 6265 大小写敏感： "__CF_BM" 不在安全名单内
        assert!(has_disallowed_set_cookie(&[sc("__CF_BM=abc; Path=/")]));
        // 非 set-cookie 头不参与判断
        assert!(!has_disallowed_set_cookie(&[json!({
            "name": "content-type",
            "value": "application/javascript"
        })]));
    }

    #[test]
    fn counters_bucket_by_project_and_profile_session() {
        reset_counters();
        bump_hit(Some("p1"), "profA", 100);
        bump_miss(Some("p1"), "profA");
        bump_stored(None, "profB");
        bump_event("reject:content-type", None, "profB");
        let snap = counters_snapshot();
        // 项目归因：p1 命中 1 / 未命中 1；无主 profile 落 "unassigned" 桶
        let p1 = snap.by_project.get("p1").expect("p1 bucket");
        assert_eq!((p1.hits, p1.misses), (1, 1));
        let un = snap.by_project.get(UNASSIGNED).expect("unassigned bucket");
        assert_eq!(un.stored, 1);
        assert_eq!(un.events.get("reject:content-type"), Some(&1));
        // 全局计数同步累加
        assert_eq!((snap.hits, snap.misses, snap.stored), (1, 1, 1));
        // 会话计数可被取走，且取一次后即空
        let sum = take_session_summary("profA").expect("profA session summary");
        assert_eq!(sum.pointer("/misses").and_then(|v| v.as_u64()), Some(1));
        assert_eq!(sum.pointer("/hits").and_then(|v| v.as_u64()), Some(1));
        assert!(counters_snapshot().sessions.get("profA").is_none());
        assert!(counters_snapshot().sessions.get("profB").is_some());
        reset_counters();
    }
}
