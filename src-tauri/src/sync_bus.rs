//! Loopback broker for window sync: one TCP connection per browser, one JSON
//! line per input event, copied to the group's other members. The payload is
//! never parsed here — the launcher brokers only because a listener is cheap
//! on this side.

use std::collections::HashMap;
use std::sync::{Arc, Mutex};

use anyhow::{Context, Result};
use serde::{Deserialize, Serialize};
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::net::{TcpListener, TcpStream};
use tokio::sync::mpsc;

/// One connected browser.
struct Member {
    id: u64,
    /// The profile this window runs; the panel names and addresses members by it.
    profile: String,
    /// Held out without leaving: neither sends nor receives while excluded.
    excluded: bool,
    tx: mpsc::Sender<String>,
}

/// Per-member outbound queue depth. A browser that stops reading must not
/// grow the launcher's memory without bound: when a queue is full the
/// stale line is dropped (sync semantics tolerate loss better than lag).
const MEMBER_QUEUE: usize = 256;

#[derive(Default)]
struct State {
    /// group name -> members
    groups: HashMap<String, Vec<Member>>,
    /// group name -> suspended
    paused: HashMap<String, bool>,
    /// group name -> id of the member that published most recently
    driving: HashMap<String, u64>,
    /// group name -> layout last asked for and the area it used. Remembered so a
    /// window that comes up after the layout was chosen is placed too.
    arranged: HashMap<String, (Layout, (i32, i32, i32, i32))>,
    /// profile -> what the page helper last found there.
    helper: HashMap<String, serde_json::Value>,
    /// profile -> the field set the panel was dismissed for. Closing the panel
    /// answers about THIS page; a different field set is a different question.
    helper_dismissed: HashMap<String, String>,
    /// Lines dropped because a member's outbound queue was full (slow or
    /// stuck browser). Logged occasionally; diagnostic only.
    dropped_lines: u64,
    next_id: u64,
}

pub struct Bus {
    pub port: u16,
    pub token: String,
    state: Arc<Mutex<State>>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct MemberStatus {
    pub profile: String,
    pub excluded: bool,
    /// True for the window that published most recently — the one driving.
    pub driving: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct GroupStatus {
    pub group: String,
    pub members: Vec<MemberStatus>,
    pub paused: bool,
}

#[derive(Deserialize)]
struct Hello {
    hello: String,
    #[serde(default)]
    token: String,
    #[serde(default)]
    profile: String,
}

/// How to lay the group's windows out on screen.
#[derive(Debug, Clone, Copy, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Layout {
    /// Side by side in one row. Best for two or three.
    Row,
    /// As square a grid as the count allows.
    Grid,
    /// Overlapping, offset down-right; every title bar stays clickable.
    Cascade,
}

impl Bus {
    /// Binds an ephemeral loopback port and accepts. Loopback only — this
    /// carries the operator's keystrokes.
    pub async fn start(token: String) -> Result<Arc<Bus>> {
        let listener = TcpListener::bind("127.0.0.1:0")
            .await
            .context("bind sync bus")?;
        let port = listener.local_addr()?.port();
        let bus = Arc::new(Bus {
            port,
            token,
            state: Arc::new(Mutex::new(State::default())),
        });
        let accept_bus = bus.clone();
        tokio::spawn(async move {
            loop {
                match listener.accept().await {
                    Ok((stream, _)) => {
                        let b = accept_bus.clone();
                        tokio::spawn(async move { b.serve(stream).await });
                    }
                    Err(e) => {
                        eprintln!("[bus] accept failed: {e}");
                        return;
                    }
                }
            }
        });
        Ok(bus)
    }

