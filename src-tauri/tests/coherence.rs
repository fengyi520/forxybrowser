//! Coherence-check tests. These run as an integration target because the lib
//! unit-test harness is disabled on Windows (see Cargo.toml `[lib] test =
//! false`): only tests/ targets get the Common-Controls v6 manifest embedded
//! via build.rs `rustc-link-arg-tests`.

use forxybrowser_lib::coherence::{
    check_static, normalize_plat, platform_matches, platform_value_matches, score, CoherenceIssue,
};
use forxybrowser_lib::{http_cache_stats as hcs, set_config_root_for_test, set_data_root};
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

    // 抓包默认不限制条数（0 = unlimited，不再有 500 条硬上限）
    assert_eq!(
        forxybrowser_lib::packet_capture::PacketCaptureConfig::default().buffer_size,
        0
    );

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
            status: Some(200),
            error: None,
            duration_ms: Some(310),
        },
        ObservedPacket {
            id: "p2".into(),
            method: "GET".into(),
            url: "https://api.example.com/v1/profile".into(),
            status: Some(500),
            error: None,
            duration_ms: Some(1400),
        },
        ObservedPacket {
            id: "p3".into(),
            method: "POST".into(),
            url: "https://api.example.com/v1/track".into(),
            status: None,
            error: Some("Failed".into()),
            duration_ms: None,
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
        value,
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
        assertions: vec![tc::Assertion {
            kind: kind.into(),
            url: None,
            method: None,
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
    assert_eq!(tc::kinds()["kinds"].as_array().unwrap().len(), 9);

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
    again.append_line("{\"i\":4}");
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
        vec!["sse", "json", "msgpack", "grpc", "base64-text"],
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
            status: p["status"].as_u64().map(|s| s as u16),
            error: p["error"].as_str().map(str::to_string),
            duration_ms: p["duration_ms"].as_i64(),
        })
        .collect();
    let lookup = |id: &str| -> Option<String> { bodies.get(id).cloned() };

    let a = Assertion {
        kind: "body_contains".into(),
        url: Some("*/v1/item/3".into()),
        method: None,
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
    let pats = fi::bp_fetch_patterns(&pid);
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
    assert!(fi::bp_fetch_patterns(&pid).is_empty());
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
