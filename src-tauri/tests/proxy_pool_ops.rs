//! Proxy subscription parsing, reconciliation and health-verdict tests.
//!
//! These run as an integration target because the lib unit-test harness is
//! disabled on Windows (see Cargo.toml `[lib] test = false`): only tests/
//! targets get the Common-Controls v6 manifest embedded via build.rs
//! `rustc-link-arg-tests`.

use forxybrowser_lib::proxy_health as ph;
use forxybrowser_lib::proxy_sub::{self as sub, PreviewResult, SubFormat};
use forxybrowser_lib::{set_config_root_for_test, proxy as px};

/// Tests that repoint the config root share one process-global, so they must
/// not interleave. Everything else here is pure and runs unguarded.
static ROOT_LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());

fn endpoints(p: &sub::ParsedSub) -> Vec<String> {
    p.entries
        .iter()
        .map(|e| format!("{}://{}:{}", e.kind, e.host, e.port))
        .collect()
}

/// Minimal profile: `save_raw` mints an id when `meta.id` is empty, which is
/// exactly what the create path does, so no production test hook is needed.
fn make_profile(name: &str) -> String {
    let mut stored = forxybrowser_lib::profile::StoredProfile::default();
    stored
        .config
        .insert("name".into(), serde_json::json!(name));
    forxybrowser_lib::profile::save_raw(&mut stored).unwrap();
    stored.meta.id
}

fn with_temp_root<T>(f: impl FnOnce() -> T) -> T {
    let _g = ROOT_LOCK.lock().unwrap_or_else(|p| p.into_inner());
    let dir = std::env::temp_dir().join(format!("fx-proxy-{}", uuid::Uuid::new_v4()));
    std::fs::create_dir_all(&dir).unwrap();
    set_config_root_for_test(Some(dir.clone()));
    let out = f();
    set_config_root_for_test(None);
    let _ = std::fs::remove_dir_all(&dir);
    out
}

// ---- parsing ----

#[test]
fn plain_lines_parse() {
    let body = "1.2.3.4:1080\nsocks5://u:p@5.6.7.8:1080\n# comment\n\nhttp://9.9.9.9:8080";
    let p = sub::parse_body(body, SubFormat::Plain);
    assert_eq!(p.entries.len(), 3);
    assert_eq!(p.entries[1].username, "u");
    assert_eq!(p.entries[1].password, "p");
    assert!(p.skipped.is_empty());
}

#[test]
fn base64_blob_is_decoded_and_sniffed() {
    use base64::Engine as _;
    let inner = "1.2.3.4:1080\n5.6.7.8:1080";
    let blob = base64::engine::general_purpose::STANDARD.encode(inner);
    assert_eq!(sub::detect_format(&blob), SubFormat::Base64);
    let p = sub::parse_body(&blob, SubFormat::Auto);
    assert_eq!(endpoints(&p), vec!["socks5://1.2.3.4:1080", "socks5://5.6.7.8:1080"]);
}

#[test]
fn clash_block_style_reads_supported_and_reports_rest() {
    let body = "\
port: 7890
proxies:
  - name: \"US 01\"
    type: socks5
    server: 1.2.3.4
    port: 1080
    username: bob
    password: hunter2
  - name: HK
    type: vmess
    server: 5.6.7.8
    port: 443
    uuid: abc
rules:
  - MATCH,DIRECT";
    assert_eq!(sub::detect_format(body), SubFormat::Clash);
    let p = sub::parse_body(body, SubFormat::Auto);
    assert_eq!(endpoints(&p), vec!["socks5://1.2.3.4:1080"]);
    assert_eq!(p.entries[0].name, "US 01");
    assert_eq!(p.entries[0].password, "hunter2");
    assert_eq!(p.entries[0].username, "bob");
    assert_eq!(p.skipped.len(), 1);
    assert_eq!(p.skipped[0].scheme, "vmess");
    assert_eq!(p.skipped[0].name, "HK");
    // `rules:` must not leak in as another proxy.
    assert_eq!(p.entries.len(), 1);
}

