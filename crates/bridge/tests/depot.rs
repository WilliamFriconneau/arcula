// SPDX-License-Identifier: AGPL-3.0-only
//! The deposit of an audio against a Scribe server that really runs, here
//! on the same machine: the server's own router, in its own thread, over
//! real TCP. Every rule of the core has its proof here.

use std::net::SocketAddr;
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};

use arcula_core::Store;
use bridge::{Config, Outbox, Scribe};

/// A Scribe server on an ephemeral port, with one account and its key.
fn serveur_scribe() -> (tempfile::TempDir, arcula_server::App, String, String) {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("arcula.db");
    let store = Store::open(&path).unwrap();
    store.create_account("alice", None).unwrap();
    let key = store.create_key("alice", None).unwrap();
    let app = arcula_server::app_at(store, false, path);
    let router = arcula_server::router_with_app(app.clone())
        .layer(axum::Extension(axum::extract::connect_info::ConnectInfo(
            SocketAddr::from(([127, 0, 0, 1], 0)),
        )));
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let port = listener.local_addr().unwrap().port();
    std::thread::spawn(move || {
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap();
        runtime.block_on(async move {
            listener.set_nonblocking(true).unwrap();
            let listener = tokio::net::TcpListener::from_std(listener).unwrap();
            axum::serve(listener, router).await.unwrap();
        });
    });
    (dir, app, format!("http://127.0.0.1:{port}"), key)
}

/// A server that answers nonsense: a chunk size no sane server would ask.
/// The deposit must stop on it, not obey it.
fn serveur_fou() -> String {
    let app = axum::Router::new().route(
        "/voice/upload/start",
        axum::routing::post(|| async {
            axum::Json(serde_json::json!({ "task_id": "fou", "chunk_size": 0 }))
        }),
    );
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let port = listener.local_addr().unwrap().port();
    std::thread::spawn(move || {
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap();
        runtime.block_on(async move {
            listener.set_nonblocking(true).unwrap();
            let listener = tokio::net::TcpListener::from_std(listener).unwrap();
            axum::serve(listener, app).await.unwrap();
        });
    });
    format!("http://127.0.0.1:{port}")
}

fn wav_fictif(secondes: usize) -> Vec<u8> {
    // 16 kHz mono 16 bits: two bytes per sample, so a real length.
    let data = vec![0u8; 16000 * 2 * secondes];
    let mut wav = Vec::new();
    wav.extend_from_slice(b"RIFF");
    wav.extend_from_slice(&((36 + data.len()) as u32).to_le_bytes());
    wav.extend_from_slice(b"WAVEfmt ");
    wav.extend_from_slice(&16u32.to_le_bytes());
    wav.extend_from_slice(&1u16.to_le_bytes());
    wav.extend_from_slice(&1u16.to_le_bytes());
    wav.extend_from_slice(&16000u32.to_le_bytes());
    wav.extend_from_slice(&16000u32.to_le_bytes());
    wav.extend_from_slice(&2u16.to_le_bytes());
    wav.extend_from_slice(&16u16.to_le_bytes());
    wav.extend_from_slice(b"data");
    wav.extend_from_slice(&(data.len() as u32).to_le_bytes());
    wav.extend_from_slice(&data);
    wav
}

/// The bytes the server received for one task, straight from its disk.
fn octets_du_serveur(app: &arcula_server::App, task: &str) -> Vec<u8> {
    std::fs::read(
        app.accounts_dir
            .join("alice")
            .join("voice")
            .join(task)
            .join("part.bin"),
    )
    .unwrap()
}

#[test]
fn un_fichier_vide_n_est_pas_un_audio() {
    let dossiers = tempfile::tempdir().unwrap();
    let config = Config {
        server: "https://scribe.example.net".into(),
        key: "k".into(),
        outbox: dossiers.path().join("outbox"),
    };
    let chemin = dossiers.path().join("vide.wav");
    std::fs::write(&chemin, b"").unwrap();
    assert!(config.keep_audio(&chemin, "Vide", 1).is_err());
    assert!(Outbox::open(&config.outbox).unwrap().queued().is_empty());
}

