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
        blobs_dir: Some(dir),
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
    assert!(report["retrait"][V1]["refuse"].is_string());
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

fn plain_options<'a>(dir: &'a std::path::Path) -> Options<'a> {
    options(dir, false)
}

#[test]
fn a_severity_word_with_no_level_is_kept_in_the_row_and_counted() {
    let (dir, mut store) = fixture();
    base(
        &mut store,
        "v2b",
        "Journal des signes v2 bis",
        cols(&[("origine_id", "text"), ("date", "text"), ("signe", "text"), ("severite", "text")]),
        vec![],
    );
    // A word of the source that has no level, in the journal v2.
    let events = vec![event(
        EventKind::RowsAdded,
        json!({"base": "v2", "rows": [{"id": "odd", "values": {"origine_id": "e9", "date": "2026-02-09", "signe": "Toux", "severite": "bizarre"},
            "at": 100, "author": "test", "source": "test", "origin": null}]}),
    )];
    store.append_batch(events).unwrap();
    let backups = dir.path().join("sauvegardes");
    let report = migrate(&mut store, &plain_options(&backups)).unwrap();
    let merged = &report["fusion_signes"][V2];
    assert_eq!(merged["severite_conservee"]["lignes"], 1, "{report}");
    assert_eq!(merged["severite_conservee"]["valeurs"][0]["valeur"], "bizarre");
    let state = store.state().unwrap();
    let row = by_id(&state, "v2").active_rows().count();
    assert!(row >= 3);
    let found = symptoms(&state).into_iter().find(|values| values["id_entree"].as_str().is_some_and(|id| id.contains("odd") || id == "e9")).unwrap();
    assert!(found["intensite"].is_null() || found["intensite"] == "", "no fifth level, the cell stays empty: {found}");
    let extra: Value = serde_json::from_str(found["extra"].as_str().unwrap()).unwrap();
    assert_eq!(extra["severite_origine"], "bizarre");
    assert_eq!(report["verification"]["ok"], true, "{report}");
}

#[test]
fn a_row_already_there_with_other_values_blocks_the_retirement() {
    let (dir, mut store) = fixture();
    // "Symptômes" already holds the id e1 of the source, with other values.
    base(
        &mut store,
        "s",
        SYMPTOMS,
        cols(&[("id_entree", "text"), ("date", "date"), ("instant", "text"), ("categorie", "text"), ("intensite", "text"), ("libelle", "text"),
               ("note", "text"), ("source", "text"), ("origine", "text"), ("extra", "text")]),
        vec![json!({"id_entree": "e1", "date": "2026-02-03", "instant": "2026-02-03T00:00:00", "categorie": "nausea", "intensite": "severe",
                     "source": "migration-sante", "origine": "migration-sante:sign_v2"})],
    );
    let backups = dir.path().join("sauvegardes");
    let mut retire = plain_options(&backups);
    retire.retire_old = true;
    let report = migrate(&mut store, &retire).unwrap();
    assert_eq!(report["fusion_signes"][V2]["differentes"].as_array().unwrap().len(), 1, "{report}");
    assert!(report["retrait"][V2]["refuse"].is_string(), "{report}");
    let state = store.state().unwrap();
    assert_eq!(by_id(&state, "v2").active_count(), 2, "the journal keeps its rows");
    let held = by_id(&state, "s").active_rows().find(|r| r.values["id_entree"] == "e1").unwrap();
    assert_eq!(held.values["intensite"], "severe", "the row already there is not overwritten");
}

#[test]
fn the_backup_is_private_and_never_goes_inside_a_repository() {
    let (dir, mut store) = fixture();
    let backups = dir.path().join("sauvegardes");
    let report = migrate(&mut store, &plain_options(&backups)).unwrap();
    let first = report["sauvegardes"][0].as_str().unwrap();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        assert_eq!(std::fs::metadata(first).unwrap().permissions().mode() & 0o777, 0o600);
    }
    // A folder inside a work tree is refused, before anything is written.
    let tree = dir.path().join("depot");
    std::fs::create_dir_all(tree.join(".git")).unwrap();
    let (_other, mut store2) = fixture();
    let error = migrate(&mut store2, &plain_options(&tree.join("sauvegardes"))).unwrap_err();
    assert!(error.contains("git work tree"), "{error}");
    assert!(!tree.join("sauvegardes").exists() || std::fs::read_dir(tree.join("sauvegardes")).unwrap().next().is_none());
}