#[test]
fn clash_flow_style_parses() {
    let body = "proxies: [{name: a, type: http, server: 1.1.1.1, port: 80}, \
                {name: b, type: socks5, server: 2.2.2.2, port: 1080}]";
    let p = sub::parse_body(body, SubFormat::Clash);
    assert_eq!(endpoints(&p), vec!["http://1.1.1.1:80", "socks5://2.2.2.2:1080"]);
}

#[test]
fn clash_quoted_values_keep_their_hashes() {
    let body = "proxies:\n  - name: \"a #1\"\n    type: http\n    server: 1.1.1.1\n    port: 80 # trailing";
    let p = sub::parse_body(body, SubFormat::Clash);
    assert_eq!(p.entries.len(), 1);
    assert_eq!(p.entries[0].name, "a #1");
    assert_eq!(p.entries[0].port, 80);
}

#[test]
fn clash_missing_port_is_reported_not_dropped() {
    let body = "proxies:\n  - name: bad\n    type: http\n    server: 1.1.1.1";
    let p = sub::parse_body(body, SubFormat::Clash);
    assert!(p.entries.is_empty());
    assert_eq!(p.skipped.len(), 1);
    assert!(
        p.skipped[0].reason.contains("port"),
        "reason should name the problem: {}",
        p.skipped[0].reason
    );
}

#[test]
fn clash_country_code_is_read() {
    let body = "proxies:\n  - {name: a, type: http, server: 1.1.1.1, port: 80, country-code: DE}";
    let p = sub::parse_body(body, SubFormat::Clash);
    assert_eq!(p.entries[0].country, "DE");
}

#[test]
fn share_links_split_supported_from_encrypted() {
    let body = "\
vmess://eyJwcyI6IkhLIn0=
vless://uuid@1.2.3.4:443?type=tcp#Tokyo%20Node
socks5://u:p@5.6.7.8:1080#Home
trojan://pass@9.9.9.9:443#TR";
    let p = sub::parse_body(body, SubFormat::Share);
    assert_eq!(endpoints(&p), vec!["socks5://5.6.7.8:1080"]);
    assert_eq!(p.entries[0].name, "Home");
    let schemes: Vec<&str> = p.skipped.iter().map(|s| s.scheme.as_str()).collect();
    assert!(schemes.contains(&"vmess"));
    assert!(schemes.contains(&"vless"));
    assert!(schemes.contains(&"trojan"));
    // Percent-escapes are decoded for display.
    let vless = p.skipped.iter().find(|s| s.scheme == "vless").unwrap();
    assert_eq!(vless.name, "Tokyo Node");
}

#[test]
fn duplicates_collapse_on_fingerprint() {
    let body = "1.2.3.4:1080#a\n1.2.3.4:1080#b\n1.2.3.4:1080:u:p";
    let p = sub::parse_body(body, SubFormat::Plain);
    // #a and #b are the same exit; the user:pass line is a different one.
    assert_eq!(p.entries.len(), 2);
}

#[test]
fn auto_falls_back_when_sniffing_fails() {
    let p = sub::parse_body("1.2.3.4:1080", SubFormat::Auto);
    assert_eq!(p.entries.len(), 1);
}

#[test]
fn junk_reports_rather_than_silently_succeeding() {
    let p = sub::parse_body("this is not a proxy\nnor is this", SubFormat::Auto);
    assert!(p.entries.is_empty());
    assert_eq!(p.skipped.len(), 1);
    assert_eq!(p.skipped[0].code, "unmatched");
    assert_eq!(p.skipped[0].params, vec!["2".to_string()]);
    assert!(p.skipped[0].reason.contains("did not match"));
}

#[test]
fn encrypted_only_subscription_explains_itself() {
    let body = "vmess://a\nvless://b\ntrojan://c";
    let p = sub::parse_body(body, SubFormat::Auto);
    assert!(p.entries.is_empty());
    assert_eq!(p.skipped.len(), 3);
    assert!(p.skipped[0].reason.contains("http, https and socks5"));
}

