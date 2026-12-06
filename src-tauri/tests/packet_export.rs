//! 导出前的体量预估必须和真实写出的文件一致（同口径、同序列化）。
//!
//! 界面上以前拿传输字节乘系数估，和实际文件差十几倍（显示 29 MB、导出
//! 402 MB）：导出写的是解压 / 脱敏 / 压缩之后的正文，只有走导出自己那条路
//! 算出来的数才作数。
//!
//! 不需要真实引擎：记录经 `import_har` 进缓冲区，再对每种「格式 × 带不带正文
//! × 脱不脱敏」的组合比较「预估字节数 == 返回的字节数 == 文件实际大小」。

use forxybrowser_lib::packet_capture::{self, ExportOptions};
use serde_json::{json, Value};

fn entry(method: &str, url: &str, req_headers: Value, post: Option<(&str, &str)>, resp: Value) -> Value {
    let mut request = json!({
        "method": method,
        "url": url,
        "httpVersion": "h2",
        "headers": req_headers,
        "queryString": [],
        "headersSize": -1,
        "bodySize": 0,
    });
    if let Some((mime, text)) = post {
        request["postData"] = json!({ "mimeType": mime, "text": text });
    }
    json!({
        "startedDateTime": "2026-12-05T00:00:00.000Z",
        "time": 12,
        "_type": "XHR",
        "request": request,
        "response": resp,
        "cache": {},
        "timings": { "blocked": -1, "dns": -1, "ssl": -1, "connect": -1, "send": 1, "wait": 2, "receive": 3 },
    })
}

fn response(status: u64, mime: &str, text: Option<&str>, transfer: i64) -> Value {
    let mut content = json!({ "size": 0, "mimeType": mime });
    if let Some(t) = text {
        content["text"] = json!(t);
    }
    json!({
        "status": status,
        "statusText": "OK",
        "httpVersion": "h2",
        "headers": [
            { "name": "Content-Type", "value": mime },
            { "name": "Set-Cookie", "value": "sid=abcdefghij; Path=/" },
        ],
        "content": content,
        "redirectURL": "",
        "headersSize": -1,
        "bodySize": 0,
        "_transferSize": transfer,
    })
}

/// 一组故意刁钻的记录：转义 / 中文 / emoji / 控制字符、带敏感字段的漂亮打印
/// JSON、`\uXXXX` 转义的 JSON、带与不带 content-type 的请求体、没有正文的响应、
/// 超过精确计算上限（256 KB）的大正文。
fn sample_har() -> Value {
    let big = "x".repeat(300 * 1024);
    let entries = vec![
        entry(
            "GET",
            "https://api.example.com/v1/data?token=secret-token-value&x=1",
            json!([{ "name": "Accept", "value": "application/json" }, { "name": "Cookie", "value": "sid=0123456789" }]),
            None,
            response(
                200,
                "text/plain; charset=utf-8",
                Some("line \"one\"\nline two\t\\ 中文 😀 \u{1} end"),
                61,
            ),
        ),
        entry(
            "GET",
            "https://api.example.com/v1/pretty",
            json!([]),
            None,
            response(200, "application/json", Some("{\n  \"token\": \"abcdef123456\",\n  \"ok\": true\n}"), 40),
        ),
        entry(
            "GET",
            "https://api.example.com/v1/escaped",
            json!([]),
            None,
            response(200, "application/json; charset=utf-8", Some("{\"msg\":\"\\u4e2d\\u6587\"}"), 20),
        ),
        entry(
            "POST",
            "https://api.example.com/v1/login",
            json!([{ "name": "Content-Type", "value": "application/json; charset=utf-8" }]),
            Some(("application/json; charset=utf-8", "{\"user\":\"u\",\"password\":\"secret pw\"}")),
            response(201, "application/json", Some("{\"ok\":true}"), 11),
        ),
        entry(
            "POST",
            "https://api.example.com/v1/form",
            json!([]),
            Some(("application/x-www-form-urlencoded", "a=1&password=abc")),
            response(204, "text/plain", None, 0),
        ),
        entry(
            "GET",
            "https://cdn.example.com/big.txt",
            json!([]),
            None,
            response(200, "text/plain", Some(&big), big.len() as i64),
        ),
    ];
    json!({ "log": { "version": "1.2", "creator": { "name": "t", "version": "0" }, "entries": entries } })
}