#[test]
fn une_panne_reseau_ne_compte_pas_comme_une_tentative() {
    let (_dir, _app, base, key) = serveur_scribe();
    let dossiers = tempfile::tempdir().unwrap();
    // The address is wrong on purpose: nothing answers, that is a panne.
    let hors_ligne = Config {
        server: "http://127.0.0.1:1".into(),
        key: key.clone(),
        outbox: dossiers.path().join("outbox"),
    };
    let audio = wav_fictif(2);
    let chemin = dossiers.path().join("reunion.wav");
    std::fs::write(&chemin, &audio).unwrap();
    hors_ligne
        .keep_audio(&chemin, "Réunion de test", 1_800_000_000)
        .unwrap();
    // Five pannes in a row: nothing counts, nothing is given up.
    for _ in 0..5 {
        assert_eq!(hors_ligne.flush(1_800_000_001).unwrap(), 1);
    }
    let attente = Outbox::open(&hors_ligne.outbox).unwrap();
    let queued = attente.queued();
    assert_eq!(queued.len(), 1);
    assert_eq!(queued[0].attempts, 0, "a network failure is not the item's fault");
    assert_eq!(queued[0].state, "queued");
    // Back online: the same outbox empties into the real server.
    let config = Config {
        server: base,
        key,
        outbox: dossiers.path().join("outbox"),
    };
    assert_eq!(config.flush(1_800_000_010).unwrap(), 0);
    let attente = Outbox::open(&config.outbox).unwrap();
    assert!(attente.queued().is_empty());
    assert_eq!(attente.sent().len(), 1);
}

#[test]
fn un_refus_compte_mais_rien_n_est_abandonne() {
    let (_dir, _app, base, bonne) = serveur_scribe();
    let dossiers = tempfile::tempdir().unwrap();
    let config = Config {
        server: base.clone(),
        key: "ark_inconnue".into(),
        outbox: dossiers.path().join("outbox"),
    };
    let audio = wav_fictif(1);
    let chemin = dossiers.path().join("dictee.wav");
    std::fs::write(&chemin, &audio).unwrap();
    config.keep_audio(&chemin, "Dictee de test", 1_800_000_000).unwrap();
    // The key is wrong: five refusals mark the item `refused`...
    for _ in 0..5 {
        assert_eq!(config.flush(1_800_000_001).unwrap(), 1);
    }
    let attente = Outbox::open(&config.outbox).unwrap();
    let queued = attente.queued();
    assert_eq!(queued[0].state, "refused", "five refusals are shown");
    assert_eq!(queued[0].attempts, 5);
    assert!(!queued[0].detail.is_empty());
    // ...but nothing is abandoned: the key changes, the same flush empties it.
    let corrigée = Config {
        server: base,
        key: bonne,
        outbox: dossiers.path().join("outbox"),
    };
    assert_eq!(
        corrigée.flush(1_800_000_010).unwrap(),
        0,
        "a changed key retries a refused item"
    );
    let attente = Outbox::open(&corrigée.outbox).unwrap();
    assert!(attente.queued().is_empty());
    assert_eq!(attente.sent().len(), 1);
}

#[test]
fn un_gros_audio_part_entier_en_une_seule_tache() {
    let (_dir, app, base, key) = serveur_scribe();
    let dossiers = tempfile::tempdir().unwrap();
    let config = Config {
        server: base,
        key,
        outbox: dossiers.path().join("outbox"),
    };
    // Bigger than the old limit: one task, one deposit, no cutting.
    let gros = vec![7u8; 25 * 1024 * 1024 + 1024];
    let chemin = dossiers.path().join("congres.wav");
    std::fs::write(&chemin, &gros).unwrap();
    config.keep_audio(&chemin, "Congrès", 1_800_000_000).unwrap();
    assert_eq!(config.flush(1_800_000_001).unwrap(), 0);
    let store = app.store.read();
    let tasks = store.voice_tasks("alice").unwrap();
    drop(store);
    assert_eq!(tasks.len(), 1, "one audio, one task, no parts");
    assert_eq!(tasks[0].size_bytes, gros.len() as i64);
    assert_eq!(tasks[0].status, "queued");
    // The bytes that reached the server are the bytes that left.
    let received = octets_du_serveur(&app, &tasks[0].id);
    assert_eq!(received.len(), gros.len());
    assert_eq!(received, gros);
}