#[test]
fn preview_summarizes_the_protocol_mix() {
    let body = "proxies:\n  - {name: a, type: http, server: 1.1.1.1, port: 80, password: s3cret}\n  \
                - {name: b, type: vmess, server: 2.2.2.2, port: 443}\n  \
                - {name: c, type: trojan, server: 3.3.3.3, port: 443}";
    let PreviewResult {
        usable,
        skipped,
        skipped_by_scheme,
        samples,
        ..
    } = sub::preview(body, SubFormat::Auto);
    assert_eq!(usable, 1);
    assert_eq!(skipped, 2);
    assert_eq!(skipped_by_scheme, vec![("trojan".to_string(), 1), ("vmess".to_string(), 1)]);
    assert_eq!(samples.len(), 1);
    assert_eq!(samples[0].kind, "http");
    // A preview must not carry credentials.
    let serialized = serde_json::to_string(&samples[0]).unwrap();
    assert!(!serialized.contains("s3cret"), "preview leaked a password");
}

// ---- reconciliation ----

/// A pasted body (no URL) refreshes entirely offline, so the whole
/// add/update/remove cycle is testable without a network round trip.
#[test]
fn refresh_reconciles_added_updated_and_removed() {
    with_temp_root(|| {
        let rt = tokio::runtime::Runtime::new().unwrap();
        rt.block_on(async {
            let src = sub::save_entry(sub::Subscription {
                name: "test".into(),
                body: "1.2.3.4:1080#one\n5.6.7.8:1080#two".into(),
                format: SubFormat::Plain,
                ..Default::default()
            })
            .unwrap();

            let first = sub::refresh(&src.id).await.unwrap();
            assert_eq!((first.added, first.updated, first.removed), (2, 0, 0));
            assert_eq!(first.usable, 2);

            let stored = px::list().unwrap();
            assert_eq!(stored.len(), 2);
            assert!(stored.iter().all(|p| p.source_id == src.id));
            let one_id = stored.iter().find(|p| p.host == "1.2.3.4").unwrap().id.clone();

            // Second refresh with one node renamed, one gone, one new. The
            // surviving node must keep its id so profile bindings hold.
            let mut src2 = sub::get(&src.id).unwrap().unwrap();
            src2.body = "1.2.3.4:1080#one-renamed\n9.9.9.9:1080#three".into();
            sub::save_entry(src2).unwrap();

            let second = sub::refresh(&src.id).await.unwrap();
            assert_eq!((second.added, second.updated, second.removed), (1, 1, 1));
            let after = px::list().unwrap();
            assert_eq!(after.len(), 2);
            let renamed = after.iter().find(|p| p.host == "1.2.3.4").unwrap();
            assert_eq!(renamed.id, one_id, "a node that stayed must keep its id");
            assert_eq!(renamed.name, "one-renamed");
            assert!(after.iter().all(|p| p.host != "5.6.7.8"), "stale node not retired");

            // A refresh that changes nothing is a no-op, not a rewrite.
            let third = sub::refresh(&src.id).await.unwrap();
            assert_eq!((third.added, third.updated, third.removed), (0, 0, 0));

            let cur = sub::get(&src.id).unwrap().unwrap();
            assert_eq!(cur.last_status, "ok");
            assert_eq!(cur.usable_count, 2);
        });
    });
}

/// Hand-added proxies must survive a subscription refresh untouched, even when
/// they point at the same exit.
#[test]
fn refresh_leaves_manual_entries_alone() {
    with_temp_root(|| {
        let rt = tokio::runtime::Runtime::new().unwrap();
        rt.block_on(async {
            let manual = px::upsert(px::ProxyEntry {
                id: String::new(),
                name: "mine".into(),
                kind: px::ProxyKind::Socks5,
                host: "1.2.3.4".into(),
                port: 1080,
                username: String::new(),
                password: String::new(),
                country: "PL".into(),
                notes: "keep me".into(),
                cipher: String::new(),                use_upstream: false,
                source_id: String::new(),
            })
            .unwrap();

            let src = sub::save_entry(sub::Subscription {
                name: "overlap".into(),
                body: "1.2.3.4:1080".into(),
                format: SubFormat::Plain,
                ..Default::default()
            })
            .unwrap();
            sub::refresh(&src.id).await.unwrap();

            let after = px::list().unwrap();
            assert_eq!(after.len(), 1, "the same exit must not be duplicated");
            let kept = &after[0];
            assert_eq!(kept.id, manual.id);
            assert_eq!(kept.name, "mine", "a manual name must not be overwritten");
            assert_eq!(kept.notes, "keep me");
            assert_eq!(kept.source_id, "", "a manual entry must not be adopted");

            // Deleting the source must not take a manual entry with it.
            assert_eq!(sub::owned_count(&src.id), 0);
            assert_eq!(sub::delete(&src.id).unwrap(), 0);
            assert_eq!(px::list().unwrap().len(), 1);
        });
    });
}

