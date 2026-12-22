// SPDX-License-Identifier: AGPL-3.0-only
//! Passkey endpoints: the challenge must be prepared server side, tied to a
//! session and a CSRF token, and a ceremony cannot be replayed.

use axum::body::Body;
use axum::http::{Request, StatusCode};
use http_body_util::BodyExt;
use serde_json::Value;
use tower::ServiceExt;

fn app() -> (axum::Router, String) {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("arcula.db");
    let store = arcula_core::Store::open(&path).unwrap();
    store.create_account("alice", None).unwrap();
    let session = store.create_session("alice", 3600).unwrap();
    // The temp dir must outlive the router, so leak it for the test process.
    std::mem::forget(dir);
    (arcula_server::router_at(store, false, path), session)
}

async fn csrf_cookie(app: axum::Router) -> String {
    let response = app
        .oneshot(Request::get("/").body(Body::empty()).unwrap())
        .await
        .unwrap();
    let cookies: Vec<String> = response
        .headers()
        .get_all("set-cookie")
        .iter()
        .filter_map(|value| value.to_str().ok())
        .map(str::to_string)
        .collect();
    cookies
        .iter()
        .find(|cookie| cookie.starts_with("arcula_csrf="))
        .expect("login page sets a csrf cookie")
        .trim_start_matches("arcula_csrf=")
        .split(';')
        .next()
        .unwrap()
        .to_string()
}

#[tokio::test]
async fn passkey_login_without_any_credential_is_refused() {
    let (app, _session) = app();
    let csrf = csrf_cookie(app.clone()).await;
    let response = app
        .oneshot(
            Request::post("/login/passkey/start")
                .header("cookie", format!("arcula_csrf={csrf}"))
                .header("x-csrf", &csrf)
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::BAD_REQUEST);
    let bytes = response.into_body().collect().await.unwrap().to_bytes();
    let value: Value = serde_json::from_slice(&bytes).unwrap();
    assert!(value["error"].as_str().unwrap().contains("Aucune clé"));
}

#[tokio::test]
async fn passkey_login_start_needs_the_csrf_token() {
    let (app, _session) = app();
    let response = app
        .oneshot(
            Request::post("/login/passkey/start")
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::FORBIDDEN);
}

#[tokio::test]
async fn registration_challenge_is_prepared_for_the_session() {
    let (app, session) = app();
    let csrf = csrf_cookie(app.clone()).await;
    let cookie = format!("arcula_session={session}; arcula_csrf={csrf}");
    let response = app
        .clone()
        .oneshot(
            Request::post("/account/passkey/start")
                .header("cookie", &cookie)
                .header("x-csrf", &csrf)
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::OK);
    let bytes = response.into_body().collect().await.unwrap().to_bytes();
    let value: Value = serde_json::from_slice(&bytes).unwrap();
    assert!(value["ceremony"].as_str().unwrap().len() > 10);
    assert!(value["options"]["publicKey"]["challenge"].is_string());
    assert_eq!(value["options"]["publicKey"]["rp"]["name"], "Loculus Scribe");

    // An unknown ceremony cannot be finished.
    let finished = app
        .oneshot(
            Request::post("/account/passkey/finish")
                .header("cookie", &cookie)
                .header("x-csrf", &csrf)
                .header("content-type", "application/json")
                .body(Body::from(
                    r#"{"ceremony":"unknown","credential":{"id":"x","rawId":"eA","type":"public-key","response":{"clientDataJSON":"eA","attestationObject":"eA"},"clientExtensionResults":{}}}"#,
                ))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(finished.status(), StatusCode::BAD_REQUEST);
}

#[tokio::test]
async fn account_page_offers_a_passkey() {
    let (app, session) = app();
    let response = app
        .oneshot(
            Request::get("/account")
                .header("cookie", format!("arcula_session={session}"))
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::OK);
    let bytes = response.into_body().collect().await.unwrap().to_bytes();
    let html = String::from_utf8(bytes.to_vec()).unwrap();
    assert!(html.contains("Ajouter une clé d'accès"));
    assert!(html.contains("/account/passkey/start"));
}