#[test]
fn un_depôt_interrompu_reprend_sans_doublon() {
    let (_dir, app, base, key) = serveur_scribe();
    let dossiers = tempfile::tempdir().unwrap();
    let config = Config {
        server: base.clone(),
        key: key.clone(),
        outbox: dossiers.path().join("outbox"),
    };
    // Three chunks long: the interruption falls in the middle.
    let audio = wav_fictif(300);
    let chemin = dossiers.path().join("reunion.wav");
    std::fs::write(&chemin, &audio).unwrap();
    let entry = config
        .keep_audio(&chemin, "Réunion longue", 1_800_000_000)
        .unwrap();
    // The app had begun: the server holds the task with its first chunk,
    // the outbox holds the task id, then the machine went down.
    let scribe = Scribe::new(&base, &key).unwrap();
    let (task, pas) = scribe
        .start("Réunion longue", "reunion.wav", "audio/wav", audio.len() as u64)
        .unwrap();
    assert!(pas < audio.len(), "the test must interrupt mid-audio");
    scribe.put_chunk(&task, 0, &audio[..pas]).unwrap();
    let outbox = Outbox::open(&config.outbox).unwrap();
    outbox.set_task(&entry, &task, pas).unwrap();
    // The send resumes at the server's own offset: no duplicate task, the
    // whole audio arrives once.
    assert_eq!(config.flush(1_800_000_010).unwrap(), 0);
    let store = app.store.read();
    let tasks = store.voice_tasks("alice").unwrap();
    drop(store);
    assert_eq!(tasks.len(), 1, "the resume must not open a second task");
    assert_eq!(tasks[0].id, task);
    let received = octets_du_serveur(&app, &task);
    assert_eq!(received, audio, "the resumed deposit carries the whole audio");
    // A task the server forgot starts over, still without a duplicate kept.
    let entry2 = config.keep_audio(&chemin, "Autre", 1_800_000_020).unwrap();
    outbox.set_task(&entry2, "forgotten", pas).unwrap();
    assert_eq!(config.flush(1_800_000_030).unwrap(), 0);
    let store = app.store.read();
    let tasks = store.voice_tasks("alice").unwrap();
    drop(store);
    assert_eq!(tasks.len(), 2, "the forgotten task is replaced, not kept");
}

#[test]
fn une_taille_de_morceau_insensee_arrete_le_depôt() {
    let base = serveur_fou();
    let dossiers = tempfile::tempdir().unwrap();
    let config = Config {
        server: base,
        key: "k".into(),
        outbox: dossiers.path().join("outbox"),
    };
    let audio = wav_fictif(1);
    let chemin = dossiers.path().join("fou.wav");
    std::fs::write(&chemin, &audio).unwrap();
    config.keep_audio(&chemin, "Fou", 1_800_000_000).unwrap();
    assert_eq!(config.flush(1_800_000_001).unwrap(), 1, "the deposit stops");
    let attente = Outbox::open(&config.outbox).unwrap();
    let queued = attente.queued();
    assert_eq!(queued.len(), 1);
    assert_eq!(queued[0].attempts, 0, "a server's own failure is not the item's fault");
    assert!(
        queued[0].detail.contains("chunks"),
        "the reason is said: {}",
        queued[0].detail
    );
}