#[test]
fn deleting_a_source_retires_its_nodes_only() {
    with_temp_root(|| {
        let rt = tokio::runtime::Runtime::new().unwrap();
        rt.block_on(async {
            let src = sub::save_entry(sub::Subscription {
                name: "s".into(),
                body: "1.2.3.4:1080\n5.6.7.8:1080".into(),
                format: SubFormat::Plain,
                ..Default::default()
            })
            .unwrap();
            sub::refresh(&src.id).await.unwrap();
            px::upsert(px::ProxyEntry {
                id: String::new(),
                name: "manual".into(),
                kind: px::ProxyKind::Http,
                host: "7.7.7.7".into(),
                port: 8080,
                username: String::new(),
                password: String::new(),
                country: String::new(),
                notes: String::new(),
                cipher: String::new(),                use_upstream: false,
                source_id: String::new(),
            })
            .unwrap();
            assert_eq!(sub::owned_count(&src.id), 2);
            assert_eq!(sub::delete(&src.id).unwrap(), 2);
            let left = px::list().unwrap();
            assert_eq!(left.len(), 1);
            assert_eq!(left[0].host, "7.7.7.7");
        });
    });
}

#[test]
fn refresh_failure_is_recorded_on_the_source() {
    with_temp_root(|| {
        let rt = tokio::runtime::Runtime::new().unwrap();
        rt.block_on(async {
            // Unroutable URL: the refresh must record the error, not panic,
            // and must leave the previously imported nodes in place.
            let src = sub::save_entry(sub::Subscription {
                name: "dead".into(),
                url: "http://127.0.0.1:9/nope".into(),
                ..Default::default()
            })
            .unwrap();
            let out = sub::refresh(&src.id).await.unwrap();
            assert!(out.error.is_some());
            let after = sub::get(&src.id).unwrap().unwrap();
            assert_eq!(after.last_status, "error");
            assert!(!after.last_error.is_empty());
            assert!(after.last_refresh_at.is_some());
        });
    });
}

// ---- health verdict ----

#[test]
fn health_isolates_after_threshold_and_recovers() {
    with_temp_root(|| {
        ph::set_config(ph::HealthConfig {
            isolate_after: 2,
            recover_after: 2,
            ..Default::default()
        })
        .unwrap();
        let id = "p1";

        // Unknown nodes are usable: nobody has proven them broken.
        assert!(ph::usable(id));

        ph::record_result(id, Err("boom".into())).unwrap();
        assert_eq!(ph::records()[0].state, ph::HealthState::Failing);
        assert!(ph::usable(id), "one failure must not park a node");

        ph::record_result(id, Err("boom".into())).unwrap();
        assert_eq!(ph::records()[0].state, ph::HealthState::Isolated);
        assert!(!ph::usable(id));
        assert!(ph::isolated_ids().contains(id));
        assert!(ph::records()[0].isolated_at.is_some());

        // One success is not enough to clear a parked node.
        ph::record_result(id, Ok(12)).unwrap();
        assert_eq!(ph::records()[0].state, ph::HealthState::Isolated);
        assert!(!ph::usable(id));

        ph::record_result(id, Ok(9)).unwrap();
        assert_eq!(ph::records()[0].state, ph::HealthState::Healthy);
        assert!(ph::usable(id));
        assert!(ph::records()[0].isolated_at.is_none());

        // Counters are cumulative, so a flapping node is visible in the UI.
        let rec = &ph::records()[0];
        assert_eq!(rec.checks, 4);
        assert_eq!(rec.failures, 2);
        assert_eq!(rec.latency_ms, Some(9));

        let st = ph::stats();
        assert_eq!(
            (st.total, st.healthy, st.failing, st.isolated),
            (1, 1, 0, 0)
        );

        // Manual reset forgets the verdict entirely.
        ph::reset(id).unwrap();
        assert!(ph::records().is_empty());
        assert!(ph::usable(id));
    });
}

// ---- pool eligibility ----