    async fn serve(self: Arc<Self>, stream: TcpStream) {
        // Nagle would hold a keystroke back waiting for company.
        let _ = stream.set_nodelay(true);
        let (read_half, mut write_half) = stream.into_split();
        let mut lines = BufReader::new(read_half).lines();

        // Greeting first: loopback is not authorisation, any local process can
        // connect, so the token is what proves this launcher started it.
        let Ok(Some(first)) = lines.next_line().await else {
            return;
        };
        let Ok(hello) = serde_json::from_str::<Hello>(&first) else {
            return;
        };
        if hello.token != self.token {
            eprintln!("[bus] rejected a connection with a bad token");
            return;
        }
        let group = hello.hello;

        let (tx, mut rx) = mpsc::channel::<String>(MEMBER_QUEUE);
        let id = {
            let mut st = self.state.lock().unwrap_or_else(|p| p.into_inner());
            st.next_id += 1;
            let id = st.next_id;
            st.groups.entry(group.clone()).or_default().push(Member {
                id,
                profile: hello.profile.clone(),
                excluded: false,
                tx,
            });
            // A member joining a suspended group must not start acting.
            if *st.paused.get(&group).unwrap_or(&false) {
                let members = st.groups.get(&group).unwrap();
                if let Some(m) = members.iter().find(|m| m.id == id) {
                    let _ = m.tx.try_send("{\"suspended\":true}\n".to_string());
                }
            }
            id
        };

        // Re-place every member, not just the newcomer: slots depend on the count.
        let replay = self
            .state
            .lock()
            .unwrap()
            .arranged
            .get(&group)
            .copied();
        if let Some((layout, area)) = replay {
            self.arrange(&group, layout, area);
        }

        let writer = tokio::spawn(async move {
            while let Some(line) = rx.recv().await {
                if write_half.write_all(line.as_bytes()).await.is_err() {
                    return;
                }
            }
        });

        while let Ok(Some(line)) = lines.next_line().await {
            if line.is_empty() {
                continue;
            }
            // A helper report is for the launcher, not for the group: it
            // describes one page in one window.
            if line.contains("\"helper\"") {
                if let Ok(v) = serde_json::from_str::<serde_json::Value>(&line) {
                    if let Some(h) = v.get("helper") {
                        let mut st = self.state.lock().unwrap_or_else(|p| p.into_inner());
                        st.helper.insert(hello.profile.clone(), h.clone());
                    }
                    continue;
                }
            }
            self.fan_out(&group, id, &line);
        }

        // EOF: the browser closed or died. No heartbeats, no stale entries.
        {
            let mut st = self.state.lock().unwrap_or_else(|p| p.into_inner());
            if let Some(members) = st.groups.get_mut(&group) {
                members.retain(|m| m.id != id);
                if members.is_empty() {
                    st.groups.remove(&group);
                }
            }
            // The window is gone, so its offer goes with it.
            st.helper.remove(&hello.profile);
        }
        writer.abort();
    }

    fn fan_out(&self, group: &str, from: u64, line: &str) {
        let mut st = self.state.lock().unwrap_or_else(|p| p.into_inner());
        if *st.paused.get(group).unwrap_or(&false) {
            return;
        }
        st.driving.insert(group.to_string(), from);
        let Some(members) = st.groups.get(group) else {
            return;
        };
        // An excluded window neither sends nor receives.
        if members.iter().any(|m| m.id == from && m.excluded) {
            return;
        }
        let framed = format!("{line}\n");
        let mut dropped_now = 0u64;
        for m in members {
            // Never back to the sender — that is the echo to avoid.
            if m.id != from && !m.excluded {
                // try_send: a full queue means the member stopped reading —
                // drop the line instead of buffering without bound.
                if let Err(e) = m.tx.try_send(framed.clone()) {
                    if matches!(e, mpsc::error::TrySendError::Full(_)) {
                        dropped_now += 1;
                    }
                }
            }
        }
        if dropped_now > 0 {
            st.dropped_lines += dropped_now;
            if st.dropped_lines % 1000 < dropped_now {
                eprintln!(
                    "[bus] member queues full — dropping lines (total {})",
                    st.dropped_lines
                );
            }
        }
    }

    /// Lays the group's windows out inside `area` (the usable screen). The
    /// launcher assigns slots; each window then moves itself — moving them from
    /// here would need an Accessibility grant on macOS.
    pub fn arrange(&self, group: &str, layout: Layout, area: (i32, i32, i32, i32)) {
        let mut st = self.state.lock().unwrap_or_else(|p| p.into_inner());
        st.arranged.insert(group.to_string(), (layout, area));
        let Some(members) = st.groups.get(group) else {
            return;
        };
        let n = members.len() as i32;
        if n == 0 {
            return;
        }
        let (ax, ay, aw, ah) = area;
        for (i, m) in members.iter().enumerate() {
            let i = i as i32;
            let (x, y, w, h) = match layout {
                Layout::Row => (ax + aw * i / n, ay, aw / n, ah),
                Layout::Grid => {
                    let cols = (n as f64).sqrt().ceil() as i32;
                    let rows = (n + cols - 1) / cols;
                    let (cx, cy) = (i % cols, i / cols);
                    (ax + aw * cx / cols, ay + ah * cy / rows, aw / cols, ah / rows)
                }
                Layout::Cascade => {
                    // A title bar of offset each; the last must still fit.
                    let step = 32.min(ah / (n + 1).max(1));
                    (ax + step * i, ay + step * i, aw * 3 / 4, ah * 3 / 4)
                }
            };
            let line = format!(
                "{{\"bounds\":{{\"x\":{x},\"y\":{y},\"w\":{w},\"h\":{h}}},\"activate\":true}}\n"
            );
            let _ = m.tx.send(line);
        }
    }

    /// Asks every window to close — a browser asked to close writes out its
    /// session and cookies; a killed process does not.
    pub fn stop(&self, group: &str) {
        let st = self.state.lock().unwrap_or_else(|p| p.into_inner());
        if let Some(members) = st.groups.get(group) {
            for m in members {
                let _ = m.tx.send("{\"close\":true}\n".to_string());
            }
        }
    }

    /// What the page helper last found in `profile`, if anything.
    pub fn helper_fields(&self, profile: &str) -> Option<serde_json::Value> {
        self.state.lock().unwrap_or_else(|p| p.into_inner()).helper.get(profile).cloned()
    }

