// SPDX-License-Identifier: AGPL-3.0-only
//! The import must report a visible, monotonically increasing progress: the
//! site polls this state and draws a bar and counters while the import runs.

use std::sync::{Arc, Mutex};

use arcula_server::import::{run, ImportProgress};

fn note(id: &str, title: &str, created: i64) -> String {
    format!(
        "---\nid: {id}\ntitle: \"{title}\"\ncreated: {created}\n---\n\nContenu de {title}.\n"
    )
}

#[test]
fn import_reports_spaces_notes_and_per_space_counts() {
    let dir = tempfile::tempdir().unwrap();
    let export = dir.path().join("export");
    std::fs::create_dir_all(export.join("alpha")).unwrap();
    std::fs::create_dir_all(export.join("beta")).unwrap();
    std::fs::write(
        export.join("_spaces.json"),
        r#"[{"name":"alpha","label":"Alpha"},{"name":"beta","label":"Bêta"}]"#,
    )
    .unwrap();
    std::fs::write(
        export.join("alpha/one.md"),
        note("n1", "Une note", 1_700_000_000),
    )
    .unwrap();
    std::fs::write(
        export.join("beta/two.md"),
        note("n2", "Deuxième note", 1_700_000_100),
    )
    .unwrap();

    let db = dir.path().join("arcula.db");
    let progress = Arc::new(Mutex::new(ImportProgress::default()));
    run(export, db.clone(), "alice".to_string(), progress.clone());

    let state = progress.lock().unwrap();
    assert!(state.finished, "the import must end in a finished state");
    assert!(!state.running);
    assert!(state.error.is_none(), "{:?}", state.error);
    assert_eq!(state.spaces_total, 2);
    assert_eq!(state.spaces_done, 2);
    assert_eq!(state.notes, 2);
    assert_eq!(state.per_space.len(), 2);
    assert_eq!(state.per_space[0], ("alpha".to_string(), 1));
    assert_eq!(state.per_space[1], ("beta".to_string(), 1));

    let store = arcula_core::Store::open(&db).unwrap();
    assert_eq!(store.events().unwrap().len(), 4);
}
