// SPDX-License-Identifier: AGPL-3.0-only
use std::sync::{Arc, Mutex};

use arcula_core::EventKind;

#[test]
fn replace_import_swaps_atomically_and_keeps_a_backup() {
    let dir = tempfile::tempdir().unwrap();
    let db = dir.path().join("arcula.db");
    {
        let mut store = arcula_core::Store::open(&db).unwrap();
        store
            .append(
                "alice",
                "inbox",
                EventKind::NoteCreated,
                "test",
                serde_json::json!({ "title": "ancienne", "body": "a" }),
            )
            .unwrap();
        let card = arcula_core::NewCard { space: "inbox", title: "Trier", ..Default::default() };
        store.card_add("alice", &card, "alice", 1).unwrap();
    }

    let export = dir.path().join("export");
    std::fs::create_dir_all(export.join("inbox/2026-12")).unwrap();
    std::fs::write(
        export.join("_spaces.json"),
        r#"[{"name":"inbox","label":"Boîte","parent":null}]"#,
    )
    .unwrap();
    std::fs::write(
        export.join("inbox/2026-12/abc.md"),
        "---\nid: \"abc\"\ntags: [\"test\"]\ncreated: 1796400000\n---\nNouvelle note\n",
    )
    .unwrap();

    let progress = Arc::new(Mutex::new(
        arcula_server::import::ImportProgress::default(),
    ));
    arcula_server::import::run_replace(export, db.clone(), "alice".to_string(), progress.clone());
    let state = progress.lock().unwrap();
    assert!(state.error.is_none(), "{:?}", state.error);
    drop(state);

    let store = arcula_core::Store::open(&db).unwrap();
    let state = store.state().unwrap();
    assert_eq!(state.note_count("alice", "inbox"), 1);
    assert!(state
        .notes_in("alice", "inbox")
        .iter()
        .any(|note| note.title == "Nouvelle note"));
    assert_eq!(store.cards("alice", None, 2).unwrap().len(), 1);

    let backups: Vec<_> = std::fs::read_dir(dir.path())
        .unwrap()
        .flatten()
        .filter(|entry| entry.file_name().to_string_lossy().contains("backup-"))
        .collect();
    assert_eq!(backups.len(), 1);
}

#[test]
fn a_failed_replace_leaves_the_current_memory() {
    let dir = tempfile::tempdir().unwrap();
    let db = dir.path().join("arcula.db");
    {
        let mut store = arcula_core::Store::open(&db).unwrap();
        store
            .append(
                "alice",
                "inbox",
                EventKind::NoteCreated,
                "test",
                serde_json::json!({ "title": "ancienne", "body": "a" }),
            )
            .unwrap();
    }
    let progress = Arc::new(Mutex::new(
        arcula_server::import::ImportProgress::default(),
    ));
    arcula_server::import::run_replace(
        dir.path().join("absent"),
        db.clone(),
        "alice".to_string(),
        progress.clone(),
    );
    let store = arcula_core::Store::open(&db).unwrap();
    assert_eq!(store.state().unwrap().note_count("alice", "inbox"), 1);
}
