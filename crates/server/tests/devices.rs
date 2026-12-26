// SPDX-License-Identifier: AGPL-3.0-only
//! « Mes appareils »: the sessions of an account, and closing one for good — no
//! password asked, and the closed session stops answering at once.

mod common;

use axum::body::Body;
use axum::http::{HeaderMap, Request, StatusCode};
use http_body_util::BodyExt;
use tower::ServiceExt;

const SAFARI_MAC: &str = "Mozilla/5.0 (Macintosh; Intel Mac OS X 10_15_7) AppleWebKit/605.1.15 (KHTML, like Gecko) Version/17.4 Safari/605.1.15";

struct Rig {
    _dir: tempfile::TempDir,
    app: axum::Router,
    alice: String,
    other: String,
}

fn rig() -> Rig {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("arcula.db");
    let store = arcula_core::Store::open(&path).unwrap();
    store.create_account("alice", None).unwrap();
    store.create_account("bob", None).unwrap();
    let alice = store.create_session("alice", 3600).unwrap();
    let other = store.create_session("alice", 3600).unwrap();
    let app = common::router(&path, store);
    Rig { _dir: dir, app, alice, other }
}

fn cookie(token: &str) -> String {
    format!("arcula_session={token}; arcula_csrf=c")
}

async fn read(response: axum::response::Response) -> (StatusCode, HeaderMap, String) {
    let status = response.status();
    let headers = response.headers().clone();
    let bytes = response.into_body().collect().await.unwrap().to_bytes();
    (status, headers, String::from_utf8_lossy(&bytes).to_string())
}

async fn get(rig: &Rig, path: &str, token: &str, agent: &str) -> (StatusCode, String) {
    let request = Request::get(path)
        .header("cookie", cookie(token))
        .header("user-agent", agent);
    let (status, _, body) = read(rig.app.clone().oneshot(request.body(Body::empty()).unwrap()).await.unwrap()).await;
    (status, body)
}

async fn close(rig: &Rig, token: &str, id: &str, csrf: &str) -> (StatusCode, String) {
    let request = Request::post("/account/devices/close")
        .header("content-type", "application/x-www-form-urlencoded")
        .header("cookie", cookie(token))
        .body(Body::from(format!("id={id}&csrf={csrf}")))
        .unwrap();
    let (status, _, body) = read(rig.app.clone().oneshot(request).await.unwrap()).await;
    (status, body)
}

/// The fingerprint shown next to a row, or the one marked as this device.
fn ids(page: &str) -> Vec<(String, bool)> {
    page.split("<li>")
        .filter_map(|block| {
            let id = block.split("name=\"id\" value=\"").nth(1)?.split('"').next()?.to_string();
            Some((id, block.contains("cet appareil")))
        })
        .collect()
}

#[tokio::test]
async fn the_page_shows_the_devices_and_their_last_use() {
    let rig = rig();
    let (status, page) = get(&rig, "/account/devices", &rig.alice, SAFARI_MAC).await;
    assert_eq!(status, StatusCode::OK, "{page}");
    assert!(page.contains("Mes appareils"), "{page}");
    assert!(page.contains("Mac · Safari"), "l'appareil doit être nommé : {page}");
    assert!(page.contains("cet appareil"), "sa propre session doit être signalée : {page}");
    let here = page
        .split("<li>")
        .find(|block| block.contains("cet appareil"))
        .expect("sa propre session doit être là");
    assert!(
        here.contains("dernière activité"),
        "une visite doit compter comme une utilisation : {here}"
    );
    assert_eq!(ids(&page).len(), 2, "les deux sessions du compte doivent être listées : {page}");
    assert!(
        page.contains("<h2>Mac · Safari</h2><h3>"),
        "les sessions doivent être groupées par appareil puis par jour : {page}"
    );
}

#[tokio::test]
async fn closing_another_session_takes_effect_at_once_without_a_password() {
    let rig = rig();
    let (_, page) = get(&rig, "/account/devices", &rig.alice, SAFARI_MAC).await;
    let target = ids(&page)
        .into_iter()
        .find(|(_, mine)| !mine)
        .map(|(id, _)| id)
        .expect("la session de l'autre appareil doit être dans la page");
    // Aucun mot de passe dans le formulaire : seulement l'identifiant et le jeton de page.
    let (status, body) = close(&rig, &rig.alice, &target, "c").await;
    assert_eq!(status, StatusCode::SEE_OTHER, "{body}");
    // La session fermée ne répond plus, tout de suite.
    let (status, _) = get(&rig, "/account", &rig.other, SAFARI_MAC).await;
    assert!(status.is_redirection(), "la session fermée ne doit plus donner accès : {status}");
    // La sienne tient toujours.
    let (status, _) = get(&rig, "/account", &rig.alice, SAFARI_MAC).await;
    assert_eq!(status, StatusCode::OK);
    // Et elle a disparu de la liste.
    let (_, page) = get(&rig, "/account/devices", &rig.alice, SAFARI_MAC).await;
    assert_eq!(ids(&page).len(), 1, "{page}");
}

#[tokio::test]
async fn closing_your_own_session_signs_you_out() {
    let rig = rig();
    let (_, page) = get(&rig, "/account/devices", &rig.alice, SAFARI_MAC).await;
    let mine = ids(&page)
        .into_iter()
        .find(|(_, mine)| *mine)
        .map(|(id, _)| id)
        .expect("sa propre session doit être dans la page");
    let (status, body) = close(&rig, &rig.alice, &mine, "c").await;
    assert_eq!(status, StatusCode::SEE_OTHER, "{body}");
    let (status, _) = get(&rig, "/account", &rig.alice, SAFARI_MAC).await;
    assert!(status.is_redirection(), "après avoir fermé sa session, on est déconnecté : {status}");
}

#[tokio::test]
async fn a_close_without_the_page_token_is_refused() {
    let rig = rig();
    let (_, page) = get(&rig, "/account/devices", &rig.alice, SAFARI_MAC).await;
    let target = ids(&page).into_iter().find(|(_, mine)| !mine).map(|(id, _)| id).unwrap();
    let (status, body) = close(&rig, &rig.alice, &target, "").await;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{body}");
    let (status, _) = get(&rig, "/account", &rig.other, SAFARI_MAC).await;
    assert_eq!(status, StatusCode::OK, "rien ne doit être fermé sans le jeton de la page");
}

#[tokio::test]
async fn another_account_cannot_close_a_session_it_does_not_own() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("arcula.db");
    let store = arcula_core::Store::open(&path).unwrap();
    store.create_account("alice", None).unwrap();
    store.create_account("bob", None).unwrap();
    let alice = store.create_session("alice", 3600).unwrap();
    let bob = store.create_session("bob", 3600).unwrap();
    let app = common::router(&path, store);
    let rig = Rig { _dir: dir, app, alice, other: bob.clone() };
    // Alice essaie de fermer la session de bob, en la nommant par son doigté.
    let bob_id = {
        let request = Request::get("/account/devices").header("cookie", cookie(&rig.other));
        let (_, _, page) = read(rig.app.clone().oneshot(request.body(Body::empty()).unwrap()).await.unwrap()).await;
        ids(&page).into_iter().next().map(|(id, _)| id).unwrap()
    };
    let (status, body) = close(&rig, &rig.alice, &bob_id, "c").await;
    assert_eq!(status, StatusCode::BAD_REQUEST, "une session d'un autre compte ne se ferme pas : {body}");
    let (status, _) = get(&rig, "/account", &rig.other, SAFARI_MAC).await;
    assert_eq!(status, StatusCode::OK, "la session de bob doit tenir");
}
