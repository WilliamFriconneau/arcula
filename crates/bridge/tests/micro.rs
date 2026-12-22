// SPDX-License-Identifier: AGPL-3.0-only
//! The microphone's own rules, proven against a Scribe server that really
//! runs: a recording goes through the same outbox as a deposit, what a crash
//! left behind is taken at launch, and the file being written right now is
//! never mistaken for a leftover.

use std::net::SocketAddr;

use arcula_core::Store;
use bridge::{Config, Folder, Outbox};

/// A Scribe server on an ephemeral port, with one account and its key.
fn serveur_scribe() -> (arcula_server::App, String, String) {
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
    std::mem::forget(dir);
    (app, format!("http://127.0.0.1:{port}"), key)
}

/// A CAF the app's recorder writes: Linear PCM, 16 kHz, mono, 16 bits,
/// stopped cleanly: the data chunk says its own size.
fn caf(secondes: usize) -> Vec<u8> {
    caf_ecrit(secondes, secondes * 16000 * 2)
}

/// The CAF of a recorder stopped by a crash or a pulled plug: the data chunk
/// still says its size is unknown (`-1`), as it does all along the recording,
/// and the samples just stop in the middle. This is the file a live recorder
/// has on disk, and the one a brutal stop leaves behind.
fn caf_coupe_net(secondes: usize) -> Vec<u8> {
    caf_ecrit(secondes, secondes * 16000) // half of it, in bytes
}

