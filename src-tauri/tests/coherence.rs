//! Coherence-check tests. These run as an integration target because the lib
//! unit-test harness is disabled on Windows (see Cargo.toml `[lib] test =
//! false`): only tests/ targets get the Common-Controls v6 manifest embedded
//! via build.rs `rustc-link-arg-tests`.

use forxybrowser_lib::coherence::{
    check_static, normalize_plat, platform_matches, platform_value_matches, score, CoherenceIssue,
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
