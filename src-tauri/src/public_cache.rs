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
use anyhow::{anyhow, Result};
use chrono::Utc;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use std::collections::{HashMap, HashSet};
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::{Mutex, MutexGuard};

/// 默认 TTL：30 天。白名单内的 CDN 静态资源文件名均带内容 hash
/// （如 root-fmkeakwv.css），内容不可变，且服务器下发 max-age=2592000（30 天）；
/// 原 7 天上限会让批量注册间隔超过一周时把 50+MB 静态资源全部重下，
/// 故将默认值/上限提到 30 天以对齐 CDN 的实际缓存语义。
pub const DEFAULT_TTL_SECS: u64 = 30 * 24 * 60 * 60;
/// 单条 body 上限（超过即放弃缓存，避免撑爆内存/磁盘）。
pub const MAX_BODY_BYTES: u64 = 16 * 1024 * 1024;

/// 默认白名单前缀（用户可在设置页增删，持久化到 cache-whitelist.json）。
/// 命中这些公开 CDN 静态资源目录的 GET 请求才会进出缓存。
/// 只放行与账号指纹无关的公开静态文件；动态/私有接口永远不在名单内。
/// - `chatgpt.com/cdn/`：ChatGPT 主站静态资源（盘上项目缓存 584 条证据）。
/// - `cdn.oaistatic.com/`：ChatGPT 另一批静态包的域名（项目缓存另有 49 条）。
/// - `auth-cdn.oaistatic.com/`：auth.openai.com 登录/注册页静态资源（JS/CSS/
///   字体，2026-09 抓包 109 条）。注册流程若漏了它，每个新号都要重下 ~2 MB。
/// - `cdn.openai.com/`：OpenAI 公共字体/图标等（注册页 Font，13 条）。
pub static DEFAULT_WHITELIST_PREFIXES: &[&str] = &[
    "https://chatgpt.com/cdn/",
    // 注册流程（未登录态）的前端 bundle 目录。实测 2026-09-23：热态每轮仍有
    // 2.49MB 的 Script 从这里下载、公共缓存对这批 0 命中（misses=0 却下了
    // 2.49MB ⇒ 根本不在白名单里，连"未命中"都记不到）；老白名单只覆盖
    // /cdn/，这一批一直在名单外重复下载。冷轮 66MB 的 Script 也是同一批。
    "https://chatgpt.com/unauth-mweb/assets/",
    "https://cdn.oaistatic.com/",
    "https://auth-cdn.oaistatic.com/",
    "https://cdn.openai.com/",
];

/// 公共缓存的运行时配置（懒加载：首次读取时载入 `cache-whitelist.json`）。
///
/// 三个字段，缺省时一律取**安全档**：
/// - `enabled`：总开关。false 时公共缓存整体停用 —— 不缓存、不回放，而且
///   `fetch_enable_patterns` 一个 pattern 都不挂，静态资源因此恢复 Chromium
///   的并发预取与 HTTP 缓存查找。被 CDP 拦截的请求会跳过 HTTP 缓存查找，
///   资源也会被逐个串行化，这两点都与原生 Chrome 的行为不一致。
/// - `scope`：`global` = 跨 profile 共享同一份缓存；`profile` = 只在同一个
///   profile 内复用。**ChatGPT 的 bundle 按 AB 实验组编译、hash 编码实验版本，
///   跨账号复用等于把不同账号聚成同一个簇** —— 批量注册场景必须用 `profile`。
/// - `prefixes`：手填前缀，语义是**整体替换**而不是合并：配置文件里存了
///   非空列表就用它，否则回落默认值。设置页从默认值起步编辑，所以正常路径下
///   默认前缀不会丢；用户删掉某条默认前缀是明确表达「不要它」，合并语义
///   反而会把它复活。
#[derive(Clone, Debug)]
struct CacheConfig {
    enabled: bool,
    scope: String,
    prefixes: Vec<String>,
}

static WHITELIST: std::sync::LazyLock<Mutex<Option<CacheConfig>>> =
    std::sync::LazyLock::new(|| Mutex::new(None));

fn whitelist_path() -> Result<PathBuf> {
    Ok(store::config_root()?.join("cache-whitelist.json"))
}

/// 读配置并缓存到进程内存。文件缺失或字段缺失时的默认值取安全档：
/// **公共缓存默认关闭、作用域默认按 profile 隔离**。显式设置白名单
/// （`set_whitelist` / `reset_whitelist`）视为用户主动开启，会把 `enabled`
/// 置回 true。
fn load_config() -> CacheConfig {
    let mut g = WHITELIST.lock().unwrap_or_else(|p| p.into_inner());
    if g.is_none() {
        let mut cfg = CacheConfig {
            enabled: false,
            scope: "profile".to_string(),
            prefixes: DEFAULT_WHITELIST_PREFIXES.iter().map(|s| s.to_string()).collect(),
        };
        if let Ok(p) = whitelist_path() {
            if let Ok(body) = fs::read_to_string(&p) {
                if let Ok(v) = serde_json::from_str::<Value>(&body) {
                    if let Some(e) = v.get("enabled").and_then(|x| x.as_bool()) {
                        cfg.enabled = e;
                    }
                    if let Some(s) = v.get("scope").and_then(|x| x.as_str()) {
                        if s == "global" || s == "profile" {
                            cfg.scope = s.to_string();
                        }
                    }
                    if let Some(arr) = v.get("prefixes").and_then(|x| x.as_array()) {
                        let saved: Vec<String> =
                            arr.iter().filter_map(|x| x.as_str().map(String::from)).collect();
                        if !saved.is_empty() {
                            cfg.prefixes = saved;
                        }
                    }
                }
            }
        }
        *g = Some(cfg);
    }
    g.clone().unwrap_or_else(|| CacheConfig {
        enabled: false,
        scope: "profile".to_string(),
        prefixes: Vec::new(),
    })
}

/// 手填/默认那部分前缀（`cache-whitelist.json` 的 `prefixes`）。
/// 语义是**整体替换**：文件里有非空列表就用它，否则回落默认值。
fn base_whitelist() -> Vec<String> {
    load_config().prefixes
}

