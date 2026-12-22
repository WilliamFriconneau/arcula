// SPDX-License-Identifier: AGPL-3.0-only
//! Return address through the Loculus sign-in. Invented data and an invented identity server.
//! Own test binary: the Loculus setting is read once from the environment of the process.

use axum::body::Body;
use axum::http::Request;
use http_body_util::BodyExt;
use tower::ServiceExt;

async fn get(app: &axum::Router, route: &str) -> (u16, String, Option<String>) {
    let response = app.clone().oneshot(Request::get(route).body(Body::empty()).unwrap()).await.unwrap();
    let status = response.status().as_u16();
    let location = response.headers().get("location").and_then(|v| v.to_str().ok()).map(str::to_string);
    let bytes = response.into_body().collect().await.unwrap().to_bytes();
    (status, String::from_utf8_lossy(&bytes).to_string(), location)
}

#[tokio::test]
async fn the_sign_in_page_carries_a_local_return_address_to_loculus() {
    let dir = tempfile::tempdir().unwrap();
    let secret = |name: &str| {
        let path = dir.path().join(name);
        std::fs::write(&path, "valeur-inventee").unwrap();
        path.to_string_lossy().to_string()
    };
    // Set before the router exists; this binary holds no other test that reads them.
    std::env::set_var("ARCULA_APP_ROUTES", "seance=sport/seance.app.html");
    std::env::set_var("ARCULA_LOCULUS_ISSUER", "https://id.exemple.test");
    std::env::set_var("ARCULA_PUBLIC_URL", "https://memoire.exemple.test");
    std::env::set_var("ARCULA_LOCULUS_COMPTE_URL", "http://127.0.0.1:9");
    std::env::set_var("ARCULA_LOCULUS_CLIENT_ID_FILE", secret("id"));
    std::env::set_var("ARCULA_LOCULUS_CLIENT_SECRET_FILE", secret("secret"));
    std::env::set_var("ARCULA_LOCULUS_COMPTE_KEY_FILE", secret("key"));
    let path = dir.path().join("arcula.db");
    let store = arcula_core::Store::open(&path).unwrap();
    store.create_account("alice", None).unwrap();
    store.set_setting("storage", "sqlite").unwrap();
    let app = arcula_server::router_at(store, true, path);

    // No session on an application page: to the sign-in page, with the page as return address.
    let (status, _, location) = get(&app, "/apps/seance/").await;
    assert_eq!(status, 303);
    let location = location.unwrap();
    assert_eq!(location, "/?next=%2Fapps%2Fseance%2F");

    // The sign-in page hands that address to the Loculus button.
    let (status, html, _) = get(&app, &location).await;
    assert_eq!(status, 200);
    assert!(html.contains(r#"href="/auth/loculus/start?next=%2Fapps%2Fseance%2F""#), "{html}");

    let english = app
        .clone()
        .oneshot(
            Request::get(&location)
                .header("accept-language", "en-GB")
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(english.status(), 200);
    assert_eq!(english.headers()["content-language"], "en");
    let bytes = english.into_body().collect().await.unwrap().to_bytes();
    let html = std::str::from_utf8(&bytes).unwrap();
    assert!(html.contains("Sign in with Loculus"));
    assert!(html.contains(r#"href="/auth/loculus/start?next=%2Fapps%2Fseance%2F""#));

    // The same for every other page, query string included: the dictation settings, a note, a search.
    for (route, kept) in [
        ("/voice", "%2Fvoice"),
        ("/account", "%2Faccount"),
        ("/app/search?q=velo", "%2Fapp%2Fsearch%3Fq%3Dvelo"),
    ] {
        let (status, _, location) = get(&app, route).await;
        assert_eq!((status, location.as_deref()), (303, Some(format!("/?next={kept}").as_str())), "{route}");
        let (_, html, _) = get(&app, &location.unwrap()).await;
        assert!(html.contains(&format!(r#"href="/auth/loculus/start?next={kept}""#)), "{route}");
    }

    // A form sent without a session is not an address to come back to.
    let sent = app
        .clone()
        .oneshot(Request::post("/account/email").body(Body::empty()).unwrap())
        .await
        .unwrap();
    assert!(!sent.headers().get("location").is_some_and(|to| to.to_str().unwrap().contains("next=")));

    // Without it, or with anything but a local path, the button keeps the default.
    for route in ["/", "/?next=%2F%2Fexemple.test", "/?next=https%3A%2F%2Fexemple.test", "/?next=%2F%5Cx", "/?next=javascript%3Aalert(1)"] {
        let (_, html, _) = get(&app, route).await;
        assert!(html.contains(r#"href="/auth/loculus/start?next=%2Fapp""#), "{route}");
        assert!(!html.contains("exemple.test%22") && !html.contains("next=https"), "{route}");
    }

    // The start of the sign-in goes to the identity server and keeps the address for the return.
    let (status, _, location) = get(&app, "/auth/loculus/start?next=%2Fapps%2Fseance%2F").await;
    assert!((300..400).contains(&status));
    assert!(location.unwrap().starts_with("https://id.exemple.test/oauth/v2/authorize?"));
}
