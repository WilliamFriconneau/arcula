//! The copy of rows between two bases: exact values, idempotent, replaces its own
//! earlier hand-made rows, never touches a row of another origin.

use arcula_core::{EventKind, NewEvent, Store};
use arcula_server::base_copy::{copy_rows, CopyOptions};
use serde_json::{json, Value};

fn columns() -> Value {
    json!([
        {"name": "date", "kind": "text"},
        {"name": "source", "kind": "text"},
        {"name": "vitesse_kmh", "kind": "number"},
        {"name": "pas", "kind": "integer"},
    ])
}

fn event(space: &str, kind: EventKind, payload: Value) -> NewEvent {
    NewEvent { account: "alice".into(), space: space.into(), kind, at: 1, actor: "test".into(), payload }
}

fn fixture() -> (tempfile::TempDir, Store) {
    let dir = tempfile::Builder::new().prefix("arcula-test-").tempdir().unwrap();
    let store = Store::open(dir.path().join("arcula.db")).unwrap();
    store.create_account("alice", None).unwrap();
    (dir, store)
}

fn base(store: &mut Store, space: &str, id: &str) {
    store
        .append_batch(vec![event(space, EventKind::BaseCreated, json!({"id": id, "name": id, "columns": columns(), "created_at": 1}))])
        .unwrap();
}

fn row(id: &str, date: &str, source: &str, speed: f64, steps: i64) -> Value {
    json!({"id": id, "values": {"date": date, "source": source, "vitesse_kmh": speed, "pas": steps},
           "at": 100, "author": "sync", "source": "sync", "origin": null})
}

fn options<'a>(dry_run: bool) -> CopyOptions<'a> {
    CopyOptions {
        account: "alice",
        from: "aaaa",
        to: "bbbb",
        origin_app: "reprise-test",
        key: vec!["date".into(), "source".into()],
        dry_run,
    }
}

fn dest_rows(store: &Store) -> Vec<(String, Value)> {
    let state = store.state().unwrap();
    let base = state.bases.values().find(|b| b.id == "bbbb").unwrap();
    let mut rows: Vec<_> = base.active_rows().map(|r| (r.values["date"].as_str().unwrap().to_owned(), r.values["vitesse_kmh"].clone())).collect();
    rows.sort_by(|a, b| a.0.cmp(&b.0));
    rows
}

#[test]
fn copy_is_exact_idempotent_and_replaces_its_own_wrong_rows() {
    let (_dir, mut store) = fixture();
    base(&mut store, "origine", "aaaa");
    base(&mut store, "cible", "bbbb");
    store
        .append_batch(vec![event(
            "origine",
            EventKind::RowsAdded,
            json!({"base": "aaaa", "rows": [
                row("r1", "2026-03-12", "kalios", 4.1, 9000),
                row("r2", "2026-03-13", "kalios", 3.914, 8000),
                row("r3", "2026-03-13", "autre", 5.5, 100),
            ]}),
        )])
        .unwrap();
    // An earlier hand-made copy: one right, one mistyped (4.063 instead of 3.914).
    store
        .append_batch(vec![event(
            "cible",
            EventKind::RowsAdded,
            json!({"base": "bbbb", "rows": [
                {"id": "h1", "values": {"date": "2026-03-12", "source": "kalios", "vitesse_kmh": 4.1, "pas": 9000},
                 "at": 100, "author": "x", "source": "mcp", "origin": ["reprise-test", "2026-03-12|kalios"]},
                {"id": "h2", "values": {"date": "2026-03-13", "source": "kalios", "vitesse_kmh": 4.063, "pas": 8000},
                 "at": 100, "author": "x", "source": "mcp", "origin": ["reprise-test", "2026-03-13|kalios"]},
            ]}),
        )])
        .unwrap();
    let before = store.events().unwrap().len();

    // Simulation: reports, writes nothing.
    let plan = copy_rows(&mut store, &options(true)).unwrap();
    assert_eq!((plan["read"].as_u64(), plan["created"].as_u64(), plan["replaced"].as_u64(), plan["unchanged"].as_u64()),
               (Some(3), Some(1), Some(1), Some(1)));
    assert_eq!(plan["replaced_detail"][0]["columns"], json!(["vitesse_kmh"]));
    assert_eq!(store.events().unwrap().len(), before, "a simulation writes nothing");

    // Real run.
    let done = copy_rows(&mut store, &options(false)).unwrap();
    assert_eq!(done["checksum_equal"], json!(true), "{done}");
    assert_eq!(done["checksum_source"], done["checksum_destination"]);
    assert_eq!(done["dates"], json!({"first": "2026-03-12", "last": "2026-03-13"}));
    let rows = dest_rows(&store);
    assert_eq!(rows.len(), 3);
    assert!(rows.iter().any(|(d, v)| d == "2026-03-13" && v == &json!(3.914)), "{rows:?}");
    assert!(!rows.iter().any(|(_, v)| v == &json!(4.063)));

    // Second run: nothing to do, nothing written.
    let after = store.events().unwrap().len();
    let again = copy_rows(&mut store, &options(false)).unwrap();
    assert_eq!((again["created"].as_u64(), again["replaced"].as_u64(), again["unchanged"].as_u64()), (Some(0), Some(0), Some(3)));
    assert_eq!(store.events().unwrap().len(), after);
    // The old version stays in the history, superseded, never erased.
    let state = store.state().unwrap();
    let dest = state.bases.values().find(|b| b.id == "bbbb").unwrap();
    assert_eq!(dest.row_by_id("h2").unwrap().status, arcula_core::RowStatus::Superseded);
    // The source is untouched.
    let source = state.bases.values().find(|b| b.id == "aaaa").unwrap();
    assert_eq!(source.active_count(), 3);
}

#[test]
fn a_row_of_another_origin_is_reported_never_overwritten_and_unknown_columns_refuse() {
    let (_dir, mut store) = fixture();
    base(&mut store, "origine", "aaaa");
    base(&mut store, "cible", "bbbb");
    store
        .append_batch(vec![
            event("origine", EventKind::RowsAdded, json!({"base": "aaaa", "rows": [row("r1", "2026-03-12", "kalios", 4.1, 9000)]})),
            event("cible", EventKind::RowsAdded, json!({"base": "bbbb", "rows": [
                {"id": "o1", "values": {"date": "2026-03-12", "source": "kalios", "vitesse_kmh": 9.9, "pas": 1},
                 "at": 100, "author": "app", "source": "app", "origin": ["app", "1"]}]})),
        ])
        .unwrap();
    let report = copy_rows(&mut store, &options(false)).unwrap();
    assert_eq!(report["conflicts"].as_array().unwrap().len(), 1);
    assert_eq!(report["checksum_equal"], json!(false));
    assert_eq!(dest_rows(&store), vec![("2026-03-12".to_owned(), json!(9.9))]);

    // A source column the destination lacks: refused before any write.
    let (_dir2, mut other) = fixture();
    other
        .append_batch(vec![event("origine", EventKind::BaseCreated, json!({"id": "aaaa", "name": "a", "created_at": 1,
            "columns": [{"name": "date", "kind": "text"}, {"name": "extra", "kind": "text"}]})),
            event("cible", EventKind::BaseCreated, json!({"id": "bbbb", "name": "b", "created_at": 1,
            "columns": [{"name": "date", "kind": "text"}]}))])
        .unwrap();
    let error = copy_rows(&mut other, &options(false)).unwrap_err();
    assert!(error.contains("extra"), "{error}");
}