/// The CAF skeleton: header, one `desc` chunk, one `data` chunk. `ecrit` is
/// how many bytes of samples really follow the data chunk: the chunk's said
/// size is honest only when they are all there.
fn caf_ecrit(secondes: usize, ecrit: usize) -> Vec<u8> {
    let entier = secondes * 16000 * 2;
    let mut caf = Vec::new();
    // The CAF counts its own fields big-endian; the samples themselves stay
    // little-endian, as CoreAudio writes them.
    caf.extend_from_slice(b"caff");
    caf.extend_from_slice(&1u16.to_be_bytes()); // version
    caf.extend_from_slice(&0u16.to_be_bytes()); // flags
    caf.extend_from_slice(b"desc");
    caf.extend_from_slice(&32i64.to_be_bytes()); // the chunk's size
    caf.extend_from_slice(&16000f64.to_be_bytes()); // sample rate
    caf.extend_from_slice(b"lpcm");
    caf.extend_from_slice(&0u32.to_be_bytes()); // little-endian, signed
    caf.extend_from_slice(&2u32.to_be_bytes()); // bytes per packet
    caf.extend_from_slice(&1u32.to_be_bytes()); // frames per packet
    caf.extend_from_slice(&1u32.to_be_bytes()); // channels
    caf.extend_from_slice(&16u32.to_be_bytes()); // bits per channel
    caf.extend_from_slice(b"data");
    // A live recording does not know its own length: a recorder that dies
    // leaves this count unknown, exactly as it is here.
    let dite: i64 = if ecrit == entier { entier as i64 } else { -1 };
    caf.extend_from_slice(&dite.to_be_bytes());
    caf.extend(std::iter::repeat(0x11u8).take(ecrit.min(entier)));
    caf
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

/// One recording on disk, in the app's own recordings folder.
fn enregistrement(dossier: &std::path::Path, nom: &str, octets: &[u8]) -> std::path::PathBuf {
    let chemin = dossier.join(nom);
    std::fs::write(&chemin, octets).unwrap();
    chemin
}

const NOM: &str = "enregistrement-20261222-123101-7f2b.caf";

#[test]
fn un_enregistrement_passe_par_la_meme_boite_que_le_depôt() {
    let dossiers = tempfile::tempdir().unwrap();
    let enregistrements = dossiers.path().join("enregistrements");
    std::fs::create_dir_all(&enregistrements).unwrap();
    let config = Config {
        server: String::new(),
        key: String::new(),
        outbox: dossiers.path().join("outbox"),
    };
    let son = caf(3);
    let chemin = enregistrement(&enregistrements, NOM, &son);

    // Taken: the file leaves the recordings folder only once the outbox
    // holds it whole, and the entry says it is a recording.
    config
        .take_recording(&chemin, "Enregistrement du 22 décembre 2026 à 12:31", 1_800_000_000)
        .unwrap();
    assert!(!chemin.exists(), "the file is safe in the outbox now");
    let outbox = Outbox::open(&config.outbox).unwrap();
    let queued = outbox.queued();
    assert_eq!(queued.len(), 1);
    assert_eq!(queued[0].source_name, NOM);
    assert_eq!(queued[0].bytes, son.len() as u64);
    assert!(queued[0].recording, "the entry says: no original elsewhere");
    assert_eq!(
        queued[0].title, "Enregistrement du 22 décembre 2026 à 12:31"
    );

    // The screen says it too, the same way it says anything else.
    let items = bridge::items(&outbox);
    assert_eq!(items.len(), 1);
    assert!(items[0].recording);
}

#[test]
fn un_enregistrement_arrive_au_serveur_comme_un_depôt() {
    let (app, adresse, cle) = serveur_scribe();
    let dossiers = tempfile::tempdir().unwrap();
    let enregistrements = dossiers.path().join("enregistrements");
    std::fs::create_dir_all(&enregistrements).unwrap();
    let config = Config {
        server: adresse,
        key: cle,
        outbox: dossiers.path().join("outbox"),
    };
    let son = caf(3);
    let chemin = enregistrement(&enregistrements, NOM, &son);
    config
        .take_recording(&chemin, "Enregistrement du 22 décembre 2026 à 12:31", 1_800_000_000)
        .unwrap();

    // Sent like a deposit: one task on the server, whole, nothing cut.
    assert_eq!(config.flush(1_800_000_010).unwrap(), 0);
    let store = app.store.read();
    let tasks = store.voice_tasks("alice").unwrap();
    drop(store);
    assert_eq!(tasks.len(), 1, "one recording, one task");
    assert_eq!(tasks[0].status, "queued");
    assert_eq!(tasks[0].size_bytes, son.len() as i64);
    assert_eq!(octets_du_serveur(&app, &tasks[0].id), son);
}

#[test]
fn le_serveur_coupe_pendant_l_enregistrement_ne_perd_rien() {
    let (app, adresse, cle) = serveur_scribe();
    let dossiers = tempfile::tempdir().unwrap();
    let enregistrements = dossiers.path().join("enregistrements");
    std::fs::create_dir_all(&enregistrements).unwrap();

    // The server is away: the recording waits in the outbox, it is not lost.
    let config_hors_ligne = Config {
        server: format!("http://127.0.0.1:9"),
        key: cle.clone(),
        outbox: dossiers.path().join("outbox"),
    };
    let son = caf(3);
    let chemin = enregistrement(&enregistrements, NOM, &son);
    config_hors_ligne
        .take_recording(&chemin, "Enregistrement du 22 décembre 2026 à 12:31", 1_800_000_000)
        .unwrap();
    assert_eq!(config_hors_ligne.flush(1_800_000_010).unwrap(), 1, "it waits");

    // The server comes back: the same flush empties the outbox.
    let config = Config {
        server: adresse,
        key: cle,
        outbox: dossiers.path().join("outbox"),
    };
    assert_eq!(config.flush(1_800_000_020).unwrap(), 0, "nothing is lost");
    let store = app.store.read();
    let tasks = store.voice_tasks("alice").unwrap();
    drop(store);
    assert_eq!(tasks.len(), 1);
    assert_eq!(octets_du_serveur(&app, &tasks[0].id), son);
}

#[test]
fn la_boite_ne_prend_pas_deux_fois_le_même_nom() {
    let dossiers = tempfile::tempdir().unwrap();
    let enregistrements = dossiers.path().join("enregistrements");
    std::fs::create_dir_all(&enregistrements).unwrap();
    let config = Config {
        server: String::new(),
        key: String::new(),
        outbox: dossiers.path().join("outbox"),
    };
    let chemin = enregistrement(&enregistrements, NOM, &caf(3));
    config
        .take_recording(&chemin, "Enregistrement du 22 décembre 2026 à 12:31", 1_800_000_000)
        .unwrap();

    // A leftover that outlived its taking: the outbox already holds this
    // name. It just goes, and no second entry appears.
    let chemin = enregistrement(&enregistrements, NOM, &caf(3));
    let pris = config
        .take_recording(&chemin, "Enregistrement du 22 décembre 2026 à 12:31", 1_800_000_100)
        .unwrap();
    assert!(!pris, "the outbox held it already");
    assert!(!chemin.exists());
    assert_eq!(Outbox::open(&config.outbox).unwrap().queued().len(), 1);
}

#[test]
fn le_balayage_ne_touche_pas_le_fichier_en_cours() {
    let dossiers = tempfile::tempdir().unwrap();
    let enregistrements = dossiers.path().join("enregistrements");
    std::fs::create_dir_all(&enregistrements).unwrap();
    let config = Config {
        server: String::new(),
        key: String::new(),
        outbox: dossiers.path().join("outbox"),
    };
    // What the screen shows while the microphone runs: a file being written.
    let en_cours = enregistrement(&enregistrements, "enregistrement-vivant.caf", &caf_coupe_net(3));
    // What a crash left behind the last time.
    let reliquat = enregistrement(&enregistrements, "enregistrement-mort.caf", &caf(2));
    // What a crash left mid-header: not an audio, it says nothing.
    let vide = enregistrement(&enregistrements, "enregistrement-nul.caf", b"");

    let pris = config
        .sweep_recordings(&enregistrements, Some("enregistrement-vivant.caf"), 1_800_000_000)
        .unwrap();
    assert_eq!(pris, 1, "only the leftover goes");
    assert!(en_cours.exists(), "the live one is left alone");
    assert!(!reliquat.exists(), "the leftover was taken");
    assert!(!vide.exists(), "the empty one says nothing and goes");

    // The recording ends: its own take, not the sweep, is what picks it up.
    let outbox = Outbox::open(&config.outbox).unwrap();
    assert_eq!(outbox.queued().len(), 1);
    assert_eq!(outbox.queued()[0].source_name, "enregistrement-mort.caf");
    assert!(outbox.queued()[0].recording);

    // A sweep that forgets the live one takes it: the app alone names it.
    let pris = config
        .sweep_recordings(&enregistrements, None, 1_800_000_100)
        .unwrap();
    assert_eq!(pris, 1);
    assert!(!en_cours.exists());
    assert_eq!(outbox.queued().len(), 2);
}

#[test]
fn un_reliquat_de_crash_est_repris_au_lancement() {
    let dossiers = tempfile::tempdir().unwrap();
    let enregistrements = dossiers.path().join("enregistrements");
    std::fs::create_dir_all(&enregistrements).unwrap();
    let config = Config {
        server: String::new(),
        key: String::new(),
        outbox: dossiers.path().join("outbox"),
    };
    // A brutally-stopped recorder leaves exactly this: a data chunk that
    // says its size is unknown, and samples that just stop.
    let coupe = caf_coupe_net(4);
    enregistrement(&enregistrements, NOM, &coupe);

    let pris = config.sweep_recordings(&enregistrements, None, 1_800_000_000).unwrap();
    assert_eq!(pris, 1);
    let outbox = Outbox::open(&config.outbox).unwrap();
    assert_eq!(outbox.queued()[0].bytes, coupe.len() as u64);
    assert!(outbox.queued()[0].recording);
    assert!(!enregistrements.join(NOM).exists());

    // Nothing left: the next launch takes nothing again.
    let pris = config.sweep_recordings(&enregistrements, None, 1_800_000_100).unwrap();
    assert_eq!(pris, 0);
}

/// ffmpeg, the decoder the server relies on, reads the CAF of a recorder
/// that died mid-write. Skipped, with a line in the log, when ffmpeg is not
/// on this machine.
#[test]
fn un_caf_coupe_net_restes_un_audio() {
    let dossiers = tempfile::tempdir().unwrap();
    let chemin = enregistrement(dossiers.path(), NOM, &caf_coupe_net(4));
    let Ok(mut ffmpeg) = std::process::Command::new("ffmpeg")
        .arg("-v")
        .arg("error")
        .arg("-i")
        .arg(&chemin)
        .arg("-f")
        .arg("null")
        .arg("-")
        .output()
    else {
        eprintln!("ffmpeg absent: the decode of a cut CAF is not proven here");
        return;
    };
    if !ffmpeg.status.success() {
        panic!(
            "a cut CAF must still decode: {}",
            String::from_utf8_lossy(&ffmpeg.stderr)
        );
    }
}

#[test]
fn en_mode_dossier_l_enregistrement_devient_une_note_une_seule_fois() {
    let dossiers = tempfile::tempdir().unwrap();
    let enregistrements = dossiers.path().join("enregistrements");
    std::fs::create_dir_all(&enregistrements).unwrap();
    std::fs::create_dir_all(dossiers.path().join("notes")).unwrap();
    let dossier = Folder::open(dossiers.path().join("notes")).unwrap();

    let son = caf(3);
    let chemin = enregistrement(&enregistrements, NOM, &son);
    dossier
        .take_recording(&chemin, "Enregistrement du 22 décembre 2026 à 12:31", 1_800_000_000)
        .unwrap();
    assert!(!chemin.exists(), "the file left once its note was whole");
    let notes = dossier.notes().unwrap();
    assert_eq!(notes.len(), 1);
    assert_eq!(notes[0].title, "Enregistrement du 22 décembre 2026 à 12:31");
    assert!(notes[0].audio.as_ref().unwrap().exists());
    assert!(
        enregistrements.join("pris").join(NOM).exists(),
        "a marker says it was taken"
    );

    // The same name comes back, as a leftover that outlived its taking: it
    // goes, and the note is not written twice.
    let chemin = enregistrement(&enregistrements, NOM, &son);
    let pris = dossier
        .take_recording(&chemin, "Enregistrement du 22 décembre 2026 à 12:31", 1_800_000_100)
        .unwrap();
    assert!(!pris);
    assert!(!chemin.exists());
    assert_eq!(dossier.notes().unwrap().len(), 1);
}

#[test]
fn en_mode_dossier_le_balayage_ne_touche_pas_le_fichier_en_cours() {
    let dossiers = tempfile::tempdir().unwrap();
    let enregistrements = dossiers.path().join("enregistrements");
    std::fs::create_dir_all(&enregistrements).unwrap();
    std::fs::create_dir_all(dossiers.path().join("notes")).unwrap();
    let dossier = Folder::open(dossiers.path().join("notes")).unwrap();

    let en_cours = enregistrement(&enregistrements, "enregistrement-vivant.caf", &caf_coupe_net(3));
    let reliquat = enregistrement(&enregistrements, "enregistrement-mort.caf", &caf(2));
    let pris = dossier
        .sweep_recordings(&enregistrements, Some("enregistrement-vivant.caf"), 1_800_000_000)
        .unwrap();
    assert_eq!(pris, 1);
    assert!(en_cours.exists());
    assert!(!reliquat.exists());
    assert_eq!(dossier.notes().unwrap().len(), 1);
}
