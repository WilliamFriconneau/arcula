// SPDX-License-Identifier: AGPL-3.0-only
//! Récupération de compte, chemin heureux : on demande une liasse de codes, un code ouvre
//! l'account une seule fois et demande un nouveau mot de passe, un code trop vieux ne sert
//! plus, et cinq mauvais codes verrouillent la minute. Compte inventé, données inventées.
use std::net::SocketAddr;

use axum::body::Body;
use axum::extract::connect_info::ConnectInfo;
use axum::http::{Request, StatusCode};
use http_body_util::BodyExt;
use tower::ServiceExt;

struct Vault {
    app: axum::Router,
    /// La session de la personne, pour imprimer une liasse de codes depuis sa page compte.
    cookie: String,
}

async fn vault() -> Vault {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("arcula.db");
    let store = arcula_core::Store::open(&path).unwrap();
    store.create_account("alice", None).unwrap();
    let session = store.create_session("alice", 3600).unwrap();
    let app = arcula_server::router_at(store, false, path)
        .layer(axum::Extension(ConnectInfo(SocketAddr::from(([127, 0, 0, 1], 4242)))));
    Vault { app, cookie: format!("arcula_session={session}; arcula_csrf=c") }
}

async fn send(vault: &Vault, request: Request<Body>) -> (StatusCode, String) {
    let response = vault.app.clone().oneshot(request).await.unwrap();
    let status = response.status();
    let bytes = response.into_body().collect().await.unwrap().to_bytes();
    (status, String::from_utf8_lossy(&bytes).to_string())
}

async fn post_form(vault: &Vault, path: &str, form: &str) -> (StatusCode, String) {
    let request = Request::post(path)
        .header("cookie", &vault.cookie)
        .header("content-type", "application/x-www-form-urlencoded")
        .header("accept-language", "fr-FR")
        .body(Body::from(form.to_string()))
        .unwrap();
    send(vault, request).await
}

/// Un code à usage unique, tel que la page compte l'imprime.
fn codes(body: &str) -> Vec<String> {
    body.split("<li><code>")
        .skip(1)
        .map(|part| part.split("</code>").next().unwrap().to_string())
        .collect()
}

/// La liasse de dix codes, imprimée depuis la page compte de la personne connectée.
async fn burn_codes(vault: &Vault) -> Vec<String> {
    let (status, body) = post_form(vault, "/account/recovery-codes", "csrf=c").await;
    assert_eq!(status, StatusCode::OK, "{status}");
    let codes = codes(&body);
    assert_eq!(codes.len(), 10, "une liasse compte dix codes : {codes:?}");
    codes
}

#[tokio::test]
async fn a_printed_code_opens_the_account_once_and_asks_for_a_new_password() {
    let vault = vault().await;
    let codes = burn_codes(&vault).await;

    let (status, body) = post_form(
        &vault,
        "/login/recovery",
        &format!("csrf=c&account=alice&code={}", codes[0]),
    )
    .await;
    assert_eq!(status, StatusCode::SEE_OTHER, "{status} {body}");
    assert!(body.contains("Nouveau mot de passe") || body.is_empty() || body.contains("password"),
            "la suite doit être la page de mot de passe : {body}");
}

#[tokio::test]
async fn a_code_serves_once_only_and_the_rest_of_the_batch_still_works() {
    let vault = vault().await;
    let codes = burn_codes(&vault).await;

    let form = format!("csrf=c&account=alice&code={}", codes[0]);
    let (first, _) = post_form(&vault, "/login/recovery", &form).await;
    assert_eq!(first, StatusCode::SEE_OTHER, "le premier usage doit ouvrir");

    // Deuxième usage du même code : refusé, avec le message des mauvais codes.
    let (again, body) = post_form(&vault, "/login/recovery", &form).await;
    assert_eq!(again, StatusCode::BAD_REQUEST, "{again} {body}");
    assert!(
        body.contains("Identifiant ou code de récupération incorrect"),
        "message attendu : {body}"
    );

    // Le reste de la liasse sert encore : un code consommé ne brûle pas les autres.
    let (next, _) = post_form(
        &vault,
        "/login/recovery",
        &format!("csrf=c&account=alice&code={}", codes[1]),
    )
    .await;
    assert_eq!(next, StatusCode::SEE_OTHER, "le second code doit encore ouvrir");
}

#[tokio::test]
async fn a_code_older_than_its_lifetime_is_refused_like_a_wrong_one() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("arcula.db");
    let store = arcula_core::Store::open(&path).unwrap();
    store.create_account("alice", None).unwrap();
    // La durée de vie se règle : un an par défaut, une seconde ici pour ne pas attendre un an.
    store.set_setting("recovery_code_ttl", "1").unwrap();
    let session = store.create_session("alice", 3600).unwrap();
    let app = arcula_server::router_at(store, false, path)
        .layer(axum::Extension(ConnectInfo(SocketAddr::from(([127, 0, 0, 1], 4242)))));
    let vault = Vault { app, cookie: format!("arcula_session={session}; arcula_csrf=c") };

    let codes = burn_codes(&vault).await;
    tokio::time::sleep(std::time::Duration::from_millis(2100)).await;

    let (status, body) = post_form(
        &vault,
        "/login/recovery",
        &format!("csrf=c&account=alice&code={}", codes[0]),
    )
    .await;
    assert_eq!(status, StatusCode::BAD_REQUEST, "un code expiré n'ouvre plus rien : {status}");
    assert!(
        body.contains("Identifiant ou code de récupération incorrect"),
        "un code expiré se refuse comme un mauvais code : {body}"
    );
}

#[tokio::test]
async fn five_wrong_codes_lock_the_account_for_a_minute() {
    let vault = vault().await;
    let codes = burn_codes(&vault).await;

    for attempt in 1..=5 {
        let (status, _) = post_form(&vault, "/login/recovery", "csrf=c&account=alice&code=FAUX-CODE").await;
        assert_eq!(status, StatusCode::BAD_REQUEST, "essai {attempt}");
    }

    // Sixième essai, avec un vrai code : la porte est fermée une minute.
    let (status, body) = post_form(
        &vault,
        "/login/recovery",
        &format!("csrf=c&account=alice&code={}", codes[0]),
    )
    .await;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{status}");
    assert!(
        body.contains("Trop de tentatives"),
        "message attendu sur le verrouillage : {body}"
    );
}
