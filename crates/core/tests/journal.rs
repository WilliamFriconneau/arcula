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
    })
    .unwrap()
}

#[test]
fn create_then_replay() {
    let mut store = Store::in_memory().unwrap();
    store
        .append(
            "alice",
            "inbox",
            EventKind::NoteCreated,
            "test",
            payload(None, "Hello", "World"),
        )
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
        .append(
            "alice",
            "inbox",
            EventKind::NoteCreated,
            "test",
            payload(Some("n1"), "v1", "one"),
        )
        .unwrap();
    store
        .append(
            "alice",
            "inbox",
            EventKind::NoteUpdated,
            "test",
            payload(Some("n1"), "v2", "two"),
        )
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
        .append(
            "alice",
            "inbox",
            EventKind::NoteCreated,
            "test",
            payload(Some("n1"), "x", "y"),
        )
        .unwrap();
    store
        .append(
            "alice",
            "inbox",
            EventKind::NoteRetracted,
            "test",
            payload(Some("n1"), "", ""),
        )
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
        .append(
            "alice",
            "inbox",
            EventKind::NoteCreated,
            "test",
            payload(None, "a", ""),
        )
        .unwrap();
    store
        .append(
            "bob",
            "inbox",
            EventKind::NoteCreated,
            "test",
            payload(None, "b", ""),
        )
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
    assert_eq!(
        store.account_for_key(&key).unwrap().as_deref(),
        Some("alice")
    );
    assert_eq!(store.account_for_key("ark_wrong").unwrap(), None);
    assert!(store.revoke_key(&key).unwrap());
    assert_eq!(store.account_for_key(&key).unwrap(), None);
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
