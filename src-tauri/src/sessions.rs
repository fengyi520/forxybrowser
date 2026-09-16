//! Multi-session persistence for the AI Agent (item 6).
//! Each session = meta + an ordered message array, persisted to
//! <config_root>/agent_sessions.json so a conversation can be closed,
//! reopened and audited across app restarts. Purely conversational text, so
//! plain JSON is fine (same trust level as agent_memory).

use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::collections::BTreeMap;

use crate::store;

const SESSION_FILE_NAME: &str = "agent_sessions.json";
/// Hard cap on stored sessions so the file stays bounded; oldest-by-update is
/// evicted when a new session would exceed it.
const MAX_SESSIONS: usize = 80;

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Session {
    pub id: String,
    pub name: String,
    /// Free-form scope: "general" or a profile/account tag such as
    /// "profile:abc-123" / "group:养号A组". Injected into the system prompt
    /// so each session keeps its own project/account context isolated.
    pub scope: String,
    pub created_at: u64,
    pub updated_at: u64,
    /// Ordered chat history (user/assistant/tool; system prompt excluded).
    pub messages: Vec<Value>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct SessionMeta {
    pub id: String,
    pub name: String,
    pub scope: String,
    pub created_at: u64,
    pub updated_at: u64,
    pub message_count: usize,
}

fn now() -> u64 {
    chrono::Utc::now().timestamp().max(0) as u64
}

fn path() -> Result<std::path::PathBuf, String> {
    store::config_root()
        .map(|r| r.join(SESSION_FILE_NAME))
        .map_err(|e| e.to_string())
}

fn load_all() -> Result<BTreeMap<String, Session>, String> {
    let p = path()?;
    if !p.exists() {
        return Ok(BTreeMap::new());
    }
    let body = std::fs::read_to_string(&p).map_err(|e| e.to_string())?;
    if body.trim().is_empty() {
        return Ok(BTreeMap::new());
    }
    serde_json::from_str(&body).map_err(|e| format!("agent sessions parse error: {e}"))
}

/// Serializes load→mutate→write sequences on the sessions store: two Agent
/// conversations saving concurrently each worked from their own snapshot and
/// the slower write dropped the faster one's changes.
static SESSIONS_IO: std::sync::Mutex<()> = std::sync::Mutex::new(());

fn sessions_io_lock() -> std::sync::MutexGuard<'static, ()> {
    SESSIONS_IO.lock().unwrap_or_else(|p| p.into_inner())
}

fn write_all(map: &BTreeMap<String, Session>) -> Result<(), String> {
    let p = path()?;
    let body = serde_json::to_string_pretty(map).map_err(|e| e.to_string())?;
    crate::store::atomic_write(&p, body.as_bytes()).map_err(|e| e.to_string())
}

/// All sessions, newest-updated first.
pub fn list() -> Result<Vec<SessionMeta>, String> {
    let map = load_all()?;
    let mut out: Vec<SessionMeta> = map
        .values()
        .map(|s| SessionMeta {
            id: s.id.clone(),
            name: s.name.clone(),
            scope: s.scope.clone(),
            created_at: s.created_at,
            updated_at: s.updated_at,
            message_count: s.messages.len(),
        })
        .collect();
    out.sort_by(|a, b| b.updated_at.cmp(&a.updated_at));
    Ok(out)
}

pub fn get(id: &str) -> Result<Option<Session>, String> {
    Ok(load_all()?.get(id).cloned())
}

/// Create a new empty session; name and scope fall back to sensible defaults.
/// If the session table is full the least-recently-used session is evicted.
pub fn create(name: &str, scope: &str) -> Result<Session, String> {
    let _g = sessions_io_lock();
    let mut map = load_all()?;
    if map.len() >= MAX_SESSIONS {
        let oldest_id = map
            .values()
            .min_by_key(|s| s.updated_at)
            .map(|s| s.id.clone());
        if let Some(id) = oldest_id {
            map.remove(&id);
        }
    }
    let ts = now();
    let session = Session {
        id: format!("sess_{}", uuid::Uuid::new_v4().simple()),
        name: if name.trim().is_empty() {
            "New chat".to_string()
        } else {
            name.trim().to_string()
        },
        scope: scope.trim().to_string(),
        created_at: ts,
        updated_at: ts,
        messages: Vec::new(),
    };
    map.insert(session.id.clone(), session.clone());
    write_all(&map)?;
    Ok(session)
}

/// Persist a session's message history (system prompt stripped by the caller
/// via `save_history`). No-op when the session does not exist.
pub fn save_messages(id: &str, messages: &[Value]) -> Result<(), String> {
    let _g = sessions_io_lock();
    let mut map = load_all()?;
    let Some(s) = map.get_mut(id) else {
        return Ok(());
    };
    // Bounded retention: keep the tail (recent) history so the file never
    // grows unbounded; Token compression already trims what reaches the model.
    const MAX_STORED: usize = 400;
    let tail: Vec<Value> = if messages.len() > MAX_STORED {
        messages[messages.len() - MAX_STORED..].to_vec()
    } else {
        messages.to_vec()
    };
    s.messages = tail;
    s.updated_at = now();
    write_all(&map)
}

pub fn rename(id: &str, name: &str) -> Result<Session, String> {
    let _g = sessions_io_lock();
    let mut map = load_all()?;
    let Some(s) = map.get_mut(id) else {
        return Err(format!("session not found: {id}"));
    };
    if !name.trim().is_empty() {
        s.name = name.trim().to_string();
    }
    s.updated_at = now();
    let out = s.clone();
    write_all(&map)?;
    Ok(out)
}

pub fn delete(id: &str) -> Result<bool, String> {
    let _g = sessions_io_lock();
    let mut map = load_all()?;
    let removed = map.remove(id).is_some();
    if removed {
        write_all(&map)?;
    }
    Ok(removed)
}