#[test]
fn the_restoration_makes_a_backup_first() {
    let (dir, mut store) = fixture();
    let backups = dir.path().join("sauvegardes");
    let mut retire = plain_options(&backups);
    retire.retire_old = true;
    migrate(&mut store, &retire).unwrap();
    let before = std::fs::read_dir(&backups).unwrap().count();
    let mut back = plain_options(&backups);
    back.restore_old = true;
    let report = migrate(&mut store, &back).unwrap();
    assert!(report["sauvegardes"].as_array().is_some_and(|files| !files.is_empty()), "{report}");
    assert!(std::fs::read_dir(&backups).unwrap().count() > before);
    // Without a folder, a restoration that would write is refused.
    let mut none = plain_options(&backups);
    none.restore_old = true;
    none.backup_dir = None;
    let (_d, mut store2) = fixture();
    let mut retire2 = plain_options(&backups);
    retire2.retire_old = true;
    migrate(&mut store2, &retire2).unwrap();
    assert!(migrate(&mut store2, &none).is_err());
}

#[test]
fn a_dashboard_that_reads_a_priority_table_is_reported_and_keeps_it() {
    let (dir, mut store) = fixture();
    let blobs = dir.path().join("blobs");
    let manifest = json!({ "title": "Sante", "cards": [{ "type": "kpi", "base": "dv" }]}).to_string();
    let sha = "a".repeat(64);
    std::fs::create_dir_all(blobs.join(&sha[..2])).unwrap();
    std::fs::write(blobs.join(&sha[..2]).join(&sha), &manifest).unwrap();
    store
        .append_batch(vec![event(
            EventKind::FileStored,
            json!({"id": "f1", "name": "sante.dashboard.json", "mime": "application/json", "size": manifest.len(), "sha256": sha,
                   }),
        )])
        .unwrap();
    let backups = dir.path().join("sauvegardes");
    let mut dry = plain_options(&backups);
    dry.dry_run = true;
    dry.retire_old = true;
    dry.blobs_dir = Some(&blobs);
    let report = migrate(&mut store, &dry).unwrap();
    let listed = report["tableaux_de_bord"]["lisent_une_table_remplacee"].as_array().unwrap();
    assert_eq!(listed.len(), 1, "{report}");
    assert_eq!(listed[0]["table"], DAILY_VIEW);
    assert!(report["retrait"][DAILY_VIEW]["refuse"].is_string(), "{report}");
    // The real run keeps the table too.
    let mut real = plain_options(&backups);
    real.retire_old = true;
    real.blobs_dir = Some(&blobs);
    migrate(&mut store, &real).unwrap();
    assert_eq!(by_id(&store.state().unwrap(), "dv").active_count(), 1);
}

#[test]
fn a_training_field_with_no_free_column_goes_to_a_fallback_field() {
    let (dir, mut store) = fixture();
    // v2 with a text column that is not named like a note.
    let backups = dir.path().join("sauvegardes");
    store
        .append_batch(vec![event(
            EventKind::RowsAdded,
            json!({"base": "t1", "rows": [{"id": "tx", "values": {"date": "2026-02-03", "exercice": "Dips", "charge": 20, "tempo": "2-0-1"},
                "at": 100, "author": "test", "source": "test", "origin": null}]}),
        )])
        .unwrap();
    let report = migrate(&mut store, &plain_options(&backups)).unwrap();
    assert!(report["carnet_v1_vers_v2"]["refusees"].as_array().unwrap().is_empty(), "{report}");
    assert_eq!(report["carnet_v1_vers_v2"]["champ_de_repli"].as_array().unwrap().len(), 1, "{report}");
}

#[test]
fn the_retirement_fails_closed_when_the_dashboards_cannot_be_checked() {
    // No folder of the stored files: nothing is retired.
    let (dir, mut store) = fixture();
    let backups = dir.path().join("sauvegardes");
    let mut blind = plain_options(&backups);
    blind.retire_old = true;
    blind.blobs_dir = None;
    let report = migrate(&mut store, &blind).unwrap();
    assert!(report["retrait"][V2]["refuse"].is_string(), "{report}");
    assert_eq!(by_id(&store.state().unwrap(), "v2").active_count(), 2);
    // A dashboard whose content is missing: nothing is retired either.
    let (dir, mut store) = fixture();
    let sha = "b".repeat(64);
    store
        .append_batch(vec![event(
            EventKind::FileStored,
            json!({"id": "f2", "name": "x.dashboard.json", "mime": "application/json", "size": 10, "sha256": sha}),
        )])
        .unwrap();
    let blobs = dir.path().join("blobs");
    std::fs::create_dir_all(&blobs).unwrap();
    let backups = dir.path().join("sauvegardes");
    let mut unreadable = plain_options(&backups);
    unreadable.retire_old = true;
    unreadable.blobs_dir = Some(&blobs);
    let report = migrate(&mut store, &unreadable).unwrap();
    assert!(report["retrait"][V2]["refuse"].is_string(), "{report}");
    assert_eq!(by_id(&store.state().unwrap(), "v2").active_count(), 2);
}