/// 公共缓存总开关。false 时 `whitelist_prefixes()` 返回空 → `eligible()`
/// 全部拒绝 → 既不缓存也不回放，CDP 侧一个 pattern 都不挂。
pub fn cache_enabled() -> bool {
    load_config().enabled
}

/// 缓存作用域：`global`（跨 profile 共享）或 `profile`（profile 内复用）。
pub fn cache_scope() -> String {
    load_config().scope
}

/// 打开/关闭公共缓存总开关（不影响已落盘的条目）。
pub fn set_cache_enabled(on: bool) -> Result<Value> {
    // 先单独加载一次再取锁：`load_config()` 自己也要锁 WHITELIST，而 Mutex
    // 不可重入 —— 持有锁时再调它就是自死锁（整个 public_cache 测试组会一起挂起）。
    load_config();
    {
        let mut g = WHITELIST.lock().unwrap_or_else(|p| p.into_inner());
        if let Some(cfg) = g.as_mut() {
            cfg.enabled = on;
        }
    }
    save_whitelist_file()?;
    Ok(json!({ "ok": true, "enabled": on }))
}

/// 切换缓存作用域。`profile` = 同一个 profile 内复用、跨 profile 隔离
/// （批量注册场景的正确值）；`global` = 回到跨 profile 共享。
pub fn set_cache_scope(scope: &str) -> Result<Value> {
    let scope = scope.trim().to_ascii_lowercase();
    if scope != "global" && scope != "profile" {
        return Err(anyhow!("缓存作用域只能是 global 或 profile：{scope}"));
    }
    // 同上：先加载再取锁，Mutex 不可重入。
    load_config();
    {
        let mut g = WHITELIST.lock().unwrap_or_else(|p| p.into_inner());
        if let Some(cfg) = g.as_mut() {
            cfg.scope = scope.clone();
        }
    }
    save_whitelist_file()?;
    Ok(json!({ "ok": true, "scope": scope }))
}

/// 当前生效的白名单 = 手填/默认 ∪ 自动学习到的目录。
/// 两者共用同一套缓存逻辑：学习只是把「这个目录里的静态资源是公开的」这条结论
/// 写下来，真正落盘仍要过 `store()` 的全部闸门。
/// 总开关关闭时返回空 —— 上游 `eligible()` / `fetch_enable_patterns()` 都靠它。
pub fn whitelist_prefixes() -> Vec<String> {
    if !cache_enabled() {
        return Vec::new();
    }
    let mut out = base_whitelist();
    for p in learned_prefixes() {
        if !out.contains(&p) {
            out.push(p);
        }
    }
    out
}

// ======================= 自动学习（auto-learn） =======================

/// 自动学习开关的默认值：开。用户可在设置页关掉，已学到的条目仍然生效。
fn default_auto_learn() -> bool {
    true
}

/// 候选表上限，防某个站点把 URL 空间打爆时内存失控。
const LEARN_SEEN_MAX: usize = 4096;
/// 同一目录要几个不同 profile 见过才落定。单账号独有的资源不可能同时被两个
/// 隔离环境下载到 —— 这条阈值是防跨账号污染的关键。
const LEARN_MIN_PROFILES: usize = 2;

/// 学习状态：已学习的前缀 + 开关 + 「见过谁」的候选计数。
#[derive(Default)]
struct LearnState {
    loaded: bool,
    auto: bool,
    learned: Vec<String>,
    /// prefix -> 见过它的 profile 集合（内存态，进程重启后重新计数）。
    seen: HashMap<String, HashSet<String>>,
}

static LEARN: std::sync::LazyLock<Mutex<LearnState>> =
    std::sync::LazyLock::new(|| Mutex::new(LearnState::default()));

fn load_learn_state(st: &mut LearnState) {
    if st.loaded {
        return;
    }
    st.loaded = true;
    st.auto = default_auto_learn();
    let Ok(p) = whitelist_path() else { return };
    let Ok(body) = fs::read_to_string(&p) else { return };
    let Ok(v) = serde_json::from_str::<Value>(&body) else { return };
    if let Some(arr) = v.get("learned").and_then(|x| x.as_array()) {
        st.learned = arr
            .iter()
            .filter_map(|x| x.as_str().map(String::from))
            .collect();
    }
    if let Some(auto) = v.get("auto_learn").and_then(|x| x.as_bool()) {
        st.auto = auto;
    }
}

/// 落盘：手填列表 + 已学习 + 开关一起写。任何一处变更都走这里，避免互相覆盖。
/// `enabled` / `scope` 也在这里落盘 —— 少了这两个字段，下次任何一次白名单
/// 编辑都会把总开关和作用域打回默认值。
fn save_whitelist_file() -> Result<()> {
    let cfg = load_config();
    let (learned, auto) = {
        let mut g = LEARN.lock().unwrap_or_else(|p| p.into_inner());
        load_learn_state(&mut g);
        (g.learned.clone(), g.auto)
    };
    let body = serde_json::to_string_pretty(&json!({
        "enabled": cfg.enabled,
        "scope": cfg.scope,
        "prefixes": cfg.prefixes,
        "learned": learned,
        "auto_learn": auto,
    }))?;
    fs::write(whitelist_path()?, body)?;
    Ok(())
}

/// 自动学习到（并已生效）的前缀。
pub fn learned_prefixes() -> Vec<String> {
    let mut g = LEARN.lock().unwrap_or_else(|p| p.into_inner());
    load_learn_state(&mut g);
    g.learned.clone()
}

/// 自动学习开关的当前值。
pub fn auto_learn_enabled() -> bool {
    let mut g = LEARN.lock().unwrap_or_else(|p| p.into_inner());
    load_learn_state(&mut g);
    g.auto
}

/// 打开/关闭自动学习（已学到的条目不受影响）。
pub fn set_auto_learn(on: bool) -> Result<Value> {
    {
        let mut g = LEARN.lock().unwrap_or_else(|p| p.into_inner());
        load_learn_state(&mut g);
        g.auto = on;
    }
    save_whitelist_file()?;
    Ok(json!({ "ok": true, "auto_learn": on }))
}

