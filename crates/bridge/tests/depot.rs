// SPDX-License-Identifier: AGPL-3.0-only
//! The deposit of an audio against a Scribe server that really runs, here
//! on the same machine: the server's own router, in its own thread, over
//! real TCP. A wrong key is refused, a kept audio waits, a flush deposits it
//! and the task is taken, a long audio goes in numbered parts.

use std::net::SocketAddr;

use arcula_core::Store;
use bridge::Config;

/// A Scribe server on an ephemeral port, with one account and its key.
fn serveur_scribe() -> (tempfile::TempDir, arcula_server::App, String, String) {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("arcula.db");
    let mut store = Store::open(&path).unwrap();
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

#[test]
fn une_cle_refusee_est_refusee_et_l_audio_attend() {
    let (_dir, _app, base, _key) = serveur_scribe();
    let dossiers = tempfile::tempdir().unwrap();
    let config = Config {
        server: base,
        key: "ark_inconnue".into(),
        outbox: dossiers.path().join("outbox"),
    };
    let audio = wav_fictif(1);
    let chemin = dossiers.path().join("dictee.wav");
    std::fs::write(&chemin, &audio).unwrap();
    let entrée = config.keep_audio(&chemin, "Dictee de test", 1_800_000_000).unwrap();
    assert_eq!(entrée.state, "queued");
    // The flush fails: the key is unknown. The audio still waits, whole.
    let reste = config.flush(1_800_000_001).unwrap();
    assert_eq!(reste, 1, "the audio must still wait after a refused key");
    let attente = bridge::Outbox::open(&config.outbox).unwrap();
    let queued = attente.queued();
    assert_eq!(queued.len(), 1);
    assert_eq!(queued[0].attempts, 1);
    assert!(!queued[0].detail.is_empty());
    assert_eq!(attente.bytes_of(&queued[0]).unwrap().len(), audio.len());
}

#[test]
fn un_audio_attend_hors_ligne_puis_part_quand_le_serveur_repond() {
    let (_dir, app, base, key) = serveur_scribe();
    let dossiers = tempfile::tempdir().unwrap();
    // Server unreachable at first: the address is wrong on purpose.
    let hors_ligne = Config {
        server: "http://127.0.0.1:1".into(),
        key: key.clone(),
        outbox: dossiers.path().join("outbox"),
    };
    let audio = wav_fictif(2);
    let chemin = dossiers.path().join("reunion.wav");
    std::fs::write(&chemin, &audio).unwrap();
    hors_ligne.keep_audio(&chemin, "Réunion de test", 1_800_000_000).unwrap();
    assert_eq!(hors_ligne.flush(1_800_000_001).unwrap(), 1);
    // Back online: the same outbox empties into the real server.
    let config = Config {
        server: base,
        key,
        outbox: dossiers.path().join("outbox"),
    };
    assert_eq!(config.flush(1_800_000_002).unwrap(), 0);
    let attente = bridge::Outbox::open(&config.outbox).unwrap();
    assert!(attente.queued().is_empty(), "nothing waits any more");
    assert_eq!(attente.sent().len(), 1);
    // The server took it: one task of the whole audio, then the worker takes it.
    let store = app.store.read();
    let toutes = store.voice_tasks("alice").unwrap();
    drop(store);
    assert_eq!(toutes.len(), 1);
    assert_eq!(toutes[0].size_bytes, audio.len() as i64);
    assert_eq!(toutes[0].status, "queued");
    assert!(arcula_server::voice::worker_step(&app).unwrap(), "the task is taken");
}

#[test]
fn un_audio_plus_long_que_la_limite_part_en_morceaux_numerotes() {
    let (_dir, app, base, key) = serveur_scribe();
    let dossiers = tempfile::tempdir().unwrap();
    let config = Config {
        server: base,
        key,
        outbox: dossiers.path().join("outbox"),
    };
    // A file bigger than the 24 MB limit: three parts, none over it.
    let gros = vec![7u8; (bridge::MAX_AUDIO as usize) * 2 + 1024];
    let chemin = dossiers.path().join("congres.m4a");
    std::fs::write(&chemin, &gros).unwrap();
    config.keep_audio(&chemin, "Congrès", 1_800_000_000).unwrap();
    assert_eq!(config.flush(1_800_000_001).unwrap(), 0);
    let store = app.store.read();
    let tâches = store.voice_tasks("alice").unwrap();
    drop(store);
    assert_eq!(tâches.len(), 3, "three deposits, one per part");
    let titres: Vec<String> = tâches.iter().map(|t| t.title.clone()).collect();
    let noms: Vec<String> = tâches.iter().map(|t| t.source_name.clone()).collect();
    for i in 1..=3 {
        assert!(
            titres.contains(&format!("Congrès-part-{i}-of-3")),
            "the titles must number the parts: {titres:?}"
        );
        assert!(
            noms.contains(&format!("congres-part-{i}-of-3.m4a")),
            "the file names must number the parts: {noms:?}"
        );
    }
    for tâche in &tâches {
        assert!(
            tâche.size_bytes <= bridge::MAX_AUDIO as i64,
            "no part over the limit: {}",
            tâche.size_bytes
        );
    }
}