#[test]
fn un_seul_envoi_a_la_fois() {
    let (_dir, _app, base, key) = serveur_scribe();
    let dossiers = tempfile::tempdir().unwrap();
    let config = Config {
        server: base,
        key,
        outbox: dossiers.path().join("outbox"),
    };
    let audio = wav_fictif(1);
    let chemin = dossiers.path().join("dictee.wav");
    std::fs::write(&chemin, &audio).unwrap();
    config.keep_audio(&chemin, "Dictee", 1_800_000_000).unwrap();
    // Another flush already runs: this one steps aside and says what waits.
    let outbox = Outbox::open(&config.outbox).unwrap();
    let _lock = outbox.acquire_flush().unwrap().unwrap();
    assert_eq!(
        config.flush(1_800_000_001).unwrap(),
        1,
        "a second flush changes nothing"
    );
    assert_eq!(Outbox::open(&config.outbox).unwrap().queued().len(), 1);
}

/// A server that opens the task but says nothing about it: no status at all.
/// The missing answer must not be read as a success.
fn serveur_muet() -> String {
    let app = axum::Router::new()
        .route(
            "/voice/upload/start",
            axum::routing::post(|| async {
                axum::Json(serde_json::json!({
                    "task_id": "muet",
                    "chunk_size": 4 * 1024 * 1024,
                }))
            }),
        )
        .route(
            "/voice/upload/{id}",
            axum::routing::get(|| async { axum::Json(serde_json::json!({})) }),
        );
    spawn_local(app)
}

/// A server that fails on start, with its own words.
fn serveur_cassé() -> String {
    let app = axum::Router::new().route(
        "/voice/upload/start",
        axum::routing::post(|| async {
            (
                axum::http::StatusCode::INTERNAL_SERVER_ERROR,
                axum::Json(serde_json::json!({
                    "error": { "code": "internal", "message": "le moteur est mort" }
                })),
            )
        }),
    );
    spawn_local(app)
}

/// Serves one router on an ephemeral port, in its own thread.
fn spawn_local(app: axum::Router) -> String {
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let port = listener.local_addr().unwrap().port();
    std::thread::spawn(move || {
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap();
        runtime.block_on(async move {
            listener.set_nonblocking(true).unwrap();
            let listener = tokio::net::TcpListener::from_std(listener).unwrap();
            axum::serve(listener, app).await.unwrap();
        });
    });
    format!("http://127.0.0.1:{port}")
}

#[test]
fn une_tache_que_le_serveur_n_a_pas_finie_est_gardee() {
    let (_dir, app, base, key) = serveur_scribe();
    let dossiers = tempfile::tempdir().unwrap();
    let config = Config {
        server: base,
        key,
        outbox: dossiers.path().join("outbox"),
    };
    let audio = wav_fictif(1);
    let chemin = dossiers.path().join("dictee.wav");
    std::fs::write(&chemin, &audio).unwrap();
    let entry = config.keep_audio(&chemin, "Dictee", 1_800_000_000).unwrap();
    // The deposit had begun: the server holds the task, the outbox knows it.
    let scribe = Scribe::new(&config.server, &config.key).unwrap();
    let (task, pas) = scribe
        .start("Dictee", "dictee.wav", "audio/wav", audio.len() as u64)
        .unwrap();
    let outbox = Outbox::open(&config.outbox).unwrap();
    outbox.set_task(&entry, &task, pas).unwrap();
    // The transcription engine dies on this one.
    app.store
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .voice_task_set_status(&task, "error", Some("le moteur est mort"), None)
        .unwrap();
    // The deposit must not read "error" as a success: the audio stays,
    // whole, and the failure is said and counted.
    assert_eq!(config.flush(1_800_000_010).unwrap(), 1, "the audio stays");
    let attente = Outbox::open(&config.outbox).unwrap();
    let queued = attente.queued();
    assert_eq!(queued.len(), 1);
    assert_eq!(queued[0].attempts, 1, "a dead task counts as a failure");
    assert!(
        queued[0].detail.contains("error"),
        "the status is said: {}",
        queued[0].detail
    );
    assert_eq!(
        attente.bytes_of(&queued[0]).unwrap().len(),
        audio.len(),
        "nothing is lost"
    );
    assert!(attente.sent().is_empty(), "nothing is marked sent");
    assert_eq!(queued[0].task_id, None, "a dead task is forgotten");
    // The engine is fixed. The dead task stays dead on the server, so the
    // next flush opens a new one and the whole audio goes.
    assert_eq!(config.flush(1_800_000_020).unwrap(), 0, "the audio leaves again");
    let attente = Outbox::open(&config.outbox).unwrap();
    assert!(attente.queued().is_empty());
    assert_eq!(attente.sent().len(), 1);
    let store = app.store.read();
    let tasks = store.voice_tasks("alice").unwrap();
    drop(store);
    assert_eq!(tasks.len(), 2, "one dead task, one new task");
    let neuve = tasks.iter().find(|t| t.id != task).unwrap();
    assert_eq!(neuve.status, "queued");
    assert_eq!(octets_du_serveur(&app, &neuve.id), audio);
}

