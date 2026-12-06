// Follow coherence.rs: use the public library in a tests/ integration target,
// so build.rs embeds the Windows Common-Controls manifest in the test binary.
use forxybrowser_lib::packet_capture::record_matches;
use forxybrowser_lib::packet_store::{parse_console_query, PacketQuery, PacketRecord, PacketStore};
use serde_json::json;

fn record() -> PacketRecord {
    serde_json::from_value(json!({
        "id": "search", "profile_id": "prof", "ts": "2026-12-04T00:00:00Z",
        "url": "https://api.example.com/url-only", "method": "POST", "type": "XHR",
        "status": 404, "mime_type": "application/json",
        "request_headers": {"X-Request-Only": "Request Header Value"},
        "response_headers": {"X-Response-Only": "Response Header Value"},
        "post_data": "Request Only say \"Hello World\" don't panic",
        "body_text": "Response Only hello scattered world",
        "response_body_b64": "binary-only", "body_truncated": false,
        "duration_ms": 1500
    }))
    .unwrap()
}

#[test]
fn directed_fields_respect_boundaries_and_case() {
    let r = record();
    for (field, hits, misses) in [
        (
            "body",
            vec!["REQUEST ONLY", "response only"],
            vec!["url-only", "x-request-only", "binary-only", "only response"],
        ),
        (
            "request_body",
            vec!["REQUEST ONLY"],
            vec![
                "response only",
                "request header value",
                "url-only",
                "binary-only",
            ],
        ),
        (
            "response_body",
            vec!["RESPONSE ONLY"],
            vec![
                "request only",
                "response header value",
                "url-only",
                "binary-only",
            ],
        ),
        (
            "header",
            vec![
                "x-request-only",
                "X-RESPONSE-ONLY",
                "request header value",
                "RESPONSE HEADER VALUE",
            ],
            vec![
                "url-only",
                "Request Only",
                "Response Only",
                "binary-only",
                "request-only response-only",
            ],
        ),
    ] {
        for needle in hits {
            let q: PacketQuery = serde_json::from_value(json!({field: needle})).unwrap();
            assert!(record_matches(&r, &q), "{field}: {needle}");
        }
        for needle in misses {
            let q: PacketQuery = serde_json::from_value(json!({field: needle})).unwrap();
            assert!(!record_matches(&r, &q), "{field}: {needle}");
        }
    }
    let q: PacketQuery = serde_json::from_value(json!({
        "body": "request only", "request_body": "request only",
        "response_body": "response only", "header": "x-response-only",
        "q": "url-only request response"
    }))
    .unwrap();
    assert!(record_matches(&r, &q));
    let q = PacketQuery {
        request_body: Some("missing".into()),
        ..q
    };
    assert!(
        !record_matches(&r, &q),
        "directed filters must AND together"
    );
}

#[test]
fn missing_bodies_and_headers_do_not_match_directed_search() {
    let mut r = record();
    r.post_data = None;
    r.body_text = None;
    r.request_headers = json!(null);
    r.response_headers = json!({});
    for field in ["body", "request_body", "response_body", "header"] {
        let q = serde_json::from_value(json!({field: "only"})).unwrap();
        assert!(!record_matches(&r, &q), "{field}");
        let q = serde_json::from_value(json!({field: ""})).unwrap();
        assert!(record_matches(&r, &q), "empty {field} is ignored");
    }
}