    /// The kinds on offer, comparable between reports. Kinds, not positions —
    /// a page that reflows on scroll is still the same offer.
    fn helper_key(fields: &serde_json::Value) -> String {
        let Some(list) = fields.get("fields").and_then(|f| f.as_array()) else {
            return String::new();
        };
        let mut kinds: Vec<&str> = list
            .iter()
            .filter_map(|f| f.get("kind").and_then(|k| k.as_str()))
            .collect();
        kinds.sort_unstable();
        kinds.join(",")
    }

    /// The operator closed the panel. Remember what it was offering.
    pub fn helper_dismiss(&self, profile: &str) {
        let mut st = self.state.lock().unwrap_or_else(|p| p.into_inner());
        let key = st.helper.get(profile).map(Self::helper_key).unwrap_or_default();
        st.helper_dismissed.insert(profile.to_string(), key);
    }

    /// Every profile with something fillable on screen. `triggers` narrows it to
    /// the kinds wanted (empty = all); filtered here so the setting is live.
    pub fn helper_profiles(&self, triggers: &[String]) -> Vec<String> {
        let st = self.state.lock().unwrap_or_else(|p| p.into_inner());
        st.helper
            .iter()
            .filter(|(profile, v)| {
                // Dismissed and still the same offer. A different step asks for
                // different kinds and so comes back on its own.
                if st.helper_dismissed.get(*profile) == Some(&Self::helper_key(*v)) {
                    return false;
                }
                let Some(fields) = v.get("fields").and_then(|f| f.as_array()) else {
                    return false;
                };
                fields.iter().any(|f| {
                    let kind = f.get("kind").and_then(|k| k.as_str()).unwrap_or("");
                    triggers.is_empty() || triggers.iter().any(|t| t == kind)
                })
            })
            .map(|(k, _)| k.clone())
            .collect()
    }

    /// Tells every window in a group to fill: a command each, so each fills with
    /// its own person. Returns how many were told.
    pub fn fill_group(&self, group: &str) -> usize {
        let st = self.state.lock().unwrap_or_else(|p| p.into_inner());
        let Some(members) = st.groups.get(group) else {
            return 0;
        };
        let mut told = 0;
        for m in members {
            if !m.excluded && m.tx.try_send("{\"fill\":true}\n".to_string()).is_ok() {
                told += 1;
            }
        }
        told
    }

    /// Which group a profile belongs to, if any.
    pub fn group_of(&self, profile: &str) -> Option<String> {
        let st = self.state.lock().unwrap_or_else(|p| p.into_inner());
        for (group, members) in &st.groups {
            if members.iter().any(|m| m.profile == profile) {
                return Some(group.clone());
            }
        }
        None
    }

    /// Tells one profile's window to fill what its helper found.
    pub fn fill(&self, profile: &str) {
        let st = self.state.lock().unwrap_or_else(|p| p.into_inner());
        for members in st.groups.values() {
            for m in members {
                if m.profile == profile {
                    let _ = m.tx.send("{\"fill\":true}\n".to_string());
                }
            }
        }
    }

    pub fn set_excluded(&self, group: &str, profile: &str, excluded: bool) {
        let mut st = self.state.lock().unwrap_or_else(|p| p.into_inner());
        if let Some(members) = st.groups.get_mut(group) {
            for m in members.iter_mut() {
                if m.profile == profile {
                    m.excluded = excluded;
                    // Tell the window too, so it stops performing.
                    let _ = m.tx.send(format!("{{\"suspended\":{excluded}}}\n"));
                }
            }
        }
    }

    pub fn status(&self, group: &str) -> GroupStatus {
        let st = self.state.lock().unwrap_or_else(|p| p.into_inner());
        let driving = st.driving.get(group).copied().unwrap_or(0);
        GroupStatus {
            group: group.to_string(),
            members: st
                .groups
                .get(group)
                .map(|ms| {
                    ms.iter()
                        .map(|m| MemberStatus {
                            profile: m.profile.clone(),
                            excluded: m.excluded,
                            driving: m.id == driving,
                        })
                        .collect()
                })
                .unwrap_or_default(),
            paused: *st.paused.get(group).unwrap_or(&false),
        }
    }

    /// Every live group, most recently driven first. The sync page lists these.
    pub fn groups(&self) -> Vec<GroupStatus> {
        let st = self.state.lock().unwrap_or_else(|p| p.into_inner());
        let mut names: Vec<&String> = st.groups.keys().collect();
        names.sort();
        names
            .into_iter()
            .map(|g| self.status(g))
            .collect()
    }

    /// Suspends or resumes a whole group at once.
    pub fn set_paused(&self, group: &str, paused: bool) {
        let st = self.state.lock().unwrap_or_else(|p| p.into_inner());
        let mut st = st;
        st.paused.insert(group.to_string(), paused);
        if let Some(members) = st.groups.get(group) {
            let line = format!("{{\"suspended\":{paused}}}\n");
            for m in members {
                let _ = m.tx.send(line.clone());
            }
        }
    }
}
