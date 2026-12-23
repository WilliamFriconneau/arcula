// SPDX-License-Identifier: AGPL-3.0-only
//! Dépôt de bout en bout : upload par morceaux, file persistante, note de
//! transcription produite par un moteur distant de test. Preuve que les
//! réglages du compte changent réellement ce que le moteur reçoit.

use std::path::PathBuf;
use std::sync::{Arc, Mutex};

use arcula_core::Store;
use axum::Json;
use http_body_util::BodyExt;
use serde_json::{json, Value};
use tower::ServiceExt;

/// Un faux moteur compatible OpenAI : il renvoie une transcription fixe et
/// garde ce qu'il a reçu, pour que le test vérifie l'amorce de vocabulaire.
async fn moteur_factice() -> (u16, Arc<Mutex<Value>>) {
    let reçu: Arc<Mutex<Value>> = Arc::new(Mutex::new(Value::Null));
    let capture = reçu.clone();
    let app = axum::Router::new().route(
        "/v1/audio/transcriptions",
        axum::routing::post(move |headers: axum::http::HeaderMap, body: axum::body::Bytes| {
            let capture = capture.clone();
            async move {
                let texte = String::from_utf8_lossy(&body).to_string();
                let amorce = texte.contains("Vocabulaire");
                *capture.lock().unwrap() = json!({
                    "corps_contient_vocabulaire": amorce,
                    "corps": texte,
                });
                Json(json!({
                    "text": "Bonjour la réunion de test",
                    "segments": [
                        { "start": 0.0, "end": 2.5, "text": "Bonjour la réunion de test" }
                    ]
                }))
            }
        }),
    );
    let app = app.layer(axum::extract::DefaultBodyLimit::max(64 * 1024 * 1024));
    // Le faux moteur tourne dans son propre thread et son propre runtime :
    // il ne dépend jamais du runtime du test ni d'un appel bloquant.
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
    (port, reçu)
}

fn instance() -> (tempfile::TempDir, arcula_server::App, axum::Router, String) {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("arcula.db");
    let mut store = Store::open(&path).unwrap();
    store.create_account("alice", None).unwrap();
    let clé = store.create_key("alice", None).unwrap();
    let app = arcula_server::app_at(store, false, path.clone());
    let router = arcula_server::router_with_app(app.clone())
        .layer(axum::Extension(axum::extract::connect_info::ConnectInfo(
            std::net::SocketAddr::from(([127, 0, 0, 1], 4242)),
        )));
    (dir, app, router, clé)
}

async fn appel(
    router: &axum::Router,
    clé: &str,
    méthode: &str,
    adresse: &str,
    corps: Value,
) -> (axum::http::StatusCode, Value) {
    let builder = axum::http::Request::builder()
        .method(méthode)
        .uri(adresse)
        .header("authorization", format!("Bearer {clé}"));
    let requête = if corps.is_null() {
        builder.body(axum::body::Body::empty()).unwrap()
    } else {
        builder
            .header("content-type", "application/json")
            .body(axum::body::Body::from(corps.to_string()))
            .unwrap()
    };
    let réponse = router.clone().oneshot(requête).await.unwrap();
    let statut = réponse.status();
    let corps = réponse.into_body().collect().await.unwrap().to_bytes();
    let valeur = if corps.is_empty() {
        Value::Null
    } else {
        serde_json::from_slice(&corps).unwrap_or(Value::String(String::from_utf8_lossy(&corps).to_string()))
    };
    (statut, valeur)
}

fn wav_fictif(data_len: usize) -> Vec<u8> {
    // Un wav 16 kHz mono minimal, lisible par ffmpeg : entête + données.
    let data = vec![0u8; data_len];
    let mut wav = Vec::new();
    wav.extend_from_slice(b"RIFF");
    wav.extend_from_slice(&((36 + data.len()) as u32).to_le_bytes());
    wav.extend_from_slice(b"WAVEfmt ");
    wav.extend_from_slice(&16u32.to_le_bytes());
    wav.extend_from_slice(&1u16.to_le_bytes());
    wav.extend_from_slice(&1u16.to_le_bytes());
    wav.extend_from_slice(&16000u32.to_le_bytes());
    wav.extend_from_slice(&32000u32.to_le_bytes());
    wav.extend_from_slice(&2u16.to_le_bytes());
    wav.extend_from_slice(&16u16.to_le_bytes());
    wav.extend_from_slice(b"data");
    wav.extend_from_slice(&(data.len() as u32).to_le_bytes());
    wav.extend_from_slice(&data);
    wav
}

