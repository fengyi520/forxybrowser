//! Agent chat-session CRUD, exercised against the real on-disk shape.
//!
//! The report was "sessions cannot be deleted", so this file answers the first
//! question that has to be settled before touching the UI: does the store
//! actually delete? It runs against a copy of a real `agent_sessions.json`
//! (when one is available) because serde is strict — a shape the loader cannot
//! parse would make every operation fail, and only real data proves otherwise.
//!
//! These run as an integration target because the lib unit-test harness is
//! disabled on Windows (see Cargo.toml `[lib] test = false`).

use forxybrowser_lib::{sessions, set_config_root_for_test};
use std::path::PathBuf;

static ROOT_LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());

fn with_root<T>(seed: Option<&str>, f: impl FnOnce(&PathBuf) -> T) -> T {
    let _g = ROOT_LOCK.lock().unwrap_or_else(|p| p.into_inner());
    let dir = std::env::temp_dir().join(format!("fx-sess-{}", uuid::Uuid::new_v4()));
    std::fs::create_dir_all(&dir).unwrap();
    if let Some(body) = seed {
        std::fs::write(dir.join("agent_sessions.json"), body).unwrap();
    }
    set_config_root_for_test(Some(dir.clone()));
    let out = f(&dir);
    set_config_root_for_test(None);
    let _ = std::fs::remove_dir_all(&dir);
    out
}

/// The copy of the user's real store, when the test machine has one. Lets the
/// suite prove the loader accepts data this app actually wrote.
fn real_store() -> Option<String> {
    let base = std::env::var("APPDATA").ok()?;
    let p = std::path::PathBuf::from(base)
        .join("forxybrowser")
        .join("agent_sessions.json");
    let body = std::fs::read_to_string(p).ok()?;
    if body.trim().is_empty() {
        None
    } else {
        Some(body)
    }
}

#[test]
fn create_list_delete_round_trip() {
    with_root(None, |dir| {
        assert!(sessions::list().unwrap().is_empty());

        let a = sessions::create("first", "profile:abc").unwrap();
        let b = sessions::create("second", "").unwrap();
        assert_eq!(sessions::list().unwrap().len(), 2);

        // Delete reports whether it removed anything.
        assert!(sessions::delete(&a.id).unwrap());
        let left = sessions::list().unwrap();
        assert_eq!(left.len(), 1);
        assert_eq!(left[0].id, b.id);

        // Gone in memory and on disk.
        assert!(sessions::get(&a.id).unwrap().is_none());
        let body = std::fs::read_to_string(dir.join("agent_sessions.json")).unwrap();
        assert!(
            !body.contains(&a.id),
            "the deleted id is still in the file: {body}"
        );
        assert!(body.contains(&b.id));
    });
}

#[test]
fn deleting_an_unknown_id_is_a_no_op_not_an_error() {
    with_root(None, |_| {
        let keep = sessions::create("keep", "").unwrap();
        // The UI must be able to delete a session that another window (or a
        // second delete click) already removed, without an error toast.
        assert!(!sessions::delete("sess_does_not_exist").unwrap());
        assert!(!sessions::delete("").unwrap());
        assert_eq!(sessions::list().unwrap().len(), 1);
        assert!(sessions::get(&keep.id).unwrap().is_some());
    });
}

#[test]
fn deleting_every_session_leaves_a_readable_empty_store() {
    with_root(None, |dir| {
        let a = sessions::create("a", "").unwrap();
        let b = sessions::create("b", "").unwrap();
        assert!(sessions::delete(&a.id).unwrap());
        assert!(sessions::delete(&b.id).unwrap());
        assert!(sessions::list().unwrap().is_empty());
        // An empty map must still parse, or the next launch would report a
        // corrupt store.
        let body = std::fs::read_to_string(dir.join("agent_sessions.json")).unwrap();
        assert!(serde_json::from_str::<serde_json::Value>(&body).is_ok());
        let c = sessions::create("after", "").unwrap();
        assert_eq!(sessions::list().unwrap().len(), 1);
        assert_eq!(sessions::list().unwrap()[0].id, c.id);
    });
}

#[test]
fn messages_survive_and_die_with_their_session() {
    with_root(None, |_| {
        let s = sessions::create("chatty", "").unwrap();
        sessions::save_messages(
            &s.id,
            &[serde_json::json!({ "role": "user", "content": "hi" })],
        )
        .unwrap();
        assert_eq!(sessions::get(&s.id).unwrap().unwrap().messages.len(), 1);

        assert!(sessions::delete(&s.id).unwrap());
        assert!(sessions::get(&s.id).unwrap().is_none());

        // A late write from a still-streaming turn must not resurrect it.
        sessions::save_messages(
            &s.id,
            &[serde_json::json!({ "role": "user", "content": "late" })],
        )
        .unwrap();
        assert!(
            sessions::list().unwrap().is_empty(),
            "a trailing save brought the deleted session back"
        );
    });
}

#[test]
fn a_real_store_loads_and_deletes() {
    let Some(seed) = real_store() else {
        eprintln!("skipping: no agent_sessions.json on this machine");
        return;
    };
    with_root(Some(&seed), |_| {
        // If this fails, the loader rejects data the app itself wrote — which
        // would break list *and* delete at once.
        let list = sessions::list().expect("the real store must parse");
        if list.is_empty() {
            eprintln!("skipping: the real store has no sessions");
            return;
        }
        let before = list.len();
        let victim = list.last().unwrap().id.clone();

        assert!(sessions::delete(&victim).unwrap(), "delete returned false");
        let after = sessions::list().unwrap();
        assert_eq!(after.len(), before - 1);
        assert!(!after.iter().any(|s| s.id == victim));

        // The rest is untouched.
        for s in &after {
            assert!(sessions::get(&s.id).unwrap().is_some());
        }
    });
}
