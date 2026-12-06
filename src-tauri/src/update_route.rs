//! How the launcher's own update traffic reaches GitHub.
//!
//! The app builds `reqwest` without its system-proxy feature, so on its own a
//! client only honours `HTTP(S)_PROXY`-style environment variables. Users who
//! need a local proxy client to reach GitHub switch it on as the *system*
//! proxy, so the update check and the update download follow that proxy — but
//! only while something actually listens there. A system proxy left switched
//! on with its client closed must not turn every update into a dead-port
//! error: that case goes direct instead.

use std::net::{TcpStream, ToSocketAddrs};
use std::time::Duration;

use crate::proxy::{self, ProxyEntry};

/// Where an update request should be sent.
#[derive(Debug)]
pub enum UpdateRoute {
    /// Through the OS proxy, which is switched on and answering.
    Proxy(ProxyEntry),
    /// The OS proxy is switched on but nothing listens there: go direct.
    Direct,
    /// No OS proxy is configured: leave the client's own defaults.
    Default,
}

/// Pick the route for a raw OS proxy string (`settings::system_proxy()`).
///
/// `is_alive` is a parameter so the decision can be tested without a proxy
/// client running; `now` passes the real probe.
pub fn route_for(raw: Option<&str>, is_alive: impl Fn(&ProxyEntry) -> bool) -> UpdateRoute {
    let Some(entry) = raw.and_then(proxy::from_system) else {
        return UpdateRoute::Default;
    };
    if is_alive(&entry) {
        UpdateRoute::Proxy(entry)
    } else {
        UpdateRoute::Direct
    }
}

/// The route for right now: read the OS proxy setting and probe it.
pub fn now() -> UpdateRoute {
    route_for(crate::settings::system_proxy().as_deref(), alive)
}

/// Whether something accepts TCP connections on the proxy's `host:port`.
pub fn alive(entry: &ProxyEntry) -> bool {
    let Ok(addrs) = (entry.host.as_str(), entry.port).to_socket_addrs() else {
        return false;
    };
    // A closed local port answers "refused" at once; a host slower than this
    // is not a usable proxy for a download anyway.
    addrs
        .map(|addr| TcpStream::connect_timeout(&addr, Duration::from_millis(400)).is_ok())
        .any(|ok| ok)
}