#[test]
fn export_estimate_equals_written_file() {
    let profile = format!("export-est-{}", uuid::Uuid::new_v4().simple());
    let imported = packet_capture::import_har(&profile, &sample_har()).expect("import sample HAR");
    assert_eq!(imported["imported"], json!(6), "样例里的 6 条都应导入");

    let path = std::env::temp_dir().join(format!("forxy-export-est-{}.out", uuid::Uuid::new_v4().simple()));
    let path = path.to_str().expect("utf-8 temp path");
    for format in ["har", "jsonl", "csv", "urls"] {
        for bodies in [true, false] {
            for redact in [true, false] {
                let opts = ExportOptions { bodies, redact, dedupe: format == "urls" };
                let est = packet_capture::estimate_export(&profile, format, "all", None, None, &opts)
                    .expect("estimate");
                let out = packet_capture::export_to_file(&profile, path, format, "all", None, None, &opts)
                    .expect("export");
                let actual = std::fs::metadata(path).expect("exported file").len();
                let case = format!("{format} bodies={bodies} redact={redact}");
                assert_eq!(est["count"], json!(6), "{case}: 条数");
                assert_eq!(out["exported"], json!(6), "{case}: 导出条数");
                assert_eq!(
                    est["bytes"].as_u64(),
                    Some(actual),
                    "{case}: 预估 {} 字节，文件实际 {actual} 字节",
                    est["bytes"]
                );
                assert_eq!(out["bytes"].as_u64(), Some(actual), "{case}: 返回的字节数与文件不符");

                // 「不带正文」的那个数 = 真把正文关掉之后的预估。
                let none = packet_capture::estimate_export(
                    &profile,
                    format,
                    "all",
                    None,
                    None,
                    &ExportOptions { bodies: false, ..opts.clone() },
                )
                .expect("estimate without bodies");
                assert_eq!(est["bytes_no_bodies"], none["bytes"], "{case}: bytes_no_bodies");
            }
        }
    }

    // 正文开关真的起作用：不带正文的体积必须更小（样例里有一条约 300 KB 的正文）。
    let full = packet_capture::estimate_export(&profile, "har", "all", None, None, &ExportOptions::default())
        .expect("estimate");
    assert!(
        full["bytes"].as_u64().unwrap_or(0) > full["bytes_no_bodies"].as_u64().unwrap_or(0) + 300_000,
        "带正文的预估应当明显大于不带正文：{}",
        full
    );

    let _ = std::fs::remove_file(path);
    packet_capture::clear(&profile);
}

/// 一条带 Cookie / Set-Cookie / 敏感查询参数 / 普通查询参数的记录。
fn sample_with_cookies() -> Value {
    let entries = vec![entry(
        "GET",
        "https://api.example.com/v1/data?keyword=手机&access_key=AKIA-1234",
        json!([
            { "name": "Accept", "value": "application/json" },
            { "name": "Cookie", "value": "sid=0123456789; theme=dark" }
        ]),
        None,
        response(200, "application/json", Some("{\"ok\":true}"), 11),
    )];
    json!({ "log": { "version": "1.2", "creator": { "name": "t", "version": "0" }, "entries": entries } })
}

fn entry_field<'a>(doc: &'a Value, pointer: &str) -> &'a Value {
    doc.pointer(pointer).unwrap_or(&Value::Null)
}

fn named<'a>(arr: &'a Value, name: &str) -> &'a Value {
    arr.as_array()
        .and_then(|a| a.iter().find(|x| x["name"] == json!(name)))
        .unwrap_or(&Value::Null)
}

