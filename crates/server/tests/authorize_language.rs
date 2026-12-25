// SPDX-License-Identifier: AGPL-3.0-only
//! Écrans d'autorisation et pages de clés : nom du service, phrase de connexion
//! unique dite seulement quand elle est vraie, langue du navigateur suivie.
//! Binary without the Loculus environment: the single sign-on is not configured here.

use axum::body::Body;
use axum::http::{Request, StatusCode};
use http_body_util::BodyExt;
use serde_json::{json, Value};
use tower::ServiceExt;

const CHALLENGE: &str = "E9Melhoa2OwvFrEMTJguCHaoeK1t8URWbuGJSstw-cM";
const REDIRECT: &str = "http://127.0.0.1:9/callback";

fn fixture() -> (axum::Router, String, String, tempfile::TempDir) {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("arcula.db");
    let store = arcula_core::Store::open(&path).unwrap();
    store.create_account("alice", None).unwrap();
    let hashed = arcula_server::site::hash_password("correct-horse").unwrap();
    store.set_password("alice", &hashed).unwrap();
    let session = store.create_session("alice", 3600).unwrap();
    let (_, key_id) = store
        .create_key_full("alice", "initiale", "admin", None, None)
        .unwrap();
    (
        arcula_server::router_at(store, true, path),
        session,
        key_id,
        dir,
    )
}

async fn read(response: axum::response::Response) -> (StatusCode, axum::http::HeaderMap, String) {
    let (parts, body) = response.into_parts();
    let bytes = body.collect().await.unwrap().to_bytes();
    (
        parts.status,
        parts.headers,
        String::from_utf8_lossy(&bytes).into_owned(),
    )
}

fn form(pairs: &[(&str, &str)]) -> String {
    pairs
        .iter()
        .map(|(name, value)| {
            format!(
                "{name}={}",
                value
                    .bytes()
                    .map(|byte| match byte {
                        b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' => {
                            (byte as char).to_string()
                        }
                        _ => format!("%{byte:02X}"),
                    })
                    .collect::<String>()
            )
        })
        .collect::<Vec<_>>()
        .join("&")
}

fn authorize_query(client_id: &str, scope: &str) -> String {
    form(&[
        ("response_type", "code"),
        ("client_id", client_id),
        ("redirect_uri", REDIRECT),
        ("code_challenge", CHALLENGE),
        ("code_challenge_method", "S256"),
        ("state", "state-1"),
        ("scope", scope),
    ])
}

async fn register_client(app: &axum::Router) -> String {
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
    let (_, _, body) = read(response).await;
    let registered: Value = serde_json::from_str(&body).unwrap();
    registered["client_id"].as_str().unwrap().to_string()
}

async fn signed_in_consent(
    app: &axum::Router,
    client_id: &str,
    language: Option<&str>,
) -> (axum::http::HeaderMap, String) {
    let (headers, body, _cookies, _csrf) =
        signed_in_consent_scoped(app, client_id, language, "read write").await;
    (headers, body)
}

