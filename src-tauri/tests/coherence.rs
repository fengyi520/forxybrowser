//! Coherence-check tests. These run as an integration target because the lib
//! unit-test harness is disabled on Windows (see Cargo.toml `[lib] test =
//! false`): only tests/ targets get the Common-Controls v6 manifest embedded
//! via build.rs `rustc-link-arg-tests`.

use forxybrowser_lib::coherence::{
    check_anti_detection, check_static, normalize_plat, platform_matches, platform_value_matches,
    score, CoherenceIssue,
};
use forxybrowser_lib::{
    agent_media as am, fetch_intercept as fi, http_cache_stats as hcs, packet_ai as pai,
    packet_store as ps, public_cache as pc, set_config_root_for_test, set_data_root,
};
use serde_json::{json, Map, Value};

const UA_WIN: &str = "Mozilla/5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/152.0.0.0 Safari/537.36";

fn issue(sev: &str) -> CoherenceIssue {
    CoherenceIssue {
        field: "f".into(),
        severity: sev.into(),
        message: "m".into(),
        expected: None,
        actual: None,
    }
}

fn obj(v: Value) -> Map<String, Value> {
    v.as_object().unwrap().clone()
}

#[test]
fn score_weights_and_clamps() {
    assert_eq!(score(&[]), 100);
    assert_eq!(score(&[issue("error")]), 80);
    assert_eq!(score(&[issue("warning")]), 94);
    assert_eq!(score(&[issue("info")]), 99);
    assert_eq!(score(&[issue("error"), issue("warning"), issue("info")]), 73);
    let six_errors = vec![issue("error"); 6];
    assert_eq!(score(&six_errors), 0);
}

#[test]
fn normalize_plat_maps_families() {
    assert_eq!(normalize_plat("Win32"), "windows");
    assert_eq!(normalize_plat("Windows NT 10.0"), "windows");
    assert_eq!(normalize_plat("MacIntel"), "macos");
    assert_eq!(normalize_plat("Linux x86_64"), "linux");
    assert_eq!(normalize_plat("Android"), "android");
    assert_eq!(normalize_plat("iPhone"), "ios");
}

#[test]
fn platform_matches_ua_segment() {
    assert!(platform_matches("Win32", "Windows NT 10.0"));
    assert!(platform_matches("MacIntel", "Macintosh"));
    assert!(!platform_matches("MacIntel", "Windows NT 10.0"));
    assert!(!platform_matches("Win32", "Macintosh"));
}

#[test]
fn platform_value_matches_segment() {
    assert!(platform_value_matches("Win64", "Windows NT 10.0"));
    assert!(platform_value_matches("MacIntel", "Macintosh"));
    // Real Android devices report e.g. "Linux armv81" — must be accepted.
    assert!(platform_value_matches("Linux armv81", "Android"));
    assert!(!platform_value_matches("Win64", "Macintosh"));
}

#[test]
fn static_check_clean_windows_config_has_no_errors() {
    let c = obj(json!({
        "navigator": {
            "user_agent": UA_WIN,
            "platform": "Win32",
            "platform_value": "Win64",
        },
        "client_hints": {"brand_version": "152", "mobile": false},
    }));
    let issues = check_static(&c);
    assert!(
        issues.iter().all(|i| i.severity != "error"),
        "unexpected errors: {issues:?}"
    );
}

#[test]
fn static_check_flags_ua_platform_contradiction() {
    // Windows UA but MacIntel platform — the classic generator bug.
    let c = obj(json!({
        "navigator": {"user_agent": UA_WIN, "platform": "MacIntel"},
    }));
    let issues = check_static(&c);
    assert!(issues
        .iter()
        .any(|i| i.field == "navigator.platform" && i.severity == "error"));
}

#[test]
fn static_check_flags_ch_brand_mismatch() {
    let c = obj(json!({
        "navigator": {"user_agent": UA_WIN, "platform": "Win32"},
        "client_hints": {"brand_version": "151"},
    }));
    let issues = check_static(&c);
    assert!(issues
        .iter()
        .any(|i| i.field == "client_hints.brand_version" && i.severity == "error"));
}

#[test]
fn static_check_mobile_requires_touch_points() {
    let c = obj(json!({
        "navigator": {"max_touch_points": "0"},
        "client_hints": {"mobile": true},
    }));
    let issues = check_static(&c);
    assert!(issues
        .iter()
        .any(|i| i.field == "max_touch_points" && i.severity == "warning"));
}

// ======================= http_cache_stats =======================

use std::fs;
use std::path::PathBuf;
use std::sync::Mutex;

/// 一组测试独占 data_root（store 全局位置被临时重指，必须串行）。
static ROOT_LOCK: Mutex<()> = Mutex::new(());

fn temp_root(tag: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!(
        "forxy-http-stats-{tag}-{}",
        uuid::Uuid::new_v4().simple()
    ));
    fs::create_dir_all(&dir).unwrap();
    dir
}

/// bump -> 会话视图可见 -> flush 并入累计文件 -> reset 清零的完整往返。
#[test]
fn http_cache_stats_bump_flush_reset_roundtrip() {
    let _g = ROOT_LOCK.lock().unwrap_or_else(|p| p.into_inner());
    let root = temp_root("roundtrip");
    set_data_root(Some(root.clone()));
    fs::create_dir_all(root.join("projects").join("p1")).unwrap();

    hcs::bump(Some("p1"), "profA", true, false, 1024); // 磁盘命中
    hcs::bump(Some("p1"), "profA", false, true, 512); // 内存命中
    hcs::bump(Some("p1"), "profA", false, false, 0); // 未命中

    // 会话视图（本进程）立即可见
    let session = hcs::session_by_project().get("p1").cloned().unwrap();
    assert_eq!((session.hits, session.mem_hits, session.misses), (1, 1, 1));
    assert_eq!(session.total_hits(), 2);
    assert_eq!(session.saved_bytes, 1024 + 512);

    // flush：并入累计文件，重复 flush 不重复计数；会话视图随之取走
    hcs::flush_profile("profA");
    hcs::flush_profile("profA");
    assert!(!hcs::session_by_project().contains_key("p1"));
    let v = hcs::project_stats("p1");
    assert_eq!(v.pointer("/total/hits").and_then(|x| x.as_u64()), Some(1));
    assert_eq!(v.pointer("/total/mem_hits").and_then(|x| x.as_u64()), Some(1));
    assert_eq!(v.pointer("/total/misses").and_then(|x| x.as_u64()), Some(1));
    // 合并视图 = 累计 + 会话（flush 后会话为空，只剩累计）
    assert_eq!(v.pointer("/hits").and_then(|x| x.as_u64()), Some(1));
    assert_eq!(v.pointer("/mem_hits").and_then(|x| x.as_u64()), Some(1));
    assert_eq!(v.pointer("/misses").and_then(|x| x.as_u64()), Some(1));

    // 无主 profile：进内存视图，flush 后不落任何项目文件
    hcs::bump(None, "profB", true, false, 10);
    assert!(hcs::session_by_project().contains_key("unassigned"));
    hcs::flush_profile("profB");
    assert!(!hcs::session_by_project().contains_key("unassigned"));
    assert!(root.join("projects").join("p1").join("http-cache-stats.json").exists());
    assert!(!root.join("projects").join("unassigned").exists());

    // reset：累计文件删除 + 内存视图清空
    hcs::reset_project("p1");
    assert!(!root.join("projects").join("p1").join("http-cache-stats.json").exists());
    assert!(!hcs::session_by_project().contains_key("p1"));

    set_data_root(None);
    let _ = fs::remove_dir_all(&root);
}

/// 全局公共缓存命中（bump_public）计入项目口径：总额、命中率分母、落盘与合并视图。
#[test]
fn http_cache_stats_public_hits_are_attributed_to_project() {
    let _g = ROOT_LOCK.lock().unwrap_or_else(|p| p.into_inner());
    let root = temp_root("public");
    set_data_root(Some(root.clone()));
    fs::create_dir_all(root.join("projects").join("p2")).unwrap();

    hcs::bump_public(Some("p2"), "profP", 2_000);
    hcs::bump(Some("p2"), "profP", false, false, 0); // 一条真实下载

    let s = hcs::session_by_project().get("p2").cloned().unwrap();
    assert_eq!(s.public_hits, 1);
    assert_eq!(s.misses, 1);
    // 命中总数把公共缓存算进去 → 命中率 1/2
    assert_eq!(s.total_hits(), 1);
    let v = hcs::project_stats("p2");
    assert_eq!(v.pointer("/hits").and_then(|x| x.as_u64()), Some(0));
    assert_eq!(v.pointer("/public_hits").and_then(|x| x.as_u64()), Some(1));
    assert_eq!(v.pointer("/hit_rate").and_then(|x| x.as_f64()), Some(0.5));

    // 落盘后累计视图同样保留 public_hits，且不重复计数
    hcs::flush_profile("profP");
    let v = hcs::project_stats("p2");
    assert_eq!(v.pointer("/total/public_hits").and_then(|x| x.as_u64()), Some(1));
    assert_eq!(v.pointer("/public_hits").and_then(|x| x.as_u64()), Some(1));

    set_data_root(None);
    let _ = fs::remove_dir_all(&root);
}

/// 实际网络流量（bump_net）归因到项目，并在 flush 后留下 last_run 快照：
/// 窗口关掉后 `current` 回退到该快照，仍能看到「本次运行消耗了多少流量」。
#[test]
fn http_cache_stats_net_bytes_and_last_run_snapshot() {
    let _g = ROOT_LOCK.lock().unwrap_or_else(|p| p.into_inner());
    let root = temp_root("net");
    set_data_root(Some(root.clone()));
    fs::create_dir_all(root.join("projects").join("p3")).unwrap();

    hcs::bump_net(Some("p3"), "profN", 5_000);
    hcs::bump_net(Some("p3"), "profN", 0); // 0 不入账（缓存命中/公共缓存 fulfill）
    hcs::bump_public(Some("p3"), "profN", 20_000);

    let s = hcs::session_by_project().get("p3").cloned().unwrap();
    assert_eq!(s.net_bytes, 5_000);

    // 会话在跑：current == session；would_be = net + saved = 25_000 B ≈ 0.02 MB
    let v = hcs::project_stats("p3");
    assert_eq!(v.pointer("/current/net_bytes").and_then(|x| x.as_u64()), Some(5_000));
    assert_eq!(v.pointer("/net_bytes").and_then(|x| x.as_u64()), Some(5_000));
    assert_eq!(v.pointer("/would_be_mb").and_then(|x| x.as_f64()), Some(0.02));

    // flush 后会话清空，但 last_run 快照保留这一次运行
    hcs::flush_profile("profN");
    assert!(!hcs::session_by_project().contains_key("p3"));
    let v = hcs::project_stats("p3");
    assert!(!v.pointer("/last_run").unwrap().is_null());
    assert_eq!(v.pointer("/last_run/net_bytes").and_then(|x| x.as_u64()), Some(5_000));
    assert_eq!(v.pointer("/current/net_bytes").and_then(|x| x.as_u64()), Some(5_000));
    assert_eq!(v.pointer("/total/net_bytes").and_then(|x| x.as_u64()), Some(5_000));
    assert!(v.pointer("/current/ended_at").and_then(|x| x.as_str()).is_some());

    // reset：累计文件 + last_run 快照一并删除
    hcs::reset_project("p3");
    assert!(!root.join("projects").join("p3").join("http-cache-lastrun.json").exists());
    let v = hcs::project_stats("p3");
    assert_eq!(v.pointer("/current/net_bytes").and_then(|x| x.as_u64()), Some(0));

    set_data_root(None);
    let _ = fs::remove_dir_all(&root);
}

/// 净流量按 resourceType 的分解账：随 session/last_run/累计文件一起出去，
/// 不再只是 stderr 里打一句就丢。
#[test]
fn http_cache_stats_net_by_type_breakdown() {
    let _g = ROOT_LOCK.lock().unwrap_or_else(|p| p.into_inner());
    let root = temp_root("netbytype");
    set_data_root(Some(root.clone()));
    fs::create_dir_all(root.join("projects").join("p4")).unwrap();

    hcs::bump_net_typed(Some("p4"), "profT", 3_000, "Script");
    hcs::bump_net_typed(Some("p4"), "profT", 1_000, "Stylesheet");
    hcs::bump_net_typed(Some("p4"), "profT", 2_000, ""); // 无类型 -> other
    hcs::bump_net_typed(Some("p4"), "profT", 0, "Image"); // 0 不入账

    let s = hcs::session_by_project().get("p4").cloned().unwrap();
    assert_eq!(s.net_bytes, 6_000);
    assert_eq!(s.net_by_type.get("Script"), Some(&3_000));
    assert_eq!(s.net_by_type.get("other"), Some(&2_000));
    assert_eq!(s.net_by_type.get("Image"), None);

    // flush 后累计文件与 last_run 都带分解账（MB 视图给前端）
    hcs::flush_profile("profT");
    let v = hcs::project_stats("p4");
    assert_eq!(v.pointer("/total/net_by_type/Script").and_then(|x| x.as_u64()), Some(3_000));
    assert_eq!(v.pointer("/total/net_by_type_mb/Script").and_then(|x| x.as_f64()), Some(0.0));
    assert_eq!(v.pointer("/last_run/net_by_type/Stylesheet").and_then(|x| x.as_u64()), Some(1_000));
    // 合并视图（累计 + 会话）也带分解账
    assert_eq!(v.pointer("/net_by_type/other").and_then(|x| x.as_u64()), Some(2_000));

    // 旧版累计文件（没有 net_by_type 字段）仍能读回：serde default 生效
    fs::write(
        root.join("projects").join("p4").join("http-cache-stats.json"),
        r#"{"hits":5,"mem_hits":0,"misses":2,"saved_bytes":100,"public_hits":1,"net_bytes":2048}"#,
    )
    .unwrap();
    let v = hcs::project_stats("p4");
    assert_eq!(v.pointer("/total/hits").and_then(|x| x.as_u64()), Some(5));
    assert!(v.pointer("/total/net_by_type").is_some());

    set_data_root(None);
    let _ = fs::remove_dir_all(&root);
}

/// 全局公共缓存的落盘判定：白名单前缀 + 静态 resourceType 之外，
/// 「不透明二进制 MIME（octet-stream / 旧式字体类型）+ 静态扩展名」也要放行
/// —— cdn.openai.com 的 OpenAISans 字体就是 application/octet-stream
/// （实测 2026-09-22），纯 MIME 判定会把 ~0.6MB 字体挡在缓存外，每轮重下。
#[test]
fn public_cache_accepts_octet_stream_static_assets_by_extension() {
    let _g = ROOT_LOCK.lock().unwrap_or_else(|p| p.into_inner());
    let root = temp_root("pubcache");
    let _ = pc::reset_whitelist();
    set_config_root_for_test(Some(root.clone()));
    set_data_root(Some(root.clone()));
    let pc = pc::reset_whitelist().expect("defaults");
    assert!(pc.get("count").and_then(|v| v.as_u64()).unwrap_or(0) >= 4);
    let wl = pc::whitelist_prefixes();
    assert!(wl.iter().any(|p| p == "https://cdn.openai.com/"));

    // 真实响应头：字体本体是 octet-stream + max-age=31536000
    let font = "https://cdn.openai.com/common/fonts/openai-sans/v3/OpenAISans-Medium.woff2";
    assert!(pc::eligible(font, "GET", "Font"));
    assert!(pc::is_cachable_static(font, "application/octet-stream"));
    assert!(pc::is_cachable_static(font, "binary/octet-stream"));
    let body = vec![0x77u8, 0x4f, 0x46, 0x32];
    let stored = pc::store(
        font,
        200,
        &[
            json!({ "name": "Content-Type", "value": "application/octet-stream" }),
            json!({ "name": "Cache-Control", "value": "public, max-age=31536000" }),
        ],
        &body,
        Some("p1"),
        "profF",
    )
    .expect("store");
    assert!(stored, "字体应当落盘");
    let hit = pc::lookup(font).expect("lookup hit");
    assert_eq!(hit.body, body);
    // TTL 上限 30 天（对齐 CDN 的 max-age，旧的 7 天上限会让周级间隔的
    // 批量注册把全部静态资源重下）
    let ttl = hit.entry.expires_at - hit.entry.fetched_at;
    assert_eq!(ttl, pc::DEFAULT_TTL_SECS);
    assert_eq!(ttl, 30 * 24 * 60 * 60);
    // 回放头里绝不带 Set-Cookie，且保留 content-type
    assert!(hit.entry.headers.iter().all(|[n, _]| !n.eq_ignore_ascii_case("set-cookie")));

    // 扩编兜底不能变成通用放行：非静态扩展名 / 白名单之外一律拒绝
    let json_url = "https://cdn.openai.com/common/fonts/openai-sans/v2/openai-sans-regular.full.typeface.json";
    assert!(pc::eligible(json_url, "GET", "Other"));
    assert!(!pc::is_cachable_static(json_url, "application/octet-stream"));
    assert!(!pc::store(json_url, 200, &[
        json!({ "name": "Content-Type", "value": "application/octet-stream" }),
    ], b"{}", Some("p1"), "profF").expect("store"));
    assert!(pc::lookup(json_url).is_none());
    // application/json 永远不缓存（动态数据）
    assert!(!pc::is_cachable_static("https://cdn.openai.com/api/data.js", "application/json"));
    // 白名单之外：连静态类型都不放行
    assert!(!pc::eligible("https://evil.example.com/x.js", "GET", "Script"));
    assert!(!pc::is_cachable_static("https://evil.example.com/x.woff2", "application/octet-stream"));
    // 非 GET / 动态 resourceType 依旧拒绝
    assert!(!pc::eligible(font, "POST", "Font"));
    assert!(!pc::eligible(font, "GET", "XHR"));
    // 白名单下的 SV G 被引擎标成 Other 也要认（旧账：sprites-*.svg 曾整批漏掉）
    assert!(pc::eligible("https://chatgpt.com/cdn/assets/sprites-core-ba6869f7.svg", "GET", "Other"));
    // 带会话 cookie 的响应一票否决，技术性 cookie 剥离后放行
    let sc = |v: &str| json!({ "name": "set-cookie", "value": v });
    assert!(pc::has_disallowed_set_cookie(&[sc("sessionid=x; Path=/")]));
    assert!(!pc::has_disallowed_set_cookie(&[sc("__cf_bm=x; Path=/")]));

    // max-age=0 不落盘（parse_max_age 的路径）
    assert!(!pc::store(font, 200, &[
        json!({ "name": "Content-Type", "value": "application/octet-stream" }),
        json!({ "name": "Cache-Control", "value": "no-cache, max-age=0" }),
    ], &body, Some("p1"), "profF").expect("store"));

    let _ = pc::reset_whitelist();
    set_config_root_for_test(None);
    set_data_root(None);
    let _ = fs::remove_dir_all(&root);
}

/// 白名单读写：校验（https + 有效域名）、去重去空、持久化到
/// cache-whitelist.json、恢复默认。
#[test]
fn public_cache_whitelist_roundtrip_and_validation() {
    let _g = ROOT_LOCK.lock().unwrap_or_else(|p| p.into_inner());
    let root = temp_root("whitelist");
    set_config_root_for_test(Some(root.clone()));
    set_data_root(Some(root.clone()));

    let out = pc::set_whitelist(vec![
        "  https://cdn.example.com/  ".into(),
        "https://cdn.example.com/".into(), // 去重
        "   ".into(),                      // 去空
    ])
    .expect("set");
    assert_eq!(out.get("count").and_then(|v| v.as_u64()), Some(1));
    assert_eq!(pc::whitelist_prefixes(), vec!["https://cdn.example.com/".to_string()]);
    let saved = fs::read_to_string(root.join("cache-whitelist.json")).expect("persisted");
    assert!(saved.contains("https://cdn.example.com/"));

    // 非法前缀：非 https / 没有点号的域名
    assert!(pc::set_whitelist(vec!["http://cdn.example.com/".into()]).is_err());
    assert!(pc::set_whitelist(vec!["https://localhost/".into()]).is_err());
    // 校验失败不应改动已生效的白名单
    assert_eq!(pc::whitelist_prefixes(), vec!["https://cdn.example.com/".to_string()]);

    // 恢复默认：文件被默认值覆盖，且默认前缀里包含注册流程用到的三家 CDN
    let out = pc::reset_whitelist().expect("reset");
    assert!(out.get("count").and_then(|v| v.as_u64()).unwrap_or(0) >= 4);
    for p in [
        "https://chatgpt.com/cdn/",
        "https://chatgpt.com/unauth-mweb/assets/",
        "https://cdn.oaistatic.com/",
        "https://auth-cdn.oaistatic.com/",
        "https://cdn.openai.com/",
    ] {
        assert!(pc::whitelist_prefixes().iter().any(|x| x == p), "missing default {p}");
    }

    set_config_root_for_test(None);
    set_data_root(None);
    let _ = fs::remove_dir_all(&root);
}

/// 诊断事件带 URL：拒绝原因只留计数回答不了「是哪一条」，stats() 里给出
/// 最近若干条（环形，最新在前，上限固定）。
#[test]
fn public_cache_recent_events_carry_urls() {
    let _g = ROOT_LOCK.lock().unwrap_or_else(|p| p.into_inner());
    let root = temp_root("recent");
    set_data_root(Some(root.clone()));
    pc::reset_counters();
    pc::bump_event_url(
        "reject:content-type",
        "https://cdn.openai.com/x.typeface.json",
        Some("p1"),
        "profR",
    );
    let s = pc::stats();
    assert_eq!(s.pointer("/events/reject:content-type").and_then(|v| v.as_u64()), Some(1));
    let recent = s.get("recent_events").and_then(|v| v.as_array()).expect("recent_events");
    let first = recent.first().expect("one event");
    assert_eq!(first.get("url").and_then(|v| v.as_str()), Some("https://cdn.openai.com/x.typeface.json"));
    assert_eq!(first.get("event").and_then(|v| v.as_str()), Some("reject:content-type"));
    assert_eq!(first.get("project").and_then(|v| v.as_str()), Some("p1"));
    assert!(first.get("ts").and_then(|v| v.as_str()).is_some());
    // 环形上限：塞 60 条只剩 40，最新在前
    for i in 0..60 {
        pc::bump_event_url("reject:too-big", &format!("https://chatgpt.com/cdn/{i}.js"), None, "profR");
    }
    let s = pc::stats();
    let recent = s.get("recent_events").and_then(|v| v.as_array()).expect("recent_events");
    assert_eq!(recent.len(), 40);
    assert!(recent[0].get("url").and_then(|v| v.as_str()).unwrap().ends_with("59.js"));
    assert_eq!(s.pointer("/events/reject:too-big").and_then(|v| v.as_u64()), Some(60));
    pc::reset_counters();

    set_data_root(None);
    let _ = fs::remove_dir_all(&root);
}

/// 缓存回放的头必须与真实 body 一致：本引擎的 `Fetch.getResponseBody` 返回的是
/// **已解压** 的 body（实测 2026-09-22：2371 条声明 br 的条目，0 条 body 真的是
/// brotli 流），而响应头仍带 `content-encoding: br`。原样回放等于让浏览器去解压
/// 一份明文 —— 靠引擎"fulfill 的 body 原样使用"才没出事。
#[test]
fn public_cache_drops_stale_content_encoding() {
    let _g = ROOT_LOCK.lock().unwrap_or_else(|p| p.into_inner());
    let root = temp_root("encoding");
    set_config_root_for_test(Some(root.clone()));
    set_data_root(Some(root.clone()));
    pc::reset_whitelist().expect("defaults");

    let plain: Vec<u8> = b"<svg xmlns=\"http://www.w3.org/2000/svg\"></svg>".to_vec();
    let hdr = |n: &str, v: &str| [n.to_string(), v.to_string()];

    // 落盘路径：content-length（压缩后的长度）与 body 长度不一致 → 已解压 → 丢掉头
    let stored = pc::strip_stale_content_encoding(
        &[
            hdr("Content-Type", "image/svg+xml"),
            hdr("Content-Encoding", "br"),
            hdr("Cache-Control", "public, max-age=31536000"),
        ],
        &plain,
        Some(120), // 声明 120 字节压缩流，实际拿到 43 字节明文
    );
    assert!(stored.iter().all(|[n, _]| !n.eq_ignore_ascii_case("content-encoding")));
    assert!(stored.iter().any(|[n, _]| n.eq_ignore_ascii_case("content-type")));
    assert!(stored.iter().any(|[n, _]| n.eq_ignore_ascii_case("cache-control")));

    // 回放路径（老条目没存 content-length）：明文 body 一律不带头
    let replayed = pc::strip_stale_content_encoding(
        &[hdr("Content-Encoding", "br"), hdr("Content-Type", "text/css")],
        &plain,
        None,
    );
    assert!(replayed.iter().all(|[n, _]| !n.eq_ignore_ascii_case("content-encoding")));

    // 反向：body 确实还是压缩流时必须保留该头，否则浏览器拿到的是压缩垃圾
    let gz = [0x1f, 0x8b, 0x08, 0x00, 0x01, 0x02, 0x03];
    let kept = pc::strip_stale_content_encoding(
        &[hdr("Content-Encoding", "gzip"), hdr("Content-Type", "text/css")],
        &gz,
        None,
    );
    assert!(kept.iter().any(|[n, _]| n.eq_ignore_ascii_case("content-encoding")));
    // content-length 与 body 一致 = 还压着 → 同样保留
    let kept2 = pc::strip_stale_content_encoding(
        &[hdr("Content-Encoding", "gzip")],
        &gz,
        Some(gz.len() as u64),
    );
    assert!(kept2.iter().any(|[n, _]| n.eq_ignore_ascii_case("content-encoding")));
    // 没有 content-encoding 的条目不受影响
    let untouched = pc::strip_stale_content_encoding(&[hdr("Content-Type", "image/webp")], &plain, Some(1));
    assert_eq!(untouched.len(), 1);

    // 端到端：store() 写出来的条目里不能再有那个假声明，且 body 仍能原样取回
    let url = "https://chatgpt.com/cdn/assets/probe-strip.br.js";
    assert!(pc::store(
        url,
        200,
        &[
            json!({ "name": "Content-Type", "value": "application/javascript" }),
            json!({ "name": "Content-Encoding", "value": "br" }),
            json!({ "name": "Content-Length", "value": "500" }),
            json!({ "name": "Cache-Control", "value": "public, max-age=2592000" }),
        ],
        &plain,
        Some("p1"),
        "profE",
    )
    .expect("store"));
    let hit = pc::lookup(url).expect("hit");
    assert_eq!(hit.body, plain);
    assert!(
        hit.entry.headers.iter().all(|[n, _]| !n.eq_ignore_ascii_case("content-encoding")),
        "假的 content-encoding 不该落盘：{:?}",
        hit.entry.headers
    );
    assert!(hit.entry.headers.iter().any(|[n, _]| n.eq_ignore_ascii_case("content-type")));

    pc::reset_counters();
    set_config_root_for_test(None);
    set_data_root(None);
    let _ = fs::remove_dir_all(&root);
}