#[test]
fn console_fields_and_aliases_are_distinct() {
    let q = parse_console_query(
        "url:url-only body:Only request:Request response:Response header:X-Request type:XHR mime:json method:post host:example.com status:4XX",
        Some(17),
    );
    assert_eq!(q.limit, Some(17));
    assert_eq!(q.url.as_deref(), Some("url-only"));
    assert_eq!(q.body.as_deref(), Some("Only"));
    assert_eq!(q.request_body.as_deref(), Some("Request"));
    assert_eq!(q.response_body.as_deref(), Some("Response"));
    assert_eq!(q.header.as_deref(), Some("X-Request"));
    assert_eq!(q.kind.as_deref(), Some("XHR"));
    assert_eq!(q.mime.as_deref(), Some("json"));
    assert_eq!(q.method.as_deref(), Some("POST"));
    assert_eq!(q.domain.as_deref(), Some("example.com"));
    assert_eq!(q.status.as_deref(), Some("4xx"));
    assert!(q.q.is_none());
    assert!(record_matches(&record(), &q));
    let q = parse_console_query("req:Request res:Response headers:X-Response", None);
    assert_eq!(q.request_body.as_deref(), Some("Request"));
    assert_eq!(q.response_body.as_deref(), Some("Response"));
    assert_eq!(q.header.as_deref(), Some("X-Response"));
    assert!(record_matches(&record(), &q));
    assert!(!record_matches(
        &record(),
        &parse_console_query("type:json", None)
    ));
}