/// HAR 的 `cookies` 数组必须真的写出来（以前恒为 `[]`），并且听「脱敏」开关：
/// 关掉之后 Cookie 头 / cookies 数组 / 查询参数都是明文。
#[test]
fn har_writes_cookie_arrays_and_honours_redact() {
    let profile = format!("export-ck-{}", uuid::Uuid::new_v4().simple());
    let imported = packet_capture::import_har(&profile, &sample_with_cookies()).expect("import");
    assert_eq!(imported["imported"], json!(1));

    let path = std::env::temp_dir().join(format!("forxy-ck-{}.har", uuid::Uuid::new_v4().simple()));
    let path = path.to_str().expect("utf-8 temp path").to_string();

    // ---- 1) 脱敏：结构齐全，值是掩码，明文一个字节都不许留 ----
    let opts = ExportOptions { bodies: true, redact: true, dedupe: false };
    packet_capture::export_to_file(&profile, &path, "har", "all", None, None, &opts).expect("export");
    let text = std::fs::read_to_string(&path).expect("read");
    let doc: Value = serde_json::from_str(&text).expect("parse har");
    let e = entry_field(&doc, "/log/entries/0");

    let req_cookies = entry_field(e, "/request/cookies");
    assert_eq!(named(req_cookies, "sid")["value"], json!("********"));
    assert_eq!(named(req_cookies, "theme")["value"], json!("********"));
    let resp_cookies = entry_field(e, "/response/cookies");
    assert_eq!(named(resp_cookies, "sid")["value"], json!("********"));
    assert_eq!(named(resp_cookies, "sid")["path"], json!("/"));
    // Cookie 头本身也照旧遮着。
    assert_eq!(named(entry_field(e, "/request/headers"), "Cookie")["value"], json!("********"));

    for secret in ["0123456789", "abcdefghij", "AKIA-1234"] {
        assert!(!text.contains(secret), "脱敏导出里不该出现明文 {secret}");
    }
    // 误伤检查：`keyword` 不是密钥参数，值必须原样留着。
    assert_eq!(named(entry_field(e, "/request/queryString"), "keyword")["value"], json!("手机"));
    assert_eq!(named(entry_field(e, "/request/queryString"), "access_key")["value"], json!("********"));

    // ---- 2) 关掉脱敏：同一份记录导出明文 ----
    let plain = ExportOptions { bodies: true, redact: false, dedupe: false };
    packet_capture::export_to_file(&profile, &path, "har", "all", None, None, &plain).expect("export");
    let text = std::fs::read_to_string(&path).expect("read");
    let doc: Value = serde_json::from_str(&text).expect("parse har");
    let e = entry_field(&doc, "/log/entries/0");

    assert_eq!(named(entry_field(e, "/request/headers"), "Cookie")["value"], json!("sid=0123456789; theme=dark"));
    assert_eq!(named(entry_field(e, "/request/cookies"), "sid")["value"], json!("0123456789"));
    assert_eq!(named(entry_field(e, "/response/cookies"), "sid")["value"], json!("abcdefghij"));
    assert_eq!(named(entry_field(e, "/request/queryString"), "access_key")["value"], json!("AKIA-1234"));
    assert!(text.contains("AKIA-1234"), "关掉脱敏后查询参数应当是明文");

    let _ = std::fs::remove_file(&path);
    packet_capture::clear(&profile);
}

/// 采集期遮掉的记录：cookies 数组不能假装「没有 Cookie」，要留一条明确的占位。
#[test]
fn har_marks_cookies_masked_at_capture() {
    let profile = format!("export-ckm-{}", uuid::Uuid::new_v4().simple());
    let entries = vec![entry(
        "GET",
        "https://api.example.com/v1/data",
        json!([
            { "name": "Cookie", "value": "********" },
        ]),
        None,
        response(200, "application/json", Some("{}"), 2),
    )];
    let har = json!({ "log": { "version": "1.2", "creator": { "name": "t", "version": "0" }, "entries": entries } });
    packet_capture::import_har(&profile, &har).expect("import");

    let path = std::env::temp_dir().join(format!("forxy-ckm-{}.har", uuid::Uuid::new_v4().simple()));
    let path = path.to_str().expect("utf-8 temp path").to_string();
    // 即使关掉脱敏也回不来 —— 原文从未进过缓冲区。
    let opts = ExportOptions { bodies: true, redact: false, dedupe: false };
    packet_capture::export_to_file(&profile, &path, "har", "all", None, None, &opts).expect("export");
    let text = std::fs::read_to_string(&path).expect("read");
    let doc: Value = serde_json::from_str(&text).expect("parse har");
    // named() 在数组上找不到就返回 Null，这里直接看数组本身。
    let arr = doc
        .pointer("/log/entries/0/request/cookies")
        .and_then(|v| v.as_array())
        .expect("cookies 数组必须存在");
    assert_eq!(arr.len(), 1, "被遮的记录应当留一条占位而不是空数组");
    assert_eq!(arr[0]["name"], json!("********"));
    assert!(arr[0].get("_comment").is_some(), "占位要说明为什么是掩码");

    let _ = std::fs::remove_file(&path);
    packet_capture::clear(&profile);
}