/// A server that takes no byte: every start opens a new task, every status
/// is `statut`, every chunk meets a failing disk.
/// Returns its address and how many tasks it opened.
fn serveur_qui_repond(statut: &'static str) -> (String, Arc<AtomicUsize>) {
    let ouvertes = Arc::new(AtomicUsize::new(0));
    let compteur = ouvertes.clone();
    let app = axum::Router::new()
        .route(
            "/voice/upload/start",
            axum::routing::post(move || {
                let n = compteur.fetch_add(1, Ordering::SeqCst) + 1;
                async move {
                    axum::Json(serde_json::json!({
                        "task_id": format!("t{n}"),
                        "chunk_size": 4 * 1024 * 1024,
                    }))
                }
            }),
        )
        .route(
            "/voice/upload/{id}",
            axum::routing::get(move || async move {
                axum::Json(serde_json::json!({ "status": statut, "next_offset": 0 }))
            }),
        )
        .route(
            "/voice/upload/{id}/{offset}",
            axum::routing::put(|| async { axum::http::StatusCode::INTERNAL_SERVER_ERROR }),
        );
    (spawn_local(app), ouvertes)
}

/// One audio waiting in a fresh outbox, for the server at `base`.
fn un_audio_en_attente(base: String) -> (tempfile::TempDir, Config) {
    let dossiers = tempfile::tempdir().unwrap();
    let config = Config {
        server: base,
        key: "k".into(),
        outbox: dossiers.path().join("outbox"),
    };
    let chemin = dossiers.path().join("dictee.wav");
    std::fs::write(&chemin, wav_fictif(1)).unwrap();
    config.keep_audio(&chemin, "Dictee", 1_800_000_000).unwrap();
    (dossiers, config)
}

#[test]
fn un_envoi_coupe_garde_sa_tache() {
    // The task opens, then the chunk fails: the item must keep the task it
    // was given, or every cut would leave one more task on the server.
    let (base, ouvertes) = serveur_qui_repond("uploading");
    let (_dossiers, config) = un_audio_en_attente(base);
    for _ in 0..3 {
        assert_eq!(config.flush(1_800_000_001).unwrap(), 1);
    }
    let queued = Outbox::open(&config.outbox).unwrap().queued();
    assert_eq!(queued[0].task_id.as_deref(), Some("t1"));
    assert_eq!(queued[0].attempts, 0, "the server's own failure is not the item's fault");
    assert_eq!(ouvertes.load(Ordering::SeqCst), 1, "one audio, one task");
}

