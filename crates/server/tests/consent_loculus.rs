// SPDX-License-Identifier: AGPL-3.0-only
//! La phrase « connexion unique » n'est dite que si elle est vraie : ici, la
//! connexion Loculus est configurée, alors l'écran d'autorisation la dit.
//! Own test binary: the Loculus setting is read once from the environment of
//! the process. Invented data and an invented identity server.

use axum::body::Body;
use axum::http::{Request, StatusCode};
use http_body_util::BodyExt;
use serde_json::{json, Value};
use tower::ServiceExt;

const CHALLENGE: &str = "E9Melhoa2OwvFrEMTJguCHaoeK1t8URWbuGJSstw-cM";
const REDIRECT: &str = "http://127.0.0.1:9/callback";

fn urlencode(value: &str) -> String {
    value
        .bytes()
        .map(|byte| match byte {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' => {
                (byte as char).to_string()
            }
            _ => format!("%{byte:02X}"),
        })
        .collect()
}

fn form(pairs: &[(&str, &str)]) -> String {
    pairs
        .iter()
        .map(|(name, value)| format!("{name}={}", urlencode(value)))
        .collect::<Vec<_>>()
        .join("&")
}

#[tokio::test]
async fn a_configured_single_sign_on_is_announced_on_the_consent_screen() {
    let dir = tempfile::tempdir().unwrap();
    let secret = |name: &str| {
        let path = dir.path().join(name);
        std::fs::write(&path, "valeur-inventee").unwrap();
        path.to_string_lossy().to_string()
    };
    // Set before the router exists; this binary holds no other test that reads them.
    std::env::set_var("ARCULA_LOCULUS_ISSUER", "https://id.exemple.test");
    std::env::set_var("ARCULA_PUBLIC_URL", "https://memoire.exemple.test");
    std::env::set_var("ARCULA_LOCULUS_COMPTE_URL", "http://127.0.0.1:9");
    std::env::set_var("ARCULA_LOCULUS_CLIENT_ID_FILE", secret("id"));
    std::env::set_var("ARCULA_LOCULUS_CLIENT_SECRET_FILE", secret("secret"));
    std::env::set_var("ARCULA_LOCULUS_COMPTE_KEY_FILE", secret("key"));

    let path = dir.path().join("arcula.db");
    let store = arcula_core::Store::open(&path).unwrap();
    store.create_account("alice", None).unwrap();
    let hashed = arcula_server::site::hash_password("correct-horse").unwrap();
    store.set_password("alice", &hashed).unwrap();
    let app = arcula_server::router_at(store, true, path);

    let response = app
        .clone()
        .oneshot(
            Request::post("/register")
                .header("content-type", "application/json")
                .body(Body::from(
                    json!({ "client_name": "Assistant de test", "redirect_uris": [REDIRECT] })
                        .to_string(),
                ))
                .unwrap(),
        )
        .await
        .unwrap();
    let bytes = response.into_body().collect().await.unwrap().to_bytes();
    let registered: Value = serde_json::from_str(&String::from_utf8_lossy(&bytes)).unwrap();
    let client_id = registered["client_id"].as_str().unwrap().to_string();

    // The local password form stays reachable on purpose.
    let query = form(&[
        ("response_type", "code"),
        ("client_id", client_id.as_str()),
        ("redirect_uri", REDIRECT),
        ("code_challenge", CHALLENGE),
        ("code_challenge_method", "S256"),
        ("state", "state-1"),
        ("scope", "read write"),
    ]);
    let response = app
        .clone()
        .oneshot(
            Request::get(format!("/authorize?{query}&idp=password"))
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    let (parts, body) = {
        let (parts, body) = response.into_parts();
        let bytes = body.collect().await.unwrap().to_bytes();
        (parts, String::from_utf8_lossy(&bytes).into_owned())
    };
    assert_eq!(parts.status, StatusCode::OK, "{body}");
    let csrf = parts
        .headers
        .get_all("set-cookie")
        .iter()
        .filter_map(|value| value.to_str().ok())
        .find_map(|value| value.split(';').next()?.trim().strip_prefix("arcula_csrf="))
        .unwrap()
        .to_string();

    let response = app
        .clone()
        .oneshot(
            Request::post("/authorize")
                .header("content-type", "application/x-www-form-urlencoded")
                .header("cookie", format!("arcula_csrf={csrf}"))
                .body(Body::from(form(&[
                    ("response_type", "code"),
                    ("client_id", client_id.as_str()),
                    ("redirect_uri", REDIRECT),
                    ("code_challenge", CHALLENGE),
                    ("code_challenge_method", "S256"),
                    ("state", "state-1"),
                    ("scope", "read write"),
                    ("_csrf", csrf.as_str()),
                    ("account", "alice"),
                    ("password", "correct-horse"),
                    ("code", ""),
                ])))
                .unwrap(),
        )
        .await
        .unwrap();
    let bytes = response.into_body().collect().await.unwrap().to_bytes();
    let html = String::from_utf8_lossy(&bytes).into_owned();

    // Configured connection: the sentence is there, in French.
    assert!(html.contains("connexion unique : un seul compte pour tous vos services"), "{html}");
    assert!(html.contains("Loculus Scribe</strong> est votre mémoire personnelle"));
}