/// 忘掉一条已学习的前缀。
pub fn forget_learned(prefix: &str) -> Result<Value> {
    let removed = {
        let mut g = LEARN.lock().unwrap_or_else(|p| p.into_inner());
        load_learn_state(&mut g);
        let before = g.learned.len();
        g.learned.retain(|p| p != prefix);
        before - g.learned.len()
    };
    save_whitelist_file()?;
    Ok(json!({ "ok": true, "removed": removed, "learned": learned_prefixes() }))
}

/// 清空全部已学习前缀（手填列表不动）。
pub fn clear_learned() -> Result<Value> {
    let n = {
        let mut g = LEARN.lock().unwrap_or_else(|p| p.into_inner());
        load_learn_state(&mut g);
        let n = g.learned.len();
        g.learned.clear();
        g.seen.clear();
        n
    };
    save_whitelist_file()?;
    Ok(json!({ "ok": true, "cleared": n }))
}

/// 从一条资源 URL 推「目录前缀」：去掉最后一段，保留 `https://host/a/b/`。
/// 带 query/fragment 的一律不学 —— 按账号签发的静态 URL 常靠 query 带 token，
/// 缓存下来就是跨账号污染；根目录（`https://host/x.js`）也不学，粒度太粗。
fn dir_prefix(url: &str) -> Option<String> {
    if url.contains('?') || url.contains('#') {
        return None;
    }
    let u = url::Url::parse(url).ok()?;
    if u.scheme() != "https" {
        return None;
    }
    if !u.username().is_empty() || u.password().is_some() {
        return None;
    }
    let path = u.path();
    let cut = path.rfind('/')?;
    if cut == 0 {
        return None;
    }
    Some(format!("https://{}{}", u.host_str()?, &path[..=cut]))
}

/// CDP `Network.responseReceived` 的响应头是小写键的对象；取一个头。
fn header_value<'a>(headers: &'a Value, name: &str) -> Option<&'a str> {
    let obj = headers.as_object()?;
    if let Some(v) = obj.get(name) {
        return v.as_str();
    }
    obj.iter()
        .find(|(k, _)| k.eq_ignore_ascii_case(name))
        .and_then(|(_, v)| v.as_str())
}

/// 只看响应头就能判定的闸门（与 `store()` 同一套，多出来的只有「必须 200」）。
fn learnable_response(url: &str, status: u16, headers: &Value) -> bool {
    if status != 200 {
        return false;
    }
    let ct = header_value(headers, "content-type").unwrap_or("");
    let cc = header_value(headers, "cache-control").unwrap_or("");
    // A newly discovered directory is not trusted like a user-configured
    // CDN prefix: require the origin's explicit shared-cache declaration.
    if !has_cache_directive(cc, "public") || parse_max_age(cc).unwrap_or(0) == 0 {
        return false;
    }
    if !is_static_content_type(ct)
        && !(is_opaque_binary_type(ct)
            && is_static_asset_ext(url)
            && has_cache_directive(cc, "public")
            && parse_max_age(cc).unwrap_or(0) > 0)
    {
        return false;
    }
    // Set-Cookie 在 CDP 里是 `\n` 分隔的一整条字符串
    if let Some(sc) = header_value(headers, "set-cookie") {
        for one in sc.split('\n') {
            let name = cookie_name_of(one);
            if !name.is_empty() && !SAFE_COOKIE_NAMES.contains(&name) {
                return false;
            }
        }
    }
    if has_no_store(cc)
        || has_cache_directive(cc, "private")
        || has_cache_directive(cc, "no-cache")
    {
        return false;
    }
    if header_value(headers, "vary").is_some_and(has_unsafe_vary) {
        return false;
    }
    true
}

/// 非白名单静态资源的被动捕获闸门。只有明确标记为共享缓存、带有效
/// max-age 的公开 GET 响应才读取 body；当前请求不启用 Fetch 通配拦截，
/// 因而不干扰 Chromium 的原生 HTTP 缓存。
pub fn observed_capture_eligible(
    url: &str,
    status: u16,
    headers: &Value,
    method: &str,
    resource_type: &str,
) -> bool {
    let ct = header_value(headers, "content-type").unwrap_or("");
    if !method.eq_ignore_ascii_case("GET") || !is_observable_static(url, resource_type, ct) {
        return false;
    }
    if dir_prefix(url).is_none() {
        return false;
    }
    if !is_static_content_type(ct)
        && !(is_opaque_binary_type(ct) && is_static_asset_ext(url))
    {
        return false;
    }
    let cc = header_value(headers, "cache-control").unwrap_or("");
    if !has_cache_directive(cc, "public") || parse_max_age(cc).unwrap_or(0) == 0 {
        return false;
    }
    if header_value(headers, "content-length")
        .and_then(|n| n.parse::<u64>().ok())
        .is_some_and(|n| n > MAX_BODY_BYTES)
    {
        return false;
    }
    if status != 200
        || has_no_store(cc)
        || has_cache_directive(cc, "private")
        || has_cache_directive(cc, "no-cache")
        || header_value(headers, "vary").is_some_and(has_unsafe_vary)
    {
        return false;
    }
    if let Some(sc) = header_value(headers, "set-cookie") {
        if sc.split('\n').any(|one| {
            let name = cookie_name_of(one);
            !name.is_empty() && !SAFE_COOKIE_NAMES.contains(&name)
        }) {
            return false;
        }
    }
    true
}

/// 观察一条**非白名单**的静态响应：过全部闸门、且被 ≥2 个不同 profile 见过的
/// 目录前缀会被自动学习并立即生效。返回刚学会的前缀（调用方负责记日志、刷新
/// worker 的拦截 pattern）。
pub fn learn_from_observation(
    url: &str,
    status: u16,
    headers: &Value,
    profile: &str,
) -> Option<String> {
    if url.is_empty() || profile.is_empty() || !learnable_response(url, status, headers) {
        return None;
    }
    let prefix = dir_prefix(url)?;
    // 已被现有白名单覆盖（默认/手填/已学习）就不用学
    if whitelist_prefixes().iter().any(|p| url.starts_with(p)) {
        return None;
    }
    let mut g = LEARN.lock().unwrap_or_else(|p| p.into_inner());
    load_learn_state(&mut g);
    if !g.auto {
        return None;
    }
    if g.seen.len() >= LEARN_SEEN_MAX && !g.seen.contains_key(&prefix) {
        g.seen.clear();
    }
    let profiles = g.seen.entry(prefix.clone()).or_default();
    profiles.insert(profile.to_string());
    if profiles.len() < LEARN_MIN_PROFILES || g.learned.contains(&prefix) {
        return None;
    }
    g.learned.push(prefix.clone());
    drop(g);
    if let Err(e) = save_whitelist_file() {
        eprintln!("[public-cache] persist learned prefix failed: {e}");
    }
    Some(prefix)
}