/// Same, for an application that asks for other rights; also hands back the session cookies so
/// that the following form can be sent as the browser would.
async fn signed_in_consent_scoped(
    app: &axum::Router,
    client_id: &str,
    language: Option<&str>,
    scope: &str,
) -> (axum::http::HeaderMap, String, String, String) {
    let query = authorize_query(client_id, scope);
    let mut login = Request::get(format!("/authorize?{query}"));
    if let Some(language) = language {
        login = login.header("accept-language", language);
    }
    let response = app.clone().oneshot(login.body(Body::empty()).unwrap()).await.unwrap();
    let (status, headers, body) = read(response).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let csrf = headers
        .get_all("set-cookie")
        .iter()
        .filter_map(|value| value.to_str().ok())
        .find_map(|value| value.split(';').next()?.trim().strip_prefix("arcula_csrf="))
        .unwrap()
        .to_string();
    let mut sign_in = Request::post("/authorize")
        .header("content-type", "application/x-www-form-urlencoded")
        .header("cookie", format!("arcula_csrf={csrf}"))
        .header("referer", "http://exemple.test/");
    if let Some(language) = language {
        sign_in = sign_in.header("accept-language", language);
    }
    let response = app
        .clone()
        .oneshot(
            sign_in.body(Body::from(form(&[
                ("response_type", "code"),
                ("client_id", client_id),
                ("redirect_uri", REDIRECT),
                ("code_challenge", CHALLENGE),
                ("code_challenge_method", "S256"),
                ("state", "state-1"),
                ("scope", scope),
                ("_csrf", csrf.as_str()),
                ("account", "alice"),
                ("password", "correct-horse"),
                ("code", ""),
            ])))
            .unwrap(),
        )
        .await
        .unwrap();
    let (status, headers, body) = read(response).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    // One value per cookie name, the last set, as a browser keeps them.
    let mut kept: Vec<(String, String)> = Vec::new();
    for header in headers.get_all("set-cookie") {
        let Some(pair) = header.to_str().ok().and_then(|value| value.split(';').next()) else {
            continue;
        };
        let Some((name, value)) = pair.split_once('=') else {
            continue;
        };
        kept.retain(|(seen, _)| seen != name);
        kept.push((name.to_string(), value.to_string()));
    }
    let csrf = kept
        .iter()
        .find(|(name, _)| name == "arcula_csrf")
        .map(|(_, value)| value.clone())
        .unwrap_or_default();
    let cookies = kept
        .iter()
        .map(|(name, value)| format!("{name}={value}"))
        .collect::<Vec<_>>()
        .join("; ");
    (headers, body, cookies, csrf)
}