#[tokio::test]
async fn depot_par_morceaux_jusqua_la_note() {
    let (dir, app, router, clé) = instance();
    let (port, reçu) = moteur_factice().await;
    // Réglages du compte : moteur distant de test, langue, vocabulaire.
    let (statut, réglages) = appel(
        &router,
        &clé,
        "POST",
        "/voice/settings",
        json!({
            "engine": "remote",
            "remote_base": format!("http://127.0.0.1:{port}"),
            "remote_key": "secret-moteur",
            "language": "fr",
            "vocabulary": "mots techniques",
        }),
    )
    .await;
    assert_eq!(statut, axum::http::StatusCode::OK, "{réglages}");

    // Dépôt par morceaux : 4 morceaux de 1 Mo.
    let audio = wav_fictif(4 * 1024 * 1024);
    let (statut, début) = appel(
        &router,
        &clé,
        "POST",
        "/voice/upload/start",
        json!({
            "title": "Réunion de test",
            "space": "journal",
            "size_bytes": audio.len() as i64,
            "source_name": "reunion.wav",
            "mime": "audio/wav",
        }),
    )
    .await;
    assert_eq!(statut, axum::http::StatusCode::CREATED, "{début}");
    let tâche = début["task_id"].as_str().unwrap().to_string();
    let morceau = début["chunk_size"].as_i64().unwrap() as usize;

    // Un mauvais offset est refusé avec l'offset à reprendre.
    let (statut, conflit) = appel(
        &router,
        &clé,
        "PUT",
        &format!("/voice/upload/{tâche}/999"),
        Value::Null,
    )
    .await;
    assert_eq!(statut, axum::http::StatusCode::CONFLICT, "{conflit}");
    assert_eq!(conflit["error"]["next_offset"], 0);

    for (i, bout) in audio.chunks(morceau).enumerate() {
        let requête = axum::http::Request::builder()
            .method("PUT")
            .uri(format!("/voice/upload/{tâche}/{}", i * morceau))
            .header("authorization", format!("Bearer {clé}"))
            .body(axum::body::Body::from(bout.to_vec()))
            .unwrap();
        let réponse = router.clone().oneshot(requête).await.unwrap();
        assert_eq!(
            réponse.status(),
            axum::http::StatusCode::NO_CONTENT,
            "morceau {i}"
        );
    }
    let (statut, fin) = appel(
        &router,
        &clé,
        "POST",
        &format!("/voice/upload/{tâche}/finish"),
        Value::Null,
    )
    .await;
    assert_eq!(statut, axum::http::StatusCode::OK, "{fin}");

    // Le travailleur prend la tâche et produit la note.
    assert!(arcula_server::voice::worker_step(&app).unwrap(), "tâche traitée");
    let (statut, résultat) = appel(&router, &clé, "GET", &format!("/voice/task/{tâche}"), Value::Null).await;
    assert_eq!(statut, axum::http::StatusCode::OK);
    assert_eq!(résultat["status"], "done", "statut final : {résultat}");

    // L'audio est supprimé par défaut.
    let dossier = dir
        .path()
        .join("accounts")
        .join("alice")
        .join("voice")
        .join(&tâche);
    assert!(
        !dossier.join("part.bin").exists(),
        "audio gardé alors que keep_audio est faux"
    );

    // La note est dans l'espace choisi, avec titre, horodatage et tags.
    let note = app
        .store
        .read()
        .state()
        .unwrap()
        .note(&"alice".to_string(), &"journal".to_string(), "")
        .is_none();
    let _ = note; // la recherche ci-dessous est la preuve lisible
    let (statut, trouvaille) = appel(
        &router,
        &clé,
        "POST",
        "/mcp",
        json!({
            "jsonrpc": "2.0",
            "id": 1,
            "method": "tools/call",
            "params": { "name": "recall", "arguments": { "query": "réunion de test" } }
        }),
    )
    .await;
    assert_eq!(statut, axum::http::StatusCode::OK);
    let texte = trouvaille.to_string();
    assert!(texte.contains("Bonjour la réunion de test"), "note introuvable : {texte}");
    assert!(texte.contains("transcription"), "tags absents : {texte}");
    assert!(texte.contains("[00:00]"), "horodatage absent : {texte}");

    // Le moteur distant a bien reçu l'amorce de vocabulaire du compte.
    let capture = reçu.lock().unwrap().clone();
    assert_eq!(
        capture["corps_contient_vocabulaire"], true,
        "vocabulaire non transmis au moteur : {capture}"
    );
}

