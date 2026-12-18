//! The migration of the health tables: dry run, backups, merge of the two signs journals into
//! "Symptômes", training log v1 into v2, identity scrub, reversible retirement, idempotence.
//! Fictional data only, in a throwaway database.

use arcula_core::{EventKind, NewEvent, RowStatus, State, Store};
use arcula_server::health::migrate::{migrate, Options};
use serde_json::{json, Value};

const SPACE: &str = "sante";
const V1: &str = "Journal des signes et symptômes";
const V2: &str = "Journal des signes v2";
const TRAIN1: &str = "Carnet d'entraînement v1";
const TRAIN2: &str = "Carnet d'entraînement v2";
const DAILY: &str = "Santé quotidienne";
const DAILY_VIEW: &str = "Santé quotidienne (priorité)";
const SYMPTOMS: &str = "Symptômes";

fn event(kind: EventKind, payload: Value) -> NewEvent {
    NewEvent { account: "alice".into(), space: SPACE.into(), kind, at: 1, actor: "test".into(), payload }
}

fn cols(names: &[(&str, &str)]) -> Value {
    Value::Array(names.iter().map(|(name, kind)| json!({"name": name, "kind": kind})).collect())
}

fn base(store: &mut Store, id: &str, name: &str, columns: Value, rows: Vec<Value>) {
    let mut events = vec![event(EventKind::BaseCreated, json!({"id": id, "name": name, "columns": columns, "created_at": 1}))];
    if !rows.is_empty() {
        let rows: Vec<Value> = rows
            .into_iter()
            .enumerate()
            .map(|(i, values)| json!({"id": format!("{id}-{i}"), "values": values, "at": 100, "author": "test", "source": "test", "origin": null}))
            .collect();
        events.push(event(EventKind::RowsAdded, json!({"base": id, "rows": rows})));
    }
    store.append_batch(events).unwrap();
}

fn fixture() -> (tempfile::TempDir, Store) {
    let dir = tempfile::Builder::new().prefix("arcula-test-").tempdir().unwrap();
    let mut store = Store::open(dir.path().join("arcula.db")).unwrap();
    store.create_account("alice", None).unwrap();
    base(
        &mut store,
        "v1",
        V1,
        cols(&[("date", "text"), ("heure", "text"), ("signe", "text"), ("intensite", "number"), ("remarque", "text")]),
        vec![
            json!({"date": "2026-02-01", "heure": "08:15", "signe": "Mal de tête", "intensite": 7, "remarque": "après le café"}),
            json!({"date": "2026-02-02", "heure": "09:00", "signe": "Fatigue", "intensite": 2}),
            json!({"remarque": "sans date"}),
        ],
    );
    base(
        &mut store,
        "v2",
        V2,
        cols(&[("origine_id", "text"), ("date", "text"), ("signe", "text"), ("severite", "text")]),
        vec![
            json!({"origine_id": "e1", "date": "2026-02-03", "signe": "Nausée", "severite": "modere"}),
            json!({"origine_id": "e2", "date": "2026-02-04", "signe": "Fatigue", "severite": "severe"}),
        ],
    );
    base(
        &mut store,
        "t1",
        TRAIN1,
        cols(&[("date", "text"), ("exercice", "text"), ("charge", "number")]),
        vec![json!({"date": "2026-02-01", "exercice": "Squat", "charge": 60}), json!({"date": "2026-02-02", "exercice": "Tractions", "charge": 0})],
    );
    base(&mut store, "t2", TRAIN2, cols(&[("date", "text"), ("exercice", "text"), ("charge", "number")]), vec![]);
    base(
        &mut store,
        "d",
        DAILY,
        cols(&[("date", "text"), ("source", "text"), ("pas", "integer"), ("extra", "text")]),
        vec![
            json!({"date": "2026-02-01", "source": "montre", "pas": 8000,
                   "extra": json!({"date_of_birth": "1990-01-01", "biological_sex": "x", "vo2_max": 41.5}).to_string()}),
            json!({"date": "2026-02-02", "source": "montre", "pas": 9000, "extra": json!({"vo2_max": 42.0}).to_string()}),
        ],
    );
    base(
        &mut store,
        "dv",
        DAILY_VIEW,
        cols(&[("date", "text"), ("source", "text"), ("pas", "integer")]),
        vec![json!({"date": "2026-02-01", "source": "montre", "pas": 8000})],
    );
    (dir, store)
}

fn options<'a>(dir: &'a std::path::Path, dry_run: bool) -> Options<'a> {
    Options {
        account: "alice",
        space: SPACE,
        backup_dir: Some(dir),
        dry_run,
        scrub_identity: false,
        retire_old: false,
        restore_old: false,
    }
}

fn by_id<'a>(state: &'a State, id: &str) -> &'a arcula_core::Base {
    state.bases.values().find(|b| b.id == id).unwrap()
}

fn symptoms(state: &State) -> Vec<Value> {
    state
        .bases
        .values()
        .find(|b| b.name == SYMPTOMS)
        .map(|b| b.active_rows().map(|r| json!(r.values)).collect())
        .unwrap_or_default()
}

#[test]
fn a_dry_run_reports_the_counts_and_writes_nothing() {
    let (dir, mut store) = fixture();
    let backups = dir.path().join("sauvegardes");
    let before = store.state().unwrap();
    let report = migrate(&mut store, &options(&backups, true)).unwrap();
    assert_eq!(report["fusion_signes"][V1]["ecrites"], 2);
    assert_eq!(report["fusion_signes"][V1]["refusees"].as_array().unwrap().len(), 1);
    assert_eq!(report["fusion_signes"][V2]["ecrites"], 2);
    assert_eq!(report["avant"][SYMPTOMS], Value::Null);
    assert_eq!(report["apres"][SYMPTOMS]["actives"], 4);
    assert!(!backups.exists(), "a dry run writes no backup");
    let after = store.state().unwrap();
    assert_eq!(before.bases.len(), after.bases.len());
    assert!(symptoms(&after).is_empty());
}

