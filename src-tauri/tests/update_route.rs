//! The launcher's update traffic and the OS proxy: which route is picked, the
//! proxy URL handed to reqwest, and the liveness probe.

use std::net::TcpListener;
use std::time::{Duration, Instant};

use forxybrowser_lib::proxy::{self, ProxyKind};
use forxybrowser_lib::update_route::{alive, route_for, UpdateRoute};

const LOCAL: &str = "127.0.0.1:10808";

fn entry(raw: &str) -> proxy::ProxyEntry {
    proxy::from_system(raw).expect("parses")
}

#[test]
fn a_live_os_proxy_is_used_and_a_dead_one_goes_direct() {
    // The `is_alive` answer is a parameter, so neither case needs a proxy client.
    let route = route_for(Some(LOCAL), |_| true);
    let UpdateRoute::Proxy(entry) = route else {
        panic!("a live proxy must be used, got {route:?}");
    };
    assert_eq!((entry.host.as_str(), entry.port), ("127.0.0.1", 10808));

    assert!(matches!(route_for(Some(LOCAL), |_| false), UpdateRoute::Direct));
}

#[test]
fn no_or_unparseable_os_proxy_keeps_the_client_defaults() {
    assert!(matches!(route_for(None, |_| true), UpdateRoute::Default));
    // Nothing to dial: the proxy must not be probed at all.
    let route = route_for(Some("not a proxy"), |_| panic!("probed without a proxy"));
    assert!(matches!(route, UpdateRoute::Default));
}

#[test]
fn segmented_os_proxy_strings_prefer_https() {
    // Windows writes `http=…;https=…;socks=…` when the schemes differ.
    let raw = "http=127.0.0.1:8080;https=127.0.0.1:8443;socks=127.0.0.1:1080";
    let UpdateRoute::Proxy(entry) = route_for(Some(raw), |_| true) else {
        panic!("expected the https hop");
    };
    assert_eq!((entry.host.as_str(), entry.port), ("127.0.0.1", 8443));
}

#[test]
fn proxy_url_spells_out_schemes_and_credentials() {
    let mut http = entry(LOCAL);
    assert_eq!(proxy::proxy_url(&http), "http://127.0.0.1:10808");

    http.kind = ProxyKind::Socks5;
    assert_eq!(proxy::proxy_url(&http), "socks5h://127.0.0.1:10808");

    http.kind = ProxyKind::Https;
    http.username = "u@ser".into();
    http.password = "p:ss/word".into();
    assert_eq!(
        proxy::proxy_url(&http),
        "https://u%40ser:p%3Ass%2Fword@127.0.0.1:10808"
    );
}

#[test]
fn alive_is_true_for_a_listener_and_false_for_a_closed_port() {
    let listener = TcpListener::bind("127.0.0.1:0").expect("bind");
    let open = listener.local_addr().expect("addr").port();

    let mut e = entry(LOCAL);
    e.port = open;
    assert!(alive(&e));

    // Bind, read the port, let the listener go: nothing listens there now.
    let closed = {
        let probe = TcpListener::bind("127.0.0.1:0").expect("bind");
        probe.local_addr().expect("addr").port()
    };
    e.port = closed;
    let started = Instant::now();
    assert!(!alive(&e));
    // Loopback answers "refused" at once; only the 400 ms cap may show.
    assert!(started.elapsed() < Duration::from_secs(2));

    // A host that does not resolve is not alive either.
    e.host = "no.such.host.invalid".into();
    assert!(!alive(&e));
}
