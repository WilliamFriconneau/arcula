// SPDX-License-Identifier: AGPL-3.0-only
//! Le droit de déposer du son : un jeton OAuth porte ses droits (« read write
//! deposit »), et les dépôts de la voix (`/voice/upload/start`) comme les
//! réglages de transcription (`/voice/settings`) ne peuvent pas se contenter
//! d'une clé valide : il faut le droit de déposer, quels que soient le porteur
//! (jeton OAuth, clé d'API, clé d'ingestion santé).

use axum::body::Body;
use axum::extract::connect_info::ConnectInfo;
use axum::http::{Request, StatusCode};
use http_body_util::BodyExt;
use tower::ServiceExt;

struct Fixture {
    app: axum::Router,
    lecture: String,
    ecriture: String,
    depot: String,
    cle: String,
    _dir: tempfile::TempDir,
}

fn fixture() -> Fixture {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("arcula.db");
    let store = arcula_core::Store::open(&path).unwrap();
    store.create_account("alice", None).unwrap();
    let client = store
        .oauth_add_client("Assistant", &[format!("http://127.0.0.1:9/callback")], None)
        .unwrap();
    let lecture = store
        .oauth_issue_token(&client, "alice", "read", "access", 3600)
        .unwrap();
    let ecriture = store
        .oauth_issue_token(&client, "alice", "read write", "access", 3600)
        .unwrap();
    let depot = store
        .oauth_issue_token(&client, "alice", "read deposit", "access", 3600)
        .unwrap();
    let cle = store.create_key("alice", Some("assistant")).unwrap();
    let app = arcula_server::router_at(store, false, path)
        .layer(axum::Extension(ConnectInfo(std::net::SocketAddr::from((
            [127, 0, 0, 1], 4242,
        )))));
    Fixture { app, lecture, ecriture, depot, cle, _dir: dir }
}

async fn post_json(app: &axum::Router, token: &str, uri: &str, body: &str) -> (StatusCode, String) {
    let response = app
        .clone()
        .oneshot(
            Request::post(uri)
                .header("authorization", format!("Bearer {token}"))
                .header("content-type", "application/json")
                .body(Body::from(body.to_string()))
                .unwrap(),
        )
        .await
        .unwrap();
    let status = response.status();
    let bytes = response.into_body().collect().await.unwrap().to_bytes();
    (status, String::from_utf8_lossy(&bytes).to_string())
}

/// Un dépôt qui ne crée rien : la taille suffit à démarrer une tâche.
const DEPART: &str = r#"{ "size_bytes": 10, "title": "Essai", "space": "journal" }"#;

#[tokio::test]
async fn un_jeton_oauth_de_lecture_seule_ne_depose_pas() {
    let f = fixture();
    let (status, body) = post_json(&f.app, &f.lecture, "/voice/upload/start", DEPART).await;
    assert_eq!(status, StatusCode::FORBIDDEN, "{status} {body}");
}

#[tokio::test]
async fn un_jeton_oauth_de_lecture_seule_ne_change_pas_les_reglages() {
    let f = fixture();
    let (status, body) = post_json(&f.app, &f.lecture, "/voice/settings", r#"{ "threads": 4 }"#).await;
    assert_eq!(status, StatusCode::FORBIDDEN, "{status} {body}");
}

#[tokio::test]
async fn un_jeton_oauth_avec_depot_depose() {
    let f = fixture();
    let (status, body) = post_json(&f.app, &f.depot, "/voice/upload/start", DEPART).await;
    assert_eq!(status, StatusCode::CREATED, "{status} {body}");
}

#[tokio::test]
async fn un_jeton_oauth_avec_ecriture_depose() {
    let f = fixture();
    let (status, body) = post_json(&f.app, &f.ecriture, "/voice/upload/start", DEPART).await;
    assert_eq!(status, StatusCode::CREATED, "{status} {body}");
}

#[tokio::test]
async fn une_cle_du_compte_depose_toujours() {
    let f = fixture();
    let (status, body) = post_json(&f.app, &f.cle, "/voice/upload/start", DEPART).await;
    assert_eq!(status, StatusCode::CREATED, "{status} {body}");
}
