// SPDX-License-Identifier: AGPL-3.0-only
//! Une tâche de transcription dont la conversion échoue doit passer à
//! « error », pas rester « running » à jamais : le travailleur la prend,
//! ffmpeg refuse le fichier, et la file doit continuer.

use arcula_core::Store;
use http_body_util::BodyExt;
use serde_json::{json, Value};
use tower::ServiceExt;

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
    let bytes = réponse.into_body().collect().await.unwrap().to_bytes();
    let valeur = if bytes.is_empty() {
        Value::Null
    } else {
        serde_json::from_slice(&bytes).unwrap_or(Value::String(String::from_utf8_lossy(&bytes).to_string()))
    };
    (statut, valeur)
}

/// Des octets qu'aucun convertisseur ne prend pour de l'audio.
const PAS_DE_L_AUDIO: &[u8] = b"ceci n'est pas de l'audio, et ffmpeg le dira";

#[tokio::test]
async fn une_conversion_refusee_ne_laisse_pas_la_tache_en_course() {
    let (_dir, app, router, clé) = instance();

    // Le dépôt d'un fichier qui n'est pas de l'audio : accepté comme tout dépôt.
    let (statut, début) = appel(
        &router,
        &clé,
        "POST",
        "/voice/upload/start",
        json!({
            "title": "Fichier refusé",
            "space": "journal",
            "size_bytes": PAS_DE_L_AUDIO.len() as i64,
            "source_name": "binaire.bin",
            "mime": "application/octet-stream",
        }),
    )
    .await;
    assert_eq!(statut, axum::http::StatusCode::CREATED, "{début}");
    let tâche = début["task_id"].as_str().unwrap().to_string();

    let requête = axum::http::Request::builder()
        .method("PUT")
        .uri(format!("/voice/upload/{tâche}/0"))
        .header("authorization", format!("Bearer {clé}"))
        .body(axum::body::Body::from(PAS_DE_L_AUDIO.to_vec()))
        .unwrap();
    let réponse = router.clone().oneshot(requête).await.unwrap();
    assert_eq!(réponse.status(), axum::http::StatusCode::NO_CONTENT);
    let (statut, fin) = appel(&router, &clé, "POST", &format!("/voice/upload/{tâche}/finish"), Value::Null).await;
    assert_eq!(statut, axum::http::StatusCode::OK, "{fin}");

    // Le travailleur prend la tâche : la conversion échoue, et la tâche doit
    // le dire au lieu de rester « running » à jamais.
    let sortie = arcula_server::voice::worker_step(&app);
    assert!(sortie.is_ok(), "le travailleur ne doit pas s'arrêter sur une conversion refusée : {sortie:?}");
    assert!(sortie.unwrap(), "la tâche a été prise");

    let (statut, résultat) = appel(&router, &clé, "GET", &format!("/voice/task/{tâche}"), Value::Null).await;
    assert_eq!(statut, axum::http::StatusCode::OK);
    assert_eq!(résultat["status"], "error", "la tâche doit dire son échec : {résultat}");
    assert!(
        résultat["error"].as_str().unwrap_or_default().contains("conversion"),
        "le message dit la conversion refusée : {résultat}"
    );

    // La file n'est pas bloquée : plus rien à traiter.
    assert!(!arcula_server::voice::worker_step(&app).unwrap(), "la file est vide");
}