/// entries() 的 URL 过滤不能因为"某一条不匹配"就跳过同目录剩下的文件
/// （原来是 `continue 'outer`，每个分片只看到开头连续匹配的几条，带查询的
/// 列表静默少给结果）。分片按 key 前 2 位分目录，所以这里挑一对同分片、
/// 且不匹配那条文件名（= key 后 62 位）排在匹配那条前面的 URL。
#[test]
fn public_cache_entry_search_scans_the_whole_shard() {
    let _g = ROOT_LOCK.lock().unwrap_or_else(|p| p.into_inner());
    let root = temp_root("search");
    set_config_root_for_test(Some(root.clone()));
    set_data_root(Some(root.clone()));
    pc::reset_whitelist().expect("defaults");

    // 匹配的那条：URL 里带 needle；注意是「URL 含 needle」而不是文件名。
    let hit_url = "https://chatgpt.com/cdn/assets/needle-probe-0000.js";
    let hit_key = pc::cache_key(hit_url);
    let shard = &hit_key[..2];
    let hit_suffix = hit_key[2..].to_string();
    // 同一个分片里放一条不匹配的条目，并让它按文件名排在前面。hash 不好精确
    // 构造，就顺序试到撞上为止（同前缀 1/16 命中，取最小的那个后缀）。
    let mut blocker: Option<(String, String)> = None; // (url, suffix)
    for i in 0..4000 {
        let u = format!("https://chatgpt.com/cdn/assets/filler-{i}.js");
        let k = pc::cache_key(&u);
        if &k[..2] != shard {
            continue;
        }
        let suffix = k[2..].to_string();
        if suffix >= hit_suffix {
            continue;
        }
        if blocker.as_ref().map(|(_, s)| suffix < *s).unwrap_or(true) {
            blocker = Some((u, suffix));
        }
    }
    let (blocker_url, blocker_suffix) = blocker.expect("同分片且文件名排在前面的 URL");

    let body = b"/* probe */".to_vec();
    let hdrs = [
        json!({ "name": "Content-Type", "value": "application/javascript" }),
        json!({ "name": "Cache-Control", "value": "public, max-age=3600" }),
    ];
    assert!(pc::store(hit_url, 200, &hdrs, &body, Some("p1"), "profS").expect("store hit"));
    assert!(pc::store(&blocker_url, 200, &hdrs, &body, Some("p1"), "profS").expect("store blocker"));
    assert!(blocker_suffix < pc::cache_key(hit_url)[2..].to_string());

    let found = pc::entries(Some("needle-probe-0000")).expect("entries");
    assert_eq!(
        found.len(),
        1,
        "带查询的列表把同目录后面那条匹配漏掉了（命中 {found:?}）"
    );
    let url = found[0].get("url").and_then(|v| v.as_str()).unwrap_or("");
    assert!(url.contains("needle-probe-0000"), "拿到的是 {url}");
    // 全量列表两条都在
    assert_eq!(pc::entries(None).expect("all").len(), 2);

    pc::reset_counters();
    set_config_root_for_test(None);
    set_data_root(None);
    let _ = fs::remove_dir_all(&root);
}

/// 自动学习：非白名单的公开静态目录要被自动收进白名单（手填那部分不动），
/// 且必须过与落盘同一套闸门、并被 ≥2 个不同 profile 确认过。
#[test]
fn public_cache_auto_learns_public_static_dirs() {
    let _g = ROOT_LOCK.lock().unwrap_or_else(|p| p.into_inner());
    let root = temp_root("autolearn");
    set_config_root_for_test(Some(root.clone()));
    set_data_root(Some(root.clone()));
    pc::reset_counters();
    pc::reset_whitelist().expect("defaults");
    pc::clear_learned().expect("clear");
    pc::set_auto_learn(true).expect("auto on");

    let url = "https://auth-cdn.example.com/assets/v2/chunk-abc123.js";
    let ok_headers = json!({
        "content-type": "application/javascript",
        "cache-control": "public, max-age=2592000",
    });

    // 一个 profile 见过：先记着，不落定（防单账号独有资源被跨环境复用）
    assert!(pc::learn_from_observation(url, 200, &ok_headers, "profA").is_none());
    assert!(pc::learned_prefixes().is_empty());

    // 第二个 profile 确认：落定并立即生效
    let learned = pc::learn_from_observation(url, 200, &ok_headers, "profB").expect("learned");
    assert_eq!(learned, "https://auth-cdn.example.com/assets/v2/");
    assert!(pc::learned_prefixes().contains(&learned));
    assert!(pc::whitelist_prefixes().iter().any(|p| p == &learned), "学习结果要参与缓存判定");
    assert!(pc::eligible("https://auth-cdn.example.com/assets/v2/other.js", "GET", "Script"));

    // 落盘：手填列表没被覆盖，learned / auto_learn 都在
    let saved = fs::read_to_string(root.join("cache-whitelist.json")).expect("file");
    assert!(saved.contains("auth-cdn.example.com/assets/v2/"), "{saved}");
    assert!(saved.contains("\"auto_learn\": true"), "{saved}");
    assert!(saved.contains("https://cdn.oaistatic.com/"), "手填/默认那部分不能被覆盖：{saved}");

    // 已覆盖的目录不重复学：默认白名单里的目录（含本轮的 unauth-mweb）直接跳过
    assert!(pc::learn_from_observation(
        "https://auth-cdn.example.com/assets/v2/other.js",
        200,
        &ok_headers,
        "profC"
    )
    .is_none());
    for p in ["pD1", "pD2"] {
        assert!(
            pc::learn_from_observation(
                "https://chatgpt.com/unauth-mweb/assets/other.js",
                200,
                &ok_headers,
                p
            )
            .is_none(),
            "已被默认白名单覆盖的目录不该再学：{p}"
        );
    }

    // 闸门：query（可能带账号签名）/ 非静态 MIME / 非 200 / 会话 Cookie / no-store
    assert!(pc::learn_from_observation("https://a.example.com/x/chunk.js?token=1", 200, &ok_headers, "p1").is_none());
    assert!(pc::learn_from_observation(
        "https://a.example.com/x/api.json",
        200,
        &json!({ "content-type": "application/json" }),
        "p1"
    )
    .is_none());
    assert!(pc::learn_from_observation("https://a.example.com/x/chunk.js", 404, &ok_headers, "p1").is_none());
    assert!(pc::learn_from_observation(
        "https://a.example.com/x/chunk.js",
        200,
        &json!({ "content-type": "application/javascript", "set-cookie": "sessionid=abc; Path=/" }),
        "p1"
    )
    .is_none());
    assert!(pc::learn_from_observation(
        "https://a.example.com/x/chunk.js",
        200,
        &json!({ "content-type": "application/javascript", "cache-control": "no-store" }),
        "p1"
    )
    .is_none());
    assert!(pc::learn_from_observation("https://host.example.com/only.js", 200, &ok_headers, "p1").is_none());
    for p in ["p1", "p2"] {
        assert!(
            pc::learn_from_observation("https://host.example.com/only.js", 200, &ok_headers, p).is_none(),
            "根目录粒度太粗，不学：{p}"
        );
    }

    // 关掉开关后不再学（已学到的仍然生效）
    pc::set_auto_learn(false).expect("auto off");
    assert!(!pc::auto_learn_enabled());
    for p in ["pE", "pF"] {
        assert!(pc::learn_from_observation("https://b.example.com/y/chunk.js", 200, &ok_headers, p).is_none());
    }
    assert!(pc::whitelist_prefixes().iter().any(|p| p == &learned), "关掉开关不影响已学到的");

    // 忘掉单条 / 清空
    pc::forget_learned(&learned).expect("forget");
    assert!(pc::learned_prefixes().is_empty());
    assert!(!pc::whitelist_prefixes().iter().any(|p| p == &learned));
    pc::set_auto_learn(true).ok();

    pc::reset_counters();
    set_config_root_for_test(None);
    set_data_root(None);
    let _ = fs::remove_dir_all(&root);
}

/// 未预置白名单的公开静态响应也应能被被动捕获；只有在目录经两个
/// profile 验证后，才进入请求阶段回放。私有/带签名的资源始终不共享。
#[test]
fn public_cache_observes_unlisted_public_static_assets() {
    let _g = ROOT_LOCK.lock().unwrap_or_else(|p| p.into_inner());
    let root = temp_root("observe-public-static");
    set_config_root_for_test(Some(root.clone()));
    set_data_root(Some(root.clone()));
    pc::reset_whitelist().expect("defaults");
    pc::clear_learned().expect("clear");
    pc::set_auto_learn(true).expect("auto on");

    let url = "https://assets.example.com/build/app-abc123.js";
    let headers = json!({
        "content-type": "application/javascript",
        "cache-control": "public, max-age=3600",
    });
    assert!(!pc::eligible(url, "GET", "Script"));
    assert!(pc::observed_capture_eligible(url, 200, &headers, "GET", "Script"));
    assert!(pc::observed_capture_eligible(
        "https://assets.example.com/build/font.woff2",
        200,
        &json!({"content-type":"application/octet-stream","cache-control":"public, max-age=3600"}),
        "GET",
        "Font",
    ));
    assert!(pc::observed_capture_eligible(
        "https://assets.example.com/build/icons.svg",
        200,
        &json!({"content-type":"image/svg+xml","cache-control":"public, max-age=3600"}),
        "GET",
        "Other",
    ));
    assert!(!pc::is_observable_static(
        "https://assets.example.com/api/account",
        "Other",
        "application/json",
    ));
    let list = vec![
        json!({ "name": "content-type", "value": "application/javascript" }),
        json!({ "name": "cache-control", "value": "public, max-age=3600" }),
    ];
    assert!(pc::store(url, 200, &list, b"console.log(1)", None, "profA").unwrap());
    assert!(pc::lookup(url).is_some(), "first response body should be saved");
    assert!(pc::store(
        "https://assets.example.com/build/font.woff2",
        200,
        &[
            json!({"name":"content-type","value":"application/octet-stream"}),
            json!({"name":"cache-control","value":"public, max-age=3600"}),
        ],
        b"font-body",
        None,
        "profA",
    ).unwrap());
    assert!(pc::learn_from_observation(url, 200, &headers, "profA").is_none());
    assert!(pc::learn_from_observation(url, 200, &headers, "profB").is_some());
    assert!(pc::eligible(url, "GET", "Script"), "next run can replay it");

    for (bad_url, status, bad_headers, method, rt) in [
        (url, 200, json!({"content-type":"application/javascript","cache-control":"private, max-age=3600"}), "GET", "Script"),
        (url, 200, json!({"content-type":"application/javascript","cache-control":"no-store"}), "GET", "Script"),
        (url, 200, json!({"content-type":"application/javascript","cache-control":"public, max-age=3600","vary":"Cookie"}), "GET", "Script"),
        (url, 200, json!({"content-type":"application/javascript","cache-control":"public, max-age=3600","set-cookie":"sid=x; Path=/"}), "GET", "Script"),
        (url, 200, json!({"content-type":"application/javascript","cache-control":"public, max-age=3600","set-cookie":"__cf_bm=x; Path=/\nsid=x; Path=/"}), "GET", "Script"),
        (url, 200, json!({"content-type":"application/javascript","cache-control":"max-age=3600"}), "GET", "Script"),
        ("https://assets.example.com/build/app.js?token=x", 200, headers.clone(), "GET", "Script"),
        (url, 200, headers.clone(), "POST", "Script"),
        (url, 200, headers.clone(), "GET", "XHR"),
        (url, 404, headers.clone(), "GET", "Script"),
    ] {
        assert!(!pc::observed_capture_eligible(bad_url, status, &bad_headers, method, rt));
    }

    pc::clear_learned().expect("clear learned");
    pc::reset_whitelist().expect("restore defaults");
    set_config_root_for_test(None);
    set_data_root(None);
    let _ = fs::remove_dir_all(&root);
}

#[test]
fn public_cache_does_not_reuse_private_or_stale_responses() {
    let _g = ROOT_LOCK.lock().unwrap_or_else(|p| p.into_inner());
    let root = temp_root("policy");
    set_config_root_for_test(Some(root.clone()));
    set_data_root(Some(root.clone()));
    pc::reset_whitelist().unwrap();
    pc::clear_learned().unwrap();
    let base = |cache_control: &str| vec![
        json!({ "name": "Content-Type", "value": "application/javascript" }),
        json!({ "name": "Cache-Control", "value": cache_control }),
    ];
    let url = "https://cdn.oaistatic.com/policy.js";
    for status in [206, 404] {
        assert!(!pc::store(url, status, &base("public, max-age=3600"), b"asset", None, "p").unwrap());
        assert!(pc::lookup(url).is_none());
    }
    for (name, cc) in [
        ("private", "private, max-age=3600"),
        ("no-cache", "no-cache"),
        ("shared-stale", "max-age=3600, s-maxage=0"),
    ] {
        assert!(!pc::store(url, 200, &base(cc), b"asset", None, "p").unwrap(), "{name}");
        assert!(pc::lookup(url).is_none(), "{name}");
    }
    let mut varied = base("public, max-age=3600");
    varied.push(json!({ "name": "Vary", "value": "Cookie" }));
    assert!(!pc::store(url, 200, &varied, b"asset", None, "p").unwrap());

    assert!(pc::store(url, 200, &base("public, max-age=5"), b"asset", None, "p").unwrap());
    let entry = pc::lookup(url).unwrap().entry;
    assert_eq!(entry.expires_at - entry.fetched_at, 5);

    let aged_url = "https://cdn.oaistatic.com/aged.js";
    let mut aged = base("public, max-age=120");
    aged.push(json!({ "name": "Age", "value": "115" }));
    assert!(pc::store(aged_url, 200, &aged, b"asset", None, "p").unwrap());
    let entry = pc::lookup(aged_url).unwrap().entry;
    assert_eq!(entry.expires_at - entry.fetched_at, 5);

    pc::reset_counters();
    set_config_root_for_test(None);
    set_data_root(None);
    let _ = fs::remove_dir_all(&root);
}

#[test]
fn public_cache_ignores_legacy_entries_without_request_policy() {
    let _g = ROOT_LOCK.lock().unwrap_or_else(|p| p.into_inner());
    let root = temp_root("legacy-cache");
    set_config_root_for_test(Some(root.clone()));
    set_data_root(Some(root.clone()));
    pc::reset_whitelist().unwrap();
    let url = "https://cdn.oaistatic.com/legacy.js";
    let headers = [
        json!({ "name": "Content-Type", "value": "application/javascript" }),
        json!({ "name": "Cache-Control", "value": "public, max-age=3600" }),
    ];
    assert!(pc::store(url, 200, &headers, b"old", None, "p").unwrap());
    let key = pc::cache_key(url);
    let meta = root.join("global-cache").join(&key[..2])
        .join(format!("{}.meta.json", &key[2..]));
    let mut old: Value = serde_json::from_slice(&fs::read(&meta).unwrap()).unwrap();
    old.as_object_mut().unwrap().remove("body_sha256");
    fs::write(&meta, serde_json::to_vec(&old).unwrap()).unwrap();
    assert!(pc::lookup(url).is_none(), "legacy entries cannot prove Vary was safe");
    assert!(meta.exists(), "keep legacy data until a fresh response replaces it");

    pc::reset_counters();
    set_config_root_for_test(None);
    set_data_root(None);
    let _ = fs::remove_dir_all(&root);
}

#[test]
fn public_cache_rejects_a_mismatched_body_and_meta_pair() {
    let _g = ROOT_LOCK.lock().unwrap_or_else(|p| p.into_inner());
    let root = temp_root("corrupt-cache");
    set_config_root_for_test(Some(root.clone()));
    set_data_root(Some(root.clone()));
    pc::reset_whitelist().unwrap();
    let url = "https://cdn.oaistatic.com/integrity.js";
    let headers = [
        json!({ "name": "Content-Type", "value": "application/javascript" }),
        json!({ "name": "Cache-Control", "value": "public, max-age=3600" }),
    ];
    assert!(pc::store(url, 200, &headers, b"original", None, "p").unwrap());
    let key = pc::cache_key(url);
    let dir = root.join("global-cache").join(&key[..2]);
    let body = dir.join(format!("{}.bin", &key[2..]));
    let meta = dir.join(format!("{}.meta.json", &key[2..]));
    fs::write(&body, b"tampered").unwrap();
    assert!(pc::lookup(url).is_none());
    assert!(!body.exists() && !meta.exists());

    pc::reset_counters();
    set_config_root_for_test(None);
    set_data_root(None);
    let _ = fs::remove_dir_all(&root);
}

#[test]
fn public_cache_concurrent_writes_keep_body_and_meta_together() {
    use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
    use std::sync::{Arc, Barrier};
    let _g = ROOT_LOCK.lock().unwrap_or_else(|p| p.into_inner());
    let root = temp_root("concurrent-cache");
    set_config_root_for_test(Some(root.clone()));
    set_data_root(Some(root.clone()));
    pc::reset_whitelist().unwrap();
    let url = "https://cdn.oaistatic.com/concurrent.js";
    let headers = |n: u8| vec![
        json!({ "name": "Content-Type", "value": "application/javascript" }),
        json!({ "name": "Cache-Control", "value": "public, max-age=3600" }),
        json!({ "name": "ETag", "value": n.to_string() }),
    ];
    pc::store(url, 200, &headers(65), &vec![65; 128 * 1024], None, "warm").unwrap();
    let start = Arc::new(Barrier::new(4));
    let done = Arc::new(AtomicUsize::new(0));
    let bad = Arc::new(AtomicBool::new(false));
    let mut writers = Vec::new();
    for n in 65..68u8 {
        let start = start.clone();
        let done = done.clone();
        let bad = bad.clone();
        let hs = headers(n);
        writers.push(std::thread::spawn(move || {
            let body = vec![n; 128 * 1024];
            start.wait();
            for _ in 0..40 {
                if pc::store(url, 200, &hs, &body, None, "writer").is_err() {
                    bad.store(true, Ordering::SeqCst);
                }
            }
            done.fetch_add(1, Ordering::SeqCst);
        }));
    }
    start.wait();
    while done.load(Ordering::SeqCst) < 3 {
        match pc::lookup(url) {
            Some(r) => {
                let tag = r.entry.headers.iter()
                    .find(|[name, _]| name.eq_ignore_ascii_case("etag"))
                    .and_then(|[_, value]| value.parse::<u8>().ok());
                if r.body.len() != r.entry.bytes as usize
                    || tag.is_none()
                    || r.body.iter().any(|b| Some(*b) != tag)
                {
                    bad.store(true, Ordering::SeqCst);
                }
            }
            None => bad.store(true, Ordering::SeqCst),
        }
    }
    for writer in writers { writer.join().unwrap(); }
    assert!(!bad.load(Ordering::SeqCst), "concurrent writes corrupted a cache entry");

    pc::reset_counters();
    set_config_root_for_test(None);
    set_data_root(None);
    let _ = fs::remove_dir_all(&root);
}

/// 抓包台搜索语法在后端要有一份等价实现：agent 的 packets_query 只有一条字符串
/// 入口，模型照控制台语法写（status:>=400 domain:x.com）时必须筛出同样的结果。
#[test]
fn console_query_grammar_parses_like_the_console() {
    let q = ps::parse_console_query("status:>=400 domain:api.example.com method:post type:json", Some(30));
    assert_eq!(q.status.as_deref(), Some(">=400"));
    assert_eq!(q.domain.as_deref(), Some("api.example.com"));
    assert_eq!(q.method.as_deref(), Some("POST"), "方法统一大写");
    assert_eq!(q.kind.as_deref(), Some("json"));
    assert!(q.mime.is_none(), "资源类型与 MIME 独立");
    assert_eq!(q.limit, Some(30));
    assert!(q.q.is_none(), "全是结构化条件时没有自由文本");

    // 大小/耗时带单位；body: 仅搜索请求载荷和响应正文
    let q = ps::parse_console_query("larger-than:2kb slower-than:1s body:signature login", None);
    assert_eq!(q.min_size, Some(2048));
    assert_eq!(q.slower_than, Some(1000));
    assert_eq!(q.body.as_deref(), Some("signature"));
    assert_eq!(q.q.as_deref(), Some("login"));

    // 认不出的前缀整条当关键词（与前端 search.ts 一致）
    let q = ps::parse_console_query("weird:thing status:5xx", None);
    assert_eq!(q.status.as_deref(), Some("5xx"));
    assert_eq!(q.q.as_deref(), Some("weird:thing"));

    // 空串 / 只有空白：不产生任何条件
    let q = ps::parse_console_query("   ", None);
    assert!(q.status.is_none() && q.q.is_none() && q.mime.is_none());
}

/// 「最近一次运行」快照不能被 worker 重启切碎：同一次运行（同一 profile）的
/// 后续 flush 必须累加。实测覆盖会导致快照里 public_hits=0、misses 只有后半段，
/// UI 上就变成「缓存一直在命中，消耗却和命中量同量级」的错账。
#[test]
fn last_run_accumulates_across_flushes_of_one_run() {
    let _g = ROOT_LOCK.lock().unwrap_or_else(|p| p.into_inner());
    let root = temp_root("lastrun-merge");
    set_data_root(Some(root.clone()));
    fs::create_dir_all(root.join("projects").join("p9")).unwrap();

    // 同一次运行的前半段：公共缓存命中了 487 个资源
    for _ in 0..487 {
        hcs::bump_public(Some("p9"), "profRun", 120_000);
    }
    hcs::flush_profile("profRun"); // worker 重启 → 第一次 flush
    let v = hcs::project_stats("p9");
    assert_eq!(v.pointer("/last_run/public_hits").and_then(|x| x.as_u64()), Some(487));

    // 后半段：只有少量真实下载 + 流量（模拟 worker 重启后继续跑）
    hcs::bump(Some("p9"), "profRun", false, false, 0);
    hcs::bump_net_typed(Some("p9"), "profRun", 900_000, "Script");
    hcs::flush_profile("profRun"); // 第二次 flush
    let v = hcs::project_stats("p9");
    // 累加而不是覆盖：487 次命中 + 后半段的 1 次未命中
    assert_eq!(v.pointer("/last_run/public_hits").and_then(|x| x.as_u64()), Some(487));
    assert_eq!(v.pointer("/current/public_hits").and_then(|x| x.as_u64()), Some(487), "current 回退到 last_run 也要完整");
    assert_eq!(v.pointer("/last_run/misses").and_then(|x| x.as_u64()), Some(1));
    assert_eq!(v.pointer("/last_run/net_bytes").and_then(|x| x.as_u64()), Some(900_000));
    assert_eq!(v.pointer("/last_run/profile_id").and_then(|x| x.as_str()), Some("profRun"));

    // 换 profile = 新的一次运行：覆盖，不能把上一次的命中带过来
    hcs::bump(Some("p9"), "profNext", false, false, 0);
    hcs::flush_profile("profNext");
    let v = hcs::project_stats("p9");
    assert_eq!(v.pointer("/last_run/public_hits").and_then(|x| x.as_u64()), Some(0));
    assert_eq!(v.pointer("/last_run/misses").and_then(|x| x.as_u64()), Some(1));
    assert_eq!(v.pointer("/last_run/profile_id").and_then(|x| x.as_str()), Some("profNext"));

    hcs::reset_project("p9");
    set_data_root(None);
    let _ = fs::remove_dir_all(&root);
}

/// 只重置流量统计：累计与 lastrun 清零，**磁盘缓存必须原样留着**。
#[test]
fn traffic_stats_reset_keeps_the_cache() {
    let _g = ROOT_LOCK.lock().unwrap_or_else(|p| p.into_inner());
    let root = temp_root("stats-reset");
    set_data_root(Some(root.clone()));
    let pdir = root.join("projects").join("p7");
    fs::create_dir_all(&pdir).unwrap();
    // 造一份"磁盘缓存"（模拟 Chromium 分片目录）与两份统计文件
    let shard = pdir.join("http-cache").join("shard-00").join("Cache_Data");
    fs::create_dir_all(&shard).unwrap();
    fs::write(shard.join("data_0"), b"cached-bytes").unwrap();
    hcs::bump(Some("p7"), "profZ", false, false, 0);
    hcs::bump_net_typed(Some("p7"), "profZ", 1_000, "Script");
    hcs::flush_profile("profZ");
    assert!(pdir.join("http-cache-stats.json").exists());
    assert!(pdir.join("http-cache-lastrun.json").exists());

    let out = hcs::reset_stats("p7");
    assert_eq!(out.get("removed_files").and_then(|v| v.as_u64()), Some(2));
    assert!(!pdir.join("http-cache-stats.json").exists(), "累计文件应删除");
    assert!(!pdir.join("http-cache-lastrun.json").exists(), "快照应删除");
    assert!(shard.join("data_0").exists(), "缓存文件必须原样保留");

    // 统计清零后视图归零，但缓存目录仍在
    let v = hcs::project_stats("p7");
    assert_eq!(v.pointer("/total/net_bytes").and_then(|x| x.as_u64()), Some(0));
    assert_eq!(v.pointer("/current/net_bytes").and_then(|x| x.as_u64()), Some(0));
    assert!(shard.exists());

    set_data_root(None);
    let _ = fs::remove_dir_all(&root);
}

/// 本地合成响应的判据来自回放响应头，不再依赖 session::requestId 对齐。
/// "本地合成"的三层判据：Network 侧 id 最可靠（Fetch 侧的 id 与它不同源）。
#[test]
fn served_locally_matches_by_network_id_first() {
    use std::collections::HashSet;
    let mut fulfilled: HashSet<String> = HashSet::new();
    let mut fulfilled_rid: HashSet<String> = HashSet::new();
    let mut synthesized: HashSet<String> = HashSet::new();

    // 实测场景：Fetch.fulfillRequest 的 id 与 Network 事件的 id 不是同一个
    fulfilled.insert("sess1::fetch-id".to_string());
    synthesized.insert("sess1::net-id".to_string());
    assert!(pc::is_served_locally(
        "sess1::net-id",
        "net-id",
        &mut fulfilled,
        &mut fulfilled_rid,
        &mut synthesized
    ));
    // 命中即移除，同一 requestId 的重复事件不会再命中
    assert!(!pc::is_served_locally(
        "sess1::net-id",
        "net-id",
        &mut fulfilled,
        &mut fulfilled_rid,
        &mut synthesized
    ));

    // 只记了裸 requestId（session 失配的兜底）也能命中
    fulfilled_rid.insert("rid-only".to_string());
    assert!(pc::is_served_locally(
        "other-session::rid-only",
        "rid-only",
        &mut fulfilled,
        &mut fulfilled_rid,
        &mut synthesized
    ));
    assert!(!pc::is_served_locally(
        "other-session::rid-only",
        "rid-only",
        &mut fulfilled,
        &mut fulfilled_rid,
        &mut synthesized
    ));

    // 真下载：三个集合都没有 → 不算本地合成（照常计消耗）
    assert!(!pc::is_served_locally(
        "sess2::real",
        "real",
        &mut fulfilled,
        &mut fulfilled_rid,
        &mut synthesized
    ));
    // requestId 缺失也不能因为空串误判
    assert!(!pc::is_served_locally(
        "sess2::empty",
        "",
        &mut fulfilled,
        &mut fulfilled_rid,
        &mut synthesized
    ));
}

/// A fulfilled response can be reported by Network as "Other" and carry a
/// different requestId from Fetch. It still must not add its body to net_bytes.
#[test]
fn locally_fulfilled_other_response_is_not_network_traffic() {
    use std::collections::HashSet;
    let mut fulfilled = HashSet::new();
    let mut fulfilled_rid = HashSet::new();
    let mut synthesized = HashSet::new();

    let response = json!({
        "requestId": "network-42",
        "type": "Other",
        "response": { "headers": { "x-forxy-cache": "HIT" } },
    });
    assert!(pc::record_synthesized_network_response(
        &response, "session-1", &mut synthesized
    ));
    assert!(pc::is_served_locally(
        "session-1::network-42", "network-42",
        &mut fulfilled, &mut fulfilled_rid, &mut synthesized
    ));
    assert!(!pc::is_served_locally(
        "session-1::network-42", "network-42",
        &mut fulfilled, &mut fulfilled_rid, &mut synthesized
    ));

    // Some engine builds do not echo the marker in Network.responseReceived.
    // Fetch.requestPaused.networkId gives the exact Network requestId then.
    pc::record_fulfilled_network_ids(
        "session-1", "fetch-7", Some("network-7"),
        &mut fulfilled, &mut fulfilled_rid,
    );
    assert!(pc::is_served_locally(
        "session-1::network-7", "network-7",
        &mut fulfilled, &mut fulfilled_rid, &mut synthesized
    ));

    // A duplicated signal must be consumed together, or the same ID can be
    // incorrectly excluded a second time after the next request.
    fulfilled.insert("session-1::network-8".into());
    synthesized.insert("session-1::network-8".into());
    assert!(pc::is_served_locally(
        "session-1::network-8", "network-8",
        &mut fulfilled, &mut fulfilled_rid, &mut synthesized
    ));
    assert!(!pc::is_served_locally(
        "session-1::network-8", "network-8",
        &mut fulfilled, &mut fulfilled_rid, &mut synthesized
    ));
}