/// 校验单个前缀：必须 https:// 开头且含有效域名，防止误填动态接口。
fn validate_prefix(p: &str) -> Result<()> {
    if !p.starts_with("https://") {
        return Err(anyhow!("前缀必须以 https:// 开头：{p}"));
    }
    let rest = &p["https://".len()..];
    let host = rest.split('/').next().unwrap_or("");
    if host.is_empty() || !host.contains('.') {
        return Err(anyhow!("前缀缺少有效域名：{p}"));
    }
    Ok(())
}

/// 整体设置白名单（去空、去重、校验），持久化并刷新内存。
/// 显式设置白名单 = 用户主动要开公共缓存，所以 `enabled` 置回 true；
/// `scope` 原样保留（隔离与共享是两件事，不该被白名单编辑顺带改掉）。
pub fn set_whitelist(prefixes: Vec<String>) -> Result<Value> {
    let mut cleaned: Vec<String> = Vec::new();
    for raw in prefixes {
        let p = raw.trim().to_string();
        if p.is_empty() {
            continue;
        }
        validate_prefix(&p)?;
        if !cleaned.contains(&p) {
            cleaned.push(p);
        }
    }
    // 同上：先加载再取锁，Mutex 不可重入。
    load_config();
    {
        let mut g = WHITELIST.lock().unwrap_or_else(|p| p.into_inner());
        let scope = g.as_ref().map(|c| c.scope.clone()).unwrap_or_else(|| "profile".into());
        *g = Some(CacheConfig { enabled: true, scope, prefixes: cleaned.clone() });
    }
    // 走统一落盘入口，别把 learned / auto_learn 覆盖掉
    save_whitelist_file()?;
    Ok(json!({ "ok": true, "count": cleaned.len(), "prefixes": cleaned }))
}

/// 恢复默认白名单。作用域一并回到 `global`（旧的跨 profile 共享语义），
/// 需要隔离时用 `set_cache_scope("profile")` 单独切。
pub fn reset_whitelist() -> Result<Value> {
    let out = set_whitelist(DEFAULT_WHITELIST_PREFIXES.iter().map(|s| s.to_string()).collect())?;
    set_cache_scope("global")?;
    Ok(out)
}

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
        if value.split('\n').any(|one| !SAFE_COOKIE_NAMES.contains(&cookie_name_of(one))) {
            return true;
        }
    }
    false
}

/// 本地合成响应（回放命中）带的标记头。回放路径与记账路径共用同一个名字，
/// 免得两边写歪。
pub const LOCAL_HIT_HEADER: &str = "X-Forxy-Cache";
/// 公共缓存回放的标记值（同时也会发给页面，协议台里能直接看到命中）。
pub const LOCAL_HIT_VALUE: &str = "HIT";
/// 规则 mock：`Fetch.fulfillRequest` 在请求阶段整体伪造，服务端没参与。
pub const LOCAL_MOCK_VALUE: &str = "MOCK";
/// 断点"整体伪造"：同样是请求阶段的本地合成（响应侧改 body 不走这条路，
/// 那种情况真实字节已经下载过了，不能算合成）。
pub const LOCAL_RULE_VALUE: &str = "RULE";
/// 我们自己会写的全部标记值。白名单式匹配（而不是"有头就算"）是为了不给
/// 站点留下"发一个头就能让本工具少记账"的口子。
const LOCAL_VALUES: &[&str] = &[LOCAL_HIT_VALUE, LOCAL_MOCK_VALUE, LOCAL_RULE_VALUE];

/// 给一个要 fulfill 的响应头列表补上本地合成标记（不存在则追加）。
pub fn mark_synthesized(headers: &mut Vec<Value>, value: &str) {
    let has = headers.iter().any(|h| {
        h.get("name")
            .and_then(|n| n.as_str())
            .map(|n| n.eq_ignore_ascii_case(LOCAL_HIT_HEADER))
            .unwrap_or(false)
    });
    if !has {
        headers.push(json!({ "name": LOCAL_HIT_HEADER, "value": value }));
    }
}

/// 这条 requestId 是不是"本地合成"（回放命中 / mock / 断点伪造）——即**没有任何
/// 网络传输**，不能计入消耗流量、也不能算未命中。
///
/// 三层判据按可靠性排序，任一命中即算（命中即从集合里移除，集合有界不泄漏）：
///   1. `synthesized`：由 `Network.responseReceived` 的标记响应头写入，用的是
///      **Network 事件自己的 requestId**，与 `loadingFinished` 同源 —— 最可靠；
///   2. `fulfilled_rid`：fulfill 时记录的裸 requestId（不看 session）；
///   3. `fulfilled`：fulfill 时记录的 `session::requestId`。
///
/// 只按 3 会漏：`Fetch.fulfillRequest` 的 requestId 与随后 Network 事件的
/// requestId 并不相同（实测 `misses` 已归零、字节却仍从兜底分支漏进 net）。
pub fn is_served_locally(
    key: &str,
    request_id: &str,
    fulfilled: &mut HashSet<String>,
    fulfilled_rid: &mut HashSet<String>,
    synthesized: &mut HashSet<String>,
) -> bool {
    // A response can be identified both by Fetch.networkId and by its marker.
    // Consume every matching signal, otherwise a leftover can mask a later
    // request that reuses the same id.
    let mut local = fulfilled.remove(key);
    local |= synthesized.remove(key);
    if !request_id.is_empty() {
        local |= fulfilled_rid.remove(request_id);
        local |= synthesized.remove(request_id);
    }
    local
}