#[test]
fn pool_skips_parked_nodes_and_reports_why() {
    with_temp_root(|| {
        ph::set_config(ph::HealthConfig {
            isolate_after: 1,
            ..Default::default()
        })
        .unwrap();

        let a = px::upsert(px::ProxyEntry {
            id: String::new(),
            name: "a".into(),
            kind: px::ProxyKind::Socks5,
            host: "10.0.0.1".into(),
            port: 1080,
            username: String::new(),
            password: String::new(),
            country: "US".into(),
            notes: String::new(),
            cipher: String::new(),            use_upstream: false,
            source_id: String::new(),
        })
        .unwrap();
        let b = px::upsert(px::ProxyEntry {
            id: String::new(),
            name: "b".into(),
            kind: px::ProxyKind::Socks5,
            host: "10.0.0.2".into(),
            port: 1080,
            username: String::new(),
            password: String::new(),
            country: "US".into(),
            notes: String::new(),
            cipher: String::new(),            use_upstream: false,
            source_id: String::new(),
        })
        .unwrap();

        let pool = forxybrowser_lib::proxy_pool::save_entry(Default::default()).err();
        assert!(pool.is_some(), "a pool with no members must be refused");

        let pool = forxybrowser_lib::proxy_pool::save_entry(forxybrowser_lib::proxy_pool::ProxyPoolEntry {
            id: String::new(),
            name: "p".into(),
            proxy_ids: vec![a.id.clone(), b.id.clone()],
            strategy: forxybrowser_lib::proxy_pool::PoolStrategy::RoundRobin,
            rotate_on_failure: true,
            notes: String::new(),
        })
        .unwrap();

        let (members, stats) = forxybrowser_lib::proxy_pool::inspect(&pool.id).unwrap();
        assert_eq!(stats.total, 2);
        assert_eq!(stats.eligible, 2);
        assert_eq!(stats.isolated, 0);
        assert!(members.iter().all(|m| m.eligible));

        // Park one node and it must leave the candidate set, both in the
        // preview and in what `next` actually hands out.
        ph::record_result(&a.id, Err("dead".into())).unwrap();
        let (members, stats) = forxybrowser_lib::proxy_pool::inspect(&pool.id).unwrap();
        assert_eq!(stats.eligible, 1);
        assert_eq!(stats.isolated, 1);
        let parked = members.iter().find(|m| m.proxy_id == a.id).unwrap();
        assert!(!parked.eligible);
        assert!(parked.isolated);

        for _ in 0..4 {
            let pick = forxybrowser_lib::proxy_pool::next(&pool.id).unwrap();
            assert_eq!(pick.as_deref(), Some(b.id.as_str()));
        }

        // Park the second one too: the pool has nothing left to offer, and
        // says so instead of silently reusing a known-dead exit.
        ph::record_result(&b.id, Err("dead".into())).unwrap();
        assert_eq!(forxybrowser_lib::proxy_pool::next(&pool.id).unwrap(), None);

        // Un-parking restores it.
        ph::reset(&b.id).unwrap();
        assert_eq!(
            forxybrowser_lib::proxy_pool::next(&pool.id).unwrap().as_deref(),
            Some(b.id.as_str())
        );
    });
}

