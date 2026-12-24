use arcula_core::{EventKind, Store};
use arcula_server::key_spaces::{change, Change};

fn setup() -> (tempfile::TempDir, std::path::PathBuf, Store, String) {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("instance.db");
    let mut store = Store::open(&path).unwrap();
    store.create_account("alice", None).unwrap();
    for name in ["alpha", "beta"] {
        store
            .append("alice", name, EventKind::SpaceCreated, "test", serde_json::json!({ "name": name }))
            .unwrap();
    }
    let (token, _) = store.create_key_full("alice", "robot", "memory", Some(arcula_core::now() + 3600), Some("alpha")).unwrap();
    (dir, path, store, token)
}

#[test]
fn adds_and_removes_without_touching_the_rest_of_the_key() {
    let (_dir, path, mut store, token) = setup();
    let before = store.account_for_key(&token).unwrap().unwrap();
    let journal = store.events().unwrap().len();

    let after = change(&mut store, &path, "alice", "robot", Change::Add("beta")).unwrap();
    assert_eq!(after.as_deref(), Some("alpha,beta"));
    let auth = store.account_for_key(&token).unwrap().unwrap();
    assert!(auth.writes_space("beta") && auth.writes_space("alpha"));
    assert_eq!((auth.scope, auth.expires_at, auth.key_id.clone()), (before.scope, before.expires_at, before.key_id));

    let after = change(&mut store, &path, "alice", "robot", Change::Add("beta:read")).unwrap();
    assert_eq!(after.as_deref(), Some("alpha,beta:read"));

    let after = change(&mut store, &path, "alice", "robot", Change::Remove("beta")).unwrap();
    assert_eq!(after.as_deref(), Some("alpha"));
    assert!(!store.account_for_key(&token).unwrap().unwrap().allows_space("beta"));

    let events = store.events().unwrap();
    assert_eq!(events.len(), journal + 3);
    assert_eq!(events.last().unwrap().payload["removed"], "beta");
}

#[test]
fn refuses_what_it_cannot_do_safely() {
    let (_dir, path, mut store, _token) = setup();
    let journal = store.events().unwrap().len();
    for refused in [
        Change::Add("gamma"),
        Change::Add("alpha,beta"),
        Change::Add(""),
        Change::Remove("beta"),
        Change::Remove("alpha"),
    ] {
        assert!(change(&mut store, &path, "alice", "robot", refused).is_err());
    }
    assert!(change(&mut store, &path, "alice", "nobody", Change::Add("beta")).is_err());
    assert!(change(&mut store, &path, "bob", "robot", Change::Add("beta")).is_err());
    store.create_key_full("alice", "wide", "admin", None, None).unwrap();
    assert!(change(&mut store, &path, "alice", "wide", Change::Add("beta")).is_err());
    assert_eq!(change(&mut store, &path, "alice", "wide", Change::Show).unwrap(), None);
    assert_eq!(change(&mut store, &path, "alice", "robot", Change::Show).unwrap().as_deref(), Some("alpha"));
    assert_eq!(store.events().unwrap().len(), journal);
}