/// Record the Network-domain ID supplied by Fetch.requestPaused. The Fetch
/// requestId is not necessarily the ID later used by Network.loadingFinished.
/// If the engine omits networkId, retain the old Fetch-ID fallback.
pub fn record_fulfilled_network_ids(
    session: &str,
    fetch_id: &str,
    network_id: Option<&str>,
    fulfilled: &mut HashSet<String>,
    fulfilled_rid: &mut HashSet<String>,
) {
    let id = network_id.filter(|id| !id.is_empty()).unwrap_or(fetch_id);
    if !id.is_empty() {
        fulfilled.insert(format!("{session}::{id}"));
        fulfilled_rid.insert(id.to_string());
    }
}

/// Mark a locally synthesized Network response before examining resourceType:
/// Chromium can report a fulfilled Script/CSS response as "Other". A later
/// loadingFinished event for this Network requestId must not count as traffic.
pub fn record_synthesized_network_response(
    params: &Value,
    session: &str,
    synthesized: &mut HashSet<String>,
) -> bool {
    let local = params
        .pointer("/response/headers")
        .map(is_synthesized_response)
        .unwrap_or(false);
    if !local {
        return false;
    }
    let request_id = params.get("requestId").and_then(|v| v.as_str()).unwrap_or("");
    if !request_id.is_empty() {
        if synthesized.len() > 4096 {
            synthesized.clear();
        }
        synthesized.insert(format!("{session}::{request_id}"));
        synthesized.insert(request_id.to_string());
    }
    true
}