#[test]
fn des_taches_qui_meurent_toujours_finissent_par_se_dire() {
    // A new task at most every other flush, each dead one counted: after
    // five the item is shown as refused, and the audio is still there.
    let (base, ouvertes) = serveur_qui_repond("error");
    let (_dossiers, config) = un_audio_en_attente(base);
    for _ in 0..10 {
        assert_eq!(config.flush(1_800_000_001).unwrap(), 1);
    }
    let attente = Outbox::open(&config.outbox).unwrap();
    let queued = attente.queued();
    assert_eq!(ouvertes.load(Ordering::SeqCst), 5);
    assert_eq!(queued[0].attempts, 5);
    assert_eq!(queued[0].state, "refused");
    assert_eq!(attente.bytes_of(&queued[0]).unwrap(), wav_fictif(1));
}

#[test]
fn un_statut_inconnu_a_ses_essais_avant_d_etre_oublie() {
    // A newer server may have a word this app does not know: the task is
    // kept while it has attempts left, then a new one is opened.
    let (base, ouvertes) = serveur_qui_repond("paused");
    let (_dossiers, config) = un_audio_en_attente(base);
    // The first flush opens the task, the four next ones ask about it.
    for _ in 0..5 {
        assert_eq!(config.flush(1_800_000_001).unwrap(), 1);
    }
    let outbox = Outbox::open(&config.outbox).unwrap();
    assert_eq!(outbox.queued()[0].task_id.as_deref(), Some("t1"));
    assert_eq!(config.flush(1_800_000_002).unwrap(), 1);
    assert_eq!(outbox.queued()[0].task_id, None, "five times is enough");
    assert_eq!(config.flush(1_800_000_003).unwrap(), 1);
    assert_eq!(ouvertes.load(Ordering::SeqCst), 2);
}

#[test]
fn un_statut_absent_n_est_pas_un_succès() {
    let base = serveur_muet();
    let dossiers = tempfile::tempdir().unwrap();
    let config = Config {
        server: base,
        key: "k".into(),
        outbox: dossiers.path().join("outbox"),
    };
    let audio = wav_fictif(1);
    let chemin = dossiers.path().join("dictee.wav");
    std::fs::write(&chemin, &audio).unwrap();
    let entry = config.keep_audio(&chemin, "Dictee", 1_800_000_000).unwrap();
    // The deposit had begun: the outbox knows the task, the server says
    // nothing about it. The missing answer must not be read as a success.
    let outbox = Outbox::open(&config.outbox).unwrap();
    outbox.set_task(&entry, "muet", 4 * 1024 * 1024).unwrap();
    assert_eq!(config.flush(1_800_000_001).unwrap(), 1);
    let attente = Outbox::open(&config.outbox).unwrap();
    let queued = attente.queued();
    assert_eq!(queued.len(), 1);
    assert_eq!(queued[0].attempts, 1, "a missing answer is not a success");
    assert!(!queued[0].detail.is_empty());
    assert_eq!(attente.bytes_of(&queued[0]).unwrap().len(), audio.len());
    assert!(attente.sent().is_empty());
}

#[test]
fn le_mot_du_serveur_est_dit() {
    let base = serveur_cassé();
    let dossiers = tempfile::tempdir().unwrap();
    let config = Config {
        server: base,
        key: "k".into(),
        outbox: dossiers.path().join("outbox"),
    };
    let audio = wav_fictif(1);
    let chemin = dossiers.path().join("dictee.wav");
    std::fs::write(&chemin, &audio).unwrap();
    config.keep_audio(&chemin, "Dictee", 1_800_000_000).unwrap();
    assert_eq!(config.flush(1_800_000_001).unwrap(), 1);
    let attente = Outbox::open(&config.outbox).unwrap();
    let queued = attente.queued();
    assert_eq!(queued.len(), 1);
    assert_eq!(
        queued[0].attempts, 0,
        "a server's own failure is not the item's fault"
    );
    assert!(
        queued[0].detail.contains("le moteur est mort"),
        "the server's own words are kept: {}",
        queued[0].detail
    );
}

