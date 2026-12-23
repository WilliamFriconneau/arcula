// SPDX-License-Identifier: AGPL-3.0-only
use arcula_core::{EventKind, NotePayload, NoteStatus, Store};
use serde_json::json;

fn payload(note_id: Option<&str>, title: &str, body: &str) -> serde_json::Value {
    serde_json::to_value(NotePayload {
        note_id: note_id.map(str::to_string),
        title: title.into(),
        body: body.into(),
        tags: vec!["test".into()],
        links: vec![],
        source: Some("test".into()),
        pinned: false,
        replaces: None,
    })
    .unwrap()
}

#[test]
fn create_then_replay() {
    let mut store = Store::in_memory().unwrap();
    store
        .append("alice", "inbox", EventKind::NoteCreated, "test", payload(None, "Hello", "World"))
        .unwrap();

    let state = store.state().unwrap();
    assert_eq!(state.note_count("alice", "inbox"), 1);
    let note = state.notes_in("alice", "inbox")[0];
    assert_eq!(note.title, "Hello");
    assert_eq!(note.status, NoteStatus::Active);
    assert_eq!(note.version, 1);
}

#[test]
fn last_write_wins_and_history_kept() {
    let mut store = Store::in_memory().unwrap();
    store
        .append("alice", "inbox", EventKind::NoteCreated, "test", payload(Some("n1"), "v1", "one"))
        .unwrap();
    store
        .append("alice", "inbox", EventKind::NoteUpdated, "test", payload(Some("n1"), "v2", "two"))
        .unwrap();

    let state = store.state().unwrap();
    let note = state.note("alice", "inbox", "n1").unwrap();
    assert_eq!(note.title, "v2");
    assert_eq!(note.version, 2);
    assert_eq!(note.history.len(), 1);
    assert_eq!(note.history[0].title, "v1");
}

#[test]
fn retract_never_deletes() {
    let mut store = Store::in_memory().unwrap();
    store
        .append("alice", "inbox", EventKind::NoteCreated, "test", payload(Some("n1"), "x", "y"))
        .unwrap();
    store
        .append("alice", "inbox", EventKind::NoteRetracted, "test", payload(Some("n1"), "", ""))
        .unwrap();

    let state = store.state().unwrap();
    let note = state.note("alice", "inbox", "n1").unwrap();
    assert_eq!(note.status, NoteStatus::Retracted);
    assert_eq!(store.events().unwrap().len(), 2);
}

#[test]
fn spaces_are_isolated_per_account() {
    let mut store = Store::in_memory().unwrap();
    store
        .append("alice", "inbox", EventKind::NoteCreated, "test", payload(None, "a", ""))
        .unwrap();
    store
        .append("bob", "inbox", EventKind::NoteCreated, "test", payload(None, "b", ""))
        .unwrap();

    let state = store.state().unwrap();
    assert_eq!(state.note_count("alice", "inbox"), 1);
    assert_eq!(state.note_count("bob", "inbox"), 1);
    assert_eq!(state.notes_in("alice", "inbox")[0].title, "a");
}

#[test]
fn key_is_printed_once_and_hashed() {
    let store = Store::in_memory().unwrap();
    store.create_account("alice", None).unwrap();
    let key = store.create_key("alice", Some("laptop")).unwrap();
    assert!(key.starts_with("ark_"));
    let auth = store.account_for_key(&key).unwrap().unwrap();
    assert_eq!(auth.account, "alice");
    assert_eq!(auth.scope, arcula_core::KeyScope::Admin);
    assert!(store.account_for_key("ark_wrong").unwrap().is_none());
    assert!(store.revoke_key(&key).unwrap());
    assert!(store.account_for_key(&key).unwrap().is_none());
}

