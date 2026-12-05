// SPDX-License-Identifier: AGPL-3.0-only
//! Markdown folder: notes are copied out, a hand edit comes back as an event,
//! a new file becomes a note, and deleting a file does not delete memory.

use arcula_core::{EventKind, NotePayload, Store};

fn payload(title: &str, body: &str) -> NotePayload {
    NotePayload {
        note_id: Some("note-1".to_string()),
        title: title.to_string(),
        body: body.to_string(),
        tags: vec!["test".to_string()],
        links: Vec::new(),
        source: Some("test".to_string()),
        pinned: false,
        replaces: None,
    }
}

#[test]
fn markdown_folder_round_trip() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("arcula.db");
    let auth = Store::open(&path).unwrap();
    auth.create_account("alice", None).unwrap();
    let app = arcula_server::app_at(auth, false, path);

    {
        let mut memory = app.memory("alice").unwrap();
        memory
            .append(
                "alice",
                "inbox",
                EventKind::NoteCreated,
                "test",
                serde_json::to_value(payload("Café", "bonjour")).unwrap(),
            )
            .unwrap();
    }

    let folder = tempfile::tempdir().unwrap();
    let root = folder.path();
    let report = arcula_server::markdown::sync(&app, "alice", root);
    assert!(report.error.is_none(), "{:?}", report.error);
    assert_eq!(report.files, 1);
    let file = root.join("inbox/note-1.md");
    let text = std::fs::read_to_string(&file).unwrap();
    assert!(text.contains("bonjour"));
    assert!(text.contains("id: note-1"));

    // A hand edit becomes a normal event, with the journal as the source.
    std::fs::write(&file, text.replace("bonjour", "bonsoir")).unwrap();
    let report = arcula_server::markdown::sync(&app, "alice", root);
    assert_eq!(report.updated, 1, "one hand edit is read back");
    let memory = app.memory("alice").unwrap();
    let state = memory.state().unwrap();
    let note = state
        .notes
        .values()
        .find(|note| note.id == "note-1")
        .unwrap();
    assert_eq!(note.body, "bonsoir");
    assert_eq!(note.version, 2);

    // A new file without frontmatter becomes a note; the file is rewritten
    // with its id so the next pass recognises it.
    std::fs::write(root.join("inbox/nouvelle.md"), "Note écrite à la main\n").unwrap();
    let report = arcula_server::markdown::sync(&app, "alice", root);
    assert_eq!(report.created, 1);
    let memory = app.memory("alice").unwrap();
    let state = memory.state().unwrap();
    assert!(state
        .notes
        .values()
        .any(|note| note.body.contains("Note écrite à la main")));

    // Deleting a file never deletes the note; the next pass restores the copy.
    std::fs::remove_file(&file).unwrap();
    let report = arcula_server::markdown::sync(&app, "alice", root);
    assert!(report.files >= 2);
    assert!(file.exists(), "the journal brings the copy back");
}