#[test]
fn le_verrou_d_un_flush_mort_ne_bloque_pas_les_suivants() {
    let (_dir, _app, base, key) = serveur_scribe();
    let dossiers = tempfile::tempdir().unwrap();
    let outbox_dir = dossiers.path().join("outbox");
    let config = Config {
        server: base,
        key,
        outbox: outbox_dir.clone(),
    };
    let audio = wav_fictif(1);
    let chemin = dossiers.path().join("dictee.wav");
    std::fs::write(&chemin, &audio).unwrap();
    config.keep_audio(&chemin, "Dictee", 1_800_000_000).unwrap();
    // A flush began and its holder died: the heartbeat is two hours old.
    let outbox = Outbox::open(&outbox_dir).unwrap();
    let _mort = outbox.acquire_flush().unwrap().unwrap();
    let alive = outbox_dir.join(".flush").join("alive");
    std::fs::write(&alive, b"").unwrap();
    let hier = std::time::SystemTime::now() - std::time::Duration::from_secs(7300);
    std::fs::OpenOptions::new()
        .append(true)
        .open(&alive)
        .unwrap()
        .set_modified(hier)
        .unwrap();
    // The next flush takes over: the audio goes, nothing waits.
    assert_eq!(
        config.flush(1_800_000_001).unwrap(),
        0,
        "a dead flush's lock does not block the next one"
    );
    let attente = Outbox::open(&outbox_dir).unwrap();
    assert!(attente.queued().is_empty());
    assert_eq!(attente.sent().len(), 1);
}

#[test]
fn un_echec_d_ecriture_n_arrete_pas_les_suivants() {
    let (_dir, app, base, key) = serveur_scribe();
    let dossiers = tempfile::tempdir().unwrap();
    let outbox_dir = dossiers.path().join("outbox");
    let config = Config {
        server: base,
        key,
        outbox: outbox_dir.clone(),
    };
    let audio = wav_fictif(1);
    for nom in ["a.wav", "b.wav"] {
        let chemin = dossiers.path().join(nom);
        std::fs::write(&chemin, &audio).unwrap();
        config.keep_audio(&chemin, nom, 1_800_000_000).unwrap();
    }
    // The records of what went cannot be written: the sent folder refuses.
    // Both audios must still reach the server, and neither is lost.
    use std::os::unix::fs::PermissionsExt;
    let sent_dir = outbox_dir.join("sent");
    std::fs::set_permissions(&sent_dir, std::fs::Permissions::from_mode(0o500)).unwrap();
    let reste = config.flush(1_800_000_001);
    std::fs::set_permissions(&sent_dir, std::fs::Permissions::from_mode(0o700)).unwrap();
    assert_eq!(reste.unwrap(), 2, "both stay: no record could be written");
    let store = app.store.read();
    let tasks = store.voice_tasks("alice").unwrap();
    drop(store);
    let details: Vec<String> = Outbox::open(&outbox_dir)
        .unwrap()
        .queued()
        .into_iter()
        .map(|e| e.detail)
        .collect();
    assert_eq!(tasks.len(), 2, "the second audio went too: {details:?}");
    let attente = Outbox::open(&outbox_dir).unwrap();
    assert_eq!(attente.queued().len(), 2, "nothing is lost");
    for entry in attente.queued() {
        assert!(attente.bytes_of(&entry).is_ok());
    }
}