#[test]
fn phrases_escape_quotes_and_keep_apostrophes_literal() {
    let q = parse_console_query(
        r#"request:"say \"Hello World\" don't panic" header:'Response Header Value' don't url-only"#,
        None,
    );
    assert_eq!(
        q.request_body.as_deref(),
        Some("say \"Hello World\" don't panic")
    );
    assert_eq!(q.header.as_deref(), Some("Response Header Value"));
    assert_eq!(q.q.as_deref(), Some("don't url-only"));
    assert!(record_matches(&record(), &q));
    let q = parse_console_query("don't request:Only res:Response", None);
    assert_eq!(q.q.as_deref(), Some("don't"));
    assert_eq!(q.request_body.as_deref(), Some("Only"));
    assert_eq!(q.response_body.as_deref(), Some("Response"));
    let q = parse_console_query(r#"request:"unterminated phrase"#, None);
    assert_eq!(q.request_body.as_deref(), Some("unterminated phrase"));
    let q = parse_console_query(
        r#"request:"C:\temp\\folder" word'part header:X-Request"#,
        None,
    );
    assert_eq!(q.request_body.as_deref(), Some(r"C:\temp\folder"));
    assert_eq!(q.q.as_deref(), Some("word'part"));
    assert_eq!(q.header.as_deref(), Some("X-Request"));
}

#[test]
fn full_text_keeps_whitespace_and_semantics() {
    let r = record();
    for input in ["url-only X-Request-Only response", r#""hello world""#] {
        assert!(
            record_matches(&r, &parse_console_query(input, None)),
            "{input}"
        );
    }
    assert!(!record_matches(
        &r,
        &parse_console_query("url-only missing", None)
    ));
    assert!(
        !record_matches(&r, &parse_console_query(r#"response:"hello world""#, None)),
        "directed phrases must be contiguous"
    );
    assert!(record_matches(
        &r,
        &PacketQuery {
            q: Some("HELLO world".into()),
            ..Default::default()
        }
    ));
}

#[test]
fn quantities_require_finite_nonnegative_decimals_and_valid_units() {
    for (input, size) in [
        ("0", 0),
        ("2KB", 2048),
        (".5m", 524288),
        ("1.5b", 2),
        ("12", 12),
    ] {
        assert_eq!(
            parse_console_query(&format!("larger-than:{input}"), None).min_size,
            Some(size)
        );
    }
    for (input, ms) in [("0ms", 0), ("1.5S", 1500), (".5s", 500), ("12", 12)] {
        assert_eq!(
            parse_console_query(&format!("slower-than:{input}"), None).slower_than,
            Some(ms)
        );
    }
    let q = parse_console_query(r#"larger-than:" 1.5 KB " slower-than:".5 s""#, None);
    assert_eq!(q.min_size, Some(1536));
    assert_eq!(q.slower_than, Some(500));
    for prefix in ["larger-than", "slower-than"] {
        for invalid in [
            "-1",
            "+1",
            "NaN",
            "inf",
            "Infinity",
            "1e3",
            "1.",
            "1..2",
            "1gb",
            "1minutes",
            "1e309",
            "9007199254740992",
            "999999999999999999999999999999999999999999",
        ] {
            let input = format!("{prefix}:{invalid}");
            let q = parse_console_query(&input, None);
            assert!(q.min_size.is_none() && q.slower_than.is_none(), "{input}");
            assert_eq!(
                q.q.as_deref(),
                Some(input.to_lowercase().as_str()),
                "{input}"
            );
        }
    }
    let q = parse_console_query(
        "larger-than:2kb larger-than:nope slower-than:1s slower-than:2minutes",
        None,
    );
    assert_eq!(q.min_size, Some(2048));
    assert_eq!(q.slower_than, Some(1000));
    assert_eq!(
        q.q.as_deref(),
        Some("larger-than:nope slower-than:2minutes")
    );
}

#[test]
fn malformed_status_and_empty_conditions_remain_search_terms() {
    for invalid in [
        ">400", "<=400", ">=600", "600", "099", "6xx", "bogus", ">=NaN", ">=+400", "400.0", "0x190",
    ] {
        let input = format!("status:{invalid}");
        let q = parse_console_query(&input, None);
        assert!(q.status.is_none(), "{input}");
        assert_eq!(q.q.as_deref(), Some(input.to_lowercase().as_str()));
    }
    let q = parse_console_query("method:123 method:POST-GET", None);
    assert!(q.method.is_none());
    assert_eq!(q.q.as_deref(), Some("method:123 method:post-get"));
    let q = parse_console_query("status: body: request:\"\" strange:value login", None);
    assert!(q.status.is_none() && q.body.is_none() && q.request_body.is_none());
    assert!(q.q.as_deref().unwrap().contains("strange:value login"));
}

#[test]
fn indexed_status_queries_equal_full_scan_including_uppercase_classes() {
    let mut store = PacketStore::new();
    let mut records = Vec::new();
    for status in [
        None,
        Some(0),
        Some(99),
        Some(100),
        Some(199),
        Some(200),
        Some(299),
        Some(300),
        Some(399),
        Some(400),
        Some(404),
        Some(499),
        Some(500),
        Some(599),
        Some(600),
        Some(u16::MAX),
    ] {
        for failed in [false, true] {
            let mut r = record();
            r.id = format!("{status:?}-{failed}");
            r.status = status;
            r.error = failed.then(|| "failed".into());
            store.insert(r.clone());
            records.push(r);
        }
    }
    for status in [
        "1xx", "4XX", "5Xx", "ERROR", ">=100", ">=199", ">=400", ">=599", "<100", "<200", "<401",
        "<599", "404",
    ] {
        for parsed in [false, true] {
            let q = if parsed {
                parse_console_query(&format!("status:{status} type:XHR request:Request"), None)
            } else {
                PacketQuery {
                    status: Some(status.into()),
                    kind: Some("xhr".into()),
                    request_body: Some("Request".into()),
                    ..Default::default()
                }
            };
            let mut expected: Vec<_> = records
                .iter()
                .filter(|r| record_matches(r, &q))
                .map(|r| r.id.clone())
                .collect();
            let mut actual: Vec<_> = store
                .query(&q, |r| record_matches(r, &q))
                .rows
                .iter()
                .map(|r| r.id.clone())
                .collect();
            expected.sort();
            actual.sort();
            assert_eq!(actual, expected, "{status}, parsed={parsed}");
        }
    }
    assert!(!record_matches(
        &record(),
        &PacketQuery {
            status: Some("5XX".into()),
            ..Default::default()
        }
    ));
    assert!(record_matches(
        &record(),
        &PacketQuery {
            status: Some("4XX".into()),
            ..Default::default()
        }
    ));
}
