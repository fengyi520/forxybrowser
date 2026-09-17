//! Tab mirroring for a sync group, launcher-side over CDP.
//!
//! When the group's tabs-sync switch is on, a page opened in any member
//! window is opened in all of them: each member's browser-level CDP socket
//! is watched for `Target.targetCreated`, and a matching `Target.createTarget`
//! is fanned out to the other members. A short per-URL window suppresses the
//! echo (the mirrored tab is itself a new target in the receiving window).

use std::collections::{HashMap, HashSet};
use std::sync::Mutex;
use std::time::{Duration, Instant};

use futures_util::{SinkExt, StreamExt};
use serde_json::json;
use tokio_tungstenite::tungstenite::Message;

/// A mirrorable member: profile name + browser-level WS endpoint.
#[derive(Debug, Clone)]
pub struct TabMember {
    pub profile: String,
    /// The `webSocketDebuggerUrl` of the browser endpoint.
    pub ws: String,
}

struct GroupTabs {
    enabled: bool,
    members: Vec<TabMember>,
    /// Kills the watcher tasks when the group is dropped.
    halt: tokio::sync::watch::Sender<bool>,
}

#[derive(Default)]
struct Hub {
    /// group name -> state
    groups: Mutex<HashMap<String, GroupTabs>>,
    /// URL already fanned out recently, to break the mirror echo.
    recent: Mutex<HashMap<String, Instant>>,
}

static HUB: std::sync::OnceLock<Hub> = std::sync::OnceLock::new();

fn hub() -> &'static Hub {
    HUB.get_or_init(Hub::default)
}

const ECHO_WINDOW: Duration = Duration::from_secs(6);
const SKIP_PREFIXES: [&str; 5] = ["about:blank", "devtools://", "chrome://", "chrome-devtools://", "edge://"];

/// Register a group and start watching its members. Replaces any previous
/// registration for the same group.
pub fn attach(group: &str, members: Vec<TabMember>) {
    detach(group);
    let (halt, haltrx) = tokio::sync::watch::channel(false);
    let state = GroupTabs {
        enabled: true,
        members: members.clone(),
        halt,
    };
    hub().groups.lock().unwrap_or_else(|p| p.into_inner()).insert(group.to_string(), state);

    let member_count = members.len();
    // One watcher per member: it listens on the shared connection and sends
    // fan-out commands through a fresh connection per mirrored page.
    for member in members {
        let group = group.to_string();
        let mut haltrx = haltrx.clone();
        crate::spawn::detach(async move {
            tokio::select! {
                _ = watch_member(&group, &member) => {}
                _ = haltrx.changed() => {}
            }
        });
    }
    eprintln!("[tabs] group '{group}': watching {member_count} member(s)");
}

/// Stop watching a group and drop its state.
pub fn detach(group: &str) {
    if let Some(st) = hub().groups.lock().unwrap_or_else(|p| p.into_inner()).remove(group) {
        let _ = st.halt.send(true);
        eprintln!("[tabs] group '{group}': detached");
    }
}

pub fn set_enabled(group: &str, on: bool) {
    if let Some(st) = hub().groups.lock().unwrap_or_else(|p| p.into_inner()).get_mut(group) {
        st.enabled = on;
        eprintln!("[tabs] group '{group}': tabs sync {}", if on { "on" } else { "off" });
    }
}

pub fn is_enabled(group: &str) -> bool {
    hub().groups
        .lock()
        .unwrap()
        .get(group)
        .map(|st| st.enabled)
        .unwrap_or(false)
}

/// Is this profile part of a tabs-synced group?
pub fn group_of(profile: &str) -> Option<String> {
    let groups = hub().groups.lock().unwrap_or_else(|p| p.into_inner());
    for (g, st) in groups.iter() {
        if st.members.iter().any(|m| m.profile == profile) {
            return Some(g.clone());
        }
    }
    None
}