/// 判断一个 CDP `Network.responseReceived` 的响应是不是**本地合成**的（公共缓存
/// 回放）。这是"这次请求没有任何网络传输"最可靠的判据：
///
/// 原来只靠 `served_public` / `public_fulfilled` 两个集合，键是 `session::requestId`
/// —— 实测该对齐会失配（被缓存服务的请求照样被当成真下载，`misses ≈ 公共命中数`、
/// `net ≈ saved`），于是「消耗流量」被凭空放大到与「省下流量」同量级。响应头是我们
/// 自己加进去的，判定不受会话/键对齐影响。
pub fn is_synthesized_response(headers: &Value) -> bool {
    let Some(obj) = headers.as_object() else { return false };
    obj.iter()
        .find(|(k, _)| k.eq_ignore_ascii_case(LOCAL_HIT_HEADER))
        .and_then(|(_, v)| v.as_str())
        .map(|v| {
            LOCAL_VALUES
                .iter()
                .any(|known| v.eq_ignore_ascii_case(known))
        })
        .unwrap_or(false)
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

/// body 是否还是「压着」的字节流（只有魔数可靠的几种能认出）。
/// brotli 没有魔数，一律按已解压处理 —— 这正是本引擎的实测行为。
fn body_looks_compressed(body: &[u8]) -> bool {
    body.starts_with(&[0x1f, 0x8b]) // gzip
        || body.starts_with(&[0x28, 0xb5, 0x2f, 0xfd]) // zstd
        || body.starts_with(&[0x78, 0x01]) // zlib/deflate（最低压缩级）
        || body.starts_with(&[0x78, 0x9c])
        || body.starts_with(&[0x78, 0xda])
}

/// 拿到的 body 是不是已经被引擎解压过。
/// `encoded_len` = 响应头 `content-length`（压缩后的长度），只有落盘时拿得到。
///   - 与 body 长度不一致 → 已解压（明文必然比压缩流长）；
///   - 一致 → 还压着（content-length 是压缩后的长度，对得上说明没解压）；
///   - 没有该头 → 按本引擎实测行为（`Fetch.getResponseBody` 返回已解压 body），
///     但保留可识别压缩流的例外，防的是引擎行为变化。
fn body_is_decoded(body: &[u8], encoded_len: Option<u64>) -> bool {
    match encoded_len {
        Some(n) => n != body.len() as u64,
        None => !body_looks_compressed(body),
    }
}

/// 落盘/回放共用的头处理：body 已经解压过时，`content-encoding` 就是假声明，
/// 必须去掉 —— 留着等于让浏览器去解压一份明文。
///
/// 背景（实测 2026-09-22）：`Fetch.getResponseBody` 在本引擎上返回**已解压**的
/// body，而响应头仍带 `content-encoding: br`；磁盘上 2371 条声明 br 的条目里，
/// 0 条的 body 真的是 brotli 流（`sprites-core-*.svg` 是明文 `<svg …>`）。
/// 之所以一直没出事，只是因为引擎把 `Fetch.fulfillRequest` 的 body 原样使用、
/// 不按声明的编码解压；一旦引擎开始尊重这个头（或被 Chromium 自己缓存后在
/// 未拦截的时刻读到），缓存里的 JS/CSS 会一起加载失败。
///
/// 回放路径传 `encoded_len = None`（老条目里没存 content-length），靠魔数嗅探
/// 兜底：老条目因此在下次命中时就自动被纠正，不需要清缓存。
pub fn strip_stale_content_encoding(
    headers: &[[String; 2]],
    body: &[u8],
    encoded_len: Option<u64>,
) -> Vec<[String; 2]> {
    if !body_is_decoded(body, encoded_len) {
        return headers.to_vec();
    }
    headers
        .iter()
        .filter(|[n, _]| !n.eq_ignore_ascii_case("content-encoding"))
        .cloned()
        .collect()
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CachedEntry {
    pub url: String,
    pub status: u16,
    pub fetched_at: u64,
    pub expires_at: u64,
    pub bytes: u64,
    /// New entries bind the metadata to the exact body bytes. Old entries have
    /// no digest and remain deserializable after an upgrade, but are not replayed.
    #[serde(default)]
    pub body_sha256: Option<String>,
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
    if !whitelist_prefixes().iter().any(|p| url.starts_with(p)) {
        return false;
    }
    // 静态类型之外，白名单 CDN 目录下被引擎标为 "Other" 的资源也放行：
    // 实测 sprites-core-*.svg 等静态 SVG 被标为 Other 而非 Image，曾导致
    // 注册页约 1.3MB 静态资源永远不进缓存。落盘阶段仍有
    // `is_static_content_type` 兜底（image/svg+xml 属于 image/*），
    // 非静态内容不会真的被缓存。
    is_static_resource_type(resource_type) || resource_type == "Other"
}

/// CDP resourceType 是否为静态资源类型。动态请求（Document/XHR/Fetch/
/// WebSocket/EventSource/Manifest 等）一律不缓存。
pub fn is_static_resource_type(rt: &str) -> bool {
    matches!(rt, "Script" | "Stylesheet" | "Font" | "Image" | "Imageset")
}

/// Chromium sometimes labels SVG/WASM and other binary assets as `Other`.
/// Only trust that label when both the MIME and filename say static asset.
pub fn is_observable_static(url: &str, rt: &str, content_type: &str) -> bool {
    is_static_resource_type(rt)
        || (rt == "Other"
            && is_static_asset_ext(url)
            && (is_static_content_type(content_type)
                || is_opaque_binary_type(content_type)))
}

/// 响应 Content-Type 是否为可缓存的静态资源类型。
pub fn is_static_content_type(ct: &str) -> bool {
    let ct = normalized_content_type(ct);
    ct == "text/css"
        || ct == "application/javascript"
        || ct == "text/javascript"
        || ct == "application/x-javascript"
        || ct == "application/wasm"
        || ct.starts_with("font/")
        || ct.starts_with("image/")
}

/// Content-Type 归一化：去掉 `; charset=...` 参数并转小写。
fn normalized_content_type(ct: &str) -> String {
    ct.split(';').next().unwrap_or("").trim().to_ascii_lowercase()
}

/// URL 最后一段路径的扩展名（小写，无点；没有则空串）。
/// 查询串/锚点先剥掉，`a.js?x=1` 也要认出来。
fn extension_of(url: &str) -> String {
    let path = url.split(['?', '#']).next().unwrap_or("");
    let last = path.rsplit('/').next().unwrap_or("");
    match last.rsplit_once('.') {
        Some((stem, ext)) if !stem.is_empty() => ext.to_ascii_lowercase(),
        _ => String::new(),
    }
}

/// 只可能出现在静态资源文件上的扩展名。
fn is_static_asset_ext(url: &str) -> bool {
    matches!(
        extension_of(url).as_str(),
        "js" | "mjs"
            | "css"
            | "map"
            | "wasm"
            | "woff"
            | "woff2"
            | "ttf"
            | "otf"
            | "eot"
            | "svg"
            | "png"
            | "jpg"
            | "jpeg"
            | "webp"
            | "avif"
            | "gif"
            | "ico"
            | "bmp"
    )
}

/// MIME 不足以判定、需要靠扩展名兜底的「静态二进制」响应类型。
/// 这些类型本身既可能是一个字体，也可能是一份动态数据，单独看没有信息量。
fn is_opaque_binary_type(ct: &str) -> bool {
    let ct = normalized_content_type(ct);
    matches!(ct.as_str(), "application/octet-stream" | "binary/octet-stream")
        || ct.starts_with("application/font")
        || ct.starts_with("application/x-font")
        || ct == "application/vnd.ms-fontobject"
}

/// 落盘判定的最终口径：MIME 明确是静态资源，或者「MIME 是不透明二进制 +
/// URL 扩展名确实是静态资源 + URL 落在白名单前缀内」三条同时成立。
///
/// 后半段是为 `cdn.openai.com` 的字体加的（实测 2026-09-22）：
/// `/common/fonts/openai-sans/v3/OpenAISans-Medium.woff2` 的响应头是
/// `Content-Type: application/octet-stream`、`Cache-Control: public,
/// max-age=31536000`，被纯 MIME 判定一票否决 —— 字体（含日语子集）每轮
/// 固定重下 ~0.6MB。CDN 的 MIME 改不动，只能按扩展名兜底；扩展名清单里
/// 没有 html/json/txt，所以动态内容仍然进不来。
pub fn is_cachable_static(url: &str, ct: &str) -> bool {
    is_cachable_static_with(url, ct, &whitelist_prefixes())
}

/// `is_cachable_static` 的纯函数内核：白名单显式传入，便于单测覆盖而不碰
/// 全局配置。
fn is_cachable_static_with(url: &str, ct: &str, prefixes: &[String]) -> bool {
    if is_static_content_type(ct) {
        return true;
    }
    is_opaque_binary_type(ct)
        && is_static_asset_ext(url)
        && prefixes.iter().any(|p| url.starts_with(p))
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

/// 作用域隔离后的缓存键。`scope` 为空串时等价于 `cache_key(url)`（全局共享）。
///
/// `profile` 作用域把 profile id 掺进摘要：同一条 URL 在不同 profile 下落到
/// 不同条目，**跨账号不再复用同一份 bundle** —— 这是「ChatGPT 的 bundle 按
/// AB 实验组编译、hash 编码实验版本」这类聚类证据的根治点。key 长度仍是 64
/// 位十六进制，分片目录结构与旧的全局条目完全一致，`entries()` / `clear()`
/// 因此不需要改。
pub fn scoped_cache_key(url: &str, scope: &str) -> String {
    if scope.is_empty() {
        return cache_key(url);
    }
    let mut h = Sha256::new();
    h.update(url.as_bytes());
    h.update([0u8]);
    h.update(scope.as_bytes());
    hex(&h.finalize())
}

/// 当前作用域下应当使用的 key 片段：`global` 作用域为空串（全局共享），
/// `profile` 作用域为 profile id（profile 内复用、跨 profile 隔离）。
fn scope_key(profile: &str) -> String {
    match cache_scope().as_str() {
        "profile" => profile.to_string(),
        _ => String::new(),
    }
}

fn entry_paths(key: &str) -> (PathBuf, PathBuf) {
    let base = store::data_root()
        .map(|r| r.join("global-cache"))
        .unwrap_or_else(|_| PathBuf::from("global-cache"));
    let dir = base.join(&key[..2]);
    (dir.join(format!("{}.meta.json", &key[2..])), dir.join(format!("{}.bin", &key[2..])))
}

/// One lock per SHA-256 prefix. Lookup, replacement and expiration sweep of
/// the same entry must see one body/meta pair; unrelated URLs use other locks.
static ENTRY_LOCKS: std::sync::LazyLock<Vec<Mutex<()>>> =
    std::sync::LazyLock::new(|| (0..256).map(|_| Mutex::new(())).collect());

fn entry_lock(key: &str) -> MutexGuard<'static, ()> {
    let shard = key
        .get(..2)
        .and_then(|s| usize::from_str_radix(s, 16).ok())
        .unwrap_or(0);
    ENTRY_LOCKS[shard].lock().unwrap_or_else(|p| p.into_inner())
}

fn body_digest(body: &[u8]) -> String {
    hex(&Sha256::digest(body))
}

// ======================= read / write =======================

fn now_secs() -> u64 {
    Utc::now().timestamp().max(0) as u64
}

/// 命中缓存：返回合成响应所需的状态码/白名单头/body。过期条目顺手清理。
/// 不看作用域 —— 这是全局键上的旧条目入口，供存量数据与测试使用。
pub fn lookup(url: &str) -> Option<CachedResponse> {
    lookup_by_key(url, &cache_key(url))
}

/// 按当前作用域查找。`profile` 作用域下只有同一个 profile 写入的条目会命中，
/// 跨账号复用被彻底切断。
pub fn lookup_scoped(url: &str, profile: &str) -> Option<CachedResponse> {
    let sk = scope_key(profile);
    lookup_by_key(url, &scoped_cache_key(url, &sk))
}

fn lookup_by_key(url: &str, key: &str) -> Option<CachedResponse> {
    let _guard = entry_lock(key);
    let (meta_path, body_path) = entry_paths(key);
    let meta_str = fs::read_to_string(&meta_path).ok()?;
    let entry: CachedEntry = serde_json::from_str(&meta_str).ok()?;
    // Earlier versions discarded Vary, so their entries cannot prove they
    // are reusable across accounts. Leave the files in place for inspection;
    // the next origin response will replace them in the new format.
    if entry.body_sha256.is_none() {
        return None;
    }
    let now = now_secs();
    if entry.expires_at <= now {
        let _ = fs::remove_file(&meta_path);
        let _ = fs::remove_file(&body_path);
        return None;
    }
    let body = fs::read(&body_path).ok()?;
    if entry.url != url
        || body.len() as u64 != entry.bytes
        || entry.body_sha256.as_ref().is_some_and(|digest| *digest != body_digest(&body))
    {
        let _ = fs::remove_file(&meta_path);
        let _ = fs::remove_file(&body_path);
        return None;
    }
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
    if status != 200 {
        bump_event_url("reject:status", url, project, profile);
        return Ok(false);
    }
    if body.is_empty() {
        bump_event_url("reject:empty-body", url, project, profile);
        return Ok(false);
    }
    if body.len() as u64 > MAX_BODY_BYTES {
        bump_event_url("reject:too-big", url, project, profile);
        return Ok(false);
    }
    // 提取白名单头 + 探测 Set-Cookie / Content-Type / Cache-Control。
    let mut headers: Vec<[String; 2]> = Vec::new();
    let mut content_type: Option<String> = None;
    let mut max_age: Option<u64> = None;
    let mut explicit_public = false;
    // content-length = 压缩后的长度，用来判断拿到的 body 是否已被引擎解压
    // （见 `body_is_decoded`）。它自己不回放：Chromium 会按 body 重新算长度。
    let mut encoded_len: Option<u64> = None;
    let mut age_secs = 0u64;
    for h in response_headers {
        let Some(name) = h.get("name").and_then(|v| v.as_str()) else { continue };
        let name = name.trim();
        if name.is_empty() {
            continue;
        }
        let value = h.get("value").and_then(|v| v.as_str()).unwrap_or("").trim();
        if name.eq_ignore_ascii_case("content-length") {
            encoded_len = value.parse::<u64>().ok();
            continue;
        }
        if name.eq_ignore_ascii_case("age") {
            age_secs = age_secs.max(value.parse::<u64>().unwrap_or(0));
        }
        if name.eq_ignore_ascii_case("vary") && has_unsafe_vary(value) {
            bump_event_url("reject:vary", url, project, profile);
            return Ok(false);
        }
        if name.eq_ignore_ascii_case("set-cookie") {
            // 技术性 cookie（__cf_bm 等）剥离后照常缓存：会话数据不得跨
            // profile/账号泄漏的边界由「名单外的 cookie 一律拒绝」守住，
            // 且缓存条目回放时本来就不会带任何 Set-Cookie。
            if value.split('\n').any(|one| !SAFE_COOKIE_NAMES.contains(&cookie_name_of(one))) {
                bump_event_url("reject:set-cookie", url, project, profile);
                return Ok(false);
            }
            continue;
        }
        if name.eq_ignore_ascii_case("content-type") && !value.is_empty() {
            content_type = Some(value.to_string());
        }
        if name.eq_ignore_ascii_case("cache-control") {
            explicit_public |= has_cache_directive(value, "public");
            if has_no_store(value) {
                bump_event_url("reject:no-store", url, project, profile);
                return Ok(false);
            }
            if has_cache_directive(value, "private") || has_cache_directive(value, "no-cache") {
                bump_event_url("reject:private-or-no-cache", url, project, profile);
                return Ok(false);
            }
            if let Some(secs) = parse_max_age(value) {
                if secs == 0 {
                    bump_event_url("reject:max-age-0", url, project, profile);
                    return Ok(false);
                }
                max_age = Some(max_age.map_or(secs, |m: u64| m.min(secs)));
            }
        }
        if is_whitelisted_header(name) && !value.is_empty() {
            headers.push([name.to_string(), value.to_string()]);
        }
    }
    let ct = content_type.as_deref().unwrap_or("");
    // 非白名单的二进制静态文件只接受服务端显式 public 声明；否则
    // application/octet-stream 无法证明可跨 profile 共享。
    let observed_public_binary = explicit_public
        && max_age.unwrap_or(0) > 0
        && dir_prefix(url).is_some()
        && is_opaque_binary_type(ct)
        && is_static_asset_ext(url);
    if !is_cachable_static(url, ct) && !observed_public_binary {
        bump_event_url("reject:content-type", url, project, profile);
        return Ok(false);
    }
    if !is_static_content_type(ct) {
        // 走了扩展名兜底（如 cdn.openai.com 的 woff2 带 octet-stream）—— 单独
        // 记一笔，否则「缓存为什么装得下这个」在诊断里看不出来。
        bump_event_url("accept:binary-ext", url, project, profile);
    }
    // body 已解压时丢掉那个假的 content-encoding（详见
    // `strip_stale_content_encoding` 的实测说明）。
    let headers = strip_stale_content_encoding(&headers, body, encoded_len);
    let fetched_at = now_secs();
    let ttl = max_age.unwrap_or(DEFAULT_TTL_SECS).min(DEFAULT_TTL_SECS).saturating_sub(age_secs);
    if ttl == 0 {
        bump_event_url("reject:expired", url, project, profile);
        return Ok(false);
    }
    let entry = CachedEntry {
        url: url.to_string(),
        status,
        fetched_at,
        expires_at: fetched_at + ttl,
        bytes: body.len() as u64,
        body_sha256: Some(body_digest(body)),
        headers,
    };
    // 作用域隔离：`profile` 作用域下同一条 URL 在不同 profile 落到不同条目，
    // 跨账号不再复用同一份 bundle —— ChatGPT 的 bundle 按 AB 实验组编译、
    // hash 编码实验版本，共享它等于把不同账号聚成同一个簇。
    let key = scoped_cache_key(url, &scope_key(profile));
    let _guard = entry_lock(&key);
    let (meta_path, body_path) = entry_paths(&key);
    if let Some(dir) = meta_path.parent() {
        fs::create_dir_all(dir)?;
    }
    // Unique temporary files prevent concurrent writers truncating one
    // another. The key lock keeps readers on the same body/meta generation.
    store::atomic_write(&body_path, body)?;
    store::atomic_write(&meta_path, &serde_json::to_vec(&entry)?)?;
    Ok(true)
}

fn has_no_store(cache_control: &str) -> bool {
    cache_control.split(',').any(|p| p.trim().eq_ignore_ascii_case("no-store"))
}

fn has_cache_directive(cache_control: &str, directive: &str) -> bool {
    cache_control.split(',').any(|part| {
        part.trim().split('=').next().unwrap_or("").trim().eq_ignore_ascii_case(directive)
    })
}

fn has_unsafe_vary(vary: &str) -> bool {
    vary.split(',').any(|part| !part.trim().eq_ignore_ascii_case("accept-encoding"))
}

fn parse_max_age(cache_control: &str) -> Option<u64> {
    let mut age: Option<u64> = None;
    for part in cache_control.split(',') {
        let part = part.trim();
        for prefix in ["max-age=", "s-maxage="] {
            if let Some(rest) = part.to_ascii_lowercase().strip_prefix(prefix) {
                let rest = rest.split(';').next().unwrap_or("").trim();
                if let Ok(secs) = rest.parse::<u64>() {
                    age = Some(age.map_or(secs, |old| old.min(secs)));
                }
            }
        }
    }
    age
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

/// 拒绝事件只留计数回答不了「到底是哪一条没被缓存」——现场每次都要抓包
/// 取证。这里额外保留最近若干条（环形，最新在前）带 URL 的事件。
const RECENT_MAX: usize = 40;

/// 一条带 URL 的诊断事件。`event` 与 `events` 计数器同名，便于两边对照。
#[derive(Clone, Serialize)]
pub struct RecentEvent {
    pub ts: String,
    pub event: String,
    pub url: String,
    pub project: Option<String>,
    pub profile: String,
}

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
    /// 最近若干条**带 URL** 的事件，给上面的计数配上「是谁」。
    recent: std::collections::VecDeque<RecentEvent>,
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

/// 同 `bump_event`，额外把 URL 记进「最近事件」环形缓冲（stats() 里的
/// `recent_rejects`）。调用点都是能拿到 URL 的判定分支。
pub fn bump_event_url(name: &str, url: &str, project: Option<&str>, profile: &str) {
    bump_event(name, project, profile);
    if let Ok(mut c) = counters().lock() {
        let c = c.get_or_insert_with(CacheCounters::default);
        if c.recent.len() >= RECENT_MAX {
            c.recent.pop_back();
        }
        c.recent.push_front(RecentEvent {
            ts: Utc::now().to_rfc3339(),
            event: name.to_string(),
            url: url.to_string(),
            project: project.map(str::to_string),
            profile: profile.to_string(),
        });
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
        "whitelist_prefixes": whitelist_prefixes(),
        "learned_prefixes": learned_prefixes(),
        "auto_learn": auto_learn_enabled(),
        "events": c.events,
        "recent_events": c.recent.iter().collect::<Vec<_>>(),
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
    let _guards: Vec<_> = ENTRY_LOCKS.iter()
        .map(|lock| lock.lock().unwrap_or_else(|p| p.into_inner()))
        .collect();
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
            let key = format!("{}{stem}", dir.file_name().and_then(|n| n.to_str()).unwrap_or(""));
            let _guard = entry_lock(&key);
            let Ok(meta_str) = fs::read_to_string(&path) else { continue };
            let Ok(entry) = serde_json::from_str::<CachedEntry>(&meta_str) else { continue };
            if let Some(n) = &needle {
                if !entry.url.to_ascii_lowercase().contains(n) {
                    // 只是这一条不匹配，不能跳过本目录剩下的文件（原来这里写的是
                    // `continue 'outer`，于是每个分片只看到开头连续匹配的几条，
                    // 带查询的列表静默少给结果）。
                    continue;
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
            let key = format!("{}{stem}", dir.file_name().and_then(|n| n.to_str()).unwrap_or(""));
            let _guard = entry_lock(&key);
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

// 本模块的单测放在 tests/coherence.rs（`[lib] test = false`：lib 单测在 Windows
// 上拿不到 Common-Controls v6 清单，启动即 STATUS_ENTRYPOINT_NOT_FOUND，本仓库
// 里永远不跑）。原来留在这里的 6 个用例已搬到 tests/coherence.rs 并补齐了
// 扩展名兜底、白名单读写、诊断环形缓冲的覆盖。