#[test]
fn synthesized_response_marker_is_recognized() {
    assert!(pc::is_synthesized_response(&json!({ "x-forxy-cache": "HIT" })));
    assert!(pc::is_synthesized_response(&json!({ "X-Forxy-Cache": "hit" })));
    assert!(pc::is_synthesized_response(&json!({ "x-forxy-cache": "MOCK" })));
    assert!(pc::is_synthesized_response(&json!({ "x-forxy-cache": "rule" })));
    assert!(!pc::is_synthesized_response(&json!({ "x-forxy-cache": "MISS" })), "未知值不算，避免被站点伪造");
    assert!(!pc::is_synthesized_response(&json!({ "content-type": "application/javascript" })));
    assert!(!pc::is_synthesized_response(&json!({})));
    assert!(!pc::is_synthesized_response(&json!("not an object")));
}

/// 抓包外发闸门 + 脱敏 + 列表摘要：AI 分析和 agent 的抓包工具共用同一套口径。
/// 「配好网关但 AI 分析用不了」最常见的原因就是闸门默认关闭，所以错误必须
/// 给出可操作的指引。
#[test]
fn packet_ai_gate_masking_and_brief() {
    let _g = ROOT_LOCK.lock().unwrap_or_else(|p| p.into_inner());
    let root = temp_root("packet-ai");
    set_config_root_for_test(Some(root.clone()));
    set_data_root(Some(root.clone()));

    // 没有 settings.json 时就是默认值（关闭），错误要指路到设置页
    let err = pai::ensure_enabled().expect_err("默认必须是关闭的");
    let msg = err.to_string();
    assert!(msg.contains("外发分析已关闭"), "{msg}");
    assert!(msg.contains("设置"), "要指向设置页：{msg}");

    // 脱敏：敏感头与敏感 query 只留前后 4 位，body 截断，二进制体只留说明
    let rec = json!({
        "id": "p1",
        "method": "POST",
        "url": "https://api.example.com/v1/login?token=abcdefghijklmnop&q=1",
        "type": "Fetch",
        "status": 200,
        "duration_ms": 123,
        "protocol": "h2",
        "request_headers": { "Cookie": "session=supersecretvalue", "Accept": "*/*" },
        "response_headers": { "authorization": "Bearer abcdefghijklmnop" },
        "post_data": "a".repeat(2_500),
        "body_text": "b".repeat(2_500),
    });
    let sanitized = pai::sanitize_record(&rec);
    let text = sanitized.to_string();
    assert!(!text.contains("supersecretvalue"), "cookie 必须脱敏：{text}");
    assert!(text.contains("sess****alue"), "脱敏保留前后 4 位：{text}");
    assert!(!text.contains("abcdefghijklmnop"), "token 必须脱敏：{text}");
    assert!(text.contains("[truncated]"), "超长 body 要截断：{text}");
    assert!(text.contains("\"Accept\":\"*/*\""), "普通头保持原样：{text}");

    let bin = pai::sanitize_record(&json!({
        "id": "p2", "method": "GET", "url": "https://a/b.png", "type": "Image",
        "response_body_b64": "AAAA",
    }));
    assert_eq!(bin["response_body"], "<binary body omitted>");

    // 列表摘要：只留判断需要的字段，不带 body/头
    let brief = pai::brief(&json!({
        "id": "p3", "seq": 7, "ts": "2026-09-22T00:00:00Z", "method": "GET",
        "type": "Script", "status": 200, "mime_type": "application/javascript",
        "url": "https://cdn.example.com/a/b.js?x=1", "encoded_data_length": 4096,
        "duration_ms": 88, "cached": true,
        "request_headers": { "cookie": "x" }, "body_text": "secret",
    }));
    assert_eq!(brief["id"], "p3");
    assert_eq!(brief["host"], "cdn.example.com");
    assert_eq!(brief["status"], 200);
    assert_eq!(brief["size"], 4096);
    assert_eq!(brief["cached"], true);
    assert!(brief.get("body_text").is_none(), "摘要不带 body：{brief}");
    assert!(brief.get("request_headers").is_none(), "摘要不带头：{brief}");

    set_config_root_for_test(None);
    set_data_root(None);
    let _ = fs::remove_dir_all(&root);
}