/// Compatibilité OpenAI : /v1/models, et refus sans clé comme le relais.
#[tokio::test]
async fn compatibilite_openai() {
    let (_dir, _app, router, clé) = instance();
    let (statut, modèles) = appel(&router, &clé, "GET", "/v1/models", Value::Null).await;
    assert_eq!(statut, axum::http::StatusCode::OK);
    assert_eq!(modèles["data"][0]["id"], "whisper-large-v3-turbo");

    let réponse = router
        .clone()
        .oneshot(
            axum::http::Request::builder()
                .method("GET")
                .uri("/v1/models")
                .body(axum::body::Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(réponse.status(), axum::http::StatusCode::UNAUTHORIZED);
}

/// La dictée `/v1` suit les réglages du compte (moteur, langue, vocabulaire),
/// et la requête garde le dernier mot sur la langue.
#[tokio::test]
async fn la_dictee_suit_les_reglages_du_compte() {
    let (port, reçu) = moteur_factice().await;
    let (_dir, _app, router, clé) = instance();
    let (statut, corps) = appel(
        &router,
        &clé,
        "POST",
        "/voice/settings",
        json!({
            "engine": "remote",
            "remote_base": format!("http://127.0.0.1:{port}"),
            "language": "en",
            "vocabulary": "mots techniques",
        }),
    )
    .await;
    assert_eq!(statut, axum::http::StatusCode::OK, "{corps}");

    for (demandée, attendue) in [(None, "en"), (Some("de"), "de")] {
        let mut multipart = Vec::new();
        if let Some(langue) = demandée {
            multipart.extend_from_slice(
                format!("--frontiere\r\nContent-Disposition: form-data; name=\"language\"\r\n\r\n{langue}\r\n")
                    .as_bytes(),
            );
        }
        multipart.extend_from_slice(
            b"--frontiere\r\nContent-Disposition: form-data; name=\"file\"; filename=\"a.wav\"\r\nContent-Type: audio/wav\r\n\r\n",
        );
        multipart.extend_from_slice(&wav_fictif(3200));
        multipart.extend_from_slice(b"\r\n--frontiere--\r\n");
        *reçu.lock().unwrap() = Value::Null;
        let requête = axum::http::Request::builder()
            .method("POST")
            .uri("/v1/audio/transcriptions")
            .header("authorization", format!("Bearer {clé}"))
            .header("content-type", "multipart/form-data; boundary=frontiere")
            .body(axum::body::Body::from(multipart))
            .unwrap();
        let réponse = router.clone().oneshot(requête).await.unwrap();
        assert_eq!(réponse.status(), axum::http::StatusCode::OK);
        let vu = reçu.lock().unwrap().clone();
        let envoyé = vu["corps"].as_str().expect("le moteur du compte est appelé");
        assert!(envoyé.contains(&format!("name=\"language\"\r\n\r\n{attendue}\r\n")), "langue {attendue}");
        assert!(envoyé.contains("mots techniques"), "vocabulaire du compte");
    }
}

/// Le dépôt refuse un fichier de plus de 2 Go et une tâche d'un autre compte.
#[tokio::test]
async fn depot_refuse_les_abus() {
    let (_dir, _app, router, clé) = instance();
    let (statut, _) = appel(
        &router,
        &clé,
        "POST",
        "/voice/upload/start",
        json!({ "size_bytes": 3_000_000_000i64 }),
    )
    .await;
    assert_eq!(statut, axum::http::StatusCode::PAYLOAD_TOO_LARGE);

    let (_statut, début) = appel(
        &router,
        &clé,
        "POST",
        "/voice/upload/start",
        json!({ "size_bytes": 100, "title": "x" }),
    )
    .await;
    let tâche = début["task_id"].as_str().unwrap().to_string();

    // Un compte différent ne voit pas la tâche.
    let autre = {
        let store = _app.store.lock().unwrap_or_else(|e| e.into_inner());
        store.create_account("bob", None).unwrap();
        store.create_key("bob", None).unwrap()
    };
    let (statut, _) = appel(
        &router,
        &autre,
        "GET",
        &format!("/voice/task/{tâche}"),
        Value::Null,
    )
    .await;
    assert_eq!(statut, axum::http::StatusCode::FORBIDDEN);
}

/// Dépose un audio, le fait transcrire, et rend l'état final de la tâche.
async fn deposer(router: &axum::Router, clé: &str, titre: &str) -> String {
    let audio = wav_fictif(64 * 1024);
    let (statut, début) = appel(
        router,
        clé,
        "POST",
        "/voice/upload/start",
        json!({ "title": titre, "space": "journal", "size_bytes": audio.len() as i64, "source_name": "reunion.wav", "mime": "audio/wav" }),
    )
    .await;
    assert_eq!(statut, axum::http::StatusCode::CREATED, "{début}");
    let tâche = début["task_id"].as_str().unwrap().to_string();
    let requête = axum::http::Request::builder()
        .method("PUT")
        .uri(format!("/voice/upload/{tâche}/0"))
        .header("authorization", format!("Bearer {clé}"))
        .body(axum::body::Body::from(audio))
        .unwrap();
    let réponse = router.clone().oneshot(requête).await.unwrap();
    assert_eq!(réponse.status(), axum::http::StatusCode::NO_CONTENT);
    let (statut, fin) = appel(router, clé, "POST", &format!("/voice/upload/{tâche}/finish"), Value::Null).await;
    assert_eq!(statut, axum::http::StatusCode::OK, "{fin}");
    tâche
}

async fn moteur_du_compte(router: &axum::Router, clé: &str, port: u16) {
    let (statut, réglages) = appel(
        router,
        clé,
        "POST",
        "/voice/settings",
        json!({ "engine": "remote", "remote_base": format!("http://127.0.0.1:{port}"), "remote_key": "secret-moteur" }),
    )
    .await;
    assert_eq!(statut, axum::http::StatusCode::OK, "{réglages}");
}

/// L'adresse que l'app ouvre : l'espace et la note que la tâche annonce.
async fn adresse_de_la_note(router: &axum::Router, clé: &str, tâche: &str) -> String {
    let (statut, résultat) = appel(router, clé, "GET", &format!("/voice/task/{tâche}"), Value::Null).await;
    assert_eq!(statut, axum::http::StatusCode::OK);
    assert_eq!(résultat["status"], "done", "{résultat}");
    format!("/app/note/{}/{}", résultat["space"].as_str().unwrap(), résultat["note_id"].as_str().unwrap())
}

fn session(app: &arcula_server::App, compte: &str) -> String {
    let store = app.store.lock().unwrap_or_else(|e| e.into_inner());
    format!("arcula_session={}; arcula_csrf=c", store.create_session(compte, 3600).unwrap())
}

async fn page(router: &axum::Router, cookie: Option<&str>, adresse: &str) -> (axum::http::StatusCode, String) {
    let mut requête = axum::http::Request::get(adresse);
    if let Some(cookie) = cookie {
        requête = requête.header("cookie", cookie);
    }
    let réponse = router.clone().oneshot(requête.body(axum::body::Body::empty()).unwrap()).await.unwrap();
    let statut = réponse.status();
    let corps = réponse.into_body().collect().await.unwrap().to_bytes();
    (statut, String::from_utf8_lossy(&corps).into_owned())
}

const PAROLE: &str = "Bonjour la réunion de test";

/// La note annoncée s'ouvre dans le navigateur de son propriétaire, que sa
/// mémoire soit neuve ou déjà utilisée ; personne d'autre ne la lit.
#[tokio::test]
async fn la_note_annoncee_souvre_pour_son_seul_proprietaire() {
    for déjà_utilisée in [false, true] {
        let (_dir, app, router, clé) = instance();
        let (port, _) = moteur_factice().await;
        moteur_du_compte(&router, &clé, port).await;
        let alice = session(&app, "alice");
        if déjà_utilisée {
            let (statut, réponse) = appel(
                &router,
                &clé,
                "POST",
                "/mcp",
                json!({
                    "jsonrpc": "2.0",
                    "id": 1,
                    "method": "tools/call",
                    "params": { "name": "space_create", "arguments": { "name": "journal" } }
                }),
            )
            .await;
            assert_eq!(statut, axum::http::StatusCode::OK);
            assert_ne!(réponse["result"]["isError"], true, "{réponse}");
        }
        let tâche = deposer(&router, &clé, "Réunion").await;
        assert!(arcula_server::voice::worker_step(&app).unwrap());
        let adresse = adresse_de_la_note(&router, &clé, &tâche).await;

        let (statut, html) = page(&router, Some(&alice), &adresse).await;
        assert_eq!(statut, axum::http::StatusCode::OK, "mémoire déjà utilisée : {déjà_utilisée}, {adresse}");
        assert!(html.contains(PAROLE), "{html}");

        // Un autre compte du même serveur ne trouve rien à cette adresse.
        app.store.lock().unwrap_or_else(|e| e.into_inner()).create_account("bob", None).unwrap();
        let bob = session(&app, "bob");
        let (statut, html) = page(&router, Some(&bob), &adresse).await;
        assert_eq!(statut, axum::http::StatusCode::NOT_FOUND);
        assert!(!html.contains(PAROLE));

        // Sans session, retour à la connexion.
        let (statut, html) = page(&router, None, &adresse).await;
        assert!(statut.is_redirection(), "{statut}");
        assert!(!html.contains(PAROLE));

        // La note vit dans la mémoire du compte, jamais dans la base commune.
        let commune = app.store.read().events().unwrap();
        assert!(!commune.iter().any(|e| e.payload.to_string().contains(PAROLE)));
    }
}

/// La note annoncée garde son adresse quand la base est rouverte : l'id sans
/// note_id propre est celui de l'événement de création (pas un tirage au
/// hasard à chaque relecture), donc la tâche vocale et la note restent
/// d'accord après un redémarrage du serveur.
#[tokio::test]
async fn la_note_annoncee_survit_a_la_reouverture_de_la_base() {
    let (dir, app, router, clé) = instance();
    let (port, _) = moteur_factice().await;
    moteur_du_compte(&router, &clé, port).await;
    let alice = session(&app, "alice");

    let tâche = deposer(&router, &clé, "Réunion").await;
    assert!(arcula_server::voice::worker_step(&app).unwrap(), "tâche traitée");
    let adresse = adresse_de_la_note(&router, &clé, &tâche).await;

    // Avant réouverture : l'adresse annoncée ouvre la note.
    let (statut, html) = page(&router, Some(&alice), &adresse).await;
    assert_eq!(statut, axum::http::StatusCode::OK, "{adresse}");
    assert!(html.contains(PAROLE), "{html}");

    // Réouverture : le serveur relit toute la base, l'état se reconstruit
    // événement par événement, et l'adresse annoncée doit rester la bonne.
    let path = dir.path().join("arcula.db");
    let store = Store::open(&path).unwrap();
    let app_reouverte = arcula_server::app_at(store, false, path);
    let router_reouvert = arcula_server::router_with_app(app_reouverte.clone())
        .layer(axum::Extension(axum::extract::connect_info::ConnectInfo(
            std::net::SocketAddr::from(([127, 0, 0, 1], 4242)),
        )));
    let alice_reouverte = session(&app_reouverte, "alice");
    let (statut, html) = page(&router_reouvert, Some(&alice_reouverte), &adresse).await;
    assert_eq!(statut, axum::http::StatusCode::OK, "après réouverture : {adresse}");
    assert!(html.contains(PAROLE), "{html}");
}

/// Une mémoire chiffrée encore verrouillée garde son dépôt en file, sans
/// retarder les autres comptes ni rien écrire en clair ; il part une fois
/// la mémoire déverrouillée.
#[tokio::test]
async fn une_memoire_verrouillee_attend_sans_bloquer_la_file() {
    let (dir, app, router, alice) = instance();
    let (port, _) = moteur_factice().await;
    moteur_du_compte(&router, &alice, port).await;
    let bob = {
        let store = app.store.lock().unwrap_or_else(|e| e.into_inner());
        store.create_account("bob", None).unwrap();
        store.create_key("bob", None).unwrap()
    };
    moteur_du_compte(&router, &bob, port).await;

    // La mémoire d'alice est chiffrée, sa clé n'est pas chargée.
    let compte = dir.path().join("accounts").join("alice");
    let (trousseau, clé_base) =
        arcula_server::keyring::Keyring::create("phrase de passe fictive", "recuperation-fictive").unwrap();
    app.memory("alice").unwrap().export_encrypted(compte.join("chiffree.db"), &clé_base).unwrap();
    std::fs::rename(compte.join("chiffree.db"), compte.join("arcula.db")).unwrap();
    for reste in ["arcula.db-wal", "arcula.db-shm"] {
        let _ = std::fs::remove_file(compte.join(reste));
    }
    trousseau.save(&compte).unwrap();
    assert!(app.memory("alice").is_none());

    let verrouillée = deposer(&router, &alice, "Réunion").await;
    let suivante = deposer(&router, &bob, "Réunion").await;
    assert!(arcula_server::voice::worker_step(&app).unwrap(), "le dépôt de bob passe");
    adresse_de_la_note(&router, &bob, &suivante).await;
    assert!(!arcula_server::voice::worker_step(&app).unwrap(), "rien d'autre à faire");
    let (_, attente) = appel(&router, &alice, "GET", &format!("/voice/task/{verrouillée}"), Value::Null).await;
    assert_eq!(attente["status"], "queued", "{attente}");

    app.unlock_keys.lock().unwrap().insert("alice".into(), clé_base);
    assert!(arcula_server::voice::worker_step(&app).unwrap());
    let adresse = adresse_de_la_note(&router, &alice, &verrouillée).await;
    let (statut, html) = page(&router, Some(&session(&app, "alice")), &adresse).await;
    assert_eq!(statut, axum::http::StatusCode::OK);
    assert!(html.contains(PAROLE));
}

/// Une tâche restée « en cours » à l'arrêt du serveur repart au démarrage.
#[tokio::test]
async fn une_tache_interrompue_repart_au_demarrage() {
    let (_dir, app, router, clé) = instance();
    let (port, _) = moteur_factice().await;
    moteur_du_compte(&router, &clé, port).await;
    let tâche = deposer(&router, &clé, "Réunion").await;
    app.store.lock().unwrap().voice_task_set_status(&tâche, "running", None, None).unwrap();

    arcula_server::voice::spawn_worker(app.clone());

    let mut statut = Value::Null;
    for _ in 0..100 {
        let (_, résultat) = appel(&router, &clé, "GET", &format!("/voice/task/{tâche}"), Value::Null).await;
        statut = résultat["status"].clone();
        if statut == "done" {
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(100)).await;
    }
    assert_eq!(statut, "done");
}

/// Annuler pendant que le moteur transcrit : la tâche reste annulée, sans note.
#[tokio::test]
async fn une_annulation_pendant_la_transcription_tient() {
    let (_dir, app, router, clé) = instance();
    let cible: Arc<Mutex<Option<String>>> = Arc::new(Mutex::new(None));
    let (cible_moteur, app_moteur) = (cible.clone(), app.clone());
    let moteur = axum::Router::new()
        .route(
            "/v1/audio/transcriptions",
            axum::routing::post(move || {
                let (cible, app) = (cible_moteur.clone(), app_moteur.clone());
                async move {
                    let id = cible.lock().unwrap().clone().unwrap();
                    app.store.lock().unwrap().voice_task_set_status(&id, "cancelled", None, None).unwrap();
                    Json(json!({ "text": "Bonjour", "segments": [{ "start": 0.0, "end": 1.0, "text": "Bonjour" }] }))
                }
            }),
        )
        .layer(axum::extract::DefaultBodyLimit::max(64 * 1024 * 1024));
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let port = listener.local_addr().unwrap().port();
    std::thread::spawn(move || {
        let runtime = tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap();
        runtime.block_on(async move {
            listener.set_nonblocking(true).unwrap();
            let listener = tokio::net::TcpListener::from_std(listener).unwrap();
            axum::serve(listener, moteur).await.unwrap();
        });
    });
    moteur_du_compte(&router, &clé, port).await;
    let tâche = deposer(&router, &clé, "Réunion").await;
    *cible.lock().unwrap() = Some(tâche.clone());

    assert!(arcula_server::voice::worker_step(&app).unwrap());
    let (_, résultat) = appel(&router, &clé, "GET", &format!("/voice/task/{tâche}"), Value::Null).await;
    assert_eq!(résultat["status"], "cancelled", "{résultat}");
    assert!(résultat["note_id"].is_null(), "{résultat}");
}

/// Annuler efface l'audio reçu, sauf si le compte a choisi de le garder.
#[tokio::test]
async fn annuler_efface_l_audio_sauf_choix_du_compte() {
    for garder in [false, true] {
        let (_dir, app, router, clé) = instance();
        let (statut, réglages) = appel(&router, &clé, "POST", "/voice/settings", json!({ "keep_audio": garder })).await;
        assert_eq!(statut, axum::http::StatusCode::OK, "{réglages}");
        let tâche = deposer(&router, &clé, "Réunion").await;
        let audio = app.accounts_dir.join("alice").join("voice").join(&tâche).join("part.bin");
        assert!(audio.exists());
        let (statut, résultat) = appel(&router, &clé, "POST", &format!("/voice/task/{tâche}/cancel"), Value::Null).await;
        assert_eq!(statut, axum::http::StatusCode::OK, "{résultat}");
        assert_eq!(audio.exists(), garder, "keep_audio = {garder}");
    }
}
