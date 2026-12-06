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
