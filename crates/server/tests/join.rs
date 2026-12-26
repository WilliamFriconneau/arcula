// SPDX-License-Identifier: AGPL-3.0-only
//! Joining with an invitation link: the form carries its own CSRF token, a wrong
//! link is not retried without limit, and a good invitation still opens one
//! account and only one.

mod common;

use axum::body::Body;
use axum::http::{HeaderMap, Request, StatusCode};
use http_body_util::BodyExt;
use tower::ServiceExt;

struct Rig {
    _dir: tempfile::TempDir,
    app: axum::Router,
    token: String,
}

fn rig() -> Rig {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("arcula.db");
    let store = arcula_core::Store::open(&path).unwrap();
    store.create_account("alice", None).unwrap();
    let invite = store.create_invite("alice", 3600).unwrap();
    let app = common::router(&path, store);
    Rig { _dir: dir, app, token: invite }
}

fn form(pairs: &[(&str, &str)]) -> String {
    pairs
        .iter()
        .map(|(name, value)| format!("{name}={value}"))
        .collect::<Vec<_>>()
        .join("&")
}

async fn read(response: axum::response::Response) -> (StatusCode, HeaderMap, String) {
    let status = response.status();
    let headers = response.headers().clone();
    let bytes = response.into_body().collect().await.unwrap().to_bytes();
    (status, headers, String::from_utf8_lossy(&bytes).to_string())
}

/// The CSRF value the page hands out, as the browser would keep it.
fn csrf_from(headers: &HeaderMap) -> Option<String> {
    headers
        .get_all("set-cookie")
        .iter()
        .filter_map(|value| value.to_str().ok())
        .find_map(|value| value.split(';').next()?.trim().strip_prefix("arcula_csrf="))
        .map(str::to_string)
}

async fn open_page(rig: &Rig, token: &str) -> (StatusCode, HeaderMap, String) {
    let request = Request::get(format!("/join?token={token}"));
    read(rig.app.clone().oneshot(request.body(Body::empty()).unwrap()).await.unwrap()).await
}

/// Sends the form as a browser would: with the cookie and the hidden field when asked.
async fn send_form(rig: &Rig, cookie: Option<&str>, fields: &[(&str, &str)], client: Option<&str>) -> (StatusCode, HeaderMap, String) {
    let mut request = Request::post("/join").header("content-type", "application/x-www-form-urlencoded");
    if let Some(cookie) = cookie {
        request = request.header("cookie", cookie);
    }
    if let Some(client) = client {
        request = request.header("cf-connecting-ip", client);
    }
    let body = Body::from(form(fields));
    read(rig.app.clone().oneshot(request.body(body).unwrap()).await.unwrap()).await
}

#[tokio::test]
async fn the_page_hands_out_the_token_it_will_accept() {
    let rig = rig();
    let (status, headers, body) = open_page(&rig, &rig.token).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let csrf = csrf_from(&headers).expect("la page doit poser le cookie anti-CSRF");
    assert!(body.contains(&format!("name=\"csrf\" value=\"{csrf}\"")), "le champ doit porter le même jeton que le cookie : {body}");
}

#[tokio::test]
async fn a_join_without_its_token_is_refused_and_burns_nothing() {
    let rig = rig();
    let (_, headers, _) = open_page(&rig, &rig.token).await;
    let csrf = csrf_from(&headers).unwrap();
    let cookie = format!("arcula_csrf={csrf}");
    let fields = [
        ("token", rig.token.as_str()),
        ("account", "nouveau"),
        ("password", "motdepasse123"),
        ("confirm", "motdepasse123"),
    ];
    let (status, _, body) = send_form(&rig, Some(&cookie), &fields, None).await;
    assert_eq!(status, StatusCode::BAD_REQUEST, "sans jeton dans le formulaire, la demande doit être refusée : {body}");
    // Le lien n'a pas été brûlé : la même invitation sert encore, avec son jeton.
    let mut with_token = fields.to_vec();
    with_token.push(("csrf", csrf.as_str()));
    let (status, _, body) = send_form(&rig, Some(&cookie), &with_token, None).await;
    assert_eq!(status, StatusCode::SEE_OTHER, "l'invitation valable doit encore marcher : {body}");
}

#[tokio::test]
async fn a_valid_invitation_opens_one_account_and_never_twice() {
    let rig = rig();
    let (_, headers, _) = open_page(&rig, &rig.token).await;
    let csrf = csrf_from(&headers).unwrap();
    let cookie = format!("arcula_csrf={csrf}");
    let fields = [
        ("token", rig.token.as_str()),
        ("account", "nouveau"),
        ("password", "motdepasse123"),
        ("confirm", "motdepasse123"),
        ("csrf", csrf.as_str()),
    ];
    let (status, _, body) = send_form(&rig, Some(&cookie), &fields, None).await;
    assert_eq!(status, StatusCode::SEE_OTHER, "{body}");
    let (status, _, body) = send_form(&rig, Some(&cookie), &fields, None).await;
    assert_eq!(status, StatusCode::BAD_REQUEST, "le même lien ne doit pas ouvrir un second compte : {body}");
}

#[tokio::test]
async fn repeated_wrong_links_from_the_same_token_hit_a_limit() {
    let rig = rig();
    let (_, headers, _) = open_page(&rig, &rig.token).await;
    let csrf = csrf_from(&headers).unwrap();
    let cookie = format!("arcula_csrf={csrf}");
    let fields = [
        ("token", "inconnu-inconnu-inconnu"),
        ("account", "nouveau"),
        ("password", "motdepasse123"),
        ("confirm", "motdepasse123"),
        ("csrf", csrf.as_str()),
    ];
    for attempt in 1..=5 {
        let (status, _, body) = send_form(&rig, Some(&cookie), &fields, None).await;
        assert_eq!(status, StatusCode::BAD_REQUEST, "essai {attempt} : {body}");
    }
    let (status, headers, body) = send_form(&rig, Some(&cookie), &fields, None).await;
    assert_eq!(status, StatusCode::TOO_MANY_REQUESTS, "au-delà de cinq essais, le lien doit être freiné : {body}");
    assert!(headers.get("retry-after").is_some(), "le refus doit dire combien de temps attendre");
}

#[tokio::test]
async fn join_from_one_public_client_is_limited() {
    let rig = rig();
    let (_, headers, _) = open_page(&rig, &rig.token).await;
    let csrf = csrf_from(&headers).unwrap();
    let cookie = format!("arcula_csrf={csrf}");
    let mut throttled = 0;
    for attempt in 0..25 {
        let token = format!("lien-absent-{attempt:02}");
        let fields = [
            ("token", token.as_str()),
            ("account", "nouveau"),
            ("password", "motdepasse123"),
            ("confirm", "motdepasse123"),
            ("csrf", csrf.as_str()),
        ];
        let (status, _, _) = send_form(&rig, Some(&cookie), &fields, Some("203.0.113.9")).await;
        if status == StatusCode::TOO_MANY_REQUESTS {
            throttled += 1;
        }
    }
    assert!(throttled > 0, "un client public ne doit pas pouvoir essayer des liens sans limite");
}
