// SPDX-License-Identifier: AGPL-3.0-only
use std::sync::{Arc, Mutex};

use arcula_core::NoteStatus;

#[test]
fn earlier_versions_are_replaced_or_retracted_and_unpinned_on_import() {
    let dir = tempfile::tempdir().unwrap();
    let db = dir.path().join("arcula.db");
    let export = dir.path().join("export");
    std::fs::create_dir_all(export.join("inbox/2026-12")).unwrap();
    std::fs::create_dir_all(export.join("inbox/_history")).unwrap();
    std::fs::write(
        export.join("_spaces.json"),
        r#"[{"name":"inbox","label":"Boîte","parent":null}]"#,
    )
    .unwrap();
    std::fs::write(
        export.join("inbox/2026-12/new.md"),
        "---\nid: \"new\"\ntags: [\"todo\"]\ncreated: 1796400100\npinned: true\nreplaces: \"old\"\n---\nVersion courante\n",
    )
    .unwrap();
    std::fs::write(
        export.join("inbox/_history/old.md"),
        "---\nid: \"old\"\ntags: [\"todo\"]\ncreated: 1796400000\npinned: true\nreplaces: null\n---\nVersion ancienne\n",
    )
    .unwrap();

    std::fs::write(
        export.join("inbox/_history/gone.md"),
        "---\nid: \"gone\"\ntags: []\ncreated: 1796300000\npinned: true\nreplaces: null\n---\nRetiree\n",
    )
    .unwrap();

    let progress = Arc::new(Mutex::new(arcula_server::import::ImportProgress::default()));
    arcula_server::import::run(export, db.clone(), "alice".to_string(), progress.clone());
    assert!(progress.lock().unwrap().error.is_none());

    let store = arcula_core::Store::open(&db).unwrap();
    let state = store.state().unwrap();
    let notes = state.notes_in("alice", "inbox");
    let current = notes.iter().find(|n| n.id == "new").unwrap();
    let earlier = notes.iter().find(|n| n.id == "old").unwrap();
    assert_eq!(current.status, NoteStatus::Active);
    assert!(current.pinned);
    assert_eq!(earlier.status, NoteStatus::Replaced);
    assert!(!earlier.pinned);
    let gone = notes.iter().find(|n| n.id == "gone").unwrap();
    assert_eq!(gone.status, NoteStatus::Retracted);
    assert!(!gone.pinned);
}