#[tokio::test]
async fn authorize_screens_follow_the_browser_language() {
    let (app, _session, _key_id, _dir) = fixture();
    let client_id = register_client(&app).await;

    // French by default: the sign-in screen says the service name.
    let response = app
        .clone()
        .oneshot(
            Request::get(format!("/authorize?{}", authorize_query(&client_id, "read write")))
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    let (status, headers, html) = read(response).await;
    assert_eq!(status, StatusCode::OK);
    assert!(html.contains("Connexion à Loculus Scribe"), "{html}");
    assert!(html.contains("<html lang=\"fr\">"));
    assert_eq!(headers["content-language"], "fr");

    // English browser: the sign-in screen is entirely in English.
    let response = app
        .clone()
        .oneshot(
            Request::get(format!("/authorize?{}", authorize_query(&client_id, "read write")))
                .header("accept-language", "en-GB")
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    let (status, headers, html) = read(response).await;
    assert_eq!(status, StatusCode::OK);
    assert!(html.contains("Sign in to Loculus Scribe"), "{html}");
    assert!(html.contains(">Username<"));
    assert!(html.contains(">Sign in<"));
    assert!(!html.contains("Connexion à Loculus Scribe"));
    assert!(html.contains("<html lang=\"en\">"));
    assert_eq!(headers["content-language"], "en");

    // The consent screen keeps the language through the sign-in.
    let (headers, html) = signed_in_consent(&app, &client_id, Some("en-GB")).await;
    assert!(html.contains("Allow access"), "{html}");
    assert!(html.contains("What Assistant de test will be able to do"));
    assert!(html.contains("Read your notes and tables"));
    assert!(html.contains("Access will be sent to"), "{html}");
    assert!(html.contains("Scribe has not verified it."));
    assert!(html.contains("Across your whole memory, including all your spaces."));
    assert!(html.contains(">Allow<"));
    assert!(html.contains(">Deny<"));
    assert!(html.contains("You can revoke this access at any time from the Connections page."));
    assert!(!html.contains("Autoriser l'accès"));
    assert!(html.contains("<html lang=\"en\">"));
    assert_eq!(headers["content-language"], "en");

    // French browser: the same screens in French.
    let (_, html) = signed_in_consent(&app, &client_id, Some("fr-CA")).await;
    assert!(html.contains("Autoriser l'accès"), "{html}");
    assert!(html.contains("Ce qu'Assistant de test pourra faire"));
    assert!(html.contains("Lire vos notes et vos tableaux"));
    assert!(html.contains("L'accès sera envoyé à"), "{html}");
    assert!(html.contains("Scribe ne l'a pas vérifié."));
    assert!(html.contains("Sur toute votre mémoire, tous vos espaces compris."));
    assert!(html.contains(">Autoriser<"));
    assert!(html.contains(">Refuser<"));
    assert!(!html.contains("Allow access"));

    // The return page after the choice keeps the language too.
    let response = app
        .clone()
        .oneshot(
            Request::post("/authorize/consent")
                .header("content-type", "application/x-www-form-urlencoded")
                .header("accept-language", "en-GB")
                .body(Body::from(form(&[
                    ("response_type", "code"),
                    ("client_id", client_id.as_str()),
                    ("redirect_uri", REDIRECT),
                    ("code_challenge", CHALLENGE),
                    ("code_challenge_method", "S256"),
                    ("state", "state-1"),
                    ("scope", "read write"),
                ])))
                .unwrap(),
        )
        .await
        .unwrap();
    let (status, _, html) = read(response).await;
    // Without a session the consent form refuses, in English.
    assert_eq!(status, StatusCode::FORBIDDEN, "{html}");
    assert!(html.contains("Authorization failed"), "{html}");
    assert!(html.contains("Your session has expired. Start adding the server again."));
    assert!(!html.contains("Autorisation impossible"));
}

#[tokio::test]
async fn an_application_only_gets_the_rights_it_asked_for() {
    let (app, _session, _key_id, _dir) = fixture();
    let client_id = register_client(&app).await;

    // An application that asks only to add notes: the card says that, and nothing else.
    let (_, html, _cookies, _csrf) =
        signed_in_consent_scoped(&app, &client_id, Some("fr"), "deposit").await;
    assert!(
        html.contains("Ajouter de nouvelles notes, sans pouvoir lire les vôtres"),
        "{html}"
    );
    assert!(!html.contains("Lire vos notes et vos tableaux"), "{html}");
    assert!(!html.contains("Écrire, modifier et ranger"), "{html}");
    assert!(!html.contains("Sur toute votre mémoire"), "{html}");

    // Ticking a right the application did not ask for grants nothing, and the form says so.
    let (_, _, cookies, csrf) =
        signed_in_consent_scoped(&app, &client_id, Some("fr"), "deposit").await;
    let ticked = |right: &str| {
        form(&[
            ("response_type", "code"),
            ("client_id", client_id.as_str()),
            ("redirect_uri", REDIRECT),
            ("code_challenge", CHALLENGE),
            ("code_challenge_method", "S256"),
            ("state", "state-1"),
            ("scope", "deposit"),
            (right, "yes"),
            ("decision", "allow"),
            ("_csrf", csrf.as_str()),
        ])
    };
    let response = app
        .clone()
        .oneshot(
            Request::post("/authorize/consent")
                .header("content-type", "application/x-www-form-urlencoded")
                .header("cookie", cookies.as_str())
                .header("accept-language", "fr")
                .body(Body::from(ticked("scope_write")))
                .unwrap(),
        )
        .await
        .unwrap();
    let (status, _, html) = read(response).await;
    assert_eq!(status, StatusCode::OK, "{html}");
    assert!(html.contains("Choisissez au moins un droit, ou Refuser."), "{html}");

    // The right it did ask for goes through.
    let response = app
        .clone()
        .oneshot(
            Request::post("/authorize/consent")
                .header("content-type", "application/x-www-form-urlencoded")
                .header("cookie", cookies.as_str())
                .header("accept-language", "fr")
                .body(Body::from(ticked("scope_deposit")))
                .unwrap(),
        )
        .await
        .unwrap();
    let (status, _, html) = read(response).await;
    assert_eq!(status, StatusCode::OK, "{html}");
    assert!(html.contains("code="), "{html}");
    assert!(html.contains("state=state-1"), "{html}");
}

#[tokio::test]
async fn the_single_sign_on_pitch_needs_a_configured_connection() {
    let (app, _session, _key_id, _dir) = fixture();
    let client_id = register_client(&app).await;

    // No Loculus connection here: the sentence would be wrong, so it is absent.
    let (_, html) = signed_in_consent(&app, &client_id, None).await;
    assert!(!html.contains("connexion unique"), "{html}");
    assert!(!html.contains("single sign-on"));
    assert!(html.contains("Loculus Scribe</strong> est votre mémoire personnelle"));

    let (_, english) = signed_in_consent(&app, &client_id, Some("en")).await;
    assert!(!english.contains("single sign-on"), "{english}");
    assert!(english.contains("Loculus Scribe</strong> is your personal memory"));
}

#[tokio::test]
async fn the_authorize_flow_says_the_current_name() {
    let (app, _session, _key_id, _dir) = fixture();
    let client_id = register_client(&app).await;

    // The metadata an assistant shows when it asks for access.
    let response = app
        .clone()
        .oneshot(
            Request::get("/.well-known/oauth-protected-resource")
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    let (_, _, body) = read(response).await;
    let metadata: Value = serde_json::from_str(&body).unwrap();
    assert_eq!(metadata["resource_name"], "Scribe");

    // The screens themselves never present the old name as the asking service.
    let response = app
        .clone()
        .oneshot(
            Request::get(format!("/authorize?{}", authorize_query(&client_id, "read write")))
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    let (_, _, html) = read(response).await;
    assert!(html.contains("<title>Connexion — Loculus Scribe</title>"), "{html}");
    assert!(!html.contains("Arcula demande"));
}

#[tokio::test]
async fn key_pages_follow_the_browser_language() {
    let (app, session, key_id, _dir) = fixture();
    let cookie = format!("arcula_session={session}; arcula_csrf=csrf1");

    let rotate = |language: &'static str| {
        let app = app.clone();
        let cookie = cookie.clone();
        let key_id = key_id.clone();
        async move {
            app.oneshot(
                Request::post("/account/keys/rotate")
                    .header("content-type", "application/x-www-form-urlencoded")
                    .header("cookie", &cookie)
                    .header("accept-language", language)
                    .body(Body::from(format!("key_id={key_id}&csrf=csrf1")))
                    .unwrap(),
            )
            .await
            .unwrap()
        }
    };

    let (status, headers, html) = read(rotate("en-GB").await).await;
    assert_eq!(status, StatusCode::OK, "{html}");
    assert!(html.contains("New key"), "{html}");
    assert!(html.contains("the old one stays active until it is revoked or expires"));
    assert!(html.contains("Back to Connections"));
    assert!(html.contains("Scribe: new key"));
    assert!(html.contains("<html lang=\"en\">"));
    assert_eq!(headers["content-language"], "en");
    assert!(!html.contains("Nouvelle clé"));

    let (status, headers, html) = read(rotate("fr").await).await;
    assert_eq!(status, StatusCode::OK, "{html}");
    assert!(html.contains("Nouvelle clé"), "{html}");
    assert!(html.contains("l'ancienne reste active jusqu'à sa révocation ou sa date de fin"));
    assert!(html.contains("Retour à Connexions"));
    assert!(html.contains("Scribe — nouvelle clé"));
    assert!(html.contains("<html lang=\"fr\">"));
    assert_eq!(headers["content-language"], "fr");

    // A created key says the same things in the page language.
    let response = app
        .clone()
        .oneshot(
            Request::post("/account/keys")
                .header("content-type", "application/x-www-form-urlencoded")
                .header("cookie", &cookie)
                .header("accept-language", "en-GB")
                .body(Body::from("csrf=csrf1&name=assistant&access=all&rights=rw&expiry=never"))
                .unwrap(),
        )
        .await
        .unwrap();
    let (status, _, html) = read(response).await;
    assert_eq!(status, StatusCode::OK, "{html}");
    assert!(html.contains("Key created"), "{html}");
    assert!(html.contains("Back to my keys"));
    assert!(!html.contains("Clé créée"));
}
