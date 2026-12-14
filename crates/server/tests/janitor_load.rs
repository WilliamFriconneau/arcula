// SPDX-License-Identifier: AGPL-3.0-only
//! Janitor sous charge : le verrou du store reste court, le chien de garde reste arme, et un run
//! interrompu ne reparte pas en boucle (données inventées).
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};

use arcula_core::{EventKind, KeyAuth, NewEvent, Store};
use serde_json::json;

fn new_app(name: &str) -> (arcula_server::App, std::path::PathBuf) {
    // Disque réel (pas de tmpfs) quand il existe : le coût des synchronisations compte ici.
    let base = if std::path::Path::new("/var/tmp").is_dir() { std::path::PathBuf::from("/var/tmp") } else { std::env::temp_dir() };
    let dir = base.join(format!("arcula-jl-{name}-{}", uuid::Uuid::new_v4().simple()));
    std::fs::create_dir_all(&dir).unwrap();
    let path = dir.join("arcula.db");
    let store = Store::open(&path).unwrap();
    store.create_account("alice", None).unwrap();
    (arcula_server::app_at(store, false, path), dir)
}

fn note(i: usize, tags: Vec<String>) -> NewEvent {
    NewEvent {
        account: "alice".into(),
        space: "inbox".into(),
        kind: EventKind::NoteCreated,
        at: arcula_core::now(),
        actor: "test".into(),
        payload: json!({ "note_id": format!("n{i:06}"), "title": format!("Note fictive {i}"), "body": format!("Contenu fictif numéro {i}"), "tags": tags }),
    }
}

/// Ingestion de donnees puis janitor sur un gros volume, chien de garde armé : le verrou du store ne
/// reste jamais pris longtemps, la sonde réelle réussit pendant tout le run.
#[test]
fn a_big_janitor_run_never_holds_the_store_lock_for_long() {
    let (app, dir) = new_app("big");
    {
        let mut memory = app.memory("alice").unwrap();
        let mut batch = Vec::new();
        for i in 0..8000 {
            // 7000 sans étiquette (une proposition chacune), 1000 avec la même étiquette (liens).
            let tags = if i % 8 == 0 { vec!["commune".to_string()] } else { vec![] };
            batch.push(note(i, tags));
        }
        memory.append_batch(batch).unwrap();
    }
    let done = Arc::new(AtomicBool::new(false));
    let probe_app = app.clone();
    let probe_done = done.clone();
    let prober = std::thread::spawn(move || {
        let (mut worst, mut failures, mut samples) = (Duration::ZERO, 0, 0);
        while !probe_done.load(Ordering::Relaxed) {
            let started = Instant::now();
            match arcula_server::watchdog::probe(&probe_app.store, Duration::from_secs(2), Duration::from_secs(5)) {
                Ok(_) => {}
                Err(_) => failures += 1,
            }
            worst = worst.max(started.elapsed());
            samples += 1;
            std::thread::sleep(Duration::from_millis(2));
        }
        (worst, failures, samples)
    });
    let started = Instant::now();
    let result = arcula_server::janitor::propose(&app, &KeyAuth::local("alice")).unwrap();
    let total = started.elapsed();
    done.store(true, Ordering::Relaxed);
    let (worst, failures, samples) = prober.join().unwrap();
    eprintln!("run {total:?}, verrou le plus long {worst:?}, {samples} sondes, {failures} echecs");
    assert!(result["tags"].as_u64().unwrap() >= 7000, "propositions attendues: {result}");
    assert!(result["links"].as_u64().unwrap() > 0, "{result}");
    assert_eq!(failures, 0, "la sonde du chien de garde ne doit jamais échouer ({samples} essais)");
    assert!(worst < Duration::from_millis(1500), "verrou tenu {worst:?} (run total {total:?})");
    let kept = app.store.lock().unwrap().list_proposals("alice").unwrap().len();
    assert_eq!(kept as u64, result["tags"].as_u64().unwrap() + result["links"].as_u64().unwrap() + result["retractions"].as_u64().unwrap());
    let _ = std::fs::remove_dir_all(dir);
}

/// La date du run est écrite AVANT le travail : un run tué en cours ne repart pas au redémarrage.
/// On observe le réglage pendant que le run tourne encore.
#[test]
fn the_ingest_run_is_stamped_before_the_work_starts() {
    let (app, dir) = new_app("stamp");
    {
        let mut memory = app.memory("alice").unwrap();
        memory.append_batch((0..8000).map(|i| note(i, vec![])).collect()).unwrap();
    }
    let past = arcula_core::now() - 3600;
    {
        let meta = app.store.lock().unwrap();
        meta.set_setting("janitor_enabled", "1").unwrap();
        meta.set_setting("janitor_ingest_at:alice", &past.to_string()).unwrap();
    }
    let finished = Arc::new(AtomicBool::new(false));
    let (watch_app, watch_finished) = (app.clone(), finished.clone());
    let watcher = std::thread::spawn(move || {
        // Vrai si la date de run est visible alors que le run n'est pas fini.
        loop {
            let done = watch_finished.load(Ordering::SeqCst);
            let stamp = watch_app.store.lock().unwrap().setting("janitor_ingest_run:alice").unwrap();
            if stamp.is_some() {
                return !done;
            }
            if done {
                return false;
            }
            std::thread::sleep(Duration::from_millis(1));
        }
    });
    app.janitor_ingest_tick();
    finished.store(true, Ordering::SeqCst);
    assert!(watcher.join().unwrap(), "la date du run n'etait pas posee avant la fin du travail");
    let meta = app.store.lock().unwrap();
    let stamped: i64 = meta.setting("janitor_ingest_run:alice").unwrap().unwrap().parse().unwrap();
    // Un redémarrage ne relance donc pas le même travail.
    assert!(!arcula_server::janitor::should_run_after_ingest(true, past, stamped, arcula_core::now()));
    drop(meta);
    let _ = std::fs::remove_dir_all(dir);
}

#[test]
fn clearing_proposals_removes_only_one_batch_at_a_time() {
    let store = Store::in_memory().unwrap();
    let rows = (0..arcula_server::janitor::PROPOSAL_CHUNK + 1)
        .map(|index| ("tag", "inbox".into(), index.to_string(), json!({"tag": "inbox"})))
        .collect::<Vec<_>>();
    store.add_proposals("sample", &rows).unwrap();
    store.add_proposal("other", "tag", "inbox", "example", &json!({"tag": "inbox"})).unwrap();

    let removed = store.clear_proposals_batch("sample", arcula_server::janitor::PROPOSAL_CHUNK as u32).unwrap();
    assert_eq!(removed, arcula_server::janitor::PROPOSAL_CHUNK);
    assert_eq!(store.list_proposals("sample").unwrap().len(), 1);
    assert_eq!(store.list_proposals("other").unwrap().len(), 1);
}