/// 内置 AI 助手的图片回灌：工具结果里的图片不能塞进 tool 消息（规范只允许
/// 字符串），要能识别出来单独走一条 user 消息。
#[test]
fn agent_media_extracts_tool_image_payload() {
    let data_url = "data:image/png;base64,iVBORw0KGgo=";
    let payload = am::tool_image_payload(
        "元素 #captcha 的截图",
        data_url,
        json!({ "profile_id": "p1", "bytes": 8 }),
    )
    .to_string();
    let (note, url) = am::extract_tool_image(&payload).expect("payload recognized");
    assert_eq!(url, data_url);
    assert!(note.contains("#captcha"));
    // 普通工具结果不会被误判
    assert!(am::extract_tool_image(r#"{"ok":true,"path":"x.jpg"}"#).is_none());
    assert!(am::extract_tool_image("not json").is_none());
    // 非图片的 data URL 也不算
    let bogus =
        json!({ am::TOOL_IMAGE_KEY: { "data_url": "data:text/plain;base64,AA" } }).to_string();
    assert!(am::extract_tool_image(&bogus).is_none());
}

/// 工具结果的拆分：tool 文本里不能有 base64（规范只允许字符串），图片单独
/// 返回给调用方，由它在整轮 tool 消息之后回灌成一条 user 消息。
#[test]
fn agent_media_splits_tool_text_from_image() {
    let data_url = "data:image/jpeg;base64,/9j/4AAQ";
    let payload = am::tool_image_payload(
        "当前页面截图",
        data_url,
        json!({ "profile_id": "p1", "path": "C:/tmp/shot.jpg", "bytes": 7 }),
    )
    .to_string();
    let (text, image) = am::tool_result_parts(&payload, 12_000);
    assert!(!text.contains("base64"), "tool 文本里不该有 base64：{text}");
    assert!(text.contains("当前页面截图"));
    assert!(text.contains("shot.jpg"), "路径要留给用户/模型参考：{text}");
    let (note, url) = image.expect("图片应单独回灌");
    assert_eq!(url, data_url);
    assert!(note.contains("截图"));

    // 普通结果原样返回，不产生图片
    let (text, image) = am::tool_result_parts(r#"{"ok":true}"#, 12_000);
    assert_eq!(text, r#"{"ok":true}"#);
    assert!(image.is_none());

    // 超限图片不随消息发送，但 tool 文本要说明
    let big = format!("data:image/png;base64,{}", "A".repeat(am::MAX_IMAGE_URL_CHARS + 1));
    let payload = am::tool_image_payload("超大截图", &big, json!({})).to_string();
    let (text, image) = am::tool_result_parts(&payload, 12_000);
    assert!(image.is_none());
    assert!(text.contains("过大"), "要明确告知未发送：{text}");

    // 截断仍然生效
    let long = "x".repeat(200);
    let (text, _) = am::tool_result_parts(&long, 50);
    assert!(text.ends_with("[truncated]"));
    assert!(text.chars().count() < 80);
}

/// 配了纯文本模型时，带图请求的失败要有可读的指引；不带图/不像拒绝的错误
/// 不能被改写。
#[test]
fn agent_media_explains_image_rejections() {
    let with_image = json!([{ "role": "user", "content": [
        { "type": "text", "text": "这是什么" },
        { "type": "image_url", "image_url": { "url": "data:image/png;base64,AA" } },
    ]}]);
    let text_only = json!([{ "role": "user", "content": "你好" }]);
    assert!(am::conversation_has_images(&with_image));
    assert!(!am::conversation_has_images(&text_only));

    let hinted = am::media_error_hint(&with_image, "upstream 400 Bad Request: invalid content type");
    assert!(hinted.contains("多模态"), "要指向模型配置：{hinted}");
    assert!(hinted.contains("invalid content type"), "上游原文要保留：{hinted}");

    // 网络类错误不改写
    let net = "upstream request failed: connection reset";
    assert_eq!(am::media_error_hint(&with_image, net), net);
    // 不带图的消息不改写
    let plain = "upstream 400 Bad Request";
    assert_eq!(am::media_error_hint(&text_only, plain), plain);
}

/// 入站清洗：超限图片降级、未知块丢弃、图片数量封顶、空 content 有兜底。
#[test]
fn agent_media_sanitizes_inbound_content() {
    let big = format!("data:image/png;base64,{}", "A".repeat(am::MAX_IMAGE_URL_CHARS + 1));
    let ok = "data:image/png;base64,AAAA".to_string();
    let mut msgs = json!([
        { "role": "user", "content": [
            { "type": "text", "text": "这是什么" },
            { "type": "image_url", "image_url": { "url": ok } },
            { "type": "image_url", "image_url": { "url": big } },
            { "type": "image_url", "image_url": { "url": "data:text/html;base64,AA" } },
            { "type": "weird_block", "foo": 1 },
        ]},
        { "role": "user", "content": "纯字符串消息不受影响" },
        { "role": "user", "content": [ { "type": "text", "text": "   " } ] },
    ]);
    let touched = am::sanitize_messages(&mut msgs);
    assert!(touched > 0, "应当有降级发生");
    let first = msgs[0]["content"].as_array().unwrap();
    assert_eq!(
        first.iter().filter(|b| b["type"] == "image_url").count(),
        1,
        "只有合规且未超限的图片能留下: {first:?}"
    );
    assert!(first
        .iter()
        .any(|b| b["type"] == "text" && b["text"].as_str().unwrap_or("").contains(am::IMAGE_PLACEHOLDER)));
    assert!(first.iter().all(|b| b["type"] == "text" || b["type"] == "image_url"));
    assert_eq!(msgs[1]["content"].as_str(), Some("纯字符串消息不受影响"));
    let third = msgs[2]["content"].as_array().unwrap();
    assert_eq!(third[0]["text"], am::EMPTY_CONTENT_PLACEHOLDER);

    // 图片数量封顶
    let mut many = json!([{ "role": "user", "content": (0..am::MAX_IMAGES_PER_MESSAGE + 2)
        .map(|_| json!({ "type": "image_url", "image_url": { "url": "data:image/png;base64,AA" } }))
        .collect::<Vec<_>>() }]);
    am::sanitize_messages(&mut many);
    assert_eq!(
        many[0]["content"]
            .as_array()
            .unwrap()
            .iter()
            .filter(|b| b["type"] == "image_url")
            .count(),
        am::MAX_IMAGES_PER_MESSAGE
    );
}

/// 压缩与落盘都只看文本视图：图片换成占位文本，base64 既进不了摘要也不会
/// 写进会话文件。
#[test]
fn agent_media_text_views_drop_image_bytes() {
    let content = json!([
        { "type": "text", "text": "看这张图" },
        { "type": "image_url", "image_url": { "url": "data:image/png;base64,QUJD" } },
    ]);
    let view = am::text_only_view(&content);
    assert!(view.contains("看这张图"));
    assert!(view.contains(am::IMAGE_PLACEHOLDER));
    assert!(!view.contains("base64"), "文本视图里不该出现 base64：{view}");

    let msgs = json!([{ "role": "user", "content": content }]);
    let stored = am::strip_images_for_storage(&msgs);
    let text = serde_json::to_string(&stored).unwrap();
    assert!(!text.contains("base64"), "落盘视图不该含 base64：{text}");
    assert!(text.contains(am::IMAGE_PLACEHOLDER));
    assert!(text.contains("看这张图"));

    // 字符成本：图片按固定折算，不按 base64 长度
    let cost = am::content_char_cost(&content);
    assert_eq!(cost, "看这张图".chars().count() + am::IMAGE_CHAR_COST);
    let huge = json!([{ "type": "image_url", "image_url": { "url": format!("data:image/png;base64,{}", "A".repeat(1_000_000)) } }]);
    assert_eq!(am::content_char_cost(&huge), am::IMAGE_CHAR_COST);
    assert_eq!(am::content_char_cost(&json!("abc")), 3);
}

/// capture_targets 返回落盘 JSONL 的 profile id（含已删的临时 profile），
/// 且按文件 mtime 新→旧排序。
#[test]
fn packet_capture_targets_includes_persisted_jsonl() {
    let _g = ROOT_LOCK.lock().unwrap_or_else(|p| p.into_inner());
    let root = temp_root("targets");
    set_data_root(Some(root.clone()));
    let packets = root.join("packets");
    fs::create_dir_all(&packets).unwrap();
    fs::write(packets.join("temp-prof-old.jsonl"), "{}\n").unwrap();
    // 保证 mtime 有先后
    std::thread::sleep(std::time::Duration::from_millis(30));
    fs::write(packets.join("temp-prof-new.jsonl"), "{}\n").unwrap();

    let targets = forxybrowser_lib::packet_capture::capture_targets();
    let pos_old = targets.iter().position(|id| id == "temp-prof-old").expect("old jsonl listed");
    let pos_new = targets.iter().position(|id| id == "temp-prof-new").expect("new jsonl listed");
    assert!(pos_new < pos_old, "newest first: {targets:?}");

    // 非 jsonl 文件与子目录不计入
    fs::write(packets.join("notes.txt"), "x").unwrap();
    let targets2 = forxybrowser_lib::packet_capture::capture_targets();
    assert!(!targets2.iter().any(|id| id == "notes"));

    // 抓包的主存储是磁盘，内存只留最近 2000 条热窗口：旧默认 0（不限制）
    // 跑一晚上能把 RSS 吃满。
    let cfg = forxybrowser_lib::packet_capture::PacketCaptureConfig::default();
    assert_eq!(cfg.buffer_size, 2000);
    // 全量落盘是默认行为（内存窗口之外的历史只在 JSONL 上）。
    assert!(cfg.persist, "packet capture must persist to JSONL by default");
    // body 一条不砍：0 = 不截断。内存那份由条数 + max_total_bytes 兜底。
    assert_eq!(cfg.max_body_bytes, 0, "bodies must never be truncated");

    set_data_root(None);
    let _ = fs::remove_dir_all(&root);
}

/// 网络拦截的故障注入 + 规则集：校验边界、落盘加密、跨 profile 套用、限速往返。
///
/// Runs on a tokio runtime because the rule mutations refresh the profile's
/// interception worker (which spawns a task); without a reactor that call
/// panics. No browser is involved — the worker just retries in the background
/// and is dropped with the runtime.
#[tokio::test]
async fn net_rules_fault_injection_and_rule_sets() {
    use forxybrowser_lib::fetch_intercept as fi;

    let _g = ROOT_LOCK.lock().unwrap_or_else(|p| p.into_inner());
    let root = temp_root("netrules");
    set_config_root_for_test(Some(root.clone()));
    set_data_root(Some(root.join("data")));

    let pid = "prof-netrules-a";
    let other = "prof-netrules-b";

    // 只有故障注入的规则也是合法规则（以前会被「至少一个动作」拒掉）
    let faulted = fi::NetRule {
        id: "r-fault".into(),
        url: "https://api.example.com/*".into(),
        fault: Some(fi::FaultSpec {
            delay_ms: 1500,
            error_rate: 30,
            error_reason: Some("TimedOut".into()),
        }),
        ..Default::default()
    };
    fi::set_rule(pid, &faulted).expect("fault-only rule accepted");
    assert_eq!(fi::list_rules(pid).unwrap()["count"], 1);

    // 失败率越界要被拒
    let bad = fi::NetRule {
        id: "r-bad".into(),
        url: "*".into(),
        fault: Some(fi::FaultSpec {
            error_rate: 150,
            ..Default::default()
        }),
        ..Default::default()
    };
    assert!(
        fi::set_rule(pid, &bad).is_err(),
        "error_rate > 100 must be rejected"
    );

    // 规则集：保存 → 列出 → 套用到另一个 profile → 删除
    fi::save_rule_set("第三方全失败", vec![faulted.clone()]).expect("save rule set");
    assert_eq!(fi::list_rule_sets().unwrap()["count"], 1);
    let applied = fi::apply_rule_set(other, "第三方全失败").expect("apply rule set");
    assert_eq!(applied["count"], 1);
    assert_eq!(fi::list_rules(other).unwrap()["count"], 1);
    assert!(fi::apply_rule_set(other, "不存在的组").is_err());

    // 落盘：net-rules.json 存在，且规则内容不以明文出现（vault 加密）
    let path = root.join("net-rules.json");
    assert!(path.exists(), "rules must be persisted to net-rules.json");
    let raw = fs::read_to_string(&path).unwrap_or_default();
    assert!(
        !raw.contains("api.example.com"),
        "rules must be sealed at rest, got plaintext: {}",
        &raw[..raw.len().min(120)]
    );

    // 限速：设置 → 读回 → 非法值被拒 → 清除
    fi::set_throttle(
        pid,
        Some(fi::Throttle {
            latency_ms: Some(800),
            download_bps: Some(50 * 1024),
            upload_bps: None,
            offline: false,
        }),
    )
    .expect("set throttle");
    let th = fi::throttle_of(pid).expect("throttle stored");
    assert_eq!(th.latency_ms, Some(800));
    assert_eq!(th.download_bps, Some(50 * 1024));
    assert!(fi::set_throttle(
        pid,
        Some(fi::Throttle {
            latency_ms: Some(-5),
            ..Default::default()
        })
    )
    .is_err());
    fi::set_throttle(pid, None).expect("clear throttle");
    assert!(fi::throttle_of(pid).is_none());

    fi::delete_rule_set("第三方全失败").expect("delete rule set");
    assert_eq!(fi::list_rule_sets().unwrap()["count"], 0);
    fi::clear_rules(pid).expect("clear rules");
    fi::clear_rules(other).expect("clear rules");

    set_config_root_for_test(None);
    set_data_root(None);
    let _ = fs::remove_dir_all(&root);
}

/// HAR 基线 diff：值变化不算差异（query 值 / token），结构变化要全部报出来。
#[test]
fn har_baseline_diff_reports_contract_changes() {
    use forxybrowser_lib::packet_diff as pd;

    let base = json!({"log": {"entries": [
        {
            "request": {
                "method": "GET",
                "url": "https://api.example.com/v1/user?uid=123",
                "queryString": [{ "name": "uid", "value": "********" }]
            },
            "response": {
                "status": 200,
                "content": { "mimeType": "application/json", "text": "{\"id\":1,\"name\":\"a\",\"plan\":{\"tier\":\"pro\"}}" }
            },
            "time": 120
        },
        {
            "request": {
                "method": "POST",
                "url": "https://api.example.com/v1/login",
                "queryString": [],
                "postData": { "text": "{\"user\":\"u\",\"sign\":\"s\"}" }
            },
            "response": {
                "status": 200,
                "content": { "mimeType": "application/json", "text": "{\"token\":\"t\"}" }
            },
            "time": 300
        }
    ]}});

    let cur = json!({"log": {"entries": [
        {
            "request": {
                "method": "GET",
                "url": "https://api.example.com/v1/user?uid=999",
                "queryString": [{ "name": "uid", "value": "********" }]
            },
            "response": {
                "status": 500,
                "content": { "mimeType": "application/json", "text": "{\"error\":\"boom\"}" }
            },
            "time": 1500
        },
        {
            "request": {
                "method": "POST",
                "url": "https://api.example.com/v1/login",
                "queryString": [],
                "postData": { "text": "{\"user\":\"u\",\"sign\":\"s\"}" }
            },
            "response": {
                "status": 200,
                "content": { "mimeType": "application/json", "text": "{\"token\":\"t\"}" }
            },
            "time": 310
        },
        {
            "request": { "method": "GET", "url": "https://api.example.com/v1/news", "queryString": [] },
            "response": {
                "status": 200,
                "content": { "mimeType": "application/json", "text": "{\"items\":[]}" }
            },
            "time": 80
        }
    ]}});

    let b = pd::fingerprint_har(&base);
    let c = pd::fingerprint_har(&cur);
    assert_eq!(b.len(), 2);
    assert_eq!(c.len(), 3);
    // query 值不进身份：两次 uid 不同仍是同一个接口
    assert!(
        b.iter().any(|e| e.key == "GET https://api.example.com/v1/user?uid"),
        "keys: {:?}",
        b.iter().map(|e| e.key.clone()).collect::<Vec<_>>()
    );
    // 参数名与响应字段被扁平化
    let user = b.iter().find(|e| e.url.contains("/v1/user")).unwrap();
    assert!(user.request_keys.contains(&"uid".to_string()));
    assert!(user.response_keys.contains(&"plan.tier".to_string()));
    let login = b.iter().find(|e| e.url.contains("/v1/login")).unwrap();
    assert!(login.request_keys.contains(&"sign".to_string()));

    let d = pd::diff_prints(&b, &c);
    assert_eq!(d["ok"], false);
    assert_eq!(d["summary"]["added"], 1);
    assert_eq!(d["summary"]["changed"], 1);
    assert_eq!(d["summary"]["removed"], 0);
    let changed = d["changed"].as_array().unwrap();
    assert_eq!(changed[0]["status"]["from"], 200);
    assert_eq!(changed[0]["status"]["to"], 500);
    assert_eq!(changed[0]["duration_ms"]["from"], 120);
    assert_eq!(changed[0]["duration_ms"]["to"], 1500);
    let gone: Vec<String> = changed[0]["response_keys_removed"]
        .as_array()
        .unwrap()
        .iter()
        .map(|v| v.as_str().unwrap().to_string())
        .collect();
    assert!(gone.contains(&"name".to_string()), "removed: {gone:?}");
    assert!(gone.contains(&"plan.tier".to_string()), "removed: {gone:?}");
    assert_eq!(d["added"][0]["url"], "api.example.com/v1/news");

    // 与自身比较：无差异
    let same = pd::diff_prints(&b, &b);
    assert_eq!(same["ok"], true);
    assert_eq!(same["summary"]["added"], 0);
    assert_eq!(same["summary"]["changed"], 0);
}

/// 断言引擎：每条断言的通过与失败都要符合语义。
#[test]
fn test_case_assertions_pass_and_fail_as_expected() {
    use forxybrowser_lib::test_case as tc;
    use forxybrowser_lib::test_case::{Assertion, ObservedPacket};

    let obs = vec![
        ObservedPacket {
            id: "p1".into(),
            method: "POST".into(),
            url: "https://api.example.com/v1/login".into(),
            ts: "2026-01-01T00:00:01.000Z".into(),
            status: Some(200),
            error: None,
            duration_ms: Some(310),
            body_bytes: 27,
        },
        ObservedPacket {
            id: "p2".into(),
            method: "GET".into(),
            url: "https://api.example.com/v1/profile".into(),
            ts: "2026-01-01T00:00:02.000Z".into(),
            status: Some(500),
            error: None,
            duration_ms: Some(1400),
            body_bytes: 0,
        },
        ObservedPacket {
            id: "p3".into(),
            method: "POST".into(),
            url: "https://api.example.com/v1/track".into(),
            ts: "2026-01-01T00:00:03.000Z".into(),
            status: None,
            error: Some("Failed".into()),
            duration_ms: None,
            body_bytes: 0,
        },
    ];
    let body = |id: &str| -> Option<String> {
        match id {
            "p1" => Some("{\"ok\":true,\"token\":\"abc\"}".to_string()),
            _ => None,
        }
    };
    let mk = |kind: &str, url: Option<&str>, value: Option<Value>| Assertion {
        kind: kind.into(),
        url: url.map(str::to_string),
        method: None,
        second_url: None,
        value,
        label: None,
    };
    /// `order_before` 需要后置接口，单独一条构造入口 —— 它和 `mk` 唯一的差别
    /// 就是 second_url，混进 mk 反而会让每个调用点都要多写一个 None。
    let order = |before: &str, after: &str| Assertion {
        kind: "order_before".into(),
        url: Some(before.into()),
        method: None,
        second_url: Some(after.into()),
        value: None,
        label: None,
    };
    let run = |a: &Assertion| tc::evaluate(a, &obs, &body);

    // 限定范围：命中 login 才判状态码
    assert!(run(&mk("status_is", Some("*/v1/login"), Some(json!(200)))).passed);
    assert!(!run(&mk("status_is", Some("*/v1/login"), Some(json!(500)))).passed);
    // 全量无 5xx 失败（profile 500），但只盯 login 时通过
    assert!(!run(&mk("no_server_errors", None, None)).passed);
    assert!(run(&mk("no_server_errors", Some("*/v1/login"), None)).passed);
    // 请求失败：track 被中断
    assert!(!run(&mk("no_request_failures", None, None)).passed);
    // 接口出现 / 不出现
    assert!(run(&mk("url_present", Some("*/v1/track"), None)).passed);
    assert!(run(&mk("url_absent", Some("*/v1/nothing"), None)).passed);
    assert!(!run(&mk("url_absent", Some("*/v1/login"), None)).passed);
    // 响应体关键字（走 body_lookup）
    assert!(run(&mk("body_contains", Some("*/v1/login"), Some(json!("token")))).passed);
    assert!(!run(&mk("body_contains", Some("*/v1/login"), Some(json!("nope")))).passed);
    // 耗时阈值：最慢 1400ms
    assert!(!run(&mk("max_duration_ms", None, Some(json!(1000)))).passed);
    assert!(run(&mk("max_duration_ms", None, Some(json!(2000)))).passed);
    // 请求数上下限（3 条 /api.example.com/v1/*）
    assert!(run(&mk("min_requests", Some("*/v1/*"), Some(json!(3)))).passed);
    assert!(!run(&mk("max_requests", Some("*/v1/*"), Some(json!(2)))).passed);
    // 失败时给出可直接展示的中文说明与采样
    let r = run(&mk("no_server_errors", None, None));
    assert!(!r.passed && !r.label.is_empty());
    assert!(r.detail.contains("500"), "detail: {}", r.detail);

    // ---- 本次新增的判定深度 ----
    // 幂等：login 恰好 1 次通过，要求 2 次失败
    assert!(run(&mk("count_equals", Some("*/v1/login"), Some(json!(1)))).passed);
    assert!(!run(&mk("count_equals", Some("*/v1/login"), Some(json!(2)))).passed);
    // 顺序：login(第1条) 先于 profile(第2条)；反过来则失败
    assert!(run(&order("*/v1/login", "*/v1/profile")).passed);
    assert!(!run(&order("*/v1/profile", "*/v1/login")).passed);
    // 缺 second_url / 缺 url 都要判失败并说明，不能默默当成通过
    let bad = run(&mk("order_before", Some("*/v1/login"), None));
    assert!(!bad.passed && bad.detail.contains("second_url"), "detail: {}", bad.detail);
    // JSON 路径：p1 的响应体 {"ok":true,"token":"abc"}
    assert!(run(&mk("json_path", Some("*/v1/login"), Some(json!({"path": "$.token"})))).passed);
    assert!(run(&mk("json_path", Some("*/v1/login"), Some(json!({"path": "$.token", "op": "eq", "expect": "abc"})))).passed);
    assert!(!run(&mk("json_path", Some("*/v1/login"), Some(json!({"path": "$.token", "op": "eq", "expect": "zzz"})))).passed);
    assert!(!run(&mk("json_path", Some("*/v1/login"), Some(json!({"path": "$.nope"})))).passed);
    assert!(run(&mk("json_path", Some("*/v1/login"), Some(json!({"path": "$.ok", "op": "type", "expect": "boolean"})))).passed);
    // 响应体不是 JSON 的（p2/p3 没有 body）→ 一条都解析不出来 = 失败
    assert!(!run(&mk("json_path", Some("*/v1/track"), Some(json!({"path": "$.a"})))).passed);
}

/// 用例 CRUD 与校验。
#[test]
fn test_case_crud_and_validation() {
    use forxybrowser_lib::test_case as tc;

    let _g = ROOT_LOCK.lock().unwrap_or_else(|p| p.into_inner());
    let root = temp_root("testcases");
    set_config_root_for_test(Some(root.clone()));

    let input = |name: &str, kind: &str, value: Option<Value>| tc::CaseInput {
        id: None,
        name: name.into(),
        description: None,
        rule_set: None,
        throttle: None,
        window_ms: None,
        script_id: None,
        clear_before: None,
        archive_on_failure: None,
        vars: None,
        var_sets: None,
        assertions: vec![tc::Assertion {
            kind: kind.into(),
            url: None,
            method: None,
            second_url: None,
            value,
            label: None,
        }],
    };

    assert!(tc::save(input("", "url_present", None)).is_err(), "name required");
    assert!(tc::save(input("x", "nope", None)).is_err(), "unknown kind");
    assert!(
        tc::save(input("x", "status_is", None)).is_err(),
        "status_is needs a value"
    );
    let mut short_window = input("x", "url_present", None);
    short_window.window_ms = Some(100);
    assert!(tc::save(short_window).is_err(), "window below minimum");
    let mut no_assertions = input("x", "url_present", None);
    no_assertions.assertions.clear();
    assert!(tc::save(no_assertions).is_err(), "assertions required");

    let saved = tc::save(input("登录可用", "no_server_errors", None)).expect("save case");
    assert!(saved.id.starts_with("tc_"));
    assert_eq!(saved.window_ms, 10_000);
    assert_eq!(tc::list().unwrap().len(), 1);

    let mut upd = input("登录可用 v2", "url_present", None);
    upd.id = Some(saved.id.clone());
    let saved2 = tc::save(upd).expect("update case");
    assert_eq!(saved2.id, saved.id);
    assert_eq!(saved2.name, "登录可用 v2");
    assert_eq!(tc::list().unwrap().len(), 1, "update must not insert a second row");

    assert!(tc::delete(&saved.id).unwrap()["removed"] == true);
    assert_eq!(tc::list().unwrap().len(), 0);
    // 断言种类清单。原来这里只断言了数量（9），后来新增 count_equals /
    // order_before / json_path 三种却没改数字，门禁一直红着。改成逐个断言
    // 存在 —— 种类清单才是这份数据真正要守的东西。
    let kinds: Vec<String> = tc::kinds()["kinds"]
        .as_array()
        .unwrap()
        .iter()
        .map(|k| k["kind"].as_str().unwrap_or_default().to_string())
        .collect();
    for k in [
        "status_is",
        "no_server_errors",
        "no_request_failures",
        "url_present",
        "url_absent",
        "body_contains",
        "max_duration_ms",
        "min_requests",
        "max_requests",
        "count_equals",
        "order_before",
        "json_path",
    ] {
        assert!(kinds.iter().any(|x| x == k), "缺少断言种类 {k}：{kinds:?}");
    }

    set_config_root_for_test(None);
    let _ = fs::remove_dir_all(&root);
}

/// 抓包搜索的过滤语义：状态码语法、域名、mime、体积、耗时与全文（AND 项）。
#[test]
fn packet_search_filters_match_semantics() {
    use forxybrowser_lib::packet_capture::{PacketQuery, PacketRecord};

    let mk = |body: &str| -> PacketRecord {
        serde_json::from_value(json!({
            "id": "p1",
            "profile_id": "prof",
            "ts": "2026-09-16T08:00:00.000Z",
            "url": "https://api.example.com/v1/login?uid=1",
            "method": "POST",
            "type": "XHR",
            "status": 500,
            "mime_type": "application/json",
            "request_headers": { "content-type": "application/json" },
            "post_data": "{\"user\":\"u\",\"sign\":\"abc\"}",
            "response_headers": { "server": "nginx" },
            "body_text": body,
            "body_truncated": false,
            "duration_ms": 1500
        }))
        .expect("record")
    };
    let r = mk("{\"error\":\"boom\"}");
    let with = |f: &dyn Fn(&mut PacketQuery)| -> bool {
        let mut q = PacketQuery::default();
        f(&mut q);
        forxybrowser_lib::packet_capture::record_matches(&r, &q)
    };

    // 全文：POST body、响应体、响应头都能命中；多个词 AND
    assert!(with(&|q| q.q = Some("sign".into())));
    assert!(with(&|q| q.q = Some("boom".into())));
    assert!(with(&|q| q.q = Some("nginx".into())));
    assert!(with(&|q| q.q = Some("nginx BOOM".into())), "terms AND together");
    assert!(!with(&|q| q.q = Some("nginx zzz".into())));
    assert!(!with(&|q| q.q = Some("不存在".into())));

    // 状态码语法
    assert!(with(&|q| q.status = Some("error".into())));
    assert!(with(&|q| q.status = Some("5xx".into())));
    assert!(with(&|q| q.status = Some(">=400".into())));
    assert!(with(&|q| q.status = Some("500".into())));
    assert!(!with(&|q| q.status = Some("4xx".into())));
    assert!(!with(&|q| q.status = Some("200".into())));

    // 域名 / mime / 体积 / 耗时 / 方法
    assert!(with(&|q| q.domain = Some("api.example.com".into())));
    assert!(!with(&|q| q.domain = Some("other.com".into())));
    assert!(with(&|q| q.mime = Some("json".into())));
    assert!(!with(&|q| q.mime = Some("html".into())));
    assert!(with(&|q| q.min_size = Some(10)));
    assert!(!with(&|q| q.min_size = Some(100)));
    assert!(with(&|q| q.slower_than = Some(1000)));
    assert!(!with(&|q| q.slower_than = Some(2000)));
    assert!(with(&|q| q.method = Some("post".into())));
    assert!(!with(&|q| q.method = Some("GET".into())));
}

// ======================= P0 数据面：PacketStore / observe =======================

/// 造一条抓包记录的 JSON（形状与落盘一致）。除 `seq` 外所有字段都要给全：
/// 只有 `seq` 带 `#[serde(default)]`，其余 `Option` 字段缺 key 会直接反序列化失败。
fn pkt_value(
    id: &str,
    url: &str,
    method: &str,
    status: Option<u16>,
    error: Option<&str>,
    body: Option<&str>,
) -> Value {
    json!({
        "id": id,
        "profile_id": "prof",
        "ts": "2026-09-16T08:00:00.000Z",
        "url": url,
        "method": method,
        "type": "XHR",
        "status": status,
        "mime_type": "application/json",
        "request_headers": {},
        "post_data": null,
        "response_headers": {},
        "body_text": body,
        "response_body_b64": null,
        "body_truncated": false,
        "error": error,
        "encoded_data_length": null,
    })
}

/// `seq` 由 store 统一发号（传入值被忽略），`get` 走 by_id 索引，且 `clear`
/// 不回退 seq —— 保证 seq 在 profile 生命周期内单调，旧 id 不会"复活"。
#[test]
fn packet_store_seq_is_monotonic_and_get_is_indexed() {
    use forxybrowser_lib::packet_store::{PacketRecord, PacketStore};

    let mk = |id: &str| -> PacketRecord {
        serde_json::from_value(pkt_value(
            id,
            &format!("https://api.example.com/{id}"),
            "GET",
            Some(200),
            None,
            None,
        ))
        .unwrap()
    };

    let mut s = PacketStore::new();
    assert!(s.is_empty());
    for id in ["a", "b", "c"] {
        s.insert(mk(id));
    }
    assert_eq!(s.len(), 3);
    assert_eq!(s.iter().map(|r| r.seq).collect::<Vec<_>>(), vec![1, 2, 3]);
    assert_eq!(s.iter_rev().map(|r| r.seq).collect::<Vec<_>>(), vec![3, 2, 1]);

    // by_id 索引：命中给出记录，未命中直接 None（不需要扫全表）
    assert_eq!(s.get("a").map(|r| r.seq), Some(1));
    assert_eq!(s.get("c").map(|r| r.seq), Some(3));
    assert!(s.get("missing").is_none());

    // clear 不动 next_seq
    s.clear();
    assert!(s.is_empty() && s.get("a").is_none());
    assert_eq!(s.next_seq(), 3);
    s.insert(mk("d"));
    assert_eq!(s.get("d").map(|r| r.seq), Some(4));
}

/// 索引要同时满足两件事：**结果与全扫逐条一致**（超集，绝不漏），以及
/// **候选集真的被压小**（`scanned` 远小于总条数，且凑够 limit 立刻停）。
#[test]
fn packet_store_query_uses_index_and_terminates_early() {
    use forxybrowser_lib::packet_capture::{record_matches, PacketQuery};
    use forxybrowser_lib::packet_store::{PacketRecord, PacketStore};

    let mk = |i: usize| -> PacketRecord {
        let status = match i % 5 {
            0 => Some(200u16),
            1 => Some(301),
            2 => Some(404),
            3 => Some(500),
            _ => None,
        };
        let error = if i % 11 == 0 { Some("net::ERR_FAILED") } else { None };
        let method = if i % 20 == 0 { "POST" } else { "GET" };
        serde_json::from_value(pkt_value(
            &format!("r{i}"),
            &format!("https://api.example.com/v1/item/{i}"),
            method,
            status,
            error,
            Some(&format!("{{\"i\":{i}}}")),
        ))
        .unwrap()
    };
    let mut s = PacketStore::new();
    for i in 0..200 {
        s.insert(mk(i));
    }

    // (1) 方法索引：POST 只有 10 条候选，limit=3 → 扫 3 条就够，多扫的那 1 条是
    // `has_more` 的探测成本（limit + 1 探测法，见 `QueryOutcome::has_more`）。
    let q = PacketQuery {
        limit: Some(3),
        method: Some("post".into()),
        ..Default::default()
    };
    let out = s.query(&q, |r| record_matches(r, &q));
    assert_eq!(out.rows.len(), 3);
    assert_eq!(out.scanned, 4, "索引把候选集压到 10 条；3 条 + 1 条探测 = 4");
    assert!(out.has_more, "POST 有 10 条候选，3 条一页后面还有");
    assert_eq!(
        out.rows.iter().map(|r| r.id.as_str()).collect::<Vec<_>>(),
        vec!["r180", "r160", "r140"]
    );
    assert_eq!(out.next_cursor, Some(out.rows.last().unwrap().seq));

    // (2) 状态码索引：5xx 候选就是那 40 条
    let q5 = PacketQuery {
        status: Some("5xx".into()),
        ..Default::default()
    };
    let out5 = s.query(&q5, |r| record_matches(r, &q5));
    assert!(out5.rows.iter().all(|r| r.status == Some(500)));
    assert_eq!(out5.rows.len(), 40);
    assert_eq!(out5.scanned, out5.rows.len(), "5xx 桶即候选集，一条不漏也不多扫");

    // (3) 两个索引求交：POST 全是 200，5xx 全是 GET → 交集为空，一个谓词都不用跑
    let qboth = PacketQuery {
        status: Some("5xx".into()),
        method: Some("POST".into()),
        ..Default::default()
    };
    let outboth = s.query(&qboth, |r| record_matches(r, &qboth));
    assert!(outboth.rows.is_empty());
    assert_eq!(outboth.scanned, 0, "候选集交集为空 → 不该再跑任何谓词");

    // (4) 无索引条件（全文）退化为全扫，但凑够 limit 必须立刻停（+1 探测）
    let qq = PacketQuery {
        limit: Some(5),
        q: Some("api.example.com".into()),
        ..Default::default()
    };
    let outq = s.query(&qq, |r| record_matches(r, &qq));
    assert_eq!(outq.rows.len(), 5);
    assert_eq!(outq.scanned, 6, "全扫路径也必须提前终止（5 条 + 1 条探测）");
    assert!(outq.has_more);

    // (5) 最硬的一条：索引只准"多给候选"，结果必须与暴力全扫逐条一致。
    // 游标维度一起进暴力对照 —— 游标是**排他**的（`seq < before_seq`），
    // 边界最容易写成 <= 或漏一条，所以专门在 `before = 某条的 seq` 上取值。
    let brute = |q: &PacketQuery| -> Vec<String> {
        let mut v: Vec<String> = s
            .iter_rev()
            .filter(|r| r.seq < q.before_seq.unwrap_or(u64::MAX))
            .filter(|r| record_matches(r, q))
            .map(|r| r.id.clone())
            .collect();
        if let Some(l) = q.limit {
            v.truncate(l);
        }
        v
    };
    let statuses = [
        "", "error", "1xx", "2xx", "3xx", "4xx", "5xx", "0xx", "6xx", "5XX", ">=100", ">=400",
        ">=599", ">=999", ">500", "<500", "<300", "<101", "<50", "200", "404", "500", "999", "0",
        "abc",
    ];
    for status in statuses {
        for method in [None, Some("GET"), Some("post"), Some("DELETE")] {
            for (limit, before) in [
                (None, None),
                (Some(7), None),
                (Some(7), Some(200)), // 第 200 条的 seq（= 最新一条）
                (Some(7), Some(150)), // 游标落在中间
                (Some(7), Some(1)),   // 游标 = 最旧一条的 seq → 必空
            ] {
                let q = PacketQuery {
                    limit,
                    before_seq: before,
                    status: Some(status.to_string()),
                    method: method.map(str::to_string),
                    ..Default::default()
                };
                let got: Vec<String> = s
                    .query(&q, |r| record_matches(r, &q))
                    .rows
                    .iter()
                    .map(|r| r.id.clone())
                    .collect();
                assert_eq!(
                    got,
                    brute(&q),
                    "status={status:?} method={method:?} limit={limit:?} before={before:?}"
                );
            }
        }
    }
}

/// P1-γ：seq 游标分页必须**不重不漏**，且「翻到底」与「游标被逐出」是两种
/// 不同的状态（`has_more=false` vs `stale=true`），客户端据此给不同提示。
#[test]
fn packet_cursor_pages_without_gaps_or_duplicates() {
    use forxybrowser_lib::packet_capture::{record_matches, PacketQuery};
    use forxybrowser_lib::packet_store::{MemoryBudget, PacketRecord, PacketStore};

    let mk = |i: usize| -> PacketRecord {
        serde_json::from_value(pkt_value(
            &format!("r{i}"),
            &format!("https://api.example.com/v1/item/{i}"),
            if i % 3 == 0 { "POST" } else { "GET" },
            Some(200),
            None,
            Some(&format!("{{\"i\":{i}}}")),
        ))
        .unwrap()
    };
    let mut s = PacketStore::new();
    for i in 0..25 {
        s.insert(mk(i));
    }
    // 25 条 → seq 1..25；列表方向是"新→旧"，所以全量基线的第一条是 r24。
    let ids_of = |rows: &[&PacketRecord]| -> Vec<String> {
        rows.iter().map(|r| r.id.clone()).collect()
    };
    let all_q = PacketQuery::default();
    let all = ids_of(&s.query(&all_q, |r| record_matches(r, &all_q)).rows);
    assert_eq!(all.len(), 25);
    assert_eq!(all[0], "r24");
    assert_eq!(all[24], "r0");

    // 每页 7 条翻到底：拼接结果必须与全量**逐条一致**（不重不漏）
    let mut got: Vec<String> = Vec::new();
    let mut cursor: Option<u64> = None;
    let mut pages = 0;
    // 循环体一定先赋值再可能 break，所以这里不写初始值（写了必是死赋值）。
    let mut last_has_more;
    loop {
        pages += 1;
        assert!(pages < 20, "分页不收敛");
        let q = PacketQuery {
            limit: Some(7),
            before_seq: cursor,
            ..Default::default()
        };
        let out = s.query(&q, |r| record_matches(r, &q));
        assert!(out.rows.len() <= 7);
        assert!(!out.stale, "没有任何逐出，游标不该过期");
        last_has_more = out.has_more;
        // 硬约束：有更多 ⟺ 给游标。本页为空、或到底了都是 None。
        assert_eq!(out.next_cursor.is_some(), out.has_more);
        if out.rows.is_empty() {
            assert!(out.next_cursor.is_none(), "空页不给游标");
            break;
        }
        if out.has_more {
            // 本页最旧那条的 seq 就是下一页游标
            assert_eq!(out.next_cursor, Some(out.rows.last().unwrap().seq));
        }
        cursor = out.next_cursor;
        got.extend(ids_of(&out.rows));
        if !out.has_more {
            break;
        }
    }
    assert_eq!(pages, 4, "25 条 / 每页 7 条 = 4 页（7+7+7+4）");
    assert!(!last_has_more, "最后一页必须明确报「没有更多」");
    assert_eq!(got, all, "分页拼接必须与全量逐条一致");

    // 翻到真正的末尾之后再要一页：空结果、没有更多、且**不是** stale
    let q_end = PacketQuery {
        limit: Some(7),
        before_seq: Some(1), // 最旧一条 r0 的 seq
        ..Default::default()
    };
    let end = s.query(&q_end, |r| record_matches(r, &q_end));
    assert!(end.rows.is_empty());
    assert!(!end.has_more);
    assert!(end.next_cursor.is_none(), "空页不给游标");
    assert!(!end.stale, "「翻完了」和「游标被逐出」不能混为一谈");

    // 分页期间又来新包：游标是 seq 而不是 offset，所以第二页**一条都不会错位**。
    // （换成 offset=7 的话，新包会把窗口整体推后 → 第 8..14 条被跳过。）
    let q1 = PacketQuery {
        limit: Some(7),
        ..Default::default()
    };
    let page1 = s.query(&q1, |r| record_matches(r, &q1));
    let c1 = page1.next_cursor.expect("第一页有游标");
    assert!(page1.has_more);
    for i in 25..28 {
        s.insert(mk(i)); // 3 条新包，seq 26..28
    }
    let q2 = PacketQuery {
        limit: Some(7),
        before_seq: Some(c1),
        ..Default::default()
    };
    let page2 = s.query(&q2, |r| record_matches(r, &q2));
    assert_eq!(
        ids_of(&page2.rows),
        vec!["r17", "r16", "r15", "r14", "r13", "r12", "r11"],
        "新到的包只应出现在更前面，不能挤掉第二页的内容"
    );

    // 逐出把游标那条吃掉：空结果 + `stale=true`（客户端该提示「更早的记录已被逐出」）
    let mut tiny = PacketStore::with_budget(MemoryBudget {
        max_records: 10,
        max_total_bytes: usize::MAX,
    });
    for i in 0..10 {
        tiny.insert(mk(i)); // seq 1..10
    }
    let t1 = tiny.query(&q1, |r| record_matches(r, &q1));
    let tc = t1.next_cursor.expect("有游标");
    assert!(t1.has_more);
    for i in 10..20 {
        tiny.insert(mk(i)); // seq 11..20，最旧的 10 条被预算逐出
    }
    assert_eq!(tiny.oldest_seq(), Some(11));
    assert_eq!(tiny.evicted(), 10);
    let t2 = tiny.query(
        &PacketQuery {
            limit: Some(7),
            before_seq: Some(tc),
            ..Default::default()
        },
        |r| record_matches(r, &q1),
    );
    assert!(t2.rows.is_empty(), "游标之前的数据已被逐出");
    assert!(!t2.has_more);
    assert!(t2.stale, "游标指向的记录已不在缓冲里 → 必须标记 stale");
}

/// 逐出必须同时收拾主存储与全部索引：不能留下"幽灵记录"（by_id 指向已删 seq）
/// 或悬挂 seq（方法/状态桶里混进已删条目）。
#[test]
fn packet_store_eviction_keeps_indexes_consistent() {
    use forxybrowser_lib::packet_capture::{record_matches, PacketQuery};
    use forxybrowser_lib::packet_store::{MemoryBudget, PacketRecord, PacketStore};

    let mk = |id: &str, method: &str| -> PacketRecord {
        serde_json::from_value(pkt_value(
            id,
            &format!("https://api.example.com/{id}"),
            method,
            Some(200),
            None,
            None,
        ))
        .unwrap()
    };

    let mut single = PacketStore::new();
    single.insert(mk("r0", "POST"));
    let per_record = single.bytes();

    let budget = MemoryBudget {
        max_records: 5,
        max_total_bytes: usize::MAX,
    };
    let mut s = PacketStore::with_budget(budget);
    for i in 0..10 {
        s.insert(mk(&format!("r{i}"), if i % 2 == 0 { "POST" } else { "GET" }));
    }
    assert_eq!(s.len(), 5, "预算 5 条：最旧的 5 条必须被逐出");
    assert_eq!(s.evicted(), 5);
    assert_eq!(s.bytes(), per_record * 5, "字节账必须跟着逐出一起减");

    for i in 0..5 {
        assert!(s.get(&format!("r{i}")).is_none(), "r{i} 应已逐出（by_id 不能留幽灵）");
    }
    for i in 5..10 {
        assert!(s.get(&format!("r{i}")).is_some(), "r{i} 应还在");
    }

    // 方法索引里不能有悬挂 seq：POST 桶只剩 r6 / r8
    let q = PacketQuery {
        method: Some("POST".into()),
        ..Default::default()
    };
    let out = s.query(&q, |r| record_matches(r, &q));
    assert_eq!(
        out.rows.iter().map(|r| r.id.as_str()).collect::<Vec<_>>(),
        vec!["r8", "r6"]
    );
    assert_eq!(out.scanned, 2, "候选集里不能混进已被逐出的 seq");

    // 同 id 重插（HAR 导入很常见）后旧条目被逐出：by_id 必须仍指向存活的那条
    let mut dup = PacketStore::with_budget(MemoryBudget {
        max_records: 1,
        ..budget
    });
    dup.insert(mk("dup", "GET"));
    dup.insert(mk("dup", "POST"));
    assert_eq!(dup.len(), 1);
    let live = dup.get("dup").expect("by_id 必须仍指向存活的那条");
    assert_eq!(live.method, "POST");

    // 「不限制」口径（buffer_size = 0）一条都不逐
    let mut unlimited = PacketStore::with_budget(MemoryBudget::UNLIMITED);
    for i in 0..300 {
        unlimited.insert(mk(&format!("u{i}"), "GET"));
    }
    assert_eq!(unlimited.len(), 300);
    assert_eq!(unlimited.evicted(), 0);
    assert_eq!(MemoryBudget::UNLIMITED.max_records, usize::MAX);
    assert_eq!(PacketStore::new().budget().max_records, 20_000);
}

/// `observe()`：摘要 + 响应体一次取齐，最新在前、按 limit 只截最新的 N 条，
/// 且摘要顺序与 `list()` 完全一致（两条读路径不能漂移）。
#[test]
fn observe_snapshot_is_newest_first_and_bounded() {
    use forxybrowser_lib::packet_capture as pc;

    let pid = format!("prof-observe-{}", uuid::Uuid::new_v4().simple());
    let entries: Vec<Value> = (1..=4)
        .map(|i| {
            json!({
                "startedDateTime": format!("2026-09-16T08:00:0{i}.000Z"),
                "time": 100 + i,
                "request": {
                    "url": format!("https://api.example.com/v1/item/{i}"),
                    "method": "GET",
                    "headers": [],
                },
                "response": {
                    "status": 200,
                    "headers": [],
                    "content": { "mimeType": "application/json", "text": format!("{{\"n\":{i}}}") },
                },
            })
        })
        .collect();
    let imp = pc::import_har(&pid, &json!({ "log": { "entries": entries } })).expect("import har");
    assert_eq!(imp["imported"], 4);

    let urls_of = |v: &Value| -> Vec<String> {
        v["packets"]
            .as_array()
            .unwrap()
            .iter()
            .map(|p| p["url"].as_str().unwrap().to_string())
            .collect()
    };

    let (snap, bodies) = pc::observe(&pid, 0);
    assert_eq!(snap["count"], 4);
    assert_eq!(bodies.len(), 4, "4 条都带响应体");
    let listed = pc::list(&pid, None, None, None, None, None);
    assert_eq!(
        snap["packets"]
            .as_array()
            .unwrap()
            .iter()
            .map(|p| p["id"].as_str().unwrap().to_string())
            .collect::<Vec<_>>(),
        listed["packets"]
            .as_array()
            .unwrap()
            .iter()
            .map(|p| p["id"].as_str().unwrap().to_string())
            .collect::<Vec<_>>(),
        "observe 与 list 必须给出同一批、同一顺序的摘要"
    );
    assert_eq!(
        urls_of(&snap),
        vec![
            "https://api.example.com/v1/item/4",
            "https://api.example.com/v1/item/3",
            "https://api.example.com/v1/item/2",
            "https://api.example.com/v1/item/1",
        ],
        "最新在前"
    );

    // limit 截的是"最新的 N 条"，响应体一一对应
    let (tail, tail_bodies) = pc::observe(&pid, 2);
    assert_eq!(tail["count"], 2);
    assert_eq!(tail_bodies.len(), 2);
    assert_eq!(
        urls_of(&tail),
        vec![
            "https://api.example.com/v1/item/4",
            "https://api.example.com/v1/item/3",
        ]
    );
    let newest = tail["packets"][0]["id"].as_str().unwrap();
    assert_eq!(tail_bodies.get(newest).map(String::as_str), Some("{\"n\":4}"));

    // 从未抓过包的 profile：空快照，不 panic
    let (empty, empty_bodies) = pc::observe("prof-observe-never-seen", 10);
    assert_eq!(empty["count"], 0);
    assert!(empty_bodies.is_empty());
}

/// 老数据没有 `seq`（`serde(default)` 读成 0），归档装载路径必须重新发号 ——
/// 否则陈旧/重复的 seq 会直接互相当主键覆盖。
#[test]
fn packet_store_backfills_seq_for_legacy_records() {
    use forxybrowser_lib::packet_store::{PacketRecord, PacketStore};

    let legacy = pkt_value("old-1", "https://api.example.com/old", "GET", Some(200), None, None);
    let rec: PacketRecord = serde_json::from_value(legacy).unwrap();
    assert_eq!(rec.seq, 0, "缺 seq 的旧记录读成 0");

    let stale = |id: &str, seq: u64| -> PacketRecord {
        let mut v = pkt_value(
            id,
            &format!("https://api.example.com/{id}"),
            "GET",
            Some(200),
            None,
            None,
        );
        v["seq"] = json!(seq);
        serde_json::from_value(v).unwrap()
    };

    let mut s = PacketStore::new();
    s.replace_all(vec![stale("a", 0), stale("b", 42), stale("c", 42)]);
    assert_eq!(
        s.iter().map(|r| r.seq).collect::<Vec<_>>(),
        vec![1, 2, 3],
        "重复的 seq 必须被重新发号，否则 b/c 会互相覆盖"
    );
    assert_eq!(s.len(), 3);
    assert_eq!(s.get("c").map(|r| r.seq), Some(3));

    // replace_all 整体替换（含索引），不留上一批的残留
    s.replace_all(vec![stale("z", 7)]);
    assert_eq!(s.len(), 1);
    assert!(s.get("a").is_none() && s.get("c").is_none());
    assert_eq!(s.get("z").map(|r| r.seq), Some(4), "seq 不因替换而回退");
}

/// 造一帧（JSON 形状与落盘一致）。只有 `opcode` / `target_*` 是可缺省的。
/// `payload` 参与 id，调用方给不同的 payload 就能得到不同的 id。
fn frame_value(ws_id: &str, url: &str, direction: &str, kind: &str, payload: &str) -> Value {
    json!({
        "id": format!("f-{ws_id}-{payload}"),
        "ts": "2026-09-16T08:00:00.000Z",
        "ws_id": ws_id,
        "url": url,
        "direction": direction,
        "kind": kind,
        "payload": payload,
        "len": payload.len(),
        "truncated": false,
    })
}

/// P1-γ：帧的"加载更早"游标。帧按旧→新返回、`limit` 截的是**最新**的 N 条，
/// 所以游标取本页**最旧**那一帧 —— 翻页方向与抓包列表相反，两个边界都要钉住。
#[test]
fn frame_cursor_pages_older_frames_and_flags_eviction() {
    use forxybrowser_lib::packet_store::{FrameQuery, FrameStore, WsFrame};

    let mk = |i: usize| -> WsFrame {
        serde_json::from_value(frame_value(
            "w1",
            "wss://a.example.com/s",
            "recv",
            "text",
            &format!("m{i}"),
        ))
        .unwrap()
    };
    let q = |limit: usize, before: Option<u64>| FrameQuery {
        limit: Some(limit),
        before_seq: before,
        ws_id: Some("w1".into()),
        ..Default::default()
    };
    let ids = |o: &forxybrowser_lib::packet_store::FrameOutcome| -> Vec<String> {
        o.rows.iter().map(|f| f.id.clone()).collect()
    };

    let mut s = FrameStore::new(500);
    for i in 0..10 {
        s.insert(mk(i)); // seq 1..10
    }
    // 每页 4 帧，从最新往旧翻
    let p1 = s.query(&q(4, None), |f| f.ws_id == "w1");
    assert_eq!(ids(&p1), vec!["f-w1-m6", "f-w1-m7", "f-w1-m8", "f-w1-m9"]);
    assert_eq!(p1.total, 10, "窗口内忽略 limit 的命中数");
    assert!(p1.has_more);
    // 帧的 seq 按插入顺序 1..10，本页最旧是 m6 → 游标 7（行里不带 seq，
    // 游标只在返回体里出现一次）
    assert_eq!(p1.next_cursor, Some(7), "游标 = 本页最旧那一帧的 seq");

    let p2 = s.query(&q(4, p1.next_cursor), |f| f.ws_id == "w1");
    assert_eq!(ids(&p2), vec!["f-w1-m2", "f-w1-m3", "f-w1-m4", "f-w1-m5"]);
    assert_eq!(p2.total, 6, "窗口缩小到 m0..m5");
    assert!(p2.has_more);
    assert!(!p2.stale);

    let p3 = s.query(&q(4, p2.next_cursor), |f| f.ws_id == "w1");
    assert_eq!(ids(&p3), vec!["f-w1-m0", "f-w1-m1"]);
    assert_eq!(p3.total, 2);
    assert!(!p3.has_more);
    assert!(p3.next_cursor.is_none(), "到底了就不给游标");

    // 游标那条被逐出：空结果 + stale（不是"没有更早的了"）
    let mut t = FrameStore::new(5);
    for i in 0..5 {
        t.insert(mk(i)); // seq 1..5
    }
    let first = t.query(&q(2, None), |f| f.ws_id == "w1");
    let cursor = first.next_cursor.expect("有更早的帧 → 给游标");
    assert!(first.has_more);
    for i in 5..10 {
        t.insert(mk(i)); // seq 6..10，把 1..5 挤掉
    }
    assert_eq!(t.oldest_seq(), Some(6));
    assert_eq!(t.evicted(), 5);
    let gone = t.query(&q(2, Some(cursor)), |f| f.ws_id == "w1");
    assert!(gone.rows.is_empty(), "游标之前的帧已被上限逐出");
    assert!(!gone.has_more);
    assert!(gone.stale, "游标那一帧没了 → 必须标记 stale");
}

/// 帧存储：`by_ws_id` 索引、上限逐出（含索引同步）、查询的 limit/total/scanned 语义。
#[test]
fn frame_store_by_ws_id_index_eviction_and_query() {
    use forxybrowser_lib::packet_store::{FrameQuery, FrameStore, WsFrame};

    let mk = |i: usize| -> WsFrame {
        let ws = if i < 4 { "w1" } else { "w2" };
        let dir = if i % 2 == 0 { "send" } else { "recv" };
        serde_json::from_value(frame_value(
            ws,
            "wss://api.example.com/socket",
            dir,
            "text",
            &format!("m{i}"),
        ))
        .unwrap()
    };
    let q = |limit: Option<usize>, ws_id: Option<&str>, direction: Option<&str>| FrameQuery {
        limit,
        ws_id: ws_id.map(str::to_string),
        direction: direction.map(str::to_string),
        ..Default::default()
    };

    // 查询语义：rows 升序、total 是忽略 limit 的命中数、scanned 证明索引生效
    let mut s = FrameStore::new(100);
    for i in 0..6 {
        s.insert(mk(i));
    }
    assert_eq!(s.len(), 6);

    // 按连接筛：候选集 = 该连接的 4 条，不再全表扫
    let out = s.query(&q(None, Some("w1"), None), |x| x.ws_id == "w1");
    assert_eq!(out.total, 4);
    assert_eq!(out.rows.len(), 4);
    assert_eq!(out.scanned, 4, "索引把候选集压到 w1 的 4 条");
    assert_eq!(
        out.rows.iter().map(|x| x.id.as_str()).collect::<Vec<_>>(),
        vec!["f-w1-m0", "f-w1-m1", "f-w1-m2", "f-w1-m3"],
        "rows 按升序（最旧在前）"
    );

    // limit 截的是**最新的** N 条，但 rows 仍按升序给；total 不受 limit 影响
    let out2 = s.query(&q(Some(2), Some("w1"), None), |x| x.ws_id == "w1");
    assert_eq!(out2.rows.len(), 2);
    assert_eq!(out2.total, 4, "total 必须忽略 limit");
    assert_eq!(out2.rows[0].id, "f-w1-m2");
    assert_eq!(out2.rows[1].id, "f-w1-m3");
    // 这一页之外还有 2 条更旧的 → has_more，游标 = 本页最旧那一帧（w1 的 seq 1..4
    // 里，本页是 m2/m3 → 游标 3）
    assert!(out2.has_more);
    assert_eq!(out2.next_cursor, Some(3));

    // 无 ws_id、无其他条件 → total 直接用 len，并且能提前终止
    let out3 = s.query(&q(Some(2), None, None), |_| true);
    assert_eq!(out3.total, 6);
    assert_eq!(out3.rows.len(), 2);
    assert_eq!(out3.scanned, 2, "无过滤 + limit 2 → 只扫 2 条");
    assert_eq!(out3.rows[0].id, "f-w2-m4");
    assert_eq!(out3.rows[1].id, "f-w2-m5");

    // 有额外过滤条件（direction）时不能免计数：要扫完才能给出准确的 total
    let out4 = s.query(&q(None, None, Some("send")), |x| x.direction == "send");
    assert_eq!(out4.total, 3);
    assert_eq!(out4.rows.len(), 3);
    assert_eq!(out4.scanned, 6, "有过滤条件时必须扫全量才能算 total");

    // 未知 ws_id：空集，不 panic
    let miss = s.query(&q(None, Some("nope"), None), |_| true);
    assert_eq!(miss.total, 0);
    assert!(miss.rows.is_empty());
    assert!(!miss.has_more);
    assert!(miss.next_cursor.is_none());

    // 逐出：上限 2 条，最旧的被丢，by_ws_id 里不能留悬挂 seq
    let mut e = FrameStore::new(2);
    for i in 0..5 {
        let ws = if i < 2 { "wa" } else { "wb" };
        e.insert(
            serde_json::from_value(frame_value(ws, "wss://api.example.com/s", "send", "text", &format!("e{i}")))
                .unwrap(),
        );
    }
    assert_eq!(e.len(), 2);
    assert_eq!(e.evicted(), 3);
    assert_eq!(e.by_ws("wa").count(), 0, "wa 的两帧都被逐出，索引不能留悬挂 seq");
    assert_eq!(e.by_ws("wb").count(), 2);
    // set_cap 立即生效
    assert_eq!(e.set_cap(1), 1);
    assert_eq!(e.len(), 1);
    assert_eq!(e.evicted(), 4);
    // 归档装载路径整体替换
    e.replace_all(vec![serde_json::from_value(frame_value(
        "wc",
        "wss://api.example.com/s",
        "recv",
        "text",
        "z",
    ))
    .unwrap()]);
    assert_eq!(e.len(), 1);
    assert_eq!(e.by_ws("wc").count(), 1);
    assert_eq!(e.by_ws("wb").count(), 0);
}

/// 长驻 sink：一次 open 长期持有，行先攒在缓冲里，flush 才落盘；再次 open 是追加。
#[test]
fn jsonl_sink_buffers_and_flushes_on_one_handle() {
    use forxybrowser_lib::packet_store::JsonlSink;

    let dir = std::env::temp_dir().join(format!("forxy-sink-{}", uuid::Uuid::new_v4().simple()));
    fs::create_dir_all(&dir).unwrap();
    let path = dir.join("packets.jsonl");
    let read = |p: &std::path::Path| std::fs::read_to_string(p).unwrap_or_default();

    let mut sink = JsonlSink::open(&path).expect("open sink");
    for i in 0..3 {
        assert!(sink.append_line(&format!("{{\"i\":{i}}}")));
    }
    assert_eq!(sink.pending_lines(), 3);
    // 关键点：3 行还压在 BufWriter 里，没有一行落到磁盘（旧实现每条都 open+write）
    assert_eq!(read(&path), "", "未 flush 前不应有任何行落盘");

    assert!(sink.flush());
    assert_eq!(sink.pending_lines(), 0);
    assert_eq!(read(&path), "{\"i\":0}\n{\"i\":1}\n{\"i\":2}\n");

    // 同一个句柄继续写 → 仍然追加（不会截断）
    sink.append_line("{\"i\":3}");
    sink.flush();
    assert_eq!(read(&path).lines().count(), 4);

    // 重开句柄（模拟 sink 被关闭后重新打开）→ append 模式，旧内容保留
    drop(sink);
    let mut again = JsonlSink::open(&path).expect("reopen");
    // 体积计数必须从文件实际大小续上：从 0 起算会让轮转永远不触发，
    // 文件涨到几 GB 也不动一下（轮转闸门只看 size_bytes）。
    assert_eq!(again.size_bytes(), read(&path).len() as u64);
    let before = again.size_bytes();
    again.append_line("{\"i\":4}");
    assert_eq!(again.size_bytes(), before + 8, "行尾换行也要计入体积");
    again.flush();
    assert_eq!(read(&path).lines().count(), 5);

    let _ = fs::remove_dir_all(&dir);
}

/// P2：WebSocket / SSE 记录在列表与详情里带 `ws_id`（与 `WsFrame::ws_id` 同一
/// 命名空间），帧面板据此按连接精确归属；旧 JSONL 没有该字段也能照常装载
/// （serde default → None，摘要里干脆不输出这个键）。
#[test]
fn packet_summary_carries_ws_id_for_socket_records() {
    use forxybrowser_lib::packet_capture as pc;
    use forxybrowser_lib::packet_capture::PacketQuery;

    // 重指全局 data_root：必须与其他同类测试串行（见 ROOT_LOCK）。
    let _g = ROOT_LOCK.lock().unwrap_or_else(|p| p.into_inner());
    let root = temp_root("ws-id");
    set_data_root(Some(root.clone()));
    fs::create_dir_all(root.join("packets")).unwrap();

    let pid = "prof-ws-id";
    let mut ws = pkt_value("sess-1::ws1", "wss://api.example.com/socket", "GET", Some(101), None, None);
    ws["type"] = json!("WebSocket");
    ws["ws_id"] = json!("ws1");
    let http = pkt_value("sess-1::h1", "https://api.example.com/v1/x", "GET", Some(200), None, None);
    let mut body = String::new();
    for rec in [ws, http] {
        body.push_str(&serde_json::to_string(&rec).unwrap());
        body.push('\n');
    }
    fs::write(root.join("packets").join(format!("{pid}.jsonl")), body).unwrap();

    let r = pc::load_persisted(pid, Some(10)).expect("tail load");
    assert_eq!(r["loaded"], 2);
    let packets = pc::list_query(pid, &PacketQuery::default())["packets"]
        .as_array()
        .unwrap()
        .clone();
    assert_eq!(packets.len(), 2);
    let ws_row = packets.iter().find(|p| p["id"] == "sess-1::ws1").expect("ws row");
    assert_eq!(ws_row["ws_id"], "ws1", "握手记录必须带连接 id");
    assert_eq!(ws_row["type"], "WebSocket");
    let http_row = packets.iter().find(|p| p["id"] == "sess-1::h1").expect("http row");
    assert!(
        http_row.get("ws_id").is_none(),
        "普通请求不输出 ws_id（skip_serializing_if）"
    );
    // 详情同源：get() 里也带 ws_id，前端详情面板可以直接用
    assert_eq!(pc::get(pid, "sess-1::ws1").unwrap()["ws_id"], "ws1");

    set_data_root(None);
    let _ = fs::remove_dir_all(&root);
}

/// P2：`redirectResponse` 到来时，上一跳被收尾成**完整记录**（旧实现在 inflight
/// 上原地覆盖，链从此消失）。字段映射、id 规则与链回溯都收在
/// `redirect_hop_record` 纯函数里，直接构造输入测，不依赖 CDP worker。
#[test]
fn redirect_hops_become_first_class_records() {
    use forxybrowser_lib::packet_capture::{redirect_hop_record, HopSnapshot};

    let snap = HopSnapshot {
        session: "s1",
        request_id: "req7",
        hop_index: 0,
        redirect_of: None,
        key: "s1::req7".into(),
        url: "https://a.example.com/one".into(),
        method: "GET".into(),
        r#type: "Document".into(),
        ts: "2026-09-17T00:00:00.000Z".into(),
        start_ts: Some(100.0),
        resp_ts: Some(100.2),
        request_headers: json!({"cookie": "secret", "accept": "*/*"}),
        post_data: None,
        timing: None,
        protocol: Some("http/1.1".into()),
        remote_ip: Some("1.2.3.4".into()),
        remote_port: Some(443),
        target_id: None,
        target_title: None,
    };
    let rr = json!({
        "status": 302,
        "mimeType": "text/html",
        "headers": {"location": "https://a.example.com/two", "set-cookie": "sid=abc"},
        "timing": {
            "dnsStart": -1.0, "dnsEnd": -1.0, "connectStart": -1.0, "connectEnd": -1.0,
            "sslStart": -1.0, "sslEnd": -1.0, "sendStart": 0.0, "sendEnd": 1.0,
            "receiveHeadersEnd": 20.0
        },
        "protocol": "h2",
    });
    let hop = redirect_hop_record("prof", snap, &rr, Some(100.25), true);
    // id 规则：最终记录保持 `{session}::{requestId}` 不变，hop 记录加 `#r{n}`
    assert_eq!(hop.id, "s1::req7#r0");
    // 请求侧字段来自**上一跳**（p.request 已经是下一跳的了）
    assert_eq!(hop.url, "https://a.example.com/one");
    assert_eq!(hop.method, "GET");
    // 响应侧字段来自 redirectResponse（重定向那一刻的权威快照）
    assert_eq!(hop.status, Some(302));
    assert_eq!(hop.mime_type.as_deref(), Some("text/html"));
    assert_eq!(hop.protocol.as_deref(), Some("h2"));
    assert_eq!(hop.duration_ms, Some(250), "p.timestamp 是上一跳的终点");
    assert_eq!(hop.ttfb_ms, Some(200));
    assert_eq!(hop.timings.as_ref().unwrap()["wait"], 19, "sendEnd→receiveHeadersEnd");
    // 3xx 响应已经交还浏览器，getResponseBody 拿不到 → hop 记录刻意无 body
    assert!(hop.body_text.is_none());
    assert!(hop.response_body_b64.is_none());
    // 脱敏口径与抓包路径一致
    assert_eq!(hop.request_headers["cookie"], "********");
    assert_eq!(hop.response_headers["set-cookie"], "********");
    assert_eq!(hop.request_headers["accept"], "*/*");
    assert_eq!(hop.redirect_of, None, "首跳没有上一跳");
    assert!(hop.ws_id.is_none(), "Document 记录没有连接 id");

    // 两跳链：hop1 接在 hop0 后面 —— 最终记录 → #r1 → #r0，可倒序回溯
    let snap1 = HopSnapshot {
        session: "s1",
        request_id: "req7",
        hop_index: 1,
        redirect_of: Some("s1::req7#r0".into()),
        key: "s1::req7".into(),
        url: "https://a.example.com/two".into(),
        method: "GET".into(),
        r#type: "Document".into(),
        ts: "2026-09-17T00:00:00.250Z".into(),
        start_ts: Some(100.25),
        resp_ts: None,
        request_headers: json!({"accept": "*/*"}),
        post_data: None,
        timing: None,
        protocol: None,
        remote_ip: None,
        remote_port: None,
        target_id: None,
        target_title: None,
    };
    let hop1 = redirect_hop_record("prof", snap1, &rr, Some(100.5), false);
    assert_eq!(hop1.id, "s1::req7#r1");
    assert_eq!(hop1.redirect_of.as_deref(), Some("s1::req7#r0"));
    assert_eq!(hop1.status, Some(302));
    assert_eq!(hop1.request_headers["accept"], "*/*", "redact=false 时原样保留");
}

/// P3：解码器注册表 —— sse / json / msgpack / grpc / base64-text 按 probe 顺序
/// 各接各的格式；没有响应体的记录不命中任何解码器。`decoders()` 的枚举顺序
/// 是对外契约（前端 / MCP 文档依赖）。
#[test]
fn decoder_registry_maps_bodies_to_structured_output() {
    use base64::Engine as _;
    use forxybrowser_lib::packet_decode::{decode_record, decoders};
    use forxybrowser_lib::packet_store::PacketRecord;

    let rec = |over: Value| -> PacketRecord {
        let mut v = pkt_value("p1", "https://api.example.com/thing", "GET", Some(200), None, None);
        if let Some(m) = over.get("mime_type") {
            v["mime_type"] = m.clone();
        }
        if let Some(t) = over.get("body_text") {
            v["body_text"] = t.clone();
        }
        if let Some(b) = over.get("response_body_b64") {
            v["response_body_b64"] = b.clone();
        }
        serde_json::from_value(v).unwrap()
    };
    let b64 = |bytes: &[u8]| base64::engine::general_purpose::STANDARD.encode(bytes);

    // sse：mime 命中；两个事件（data 行可以多行拼接）
    let sse_body = "event: message\nid: 7\ndata: {\"a\": 1}\ndata: more\n\ndata: second\n";
    let out = decode_record(&rec(json!({"mime_type": "text/event-stream", "body_text": sse_body}))).unwrap();
    assert_eq!(out["decoder"], "sse");
    assert_eq!(out["event_count"], 2);
    assert_eq!(out["events"][0]["event"], "message");
    assert_eq!(out["events"][0]["id"], "7");
    assert_eq!(out["events"][0]["data"], "{\"a\": 1}\nmore");
    assert_eq!(out["events"][1]["data"], "second");

    // json：无 mime，body 以 { 开头也能 probe；keys / depth / 类型分布
    let out = decode_record(&rec(json!({"mime_type": null, "body_text": "{\"k\": [1, 2, {\"n\": null}]}"}))).unwrap();
    assert_eq!(out["decoder"], "json");
    assert_eq!(out["keys"], 1);
    assert_eq!(out["depth"], 4);
    assert_eq!(out["types"]["number"], 2);
    assert_eq!(out["types"]["object"], 2);
    assert_eq!(out["types"]["array"], 1);
    assert_eq!(out["types"]["null"], 1);
    assert!(out["pretty"].as_str().unwrap().contains("\"k\""));

    // msgpack：b64 二进制。fixmap { "k": 1 } = 0x81 0xa1 'k' 0x01
    let mp = [0x81u8, 0xa1, 0x6b, 0x01];
    let out = decode_record(&rec(json!({"mime_type": "application/msgpack", "response_body_b64": b64(&mp)}))).unwrap();
    assert_eq!(out["decoder"], "msgpack");
    assert_eq!(out["value"]["k"], 1);

    // grpc：0x00 压缩标志 + 4 字节大端长度 + 5 字节消息体（无 schema 不解字段）
    let gp = [0x00u8, 0, 0, 0, 5, 0x0a, 0x03, 0x61, 0x62, 0x63];
    let out = decode_record(&rec(json!({"mime_type": "application/grpc", "response_body_b64": b64(&gp)}))).unwrap();
    assert_eq!(out["decoder"], "grpc");
    assert_eq!(out["frame_count"], 1);
    assert_eq!(out["frames"][0]["compressed"], false);
    assert_eq!(out["frames"][0]["length"], 5);

    // base64-text：纯文本 b64 兜底
    let out = decode_record(&rec(json!({"mime_type": "text/html", "response_body_b64": b64(b"<html>ok</html>")}))).unwrap();
    assert_eq!(out["decoder"], "base64-text");
    assert_eq!(out["text"], "<html>ok</html>");

    // 无响应体的记录：没有解码器命中
    assert!(decode_record(&rec(json!({"mime_type": null}))).is_none());

    assert_eq!(
        decoders(),
        vec![
            "sse",
            "json",
            "msgpack",
            "grpc",
            "base64-text",
            "jwt",
            "graphql",
            "multipart"
        ],
        "枚举顺序是契约：兜底链的优先级"
    );
}

/// P3：WS text 分片（opcode 0 = continuation）重组进同连接同方向的最后一条
/// text 帧；binary 分片保持独立帧；send 方向的分片绝不挂到 recv 帧上。
/// 吸收决策在 `packet_capture::push_frame`（persist 行保持原样，重组是读时
/// 语义），所以这里直接测 `FrameStore::append_continuation` 本体。
#[test]
fn ws_continuation_reassembles_text_fragments_into_host() {
    use forxybrowser_lib::packet_store::{FrameStore, WsFrame};

    let frame = |kind: &str, opcode: Option<i64>, payload: &str| WsFrame {
        id: String::new(),
        ts: String::new(),
        ws_id: "ws1".into(),
        url: "wss://api.example.com/socket".into(),
        direction: "recv".into(),
        kind: kind.into(),
        opcode,
        payload: payload.into(),
        len: 0,
        truncated: false,
        target_id: None,
        target_title: None,
    };

    let mut st = FrameStore::default();
    st.insert(frame("text", Some(1), "hello "));
    assert!(st.append_continuation("ws1", "recv", "world"), "text 帧可吸收分片");
    assert_eq!(st.len(), 1, "分片被吸收进宿主，不落新帧");
    let host = st.by_ws("ws1").next().unwrap();
    assert_eq!(host.payload, "hello world");
    assert_eq!(host.len, 11);
    assert!(!host.truncated);

    // binary 消息：分片不拼（b64 无法安全按字节对齐拼接）→ 调用方退回独立成帧
    st.insert(frame("binary", Some(2), "AAAA"));
    assert!(!st.append_continuation("ws1", "recv", "BBBB"));
    st.insert(frame("other", Some(0), "BBBB"));
    assert_eq!(st.len(), 3);

    // send 方向的分片只找 send 方向的宿主，绝不跨方向挂错
    let mut send_req = frame("text", Some(1), "req ");
    send_req.direction = "send".into();
    st.insert(send_req);
    let mut frag = frame("other", Some(0), "uation");
    frag.direction = "send".into();
    assert!(!st.append_continuation("ws1", "recv", &frag.payload), "recv 已是 binary 消息");
    assert!(st.append_continuation("ws1", "send", &frag.payload));
    assert_eq!(st.len(), 4);
    let send_host = st
        .by_ws("ws1")
        .find(|f| f.direction == "send" && f.kind == "text")
        .unwrap();
    assert_eq!(send_host.payload, "req uation");

    // 未知的连接：吸收失败，调用方退回独立成帧
    assert!(!st.append_continuation("ws-other", "recv", "x"));
}

/// P4：聚合下沉 —— 全量口径（锁内一次遍历），host/method/type/status 四个
/// 维度；每桶 count/errors/bytes/avg/max；非法 `by` 报错而不是静默回退。
#[test]
fn aggregate_buckets_categorize_by_host_method_type_status() {
    use forxybrowser_lib::packet_capture as pc;

    // 重指全局 data_root：必须与其他同类测试串行（见 ROOT_LOCK）。
    let _g = ROOT_LOCK.lock().unwrap_or_else(|p| p.into_inner());
    let root = temp_root("aggregate");
    set_data_root(Some(root.clone()));
    fs::create_dir_all(root.join("packets")).unwrap();

    let pid = "prof-agg";
    let mk = |id: &str, url: &str, status: Option<u16>, err: Option<&str>, ms: Option<i64>| {
        let mut v = pkt_value(id, url, "GET", status, err, None);
        v["duration_ms"] = json!(ms);
        v["encoded_data_length"] = json!(1000);
        v
    };
    let mut body = String::new();
    for rec in [
        mk("a1", "https://api.example.com/v1/a", Some(200), None, Some(100)),
        mk("a2", "https://api.example.com/v1/b", Some(500), None, Some(300)),
        mk("c1", "https://cdn.example.com/x.js", Some(200), None, Some(50)),
        mk("e1", "https://api.example.com/v1/c", None, Some("net::ERR_ABORTED"), None),
    ] {
        body.push_str(&serde_json::to_string(&rec).unwrap());
        body.push('\n');
    }
    fs::write(root.join("packets").join(format!("{pid}.jsonl")), body).unwrap();
    let r = pc::load_persisted(pid, Some(10)).expect("tail load");
    assert_eq!(r["loaded"], 4);

    // by=host：api.example.com 3 条（含 1 error + 1 个 5xx），cdn 1 条
    let out = pc::aggregate(pid, "host").unwrap();
    assert_eq!(out["by"], "host");
    assert_eq!(out["total"], 4);
    let buckets = out["buckets"].as_array().unwrap();
    assert_eq!(buckets.len(), 2);
    assert_eq!(buckets[0]["key"], "api.example.com", "count 降序");
    assert_eq!(buckets[0]["count"], 3);
    assert_eq!(buckets[0]["errors"], 1);
    assert_eq!(buckets[0]["bytes"], 3000);
    // duration: (100+300)/2 = 200；error 记录无 duration 不计入
    assert_eq!(buckets[0]["avg_ms"], 200);
    assert_eq!(buckets[0]["max_ms"], 300);
    assert_eq!(buckets[1]["key"], "cdn.example.com");
    assert_eq!(buckets[1]["count"], 1);

    // by=status：2xx 两桶合一…… 实际 = 2xx(2) / 5xx(1) / error(1)
    let out = pc::aggregate(pid, "status").unwrap();
    let keys: Vec<&str> = out["buckets"]
        .as_array()
        .unwrap()
        .iter()
        .map(|b| b["key"].as_str().unwrap())
        .collect();
    assert_eq!(keys, vec!["2xx", "5xx", "error"], "count 降序 + key 字典序平局");

    // by=method / by=type：全部落同一桶
    assert_eq!(pc::aggregate(pid, "method").unwrap()["bucket_count"], 1);
    assert_eq!(pc::aggregate(pid, "type").unwrap()["bucket_count"], 1);

    // 非法 by：报错
    assert!(pc::aggregate(pid, "url").is_err());

    // totals：全量合计，与分桶同源但不受 by 影响 —— 会话条用它，列表页的
    // stats 只算当前已加载一页，两者必须能分辨。
    //   4 条：a1(200,100ms) a2(500,300ms) c1(200,50ms) e1(error,无 duration)
    //   problems = e1 + a2 = 2；avg 分母只算有 duration 的 3 条 → 450/3 = 150
    let t = &pc::aggregate(pid, "host").unwrap()["totals"];
    assert_eq!(t["count"], 4);
    assert_eq!(t["errors"], 1, "只有 e1 是 CDP 层面失败");
    assert_eq!(t["problems"], 2, "错误口径 = error 非空 或 status >= 400");
    assert_eq!(t["bytes"], 4000);
    assert_eq!(t["total_ms"], 450);
    assert_eq!(t["timed"], 3);
    assert_eq!(t["avg_ms"], 150, "分母是 timed 而不是 count");
    assert_eq!(t["max_ms"], 300);
    // 换维度 totals 不变（它不分桶）
    assert_eq!(pc::aggregate(pid, "status").unwrap()["totals"]["count"], 4);

    set_data_root(None);
    let _ = fs::remove_dir_all(&root);
}

/// P5：存储层计数器 —— `inserted` 含后来被逐出的（= `len + evicted` 的独立
/// 来源），逐出后索引不漂移。bus / sink 计数在真实 worker / websocket 泵路径
/// 上，不在此覆盖（见 PACKET_STATS 的文档）。
#[test]
fn store_counters_track_inserted_and_evicted() {
    use forxybrowser_lib::packet_store::{FrameStore, MemoryBudget, PacketRecord, PacketStore, WsFrame};

    let rec = |id: &str| -> PacketRecord {
        serde_json::from_value(pkt_value(id, "https://api.example.com/x", "GET", Some(200), None, None)).unwrap()
    };
    let mut st = PacketStore::with_budget(MemoryBudget { max_records: 3, ..MemoryBudget::default() });
    for i in 0..7 {
        st.insert(rec(&format!("p{i}")));
    }
    assert_eq!(st.len(), 3);
    assert_eq!(st.inserted(), 7, "inserted 记总数，含被逐出的");
    assert_eq!(st.evicted(), 4);
    assert_eq!(st.inserted(), st.len() as u64 + st.evicted());

    let frame = |n: &str| WsFrame {
        id: String::new(),
        ts: String::new(),
        ws_id: "ws1".into(),
        url: "wss://api.example.com/s".into(),
        direction: "recv".into(),
        kind: "text".into(),
        opcode: Some(1),
        payload: n.into(),
        len: 0,
        truncated: false,
        target_id: None,
        target_title: None,
    };
    let mut fs = FrameStore::new(10);
    for i in 0..4 {
        fs.insert(frame(&format!("m{i}")));
    }
    assert_eq!(fs.len(), 4);
    assert_eq!(fs.inserted(), 4);
    assert_eq!(fs.evicted(), 0);
}

/// 历史装载：只从 JSONL **尾部**读 N 条（不整文件读入），读回来与实时抓包共用
/// 同一份索引，因此搜索 / get / status 一视同仁。
#[test]
fn tail_load_reads_last_n_records() {
    use forxybrowser_lib::packet_capture as pc;
    use forxybrowser_lib::packet_capture::PacketQuery;

    // 重指全局 data_root：必须与其他同类测试串行（见 ROOT_LOCK）。
    let _g = ROOT_LOCK.lock().unwrap_or_else(|p| p.into_inner());
    let root = temp_root("tailload");
    set_data_root(Some(root.clone()));
    fs::create_dir_all(root.join("packets")).unwrap();

    // 600 行 ≈ 180 KB > 3 个 64 KB 块 → 真正走到「往回按块读 + 丢掉半行」的路径。
    // 顺便：每行都没有 `seq` 字段（老 JSONL 的形状）。
    let pid = "prof-tail-load";
    let mut body = String::new();
    for i in 0..600 {
        let rec = pkt_value(
            &format!("p{i}"),
            &format!("https://api.example.com/v1/item/{i}"),
            if i % 20 == 0 { "POST" } else { "GET" },
            Some(200),
            None,
            Some(&format!("{{\"i\":{i}}}")),
        );
        body.push_str(&serde_json::to_string(&rec).unwrap());
        body.push('\n');
    }
    assert!(body.len() > 64 * 1024 * 2, "文件要跨多个块才测得到块边界");
    fs::write(root.join("packets").join(format!("{pid}.jsonl")), body.clone()).unwrap();
    // 第二份（同样的内容）留给「整文件装载」那一段 —— 因为 `pc::clear` 会连
    // JSONL 一起删掉（这是它既有的语义），不能清空后再回头读同一个文件。
    let pid2 = "prof-tail-load-all";
    fs::write(root.join("packets").join(format!("{pid2}.jsonl")), body).unwrap();

    let ids_of = |v: &Value| -> Vec<String> {
        v["packets"]
            .as_array()
            .unwrap()
            .iter()
            .map(|p| p["id"].as_str().unwrap().to_string())
            .collect()
    };

    // 只装 10 条：必须是尾部（最新）那批，列表口径仍是最新在前
    let r = pc::load_persisted(pid, Some(10)).expect("tail load");
    assert_eq!(r["loaded"], 10);
    assert_eq!(r["in_store"], 10);
    let ids = ids_of(&pc::list(pid, None, None, None, None, None));
    assert_eq!(ids.len(), 10);
    assert_eq!(ids.first().unwrap(), "p599", "装的是尾部最新的一批");
    assert_eq!(ids.last().unwrap(), "p590");

    // 装进来的记录和实时抓包一样可查：get O(1)、结构化查询走索引
    assert!(pc::get(pid, "p599").is_ok());
    let q = PacketQuery {
        q: Some("item/599".into()),
        ..Default::default()
    };
    assert_eq!(pc::list_query(pid, &q)["count"], 1);
    let q_tail = PacketQuery {
        q: Some("item/59".into()),
        ..Default::default()
    };
    assert_eq!(pc::list_query(pid, &q_tail)["count"], 10, "尾部 10 条都能被全文命中");

    // status 标出数据来源（UI 用来区分「实时」和「历史」）
    assert_eq!(pc::status(pid)["source"]["kind"], "persisted");
    assert_eq!(pc::status(pid)["source"]["loaded"], 10);

    // 重复装载去重：同 id 已在内存里就跳过
    let again = pc::load_persisted(pid, Some(10)).expect("reload");
    assert_eq!(again["loaded"], 0, "同一条记录不应被装两遍");
    assert_eq!(again["in_store"], 10);

    // 整文件装载（默认 2000 > 600）：块边界上的行不能丢、不能重复
    let all = pc::load_persisted(pid2, None).expect("full tail load");
    assert_eq!(all["loaded"], 600, "600 行必须一条不少（跨 3 个块）");
    let ids = ids_of(&pc::list(pid2, None, None, None, None, None));
    assert_eq!(ids.len(), 600);
    assert_eq!(ids.first().unwrap(), "p599");
    assert_eq!(ids.last().unwrap(), "p0");

    // 装载后索引照常可用：600 条里 20 的倍数是 POST → 30 条
    let q_post = PacketQuery {
        method: Some("POST".into()),
        ..Default::default()
    };
    assert_eq!(pc::list_query(pid2, &q_post)["count"], 30);

    // P1-γ：对外 JSON 契约带上分页三件套；不带游标时从最新一条开始
    let first = pc::list_query(
        pid2,
        &PacketQuery {
            limit: Some(250),
            ..Default::default()
        },
    );
    assert_eq!(first["count"], 250);
    assert_eq!(first["has_more"], true);
    assert_eq!(first["stale"], false);
    let c1 = first["next_cursor"].as_u64().expect("第一页给出游标");
    // 装载按 p0..p599 顺序发号（seq = i + 1），第一页 250 条 = p599..p350，
    // 所以游标 = p350 的 seq = 351。行里不带 seq 字段是有意的：游标只出现一次，
    // 没必要让每一行都为它付 4 字节。
    assert_eq!(c1, 351);
    assert_eq!(ids_of(&first).last().unwrap(), "p350");

    // 顺着游标翻到底：总条数、顺序、去重三项都要和全量基线一致
    let all_ids = ids_of(&pc::list(pid2, None, None, None, None, None));
    let mut paged: Vec<String> = ids_of(&first);
    let mut cursor = Some(c1);
    let mut guard = 0;
    while let Some(c) = cursor {
        guard += 1;
        assert!(guard < 10, "分页不收敛");
        let page = pc::list_query(
            pid2,
            &PacketQuery {
                limit: Some(250),
                before_seq: Some(c),
                ..Default::default()
            },
        );
        assert_eq!(page["stale"], false, "没有逐出，游标不该过期");
        paged.extend(ids_of(&page));
        cursor = if page["has_more"] == true {
            Some(page["next_cursor"].as_u64().expect("还有更多就必须给游标"))
        } else {
            assert!(page["next_cursor"].is_null(), "最后一页不给游标");
            None
        };
    }
    assert_eq!(paged, all_ids, "分页拼接必须与全量逐条一致");
    assert_eq!(paged.len(), 600);
    assert_eq!(paged[250], "p349", "第二页从第一页最旧那条**之前**继续（排他）");
    assert_eq!(paged.last().unwrap(), "p0");

    // clear 同时清缓冲、删 JSONL，并把来源标记回「实时」
    pc::clear(pid);
    assert_eq!(pc::status(pid)["source"]["kind"], "live", "clear 后回到实时态");

    // 没有落盘文件的 profile：明确报错，不是静默空结果
    assert!(pc::load_persisted("prof-tail-load-nothing", None).is_err());

    set_data_root(None);
    let _ = fs::remove_dir_all(&root);
}

/// 归档装载 + `list_frames` 的对外语义（字段名/顺序/total）不能因为索引化而改。
#[test]
fn archive_load_then_list_frames_keeps_limit_and_total_semantics() {
    use forxybrowser_lib::packet_capture as pc;
    use forxybrowser_lib::packet_capture::FrameQuery;

    // 重指全局 data_root：必须与其他同类测试串行（见 ROOT_LOCK）。
    let _g = ROOT_LOCK.lock().unwrap_or_else(|p| p.into_inner());
    let root = std::env::temp_dir().join(format!("forxy-frames-{}", uuid::Uuid::new_v4().simple()));
    fs::create_dir_all(root.join("packet-archives")).unwrap();
    set_data_root(Some(root.clone()));

    let pid = "prof-frames-archive";
    let frames: Vec<Value> = (0..6)
        .map(|i| {
            frame_value(
                if i < 4 { "w1" } else { "w2" },
                if i < 4 { "wss://a.example.com/s" } else { "wss://b.example.com/s" },
                if i % 2 == 0 { "send" } else { "recv" },
                "text",
                &format!("m{i}"),
            )
        })
        .collect();
    let doc = json!({
        "saved_at": "2026-09-16T08:00:00.000Z",
        "profile_id": pid,
        "record_count": 0,
        "frame_count": 6,
        "records": [],
        "frames": frames,
    });
    // 归档读取走 vault::read_text / 明文回退，这里直接落明文 JSON。
    fs::write(
        root.join("packet-archives").join("f1.json"),
        serde_json::to_string(&doc).unwrap(),
    )
    .unwrap();

    let loaded = pc::archive_load(pid, "f1").expect("archive load");
    assert_eq!(loaded["frames"], 6);

    let ids = |v: &Value| -> Vec<String> {
        v["frames"]
            .as_array()
            .unwrap()
            .iter()
            .map(|f| f["id"].as_str().unwrap().to_string())
            .collect()
    };

    // 全量：升序（最旧在前）
    let all = pc::list_frames(pid, &FrameQuery::default());
    assert_eq!(all["count"], 6);
    assert_eq!(all["total"], 6);
    assert_eq!(all["has_more"], false, "一次拿全量就没有下一页");
    assert!(all["next_cursor"].is_null());

    // 按连接筛
    let w1 = pc::list_frames(
        pid,
        &FrameQuery {
            ws_id: Some("w1".into()),
            ..Default::default()
        },
    );
    assert_eq!(w1["count"], 4);
    assert_eq!(w1["total"], 4);
    assert!(w1["frames"].as_array().unwrap().iter().all(|f| f["ws_id"] == "w1"));

    // limit 截最新 N 条，total 不变
    let tail = pc::list_frames(
        pid,
        &FrameQuery {
            limit: Some(2),
            ws_id: Some("w1".into()),
            ..Default::default()
        },
    );
    assert_eq!(tail["count"], 2);
    assert_eq!(tail["total"], 4, "total 是忽略 limit 的命中数");
    assert_eq!(ids(&tail), ids(&w1)[2..].to_vec(), "留下的是最新的 2 条，且仍按升序");

    // direction 过滤
    let sends = pc::list_frames(
        pid,
        &FrameQuery {
            direction: Some("send".into()),
            ..Default::default()
        },
    );
    assert_eq!(sends["count"], 3);
    assert_eq!(sends["total"], 3);

    // url glob 过滤（只按 URL 收窄，不跨连接）
    let by_url = pc::list_frames(
        pid,
        &FrameQuery {
            url: Some("*b.example.com*".into()),
            ..Default::default()
        },
    );
    assert_eq!(by_url["count"], 2);
    assert_eq!(by_url["total"], 2);

    // P1-γ：游标分页 —— w1 的 4 帧，每页 2 条，两页拿全且顺序不变
    let p1 = pc::list_frames(
        pid,
        &FrameQuery {
            limit: Some(2),
            ws_id: Some("w1".into()),
            ..Default::default()
        },
    );
    assert_eq!(ids(&p1), vec!["f-w1-m2", "f-w1-m3"]);
    assert_eq!(p1["has_more"], true);
    assert_eq!(p1["total"], 4, "窗口内忽略 limit 的命中数");
    let c1 = p1["next_cursor"].as_u64().expect("第一页给出游标");
    let p2 = pc::list_frames(
        pid,
        &FrameQuery {
            limit: Some(2),
            ws_id: Some("w1".into()),
            before_seq: Some(c1),
            ..Default::default()
        },
    );
    assert_eq!(ids(&p2), vec!["f-w1-m0", "f-w1-m1"], "第二页是更早的两帧");
    assert_eq!(p2["has_more"], false);
    assert_eq!(p2["stale"], false);
    assert!(p2["next_cursor"].is_null(), "到底了就不给游标");
    assert_eq!(
        ids(&p2).into_iter().chain(ids(&p1)).collect::<Vec<_>>(),
        ids(&w1),
        "两页拼起来必须等于整条连接的全量"
    );
    // 翻到底之后再要一页：空、没有更多、且不是 stale（游标比最旧的还老，
    // 但"更早的帧被逐出"才是 stale —— 这里只是被翻完了）
    let p3 = pc::list_frames(
        pid,
        &FrameQuery {
            limit: Some(2),
            ws_id: Some("w1".into()),
            before_seq: Some(1), // w1 最旧那一帧（m0）的 seq
            ..Default::default()
        },
    );
    assert_eq!(p3["count"], 0);
    assert_eq!(p3["total"], 0);
    assert_eq!(p3["has_more"], false);
    assert_eq!(p3["stale"], false, "「翻完了」不是「被逐出」");
    // 不筛连接时走的是"窗口长度直接给 total"的那条路，同样要给空页 + 不给游标
    let p4 = pc::list_frames(
        pid,
        &FrameQuery {
            limit: Some(2),
            before_seq: Some(1),
            ..Default::default()
        },
    );
    assert_eq!(p4["count"], 0);
    assert_eq!(p4["total"], 0);
    assert_eq!(p4["has_more"], false);
    assert!(p4["next_cursor"].is_null());

    // 清空
    assert_eq!(pc::clear_frames(pid)["removed"], 6);
    assert_eq!(pc::list_frames(pid, &FrameQuery::default())["count"], 0);

    set_data_root(None);
    let _ = fs::remove_dir_all(&root);
}

/// 断言评估由**一份快照**供给，不再逐条回 store 取记录。
///
/// 旧实现里 `body_lookup` 每个断言都调一次 `packet_capture::get()`：n 个断言 =
/// n 次「抢全局锁 + 整条记录反序列化成 JSON」，在 `MAX_OBSERVED = 5000` 下退化成
/// O(n²)，还会和采集 worker 抢同一把锁。这里用「先把缓冲清空、再拿同一份快照判」
/// 来做确定性验证：旧路径此时必然失败。
#[test]
fn test_case_evaluation_is_served_by_one_snapshot() {
    use forxybrowser_lib::packet_capture as pc;
    use forxybrowser_lib::test_case as tc;
    use forxybrowser_lib::test_case::{Assertion, ObservedPacket};

    let pid = format!("prof-assert-{}", uuid::Uuid::new_v4().simple());
    let entries: Vec<Value> = (1..=3)
        .map(|i| {
            json!({
                "startedDateTime": format!("2026-09-16T08:00:0{i}.000Z"),
                "time": 200,
                "request": {
                    "url": format!("https://api.example.com/v1/item/{i}"),
                    "method": "GET",
                    "headers": [],
                },
                "response": {
                    "status": 200,
                    "headers": [],
                    "content": { "mimeType": "application/json", "text": format!("{{\"n\":{i}}}") },
                },
            })
        })
        .collect();
    pc::import_har(&pid, &json!({ "log": { "entries": entries } })).expect("import har");

    let (snap, bodies) = pc::observe(&pid, 0);
    assert_eq!(snap["count"], 3);
    let observed: Vec<ObservedPacket> = snap["packets"]
        .as_array()
        .unwrap()
        .iter()
        .map(|p| ObservedPacket {
            id: p["id"].as_str().unwrap().to_string(),
            method: p["method"].as_str().unwrap().to_string(),
            url: p["url"].as_str().unwrap().to_string(),
            ts: p["ts"].as_str().unwrap_or("").to_string(),
            status: p["status"].as_u64().map(|s| s as u16),
            error: p["error"].as_str().map(str::to_string),
            duration_ms: p["duration_ms"].as_i64(),
            body_bytes: p["body_bytes"].as_u64().unwrap_or(0),
        })
        .collect();
    let lookup = |id: &str| -> Option<String> { bodies.get(id).cloned() };

    let a = Assertion {
        kind: "body_contains".into(),
        url: Some("*/v1/item/3".into()),
        method: None,
        second_url: None,
        value: Some(json!("\"n\":3")),
        label: None,
    };
    assert!(tc::evaluate(&a, &observed, &lookup).passed);

    // 缓冲清空后：`get()` 必然失败（记录已经不在），但断言仍用同一份快照通过 ——
    // 这就是"断言阶段没有再去 get"的证据。
    pc::clear(&pid);
    assert_eq!(
        pc::list(&pid, None, None, None, None, None)["count"],
        0,
        "缓冲应已清空"
    );
    assert!(
        pc::get(&pid, &observed[0].id).is_err(),
        "清空后 get 必须失败"
    );
    assert!(
        tc::evaluate(&a, &observed, &lookup).passed,
        "断言只读快照，清空缓冲不该影响判定"
    );
    assert!(lookup("no-such-id").is_none());
}

// ==================== CDP 连接层（cdp_conn） ====================

/// 极简的环回 CDP 服务器 —— 验证连接层与连接池都不需要真浏览器。
///
/// 行为由命令名驱动：
/// - 每条命令**之前**先推一条无关事件 `Noise.fired`：证明事件不会被误当成响应。
/// - `Target.getTargets` → 两个 page（`t1`/`t2`）加一个 service_worker；
///   `Target.attachToTarget` → `sessionId = "sess-<targetId>"`；
///   `Runtime.evaluate` → `{"result": {"value": "ok"}}`（正好是 `raw_call` 包一层
///   之后 `/result/result/value` 能取到的形状）。
/// - 其余命令回 `{"echo": <method>}`。
/// - 每条响应之前推一条与命令同名的事件（带上命令的 `sessionId`）。
/// - `Test.silent`：不回响应、保持连接（测超时）。
/// - `Test.hangup`：不回响应、直接关 socket（测未决调用被 drain）。
struct FakeCdp {
    url: String,
    /// 接受的连接数 —— **「一次录制只建一条连接」的确定性证据**。
    accepts: std::sync::Arc<std::sync::atomic::AtomicUsize>,
    /// 已关闭的连接数（验证最后一个句柄消失后 socket 真的关掉）。
    closed: std::sync::Arc<std::sync::atomic::AtomicUsize>,
    /// 收到的命令顺序表，形如 `"METHOD#sessionId"`：断言命令打到了哪个 session。
    seen: std::sync::Arc<Mutex<Vec<String>>>,
}

async fn fake_cdp() -> FakeCdp {
    use futures_util::{SinkExt, StreamExt};
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::sync::Arc;
    use tokio_tungstenite::tungstenite::Message;

    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.expect("bind loopback");
    let addr = listener.local_addr().expect("local addr");
    let accepts = Arc::new(AtomicUsize::new(0));
    let closed = Arc::new(AtomicUsize::new(0));
    let seen = Arc::new(Mutex::new(Vec::new()));
    let (a, c, s) = (accepts.clone(), closed.clone(), seen.clone());

    tokio::spawn(async move {
        loop {
            let Ok((tcp, _)) = listener.accept().await else { break };
            a.fetch_add(1, Ordering::SeqCst);
            let (c, s) = (c.clone(), s.clone());
            tokio::spawn(async move {
                let Ok(mut ws) = tokio_tungstenite::accept_async(tcp).await else { return };
                while let Some(Ok(msg)) = ws.next().await {
                    let Message::Text(text) = msg else { continue };
                    let Ok(v) = serde_json::from_str::<Value>(&text) else { continue };
                    let id = v.get("id").cloned().unwrap_or(Value::Null);
                    let method = v.get("method").and_then(|m| m.as_str()).unwrap_or("").to_string();
                    let session = v.get("sessionId").and_then(|x| x.as_str()).unwrap_or("").to_string();
                    s.lock().unwrap_or_else(|p| p.into_inner()).push(format!("{method}#{session}"));

                    let noise = json!({ "method": "Noise.fired", "params": { "n": 1 } });
                    let _ = ws.send(Message::Text(noise.to_string())).await;

                    if method == "Test.silent" {
                        continue;
                    }
                    if method == "Test.hangup" {
                        let _ = ws.close(None).await;
                        break;
                    }

                    let mut ev = json!({ "method": method, "params": {} });
                    if !session.is_empty() {
                        ev["sessionId"] = json!(session);
                    }
                    let _ = ws.send(Message::Text(ev.to_string())).await;

                    let payload = match method.as_str() {
                        "Target.getTargets" => json!({ "targetInfos": [
                            { "type": "page", "targetId": "t1", "url": "https://one.test", "title": "one" },
                            { "type": "page", "targetId": "t2", "url": "https://two.test", "title": "two" },
                            { "type": "service_worker", "targetId": "sw1" },
                        ] }),
                        "Target.attachToTarget" => {
                            let tid = v
                                .pointer("/params/targetId")
                                .and_then(|x| x.as_str())
                                .unwrap_or("none");
                            json!({ "sessionId": format!("sess-{tid}") })
                        }
                        "Runtime.evaluate" => json!({ "result": { "value": "ok" } }),
                        _ => json!({ "echo": method }),
                    };
                    let resp = json!({ "id": id, "result": payload });
                    let _ = ws.send(Message::Text(resp.to_string())).await;
                }
                c.fetch_add(1, Ordering::SeqCst);
            });
        }
    });

    FakeCdp { url: format!("ws://{addr}"), accepts, closed, seen }
}

/// 连接层的核心契约：一条连接被多个句柄并发使用、命令按 id 路由、事件走总线、
/// 页级调用缺 session 不静默降级、超时可控、掉线时未决调用被收尾而不是挂死。
#[tokio::test]
async fn cdp_conn_routes_commands_events_and_survives_socket_death() {
    use forxybrowser_lib::cdp_conn::{CdpConn, Timeout};
    use std::sync::atomic::Ordering;
    use std::time::Duration;

    let fake = fake_cdp().await;
    let (accepts, closed) = (fake.accepts.clone(), fake.closed.clone());
    let conn = CdpConn::open(&fake.url, Timeout::After(Duration::from_secs(5)))
        .await
        .expect("open loopback cdp");
    let h = conn.handle();

    // 1) 两个句柄并发调用，响应各归各的 id（不串台），且没有偷偷再建连接。
    //    两条都用回显型命令（`Runtime.evaluate` 在假服务器上回的是固定形状）。
    let h2 = conn.handle();
    let (ra, rb) = tokio::join!(
        h.call(Some("sess-1"), "Page.navigate", json!({ "url": "https://a.test" })),
        h2.call(Some("sess-2"), "DOM.getDocument", json!({ "depth": 1 })),
    );
    assert_eq!(ra.expect("call a")["echo"], "Page.navigate");
    assert_eq!(rb.expect("call b")["echo"], "DOM.getDocument");
    assert_eq!(conn.stats().responses.load(Ordering::Relaxed), 2);
    assert_eq!(accepts.load(Ordering::SeqCst), 1, "并发调用不该多开连接");

    // 2) 事件进总线而不是被当成响应（服务器每条命令前都推一条 Noise.fired）。
    //    订阅必须在触发命令之前 —— 这正是 navigate 等 loadEventFired 的时序。
    let mut sub = h.subscribe();
    assert_eq!(h.browser("Test.emit", json!({})).await.expect("emit")["echo"], "Test.emit");
    let ev = sub
        .wait_event(None, "Test.emit", |_| true, Duration::from_secs(2))
        .await
        .expect("event delivered");
    assert_eq!(ev["method"], "Test.emit");
    assert!(conn.stats().events.load(Ordering::Relaxed) >= 1, "噪声事件也该被计数");

    // 会话限定的等待：sessionId 不匹配就继续等，不能把别的会话的同类事件当答案。
    let mut sess_sub = h.subscribe();
    let _ = h
        .call(Some("sess-x"), "Test.emit", json!({}))
        .await
        .expect("emit on session");
    let sess_ev = sess_sub
        .wait_event(Some("sess-x"), "Test.emit", |_| true, Duration::from_secs(2))
        .await
        .expect("session-scoped event");
    assert_eq!(sess_ev["sessionId"], "sess-x");

    // 3) 页级命令缺 session：直接报错，不悄悄降级成浏览器级命令。
    let err = h
        .page("", "Runtime.evaluate", json!({}))
        .await
        .expect_err("empty session must fail")
        .to_string();
    assert!(err.contains("no attached page session"), "{err}");

    // 4) 超时：`Test.silent` 服务器不回，调用必须在超时上限内失败。
    let err = h
        .browser("Test.silent", json!({}))
        .await
        .expect_err("silent call must time out")
        .to_string();
    assert!(err.contains("timeout"), "{err}");
    assert_eq!(conn.stats().timeouts.load(Ordering::Relaxed), 1);

    // 5) 掉线：未决调用被一次性失败掉（不是等它自己超时），后续调用立刻报错。
    let hung = conn.handle();
    let inflight = tokio::spawn(async move { hung.browser("Test.silent", json!({})).await });
    tokio::time::sleep(Duration::from_millis(150)).await;
    let killer = conn.handle();
    tokio::spawn(async move {
        let _ = killer.browser("Test.hangup", json!({})).await;
    });
    let drained = tokio::time::timeout(Duration::from_secs(3), inflight)
        .await
        .expect("未决调用必须在掉线时被收尾，而不是干等到超时")
        .expect("join");
    assert!(drained.is_err(), "掉线后未决调用必须失败");
    assert!(
        conn.stats().dropped_pending.load(Ordering::Relaxed) >= 1,
        "掉线要 drain 未决调用"
    );

    for _ in 0..100 {
        if conn.is_closed() {
            break;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    assert!(conn.is_closed(), "socket 断了要把连接标记为关闭");
    let after = h
        .browser("Page.navigate", json!({}))
        .await
        .expect_err("closed conn must fail fast")
        .to_string();
    assert!(after.contains("closed"), "{after}");
    assert_eq!(accepts.load(Ordering::SeqCst), 1, "重连策略属于上层，连接层不自作主张");
    assert_eq!(closed.load(Ordering::SeqCst), 1);
}

/// 最后一个句柄消失 → reader / writer 收尾、socket 真的关掉（不泄漏任务与 fd）。
#[tokio::test]
async fn cdp_conn_closes_when_the_last_handle_drops() {
    use forxybrowser_lib::cdp_conn::{CdpConn, Timeout};
    use std::sync::atomic::Ordering;
    use std::time::Duration;

    let fake = fake_cdp().await;
    let closed = fake.closed.clone();
    let conn = CdpConn::open(&fake.url, Timeout::None).await.expect("open");

    // 无超时模式下正常调用也要通。
    assert_eq!(
        conn.handle().browser("Page.navigate", json!({})).await.expect("call")["echo"],
        "Page.navigate"
    );

    let extra = conn.handle();
    drop(conn);
    assert!(
        extra.browser("Page.navigate", json!({})).await.is_ok(),
        "还有句柄握着就不该关"
    );
    drop(extra);

    for _ in 0..100 {
        if closed.load(Ordering::SeqCst) == 1 {
            break;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    assert_eq!(
        closed.load(Ordering::SeqCst),
        1,
        "最后一个句柄消失后 socket 必须关闭（否则 reader/writer 任务与 fd 都泄漏）"
    );
}

/// 连接池的验收：**多次调用只建一条连接**，`switch_tab` 之后命令打到新标签页。
///
/// 这是 P1 的核心承诺，所以断言必须是确定性的 —— 数环回服务器的 accept 次数，
/// 而不是"看起来变快了"。脚本录制的 `record_poll` 是 300ms 一次的 `evaluate`，
/// 旧实现（每条命令新建一次 WebSocket）跑 16 次就是 16 条连接。
#[tokio::test]
async fn cdp_pool_reuses_one_connection_and_follows_switch_tab() {
    use forxybrowser_lib::cdp_min;
    use std::sync::atomic::Ordering;

    let fake = fake_cdp().await;
    let pid = "prof-cdp-pool";
    cdp_min::set_cdp_endpoint_for_test(pid, &fake.url);
    cdp_min::forget_profile(pid);

    for _ in 0..16 {
        assert_eq!(cdp_min::evaluate(pid, "1+1").await.expect("evaluate"), json!("ok"));
    }
    assert_eq!(
        fake.accepts.load(Ordering::SeqCst),
        1,
        "16 次 evaluate 只该建一条连接（旧实现是 16 条）"
    );

    // 首次取连接要先选 target 再 attach，这两步都只发生在建连时。
    let seen = fake.seen.lock().unwrap_or_else(|p| p.into_inner()).clone();
    assert!(seen.iter().any(|s| s == "Target.getTargets#"), "{seen:?}");
    assert!(seen.iter().any(|s| s == "Target.attachToTarget#"), "{seen:?}");
    assert!(
        seen.iter().any(|s| s == "Runtime.evaluate#sess-t1"),
        "没记住选中的 target 时应挂第一个 page（t1）：{seen:?}"
    );

    // switch_tab：命令必须转到新标签页的 session，且不新建连接。
    let res = cdp_min::switch_tab(pid, "t2").await.expect("switch_tab");
    assert_eq!(res["switched"], true);
    assert_eq!(cdp_min::evaluate(pid, "3+3").await.expect("evaluate"), json!("ok"));
    assert_eq!(fake.accepts.load(Ordering::SeqCst), 1, "切页不该新建连接");
    let seen = fake.seen.lock().unwrap_or_else(|p| p.into_inner()).clone();
    let last_eval = seen
        .iter()
        .rev()
        .find(|s| s.starts_with("Runtime.evaluate#"))
        .expect("Runtime.evaluate seen");
    assert_eq!(
        last_eval, "Runtime.evaluate#sess-t2",
        "切页后命令要打到新 session：{seen:?}"
    );

    // 丢弃池条目 → 下一条命令重建，而不是复用一条已经作废的连接。
    cdp_min::forget_profile(pid);
    cdp_min::evaluate(pid, "5+5").await.expect("evaluate after forget");
    assert_eq!(fake.accepts.load(Ordering::SeqCst), 2, "丢弃池条目后应重建一条");

    cdp_min::forget_profile(pid);
    cdp_min::clear_cdp_endpoint_for_test(pid);
}

// ======================= C1：多断点 + 响应侧暂停点 =======================

/// 断点从「每个 profile 一条规则」变成「多条规则各自开火」，这条测试盯三件事：
/// 规则表能整表写入、匹配条件（URL/方法/资源类型/状态）各自生效、
/// 命中上限到顶后规则自动停用（而不是被删掉 —— 计数得留着给人看）。
#[test]
fn breakpoint_rules_support_multiple_targets_and_hit_budgets() {
    use forxybrowser_lib::fetch_intercept as fi;

    let pid = format!("prof-bp-{}", uuid::Uuid::new_v4().simple());
    let mk = |id: &str, url: &str, method: &str, rt: &[&str], stage: &str, status: &str, limit: u32| {
        let v = json!({
            "id": id,
            "name": format!("规则 {id}"),
            "enabled": true,
            "url": url,
            "method": method,
            "resource_types": rt,
            "stage": stage,
            "status": status,
            "hits_limit": limit,
        });
        serde_json::from_value::<fi::BreakpointRule>(v).expect("breakpoint rule")
    };

    let rules = vec![
        mk("r-api", "api.example.com", "POST", &["XHR"], "request", "", 0),
        mk("r-any", "", "", &[], "request", "", 1),
        mk("r-5xx", "api.example.com", "", &[], "response", ">=400", 0),
    ];
    let out = fi::set_breakpoint_rules(&pid, rules).expect("set rules");
    assert_eq!(out["rules"].as_array().unwrap().len(), 3);

    // 请求侧：三条规则里只有 r-api 同时满足 URL + 方法 + 资源类型。
    let t = fi::bp_test(&pid, "https://api.example.com/v1/login", "POST", "XHR", None).unwrap();
    assert_eq!(t["matched"]["rule_id"], "r-api");
    assert_eq!(t["stage"], "request");

    // 方法不符 → 落到万能规则 r-any 上（规则按插入顺序取第一条命中的）。
    let t = fi::bp_test(&pid, "https://api.example.com/v1/login", "GET", "Document", None).unwrap();
    assert_eq!(t["matched"]["rule_id"], "r-any");

    // 资源类型不符且方法不符 → r-api 不匹配；r-any 不挑条件，仍然命中。
    let t = fi::bp_test(&pid, "https://zzz.test/x", "PUT", "Image", None).unwrap();
    assert_eq!(t["matched"]["rule_id"], "r-any");

    // 响应侧：带 status 才算响应侧，200 不该命中 >=400 的那条。
    let t = fi::bp_test(&pid, "https://api.example.com/v1/login", "GET", "Document", Some(503)).unwrap();
    assert_eq!(t["matched"]["rule_id"], "r-5xx");
    assert_eq!(t["stage"], "response");
    let t = fi::bp_test(&pid, "https://api.example.com/v1/login", "GET", "Document", Some(200)).unwrap();
    assert!(t["matched"].is_null(), "200 不该被 >=400 的响应侧规则拦下：{t}");

    // 命中上限：r-any 只允许 1 次。
    let req = json!({ "url": "https://zzz.test/x", "method": "PUT", "headers": {} });
    let params = json!({ "resourceType": "Image" });
    assert!(
        fi::park_request_breakpoint(&pid, "s::1", "1", "s", "https://zzz.test/x", "PUT", "Image", &req, &params),
        "第一次命中"
    );
    assert!(
        !fi::park_request_breakpoint(&pid, "s::2", "2", "s", "https://zzz.test/x", "PUT", "Image", &req, &params),
        "预算用完之后同一条规则不该再拦"
    );
    let view = fi::list_breakpoint_rules(&pid);
    let any = view["rules"]
        .as_array()
        .unwrap()
        .iter()
        .find(|r| r["id"] == "r-any")
        .cloned()
        .unwrap();
    assert_eq!(any["hits"], 1);
    assert_eq!(any["exhausted"], true);
    assert_eq!(any["active"], false, "到顶的规则仍然在表里，只是不生效");

    // 清零后重新生效。
    fi::reset_breakpoint_hits(&pid, None).expect("reset hits");
    let t = fi::bp_test(&pid, "https://zzz.test/x", "PUT", "Image", None).unwrap();
    assert_eq!(t["matched"]["rule_id"], "r-any", "清零后规则重新生效");

    // 响应侧命中：状态码抄进 hold，stage 用来告诉前端「这条只能改状态码和响应头」。
    // 真实路径上 params 就是完整的 requestPaused 事件，这里照它的形状造一份。
    let rparams = json!({
        "resourceType": "Document",
        "responseStatusCode": 503,
        "responseHeaders": [{ "name": "Content-Type", "value": "application/json" }],
    });
    assert!(fi::park_response_breakpoint(
        &pid,
        "s::9",
        "9",
        "s",
        "https://api.example.com/v1/login",
        "GET",
        "Document",
        Some(503),
        &req,
        &rparams
    ));
    let holds = fi::list_holds(&pid);
    assert_eq!(holds["count"], 2);
    let rh = holds["holds"]
        .as_array()
        .unwrap()
        .iter()
        .find(|h| h["rule_id"] == "r-5xx")
        .cloned()
        .expect("响应侧 hold 在队列里");
    assert_eq!(rh["stage"], "response");
    assert_eq!(rh["status"], 503);

    // 响应侧规则要落到 Fetch.enable 的 Response-stage pattern 上；不带 `*` 的
    // URL 必须补成 `*x*`，否则 CDP 会当成「完全相等」而永远匹配不上。
    let pats = fi::rule_fetch_patterns(&pid).1;
    assert!(
        pats.iter().any(|p| p["urlPattern"] == "*api.example.com*"
            && p["requestStage"] == "Response"),
        "{pats:?}"
    );
    // 请求侧规则不该出现在 Response pattern 里。
    assert_eq!(pats.len(), 1, "{pats:?}");

    // 停用 r-5xx 后 pattern 消失；已停住的 hold 不受影响。
    let mut off = mk("r-5xx", "api.example.com", "", &[], "response", ">=400", 0);
    off.enabled = false;
    fi::upsert_breakpoint_rule(&pid, off).expect("upsert");
    assert!(fi::rule_fetch_patterns(&pid).1.is_empty());
    assert_eq!(fi::list_holds(&pid)["count"], 2, "停用规则不该把已停住的请求丢掉");

    // 删除 + 校验。
    fi::delete_breakpoint_rule(&pid, "r-api").expect("delete");
    let view = fi::list_breakpoint_rules(&pid);
    assert_eq!(view["rules"].as_array().unwrap().len(), 2);

    let bad_stage = serde_json::from_value::<fi::BreakpointRule>(json!({
        "id": "bad", "url": "", "method": "", "stage": "sometime"
    }))
    .unwrap();
    assert!(
        fi::upsert_breakpoint_rule(&pid, bad_stage).is_err(),
        "stage 只认 request / response"
    );

    let req_stage_with_status = serde_json::from_value::<fi::BreakpointRule>(json!({
        "id": "bad2", "url": "", "method": "", "stage": "request", "status": ">=400"
    }))
    .unwrap();
    assert!(
        fi::upsert_breakpoint_rule(&pid, req_stage_with_status).is_err(),
        "status 只在响应侧有意义，写错就该报错而不是静默忽略"
    );

    let rel = fi::bp_continue_all(&pid).expect("continue all");
    assert_eq!(rel["released"], 2);

    fi::set_breakpoint_rules(&pid, Vec::new()).expect("clear");
    assert_eq!(fi::list_breakpoint_rules(&pid)["rules"].as_array().unwrap().len(), 0);
}

// ======================= C2：多格式导出 =======================

/// 四种格式 + 三种口径 + 两处脱敏。重点不是「文件写出来了」，而是：
/// - 口径（全部 / 筛选 / 选中）真的走的是同一套 `record_matches`；
/// - 关掉脱敏才是明文，默认一定脱敏（HAR 更是恒脱敏）；
/// - 失败不落地（不放 `.part` 之外的东西）。
#[test]
fn packet_export_formats_scopes_and_redaction() {
    use forxybrowser_lib::packet_capture as pc;

    let _g = ROOT_LOCK.lock().unwrap_or_else(|p| p.into_inner());
    let root = temp_root("packet-export");
    set_data_root(Some(root.clone()));

    let pid = format!("prof-export-{}", uuid::Uuid::new_v4().simple());
    let entry = |m: &str, url: &str, status: u16, body: &str| {
        json!({
            "startedDateTime": "2026-09-17T01:00:00.000Z",
            "time": 120,
            "request": { "url": url, "method": m, "headers": [] },
            "response": {
                "status": status,
                "headers": [],
                "content": { "mimeType": "application/json", "text": body },
            },
        })
    };
    let secret_url = "https://api.example.com/v1/login?token=secret123&a=1";
    let entries = vec![
        entry("GET", secret_url, 200, r#"{"access_token":"secret123","ok":true}"#),
        entry("POST", secret_url, 200, r#"{"access_token":"secret123","ok":true}"#),
        entry("GET", "https://other.example.org/ping", 500, r#"{"e":"boom"}"#),
        entry("GET", "https://other.example.org/ping", 500, r#"{"e":"boom"}"#),
    ];
    pc::import_har(&pid, &json!({ "log": { "entries": entries } })).expect("import har");

    let out_dir = root.join("exports");
    let p = |n: &str| out_dir.join(n).to_string_lossy().to_string();
    let opts = |bodies: bool, redact: bool, dedupe: bool| pc::ExportOptions {
        bodies,
        redact,
        dedupe,
    };
    let keep = opts(true, true, false);

    // --- urls：去重开关 ---
    let r = pc::export_to_file(&pid, &p("all.txt"), "urls", "all", None, None, &keep).expect("urls");
    assert_eq!(r["exported"], 4);
    assert_eq!(r["in_store"], 4);
    let text = std::fs::read_to_string(out_dir.join("all.txt")).unwrap();
    assert_eq!(text.lines().count(), 4);
    assert!(!text.contains("secret123"), "默认必须脱敏：{text}");
    assert!(text.contains("********"), "{text}");

    let dd = opts(true, true, true);
    let r = pc::export_to_file(&pid, &p("uniq.txt"), "urls", "all", None, None, &dd).expect("urls dedupe");
    assert_eq!(r["exported"], 2, "两条 URL 各去重成一条");

    let plain = opts(true, false, false);
    pc::export_to_file(&pid, &p("plain.txt"), "urls", "all", None, None, &plain).expect("urls plain");
    let text = std::fs::read_to_string(out_dir.join("plain.txt")).unwrap();
    assert!(text.contains("secret123"), "显式关掉脱敏就该是明文：{text}");

    // --- csv：表头 + 固定列 ---
    let r = pc::export_to_file(&pid, &p("all.csv"), "csv", "all", None, None, &keep).expect("csv");
    assert_eq!(r["exported"], 4);
    let text = std::fs::read_to_string(out_dir.join("all.csv")).unwrap();
    let lines: Vec<&str> = text.lines().collect();
    assert_eq!(lines.len(), 5, "1 行表头 + 4 行数据");
    assert!(lines[0].starts_with("ts,method,status,type,host,url,mime,"), "{}", lines[0]);
    assert!(lines[1].contains("api.example.com"), "{}", lines[1]);
    assert!(!text.contains("secret123"), "CSV 默认也要脱敏");

    // --- jsonl：带不带正文 ---
    let r = pc::export_to_file(&pid, &p("all.jsonl"), "jsonl", "all", None, None, &keep).expect("jsonl");
    assert_eq!(r["exported"], 4);
    let text = std::fs::read_to_string(out_dir.join("all.jsonl")).unwrap();
    assert_eq!(text.lines().count(), 4);
    assert!(!text.contains("secret123"));
    assert!(text.contains("\"body_text\""), "默认带正文：{}", &text[..text.len().min(200)]);
    let no_body = opts(false, true, false);
    pc::export_to_file(&pid, &p("meta.jsonl"), "jsonl", "all", None, None, &no_body).expect("jsonl meta");
    let text = std::fs::read_to_string(out_dir.join("meta.jsonl")).unwrap();
    assert!(!text.contains("\"body_text\""), "关了正文就不该再写进去");

    // --- har：恒脱敏，关掉正文只摘 content.text ---
    let r = pc::export_to_file(&pid, &p("all.har"), "har", "all", None, None, &keep).expect("har");
    assert_eq!(r["exported"], 4);
    let text = std::fs::read_to_string(out_dir.join("all.har")).unwrap();
    assert!(!text.contains("secret123"), "HAR 是分享格式，恒脱敏");
    let har: Value = serde_json::from_str(&text).expect("har 是合法 JSON");
    assert_eq!(har["log"]["entries"].as_array().unwrap().len(), 4);

    // --- scope=filtered：与列表页同一套 record_matches ---
    let q = pc::PacketQuery {
        status: Some(">=500".to_string()),
        ..Default::default()
    };
    let r = pc::export_to_file(&pid, &p("err.csv"), "csv", "filtered", Some(&q), None, &keep)
        .expect("csv filtered");
    assert_eq!(r["exported"], 2, "两条 500");
    let text = std::fs::read_to_string(out_dir.join("err.csv")).unwrap();
    assert!(!text.contains("api.example.com"), "筛选后不该混进 200 的那两条");

    // --- scope=selected ---
    let listed = pc::list(&pid, None, None, None, None, None);
    let ids: Vec<String> = listed["packets"]
        .as_array()
        .unwrap()
        .iter()
        .take(2)
        .map(|x| x["id"].as_str().unwrap().to_string())
        .collect();
    assert_eq!(ids.len(), 2);
    let r = pc::export_to_file(&pid, &p("sel.txt"), "urls", "selected", None, Some(&ids), &keep)
        .expect("urls selected");
    assert_eq!(r["exported"], 2);

    // --- 参数校验：错就报错，别写出个空文件蒙混 ---
    assert!(pc::export_to_file(&pid, &p("x.txt"), "xml", "all", None, None, &keep).is_err());
    assert!(pc::export_to_file(&pid, &p("x.txt"), "csv", "filtered", None, None, &keep).is_err());
    assert!(pc::export_to_file(&pid, &p("x.txt"), "csv", "selected", None, None, &keep).is_err());
    assert!(pc::export_to_file(&pid, "   ", "csv", "all", None, None, &keep).is_err());

    // 成功路径不该留下 .part 中间文件。
    assert!(!out_dir.join("all.csv.part").exists(), "临时文件必须被改名掉");
}

// ---------------------------------------------------------------------------
// UA-CH / WebGL / 字体：平台一致性与「服务端视角」校验
// ---------------------------------------------------------------------------

use forxybrowser_lib::coherence::{check_live, webgl_family_mismatch};

const UA_MAC: &str = "Mozilla/5.0 (Macintosh; Intel Mac OS X 10_15_7) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/152.0.0.0 Safari/537.36";
const GL_APPLE: &str = "ANGLE (Apple, ANGLE Metal Renderer: Apple M1, Unspecified Version)";
const GL_NVIDIA: &str = "ANGLE (NVIDIA, NVIDIA GeForce GTX 1080 Direct3D11 vs_5_0 ps_5_0, D3D11)";

fn mac_cfg() -> Map<String, Value> {
    obj(json!({
        "navigator": {
            "platform": "macOS",
            "platform_value": "MacIntel",
            "user_agent": UA_MAC,
            "language": "pl-PL"
        },
        "client_hints": {
            "brand": "Google Chrome",
            "brand_version": "152",
            "platform_version": "15.6.1",
            "architecture": "arm",
            "bitness": "64",
            "mobile": false
        },
        "webgl": { "vendor": "Google Inc. (Apple)", "renderer": GL_APPLE }
    }))
}

fn mac_live() -> Value {
    json!({
        "platform": "MacIntel",
        "userAgent": UA_MAC,
        "language": "pl-PL",
        "uaClientHints": {
            "platform": "macOS",
            "mobile": false,
            "brands": [
                { "brand": "Not?A_Brand", "version": "24" },
                { "brand": "Chromium", "version": "152" },
                { "brand": "Google Chrome", "version": "152" }
            ]
        },
        "uaClientHintsHigh": {
            "platformVersion": "15.6.1",
            "architecture": "arm",
            "bitness": "64"
        },
        "webgl": { "vendor": "Google Inc. (Apple)", "renderer": GL_APPLE },
        "fonts": ["Arial", "PingFang SC", "SF Pro Display", "Menlo"]
    })
}

/// 平台族判定：Apple 的渲染器不能出现在 Windows/Linux 档案上，反之亦然。
#[test]
fn webgl_family_matrix() {
    assert!(webgl_family_mismatch("macOS", GL_NVIDIA, "Google Inc. (NVIDIA)").is_some());
    assert!(webgl_family_mismatch("macOS", GL_APPLE, "Google Inc. (Apple)").is_none());
    assert!(webgl_family_mismatch("Windows", GL_APPLE, "Google Inc. (Apple)").is_some());
    assert!(webgl_family_mismatch("Windows", GL_NVIDIA, "Google Inc. (NVIDIA)").is_none());
    assert!(webgl_family_mismatch("Linux", GL_NVIDIA, "Google Inc. (NVIDIA)").is_some());
    // 未知平台不做判断，避免误伤。
    assert!(webgl_family_mismatch("FreeBSD", GL_NVIDIA, "").is_none());
}

/// 静态校验：macOS 档案配 NVIDIA/Direct3D 必须报 error（旧实现只认 Apple/Microsoft）。
#[test]
fn static_flags_cross_family_gpu() {
    let mut cfg = mac_cfg();
    cfg["webgl"] = json!({ "vendor": "Google Inc. (NVIDIA)", "renderer": GL_NVIDIA });
    let issues = check_static(&cfg);
    let hit = issues.iter().find(|i| i.field == "webgl.renderer").expect("应报 WebGL 跨族");
    assert_eq!(hit.severity, "error");
    assert!(hit.message.contains("macOS"));

    // 同族配置不应报 WebGL 问题。
    let clean = check_static(&mac_cfg());
    assert!(clean.iter().all(|i| !i.field.starts_with("webgl")));
}

/// 服务端视角：Sec-CH-UA-Platform 报 Windows 而配置是 macOS，是硬泄漏。
#[test]
fn live_flags_wire_platform_mismatch() {
    let cfg = mac_cfg();
    let mut live = mac_live();
    live["uaClientHints"]["platform"] = json!("Windows");
    live["httpHeaders"] = json!({
        "ok": true,
        "headers": {
            "user-agent": UA_MAC,
            "sec-ch-ua-platform": "\"Windows\"",
            "sec-ch-ua": "\"Not?A_Brand\";v=\"24\", \"Chromium\";v=\"152\", \"Google Chrome\";v=\"152\"",
            "sec-ch-ua-platform-version": "\"15.6.1\"",
            "accept-language": "pl-PL,pl;q=0.9"
        }
    });

    let issues = check_live(&cfg, &live, false, None);
    let wire = issues
        .iter()
        .find(|i| i.field == "client_hints.platform.wire")
        .expect("HTTP 层平台不符必须报");
    assert_eq!(wire.severity, "error");
    assert!(wire.actual.as_deref().unwrap().contains("Windows"));

    // JS 侧同步也要报。
    assert!(issues.iter().any(|i| i.field == "client_hints.platform.live"));
}

/// UA-CH 头一致时不该有 error（GREASE 与版本都对上）。
#[test]
fn live_accepts_consistent_wire() {
    let cfg = mac_cfg();
    let mut live = mac_live();
    live["httpHeaders"] = json!({
        "ok": true,
        "headers": {
            "user-agent": UA_MAC,
            "sec-ch-ua-platform": "\"macOS\"",
            "sec-ch-ua": "\"Not?A_Brand\";v=\"24\", \"Chromium\";v=\"152\", \"Google Chrome\";v=\"152\"",
            "sec-ch-ua-platform-version": "\"15.6.1\"",
            "accept-language": "pl-PL,pl;q=0.9"
        }
    });
    let issues = check_live(&cfg, &live, false, None);
    let errors: Vec<&CoherenceIssue> = issues.iter().filter(|i| i.severity == "error").collect();
    assert!(errors.is_empty(), "一致的指纹不该报 error：{errors:?}");
}

/// WebGL：配置 Apple、实际 NVIDIA —— 典型「引擎没吃到配置」。
#[test]
fn live_flags_webgl_drift() {
    let cfg = mac_cfg();
    let mut live = mac_live();
    live["webgl"] = json!({ "vendor": "Google Inc. (NVIDIA)", "renderer": GL_NVIDIA });
    let issues = check_live(&cfg, &live, false, None);
    let hit = issues
        .iter()
        .find(|i| i.field == "webgl.renderer.live")
        .expect("WebGL 漂移必须报");
    assert_eq!(hit.severity, "error");
}

/// 字体：macOS 档案探到 Segoe UI / 微软雅黑 = 字体表没跟平台走。
#[test]
fn live_flags_foreign_fonts() {
    let cfg = mac_cfg();
    let mut live = mac_live();
    live["fonts"] = json!(["Arial", "Segoe UI", "Microsoft YaHei", "SimSun"]);
    let issues = check_live(&cfg, &live, false, None);
    let hit = issues.iter().find(|i| i.field == "fonts.live").expect("字体泄漏必须报");
    assert_eq!(hit.severity, "error");
    assert!(hit.message.contains("Segoe UI"));

    // Windows 档案反过来看到 Monaco/Menlo 也要报。
    let mut win_cfg = mac_cfg();
    win_cfg["navigator"]["platform"] = json!("Windows");
    win_cfg["navigator"]["platform_value"] = json!("Win32");
    win_cfg["webgl"] = json!({ "vendor": "Google Inc. (NVIDIA)", "renderer": GL_NVIDIA });
    let mut win_live = mac_live();
    win_live["platform"] = json!("Win32");
    win_live["uaClientHints"]["platform"] = json!("Windows");
    win_live["webgl"] = json!({ "vendor": "Google Inc. (NVIDIA)", "renderer": GL_NVIDIA });
    win_live["fonts"] = json!(["Segoe UI", "Menlo", "Monaco"]);
    let issues = check_live(&win_cfg, &win_live, false, None);
    assert!(issues.iter().any(|i| i.field == "fonts.live"));
}

/// deviceMemory：Chrome 把真实内存向上取到 2 的幂、封顶 8，所以真实浏览器只会
/// 报 0.25/0.5/1/2/4/8。16 或 32 是任何正经 Chrome 都产不出的值 —— 伪造铁证。
#[test]
fn device_memory_must_be_chrome_quantised() {
    // 静态：16 必须报 error，且要指出合法集合。
    let mut cfg = mac_cfg();
    cfg["navigator"]["device_memory"] = json!(16);
    let issues = check_static(&cfg);
    let hit = issues
        .iter()
        .find(|i| i.field == "device_memory")
        .expect("deviceMemory=16 必须报非法");
    assert_eq!(hit.severity, "error");
    assert!(hit.message.contains("0.25"));

    // 合法值不得误报（配置里是数字，不是字符串 —— 旧实现读不出来正是这个 bug）。
    for ok in [0.25f64, 0.5, 1.0, 2.0, 4.0, 8.0] {
        cfg["navigator"]["device_memory"] = json!(ok);
        assert!(
            check_static(&cfg).iter().all(|i| i.field != "device_memory"),
            "deviceMemory={ok} 合法，不该报"
        );
    }

    // 实测：配置 8、浏览器真报 16 → 引擎没吃到配置，真实容量泄漏。
    let mut cfg8 = mac_cfg();
    cfg8["navigator"]["device_memory"] = json!(8);
    let mut live = mac_live();
    live["deviceMemory"] = json!(16);
    let issues = check_live(&cfg8, &live, false, None);
    let hit = issues
        .iter()
        .find(|i| i.field == "device_memory.live")
        .expect("引擎未按配置遮蔽 deviceMemory 必须报");
    assert_eq!(hit.severity, "error");
    assert_eq!(hit.actual.as_deref(), Some("16"));

    // 一致时不报。
    live["deviceMemory"] = json!(8);
    assert!(check_live(&cfg8, &live, false, None)
        .iter()
        .all(|i| i.field != "device_memory.live"));
}

// ---------------------------------------------------------------------------
// 反检测专项（2026-10-27）：内部一致 ≠ 不会被风控识别
// ---------------------------------------------------------------------------

/// 公共缓存的 profile 作用域：同一条 URL 在不同 profile 下落到不同条目，
/// 跨账号不再复用同一份 bundle。ChatGPT 的 bundle 按 AB 实验组编译、hash
/// 编码实验版本，跨账号复用 = 服务端一眼看出这是同一批账号。
#[test]
fn public_cache_profile_scope_isolates_accounts() {
    let _g = ROOT_LOCK.lock().unwrap_or_else(|p| p.into_inner());
    let root = temp_root("scope");
    set_config_root_for_test(Some(root.clone()));
    set_data_root(Some(root.clone()));
    pc::reset_whitelist().expect("defaults");

    let url = "https://cdn.openai.com/common/fonts/openai-sans/v3/OpenAISans-Medium.woff2";
    let hdrs = [
        json!({ "name": "Content-Type", "value": "application/octet-stream" }),
        json!({ "name": "Cache-Control", "value": "public, max-age=3600" }),
    ];
    let body = b"/* font */".to_vec();

    // global 作用域：跨 profile 共享（旧行为）
    pc::set_cache_scope("global").expect("scope");
    assert!(pc::store(url, 200, &hdrs, &body, Some("p1"), "profileA").expect("store"));
    assert!(
        pc::lookup_scoped(url, "profileB").is_some(),
        "global 作用域下应当跨 profile 共享"
    );

    // profile 作用域：同 profile 复用，跨 profile 隔离
    pc::set_cache_scope("profile").expect("scope");
    assert!(pc::store(url, 200, &hdrs, &body, Some("p1"), "profileA").expect("store"));
    assert!(pc::lookup_scoped(url, "profileA").is_some(), "同 profile 内应当命中");
    assert!(
        pc::lookup_scoped(url, "profileB").is_none(),
        "跨 profile 绝不能命中同一份 bundle"
    );

    let _ = pc::reset_whitelist();
    set_config_root_for_test(None);
    set_data_root(None);
    let _ = fs::remove_dir_all(&root);
}

/// 公共缓存总开关：关掉之后白名单为空、eligible 全拒，CDP 侧一个 pattern
/// 都不挂 —— 静态资源因此恢复 Chromium 的并发预取与 HTTP 缓存查找。
#[test]
fn public_cache_master_switch_disables_everything() {
    let _g = ROOT_LOCK.lock().unwrap_or_else(|p| p.into_inner());
    let root = temp_root("switch");
    set_config_root_for_test(Some(root.clone()));
    set_data_root(Some(root.clone()));
    pc::reset_whitelist().expect("defaults");
    assert!(!pc::whitelist_prefixes().is_empty(), "默认应当有白名单");

    pc::set_cache_enabled(false).expect("disable");
    assert!(pc::whitelist_prefixes().is_empty(), "总开关关闭后白名单必须为空");
    assert!(!pc::eligible("https://cdn.openai.com/x.woff2", "GET", "Font"));
    assert!(!pc::eligible("https://chatgpt.com/cdn/assets/x.js", "GET", "Script"));

    pc::set_cache_enabled(true).expect("enable");
    assert!(!pc::whitelist_prefixes().is_empty(), "重新打开后白名单要回来");
    assert!(pc::eligible("https://cdn.openai.com/x.woff2", "GET", "Font"));

    let _ = pc::reset_whitelist();
    set_config_root_for_test(None);
    set_data_root(None);
    let _ = fs::remove_dir_all(&root);
}

/// 风控信号线守卫：Statsig 事件上报 / AB 实验分流 / 遥测 / sentinel 被本地
/// block 时，服务端收不到这个客户端的任何行为事件 —— 这是 2026-10-26 风控
/// 归因里权重最高的一条主因。识别要准，解除要能一键做完且不误伤别的规则。
#[test]
fn openai_signal_line_blocks_are_detected_and_removable() {
    let _g = ROOT_LOCK.lock().unwrap_or_else(|p| p.into_inner());
    let root = temp_root("signals");
    set_config_root_for_test(Some(root.clone()));
    set_data_root(Some(root.clone()));

    let mk = |id: &str, url: &str| fi::NetRule {
        id: id.into(),
        url: url.into(),
        method: None,
        block: Some("BlockedByClient".into()),
        request: None,
        response: None,
        fault: None,
    };
    fi::set_rule("prof-sig", &mk("lite-statsig", "*://chatgpt.com/ces/v1/*")).expect("rule");
    fi::set_rule("prof-sig", &mk("lite-ab", "*://ab.chatgpt.com/*")).expect("rule");
    fi::set_rule("prof-sig", &mk("lite-ok", "*://chatgpt.com/cdn/*")).expect("rule");

    let blocked = fi::blocked_signal_domains("prof-sig");
    assert_eq!(blocked.len(), 2, "两条信号线规则应被识别：{blocked:?}");
    assert!(blocked.iter().any(|u| u.contains("ces/v1")));
    assert!(blocked.iter().any(|u| u.contains("ab.chatgpt.com")));

    let out = fi::unblock_signal_domains("prof-sig").expect("unblock");
    assert_eq!(out.get("count").and_then(|v| v.as_u64()), Some(2));
    assert!(fi::blocked_signal_domains("prof-sig").is_empty());
    assert_eq!(
        fi::list_rules("prof-sig").expect("list").get("count").and_then(|v| v.as_u64()),
        Some(1),
        "无关规则必须保留"
    );

    set_config_root_for_test(None);
    set_data_root(None);
    let _ = fs::remove_dir_all(&root);
}

/// 反检测专项自检：WebGPU 缺失、软件渲染这两条必须报 error；
/// 非安全上下文（data:/about: 页面）不判 WebGPU —— 那里 `navigator.gpu`
/// 本来就不存在，判了是误报。
#[test]
fn anti_detection_flags_webgpu_and_software_renderer() {
    let cfg = obj(json!({
        "navigator": { "platform": "Windows", "user_agent": UA_WIN }
    }));
    let actual = json!({
        "context": { "secure": true },
        "webgpu": { "present": false },
        "webgl": {
            "renderer": "ANGLE (Google, Vulkan 1.3.0 (SwiftShader Device (Subzero)))",
            "software": true
        }
    });
    let issues = check_anti_detection(&cfg, &actual, "prof-none");
    assert!(
        issues.iter().any(|i| i.field == "webgpu.present"),
        "WebGPU 缺失必须报：{issues:?}"
    );
    assert!(
        issues.iter().any(|i| i.field == "webgl.software_renderer"),
        "软件渲染必须报：{issues:?}"
    );

    // 非安全上下文不判 WebGPU
    let insecure = json!({ "context": { "secure": false }, "webgpu": { "present": false } });
    let issues2 = check_anti_detection(&cfg, &insecure, "prof-none");
    assert!(
        !issues2.iter().any(|i| i.field == "webgpu.present"),
        "非安全上下文不该误报 WebGPU"
    );

    // 档案显式声明 webgpu=false 才允许缺失
    let cfg_off = obj(json!({
        "navigator": { "platform": "Windows", "user_agent": UA_WIN },
        "webgpu": false
    }));
    let issues3 = check_anti_detection(&cfg_off, &actual, "prof-none");
    assert!(
        !issues3.iter().any(|i| i.field == "webgpu.present"),
        "显式关掉 WebGPU 不该报错"
    );
}

// ==================== 第四梯队：解码 / 归因 / 对比 / 参数化 ====================

/// 解码器：JWT / GraphQL / multipart 三种增强型解码与主体解码器并存。
#[test]
fn decoder_registry_handles_jwt_graphql_and_multipart() {
    use forxybrowser_lib::packet_decode::{decode_record, decoders};
    use forxybrowser_lib::packet_store::PacketRecord;

    let rec = |over: Value| -> PacketRecord {
        let mut v = pkt_value("p1", "https://api.example.com/thing", "GET", Some(200), None, None);
        for key in [
            "mime_type",
            "body_text",
            "request_headers",
            "response_headers",
            "post_data",
        ] {
            if let Some(m) = over.get(key) {
                v[key] = m.clone();
            }
        }
        serde_json::from_value(v).unwrap()
    };

    // 三个新解码器都在注册表里
    let ids = decoders();
    for want in ["jwt", "graphql", "multipart"] {
        assert!(ids.contains(&want), "decoders() 缺 {want}: {ids:?}");
    }

    // ---- JWT：从 Authorization 头解出来（body 为空也要能解）----
    // header: {"alg":"HS256","typ":"JWT"} payload: {"sub":"u1","exp":4102444800}
    let header_b64 = "eyJhbGciOiJIUzI1NiIsInR5cCI6IkpXVCJ9";
    let payload_b64 = "eyJzdWIiOiJ1MSIsImV4cCI6NDEwMjQ0NDgwMH0";
    let token = format!("{header_b64}.{payload_b64}.c2ln");
    let out = decode_record(&rec(json!({
        "mime_type": null,
        "body_text": null,
        "request_headers": { "authorization": format!("Bearer {token}") }
    })))
    .expect("jwt decoded");
    let jwt = &out["jwt"];
    assert_eq!(jwt["tokens"][0]["alg"], "HS256");
    assert_eq!(jwt["tokens"][0]["subject"], "u1");
    assert_eq!(jwt["tokens"][0]["expired"], false);
    assert_eq!(jwt["tokens"][0]["source"], "request.authorization");

    // ---- JWT 与 JSON 主体解码器**并存**（不是二选一）----
    let out = decode_record(&rec(json!({
        "mime_type": "application/json",
        "body_text": "{\"access_token\":\"abc\"}",
        "response_headers": { "set-cookie": format!("session={token}; Path=/") }
    })))
    .expect("decoded");
    assert_eq!(out["decoder"], "json", "主体解码器仍是 json");
    assert!(out["jwt"].is_object(), "jwt 应该作为兄弟键并存");
    assert_eq!(out["jwt"]["tokens"][0]["alg"], "HS256");

    // ---- GraphQL：body 是 JSON，主体是 json，graphql 作为兄弟键给出 operation ----
    let out = decode_record(&rec(json!({
        "mime_type": "application/json",
        "body_text": "{\"query\":\"query GetUser($id: Int!) { user(id: $id) { id name } }\",\"variables\":{\"id\":7}}"
    })))
    .expect("graphql decoded");
    assert_eq!(out["decoder"], "json");
    assert_eq!(out["graphql"]["operation_name"], "GetUser");
    assert!(
        out["graphql"]["fields"]
            .as_array()
            .unwrap()
            .iter()
            .any(|f| f == "user"),
        "graphql fields 应含 user，实际：{}",
        out["graphql"]["fields"]
    );

    // ---- multipart：拆 part，文件只报大小不给内容 ----
    let body = "--X\r\nContent-Disposition: form-data; name=\"email\"\r\n\r\nu@x.com\r\n--X\r\nContent-Disposition: form-data; name=\"file\"; filename=\"a.txt\"\r\nContent-Type: text/plain\r\n\r\nHELLO\r\n--X--\r\n";
    let out = decode_record(&rec(json!({
        "mime_type": "multipart/form-data; boundary=X",
        "body_text": body
    })))
    .expect("multipart decoded");
    assert_eq!(out["decoder"], "multipart");
    assert_eq!(out["multipart"]["part_count"], 2);
    assert_eq!(out["multipart"]["file_count"], 1);
    assert_eq!(out["multipart"]["parts"][0]["name"], "email");
    assert_eq!(out["multipart"]["parts"][0]["value"], "u@x.com");
    assert_eq!(out["multipart"]["parts"][1]["filename"], "a.txt");
    assert_eq!(out["multipart"]["parts"][1]["is_file"], true);
    // 文件内容不进结果
    assert!(out["multipart"]["parts"][1].get("value").is_none());
}

/// 失败原因归类：net::ERR_* → 类别。
#[test]
fn error_kind_classifies_network_failures() {
    use forxybrowser_lib::packet_capture::{error_kind, error_kind_label};

    assert_eq!(error_kind("net::ERR_NAME_NOT_RESOLVED"), "dns");
    assert_eq!(error_kind("net::ERR_CONNECTION_REFUSED"), "refused");
    assert_eq!(error_kind("net::ERR_CONNECTION_RESET"), "reset");
    assert_eq!(error_kind("net::ERR_TIMED_OUT"), "timeout");
    assert_eq!(error_kind("net::ERR_CERT_AUTHORITY_INVALID"), "tls");
    assert_eq!(error_kind("net::ERR_BLOCKED_BY_CLIENT"), "blocked");
    assert_eq!(error_kind("net::ERR_BLOCKED_BY_RESPONSE"), "blocked");
    assert_eq!(error_kind("net::ERR_SSL_PROTOCOL_ERROR"), "tls");
    assert_eq!(error_kind("net::ERR_INTERNET_DISCONNECTED"), "connection");
    assert_eq!(error_kind("net::ERR_HTTP2_PROTOCOL_ERROR"), "protocol");
    assert_eq!(error_kind("something else entirely"), "unknown");

    // blocked 要排在 connection 前面 —— "被本地规则拦截"不是网络故障
    assert_ne!(error_kind("net::ERR_BLOCKED_BY_CLIENT"), "connection");
    assert!(!error_kind_label("blocked").is_empty());
    assert!(error_kind_label("dns").contains("DNS"));
}

/// 断言：p95 延迟 / 响应体大小分位。
#[test]
fn percentile_and_size_assertions_evaluate_correctly() {
    use forxybrowser_lib::test_case as tc;

    let obs = vec![
        tc::ObservedPacket {
            id: "a".into(),
            method: "GET".into(),
            url: "https://api.example.com/x".into(),
            ts: "2026-10-01T00:00:00Z".into(),
            status: Some(200),
            error: None,
            duration_ms: Some(100),
            body_bytes: 100,
        },
        tc::ObservedPacket {
            id: "b".into(),
            method: "GET".into(),
            url: "https://api.example.com/x".into(),
            ts: "2026-10-01T00:00:01Z".into(),
            status: Some(200),
            error: None,
            duration_ms: Some(200),
            body_bytes: 200,
        },
        tc::ObservedPacket {
            id: "c".into(),
            method: "GET".into(),
            url: "https://api.example.com/x".into(),
            ts: "2026-10-01T00:00:02Z".into(),
            status: Some(200),
            error: None,
            duration_ms: Some(9000),
            body_bytes: 300,
        },
    ];
    let body = |_: &str| None;

    let mk = |kind: &str, value: Value| tc::Assertion {
        kind: kind.into(),
        url: None,
        method: None,
        second_url: None,
        value: Some(value),
        label: None,
    };

    // p95：3 个样本，最近秩法取第 3 个 = 9000
    let r = tc::evaluate(&mk("p95_duration_ms", json!(2000)), &obs, &body);
    assert!(!r.passed, "p95 9000ms 应超过 2000ms: {}", r.detail);
    let r = tc::evaluate(&mk("p95_duration_ms", json!(10000)), &obs, &body);
    assert!(r.passed, "p95 9000ms 应不超过 10000ms: {}", r.detail);

    // max_duration_ms 看最慢那条；p95 在这里也命中最慢（3 样本）
    let r = tc::evaluate(&mk("max_duration_ms", json!(1000)), &obs, &body);
    assert!(!r.passed);

    // 响应体大小
    let r = tc::evaluate(&mk("max_body_bytes", json!(250)), &obs, &body);
    assert!(!r.passed, "最大 300B 应超过 250B: {}", r.detail);
    let r = tc::evaluate(&mk("max_body_bytes", json!(300)), &obs, &body);
    assert!(r.passed);
    // 平均 (100+200+300)/3 = 200
    let r = tc::evaluate(&mk("avg_body_bytes", json!(200)), &obs, &body);
    assert!(r.passed, "平均 200B 应不超过 200B: {}", r.detail);
    let r = tc::evaluate(&mk("avg_body_bytes", json!(100)), &obs, &body);
    assert!(!r.passed);
}

/// 两次抓包归档对比：新增 / 消失 / 状态变化 / 延迟劣化。
#[test]
fn capture_comparison_reports_runtime_differences() {
    use forxybrowser_lib::packet_compare::{compare_snapshots, snapshot_from_archive};

    let doc = |recs: Value| json!({ "saved_at": "2026-10-01T00:00:00Z", "profile_id": "p", "records": recs });

    let base = snapshot_from_archive(
        "base",
        &doc(json!([
            { "id": "1", "method": "GET", "url": "https://a.example.com/x?k=1", "status": 200, "duration_ms": 100, "body_text": "hi" },
            { "id": "2", "method": "POST", "url": "https://a.example.com/y", "status": 200, "duration_ms": 100, "body_text": "yo" },
            { "id": "4", "method": "POST", "url": "https://a.example.com/gone", "status": 200, "duration_ms": 100, "body_text": "" }
        ])),
    );
    let cur = snapshot_from_archive(
        "cur",
        &doc(json!([
            { "id": "1", "method": "GET", "url": "https://a.example.com/x?k=2", "status": 200, "duration_ms": 900, "body_text": "hi" },
            { "id": "2", "method": "POST", "url": "https://a.example.com/y", "status": 500, "duration_ms": 100, "body_text": "" },
            { "id": "3", "method": "POST", "url": "https://a.example.com/z", "status": 200, "duration_ms": 50, "body_text": "" }
        ])),
    );

    let cmp = compare_snapshots(&base, &cur);
    assert!(!cmp.identical);

    let kinds: std::collections::BTreeSet<String> =
        cmp.differences.iter().map(|d| d.kind.clone()).collect();
    // query 值变了不算差异（只比 key）→ x 接口应该被认成同一个
    let x_added = cmp
        .differences
        .iter()
        .any(|d| d.kind == "added" && d.key.contains("/x"));
    assert!(!x_added, "query value 变化不该算新增: {kinds:?}");
    let x_removed = cmp
        .differences
        .iter()
        .any(|d| d.kind == "removed" && d.key.contains("/x"));
    assert!(!x_removed, "query value 变化不该算消失: {kinds:?}");
    assert!(kinds.contains("removed"), "gone 消失了: {kinds:?}");
    assert!(kinds.contains("added"), "z 是新增: {kinds:?}");
    assert!(kinds.contains("status_changed"), "y 状态码变了: {kinds:?}");
    assert!(kinds.contains("latency_regressed"), "x 慢了 9 倍: {kinds:?}");
    assert!(cmp.summary["regressions"].as_u64().unwrap() >= 2);
    // 关键差异是"延迟劣化"而不是"接口变形" —— query value 变化没有污染差异集
    assert_eq!(
        cmp.differences.iter().filter(|d| d.key.contains("/x")).count(),
        1,
        "x 只该有一条差异（延迟劣化）: {:?}",
        cmp.differences
    );
}

/// 自动异常发现：5xx / 请求失败 / 新域名 / 延迟劣化。
#[test]
fn auto_findings_detect_5xx_failures_and_new_domains() {
    use forxybrowser_lib::packet_findings::{detect, detect_against_baseline, DetectOptions};
    use forxybrowser_lib::packet_store::PacketRecord;

    let rec = |id: &str, url: &str, status: Option<u16>, err: Option<&str>, kind: Option<&str>, ms: Option<i64>| -> PacketRecord {
        serde_json::from_value(json!({
            "id": id,
            "profile_id": "p",
            "ts": "2026-10-01T00:00:00Z",
            "url": url,
            "method": "GET",
            "type": "XHR",
            "status": status,
            "mime_type": "application/json",
            "request_headers": {},
            "response_headers": {},
            "body_text": "{}",
            "body_truncated": false,
            "duration_ms": ms,
            "error": err,
            "error_kind": kind
        }))
        .unwrap()
    };

    let recs = vec![
        rec("1", "https://a.example.com/ok", Some(200), None, None, Some(100)),
        rec("2", "https://a.example.com/bad", Some(503), None, None, Some(120)),
        rec("3", "https://b.example.com/fail", None, Some("net::ERR_TIMED_OUT".into()), Some("timeout"), None),
    ];

    let empty = std::collections::HashSet::new();
    let opts = DetectOptions { known_domains: &empty, ..Default::default() };
    let f = detect(&recs, &opts);
    let kinds: Vec<&str> = f.iter().map(|x| x.kind.as_str()).collect();
    assert!(kinds.contains(&"server_error"), "{kinds:?}");
    assert!(kinds.contains(&"request_failed"), "{kinds:?}");
    // 没有基线 → 不报新域名
    assert!(!kinds.contains(&"new_domain"), "{kinds:?}");

    // 有基线：b.example.com 是新域名 → 报出来
    let known: std::collections::HashSet<String> =
        ["a.example.com".to_string()].into_iter().collect();
    let opts = DetectOptions { known_domains: &known, ..Default::default() };
    let f = detect(&recs, &opts);
    assert!(f.iter().any(|x| x.kind == "new_domain"), "{:?}", f);

    // 相对检测：延迟劣化（基线 100ms → 现在 900ms）
    let counts = std::collections::HashMap::from([("GET a.example.com/ok".to_string(), 1usize)]);
    let durations = std::collections::HashMap::from([("GET a.example.com/ok".to_string(), 100i64)]);
    let slow = vec![rec("1", "https://a.example.com/ok", Some(200), None, None, Some(900))];
    let f = detect_against_baseline(&slow, &counts, &durations, &opts);
    assert!(f.iter().any(|x| x.kind == "latency_regressed"), "{:?}", f);
}

/// 用例参数化：`{{name}}` 替换。
#[test]
fn case_variables_substitute_into_assertions() {
    use forxybrowser_lib::test_case as tc;

    let vars = std::collections::BTreeMap::from([
        ("tenant".to_string(), "acme".to_string()),
        ("uid".to_string(), "42".to_string()),
    ]);

    // 已知变量被替换
    assert_eq!(
        tc::substitute("https://{{tenant}}.example.com/u/{{uid}}", &vars),
        "https://acme.example.com/u/42"
    );
    // 未知变量原样保留（说明用户就是想把它当普通字符匹配）
    assert_eq!(
        tc::substitute("https://{{tenant}}/{{unknown}}", &vars),
        "https://acme/{{unknown}}"
    );
    // 没有闭合的 `}}`：原样输出
    assert_eq!(tc::substitute("{{broken", &vars), "{{broken");
    // 没有占位符：原样返回
    assert_eq!(tc::substitute("plain", &vars), "plain");

    // 替换后断言能匹配上真实的包
    let obs = vec![tc::ObservedPacket {
        id: "1".into(),
        method: "GET".into(),
        url: "https://acme.example.com/api/v1/user".into(),
        ts: "2026-10-01T00:00:00Z".into(),
        status: Some(200),
        error: None,
        duration_ms: Some(10),
        body_bytes: 0,
    }];
    let body = |_: &str| None;
    let a = tc::Assertion {
        kind: "url_present".into(),
        url: Some("https://{{tenant}}.example.com/api/*".into()),
        method: None,
        second_url: None,
        value: None,
        label: None,
    };
    // 未替换时匹配不上（占位符不是通配）
    assert!(!tc::evaluate(&a, &obs, &body).passed);
    // 替换后匹配上
    let substituted = tc::Assertion {
        url: Some("https://acme.example.com/api/*".into()),
        ..a.clone()
    };
    assert!(tc::evaluate(&substituted, &obs, &body).passed);
}

/// 调度动作的线格式：REST / MCP 都直接把这串 JSON 交给 `TaskInput`。
/// `test_case` 变体必须与前端 TaskAction 的 `kind` 判别式对齐。
#[test]
fn schedule_action_wire_format_accepts_test_case() {
    use forxybrowser_lib::scheduler::{TaskAction, TaskInput};

    let input: TaskInput = serde_json::from_value(json!({
        "action": { "kind": "test_case", "case_id": "case-abc", "fail_on_assertion": false },
        "name": "夜间回归",
        "enabled": true,
        "profile_ids": ["p1"],
        "trigger": { "type": "daily", "time": "03:00" }
    }))
    .expect("TaskInput should deserialize a test_case action");

    match &input.action {
        TaskAction::TestCase {
            case_id,
            fail_on_assertion,
        } => {
            assert_eq!(case_id, "case-abc");
            assert!(!fail_on_assertion);
        }
        other => panic!("wrong action: {other:?}"),
    }

    // 不写 fail_on_assertion 时默认 true（少一个字段不该变成"失败不算失败"）
    let dflt: TaskInput = serde_json::from_value(json!({
        "action": { "kind": "test_case", "case_id": "c1" },
        "name": "n",
        "profile_ids": [],
        "trigger": { "type": "interval", "interval_ms": 60000 }
    }))
    .unwrap();
    match dflt.action {
        TaskAction::TestCase {
            fail_on_assertion, ..
        } => assert!(fail_on_assertion, "缺省应为 true"),
        other => panic!("wrong action: {other:?}"),
    }

    // 序列化回写：kind 判别式 + snake_case，前端能原样读回
    let out = serde_json::to_value(TaskAction::TestCase {
        case_id: "c1".into(),
        fail_on_assertion: true,
    })
    .unwrap();
    assert_eq!(out["kind"], "test_case");
    assert_eq!(out["case_id"], "c1");
    assert_eq!(out["fail_on_assertion"], true);
}

/// 新标签页能不能打开，取决于 `fetch_intercept` 的事件循环收不收得到
/// `Target.attachedToTarget`：丢一条，那个标签页就永久停在
/// `waitForDebuggerOnStart` 的冻结态，而且没有任何东西会报错 —— 表现为
/// "老标签页正常、新标签页打不开"。
///
/// 所以那条循环**必须**用 `recv_strict`（把 `Lagged` 交回调用方），不能退回
/// `recv`（静默 skip），并且 `Lagged` 必须直接返回 Err 触发重建。
#[test]
fn intercept_never_swallows_lagged_events() {
    let src = include_str!("../src/fetch_intercept.rs");
    assert!(
        src.contains("events.recv_strict()"),
        "fetch_intercept 必须用 recv_strict 读 CDP 事件总线"
    );
    assert!(
        !src.contains("events.recv()"),
        "发现 events.recv()：它会静默跳过 Lagged。丢掉一条 attachedToTarget 就是一个永久空白的标签页，请用 recv_strict"
    );
    assert!(
        src.contains("Recv::Lagged(n)"),
        "Lagged 必须被显式处理（返回 Err 触发重建），不能只匹配 Recv::Event"
    );
    // 解冻路径必须集中在一个 helper 里：分散成多处 await 的话，任意一处卡住
    // 都会让后面所有新标签页陪葬。
    assert!(
        src.contains("fn resume_target"),
        "缺少 resume_target：放行被冻结 target 的唯一入口"
    );
    assert!(
        src.matches("resume_target(&worker.conn").count() >= 3,
        "attachedToTarget 的放行点少于 3 处，可能被改回了内联 await"
    );
}

/// "worker 不会变成僵尸"的全部依靠只有两样：连接死亡必须能叫醒订阅者，
/// 以及没人说话时必须有人主动去问。
#[test]
fn cdp_worker_has_a_death_signal_and_a_watchdog() {
    let conn = include_str!("../src/cdp_conn.rs");
    assert!(
        conn.contains("lock_events().take()"),
        "mark_dead 必须 take 掉事件总线发送端：不这么做订阅者永远等不到 Closed，recv 永久阻塞"
    );
    assert!(
        conn.contains("fn lock_events"),
        "缺少 lock_events（事件总线需要可关闭）"
    );
    let fi = include_str!("../src/fetch_intercept.rs");
    assert!(
        fi.contains("health.tick()"),
        "worker 缺少心跳：socket 静默死亡时 recv_strict 会永久阻塞，既不报错也不重建"
    );
    assert!(
        fi.contains("Target.getTargets"),
        "心跳必须发主动探针 —— 只查 is_closed() 发现不了半开连接（reader 还安静地卡在 stream.next）"
    );
    assert!(
        fi.contains("CDP connection died mid-session"),
        "心跳分支必须返回 Err 才能触发 run_worker 重建"
    );
    assert!(
        fi.contains("CloseConnOnDrop"),
        "worker_once 必须确定性关闭连接，否则重建时旧连接的 autoAttach 还挂着"
    );
}

/// 心跳只能发现"连接死了"，发现不了"循环体卡住"：`select!` 里的 health 分支
/// 要等循环转回 `select!` 才会被评估，而循环体里任何一个不设超时的数据面调用
/// （`continueRequest` / `fulfillRequest`）等不到回包，循环就永远回不去 —— 不报错、
/// 不重建，之后每个新标签页都冻在 `Target.attachedToTarget` 的队尾。所以必须有一个
/// **不在循环里**的任务盯着"循环有多久没转完一圈"。
#[test]
fn intercept_loop_has_a_stall_watchdog() {
    let fi = include_str!("../src/fetch_intercept.rs");
    assert!(
        fi.contains("const LOOP_STALL"),
        "worker 缺少循环体卡死阈值"
    );
    assert!(
        fi.contains("struct StallWatchdog"),
        "看门狗必须随 worker_once 返回一起停掉（Drop 里 abort），否则旧 worker 的看门狗会掐掉新连接"
    );
    assert!(
        fi.contains("closing the connection so it is rebuilt"),
        "看门狗必须关连接：卡住的那次调用拿到错误返回，循环才会回到 select! 去重建"
    );
    assert!(
        fi.contains("LOOP_ALIVE_TICK"),
        "循环在 select! 里空等时必须报平安，否则空闲的 worker 会被看门狗误杀"
    );
    // 规则表变更后的重发是控制面调用：和 attach 路径一样必须有上限。
    assert!(
        fi.contains("call_on_timeout(Some(s), \"Fetch.enable\""),
        "bp_tick 里重发 Fetch.enable 没有超时：一个不应答的 session 会把判决和新标签页一起钉住"
    );
}