/// A network that takes its time: the body of a `finish` arrives after its
/// headers, and the end of a connection the server closed reaches the app a
/// moment after the answer. Both happen on any real network.
fn reseau_lent(base: &str) -> String {
    use std::io::{Read, Write};
    use std::net::{Shutdown, TcpListener, TcpStream};
    use std::time::Duration;

    let amont = base.strip_prefix("http://").unwrap().to_string();
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let port = listener.local_addr().unwrap().port();
    std::thread::spawn(move || {
        for client in listener.incoming() {
            let mut client = client.unwrap();
            let mut server = TcpStream::connect(&amont).unwrap();
            let (mut back, mut to_client) = (server.try_clone().unwrap(), client.try_clone().unwrap());
            std::thread::spawn(move || {
                let _ = std::io::copy(&mut back, &mut to_client);
                std::thread::sleep(Duration::from_millis(500));
                let _ = to_client.shutdown(Shutdown::Both);
            });
            std::thread::spawn(move || {
                let mut buffer = vec![0u8; 64 * 1024];
                let mut late = false;
                while let Ok(n @ 1..) = client.read(&mut buffer) {
                    let mut bytes = &buffer[..n];
                    if late {
                        std::thread::sleep(Duration::from_millis(100));
                        late = false;
                    } else if bytes.starts_with(b"POST ") {
                        let text = String::from_utf8_lossy(bytes);
                        let line = text.lines().next().unwrap_or("");
                        if let (true, Some(end)) = (line.contains("/finish "), text.find("\r\n\r\n")) {
                            if server.write_all(&bytes[..end + 4]).is_err() {
                                break;
                            }
                            bytes = &bytes[end + 4..];
                            late = bytes.is_empty();
                            std::thread::sleep(Duration::from_millis(100));
                        }
                    }
                    if server.write_all(bytes).is_err() {
                        break;
                    }
                }
            });
        }
    });
    format!("http://127.0.0.1:{port}")
}

#[test]
fn un_reseau_lent_ne_coupe_pas_le_depot_suivant() {
    let (_dir, app, base, key) = serveur_scribe();
    let dossiers = tempfile::tempdir().unwrap();
    let outbox_dir = dossiers.path().join("outbox");
    let config = Config {
        server: reseau_lent(&base),
        key,
        outbox: outbox_dir.clone(),
    };
    let audio = wav_fictif(1);
    for nom in ["a.wav", "b.wav"] {
        let chemin = dossiers.path().join(nom);
        std::fs::write(&chemin, &audio).unwrap();
        config.keep_audio(&chemin, nom, 1_800_000_000).unwrap();
    }
    let reste = config.flush(1_800_000_001).unwrap();
    let details: Vec<String> = Outbox::open(&outbox_dir)
        .unwrap()
        .queued()
        .into_iter()
        .map(|e| e.detail)
        .collect();
    assert_eq!(reste, 0, "both went: {details:?}");
    assert_eq!(app.store.read().voice_tasks("alice").unwrap().len(), 2);
}

/// Other clients send a body with `finish` too: the server reads it, or it
/// closes the connection under their next request without a word.
#[test]
fn le_serveur_garde_la_connexion_quand_le_corps_de_finish_tarde() {
    use std::io::{Read, Write};
    use std::time::Duration;

    let (_dir, _app, base, key) = serveur_scribe();
    let mut connexion = std::net::TcpStream::connect(base.strip_prefix("http://").unwrap()).unwrap();
    connexion
        .set_read_timeout(Some(Duration::from_secs(10)))
        .unwrap();
    write!(
        connexion,
        "POST /voice/upload/inconnu/finish HTTP/1.1\r\nHost: x\r\nAuthorization: Bearer {key}\r\nContent-Type: application/json\r\nContent-Length: 2\r\n\r\n"
    )
    .unwrap();
    std::thread::sleep(Duration::from_millis(200));
    connexion.write_all(b"{}").unwrap();
    let mut buffer = [0u8; 4096];
    let n = connexion.read(&mut buffer).unwrap();
    assert!(buffer[..n].starts_with(b"HTTP/1.1 404"));
    std::thread::sleep(Duration::from_millis(200));
    // A closed connection refuses the write or answers nothing: the assert
    // below says which failure it is.
    let _ = write!(
        connexion,
        "GET /voice/tasks HTTP/1.1\r\nHost: x\r\nAuthorization: Bearer {key}\r\n\r\n"
    );
    let n = connexion.read(&mut buffer).unwrap_or(0);
    assert!(
        buffer[..n].starts_with(b"HTTP/1.1 200"),
        "the connection was closed under the next request"
    );
}