#[test]
fn the_two_journals_are_merged_with_a_four_level_severity_and_a_backup() {
    let (dir, mut store) = fixture();
    let backups = dir.path().join("sauvegardes");
    let report = migrate(&mut store, &options(&backups, false)).unwrap();
    let files = report["sauvegardes"].as_array().unwrap();
    assert!(files.len() >= 4);
    for file in files {
        let saved: Value = serde_json::from_str(&std::fs::read_to_string(file.as_str().unwrap()).unwrap()).unwrap();
        assert!(saved["lignes"].is_array());
    }
    let state = store.state().unwrap();
    let rows = symptoms(&state);
    assert_eq!(rows.len(), 4);
    let level = |category: &str, date: &str| {
        rows.iter().find(|r| r["categorie"] == category && r["date"] == date).map(|r| r["intensite"].clone()).unwrap()
    };
    assert_eq!(level("headache", "2026-02-01"), "severe");
    assert_eq!(level("fatigue", "2026-02-02"), "leger");
    assert_eq!(level("nausea", "2026-02-03"), "modere");
    assert_eq!(level("fatigue", "2026-02-04"), "severe");
    // The old tables are untouched without --retire-old.
    assert_eq!(by_id(&state, "v1").active_count(), 3);
    assert_eq!(by_id(&state, "v2").active_count(), 2);
}

#[test]
fn a_second_run_changes_nothing() {
    let (dir, mut store) = fixture();
    let backups = dir.path().join("sauvegardes");
    let mut first = options(&backups, false);
    first.retire_old = true;
    migrate(&mut store, &first).unwrap();
    let after_first = store.state().unwrap();
    let report = migrate(&mut store, &first).unwrap();
    let after_second = store.state().unwrap();
    assert_eq!(symptoms(&after_first), symptoms(&after_second));
    assert_eq!(by_id(&after_first, "t2").row_log.len(), by_id(&after_second, "t2").row_log.len());
    assert_eq!(report["fusion_signes"][V2]["ecrites"], 0);
    assert_eq!(report["carnet_v1_vers_v2"]["ecrites"], 0);
}

#[test]
fn the_training_log_v1_is_carried_to_v2_once() {
    let (dir, mut store) = fixture();
    let backups = dir.path().join("sauvegardes");
    let report = migrate(&mut store, &options(&backups, false)).unwrap();
    assert_eq!(report["carnet_v1_vers_v2"]["ecrites"], 2);
    let state = store.state().unwrap();
    assert_eq!(by_id(&state, "t2").active_count(), 2);
    migrate(&mut store, &options(&backups, false)).unwrap();
    assert_eq!(by_id(&store.state().unwrap(), "t2").active_count(), 2);
}

#[test]
fn the_identity_keys_are_taken_out_of_the_daily_rows_only_on_request() {
    let (dir, mut store) = fixture();
    let backups = dir.path().join("sauvegardes");
    migrate(&mut store, &options(&backups, false)).unwrap();
    let extra = |store: &Store| {
        let state = store.state().unwrap();
        let mut rows: Vec<_> = by_id(&state, "d").active_rows().map(|r| (r.values["date"].as_str().unwrap().to_owned(), r.values["extra"].as_str().unwrap().to_owned())).collect();
        rows.sort();
        rows
    };
    assert!(extra(&store)[0].1.contains("date_of_birth"), "not touched without the option");
    let mut scrub = options(&backups, false);
    scrub.scrub_identity = true;
    let report = migrate(&mut store, &scrub).unwrap();
    assert_eq!(report["identite"]["lignes_modifiees"], 1);
    let rows = extra(&store);
    assert_eq!(serde_json::from_str::<Value>(&rows[0].1).unwrap(), json!({"vo2_max": 41.5}));
    // The earlier version stays in the journal.
    assert!(by_id(&store.state().unwrap(), "d").row_log.iter().any(|r| r.status == RowStatus::Superseded));
    assert_eq!(migrate(&mut store, &scrub).unwrap()["identite"]["lignes_modifiees"], 0);
}

#[test]
fn the_retirement_deletes_nothing_and_can_be_reversed() {
    let (dir, mut store) = fixture();
    let backups = dir.path().join("sauvegardes");
    let mut retire = options(&backups, false);
    retire.retire_old = true;
    let report = migrate(&mut store, &retire).unwrap();
    let state = store.state().unwrap();
    // The signs journal v1 had a row that could not be carried: it is kept as it is.
    assert_eq!(by_id(&state, "v1").active_count(), 3);
    assert!(report["retrait"][V1]["ignore"].is_string());
    assert_eq!(by_id(&state, "v2").active_count(), 0);
    assert_eq!(by_id(&state, "v2").row_log.len(), 2, "retired rows stay in the journal");
    assert_eq!(by_id(&state, "t1").active_count(), 0);
    assert_eq!(by_id(&state, "dv").active_count(), 0);
    assert_eq!(by_id(&state, "d").active_count(), 2, "the source table is never retired");

    let mut back = options(&backups, false);
    back.restore_old = true;
    let report = migrate(&mut store, &back).unwrap();
    assert_eq!(report["restaurees"][V2], 2);
    let state = store.state().unwrap();
    assert_eq!(by_id(&state, "v2").active_count(), 2);
    assert_eq!(by_id(&state, "dv").active_count(), 1);
    let again = migrate(&mut store, &back).unwrap();
    assert_eq!(again["restaurees"][V2], 0, "restoring twice does not duplicate");
}