/// One member's watcher: listen for new pages, fan them out.
async fn watch_member(group: &str, member: &TabMember) {
    let (ws, _) = match tokio_tungstenite::connect_async(&member.ws).await {
        Ok(v) => v,
        Err(e) => {
            eprintln!("[tabs] {} connect failed: {e}", member.profile);
            return;
        }
    };
    let (mut write, mut read) = ws.split();

    // Discover targets so targetCreated arrives for every page.
    let discover = json!({
        "id": 1,
        "method": "Target.setDiscoverTargets",
        "params": { "discover": true }
    });
    if write.send(Message::Text(discover.to_string())).await.is_err() {
        return;
    }

    let mut next_id = 100u64;
    while let Some(msg) = read.next().await {
        let Ok(Message::Text(text)) = msg else { continue };
        let Ok(v) = serde_json::from_str::<serde_json::Value>(&text) else { continue };
        if v.get("method").and_then(|m| m.as_str()) != Some("Target.targetCreated") {
            continue;
        }
        let Some(ti) = v.pointer("/params/targetInfo") else { continue };
        if ti.get("type").and_then(|t| t.as_str()) != Some("page") {
            continue;
        }
        let url = ti.get("url").and_then(|u| u.as_str()).unwrap_or("");
        if url.is_empty() || SKIP_PREFIXES.iter().any(|p| url.starts_with(p)) {
            continue;
        }
        if !is_enabled(group) {
            continue;
        }
        // Echo guard: a URL we just fanned out arrives as a new target in the
        // receiving windows; skip it everywhere within the window.
        if !mark_synced(url) {
            continue;
        }
        eprintln!("[tabs] '{group}' {} opened {url} — mirroring", member.profile);

        // Fan out createTarget to every other member through their own socket.
        let targets: Vec<TabMember> = {
            let groups = hub().groups.lock().unwrap_or_else(|p| p.into_inner());
            groups
                .get(group)
                .map(|st| {
                    st.members
                        .iter()
                        .filter(|m| m.profile != member.profile)
                        .cloned()
                        .collect()
                })
                .unwrap_or_default()
        };
        for target in targets {
            next_id += 1;
            let cmd = json!({
                "id": next_id,
                "method": "Target.createTarget",
                "params": { "url": url, "newWindow": false }
            });
            // A short-lived connection per command: member sockets here are the
            // watchers', but writing from this task's socket set is racy — so
            // the fan-out goes through a fresh connection, one per mirror.
            tokio::spawn(async move {
                if let Ok((ws, _)) = tokio_tungstenite::connect_async(&target.ws).await {
                    let (mut w, mut r) = ws.split();
                    if w.send(Message::Text(cmd.to_string())).await.is_ok() {
                        // Drain until the response for our id (or a short idle).
                        let deadline = Instant::now() + Duration::from_millis(1500);
                        while Instant::now() < deadline {
                            let timeout = tokio::time::sleep(Duration::from_millis(200));
                            tokio::pin!(timeout);
                            tokio::select! {
                                _ = &mut timeout => break,
                                msg = r.next() => {
                                    match msg {
                                        Some(Ok(Message::Text(t))) => {
                                            if let Ok(resp) = serde_json::from_str::<serde_json::Value>(&t) {
                                                if resp.get("id").and_then(|i| i.as_u64()) == Some(next_id) {
                                                    if resp.get("error").is_some() {
                                                        eprintln!("[tabs] createTarget failed on {}: {resp}", target.profile);
                                                    }
                                                    break;
                                                }
                                            }
                                        }
                                        _ => break,
                                    }
                                }
                            }
                        }
                    }
                }
            });
        }
    }
}

/// True = first sighting, go ahead. False = seen inside the echo window.
fn mark_synced(url: &str) -> bool {
    let mut recent = hub().recent.lock().unwrap_or_else(|p| p.into_inner());
    let now = Instant::now();
    recent.retain(|_, at| now.duration_since(*at) < ECHO_WINDOW);
    if let Some(at) = recent.get(url) {
        if now.duration_since(*at) < ECHO_WINDOW {
            return false;
        }
    }
    recent.insert(url.to_string(), now);
    true
}

/// URLs currently inside the echo window (used to avoid double-marking when
/// several windows open the same link at once). Not currently needed by
/// callers; kept for symmetry with `mark_synced`.
pub fn recently_synced_urls() -> HashSet<String> {
    let recent = hub().recent.lock().unwrap_or_else(|p| p.into_inner());
    recent.keys().cloned().collect()
}
