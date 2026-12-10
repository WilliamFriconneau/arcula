// SPDX-License-Identifier: AGPL-3.0-only
//! Un lecteur qui garde un instantané de l'état ne doit pas faire recopier tout l'état à chaque
//! nouvel événement : seul ce qui change est copié, le reste est partagé (données inventées).
use std::time::{Duration, Instant};

use arcula_core::{Base, EventKind, NewEvent, Note, Store};
use serde_json::json;

fn event(space: &str, kind: EventKind, payload: serde_json::Value) -> NewEvent {
    NewEvent { account: "alice".into(), space: space.into(), kind, at: arcula_core::now(), actor: "test".into(), payload }
}

fn addr_note(note: &Note) -> usize {
    note as *const Note as usize
}

fn addr_base(base: &Base) -> usize {
    base as *const Base as usize
}

#[test]
fn a_held_snapshot_makes_the_next_update_share_what_did_not_change() {
    let dir = tempfile::tempdir().unwrap();
    let mut store = Store::open(dir.path().join("arcula.db")).unwrap();
    store.create_account("alice", None).unwrap();
    let body = "Contenu fictif de la note, assez long pour peser dans l'état. ".repeat(16);
    let mut batch = Vec::new();
    for i in 0..20_000 {
        batch.push(event(
            "inbox",
            EventKind::NoteCreated,
            json!({ "note_id": format!("n{i:06}"), "title": format!("Note fictive {i}"), "body": body, "tags": ["a", "b"] }),
        ));
    }
    for b in 0..3 {
        batch.push(event(
            "bases",
            EventKind::BaseCreated,
            json!({ "id": format!("b{b}"), "name": format!("Base {b}"), "columns": [{ "name": "a" }, { "name": "b" }] }),
        ));
        let rows: Vec<_> = (0..3000)
            .map(|r| json!({ "id": format!("b{b}r{r}"), "values": { "a": format!("valeur {r}"), "b": r.to_string(), "c": "x".repeat(40) } }))
            .collect();
        batch.push(event("bases", EventKind::RowsAdded, json!({ "base": format!("b{b}"), "rows": rows })));
    }
    store.append_batch(batch).unwrap();

    // Un lecteur garde l'instantané (c'est ce que fait une requête en cours).
    let held = store.state().unwrap();
    let note_key = ("alice".to_string(), "inbox".to_string(), "n000007".to_string());
    let base_key = ("alice".to_string(), "bases".to_string(), "b2".to_string());
    let (note_before, base_before) = (addr_note(held.notes.get(&note_key).unwrap()), addr_base(held.bases.get(&base_key).unwrap()));

    let mut worst = Duration::ZERO;
    let mut snapshots = vec![held.clone()];
    for i in 0..20 {
        store
            .append_batch(vec![event("inbox", EventKind::NoteCreated, json!({ "note_id": format!("nouvelle{i}"), "title": "Ajout", "body": "x" }))])
            .unwrap();
        let started = Instant::now();
        let next = store.state().unwrap();
        worst = worst.max(started.elapsed());
        snapshots.push(next); // chaque lecteur garde le sien
    }
    let last = snapshots.last().unwrap();
    assert!(last.notes.contains_key(&("alice".into(), "inbox".into(), "nouvelle19".into())));
    assert_eq!(
        addr_note(last.notes.get(&note_key).unwrap()),
        note_before,
        "une note inchangée doit être partagée avec l'instantané précédent, pas recopiée"
    );
    assert_eq!(
        addr_base(last.bases.get(&base_key).unwrap()),
        base_before,
        "une base inchangée doit être partagée avec l'instantané précédent, pas recopiée"
    );
    assert!(worst < Duration::from_millis(50), "mise à jour de l'état : {worst:?} avec un lecteur qui garde l'ancien");
}
