use forxybrowser_lib::traffic_stats::{CacheDisposition, TrafficStatsData};

#[test]
fn url_labels_keep_path_but_redact_query_values_and_fragments() {
    let label = TrafficStatsData::safe_url_label(
        "https://alice:secret@example.test/assets/app.js?v=build-123&token=private#section",
    );

    assert!(label.contains("example.test/assets/app.js"));
    assert!(label.contains("query-redacted"));
    assert!(!label.contains("alice"));
    assert!(!label.contains("secret"));
    assert!(!label.contains("build-123"));
    assert!(!label.contains("private"));
}

#[test]
fn light_traffic_aggregates_network_and_cache_without_packet_bodies() {
    let mut stats = TrafficStatsData::default();

    let first = stats.record_request(
        "https://cdn.example.test/assets/app.js?v=1",
        "GET",
        "Script",
        Some(0),
    );
    stats.record_finished(&first, Some(200), 0, CacheDisposition::Cached, 2048);

    let second = stats.record_request(
        "https://cdn.example.test/assets/app.js?v=2",
        "GET",
        "Script",
        Some(0),
    );
    stats.record_finished(&second, Some(200), 1200, CacheDisposition::Network, 0);

    let third = stats.record_request(
        "https://cdn.example.test/assets/app.js?v=3",
        "GET",
        "Script",
        Some(0),
    );
    stats.record_finished(&third, Some(204), 0, CacheDisposition::Unknown, 0);

    let snapshot = stats.snapshot();
    assert_eq!(snapshot["totals"]["requests"], 3);
    assert_eq!(snapshot["totals"]["cache_hits"], 1);
    assert_eq!(snapshot["totals"]["network_responses"], 1);
    assert_eq!(snapshot["totals"]["unknown_cache_state"], 1);
    assert_eq!(snapshot["totals"]["response_bytes"], 1200);
    assert_eq!(snapshot["totals"]["estimated_cached_bytes"], 2048);
    assert_eq!(snapshot["totals"]["request_body_bytes_estimate"], 0);
    assert_eq!(snapshot["urls"].as_array().unwrap().len(), 1);
    assert_eq!(snapshot["urls"][0]["requests"], 3);
    assert_eq!(snapshot["urls"][0]["method"], "GET");
}

#[test]
fn request_rows_split_by_method_and_aggregate_body_size_estimates() {
    let mut stats = TrafficStatsData::default();
    let post_a = stats.record_request(
        "https://auth.example.test/api/continue?nonce=one",
        "post",
        "XHR",
        Some(1024),
    );
    stats.record_finished(&post_a, Some(200), 64, CacheDisposition::Network, 0);

    let _post_b = stats.record_request(
        "https://auth.example.test/api/continue?nonce=two",
        "POST",
        "XHR",
        Some(4096),
    );
    let post_unknown = stats.record_request(
        "https://auth.example.test/api/continue?nonce=three",
        "POST",
        "XHR",
        None,
    );
    stats.record_failure(&post_unknown);

    let get = stats.record_request(
        "https://auth.example.test/api/continue?nonce=four",
        "GET",
        "XHR",
        Some(0),
    );
    stats.record_finished(&get, Some(200), 16, CacheDisposition::Network, 0);

    let snapshot = stats.snapshot();
    assert_eq!(snapshot["totals"]["requests"], 4);
    assert_eq!(snapshot["totals"]["request_body_bytes_estimate"], 5120);
    assert_eq!(snapshot["totals"]["request_body_size_unknown_requests"], 1);

    let rows = snapshot["urls"].as_array().unwrap();
    assert_eq!(rows.len(), 2);
    let post = rows.iter().find(|row| row["method"] == "POST").unwrap();
    let get = rows.iter().find(|row| row["method"] == "GET").unwrap();
    assert_eq!(post["requests"], 3);
    assert_eq!(post["request_body_bytes_estimate"], 5120);
    assert_eq!(post["request_body_size_unknown_requests"], 1);
    assert_eq!(post["failed_requests"], 1);
    assert_eq!(get["requests"], 1);
    assert_eq!(get["request_body_bytes_estimate"], 0);
    assert!(!snapshot.to_string().contains("nonce=one"));
}

#[test]
fn request_body_size_uses_only_content_length_and_marks_unknown_bodies() {
    assert_eq!(
        TrafficStatsData::estimate_request_body_bytes(Some("1234"), true),
        Some(1234)
    );
    assert_eq!(
        TrafficStatsData::estimate_request_body_bytes(None, true),
        None
    );
    assert_eq!(
        TrafficStatsData::estimate_request_body_bytes(Some("invalid"), true),
        None
    );
    assert_eq!(
        TrafficStatsData::estimate_request_body_bytes(None, false),
        Some(0)
    );
}