#[test]
fn deleted_proxy_is_flagged_then_prunable() {
    with_temp_root(|| {
        let a = px::upsert(px::ProxyEntry {
            id: String::new(),
            name: "a".into(),
            kind: px::ProxyKind::Http,
            host: "10.0.0.1".into(),
            port: 8080,
            username: String::new(),
            password: String::new(),
            country: String::new(),
            notes: String::new(),
            cipher: String::new(),            use_upstream: false,
            source_id: String::new(),
        })
        .unwrap();
        let b = px::upsert(px::ProxyEntry {
            id: String::new(),
            name: "b".into(),
            kind: px::ProxyKind::Http,
            host: "10.0.0.2".into(),
            port: 8080,
            username: String::new(),
            password: String::new(),
            country: String::new(),
            notes: String::new(),
            cipher: String::new(),            use_upstream: false,
            source_id: String::new(),
        })
        .unwrap();
        let pool = forxybrowser_lib::proxy_pool::save_entry(forxybrowser_lib::proxy_pool::ProxyPoolEntry {
            id: String::new(),
            name: "p".into(),
            proxy_ids: vec![a.id.clone(), b.id.clone()],
            strategy: forxybrowser_lib::proxy_pool::PoolStrategy::RoundRobin,
            rotate_on_failure: false,
            notes: String::new(),
        })
        .unwrap();

        px::delete(&a.id).unwrap();
        let (members, stats) = forxybrowser_lib::proxy_pool::inspect(&pool.id).unwrap();
        assert_eq!(stats.missing, 1);
        assert_eq!(stats.eligible, 1);
        let ghost = members.iter().find(|m| m.proxy_id == a.id).unwrap();
        assert!(ghost.missing);
        assert!(!ghost.eligible, "a deleted proxy must not be handed out");
        assert!(ghost.endpoint.is_empty());

        let dropped = forxybrowser_lib::proxy_pool::prune_missing(&pool.id).unwrap();
        assert_eq!(dropped, vec![a.id.clone()]);
        let (_, stats) = forxybrowser_lib::proxy_pool::inspect(&pool.id).unwrap();
        assert_eq!(stats.total, 1);
        assert_eq!(stats.missing, 0);
    });
}

#[test]
fn fastest_strategy_prefers_the_lowest_probed_latency() {
    with_temp_root(|| {
        let slow = px::upsert(px::ProxyEntry {
            id: String::new(),
            name: "slow".into(),
            kind: px::ProxyKind::Socks5,
            host: "10.0.0.1".into(),
            port: 1080,
            username: String::new(),
            password: String::new(),
            country: String::new(),
            notes: String::new(),
            cipher: String::new(),            use_upstream: false,
            source_id: String::new(),
        })
        .unwrap();
        let fast = px::upsert(px::ProxyEntry {
            id: String::new(),
            name: "fast".into(),
            kind: px::ProxyKind::Socks5,
            host: "10.0.0.2".into(),
            port: 1080,
            username: String::new(),
            password: String::new(),
            country: String::new(),
            notes: String::new(),
            cipher: String::new(),            use_upstream: false,
            source_id: String::new(),
        })
        .unwrap();
        let unprobed = px::upsert(px::ProxyEntry {
            id: String::new(),
            name: "unprobed".into(),
            kind: px::ProxyKind::Socks5,
            host: "10.0.0.3".into(),
            port: 1080,
            username: String::new(),
            password: String::new(),
            country: String::new(),
            notes: String::new(),
            cipher: String::new(),            use_upstream: false,
            source_id: String::new(),
        })
        .unwrap();

        let pool = forxybrowser_lib::proxy_pool::save_entry(forxybrowser_lib::proxy_pool::ProxyPoolEntry {
            id: String::new(),
            name: "p".into(),
            proxy_ids: vec![slow.id.clone(), fast.id.clone(), unprobed.id.clone()],
            strategy: forxybrowser_lib::proxy_pool::PoolStrategy::Fastest,
            rotate_on_failure: false,
            notes: String::new(),
        })
        .unwrap();

        ph::record_result(&slow.id, Ok(400)).unwrap();
        ph::record_result(&fast.id, Ok(30)).unwrap();
        for _ in 0..3 {
            assert_eq!(
                forxybrowser_lib::proxy_pool::next(&pool.id).unwrap().as_deref(),
                Some(fast.id.as_str())
            );
        }

        // The unprobed node must rank behind every node that has answered,
        // even once the fast one is parked.
        ph::set_config(ph::HealthConfig {
            isolate_after: 1,
            ..Default::default()
        })
        .unwrap();
        ph::record_result(&fast.id, Err("dead".into())).unwrap();
        assert_eq!(
            forxybrowser_lib::proxy_pool::next(&pool.id).unwrap().as_deref(),
            Some(slow.id.as_str()),
            "an unprobed node must not win over a measured one"
        );
    });
}

