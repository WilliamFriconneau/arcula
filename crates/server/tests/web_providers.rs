// SPDX-License-Identifier: AGPL-3.0-only
//! Ajout d'un fournisseur d'IA par la page web : base en fichier, serveur de modèles simulé.
use std::io::{Read, Write};
use std::net::{SocketAddr, TcpListener};

use axum::body::Body;
use axum::extract::connect_info::ConnectInfo;
use axum::http::{Request, StatusCode};
use http_body_util::BodyExt;
use tower::ServiceExt;

const FAKE_KEY: &str = "sk-fictive-0000000000";

struct Fixture {
    app: axum::Router,
    owner: String,
    member: String,
    path: std::path::PathBuf,
    _dir: tempfile::TempDir,
}

fn fixture() -> Fixture {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("arcula.db");
    let store = arcula_core::Store::open(&path).unwrap();
    store.create_account("alice", None).unwrap();
    store.create_account("bob", None).unwrap();
    let owner = format!("arcula_session={}; arcula_csrf=c", store.create_session("alice", 3600).unwrap());
    let member = format!("arcula_session={}; arcula_csrf=c", store.create_session("bob", 3600).unwrap());
    let app = arcula_server::router_at(store, false, path.clone())
        .layer(axum::Extension(ConnectInfo(SocketAddr::from(([127, 0, 0, 1], 4242)))));
    Fixture { app, owner, member, path, _dir: dir }
}

async fn post(app: &axum::Router, cookie: &str, uri: &str, body: String) -> (StatusCode, String) {
    let response = app
        .clone()
        .oneshot(
            Request::post(uri)
                .header("cookie", cookie)
                .header("content-type", "application/x-www-form-urlencoded")
                .body(Body::from(body))
                .unwrap(),
        )
        .await
        .unwrap();
    let status = response.status();
    let bytes = response.into_body().collect().await.unwrap().to_bytes();
    (status, String::from_utf8_lossy(&bytes).to_string())
}

/// A one-shot model server: answers each connection with `status` and `body`.
fn model_server(status: u16, body: &'static str) -> String {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let port = listener.local_addr().unwrap().port();
    std::thread::spawn(move || {
        for stream in listener.incoming() {
            let Ok(mut stream) = stream else { break };
            let mut buffer = [0u8; 4096];
            let _ = stream.read(&mut buffer);
            let reply = format!(
                "HTTP/1.1 {status} X\r\ncontent-type: application/json\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{body}",
                body.len()
            );
            let _ = stream.write_all(reply.as_bytes());
        }
    });
    format!("http://127.0.0.1:{port}/v1")
}

fn token_of(html: &str) -> String {
    let marker = "name=\"token\" value=\"";
    let start = html.find(marker).expect("jeton absent") + marker.len();
    html[start..].split('"').next().unwrap().to_string()
}

fn discover_body(base: &str) -> String {
    format!("csrf=c&name=Test&base_url={base}&kind=openai&key={FAKE_KEY}")
}

#[tokio::test]
async fn adds_a_provider_with_a_file_database_and_never_returns_the_key() {
    let f = fixture();
    let base = model_server(200, r#"{"data":[{"id":"modele-a"},{"id":"modele-b"}]}"#);
    let (status, html) = post(&f.app, &f.owner, "/providers/discover", discover_body(&base)).await;
    assert_eq!(status, StatusCode::OK, "{html}");
    assert!(html.contains("modele-a") && html.contains("modele-b"));
    assert!(!html.contains(FAKE_KEY));
    let token = token_of(&html);
    let (status, html) = post(&f.app, &f.owner, "/providers/add", format!("csrf=c&token={token}&model_pick=modele-b")).await;
    assert!(status.is_redirection(), "{status} {html}");
    let store = arcula_core::Store::open(&f.path).unwrap();
    let list = store.list_providers().unwrap();
    assert_eq!(list.len(), 1);
    assert_eq!(list[0].3, "modele-b");
    assert_eq!(list[0].4, "connecté");
    // The key is sealed in the file, never stored in clear.
    let raw = std::fs::read(&f.path).unwrap();
    assert!(!raw.windows(FAKE_KEY.len()).any(|w| w == FAKE_KEY.as_bytes()));
    assert!(f.path.parent().unwrap().join("providers.key").exists());
    // The token is single-use.
    let (status, _) = post(&f.app, &f.owner, "/providers/add", format!("csrf=c&token={token}&model_pick=modele-b")).await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
}

#[tokio::test]
async fn refused_key_stores_nothing_and_shows_a_french_page() {
    let f = fixture();
    let base = model_server(401, r#"{"error":"nope"}"#);
    let (status, html) = post(&f.app, &f.owner, "/providers/discover", discover_body(&base)).await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert!(html.contains("refuse cette clé") && html.contains("<html"), "{html}");
    assert!(!html.contains(FAKE_KEY));
    assert!(arcula_core::Store::open(&f.path).unwrap().list_providers().unwrap().is_empty());
}

#[tokio::test]
async fn failed_listing_falls_back_to_free_entry_marked_unverified() {
    let f = fixture();
    let base = model_server(500, "boom");
    let (status, html) = post(&f.app, &f.owner, "/providers/discover", discover_body(&base)).await;
    assert_eq!(status, StatusCode::OK, "{html}");
    assert!(html.contains("saisissez le nom du modèle"));
    let token = token_of(&html);
    let (status, _) = post(&f.app, &f.owner, "/providers/add", format!("csrf=c&token={token}&model_free=mon-modele")).await;
    assert!(status.is_redirection());
    let list = arcula_core::Store::open(&f.path).unwrap().list_providers().unwrap();
    assert_eq!((list[0].3.as_str(), list[0].4.as_str()), ("mon-modele", "non vérifié"));
}

#[tokio::test]
async fn non_owner_and_missing_csrf_are_refused() {
    let f = fixture();
    let base = model_server(200, r#"{"data":[{"id":"m"}]}"#);
    let (status, _) = post(&f.app, &f.member, "/providers/discover", discover_body(&base)).await;
    assert_eq!(status, StatusCode::FORBIDDEN);
    let (status, _) = post(&f.app, &f.owner, "/providers/discover", discover_body(&base).replace("csrf=c", "csrf=x")).await;
    assert_eq!(status, StatusCode::FORBIDDEN);
    assert!(arcula_core::Store::open(&f.path).unwrap().list_providers().unwrap().is_empty());
}

#[tokio::test]
async fn key_fields_opt_out_of_password_managers() {
    let f = fixture();
    let response = f
        .app
        .clone()
        .oneshot(Request::get("/providers").header("cookie", &f.owner).body(Body::empty()).unwrap())
        .await
        .unwrap();
    let bytes = response.into_body().collect().await.unwrap().to_bytes();
    let html = String::from_utf8_lossy(&bytes);
    for needle in ["autocomplete=\"off\"", "data-1p-ignore", "data-lpignore=\"true\"", "data-bwignore=\"true\"", "data-form-type=\"other\"", "data-secret-toggle"] {
        assert!(html.contains(needle), "manque {needle}");
    }
    assert!(!html.contains("type=\"password\""));
}
