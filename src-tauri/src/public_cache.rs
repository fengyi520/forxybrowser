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
//!   - 含 Set-Cookie 的响应绝不缓存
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
pub static WHITELIST_PREFIXES: &[&str] = &[
    "https://chatgpt.com/cdn/",
];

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

/// 落盘一条缓存。任何条件不满足（非静态类型 / 带 Set-Cookie / max-age=0 /
/// body 过大等）都返回 Ok(false)，绝不缓存。成功时返回 Ok(true)。
pub fn store(url: &str, status: u16, response_headers: &[Value], body: &[u8]) -> Result<bool> {
    if body.is_empty() || body.len() as u64 > MAX_BODY_BYTES {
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
            // 带 Cookie 的响应绝不缓存：会话数据不得跨 profile/账号泄漏。
            return Ok(false);
        }
        if name.eq_ignore_ascii_case("content-type") && !value.is_empty() {
            content_type = Some(value.to_string());
        }
        if name.eq_ignore_ascii_case("cache-control") {
            if has_no_store(value) {
                return Ok(false);
            }
            if let Some(secs) = parse_max_age(value) {
                if secs == 0 {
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

#[derive(Default, Clone)]
struct CacheCounters {
    hits: u64,
    misses: u64,
    saved_bytes: u64,
    stored: u64,
}

static COUNTERS: Mutex<Option<CacheCounters>> = Mutex::new(None);

fn counters() -> &'static Mutex<Option<CacheCounters>> {
    &COUNTERS
}

/// 命中：记录省下的下载字节数。
pub fn bump_hit(saved_bytes: u64) {
    if let Ok(mut c) = counters().lock() {
        let c = c.get_or_insert_with(CacheCounters::default);
        c.hits += 1;
        c.saved_bytes += saved_bytes;
    }
}

/// 未命中（符合缓存条件但缓存里没有）。
pub fn bump_miss() {
    if let Ok(mut c) = counters().lock() {
        c.get_or_insert_with(CacheCounters::default).misses += 1;
    }
}

/// 成功落盘一条。
pub fn bump_stored() {
    if let Ok(mut c) = counters().lock() {
        c.get_or_insert_with(CacheCounters::default).stored += 1;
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

/// 聚合统计：命中/未命中/命中率/已省流量/磁盘占用/白名单。
pub fn stats() -> Value {
    let c = counters_snapshot();
    let total = c.hits + c.misses;
    let hit_rate = if total > 0 { c.hits as f64 / total as f64 } else { 0.0 };
    let bytes = disk_bytes();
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
    })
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
}