#[test]
fn pool_export_import_round_trips_without_passwords() {
    with_temp_root(|| {
        let a = px::upsert(px::ProxyEntry {
            id: String::new(),
            name: "a".into(),
            kind: px::ProxyKind::Socks5,
            host: "10.0.0.1".into(),
            port: 1080,
            username: "bob".into(),
            password: "hunter2".into(),
            country: "US".into(),
            notes: String::new(),
            cipher: String::new(),            use_upstream: false,
            source_id: String::new(),
        })
        .unwrap();
        let pool = forxybrowser_lib::proxy_pool::save_entry(forxybrowser_lib::proxy_pool::ProxyPoolEntry {
            id: String::new(),
            name: "exported".into(),
            proxy_ids: vec![a.id.clone()],
            strategy: forxybrowser_lib::proxy_pool::PoolStrategy::RoundRobin,
            rotate_on_failure: true,
            notes: "n".into(),
        })
        .unwrap();

        let mut data = forxybrowser_lib::proxy_pool::export(&pool.id).unwrap();
        data.name = "imported".into();
        // Simulate a different install: the exported member does not exist here.
        px::delete(&a.id).unwrap();

        let (created, made) = forxybrowser_lib::proxy_pool::import(data).unwrap();
        assert_eq!(created.name, "imported");
        assert_eq!(made, 1);
        let all = px::list().unwrap();
        assert_eq!(all.len(), 1);
        assert_eq!(all[0].host, "10.0.0.1");
        assert_eq!(all[0].username, "bob");
        assert_eq!(
            all[0].password, "",
            "an export must not carry passwords across installs"
        );
    });
}

#[test]
fn pool_assign_binds_one_exit_per_profile() {
    with_temp_root(|| {
        let a = px::upsert(px::ProxyEntry {
            id: String::new(),
            name: "a".into(),
            kind: px::ProxyKind::Http,
            host: "10.0.0.1".into(),
            port: 8080,
            username: String::new(),
            password: String::new(),
            country: String::new(),
            notes: String::new(),
            cipher: String::new(),            use_upstream: false,
            source_id: String::new(),
        })
        .unwrap();
        let b = px::upsert(px::ProxyEntry {
            id: String::new(),
            name: "b".into(),
            kind: px::ProxyKind::Http,
            host: "10.0.0.2".into(),
            port: 8080,
            username: String::new(),
            password: String::new(),
            country: String::new(),
            notes: String::new(),
            cipher: String::new(),            use_upstream: false,
            source_id: String::new(),
        })
        .unwrap();
        let pool = forxybrowser_lib::proxy_pool::save_entry(forxybrowser_lib::proxy_pool::ProxyPoolEntry {
            id: String::new(),
            name: "p".into(),
            proxy_ids: vec![a.id.clone(), b.id.clone()],
            strategy: forxybrowser_lib::proxy_pool::PoolStrategy::RoundRobin,
            rotate_on_failure: true,
            notes: String::new(),
        })
        .unwrap();

        // Two profiles, two members: they must land on different exits.
        let p1 = make_profile("one");
        let p2 = make_profile("two");
        let out = forxybrowser_lib::proxy_pool::assign(&pool.id, &[p1.clone(), p2.clone()]).unwrap();
        assert_eq!(out.assigned, 2);
        assert_eq!(out.skipped, 0);
        let bound: Vec<&str> = out.bindings.iter().map(|(_, pid)| pid.as_str()).collect();
        assert!(bound.contains(&a.id.as_str()));
        assert!(bound.contains(&b.id.as_str()));

        let stored = forxybrowser_lib::profile::load_raw(&p1).unwrap();
        assert_eq!(stored.meta.proxy_id.as_deref(), Some(a.id.as_str()));

        // Both members parked: assigning must skip, not share a dead exit.
        ph::set_config(ph::HealthConfig {
            isolate_after: 1,
            ..Default::default()
        })
        .unwrap();
        ph::record_result(&a.id, Err("dead".into())).unwrap();
        ph::record_result(&b.id, Err("dead".into())).unwrap();
        let p3 = make_profile("three");
        let out = forxybrowser_lib::proxy_pool::assign(&pool.id, &[p3.clone()]).unwrap();
        assert_eq!(out.assigned, 0);
        assert_eq!(out.skipped, 1);
        assert!(out.errors[0].contains("no eligible proxy"));

        let n = forxybrowser_lib::proxy_pool::unbind(&[p1.clone(), p2.clone()]).unwrap();
        assert_eq!(n, 2);
        assert!(forxybrowser_lib::profile::load_raw(&p1)
            .unwrap()
            .meta
            .proxy_id
            .is_none());
    });
}