#[test]
fn key_scope_and_spaces_are_returned_with_the_account() {
    let store = Store::in_memory().unwrap();
    store.create_account("alice", None).unwrap();
    let (memory, _) = store
        .create_key_full("alice", "phone", "memory", None, Some("inbox, journal"))
        .unwrap();
    let auth = store.account_for_key(&memory).unwrap().unwrap();
    assert_eq!(auth.account, "alice");
    assert_eq!(auth.scope, arcula_core::KeyScope::Memory);
    assert!(!auth.is_admin());
    assert!(auth.allows_space("inbox"));
    assert!(!auth.allows_space("health"));

    let expired = arcula_core::now() - 10;
    let (stale, _) = store
        .create_key_full("alice", "old", "admin", Some(expired), None)
        .unwrap();
    assert!(store.account_for_key(&stale).unwrap().is_none());
}

#[test]
fn unknown_payload_is_rejected() {
    let mut store = Store::in_memory().unwrap();
    let result = store.append(
        "alice",
        "inbox",
        EventKind::NoteCreated,
        "test",
        json!({ "title": 42 }),
    );
    assert!(result.is_err());
}

#[test]
fn a_loculus_identity_is_linked_to_one_account_and_one_account_to_one_identity() {
    let store = Store::in_memory().unwrap();
    store.create_account("alice", Some("alice@example.org")).unwrap();
    store.create_account("bob", None).unwrap();
    assert!(store.identity_account("sub-1").unwrap().is_none());
    store.bind_identity("sub-1", "alice", Some("alice@example.org")).unwrap();
    assert_eq!(store.identity_account("sub-1").unwrap().as_deref(), Some("alice"));
    assert_eq!(store.account_identity("alice").unwrap().as_deref(), Some("sub-1"));
    // Un second compte Loculus ne peut pas reprendre la memoire d'alice.
    assert!(store.bind_identity("sub-2", "alice", None).is_err());
    // Un compte Loculus deja lie ne peut pas l'etre deux fois.
    assert!(store.bind_identity("sub-1", "bob", None).is_err());
    // Bob reste sans identite et n'est pas confondu avec alice.
    assert!(store.account_identity("bob").unwrap().is_none());
    assert!(store.identity_account("sub-2").unwrap().is_none());
}

#[test]
fn the_workouts_right_is_off_on_keys_of_an_older_database() {
    let dir = std::env::temp_dir().join(format!("arcula-workouts-{}", uuid::Uuid::new_v4().simple()));
    std::fs::create_dir_all(&dir).unwrap();
    let path = dir.join("arcula.db");
    let store = Store::open(&path).unwrap();
    store.create_account("alice", None).unwrap();
    let (key, key_id) = store
        .create_key_full("alice", "pont", "health", None, Some("health"))
        .unwrap();
    drop(store);
    // The database as the previous version left it.
    rusqlite::Connection::open(&path)
        .unwrap()
        .execute("ALTER TABLE api_keys DROP COLUMN workouts", [])
        .unwrap();

    let store = Store::open(&path).unwrap();
    let auth = store.account_for_key(&key).unwrap().unwrap();
    assert_eq!(auth.key_id, key_id);
    assert!(!auth.workouts);
    assert!(store.set_key_workouts("alice", &key_id, true).unwrap());
    assert!(store.account_for_key(&key).unwrap().unwrap().workouts);
    store.revoke_key_id("alice", &key_id).unwrap();
    assert!(!store.set_key_workouts("alice", &key_id, true).unwrap());
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn a_creation_without_note_id_keeps_the_same_address_on_every_replay() {
    let dir = tempfile::tempdir().unwrap();
    let mut store = Store::open(dir.path().join("arcula.db")).unwrap();
    let event = store
        .append("alice", "inbox", EventKind::NoteCreated, "test", payload(None, "Hello", "World"))
        .unwrap();
    for _ in 0..2 {
        let state = arcula_core::State::replay(&store.events().unwrap()).unwrap();
        assert_eq!(state.note("alice", "inbox", &event.id).unwrap().title, "Hello");
    }
}
