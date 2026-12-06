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
            let id = next_id;
            next_id += 3;
            let mirror_url = url.to_string();
            // A short-lived connection per mirror: member sockets here are the
            // watchers', but writing from this task's socket set is racy — so
            // the fan-out goes through a fresh connection, one per mirror.
            tokio::spawn(async move {
                let Ok((ws, _)) = tokio_tungstenite::connect_async(&target.ws).await else {
                    return;
                };
                let (mut w, mut r) = ws.split();
                // 镜像标签页同样「先开空白页 → 等抓包就位 → 再跳转」（原因见
                // `cdp_min::open_tab`）：带地址创建时主文档请求在采集 worker attach
                // 之前就发出去了，各窗口比对时这一条永远是缺的。
                let mut blank: Option<String> = None;
                let opened = async {
                    let created = mirror_call(
                        &mut w,
                        &mut r,
                        id,
                        None,
                        "Target.createTarget",
                        json!({ "url": "about:blank", "newWindow": false }),
                    )
                    .await
                    .ok_or("createTarget: no response")?;
                    if let Some(err) = created.get("error") {
                        return Err(format!("createTarget: {err}"));
                    }
                    let tid = created
                        .pointer("/result/targetId")
                        .and_then(|v| v.as_str())
                        .ok_or("createTarget: no targetId")?
                        .to_string();
                    blank = Some(tid.clone());
                    let _ = crate::packet_capture::wait_target_ready(
                        &target.profile,
                        &tid,
                        MIRROR_ARM_TIMEOUT,
                    )
                    .await;
                    let attached = mirror_call(
                        &mut w,
                        &mut r,
                        id + 1,
                        None,
                        "Target.attachToTarget",
                        json!({ "targetId": tid, "flatten": true }),
                    )
                    .await
                    .ok_or("attachToTarget: no response")?;
                    if let Some(err) = attached.get("error") {
                        return Err(format!("attachToTarget: {err}"));
                    }
                    let session = attached
                        .pointer("/result/sessionId")
                        .and_then(|v| v.as_str())
                        .ok_or("attachToTarget: no sessionId")?
                        .to_string();
                    let nav = mirror_call(
                        &mut w,
                        &mut r,
                        id + 2,
                        Some(&session),
                        "Page.navigate",
                        json!({ "url": mirror_url }),
                    )
                    .await
                    .ok_or("Page.navigate: no response")?;
                    match nav.get("error") {
                        Some(err) => Err(format!("Page.navigate: {err}")),
                        None => Ok(()),
                    }
                }
                .await;
                if let Err(e) = opened {
                    // 空白页那条路走不通：关掉它，退回直接带地址开（抓不全也先把标签页开出来）。
                    eprintln!(
                        "[tabs] mirror failed on {} ({mirror_url}): {e} — falling back to createTarget(url)",
                        target.profile
                    );
                    if let Some(tid) = blank {
                        let _ = mirror_call(
                            &mut w,
                            &mut r,
                            id + 10,
                            None,
                            "Target.closeTarget",
                            json!({ "targetId": tid }),
                        )
                        .await;
                    }
                    let _ = mirror_call(
                        &mut w,
                        &mut r,
                        id + 11,
                        None,
                        "Target.createTarget",
                        json!({ "url": mirror_url, "newWindow": false }),
                    )
                    .await;
                }
            });
        }
    }
}

/// 镜像标签页等「抓包就位」的上限（同 `cdp_min` 的 `OPEN_TAB_ARM_TIMEOUT`）。
const MIRROR_ARM_TIMEOUT: Duration = Duration::from_millis(1500);

/// 镜像用的短连接上发一条命令、等它回包。回包带 `error` 也照样返回（调用方看）；
/// 等不到回包返回 `None`。
async fn mirror_call<S, R>(
    w: &mut S,
    r: &mut R,
    id: u64,
    session: Option<&str>,
    method: &str,
    params: serde_json::Value,
) -> Option<serde_json::Value>
where
    S: SinkExt<Message> + Unpin,
    R: StreamExt<Item = Result<Message, tokio_tungstenite::tungstenite::Error>> + Unpin,
{
    let mut cmd = json!({ "id": id, "method": method, "params": params });
    if let Some(s) = session {
        cmd["sessionId"] = json!(s);
    }
    w.send(Message::Text(cmd.to_string())).await.ok()?;
    // Drain until the response for our id (or a short idle).
    let deadline = Instant::now() + Duration::from_millis(2500);
    while Instant::now() < deadline {
        let timeout = tokio::time::sleep(Duration::from_millis(200));
        tokio::pin!(timeout);
        tokio::select! {
            _ = &mut timeout => break,
            msg = r.next() => match msg {
                Some(Ok(Message::Text(t))) => {
                    if let Ok(resp) = serde_json::from_str::<serde_json::Value>(&t) {
                        if resp.get("id").and_then(|i| i.as_u64()) == Some(id) {
                            return Some(resp);
                        }
                    }
                }
                Some(Ok(_)) => {}
                _ => break,
            },
        }
    }
    None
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