#[test]
fn a_refused_backup_folder_in_a_repository_is_not_even_created() {
    let (dir, mut store) = fixture();
    let tree = dir.path().join("depot");
    std::fs::create_dir_all(tree.join(".git")).unwrap();
    let target = tree.join("a").join("b");
    assert!(migrate(&mut store, &plain_options(&target)).is_err());
    assert!(!tree.join("a").exists(), "nothing is created before the refusal");
}

#[test]
fn rows_already_carried_by_hand_are_not_written_again() {
    let dir = tempfile::Builder::new().prefix("arcula-test-").tempdir().unwrap();
    let mut store = Store::open(dir.path().join("arcula.db")).unwrap();
    store.create_account("alice", None).unwrap();
    let rows = |id: &str, rows: Vec<(&str, Value)>| {
        let rows: Vec<Value> = rows.into_iter().map(|(row, values)| json!({"id": row, "values": values, "at": 100, "author": "test", "source": "test", "origin": null})).collect();
        event(EventKind::RowsAdded, json!({"base": id, "rows": rows}))
    };
    let create = |id: &str, name: &str, columns: Value| event(EventKind::BaseCreated, json!({"id": id, "name": name, "columns": columns, "created_at": 1}));
    let symptom_cols = cols(&[("id_entree", "text"), ("date", "date"), ("instant", "text"), ("categorie", "text"), ("intensite", "text"), ("libelle", "text"),
                              ("note", "text"), ("source", "text"), ("origine", "text"), ("extra", "text")]);
    store
        .append_batch(vec![
            create("v1", V1, cols(&[("date", "text"), ("signe", "text"), ("remarque", "text")])),
            create("v2", V2, cols(&[("origine_id", "text"), ("date", "text"), ("signe", "text"), ("remarque", "text")])),
            create("s", SYMPTOMS, symptom_cols),
            // Fictional ids: the first eight characters are what the remark quotes.
            rows("s", vec![("aaaaaaaa0000", json!({"id_entree": "by-hand", "date": "2026-03-01", "instant": "2026-03-01T00:00:00", "categorie": "fatigue",
                                                    "source": "manual", "origine": "manual"}))]),
            rows("v2", vec![
                ("bbbbbbbb0000", json!({"origine_id": "x1", "date": "2026-03-01", "signe": "Fatigue", "remarque": "migré vers Symptômes/aaaaaaaa"})),
                ("cccccccc0000", json!({"origine_id": "x2", "date": "2026-03-02", "signe": "Fatigue"})),
                ("dddddddd0000", json!({"origine_id": "x3", "date": "2026-03-05", "signe": "Fatigue", "remarque": "migré vers Symptômes/aaaaaaaa"})),
            ]),
            rows("v1", vec![
                ("eeeeeeee0000", json!({"date": "2026-03-02", "signe": "Fatigue", "remarque": "→ v2/cccccccc"})),
                ("ffffffff0000", json!({"date": "2026-03-09", "signe": "Fatigue"})),
            ]),
        ])
        .unwrap();
    let backups = dir.path().join("sauvegardes");
    let report = migrate(&mut store, &plain_options(&backups)).unwrap();
    assert_eq!(report["fusion_signes"][V2]["reprises_a_la_main"], 1, "{report}");
    assert_eq!(report["fusion_signes"][V2]["ecrites"], 2, "the row with another date is written: {report}");
    assert_eq!(report["fusion_signes"][V1]["reprises_a_la_main"], 1, "{report}");
    assert_eq!(report["fusion_signes"][V1]["ecrites"], 1, "{report}");
    let state = store.state().unwrap();
    // One row by hand, plus: v2 x2 and x3 (wrong date), v1 with no remark.
    assert_eq!(by_id(&state, "s").active_count(), 4, "{report}");
    let again = migrate(&mut store, &plain_options(&backups)).unwrap();
    assert_eq!(again["fusion_signes"][V2]["ecrites"], 0, "{again}");
    assert_eq!(again["fusion_signes"][V1]["ecrites"], 0, "{again}");
}
