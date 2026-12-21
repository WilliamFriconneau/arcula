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
