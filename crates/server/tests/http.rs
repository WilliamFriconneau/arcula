// SPDX-License-Identifier: AGPL-3.0-only
#[path = "common/scratch.rs"]
mod scratch;
use std::net::SocketAddr;

use axum::body::Body;
use axum::extract::connect_info::ConnectInfo;
use axum::http::{Request, StatusCode};
use http_body_util::BodyExt;
use serde_json::{json, Value};
use tower::ServiceExt;

fn local(app: axum::Router) -> axum::Router {
    app.layer(axum::Extension(ConnectInfo(SocketAddr::from(([127, 0, 0, 1], 4242)))))
}

async fn call(app: axum::Router, key: &str, body: Value) -> (StatusCode, Value) {
    let response = app
        .oneshot(
            Request::post("/mcp")
                .header("authorization", format!("Bearer {key}"))
                .header("content-type", "application/json")
                .body(Body::from(body.to_string()))
                .unwrap(),
        )
        .await
        .unwrap();
    let status = response.status();
    let bytes = response.into_body().collect().await.unwrap().to_bytes();
    let value = serde_json::from_slice(&bytes).unwrap_or(Value::Null);
    (status, value)
}

#[tokio::test]
async fn write_read_and_search_through_mcp() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("arcula.db");
    let store = arcula_core::Store::open(&path).unwrap();
    store.create_account("alice", None).unwrap();
    let key = store.create_key("alice", None).unwrap();
    let app = arcula_server::router_at(store, false, path.clone());

    let (status, init) = call(
        app.clone(),
        &key,
        json!({ "jsonrpc": "2.0", "id": 1, "method": "initialize", "params": {} }),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(init["result"]["serverInfo"]["name"], "arcula");
    assert_eq!(init["result"]["serverInfo"]["title"], "Loculus Scribe");
    // The assistant is told, once, to look here by itself.
    assert!(init["result"]["instructions"].as_str().unwrap().contains("call recall before you answer"));

    let (_, listed) = call(
        app.clone(),
        &key,
        json!({ "jsonrpc": "2.0", "id": 2, "method": "tools/list" }),
    )
    .await;
    let names: Vec<&str> = listed["result"]["tools"]
        .as_array()
        .unwrap()
        .iter()
        .map(|tool| tool["name"].as_str().unwrap())
        .collect();
    assert!(names.contains(&"remember") && names.contains(&"recall"));
    // The older names still answer, as below, but are no longer offered.
    assert!(!names.iter().any(|name| name.starts_with("memory_")));

    let (_, written) = call(
        app.clone(),
        &key,
        json!({
            "jsonrpc": "2.0", "id": 3, "method": "tools/call",
            "params": { "name": "memory_write", "arguments": {
                "space": "inbox", "title": "Café", "body": "note de test", "tags": ["test"]
            }}
        }),
    )
    .await;
    assert_eq!(written["result"]["isError"], false);
    let text: Value = serde_json::from_str(
        written["result"]["content"][0]["text"].as_str().unwrap(),
    )
    .unwrap();
    let note_id = text["note"]["id"].as_str().unwrap().to_string();
    assert_eq!(text["note"]["title"], "Café");

    let (_, read) = call(
        app.clone(),
        &key,
        json!({
            "jsonrpc": "2.0", "id": 4, "method": "tools/call",
            "params": { "name": "memory_read", "arguments": { "space": "inbox", "note_id": note_id }}
        }),
    )
    .await;
    assert_eq!(read["result"]["isError"], false);

    let (_, searched) = call(
        app.clone(),
        &key,
        json!({
            "jsonrpc": "2.0", "id": 5, "method": "tools/call",
            "params": { "name": "memory_search", "arguments": { "query": "café" }}
        }),
    )
    .await;
    let hits: Value = serde_json::from_str(
        searched["result"]["content"][0]["text"].as_str().unwrap(),
    )
    .unwrap();
    assert_eq!(hits["count"], 1);
}

#[tokio::test]
async fn rejects_missing_key() {
    let store = arcula_core::Store::in_memory().unwrap();
    let app = arcula_server::router(store);
    let response = app
        .oneshot(
            Request::post("/mcp")
                .header("content-type", "application/json")
                .body(Body::from("{}"))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::UNAUTHORIZED);
}

#[tokio::test]
async fn onboarding_creates_owner_and_session() {
    let store = arcula_core::Store::in_memory().unwrap();
    let app = local(arcula_server::router(store));

    let response = app
        .clone()
        .oneshot(
            Request::post("/onboarding")
                .header("content-type", "application/x-www-form-urlencoded")
                .body(Body::from("account=alice&email=a%40example.test&accept=yes"))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::OK);
    let cookie = response
        .headers()
        .get("set-cookie")
        .unwrap()
        .to_str()
        .unwrap()
        .split(';')
        .next()
        .unwrap()
        .to_string();
    let bytes = response.into_body().collect().await.unwrap().to_bytes();
    let html = String::from_utf8(bytes.to_vec()).unwrap();
    assert!(html.contains("ark_"));

    let home = app
        .oneshot(
            Request::get("/")
                .header("cookie", cookie)
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(home.status(), StatusCode::SEE_OTHER);

    let anonymous = arcula_server::router(arcula_core::Store::in_memory().unwrap());
    let forbidden = anonymous
        .oneshot(Request::get("/app").body(Body::empty()).unwrap())
        .await
        .unwrap();
    assert_eq!(forbidden.status(), StatusCode::SEE_OTHER);
}

#[tokio::test]
async fn second_onboarding_is_refused() {
    let store = arcula_core::Store::in_memory().unwrap();
    store.create_account("alice", None).unwrap();
    let app = local(arcula_server::router(store));
    let response = app
        .oneshot(
            Request::post("/onboarding")
                .header("content-type", "application/x-www-form-urlencoded")
                .body(Body::from("account=bob&accept=yes"))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::BAD_REQUEST);
}

#[tokio::test]
async fn onboarding_is_refused_on_a_public_route() {
    let store = arcula_core::Store::in_memory().unwrap();
    let app = local(arcula_server::router_with(store, true));

    let response = app
        .oneshot(
            Request::post("/onboarding")
                .header("content-type", "application/x-www-form-urlencoded")
                .body(Body::from("account=alice&accept=yes"))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::FORBIDDEN);
    let bytes = response.into_body().collect().await.unwrap().to_bytes();
    let html = String::from_utf8(bytes.to_vec()).unwrap();
    assert!(html.contains("Terminez l'installation depuis votre réseau local"));
}

#[tokio::test]
async fn onboarding_is_refused_behind_a_proxy_even_from_loopback() {
    let store = arcula_core::Store::in_memory().unwrap();
    let app = local(arcula_server::router(store));

    let response = app
        .oneshot(
            Request::post("/onboarding")
                .header("content-type", "application/x-www-form-urlencoded")
                .header("x-forwarded-for", "203.0.113.7")
                .body(Body::from("account=alice&accept=yes"))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::FORBIDDEN);
}

#[tokio::test]
async fn onboarding_is_allowed_through_a_tailnet_route() {
    let store = arcula_core::Store::in_memory().unwrap();
    let app = local(arcula_server::router(store));
    let tailnet_ip = format!("{}.{}.{}.{}", 100, 64, 0, 1);
    let response = app
        .oneshot(
            Request::post("/onboarding")
                .header("content-type", "application/x-www-form-urlencoded")
                .header("x-forwarded-for", tailnet_ip)
                .header("tailscale-user-login", "someone@example.test")
                .body(Body::from("account=alice&accept=yes"))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::OK);
}

#[tokio::test]
async fn onboarding_is_refused_when_forwarded_for_is_public() {
    let store = arcula_core::Store::in_memory().unwrap();
    let app = local(arcula_server::router(store));
    let response = app
        .oneshot(
            Request::post("/onboarding")
                .header("content-type", "application/x-www-form-urlencoded")
                .header("x-forwarded-for", "203.0.113.7")
                .header("tailscale-user-login", "someone@example.test")
                .body(Body::from("account=alice&accept=yes"))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::FORBIDDEN);
}

fn onboarding_body() -> Body {
    Body::from("account=alice&accept=yes")
}

#[tokio::test]
async fn onboarding_window_allows_a_public_first_account_then_closes() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("arcula.db");
    let store = arcula_core::Store::open(&path).unwrap();
    store.open_onboarding_window(15).unwrap();
    let app = arcula_server::router_with(store, true);

    let response = app
        .oneshot(
            Request::post("/onboarding")
                .header("content-type", "application/x-www-form-urlencoded")
                .body(onboarding_body())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::OK);

    let reopened = arcula_core::Store::open(&path).unwrap();
    assert!(!reopened.onboarding_window_open().unwrap());
    assert!(reopened.close_onboarding_window("probe").unwrap() == false);
}

#[tokio::test]
async fn expired_onboarding_window_is_closed() {
    let store = arcula_core::Store::in_memory().unwrap();
    store.open_onboarding_window(-1).unwrap();
    assert!(!store.onboarding_window_open().unwrap());
    let app = arcula_server::router_with(store, true);
    let response = app
        .oneshot(
            Request::post("/onboarding")
                .header("content-type", "application/x-www-form-urlencoded")
                .body(onboarding_body())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::FORBIDDEN);
}

#[tokio::test]
async fn keys_are_listed_downloadable_rotated_and_revoked() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("arcula.db");
    let store = arcula_core::Store::open(&path).unwrap();
    store.create_account("alice", None).unwrap();
    let (old_key, old_id) = store
        .create_key_full("alice", "initiale", "admin", None, None)
        .unwrap();
    let token = store.create_session("alice", 3600).unwrap();
    let app = arcula_server::router_with(store, false);
    let cookie = format!("arcula_session={token}; arcula_csrf=csrf1");

    let rotate = app
        .clone()
        .oneshot(
            Request::post("/account/keys/rotate")
                .header("content-type", "application/x-www-form-urlencoded")
                .header("cookie", &cookie)
                .body(Body::from(format!("key_id={old_id}&csrf=csrf1")))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(rotate.status(), StatusCode::OK);
    let html = String::from_utf8(
        rotate.into_body().collect().await.unwrap().to_bytes().to_vec(),
    )
    .unwrap();
    assert!(html.contains("Télécharger à nouveau"));
    assert!(html.contains("arcula-cle-alice-"));

    let reopened = arcula_core::Store::open(&path).unwrap();
    assert!(reopened.account_for_key(&old_key).unwrap().is_some());
    assert_eq!(reopened.list_keys("alice").unwrap().len(), 2);

    let revoke = app
        .clone()
        .oneshot(
            Request::post("/account/keys/revoke")
                .header("content-type", "application/x-www-form-urlencoded")
                .header("cookie", &cookie)
                .body(Body::from(format!("key_id={old_id}&csrf=csrf1")))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(revoke.status(), StatusCode::SEE_OTHER);
    let reopened = arcula_core::Store::open(&path).unwrap();
    assert!(reopened.account_for_key(&old_key).unwrap().is_none());
    assert_eq!(reopened.active_admin_keys("alice").unwrap(), 1);

    // The last active admin key cannot be revoked.
    let last_id = reopened
        .list_keys("alice")
        .unwrap()
        .into_iter()
        .find(|key| key.revoked_at.is_none())
        .unwrap()
        .key_id;
    let refused = app
        .oneshot(
            Request::post("/account/keys/revoke")
                .header("content-type", "application/x-www-form-urlencoded")
                .header("cookie", &cookie)
                .body(Body::from(format!("key_id={last_id}&csrf=csrf1")))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(refused.status(), StatusCode::BAD_REQUEST);
}

#[tokio::test]
async fn password_login_and_recovery_codes() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("arcula.db");
    let store = arcula_core::Store::open(&path).unwrap();
    store.create_account("alice", None).unwrap();
    let token = store.create_session("alice", 3600).unwrap();
    let app = arcula_server::router_with(store, true);
    let cookie = format!("arcula_session={token}; arcula_csrf=csrf2");

    let set = app
        .clone()
        .oneshot(
            Request::post("/set-password")
                .header("content-type", "application/x-www-form-urlencoded")
                .header("cookie", &cookie)
                .body(Body::from("password=correct-horse&confirm=correct-horse&csrf=csrf2"))
                .unwrap(),
        )
        .await
        .unwrap();
    // The recovery codes are optional now: setting the password goes straight
    // to the memory, and the codes are generated on demand from the account.
    assert_eq!(set.status(), StatusCode::SEE_OTHER);
    assert_eq!(set.headers().get("location").unwrap(), "/account");
    let codes_page = app
        .clone()
        .oneshot(
            Request::post("/account/recovery-codes")
                .header("content-type", "application/x-www-form-urlencoded")
                .header("cookie", &cookie)
                .body(Body::from("csrf=csrf2"))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(codes_page.status(), StatusCode::OK);
    let html = String::from_utf8(
        codes_page
            .into_body()
            .collect()
            .await
            .unwrap()
            .to_bytes()
            .to_vec(),
    )
    .unwrap();
    assert_eq!(html.matches("<code>").count(), 10);
    assert!(!html.contains("<pre>"), "les codes ne doivent apparaître qu'une fois");
    assert!(html.contains("arcula-codes-recuperation"));

    let good = app
        .clone()
        .oneshot(
            Request::post("/login")
                .header("content-type", "application/x-www-form-urlencoded")
                .body(Body::from("account=alice&password=correct-horse"))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(good.status(), StatusCode::SEE_OTHER);
    let cookie_header = good
        .headers()
        .get("set-cookie")
        .unwrap()
        .to_str()
        .unwrap()
        .to_string();
    assert!(cookie_header.contains("HttpOnly"));
    assert!(cookie_header.contains("SameSite=Lax"));
    assert!(cookie_header.contains("Secure"));

    let bad = app
        .clone()
        .oneshot(
            Request::post("/login")
                .header("content-type", "application/x-www-form-urlencoded")
                .body(Body::from("account=alice&password=wrong"))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(bad.status(), StatusCode::BAD_REQUEST);

    let reopened = arcula_core::Store::open(&path).unwrap();
    let codes = reopened.recovery_code_hashes("alice").unwrap();
    assert_eq!(codes.len(), 10);
    assert!(reopened
        .consume_recovery_code("alice", &codes[0])
        .unwrap());
    assert!(!reopened
        .consume_recovery_code("alice", &codes[0])
        .unwrap());
}

#[tokio::test]
async fn static_files_are_kept_by_the_browser_and_text_is_compressed() {
    let store = arcula_core::Store::in_memory().unwrap();
    store.create_account("alice", None).unwrap();
    let app = arcula_server::router_with(store, true);
    let get = |path: &'static str| {
        let app = app.clone();
        async move {
            app.oneshot(Request::get(path).header("accept-encoding", "gzip").body(Body::empty()).unwrap()).await.unwrap()
        }
    };
    let script = get("/dash/vendor/vega.min.js").await;
    assert_eq!(script.status(), StatusCode::OK);
    assert!(script.headers()["cache-control"].to_str().unwrap().starts_with("public, max-age="));
    assert!(script.headers().get("set-cookie").is_none(), "a cached file carries nobody's cookie");
    assert_eq!(script.headers()["content-encoding"], "gzip");

    let page = get("/brancher").await;
    assert_eq!(page.headers()["content-encoding"], "gzip");
    assert_eq!(page.headers()["cache-control"], "no-store");

    // An unknown file is an answer of the moment, not a file to keep.
    let missing = get("/dash/vendor/nope.js").await;
    assert_eq!(missing.status(), StatusCode::NOT_FOUND);
    assert_eq!(missing.headers()["cache-control"], "no-store");
}

#[tokio::test]
async fn pages_are_not_cached() {
    let store = arcula_core::Store::in_memory().unwrap();
    store.create_account("alice", None).unwrap();
    let token = store.create_session("alice", 3600).unwrap();
    let app = arcula_server::router_with(store, true);
    let response = app
        .clone()
        .oneshot(
            Request::get("/app")
                .header("cookie", format!("arcula_session={token}; arcula_csrf=good"))
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(
        response.headers().get("cache-control").unwrap(),
        "no-store"
    );
    let missing = app
        .clone()
        .oneshot(Request::get("/nimportequoi").body(Body::empty()).unwrap())
        .await
        .unwrap();
    assert_eq!(missing.headers().get("cache-control").unwrap(), "no-store");
    // A redirect must not be cacheable either.
    let redirect = app
        .clone()
        .oneshot(Request::get("/app").body(Body::empty()).unwrap())
        .await
        .unwrap();
    assert!(redirect.status().is_redirection(), "{}", redirect.status());
    assert_eq!(
        redirect.headers().get("cache-control").unwrap(),
        "no-store"
    );
}

#[tokio::test]
async fn app_pages_keep_the_navigation() {
    let store = arcula_core::Store::in_memory().unwrap();
    store.create_account("alice", None).unwrap();
    let token = store.create_session("alice", 3600).unwrap();
    let app = arcula_server::router_with(store, true);
    let response = app
        .oneshot(
            Request::get("/aide")
                .header("cookie", format!("arcula_session={token}; arcula_csrf=good"))
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    let body = response.into_body().collect().await.unwrap().to_bytes();
    let text = String::from_utf8(body.to_vec()).unwrap();
    assert!(text.contains("nav class=\"tabs\""));
}

// La page Aide suit la langue de la requête, comme le tutoriel /brancher : un lecteur
// anglophone ne doit pas tomber sur des guides en français.
#[tokio::test]
async fn help_page_speaks_the_language_of_the_request() {
    let store = arcula_core::Store::in_memory().unwrap();
    store.create_account("alice", None).unwrap();
    let token = store.create_session("alice", 3600).unwrap();
    let app = arcula_server::router_with(store, true);
    let mut bodies = Vec::new();
    for (accept, lang, heading, guide, step) in [
        (
            "en-US",
            "en",
            "Help",
            "Connecting a new device",
            "Open the Account page and create a key for this device.",
        ),
        (
            "fr-FR",
            "fr",
            "Aide",
            "Brancher un nouvel appareil",
            "Ouvrez la page Compte et créez une clé pour cet appareil.",
        ),
    ] {
        let response = app
            .clone()
            .oneshot(
                Request::get("/aide")
                    .header("cookie", format!("arcula_session={token}; arcula_csrf=good"))
                    .header("accept-language", accept)
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(response.status(), StatusCode::OK, "{accept}");
        assert_eq!(
            response
                .headers()
                .get("content-language")
                .and_then(|value| value.to_str().ok()),
            Some(lang),
            "{accept}: wrong content language"
        );
        let bytes = response.into_body().collect().await.unwrap().to_bytes();
        let html = String::from_utf8(bytes.to_vec()).unwrap();
        assert!(
            html.contains(&format!("<html lang=\"{lang}\"")),
            "{accept}: wrong document language"
        );
        assert!(
            html.contains(&format!("<h1>{heading}</h1>")),
            "{accept}: wrong heading"
        );
        assert!(html.contains(guide), "{accept}: guide not translated");
        assert!(html.contains(step), "{accept}: step not translated");
        bodies.push(html);
    }
    assert!(
        !bodies[0].contains("Brancher un nouvel appareil"),
        "the English help page still shows a French guide"
    );
    assert!(
        !bodies[1].contains("Connecting a new device"),
        "the French help page shows an English guide"
    );
}

#[tokio::test]
async fn pages_offer_a_skip_link_and_a_visible_focus_ring() {
    let store = arcula_core::Store::in_memory().unwrap();
    store.create_account("alice", None).unwrap();
    let token = store.create_session("alice", 3600).unwrap();
    let app = arcula_server::router_with(store, true);
    let response = app
        .oneshot(
            Request::get("/aide")
                .header("cookie", format!("arcula_session={token}; arcula_csrf=good"))
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    let body = response.into_body().collect().await.unwrap().to_bytes();
    let text = String::from_utf8(body.to_vec()).unwrap();
    // A keyboard user can jump past the navigation.
    assert!(text.contains(r##"<a class="skip" href="#contenu">"##));
    assert!(text.contains(r##"<main id="contenu" tabindex="-1">"##));
    // The focus ring is drawn by the stylesheet instead of the browser default,
    // which had a 1.13:1 contrast on the dark buttons.
    assert!(text.contains(":focus-visible { outline: 3px solid var(--accent);"));
    assert!(text.contains("nav.tabs a[aria-current=\"page\"]"));
    // Inline links in lists keep a usable touch target on a phone.
    assert!(text.contains("min-height: 44px"));
    // On a phone the menu is a tab bar fixed at the bottom, the search field carries its own
    // magnifier and submits from the keyboard, and the account lives in a bubble.
    assert!(text.contains("nav.tabs { position: fixed; left: 0; right: 0; bottom: 0;"));
    assert!(!text.contains(">Chercher</button>"));
    assert!(text.contains(r#"<details class="acct""#));
    assert!(text.contains(":where(main li > a:first-child, main td > a:first-child) { display: inline-flex; align-items: center; min-height: 44px; padding: 0; }"));
    assert!(text.contains(".daynav a { min-height: 44px; }"));
    assert!(text.contains(".daynav { flex-wrap: nowrap; justify-content: space-between; gap: .5rem; }"));
    assert!(text.contains(r#"enterkeyhint="search""#));
    // The current tab is scrolled into view when the menu is wider than the screen.
    assert!(text.contains("nav.scrollLeft += tab.left - box.left"));
}

#[tokio::test]
async fn dark_mode_has_its_own_palette() {
    let store = arcula_core::Store::in_memory().unwrap();
    store.create_account("alice", None).unwrap();
    store.set_setting("storage", "sqlite").unwrap();
    let token = store.create_session("alice", 3600).unwrap();
    let app = arcula_server::router_with(store, true);
    let response = app
        .oneshot(
            Request::get("/aide")
                .header("cookie", format!("arcula_session={token}; arcula_csrf=good"))
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    let body = response.into_body().collect().await.unwrap().to_bytes();
    let text = String::from_utf8(body.to_vec()).unwrap();
    // The page must not claim a dark scheme while only the native widgets
    // follow it: the palette itself switches.
    assert!(text.contains("@media (prefers-color-scheme: dark) {"));
    assert!(text.contains("--md-surface:#15121b; --md-surface-low:#211e28;"));
        // Disabled cards used to fade their text to 2.2:1 with opacity .55.
    assert!(!text.contains("opacity: .55"));
    assert!(text.contains(".bento-card.disabled { background: var(--soft); border-style: dashed;"));
}

#[tokio::test]
async fn counts_use_french_plurals() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("arcula.db");
    let store = arcula_core::Store::open(&path).unwrap();
    store.create_account("alice", None).unwrap();
    store.set_setting("storage", "sqlite").unwrap();
    let hash = arcula_server::site::hash_password("test-password-123").unwrap();
    store.set_password("alice", &hash).unwrap();
    let key = store.create_key("alice", None).unwrap();
    let session = store.create_session("alice", 3600).unwrap();
    let app = arcula_server::router_at(store, false, path.clone());
    let (_, written) = call(
        app.clone(),
        &key,
        json!({
            "jsonrpc": "2.0", "id": 1, "method": "tools/call",
            "params": { "name": "memory_write", "arguments": {
                "space": "inbox", "title": "Café", "body": "une seule note", "tags": ["test"]
            }}
        }),
    )
    .await;
    assert_eq!(written["result"]["isError"], false);
    let cookie = format!("arcula_session={session}; arcula_csrf=good");
    let text = |route: &'static str| {
        let app = app.clone();
        let cookie = cookie.clone();
        async move {
            let response = app
                .oneshot(
                    Request::get(route)
                        .header("cookie", cookie)
                        .body(Body::empty())
                        .unwrap(),
                )
                .await
                .unwrap();
            let bytes = response.into_body().collect().await.unwrap().to_bytes();
            String::from_utf8(bytes.to_vec()).unwrap()
        }
    };
    let space = text("/app/space/inbox").await;
    assert!(space.contains("1 note active"), "{space}");
    assert!(!space.contains("1 notes actives"), "{space}");
    let home = text("/app").await;
    assert!(home.contains("<strong>1</strong><span class=\"stat-lbl\">note</span>"), "{home}");
    assert!(!home.contains("note(s)"), "{home}");
}

#[tokio::test]
async fn unknown_space_is_a_real_404() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("arcula.db");
    let store = arcula_core::Store::open(&path).unwrap();
    store.create_account("alice", None).unwrap();
    let token = store.create_session("alice", 3600).unwrap();
    let key = store.create_key("alice", None).unwrap();
    let app = arcula_server::router_at(store, false, path.clone());
    let (_, written) = call(
        app.clone(),
        &key,
        json!({
            "jsonrpc": "2.0", "id": 1, "method": "tools/call",
            "params": { "name": "memory_write", "arguments": {
                "space": "inbox", "title": "Café", "body": "note de test", "tags": ["test"]
            }}
        }),
    )
    .await;
    assert_eq!(written["result"]["isError"], false);

    let get = |url: &'static str| {
        app.clone().oneshot(
            Request::get(url)
                .header("cookie", format!("arcula_session={token}; arcula_csrf=good"))
                .body(Body::empty())
                .unwrap(),
        )
    };

    let missing = get("/app/space/inexistant").await.unwrap();
    assert_eq!(missing.status(), StatusCode::NOT_FOUND);
    let bytes = missing.into_body().collect().await.unwrap().to_bytes();
    let text = String::from_utf8(bytes.to_vec()).unwrap();
    assert!(text.contains("Espace introuvable"), "{text}");

    let known = get("/app/space/inbox").await.unwrap();
    assert_eq!(known.status(), StatusCode::OK);
}

#[tokio::test]
async fn narrow_screens_scroll_a_table_wrapper() {
    let store = arcula_core::Store::in_memory().unwrap();
    store.create_account("alice", None).unwrap();
    let token = store.create_session("alice", 3600).unwrap();
    let app = arcula_server::router_with(store, false);
    let response = app
        .oneshot(
            Request::get("/account")
                .header("cookie", format!("arcula_session={token}; arcula_csrf=good"))
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::OK);
    let body = response.into_body().collect().await.unwrap().to_bytes();
    let text = String::from_utf8(body.to_vec()).unwrap();
    // A table keeps its table semantics; scrolling happens on a wrapper.
    assert!(!text.contains("font-size: .92em; display: block"));
    assert!(text.contains(".table-wrap { max-width: 100%; overflow-x: auto; }"));
    // The real 390 px check lives in scripts/narrow-render.mjs, which renders
    // the page in Chromium instead of matching CSS substrings.
}

#[tokio::test]
async fn long_urls_wrap_and_tables_take_keyboard_focus() {
    let store = arcula_core::Store::in_memory().unwrap();
    store.create_account("alice", None).unwrap();
    let key = store.create_key("alice", Some("clé de test")).unwrap();
    // Only the history keeps a table, so it needs one revoked key.
    assert!(store.revoke_key(&key).unwrap());
    let token = store.create_session("alice", 3600).unwrap();
    let app = arcula_server::router_with(store, false);
    let response = app
        .oneshot(
            Request::get("/connexions")
                .header("cookie", format!("arcula_session={token}; arcula_csrf=good"))
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::OK);
    let body = response.into_body().collect().await.unwrap().to_bytes();
    let text = String::from_utf8(body.to_vec()).unwrap();
    // A long unbroken URL used to push a 350 px note wider than its column.
    assert!(text.contains("div.note.md { overflow-wrap: anywhere;"));
    // The scroll container itself must be reachable with Tab before its links.
    assert!(text.contains(r#"class="table-wrap" tabindex="0" role="region""#));
    // Filter chips were plain links without any visual affordance.
    assert!(text.contains(".chip { display: inline-flex;"));
}

#[tokio::test]
async fn legacy_key_login_page_is_served() {
    let store = arcula_core::Store::in_memory().unwrap();
    store.create_account("alice", None).unwrap();
    let app = arcula_server::router_with(store, false);
    let response = app
        .oneshot(Request::get("/login/key").body(Body::empty()).unwrap())
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::OK);
    let body = response.into_body().collect().await.unwrap().to_bytes();
    let text = String::from_utf8(body.to_vec()).unwrap();
    assert!(text.contains("action=\"/login/key\""));
    assert!(text.contains("name=\"key\""));
}

#[tokio::test]
async fn unlock_redirects_when_the_memory_is_not_encrypted() {
    let store = arcula_core::Store::in_memory().unwrap();
    store.create_account("alice", None).unwrap();
    let token = store.create_session("alice", 3600).unwrap();
    let app = arcula_server::router_with(store, true);
    let response = app
        .oneshot(
            Request::get("/unlock")
                .header("cookie", format!("arcula_session={token}; arcula_csrf=good"))
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::SEE_OTHER);
    assert_eq!(response.headers().get("location").unwrap(), "/app");
}

#[tokio::test]
async fn sign_in_page_hides_the_app_navigation() {
    let store = arcula_core::Store::in_memory().unwrap();
    store.create_account("alice", None).unwrap();
    let app = arcula_server::router_with(store, false);
    let response = app
        .clone()
        .oneshot(Request::get("/").body(Body::empty()).unwrap())
        .await
        .unwrap();
    let body = response.into_body().collect().await.unwrap().to_bytes();
    let text = String::from_utf8(body.to_vec()).unwrap();
    assert!(!text.contains("nav class=\"tabs\""));
    for path in ["/login/key", "/nimportequoi"] {
        let page = app
            .clone()
            .oneshot(Request::get(path).body(Body::empty()).unwrap())
            .await
            .unwrap();
        let body = page.into_body().collect().await.unwrap().to_bytes();
        let text = String::from_utf8(body.to_vec()).unwrap();
        assert!(!text.contains("nav class=\"tabs\""), "{path} shows the app navigation");
    }
}

#[tokio::test]
async fn unknown_path_is_a_styled_404() {
    let store = arcula_core::Store::in_memory().unwrap();
    let app = arcula_server::router_with(store, false);
    let response = app
        .oneshot(Request::get("/nimportequoi").body(Body::empty()).unwrap())
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::NOT_FOUND);
    let body = response.into_body().collect().await.unwrap().to_bytes();
    let text = String::from_utf8(body.to_vec()).unwrap();
    assert!(text.contains("Page introuvable"));
    assert!(text.contains("href=\"/\""));
}

#[tokio::test]
async fn legacy_key_login_forces_a_password() {
    let store = arcula_core::Store::in_memory().unwrap();
    store.create_account("alice", None).unwrap();
    let key = store.create_key("alice", None).unwrap();
    let app = arcula_server::router_with(store, false);
    let response = app
        .oneshot(
            Request::post("/login/key")
                .header("content-type", "application/x-www-form-urlencoded")
                .body(Body::from(format!("key={key}")))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::SEE_OTHER);
    assert_eq!(response.headers().get("location").unwrap(), "/set-password");
}

#[tokio::test]
async fn protected_forms_require_csrf() {
    let store = arcula_core::Store::in_memory().unwrap();
    store.create_account("alice", None).unwrap();
    let token = store.create_session("alice", 3600).unwrap();
    let app = arcula_server::router_with(store, true);
    let response = app
        .oneshot(
            Request::post("/set-password")
                .header("content-type", "application/x-www-form-urlencoded")
                .header("cookie", format!("arcula_session={token}; arcula_csrf=good"))
                .body(Body::from("password=correct-horse&confirm=correct-horse&csrf=wrong"))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::FORBIDDEN);
}

#[tokio::test]
async fn login_accepts_a_valid_totp_code() {
    let store = arcula_core::Store::in_memory().unwrap();
    store.create_account("alice", None).unwrap();
    let hash = arcula_server::site::hash_password("correct-horse")
        .expect("hash");
    store.set_password("alice", &hash).unwrap();
    let secret = "GEZDGNBVGY3TQOJQGEZDGNBVGY3TQOJQ";
    store.set_totp_secret("alice", secret).unwrap();
    store.confirm_totp("alice").unwrap();
    let app = arcula_server::router_with(store, false);
    let code = arcula_server::site::totp_code(secret, arcula_core::now()).unwrap();
    let response = app
        .oneshot(
            Request::post("/login")
                .header("content-type", "application/x-www-form-urlencoded")
                .body(Body::from(format!(
                    "account=alice&password=correct-horse&code={code}"
                )))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::SEE_OTHER);
}

#[tokio::test]
async fn invites_are_single_use_and_expire() {
    let store = arcula_core::Store::in_memory().unwrap();
    store.create_account("owner", None).unwrap();
    let token = store.create_invite("owner", 3600).unwrap();
    assert!(store.consume_invite(&token, "alice").unwrap());
    assert!(!store.consume_invite(&token, "bob").unwrap());
    let expired = store.create_invite("owner", -1).unwrap();
    assert!(!store.consume_invite(&expired, "carol").unwrap());
    assert_eq!(store.list_invites().unwrap().len(), 2);
}

#[tokio::test]
async fn join_creates_an_account_with_a_password() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("arcula.db");
    let store = arcula_core::Store::open(&path).unwrap();
    store.create_account("owner", None).unwrap();
    let token = store.create_invite("owner", 3600).unwrap();
    let app = arcula_server::router_with(store, false);
    let response = app
        .oneshot(
            Request::post("/join")
                .header("content-type", "application/x-www-form-urlencoded")
                .body(Body::from(format!(
                    "token={token}&account=alice&password=correct-horse&confirm=correct-horse"
                )))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::SEE_OTHER);
    let reopened = arcula_core::Store::open(&path).unwrap();
    assert!(reopened.password_hash("alice").unwrap().is_some());
    assert!(!reopened.consume_invite(&token, "alice").unwrap());
}

#[tokio::test]
async fn accounts_have_separate_memory_databases() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("arcula.db");
    let store = arcula_core::Store::open(&path).unwrap();
    store.create_account("alice", None).unwrap();
    store.create_account("bob", None).unwrap();
    let alice = store.create_key("alice", None).unwrap();
    let bob = store.create_key("bob", None).unwrap();
    let app = arcula_server::router_at(store, false, path.clone());

    let (_, written) = call(
        app.clone(),
        &bob,
        json!({
            "jsonrpc": "2.0", "id": 1, "method": "tools/call",
            "params": { "name": "memory_write", "arguments": { "space": "inbox", "title": "Bob", "body": "secret de bob" }}
        }),
    )
    .await;
    let text: Value =
        serde_json::from_str(written["result"]["content"][0]["text"].as_str().unwrap()).unwrap();
    let bob_note = text["note"]["id"].as_str().unwrap().to_string();

    let (_, searched) = call(
        app.clone(),
        &alice,
        json!({
            "jsonrpc": "2.0", "id": 2, "method": "tools/call",
            "params": { "name": "memory_search", "arguments": { "query": "secret" }}
        }),
    )
    .await;
    let hits: Value =
        serde_json::from_str(searched["result"]["content"][0]["text"].as_str().unwrap()).unwrap();
    assert_eq!(hits["count"], 0, "alice must not see the notes of bob");

    let (_, read) = call(
        app.clone(),
        &alice,
        json!({
            "jsonrpc": "2.0", "id": 3, "method": "tools/call",
            "params": { "name": "memory_read", "arguments": { "space": "inbox", "note_id": bob_note }}
        }),
    )
    .await;
    assert_eq!(read["result"]["isError"], true);

    assert!(dir.path().join("accounts/alice/arcula.db").exists());
    assert!(dir.path().join("accounts/bob/arcula.db").exists());
    let alice_db = arcula_core::Store::open(dir.path().join("accounts/alice/arcula.db")).unwrap();
    assert!(alice_db.events().unwrap().is_empty());
}

#[tokio::test]
async fn base_add_is_idempotent() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("arcula.db");
    let store = arcula_core::Store::open(&path).unwrap();
    store.create_account("alice", None).unwrap();
    let key = store.create_key("alice", None).unwrap();
    let mut store = store;
    store
        .append(
            "alice",
            "sante",
            arcula_core::EventKind::BaseImported,
            "test",
            json!({
                "id": "b1",
                "name": "Signes",
                "columns": [
                    { "name": "date", "kind": "date", "required": true },
                    { "name": "signe", "kind": "text", "required": true },
                    { "name": "intensite", "kind": "number", "required": false }
                ],
                "rows": [],
                "created_at": 1796400000
            }),
        )
        .unwrap();
    let app = arcula_server::router_at(store, false, path.clone());

    // A base written by an old journal (a whole snapshot) takes rows through base_add.
    let add = |id: i64| {
        let app = app.clone();
        let key = key.clone();
        async move {
            call(
                app,
                &key,
                json!({
                    "jsonrpc": "2.0", "id": id, "method": "tools/call",
                    "params": { "name": "base_add", "arguments": {
                        "base": "b1",
                        "rows": [{
                            "values": { "date": "2026-12-05", "signe": "toux", "intensite": 3 },
                            "origin": ["essai", "1"]
                        }]
                    }}
                }),
            )
            .await
        }
    };

    let (_, first) = add(1).await;
    assert_eq!(first["result"]["isError"], false, "{first}");
    assert!(first.to_string().contains("created"));
    let (_, second) = add(2).await;
    assert!(second.to_string().contains("replayed"));

    let account_db = dir.path().join("accounts/alice/arcula.db");
    let store = arcula_core::Store::open(&account_db).unwrap();
    let state = store.state().unwrap();
    let base = state.bases.values().next().unwrap();
    assert_eq!(base.rows.len(), 1);
}
#[tokio::test]
async fn an_old_session_gets_a_csrf_cookie_and_can_submit() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("arcula.db");
    let store = arcula_core::Store::open(&path).unwrap();
    store.create_account("alice", None).unwrap();
    let session = store.create_session("alice", 3600).unwrap();
    let app = arcula_server::router_at(store, false, path.clone());

    let page = app
        .clone()
        .oneshot(
            Request::get("/setup")
                .header("cookie", format!("arcula_session={session}"))
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(page.status(), StatusCode::OK);
    let cookies: Vec<String> = page
        .headers()
        .get_all("set-cookie")
        .iter()
        .filter_map(|value| value.to_str().ok())
        .map(str::to_string)
        .collect();
    let csrf_cookie = cookies
        .iter()
        .find(|cookie| cookie.starts_with("arcula_csrf="))
        .expect("csrf cookie is set on an old session");
    let csrf = csrf_cookie
        .trim_start_matches("arcula_csrf=")
        .split(';')
        .next()
        .unwrap()
        .to_string();

    let submitted = app
        .oneshot(
            Request::post("/setup")
                .header("content-type", "application/x-www-form-urlencoded")
                .header(
                    "cookie",
                    format!("arcula_session={session}; arcula_csrf={csrf}"),
                )
                .body(Body::from(format!("storage=sqlite&csrf={csrf}")))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(submitted.status(), StatusCode::SEE_OTHER);
    assert_eq!(submitted.headers().get("location").unwrap(), "/import");
}

#[tokio::test]
async fn sqlcipher_setup_asks_for_four_recovery_characters() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("arcula.db");
    let store = arcula_core::Store::open(&path).unwrap();
    store.create_account("alice", None).unwrap();
    let session = store.create_session("alice", 3600).unwrap();
    let app = arcula_server::router_at(store, false, path);

    let csrf = "csrf-setup";
    let cookie = format!("arcula_session={session}; arcula_csrf={csrf}");
    let response = app
        .clone()
        .oneshot(
            Request::post("/setup")
                .header("content-type", "application/x-www-form-urlencoded")
                .header("cookie", &cookie)
                .body(Body::from(format!(
                    "storage=sqlcipher&passphrase=correct horse battery&confirm=correct horse battery&accept=yes&csrf={csrf}"
                )))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::OK);
    let bytes = response.into_body().collect().await.unwrap().to_bytes();
    let html = String::from_utf8(bytes.to_vec()).unwrap();
    assert!(html.contains("<mark>"), "challenge characters are marked");
    let marked: Vec<char> = html
        .split("<mark>")
        .skip(1)
        .filter_map(|part| part.chars().next())
        .collect();
    assert_eq!(marked.len(), 4);
    assert!(dir.path().join("accounts/alice/keyring.json").exists());

    let unlock = app
        .clone()
        .oneshot(
            Request::get("/unlock")
                .header("cookie", &cookie)
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(unlock.status(), StatusCode::OK);
    let unlock_html = String::from_utf8(
        unlock
            .into_body()
            .collect()
            .await
            .unwrap()
            .to_bytes()
            .to_vec(),
    )
    .unwrap();
    assert!(unlock_html.contains("name=\"secret\""));

    let wrong = app
        .clone()
        .oneshot(
            Request::post("/setup/recovery-ack")
                .header("content-type", "application/x-www-form-urlencoded")
                .header("cookie", &cookie)
                .body(Body::from(format!(
                    "c1=Z&c2=Z&c3=Z&c4=Z&ack=yes&csrf={csrf}"
                )))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(wrong.status(), StatusCode::BAD_REQUEST);

    let accepted = app
        .clone()
        .oneshot(
            Request::post("/setup/recovery-ack")
                .header("content-type", "application/x-www-form-urlencoded")
                .header("cookie", &cookie)
                .body(Body::from(format!(
                    "c1={}&c2={}&c3={}&c4={}&ack=yes&next=/import&csrf={csrf}",
                    marked[0], marked[1], marked[2], marked[3]
                )))
                .unwrap(),
        )
        .await
        .unwrap();
    let accepted_status = accepted.status();
    let accepted_location = accepted.headers().get("location").cloned();
    let accepted_body = accepted.into_body().collect().await.unwrap().to_bytes();
    assert_eq!(accepted_status, StatusCode::SEE_OTHER, "body: {}", String::from_utf8_lossy(&accepted_body));
    assert_eq!(accepted_location.unwrap(), "/import");

    let header = std::fs::read(dir.path().join("accounts/alice/arcula.db")).unwrap();
    assert_ne!(&header[..15], b"SQLite format 3");

    // The storage page reads the account database, not the auth database.
    let storage = app
        .oneshot(
            Request::get("/storage")
                .header("cookie", &cookie)
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(storage.status(), StatusCode::OK);
    let bytes = storage.into_body().collect().await.unwrap().to_bytes();
    let html = String::from_utf8(bytes.to_vec()).unwrap();
    assert!(html.contains("Repasser en base en clair"));
    assert!(html.contains("Clé de récupération"));
}

#[tokio::test]
async fn missing_dashboard_base_and_note_render_the_shared_error_page() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("arcula.db");
    let store = arcula_core::Store::open(&path).unwrap();
    store.create_account("alice", None).unwrap();
    let session = store.create_session("alice", 3600).unwrap();
    let app = arcula_server::router_at(store, false, path.clone());
    let cookie = format!("arcula_session={session}; arcula_csrf=csrf3");

    let setup = app
        .clone()
        .oneshot(
            Request::post("/setup")
                .header("content-type", "application/x-www-form-urlencoded")
                .header("cookie", &cookie)
                .body(Body::from("storage=sqlite&csrf=csrf3"))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(setup.status(), StatusCode::SEE_OTHER);

    for (accept, lang, route, heading, detail, back_url, backlink) in [
        ("en-GB", "en", "/app/dashboard/example/absent", "Dashboard not found", "This dashboard does not exist or has been retired.", "/app/dashboards", "Back to dashboards"),
        ("en-GB", "en", "/app/base/example/absent", "Table not found", "This table does not exist or has been retired.", "/app/bases", "Back to tables"),
        ("fr-FR", "fr", "/app/dashboard/example/absent", "Tableau de bord introuvable", "Ce tableau de bord n'existe pas ou a été retiré.", "/app/dashboards", "Retour aux tableaux de bord"),
        ("fr-FR", "fr", "/app/base/example/absent", "Base introuvable", "Cette base n'existe pas ou a été retirée.", "/app/bases", "Retour aux bases"),
    ] {
        let response = app
            .clone()
            .oneshot(
                Request::get(route)
                    .header("cookie", &cookie)
                    .header("accept-language", accept)
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(response.status(), StatusCode::NOT_FOUND, "{accept} {route}");
        assert_eq!(response.headers().get("content-language").and_then(|value| value.to_str().ok()), Some(lang), "{accept} {route}");
        let bytes = response.into_body().collect().await.unwrap().to_bytes();
        let html = String::from_utf8(bytes.to_vec()).unwrap();
        assert!(html.contains(&format!("<html lang=\"{lang}\"")), "{accept} {route}: wrong document language");
        assert!(html.contains(&format!("<title>{heading}")), "{accept} {route}: wrong title");
        assert!(html.contains(&format!("<h1>{heading}</h1>")), "{accept} {route}: wrong heading");
        assert!(html.contains(detail), "{accept} {route}: wrong explanation");
        assert!(html.contains(&format!("<a href=\"{back_url}\">{backlink}</a>")), "{accept} {route}: wrong back link");
    }

    let response = app
        .oneshot(
            Request::get("/app/note/example/absent")
                .header("cookie", &cookie)
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::NOT_FOUND);
    let bytes = response.into_body().collect().await.unwrap().to_bytes();
    let html = String::from_utf8(bytes.to_vec()).unwrap();
    assert!(html.contains("<nav class=\"tabs\" aria-label=\"Menu principal\">"));
    assert!(html.contains("Note introuvable"));
    assert!(html.contains("Retour à la mémoire"));
}

#[tokio::test]
async fn corrupt_dashboard_does_not_break_the_whole_memory() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("arcula.db");
    let store = arcula_core::Store::open(&path).unwrap();
    store.create_account("alice", None).unwrap();
    let token = store.create_session("alice", 3600).unwrap();

    // Fill the account memory with a healthy space, a healthy dashboard and one
    // dashboard whose payload no longer decodes. Appending keeps the hash chain.
    let account_path = dir.path().join("accounts/alice/arcula.db");
    std::fs::create_dir_all(account_path.parent().unwrap()).unwrap();
    let mut memory = arcula_core::Store::open(&account_path).unwrap();
    memory
        .append(
            "alice",
            "maison",
            arcula_core::EventKind::NoteCreated,
            "test",
            json!({ "note_id": "note-ok", "title": "Note saine", "body": "contenu" }),
        )
        .unwrap();
    memory
        .append(
            "alice",
            "maison",
            arcula_core::EventKind::DashboardImported,
            "test",
            json!({ "id": "dash-ok", "title": "Tableau sain", "definition": { "cards": [] } }),
        )
        .unwrap();
    memory
        .append(
            "alice",
            "maison",
            arcula_core::EventKind::DashboardImported,
            "test",
            json!({ "id": "dash-bad" }),
        )
        .unwrap();
    drop(memory);

    let app = arcula_server::router_at(store, false, path.clone());
    let get = |url: &str| {
        app.clone().oneshot(
            Request::get(url)
                .header("cookie", format!("arcula_session={token}; arcula_csrf=good"))
                .body(Body::empty())
                .unwrap(),
        )
    };

    let space = get("/app/space/maison").await.unwrap();
    assert_eq!(space.status(), StatusCode::OK, "the healthy space must load");
    let home = get("/app").await.unwrap();
    let home_status = home.status();
    assert!(
        home_status.is_success() || home_status.is_redirection(),
        "the spaces list must load, got {home_status}"
    );

    let good = get("/app/dashboard/maison/dash-ok").await.unwrap();
    assert_eq!(good.status(), StatusCode::OK, "a healthy dashboard must load");
    let good_body = good.into_body().collect().await.unwrap().to_bytes();
    assert!(String::from_utf8_lossy(&good_body).contains("Tableau sain"));

    let bad = get("/app/dashboard/maison/dash-bad").await.unwrap();
    let bad_status = bad.status();
    let bad_body = bad.into_body().collect().await.unwrap().to_bytes();
    let bad_text = String::from_utf8_lossy(&bad_body);
    assert!(!bad_text.contains("store unavailable"), "no raw English JSON error");
    assert!(bad_text.contains("<!doctype html>"), "the error is a full page");
    assert!(bad_text.contains("nav class=\"tabs\""), "the error keeps the shell");
    assert!(bad_status.is_client_error() || bad_status.is_server_error(), "status {bad_status}");
    assert_eq!(bad_status, StatusCode::INTERNAL_SERVER_ERROR);
}

#[tokio::test]
async fn account_identity_checks_the_current_password_and_updates() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("arcula.db");
    let store = arcula_core::Store::open(&path).unwrap();
    store.create_account("alice", Some("old@example.test")).unwrap();
    let old_hash = arcula_server::site::hash_password("old-password-123").unwrap();
    store.set_password("alice", &old_hash).unwrap();
    let first = store.create_session("alice", 3600).unwrap();
    let second = store.create_session("alice", 3600).unwrap();
    let app = arcula_server::router_at(store, false, path.clone());
    let cookie = format!("arcula_session={first}; arcula_csrf=csrf1");
    let post = |url: &'static str, body: String| {
        app.clone().oneshot(
            Request::post(url)
                .header("content-type", "application/x-www-form-urlencoded")
                .header("cookie", &cookie)
                .body(Body::from(body))
                .unwrap(),
        )
    };

    let page = app
        .clone()
        .oneshot(
            Request::get("/account")
                .header("cookie", &cookie)
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(page.status(), StatusCode::OK);
    let html = String::from_utf8(
        page.into_body().collect().await.unwrap().to_bytes().to_vec(),
    )
    .unwrap();
    assert!(html.contains("Identité"));
    assert!(html.contains("old@example.test"));
    assert!(html.contains("/account/email"));
    assert!(html.contains("/account/password"));

    let wrong = post(
        "/account/email",
        "csrf=csrf1&password=wrong&email=new@example.test".to_string(),
    )
    .await
    .unwrap();
    assert_eq!(wrong.status(), StatusCode::BAD_REQUEST);

    let changed = post(
        "/account/email",
        "csrf=csrf1&password=old-password-123&email=new@example.test".to_string(),
    )
    .await
    .unwrap();
    assert_eq!(changed.status(), StatusCode::SEE_OTHER);
    assert_eq!(changed.headers().get("location").unwrap(), "/account");
    let flash = changed
        .headers()
        .get("set-cookie")
        .unwrap()
        .to_str()
        .unwrap()
        .to_string();
    assert!(flash.contains("arcula_flash=email"), "{flash}");
    let store = arcula_core::Store::open(&path).unwrap();
    assert_eq!(
        store.account_email("alice").unwrap().as_deref(),
        Some("new@example.test")
    );

    let invalid = post(
        "/account/email",
        "csrf=csrf1&password=old-password-123&email=pas-une-adresse".to_string(),
    )
    .await
    .unwrap();
    assert_eq!(invalid.status(), StatusCode::BAD_REQUEST);

    let wrong_current = post(
        "/account/password",
        "csrf=csrf1&current=wrong&new=new-password-456&confirm=new-password-456".to_string(),
    )
    .await
    .unwrap();
    assert_eq!(wrong_current.status(), StatusCode::BAD_REQUEST);

    let changed = post(
        "/account/password",
        "csrf=csrf1&current=old-password-123&new=new-password-456&confirm=new-password-456"
            .to_string(),
    )
    .await
    .unwrap();
    assert_eq!(changed.status(), StatusCode::SEE_OTHER);
    assert_eq!(changed.headers().get("location").unwrap(), "/account");
    let flash = changed
        .headers()
        .get("set-cookie")
        .unwrap()
        .to_str()
        .unwrap()
        .to_string();
    assert!(flash.contains("arcula_flash=password"), "{flash}");

    let store = arcula_core::Store::open(&path).unwrap();
    assert_eq!(store.account_for_session(&second).unwrap(), None);
    assert_eq!(
        store.account_for_session(&first).unwrap().as_deref(),
        Some("alice")
    );

    let old_login = app
        .clone()
        .oneshot(
            Request::post("/login")
                .header("content-type", "application/x-www-form-urlencoded")
                .body(Body::from("account=alice&password=old-password-123"))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(old_login.status(), StatusCode::BAD_REQUEST);
    let new_login = app
        .oneshot(
            Request::post("/login")
                .header("content-type", "application/x-www-form-urlencoded")
                .body(Body::from("account=alice&password=new-password-456"))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(new_login.status(), StatusCode::SEE_OTHER);
}

#[tokio::test]
async fn sqlcipher_switch_leaves_no_plaintext_copy() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("arcula.db");
    let store = arcula_core::Store::open(&path).unwrap();
    store.create_account("alice", None).unwrap();
    let session = store.create_session("alice", 3600).unwrap();
    let app = arcula_server::router_at(store, false, path);
    let cookie = format!("arcula_session={session}; arcula_csrf=csrf9");

    let response = app
        .oneshot(
            Request::post("/setup")
                .header("content-type", "application/x-www-form-urlencoded")
                .header("cookie", &cookie)
                .body(Body::from(
                    "storage=sqlcipher&passphrase=correct horse battery&confirm=correct horse battery&accept=yes&csrf=csrf9",
                ))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::OK);

    let account_dir = dir.path().join("accounts/alice");
    let mut files = Vec::new();
    for entry in std::fs::read_dir(&account_dir).unwrap() {
        let entry = entry.unwrap();
        if entry.path().is_file() {
            files.push(entry.file_name().to_string_lossy().into_owned());
        }
    }
    assert!(
        !files.contains(&"arcula.db.plain-backup".to_string()),
        "the plaintext copy survives the switch: {files:?}"
    );
    for name in &files {
        if name == "arcula.db" {
            let header = std::fs::read(account_dir.join(name)).unwrap();
            assert_ne!(
                &header[..15],
                b"SQLite format 3",
                "the account database is still plaintext"
            );
        } else {
            assert_eq!(name, "keyring.json", "unexpected file after the switch: {name}");
        }
    }
}

#[tokio::test]
async fn memory_key_does_not_open_the_web_account() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("arcula.db");
    let store = arcula_core::Store::open(&path).unwrap();
    store.create_account("alice", None).unwrap();
    let (key, _) = store
        .create_key_full("alice", "assistant", "memory", None, None)
        .unwrap();
    let app = arcula_server::router_at(store, false, path);

    for route in ["/account", "/storage", "/set-password"] {
        let login = app
            .clone()
            .oneshot(
                Request::post("/login/key")
                    .header("content-type", "application/x-www-form-urlencoded")
                    .body(Body::from(format!("key={key}")))
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(
            login.status(),
            StatusCode::BAD_REQUEST,
            "a memory key must not open a web session ({route})"
        );
        let cookies: Vec<String> = login
            .headers()
            .get_all("set-cookie")
            .iter()
            .filter_map(|value| value.to_str().ok())
            .map(str::to_string)
            .collect();
        assert!(
            !cookies.iter().any(|cookie| cookie.starts_with("arcula_session=")),
            "no session cookie for a memory key ({route})"
        );
        let page = app
            .clone()
            .oneshot(Request::get(route).body(Body::empty()).unwrap())
            .await
            .unwrap();
        assert_eq!(page.status(), StatusCode::SEE_OTHER, "route {route}");
        assert_eq!(page.headers().get("location").unwrap(), "/", "route {route}");
    }
}

#[tokio::test]
async fn changing_an_existing_password_requires_the_current_one() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("arcula.db");
    let store = arcula_core::Store::open(&path).unwrap();
    store.create_account("alice", None).unwrap();
    let old = arcula_server::site::hash_password("old-password-123").unwrap();
    store.set_password("alice", &old).unwrap();
    let session = store.create_session("alice", 3600).unwrap();
    let app = arcula_server::router_at(store, false, path.clone());
    let cookie = format!("arcula_session={session}; arcula_csrf=csrf5");
    let post = |body: String| {
        app.clone().oneshot(
            Request::post("/set-password")
                .header("content-type", "application/x-www-form-urlencoded")
                .header("cookie", &cookie)
                .body(Body::from(body))
                .unwrap(),
        )
    };

    let without_old = post(
        "csrf=csrf5&password=new-password-456&confirm=new-password-456".to_string(),
    )
    .await
    .unwrap();
    assert_eq!(
        without_old.status(),
        StatusCode::BAD_REQUEST,
        "the old password must be required"
    );

    let wrong = post(
        "csrf=csrf5&current=wrong&password=new-password-456&confirm=new-password-456".to_string(),
    )
    .await
    .unwrap();
    assert_eq!(wrong.status(), StatusCode::BAD_REQUEST);

    let accepted = post(
        "csrf=csrf5&current=old-password-123&password=new-password-456&confirm=new-password-456"
            .to_string(),
    )
    .await
    .unwrap();
    assert_eq!(accepted.status(), StatusCode::SEE_OTHER, "back to the account page");

    let old_login = app
        .clone()
        .oneshot(
            Request::post("/login")
                .header("content-type", "application/x-www-form-urlencoded")
                .body(Body::from("account=alice&password=old-password-123"))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(old_login.status(), StatusCode::BAD_REQUEST);
    let new_login = app
        .oneshot(
            Request::post("/login")
                .header("content-type", "application/x-www-form-urlencoded")
                .body(Body::from("account=alice&password=new-password-456"))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(new_login.status(), StatusCode::SEE_OTHER);
}

#[tokio::test]
async fn setup_keeps_the_current_storage_and_a_saved_link_shows_nothing() {
    let store = arcula_core::Store::in_memory().unwrap();
    store.create_account("alice", None).unwrap();
    store.set_setting("storage", "sqlite").unwrap();
    let token = store.create_session("alice", 3600).unwrap();
    let app = arcula_server::router_with(store, false);
    let cookie = format!("arcula_session={token}; arcula_csrf=good");

    let setup = app
        .clone()
        .oneshot(
            Request::get("/setup")
                .header("cookie", &cookie)
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(setup.status(), StatusCode::OK);
    let html = String::from_utf8(
        setup.into_body().collect().await.unwrap().to_bytes().to_vec(),
    )
    .unwrap();
    // The storage in use is shown as selected instead of leaving both radios
    // unchecked.
    assert!(html.contains(r#"name="storage" value="sqlite" checked"#), "{html}");
    assert!(!html.contains(r#"name="storage" value="sqlcipher" checked"#), "{html}");

    // Submitting the page without picking a storage is a no-op, not a 400.
    let unchanged = app
        .clone()
        .oneshot(
            Request::post("/setup")
                .header("content-type", "application/x-www-form-urlencoded")
                .header("cookie", &cookie)
                .body(Body::from("csrf=good&storage="))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(unchanged.status(), StatusCode::SEE_OTHER);

    // A crafted link cannot claim a password change.
    let forged = app
        .oneshot(
            Request::get("/account?saved=password")
                .header("cookie", &cookie)
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    let html = String::from_utf8(
        forged.into_body().collect().await.unwrap().to_bytes().to_vec(),
    )
    .unwrap();
    assert!(!html.contains("Mot de passe changé"), "{html}");
}

fn public_peer(app: axum::Router) -> axum::Router {
    app.layer(axum::Extension(ConnectInfo(SocketAddr::from(([203, 0, 113, 7], 4242)))))
}

async fn issuer_for(app: axum::Router, headers: Vec<(&str, &str)>) -> String {
    let mut request = Request::get("/.well-known/oauth-authorization-server");
    for (name, value) in headers {
        request = request.header(name, value);
    }
    let response = app
        .oneshot(request.body(Body::empty()).unwrap())
        .await
        .unwrap();
    let bytes = response.into_body().collect().await.unwrap().to_bytes();
    let value: Value = serde_json::from_slice(&bytes).unwrap();
    value["issuer"].as_str().unwrap().to_string()
}

#[tokio::test]
async fn security_headers_are_sent_on_every_route() {
    let store = arcula_core::Store::in_memory().unwrap();
    store.create_account("alice", None).unwrap();
    let app = local(arcula_server::router(store));
    let paths = [
        ("/", StatusCode::OK),
        ("/aide", StatusCode::OK),
        ("/login/key", StatusCode::OK),
        ("/.well-known/oauth-authorization-server", StatusCode::OK),
        ("/introuvable", StatusCode::NOT_FOUND),
    ];
    for (path, expected) in paths {
        let response = app
            .clone()
            .oneshot(Request::get(path).body(Body::empty()).unwrap())
            .await
            .unwrap();
        assert_eq!(response.status(), expected, "{path}");
        let headers = response.headers();
        let hsts = headers
            .get("strict-transport-security")
            .expect("hsts")
            .to_str()
            .unwrap();
        assert!(hsts.contains("max-age=31536000"), "{path}: {hsts}");
        assert!(hsts.contains("includeSubDomains"), "{path}: {hsts}");
        let csp = headers
            .get("content-security-policy")
            .expect("csp")
            .to_str()
            .unwrap();
        assert!(csp.contains("frame-ancestors 'none'"), "{path}: {csp}");
        assert!(csp.contains("script-src 'nonce-"), "{path}: {csp}");
        assert!(csp.contains("font-src 'self'"), "{path}: {csp}");
        assert!(!csp.contains("script-src 'unsafe-inline'"), "{path}: {csp}");
        assert_eq!(
            headers.get("x-content-type-options").unwrap(),
            "nosniff",
            "{path}"
        );
        assert_eq!(
            headers.get("referrer-policy").unwrap(),
            "strict-origin-when-cross-origin",
            "{path}"
        );
        assert_eq!(headers.get("x-frame-options").unwrap(), "DENY", "{path}");
        assert_eq!(headers.get("cache-control").unwrap(), "no-store", "{path}");
    }
    // A refused /mcp answer carries the same headers.
    let response = app
        .oneshot(
            Request::post("/mcp")
                .header("content-type", "application/json")
                .body(Body::from("{}"))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::UNAUTHORIZED);
    let csp = response
        .headers()
        .get("content-security-policy")
        .unwrap()
        .to_str()
        .unwrap();
    assert!(csp.contains("script-src 'nonce-"));
}

#[tokio::test]
async fn inline_scripts_get_the_csp_nonce() {
    let store = arcula_core::Store::in_memory().unwrap();
    let app = local(arcula_server::router(store));
    let response = app
        .oneshot(Request::get("/aide").body(Body::empty()).unwrap())
        .await
        .unwrap();
    let csp = response
        .headers()
        .get("content-security-policy")
        .unwrap()
        .to_str()
        .unwrap()
        .to_string();
    let nonce = csp.split("'nonce-").nth(1).unwrap().split('\'').next().unwrap();
    let bytes = response.into_body().collect().await.unwrap().to_bytes();
    let html = String::from_utf8(bytes.to_vec()).unwrap();
    assert_eq!(html.matches("<script>").count(), 0, "un script sans nonce");
    assert!(
        html.contains(&format!("<script nonce=\"{nonce}\">")),
        "le script inline doit porter le nonce de la CSP"
    );
}

#[tokio::test]
async fn plain_http_from_a_public_address_is_refused() {
    let store = arcula_core::Store::in_memory().unwrap();
    let app = public_peer(arcula_server::router(store));
    let refused = app
        .clone()
        .oneshot(Request::get("/healthz").body(Body::empty()).unwrap())
        .await
        .unwrap();
    assert_eq!(refused.status(), StatusCode::FORBIDDEN);
    // The same address over an https proxy signal keeps working.
    let served = app
        .oneshot(
            Request::get("/healthz")
                .header(
                    "cf-visitor",
                    r#"{"same_ip":false,"proto":"https","forwarded":"for=203.0.113.7"}"#,
                )
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(served.status(), StatusCode::OK);
}

#[tokio::test]
async fn generated_urls_are_https_outside_local_access() {
    // Direct local peer without a proxy header: plain http stays.
    let issuer = issuer_for(
        local(arcula_server::router(arcula_core::Store::in_memory().unwrap())),
        vec![],
    )
    .await;
    assert!(issuer.starts_with("http://"), "{issuer}");
    // Behind a proxy whose own hop is plain http: https anyway.
    let issuer = issuer_for(
        local(arcula_server::router(arcula_core::Store::in_memory().unwrap())),
        vec![("x-forwarded-proto", "http")],
    )
    .await;
    assert!(issuer.starts_with("https://"), "{issuer}");
    // Cloudflare and https proxy signals.
    let issuer = issuer_for(
        local(arcula_server::router(arcula_core::Store::in_memory().unwrap())),
        vec![("cf-visitor", r#"{"proto":"https"}"#)],
    )
    .await;
    assert!(issuer.starts_with("https://"), "{issuer}");
    let issuer = issuer_for(
        local(arcula_server::router(arcula_core::Store::in_memory().unwrap())),
        vec![("x-forwarded-proto", "https")],
    )
    .await;
    assert!(issuer.starts_with("https://"), "{issuer}");
    // A public instance never hands out a plain-http address.
    let issuer = issuer_for(
        local(arcula_server::router_with(
            arcula_core::Store::in_memory().unwrap(),
            true,
        )),
        vec![],
    )
    .await;
    assert!(issuer.starts_with("https://"), "{issuer}");
}

#[tokio::test]
async fn csrf_cookie_is_secure_on_a_public_instance() {
    let store = arcula_core::Store::in_memory().unwrap();
    store.create_account("alice", None).unwrap();
    let app = local(arcula_server::router_with(store, true));
    let response = app
        .oneshot(Request::get("/aide").body(Body::empty()).unwrap())
        .await
        .unwrap();
    let cookies: Vec<String> = response
        .headers()
        .get_all("set-cookie")
        .iter()
        .map(|value| value.to_str().unwrap().to_string())
        .collect();
    let csrf = cookies
        .iter()
        .find(|cookie| cookie.starts_with("arcula_csrf="))
        .expect("cookie csrf présent");
    assert!(csrf.contains("Secure"), "{csrf}");
    assert!(csrf.contains("SameSite=Lax"), "{csrf}");
    assert!(csrf.contains("Max-Age="), "{csrf}");
    assert!(
        !csrf.contains("HttpOnly"),
        "le cookie CSRF reste lisible par les pages (double-submit) : {csrf}"
    );
    // Local instance: no Secure flag, so plain-http local use keeps working.
    let app = local(arcula_server::router(arcula_core::Store::in_memory().unwrap()));
    let response = app
        .oneshot(Request::get("/aide").body(Body::empty()).unwrap())
        .await
        .unwrap();
    let cookies: Vec<String> = response
        .headers()
        .get_all("set-cookie")
        .iter()
        .map(|value| value.to_str().unwrap().to_string())
        .collect();
    let csrf = cookies
        .iter()
        .find(|cookie| cookie.starts_with("arcula_csrf="))
        .expect("cookie csrf présent");
    assert!(!csrf.contains("Secure"), "{csrf}");
}

async fn write_note(app: axum::Router, key: &str, space: &str) -> bool {
    let (_, reply) = call(
        app,
        key,
        json!({
            "jsonrpc": "2.0", "id": 9, "method": "tools/call",
            "params": { "name": "memory_write", "arguments": {
                "space": space, "title": "Essai", "body": "contenu fictif"
            }}
        }),
    )
    .await;
    reply["result"]["isError"] != json!(true) && reply.get("error").is_none()
}

#[tokio::test]
async fn key_form_creates_a_memory_key_limited_to_given_spaces() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("arcula.db");
    let store = arcula_core::Store::open(&path).unwrap();
    store.create_account("alice", None).unwrap();
    store
        .create_key_full("alice", "initiale", "admin", None, None)
        .unwrap();
    let token = store.create_session("alice", 3600).unwrap();
    let app = arcula_server::router_at(store, false, path.clone());
    let cookie = format!("arcula_session={token}; arcula_csrf=csrf1");

    let create = |fields: &str| {
        let request = Request::post("/account/keys")
            .header("content-type", "application/x-www-form-urlencoded")
            .header("cookie", &cookie)
            .body(Body::from(format!("csrf=csrf1&{fields}")))
            .unwrap();
        app.clone().oneshot(request)
    };

    // Refused: an administration key cannot be narrowed, and a malformed space is rejected.
    let admin = create("name=x&scope=admin&spaces=reunions").await.unwrap();
    assert_eq!(admin.status(), StatusCode::BAD_REQUEST);
    let bad = create("name=x&scope=memory&spaces=a%20b%3Aread").await.unwrap();
    assert_eq!(bad.status(), StatusCode::BAD_REQUEST);

    let created = create("name=reunions&scope=memory&expiry=90&spaces=reunions").await.unwrap();
    assert_eq!(created.status(), StatusCode::OK);
    let html = String::from_utf8(
        created.into_body().collect().await.unwrap().to_bytes().to_vec(),
    )
    .unwrap();
    let start = html.find("ark_").expect("the new key is shown once");
    let key: String = html[start..].chars().take_while(|c| c.is_ascii_alphanumeric() || *c == '_').collect();

    // The key writes in its space and nowhere else.
    assert!(write_note(app.clone(), &key, "reunions").await);
    assert!(!write_note(app.clone(), &key, "inbox").await);

    // It carries an expiry about 90 days out and no administration power.
    let reopened = arcula_core::Store::open(&path).unwrap();
    let auth = reopened.account_for_key(&key).unwrap().unwrap();
    assert_eq!(auth.scope, arcula_core::KeyScope::Memory);
    let days = (auth.expires_at.unwrap() - arcula_core::now()) / 86400;
    assert!((89..=90).contains(&days), "expiry in days: {days}");
    for route in ["/account", "/storage", "/set-password"] {
        let login = app
            .clone()
            .oneshot(
                Request::post("/login/key")
                    .header("content-type", "application/x-www-form-urlencoded")
                    .body(Body::from(format!("key={key}")))
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(login.status(), StatusCode::BAD_REQUEST, "{route}");
    }
}

// ---------------------------------------------------------------------------
// health_ingest, health_ingest_notes and anomalies: parity with the reference server.
// Every value is fictitious.
// ---------------------------------------------------------------------------

const DAILY_BASE: &str = "Sant\u{e9} quotidienne";
const VIEW_BASE: &str = "Sant\u{e9} quotidienne (priorit\u{e9})";
const ACTIVITIES_BASE: &str = "Activit\u{e9}s";
const ACTIVITIES_VIEW_BASE: &str = "Activit\u{e9}s (priorit\u{e9})";

struct Health {
    app: axum::Router,
    dir: std::path::PathBuf,
    admin: String,
    store: arcula_core::Store,
}

async fn tool(app: &axum::Router, key: &str, name: &str, args: Value) -> (bool, Value) {
    let (_, reply) = call(
        app.clone(),
        key,
        json!({
            "jsonrpc": "2.0", "id": 1, "method": "tools/call",
            "params": { "name": name, "arguments": args }
        }),
    )
    .await;
    let text = reply["result"]["content"][0]["text"].as_str().expect("réponse d'outil");
    (
        reply["result"]["isError"] == json!(true),
        serde_json::from_str(text).unwrap_or(Value::Null),
    )
}

/// An instance with two accounts, a space "health" and a space "other" for alice.
async fn health_setup() -> Health {
    let (dir, guard) = scratch::scratch();
    let path = dir.join("arcula.db");
    let store = arcula_core::Store::open(&path).unwrap();
    store.create_account("alice", None).unwrap();
    store.create_account("bob", None).unwrap();
    let (admin, _) = store.create_key_full("alice", "poste", "admin", None, None).unwrap();
    let (bob, _) = store.create_key_full("bob", "autre", "admin", None, None).unwrap();
    let app = scratch::keep(arcula_server::router_at(store, false, path), guard);
    for space in ["health", "other"] {
        let (error, _) = tool(&app, &admin, "space_create", json!({ "name": space })).await;
        assert!(!error);
    }
    let (error, _) = tool(&app, &bob, "space_create", json!({ "name": "health" })).await;
    assert!(!error);
    let memory = arcula_core::Store::open(dir.join("accounts/alice/arcula.db")).unwrap();
    Health { app, dir, admin, store: memory }
}

impl Health {
    /// A key of alice limited to the given space grants.
    fn key(&self, spaces: &str) -> String {
        let meta = arcula_core::Store::open(self.dir.join("arcula.db")).unwrap();
        meta.create_key_full("alice", "limitee", "memory", None, Some(spaces)).unwrap().0
    }

    async fn ingest(&self, source: &str, records: Value) -> Value {
        let (error, reply) = tool(
            &self.app,
            &self.admin,
            "health_ingest",
            json!({ "space": "health", "source": source, "records": records }),
        )
        .await;
        assert!(!error, "{reply}");
        reply
    }

    /// The rows of a base of alice in the space "health", as column name to cell.
    fn rows(&self, name: &str) -> Vec<std::collections::BTreeMap<String, String>> {
        let memory = arcula_core::Store::open(self.dir.join("accounts/alice/arcula.db")).unwrap();
        let state = memory.state().unwrap();
        let Some(base) = state
            .bases
            .values()
            .find(|base| base.space == "health" && base.name == name)
        else {
            return Vec::new();
        };
        base.rows
            .iter()
            .map(|row| {
                base.columns
                    .iter()
                    .map(|column| column.name.clone())
                    .zip(row.iter().cloned())
                    .collect()
            })
            .collect()
    }

    fn events(&self) -> usize {
        self.store.events().unwrap().len()
    }

    /// Whether a base of that name exists in the space "health", active or not.
    /// The day of "health_day" (computed from the rows of every source).
    async fn day(&self, date: &str) -> std::collections::BTreeMap<String, String> {
        let (error, reply) =
            tool(&self.app, &self.admin, "health_day", json!({ "space": "health", "date": date })).await;
        assert!(!error, "{reply}");
        reply["sante_quotidienne"]
            .as_object()
            .map(|row| row.iter().map(|(key, value)| (key.clone(), value.as_str().map_or_else(|| value.to_string(), str::to_owned))).collect())
            .unwrap_or_default()
    }

    fn has_base(&self, name: &str) -> bool {
        let memory = arcula_core::Store::open(self.dir.join("accounts/alice/arcula.db")).unwrap();
        let state = memory.state().unwrap();
        let found = state.bases.values().any(|base| base.space == "health" && base.name == name);
        found
    }
}

fn vitals(date: &str, steps: Value) -> Value {
    json!({ "kind": "vitals_day", "id": date, "data": {
        "date": date, "steps": steps, "resting_heart_rate_bpm": 54, "sleep_total_h": 7.25,
        "vo2_max": 41.5
    }})
}

fn workout(id: &str) -> Value {
    json!({ "kind": "workout", "id": id, "data": {
        "start": "2026-01-06T12:14:09+01:00", "end": "2026-01-06T12:44:47+01:00",
        "type": "Marche", "duration_min": 30.6, "distance_km": 2.5
    }})
}

#[tokio::test]
async fn health_tools_are_listed_with_strict_schemas() {
    let h = health_setup().await;
    let (_, listed) = call(
        h.app.clone(),
        &h.admin,
        json!({ "jsonrpc": "2.0", "id": 2, "method": "tools/list" }),
    )
    .await;
    let tools = listed["result"]["tools"].as_array().unwrap();
    let find = |name: &str| tools.iter().find(|tool| tool["name"] == name).unwrap().clone();
    let ingest = find("health_ingest");
    assert_eq!(ingest["inputSchema"]["required"], json!(["space", "source", "records"]));
    assert_eq!(ingest["inputSchema"]["additionalProperties"], false);
    assert_eq!(ingest["inputSchema"]["properties"]["records"]["maxItems"], 500);
    assert_eq!(
        ingest["inputSchema"]["properties"]["records"]["items"]["required"],
        json!(["kind", "id", "data"])
    );
    let notes = find("health_ingest_notes");
    assert_eq!(notes["inputSchema"]["required"], json!(["from_space", "source"]));
    assert_eq!(notes["inputSchema"]["properties"]["dry_run"]["type"], "boolean");
    let anomalies = find("anomalies");
    assert_eq!(anomalies["inputSchema"]["required"], json!([]));
    assert_eq!(anomalies["inputSchema"]["properties"]["limit"]["maximum"], 200);
    assert_eq!(anomalies["inputSchema"]["properties"]["limit"]["minimum"], 1);
}

#[tokio::test]
async fn health_ingest_stores_days_and_workouts_in_three_bases() {
    let h = health_setup().await;
    let reply = h
        .ingest(
            "kalios",
            json!([
                vitals("2026-01-05", json!(7212.4)),
                workout("00000000-0000-0000-0000-000000000001"),
                { "kind": "body", "id": "weigh-1", "data": { "date": "2026-01-05", "weight_kg": 70.5 } },
                { "kind": "meal", "id": "x", "data": {} }
            ]),
        )
        .await;
    assert_eq!(reply["records_ok"], 3);
    assert_eq!(reply["rounded"], 1);
    assert_eq!(reply["created"], 2);
    // The old fields stay (deprecated, computed on reading), with a warning; nothing is stored in them.
    assert_eq!(reply["view"], json!({ "created": 0, "updated": 0, "unchanged": 1 }), "{reply}");
    assert_eq!(reply["workouts_view"]["retired"], 0, "{reply}");
    assert!(reply["warnings"].as_array().unwrap().iter().any(|w| w.as_str().unwrap().contains("deprecated")), "{reply}");
    assert_eq!(reply["errors_total"], 1);
    assert_eq!(reply["errors_by_kind"], json!({ "unknown_type": 1 }));
    assert_eq!(reply["unknown_types"], json!([{ "type": "meal", "count": 1 }]));
    assert_eq!(reply["unknown_keys"], json!([{ "key": "vo2_max", "count": 1 }]));

    let daily = h.rows(DAILY_BASE);
    assert_eq!(daily.len(), 1, "a day and a body share the row of the source");
    assert_eq!(daily[0]["date"], "2026-01-05");
    assert_eq!(daily[0]["pas"], "7212");
    assert_eq!(daily[0]["fc_repos"], "54");
    assert_eq!(daily[0]["sommeil_total_h"], "7.25");
    assert_eq!(daily[0]["poids_kg"], "70.5");
    assert_eq!(daily[0]["source"], "kalios");
    assert_eq!(daily[0]["origine"], "kalios:body,vitals_day");
    assert_eq!(daily[0]["extra"], r#"{"vo2_max":41.5}"#);
    let activities = h.rows(ACTIVITIES_BASE);
    assert_eq!(activities.len(), 1);
    assert_eq!(activities[0]["date"], "2026-01-06");
    assert_eq!(activities[0]["id_seance"], "00000000-0000-0000-0000-000000000001");
    assert_eq!(activities[0]["duree_min"], "30.6");
    // One table per data type: no second copy for the priority.
    assert!(!h.has_base(VIEW_BASE), "no priority copy of the days");
    assert!(!h.has_base(ACTIVITIES_VIEW_BASE), "no priority copy of the workouts");
}

#[tokio::test]
async fn health_ingest_never_stores_identity_in_the_extra_of_a_day() {
    let h = health_setup().await;
    let day = json!({ "kind": "vitals_day", "id": "2026-01-05", "data": {
        "date": "2026-01-05", "steps": 5000, "date_of_birth": "1990-01-01", "biological_sex": "female",
        "fitzpatrick_skin_type": "type_3", "blood_type": "o_positive", "notes": "texte libre",
        "vo2_max": 40.2, "heart_rate_variability_rmssd_avg": 31.5, "sleep_awake_h": 0.4,
        "blood_pressure_systolic": 121, "blood_glucose": 5.4, "walking_steadiness": 88.0, "height": 1.72,
        "apple_exercise_time": 31 } });
    let reply = h.ingest("apple-sante", json!([day.clone()])).await;
    let daily = h.rows(DAILY_BASE);
    let extra: Value = serde_json::from_str(&daily[0]["extra"]).unwrap();
    // A blacklist, not a whitelist: every measure is kept, only identity and free notes are left out.
    assert_eq!(
        extra,
        json!({ "vo2_max": 40.2, "heart_rate_variability_rmssd_avg": 31.5, "blood_pressure_systolic": 121,
                "blood_glucose": 5.4, "walking_steadiness": 88.0, "height": 1.72, "apple_exercise_time": 31 })
    );
    for identity in ["1990-01-01", "female", "type_3", "o_positive", "date_of_birth", "biological_sex", "fitzpatrick"] {
        assert!(!daily[0]["extra"].contains(identity), "{identity}: {}", daily[0]["extra"]);
    }
    // The summary names what was left out (never the value) and counts it.
    assert_eq!(
        reply["dropped_keys"],
        json!({ "biological_sex": 1, "blood_type": 1, "date_of_birth": 1, "fitzpatrick_skin_type": 1, "notes": 1 })
    );
    assert!(!reply.to_string().contains("1990-01-01"));
    // A replay changes nothing.
    let events = h.events();
    h.ingest("apple-sante", json!([day])).await;
    assert_eq!(h.events(), events);
}

#[tokio::test]
async fn health_ingest_replay_changes_nothing() {
    let h = health_setup().await;
    let records = json!([
        vitals("2026-01-05", json!(7000)),
        workout("00000000-0000-0000-0000-000000000002")
    ]);
    h.ingest("kalios", records.clone()).await;
    let events = h.events();
    let before = (h.rows(DAILY_BASE), h.rows(ACTIVITIES_BASE));

    let again = h.ingest("kalios", records).await;
    assert_eq!((again["created"].as_u64(), again["updated"].as_u64()), (Some(0), Some(0)));
    assert_eq!(again["unchanged"], 2);
    assert_eq!(again["duplicates"], 2);
    assert_eq!(again["identical"], 2);
    assert_eq!(again["overwritten"], 0);
    assert_eq!(h.events(), events, "a replay journals nothing");
    assert_eq!(before, (h.rows(DAILY_BASE), h.rows(ACTIVITIES_BASE)));
}

#[tokio::test]
async fn health_ingest_a_changed_value_supersedes_the_row() {
    let h = health_setup().await;
    h.ingest("kalios", json!([vitals("2026-01-05", json!(7000))])).await;
    let reply = h.ingest("kalios", json!([vitals("2026-01-05", json!(7100))])).await;
    assert_eq!(reply["updated"], 1);
    assert_eq!(reply["duplicates"], 1);
    assert_eq!(reply["identical"], 0);
    assert_eq!(reply["overwritten"], 1);
    assert_eq!(reply["overwrites"][0]["field"], "pas");
    assert_eq!(reply["overwrites"][0]["old"], 7000);
    assert_eq!(reply["overwrites"][0]["new"], 7100);
    assert_eq!(reply["overwrites"][0]["type"], "vitals_day");
    assert_eq!(reply["overwrites"][0]["key"], "2026-01-05");
    assert_eq!(reply["overwrites"][0]["index"], 0);
    let rows = h.rows(DAILY_BASE);
    assert_eq!(rows.len(), 1);
    assert_eq!(rows[0]["pas"], "7100");

    // Twice in one batch: the last record wins.
    let batch = h
        .ingest(
            "kalios",
            json!([vitals("2026-01-06", json!(1)), vitals("2026-01-06", json!(2))]),
        )
        .await;
    assert_eq!(batch["duplicates"], 1);
    assert_eq!(batch["overwritten"], 1);
    assert_eq!(h.rows(DAILY_BASE).len(), 2);
}

#[tokio::test]
async fn the_day_read_keeps_the_strongest_source_per_date() {
    let h = health_setup().await;
    h.ingest("kalios", json!([vitals("2026-01-05", json!(100))])).await;
    h.ingest("apple-sante", json!([vitals("2026-01-05", json!(290))])).await;
    h.ingest("autre-source", json!([vitals("2026-01-05", json!(300))])).await;
    assert_eq!(h.rows(DAILY_BASE).len(), 3, "one row per source and date");
    assert!(!h.has_base(VIEW_BASE), "the priority is computed on reading, not copied");
    let view = h.day("2026-01-05").await;
    assert_eq!(view["source"], "apple-sante");
    assert_eq!(view["pas"], "290", "nearly the most steps: the strongest source, whole");
}

/// A fictitious day of one device.
fn device_day(date: &str, values: Value) -> Value {
    let mut data = values;
    data["date"] = json!(date);
    json!({ "kind": "vitals_day", "id": date, "data": data })
}

#[tokio::test]
async fn the_day_read_takes_each_group_from_one_source() {
    let h = health_setup().await;
    let days = ["2026-01-05", "2026-01-06", "2026-01-07", "2026-01-08"];
    let watch = json!([
        // Complete; without phases; not worn at night; steps only.
        device_day(days[0], json!({ "steps": 8000, "sleep_total_h": 7.0, "sleep_deep_h": 1.0, "hrv_sdnn_ms": 45 })),
        device_day(days[1], json!({ "steps": 8000, "sleep_total_h": 8.0, "sleep_deep_h": 0, "sleep_rem_h": 0, "sleep_core_h": 0 })),
        device_day(days[2], json!({ "steps": 8000, "resting_heart_rate_bpm": 52 })),
        device_day(days[3], json!({ "steps": 8000 })),
    ]);
    let band = |date: &str| {
        device_day(date, json!({ "steps": 7900, "distance_walking_running": 5.0, "sleep_total_h": 7.5, "sleep_deep_h": 1.4,
            "resting_heart_rate_bpm": 55, "heart_rate_variability_rmssd_avg": 31.5 }))
    };
    let band = Value::from(days.map(band).to_vec());
    h.ingest("apple-sante", watch.clone()).await;
    let alone = h.rows(DAILY_BASE);
    let second = h.ingest("open-wearables", band.clone()).await;
    assert_eq!(second["view"]["created"], 0, "the view is computed, never written: {second}");
    assert!(!h.has_base(VIEW_BASE));

    let mut view = Vec::new();
    for date in days {
        view.push(h.day(date).await);
    }
    let nights: Vec<&str> = view.iter().map(|row| row["sommeil_total_h"].as_str()).collect();
    assert_eq!(nights[1..], ["7.5", "7.5", "7.5"]);
    assert_eq!(view[0]["sommeil_total_h"].parse::<f64>().unwrap(), 7.0);
    for row in &view {
        assert_eq!((row["pas"].as_str(), row.get("distance_km").map_or("", |v| v.as_str())), ("8000", ""));
        assert_eq!(row["source"], "apple-sante+open-wearables");
        let extra: Value = serde_json::from_str(&row["extra"]).unwrap();
        assert_eq!(extra["heart_rate_variability_rmssd_avg"], 31.5);
        assert_eq!(extra["vue_sources"]["activite"], "apple-sante");
    }
    assert_eq!(view[0]["vfc_ms"].parse::<f64>().unwrap(), 45.0);
    assert_eq!(view[3].get("vfc_ms").map_or("", |v| v.as_str()), "", "the RMSSD never fills the SDNN");
    assert_eq!(view[2]["fc_repos"].parse::<f64>().unwrap(), 52.0);

    // The rows of the sources are untouched, and a replay in any order writes nothing.
    let daily = h.rows(DAILY_BASE);
    assert_eq!(daily.len(), 8);
    assert!(alone.iter().all(|row| daily.contains(row)));
    let events = h.events();
    h.ingest("open-wearables", band).await;
    h.ingest("apple-sante", watch).await;
    assert_eq!(h.events(), events);
}

#[tokio::test]
async fn health_ingest_keeps_every_workout_in_one_table() {
    let h = health_setup().await;
    let session = |id: &str, start: &str, end: &str| {
        json!({ "kind": "workout", "id": id, "data": {
            "start": format!("2026-01-06T{start}:00+01:00"), "end": format!("2026-01-06T{end}:00+01:00"), "type": "Marche" } })
    };
    h.ingest("open-wearables", json!([session("b1", "12:05", "12:50"), session("b2", "18:00", "18:30")])).await;
    let walk = json!([session("a1", "12:00", "12:45")]);
    let second = h.ingest("apple-sante", walk.clone()).await;
    // Computed on reading: the sessions that a stronger source covers are counted, not stored.
    assert_eq!(second["workouts_view"]["retired"], 1, "{second}");
    assert_eq!(second["workouts_view"]["unchanged"], 2, "{second}");
    assert_eq!(h.rows(ACTIVITIES_BASE).len(), 3, "the sources stay whole in the one table");
    assert!(!h.has_base(ACTIVITIES_VIEW_BASE), "no copy of the workouts for the priority");
    let events = h.events();
    h.ingest("apple-sante", walk).await;
    assert_eq!(h.events(), events, "a replay journals nothing");
}

#[tokio::test]
async fn a_health_key_deposits_workouts_only_with_the_added_right() {
    let h = health_setup().await;
    let meta = arcula_core::Store::open(h.dir.join("arcula.db")).unwrap();
    let make = |name: &str, scope: &str| meta.create_key_full("alice", name, scope, None, Some("health")).unwrap();
    let (bridge, bridge_id) = make("pont", "health");
    let (plain, _) = make("client-sante", "health");
    let (memory, memory_id) = make("assistant", "memory");
    let session = |id: &str, start: &str, end: &str| {
        json!({ "kind": "workout", "id": id, "data": {
            "start": format!("2026-01-06T{start}:00+01:00"), "end": format!("2026-01-06T{end}:00+01:00"), "type": "Marche" } })
    };
    let send = async |key: &str, records: Value| {
        tool(&h.app, key, "health_ingest", json!({ "space": "health", "source": "open-wearables", "records": records })).await
    };

    // The watch session, and a day, are already stored.
    h.ingest("apple-sante", json!([session("a1", "12:00", "12:45"), vitals("2026-01-06", json!(4000))])).await;
    let stored = h.rows(ACTIVITIES_BASE);
    let days = h.rows(DAILY_BASE);
    let events = h.events();

    // Refused by default, for every key, and nothing of the batch goes in.
    for key in [&bridge, &plain] {
        let (error, reply) = send(key, json!([vitals("2026-01-07", json!(1)), session("b1", "12:05", "12:50")])).await;
        assert!(error, "{reply}");
        assert_eq!(reply["error"]["code"], "invalid_argument");
    }
    assert_eq!(h.events(), events);

    // The right goes to one health key, never to a key of another scope or another account.
    assert!(!meta.set_key_workouts("alice", &memory_id, true).unwrap());
    assert!(!meta.set_key_workouts("bob", &bridge_id, true).unwrap());
    assert!(meta.set_key_workouts("alice", &bridge_id, true).unwrap());
    assert!(!meta.account_for_key(&memory).unwrap().unwrap().workouts);
    for (key, expected) in [
        (&bridge, json!(["vitals_day", "symptom", "status_period", "workout"])),
        (&plain, json!(["vitals_day", "symptom", "status_period"])),
    ] {
        for name in ["health_targets", "whoami"] {
            let (error, reply) = tool(&h.app, key, name, json!({})).await;
            assert!(!error, "{reply}");
            assert_eq!(reply["kinds"], expected, "{name}");
        }
    }
    let (_, listed) = tool(&h.app, &h.admin, "keys_list", json!({})).await;
    let with: Vec<&Value> = listed["keys"].as_array().unwrap().iter().filter(|key| key["workouts"] == true).collect();
    assert_eq!(with.len(), 1);
    assert_eq!(with[0]["name"], "pont");

    // Accepted from the bridge: the session of the two sources counts once, the rows already
    // stored do not move, and the reply tells nothing about them.
    let batch = json!([session("b1", "12:05", "12:50"), session("b2", "18:00", "18:30")]);
    let (error, reply) = send(&bridge, batch.clone()).await;
    assert!(!error, "{reply}");
    assert_eq!((&reply["records_ok"], &reply["stored"]), (&json!(2), &json!(2)));
    for hidden in ["view", "workouts_view", "created", "duplicates"] {
        assert!(reply.get(hidden).is_none(), "{hidden}: {reply}");
    }
    let all = h.rows(ACTIVITIES_BASE);
    assert_eq!(all.len(), 3);
    assert!(stored.iter().all(|row| all.contains(row)));
    assert_eq!(h.rows(DAILY_BASE), days);
    assert!(!h.has_base(ACTIVITIES_VIEW_BASE));
    let events = h.events();
    assert!(!send(&bridge, batch.clone()).await.0);
    assert_eq!(h.events(), events, "a replay journals nothing");

    // The other key is still refused, the other kinds stay closed, and the right can be taken back.
    assert!(send(&plain, batch.clone()).await.0);
    let body = json!([{ "kind": "body", "id": "2026-01-06", "data": { "date": "2026-01-06", "weight_kg": 70 } }]);
    assert!(send(&bridge, body).await.0);
    assert!(meta.set_key_workouts("alice", &bridge_id, false).unwrap());
    assert!(send(&bridge, batch).await.0);
    assert_eq!(h.events(), events);
}

#[tokio::test]
async fn health_ingest_refuses_bad_records_one_by_one() {
    let h = health_setup().await;
    let reply = h
        .ingest(
            "kalios",
            json!([
                vitals("2026-01-05", json!(-1)),
                vitals("2026-01-06", json!("beaucoup")),
                { "kind": "vitals_day", "id": "2026-13-40", "data": {} },
                { "kind": "vitals_day", "id": "2026-01-07", "data": { "date": "2026-01-08" } },
                { "kind": "workout", "id": "w", "data": { "start": "bientot" } },
                { "kind": "workout", "id": "w", "data": { "date": "2026-01-05", "type": 3 } },
                { "kind": "workout", "id": "w", "data": { "id": "autre", "date": "2026-01-05" } },
                { "kind": "body", "id": "", "data": { "date": "2026-01-05" } },
                vitals("2026-01-09", json!(5))
            ]),
        )
        .await;
    assert_eq!(reply["records_ok"], 1);
    assert_eq!(reply["errors_total"], 8);
    assert_eq!(
        reply["errors_by_kind"],
        json!({
            "negative_number": 1, "not_a_number": 1, "bad_date": 1, "id_mismatch": 2,
            "bad_timestamp": 1, "bad_field_type": 1, "bad_id": 1
        })
    );
    assert_eq!(reply["errors"][0]["index"], 0);
    assert_eq!(reply["errors"][0]["reason"], "negative_number");
    assert_eq!(h.rows(DAILY_BASE).len(), 1);
}

async fn refused(h: &Health, args: Value, detail: &str) {
    let (error, reply) = tool(&h.app, &h.admin, "health_ingest", args).await;
    assert!(error, "{reply}");
    assert_eq!(reply["error"]["code"], "invalid_argument");
    assert_eq!(reply["error"]["detail"], detail);
}

#[tokio::test]
async fn health_ingest_parameter_errors() {
    let h = health_setup().await;
    let one = json!([vitals("2026-01-05", json!(1))]);
    refused(&h,
        json!({ "space": "health", "source": "kalios" }),
        "Invalid tool arguments: missing field `records`",
    )
    .await;
    refused(&h,
        json!({ "space": "health", "source": "kalios", "records": [] }),
        "Invalid tool arguments: `records` must not be empty",
    )
    .await;
    refused(&h,
        json!({ "space": "health", "source": "kalios", "records": one, "extra": 1 }),
        "Invalid tool arguments: unknown field `extra`",
    )
    .await;
    refused(&h,
        json!({ "space": "health", "source": "kalios", "records": [{ "kind": "body", "id": "a" }] }),
        "Invalid tool arguments: missing field `records[0].data`",
    )
    .await;
    refused(&h,
        json!({ "space": "health", "source": "kalios", "records": [{ "kind": "body", "id": "a", "data": [] }] }),
        "Invalid tool arguments: `records[0].data` must be an object",
    )
    .await;
    let many: Vec<Value> = (0..501).map(|n| json!({ "kind": "body", "id": n.to_string(), "data": {} })).collect();
    refused(&h,
        json!({ "space": "health", "source": "kalios", "records": many }),
        "Invalid tool arguments: `records` must be an array of 1 to 500 records",
    )
    .await;
    for source in ["", "Kalios", "-kalios", "kalios!", &"a".repeat(41)] {
        let (error, reply) = tool(
            &h.app,
            &h.admin,
            "health_ingest",
            json!({ "space": "health", "source": source, "records": one }),
        )
        .await;
        assert!(error, "{source}");
        assert_eq!(
            reply["error"]["detail"],
            "source must be 1 to 40 characters of a-z, 0-9, - or _"
        );
    }
    assert!(h.rows(DAILY_BASE).is_empty());
}

#[tokio::test]
async fn health_ingest_respects_space_rights_and_logs_refusals() {
    let h = health_setup().await;
    let one = json!([vitals("2026-01-05", json!(1))]);
    let events = h.events();
    let attempt = |key: String, space: &'static str| {
        let (app, one) = (h.app.clone(), one.clone());
        async move {
            tool(&app, &key, "health_ingest", json!({ "space": space, "source": "kalios", "records": one })).await
        }
    };
    // A key limited to another space, a deposit-only key and an unknown space: not found.
    for (key, space) in [(h.key("other"), "health"), (h.key("health:deposit"), "health"), (h.admin.clone(), "absent")] {
        let (error, reply) = attempt(key, space).await;
        assert!(error);
        assert_eq!(reply["error"]["code"], "space_not_allowed");
        assert_eq!(reply["error"]["detail"], "not found");
    }
    // A read-only grant sees the space but may not write.
    let (error, reply) = attempt(h.key("health:read"), "health").await;
    assert!(error);
    assert_eq!(reply["error"]["detail"], "Write access required");
    // A write grant works.
    let (error, reply) = attempt(h.key("health"), "health").await;
    assert!(!error, "{reply}");
    assert_eq!(reply["records_ok"], 1);
    assert!(h.events() > events);

    // Nothing was written by the refusals: one row only.
    assert_eq!(h.rows(DAILY_BASE).len(), 1);

    // The refusals reached the anomaly journal.
    let (error, reply) = tool(&h.app, &h.admin, "anomalies", json!({})).await;
    assert!(!error);
    assert_eq!(reply["chain"], "ok");
    let items = reply["items"].as_array().unwrap();
    // The refusals made with the admin key (unknown space) are logged too.
    assert_eq!(items.len(), 4);
    assert_eq!(items[0]["kind"], "forbidden_write");
    assert_eq!(items[0]["tool"], "health_ingest");
    assert_eq!(items[0]["space"], "health");
    assert_eq!(items[0]["reason"], "Write access required");
    assert_eq!(items[0]["client"], "limitee");
    assert_eq!(items[1]["kind"], "forbidden_space");
    assert_eq!(items[1]["space"], "absent");
}

#[tokio::test]
async fn health_ingest_notes_dry_run_then_write_is_idempotent() {
    let h = health_setup().await;
    let day = r#"{"date":"2026-01-05","steps":7212.5,"naps":[]}"#;
    let notes = [
        format!("[Kalios] vitals_day 2026-01-05: {day}"),
        format!("[kalios] vitals_day 2026-01-06: {}", r#"{"steps":10}}"#),
        "[Kalios] vitals_day 2026-01-07: {\"steps\":".to_string(),
        "[Kalios] workout 00000000-0000-0000-0000-000000000003: {\"date\":\"2026-01-05\",\"type\":\"Marche\"}".to_string(),
        "[Kalios] mood 2026-01-05: {}".to_string(),
        "[Autre] vitals_day 2026-01-08: {\"steps\":1}".to_string(),
        "Une note ordinaire".to_string(),
    ];
    for (n, body) in notes.iter().enumerate() {
        let (error, _) = tool(
            &h.app,
            &h.admin,
            "memory_write",
            json!({ "space": "health", "title": format!("note {n}"), "body": body }),
        )
        .await;
        assert!(!error);
    }
    let events = h.events();

    // Dry run by default: reports, writes nothing, creates no base.
    let (error, dry) = tool(
        &h.app,
        &h.admin,
        "health_ingest_notes",
        json!({ "from_space": "health", "source": "kalios" }),
    )
    .await;
    assert!(!error, "{dry}");
    assert_eq!(dry["dry_run"], true);
    assert!(dry.get("ingest").is_none());
    assert_eq!(dry["notes"]["notes_scanned"], 7);
    assert_eq!(dry["notes"]["ignored"], 2);
    assert_eq!(dry["notes"]["by_kind"], json!({ "vitals_day": 2, "workout": 1 }));
    assert_eq!(dry["notes"]["records_ok"], 3);
    assert_eq!(dry["notes"]["repaired"], 1);
    assert_eq!(dry["notes"]["rounded"], 1);
    assert_eq!(dry["notes"]["errors_by_kind"], json!({ "invalid_json": 1, "unknown_type": 1 }));
    assert_eq!(dry["notes"]["unknown_keys"], json!([{ "key": "naps", "count": 1 }]));
    assert_eq!(dry["notes"]["errors"][0]["note"].as_str().map(str::len), Some(36));
    assert_eq!(h.events(), events);
    assert!(h.rows(DAILY_BASE).is_empty());

    let write = json!({ "from_space": "health", "source": "kalios", "dry_run": false });
    let (error, first) = tool(&h.app, &h.admin, "health_ingest_notes", write.clone()).await;
    assert!(!error, "{first}");
    assert_eq!(first["dry_run"], false);
    assert_eq!(first["ingest"]["created"], 3);
    assert_eq!(first["notes"]["records_ok"], dry["notes"]["records_ok"]);
    assert_eq!(h.rows(DAILY_BASE).len(), 2);
    assert_eq!(h.rows(ACTIVITIES_BASE).len(), 1);
    let rows = h.rows(DAILY_BASE);
    let day = rows.iter().find(|row| row["date"] == "2026-01-05").unwrap();
    assert_eq!(day["pas"], "7213");

    // The notes are untouched and a replay writes nothing.
    let events = h.events();
    let (_, second) = tool(&h.app, &h.admin, "health_ingest_notes", write).await;
    assert_eq!(second["ingest"]["created"], 0);
    assert_eq!(second["ingest"]["updated"], 0);
    assert_eq!(second["ingest"]["unchanged"], 3);
    assert_eq!(second["notes"]["duplicates"], 3);
    assert_eq!(second["notes"]["identical"], 3);
    assert_eq!(h.events(), events);
}

#[tokio::test]
async fn health_ingest_notes_rights_and_parameters() {
    let h = health_setup().await;
    let args = |space: &str, extra: Value| {
        let mut base = json!({ "from_space": space, "source": "kalios" });
        base.as_object_mut().unwrap().extend(extra.as_object().unwrap().clone());
        base
    };
    // Reading is enough for a dry run, writing needs a write grant.
    let read = h.key("health:read");
    let (error, reply) = tool(&h.app, &read, "health_ingest_notes", args("health", json!({}))).await;
    assert!(!error, "{reply}");
    assert_eq!(reply["dry_run"], true);
    let (error, reply) = tool(&h.app, &read, "health_ingest_notes", args("health", json!({ "dry_run": false }))).await;
    assert!(error);
    assert_eq!(reply["error"]["detail"], "Write access required");
    // Another space and a deposit-only key see nothing.
    for key in [h.key("other"), h.key("health:deposit")] {
        let (error, reply) = tool(&h.app, &key, "health_ingest_notes", args("health", json!({}))).await;
        assert!(error);
        assert_eq!(reply["error"]["detail"], "not found");
    }
    let (_, reply) = tool(&h.app, &h.admin, "health_ingest_notes", args("absent", json!({}))).await;
    assert_eq!(reply["error"]["detail"], "not found");
    // Parameters.
    let (_, reply) = tool(&h.app, &h.admin, "health_ingest_notes", json!({ "source": "kalios" })).await;
    assert_eq!(reply["error"]["detail"], "Invalid tool arguments: missing field `from_space`");
    let (_, reply) = tool(&h.app, &h.admin, "health_ingest_notes", args("health", json!({ "dry_run": "non" }))).await;
    assert_eq!(reply["error"]["detail"], "Invalid tool arguments: `dry_run` must be a boolean");
    let (_, reply) = tool(&h.app, &h.admin, "health_ingest_notes", args("health", json!({ "autre": 1 }))).await;
    assert_eq!(reply["error"]["detail"], "Invalid tool arguments: unknown field `autre`");
    let (_, reply) = tool(
        &h.app,
        &h.admin,
        "health_ingest_notes",
        json!({ "from_space": "health", "source": "Kalios" }),
    )
    .await;
    assert_eq!(reply["error"]["detail"], "source must be 1 to 40 characters of a-z, 0-9, - or _");
}

#[tokio::test]
async fn anomalies_lists_the_callers_account_only_with_since_and_limit() {
    let h = health_setup().await;
    let bob = arcula_core::Store::open(h.dir.join("arcula.db"))
        .unwrap()
        .create_key_full("bob", "limitee", "memory", None, Some("health:read"))
        .unwrap()
        .0;
    let narrow = h.key("health:read");
    for _ in 0..3 {
        let (error, _) = tool(&h.app, &narrow, "memory_write", json!({ "space": "health", "title": "t", "body": "b" })).await;
        assert!(error);
    }
    let (error, _) = tool(&h.app, &bob, "memory_write", json!({ "space": "health", "title": "t", "body": "b" })).await;
    assert!(error);

    let (error, all) = tool(&h.app, &h.admin, "anomalies", json!({})).await;
    assert!(!error);
    assert_eq!(all["chain"], "ok");
    assert_eq!(all["kind"], Value::Null);
    assert_eq!(all["torn"], false);
    let items = all["items"].as_array().unwrap();
    assert_eq!(items.len(), 3, "bob's refusal is not alice's");
    assert_eq!(items[0]["seq"], 3);
    assert_eq!(items[2]["seq"], 1);
    assert_eq!(items[0]["prev"], items[1]["hash"]);
    assert_eq!(items[0]["account"], "alice");
    assert_eq!(items[0]["kind"], "forbidden_write");
    assert_eq!(items[0]["tool"], "memory_write");

    let (_, one) = tool(&h.app, &h.admin, "anomalies", json!({ "limit": 1 })).await;
    assert_eq!(one["items"].as_array().unwrap().len(), 1);
    assert_eq!(one["items"][0]["seq"], 3);
    let at = items[0]["at"].as_i64().unwrap();
    let (_, later) = tool(&h.app, &h.admin, "anomalies", json!({ "since": at + 1 })).await;
    assert_eq!(later["items"], json!([]));
    let (_, now) = tool(&h.app, &h.admin, "anomalies", json!({ "since": at })).await;
    assert!(!now["items"].as_array().unwrap().is_empty());
    let (_, theirs) = tool(&h.app, &bob, "anomalies", json!({})).await;
    assert_eq!(theirs["items"].as_array().unwrap().len(), 1);
    assert_eq!(theirs["items"][0]["account"], "bob");
}

#[tokio::test]
async fn anomalies_parameter_errors() {
    let h = health_setup().await;
    for (args, detail) in [
        (json!({ "limit": 0 }), "Invalid tool arguments: `limit` must be an integer within the allowed range"),
        (json!({ "limit": 201 }), "Invalid tool arguments: `limit` must be an integer within the allowed range"),
        (json!({ "since": "hier" }), "Invalid tool arguments: `since` must be an integer"),
        (json!({ "autre": 1 }), "Invalid tool arguments: unknown field `autre`"),
    ] {
        let (error, reply) = tool(&h.app, &h.admin, "anomalies", args).await;
        assert!(error);
        assert_eq!(reply["error"]["code"], "invalid_argument");
        assert_eq!(reply["error"]["detail"], detail);
    }
    let (error, _) = tool(&h.app, &h.admin, "anomalies", json!({ "limit": 200, "since": 0 })).await;
    assert!(!error);
}

#[tokio::test]
async fn a_health_key_deposits_vitals_days_only_in_its_space() {
    let h = health_setup().await;
    let meta = arcula_core::Store::open(h.dir.join("arcula.db")).unwrap();
    let (key, _) = meta
        .create_key_full("alice", "client-sante", "health", None, Some("health"))
        .unwrap();
    // Only one tool is offered.
    let (_, listed) = call(
        h.app.clone(),
        &key,
        json!({ "jsonrpc": "2.0", "id": 1, "method": "tools/list" }),
    )
    .await;
    let names: Vec<&str> = listed["result"]["tools"]
        .as_array()
        .unwrap()
        .iter()
        .filter_map(|tool| tool["name"].as_str())
        .collect();
    assert_eq!(names, vec!["health_ingest", "health_targets", "health_status", "health_raw_put", "health_symptoms", "health_statuses", "whoami", "spaces_list"]);
    // The targets list names the granted spaces and the accepted kinds, nothing stored.
    let (error, reply) = tool(&h.app, &key, "health_targets", json!({})).await;
    assert!(!error, "{reply}");
    assert_eq!(reply, json!({ "spaces": ["health"], "default": null, "kinds": ["vitals_day", "symptom", "status_period"] }));
    let (error, _) = tool(&h.app, &key, "health_targets", json!({ "space": "health" })).await;
    assert!(error, "un argument est refus\u{e9}");
    // A day of vitals goes in.
    let one = json!([vitals("2026-01-05", json!(1))]);
    let (error, reply) = tool(&h.app, &key, "health_ingest", json!({ "space": "health", "source": "apple-sante", "records": one })).await;
    assert!(!error, "{reply}");
    assert_eq!(reply["records_ok"], 1);
    // The reply never gives back a stored value, and a null cannot erase one.
    let other = json!([vitals("2026-01-05", json!(2))]);
    let (error, reply) = tool(&h.app, &key, "health_ingest", json!({ "space": "health", "source": "apple-sante", "records": other })).await;
    assert!(!error, "{reply}");
    assert!(reply.get("overwrites").is_none() && reply.get("identical").is_none() && reply.get("overwritten").is_none(), "{reply}");
    assert!(!reply.to_string().contains("\"old\""), "{reply}");
    let mut erase = vitals("2026-01-05", json!(1));
    erase["data"]["steps"] = serde_json::Value::Null;
    let (error, _) = tool(&h.app, &key, "health_ingest", json!({ "space": "health", "source": "apple-sante", "records": [erase] })).await;
    assert!(error);
    // A symptom goes in, a replay changes nothing, and bad entries are refused.
    let entry = json!({ "kind": "symptom", "id": "s1", "data": { "at": "2026-01-05T08:30:00+01:00", "category": "etat_d_esprit", "intensity": "leger", "label": "calme" } });
    let put = |records: serde_json::Value| tool(&h.app, &key, "health_ingest", json!({ "space": "health", "source": "apple-sante", "records": records }));
    let (error, reply) = put(json!([entry.clone()])).await;
    assert!(!error, "{reply}");
    assert_eq!(reply["records_ok"], 1);
    assert_eq!(reply["stored"], 1, "{reply}");
    for hidden in ["created", "updated", "unchanged", "duplicates", "view", "identical"] {
        assert!(reply.get(hidden).is_none(), "{hidden}: {reply}");
    }
    let (error, reply) = put(json!([entry.clone()])).await;
    assert!(!error, "{reply}");
    assert_eq!(reply["stored"], 1, "{reply}");
    // A replay without the label replaces the entry whole.
    let mut bare = entry.clone();
    bare["data"].as_object_mut().unwrap().remove("label");
    let (error, reply) = put(json!([bare])).await;
    assert!(!error, "{reply}");
    // The stored row now has no label: read it back with the account store, not the key.
    let state = h.store.state().unwrap();
    let base = state.bases.values().find(|base| base.name == "Sympt\u{f4}mes").unwrap();
    let label = base.columns.iter().position(|column| column.name == "libelle").unwrap();
    let live: Vec<_> = base.active_rows().zip(base.rows.iter()).filter(|(_, cells)| cells.iter().any(|cell| cell == "etat_d_esprit")).collect();
    assert_eq!(live.len(), 1);
    assert!(live[0].1[label].is_empty(), "le libelle doit etre efface");
    let mut changed = entry.clone();
    changed["data"]["intensity"] = json!("severe");
    let (error, reply) = put(json!([changed])).await;
    assert!(!error, "{reply}");
    assert!(reply.get("overwrites").is_none() && !reply.to_string().contains("leger"), "{reply}");
    for (field, value) in [("intensity", json!("fort")), ("category", json!("Fatigue")), ("at", json!("2026-01-05")), ("label", json!(null)), ("extra", json!("x"))] {
        let mut bad = entry.clone();
        bad["id"] = json!("s2");
        bad["data"][field] = value;
        let (error, reply) = put(json!([bad])).await;
        assert!(error || reply["records_ok"] == 0, "{field}: {reply}");
    }
    // Another kind, another space, and any other tool are refused.
    let (error, _) = tool(&h.app, &key, "health_ingest", json!({ "space": "health", "source": "apple-sante", "records": [workout("w1")] })).await;
    assert!(error);
    let (error, reply) = tool(&h.app, &key, "health_ingest", json!({ "space": "other", "source": "apple-sante", "records": one })).await;
    assert!(error);
    assert_eq!(reply["error"]["code"], "space_not_allowed");
    for name in ["memory_read", "memory_write", "stats", "base_rows", "health_ingest_notes", "keys_list", "file_get"] {
        let (error, reply) = tool(&h.app, &key, name, json!({ "space": "health", "from_space": "health", "source": "x", "id": "x", "note_id": "x", "body": "x" })).await;
        assert!(error, "{name} doit être refusé");
        assert_eq!(reply["error"]["code"], "unknown_tool", "{name}");
    }
    // A health key without a space grant does nothing, even on the ingest tool.
    let (open, _) = meta.create_key_full("alice", "sans-espace", "health", None, None).unwrap();
    let (error, _) = tool(&h.app, &open, "health_ingest", json!({ "space": "health", "source": "apple-sante", "records": one })).await;
    assert!(error);
    // The targets tool is hidden from a key without grant, from a memory key, and lists nothing
    // for a read-only grant (health_ingest would refuse it too).
    let (error, reply) = tool(&h.app, &open, "health_targets", json!({})).await;
    assert!(error);
    assert_eq!(reply["error"]["code"], "unknown_tool");
    let (memory, _) = meta.create_key_full("alice", "assistant", "memory", None, None).unwrap();
    let (error, reply) = tool(&h.app, &memory, "health_targets", json!({})).await;
    assert!(error);
    assert_eq!(reply["error"]["code"], "unknown_tool");
    // The default space shows only when it exists and the key may write there.
    let (error, reply) = tool(&h.app, &h.admin, "space_create", json!({ "name": "apple-health-export" })).await;
    assert!(!error, "{reply}");
    let (both, _) = meta.create_key_full("alice", "deux", "health", None, Some("health,apple-health-export")).unwrap();
    let (error, reply) = tool(&h.app, &both, "health_targets", json!({})).await;
    assert!(!error, "{reply}");
    assert_eq!(reply["default"], "apple-health-export");
    assert_eq!(reply["spaces"], json!(["apple-health-export", "health"]));
    let (error, reply) = tool(&h.app, &key, "health_targets", json!({})).await;
    assert!(!error && reply["default"].is_null(), "{reply}");
    // Not listed: a deposit-only grant, a granted space that does not exist, a retired space,
    // and a space of another account; and the tool is not even offered without a space list.
    let (error, reply) = tool(&h.app, &h.admin, "space_create", json!({ "name": "gone" })).await;
    assert!(!error, "{reply}");
    let (error, _) = tool(&h.app, &h.admin, "space_retire", json!({ "space": "gone" })).await;
    assert!(!error);
    let (odd, _) = meta.create_key_full("alice", "autres", "health", None, Some("health:deposit,apple-health-export:deposit,gone,missing")).unwrap();
    let (error, reply) = tool(&h.app, &odd, "health_targets", json!({})).await;
    assert!(!error, "{reply}");
    assert_eq!(reply["spaces"], json!([]), "{reply}");
    assert!(reply["default"].is_null());
    let (error, reply) = tool(&h.app, &odd, "health_ingest", json!({ "space": "health", "source": "apple-sante", "records": one })).await;
    assert!(error, "{reply}");
    let (error, _) = tool(&h.app, &key, "health_targets", json!("x")).await;
    assert!(error, "un argument non objet est refus\u{e9}");
    let (_, listed) = call(h.app.clone(), &open, json!({ "jsonrpc": "2.0", "id": 3, "method": "tools/list" })).await;
    let names: Vec<&str> = listed["result"]["tools"].as_array().unwrap().iter().filter_map(|tool| tool["name"].as_str()).collect();
    assert!(!names.contains(&"health_targets"), "{names:?}");
    let (readonly, _) = meta.create_key_full("alice", "lecture", "health", None, Some("health:read")).unwrap();
    let (error, reply) = tool(&h.app, &readonly, "health_targets", json!({})).await;
    assert!(!error, "{reply}");
    assert_eq!(reply["spaces"], json!([]));
}

#[tokio::test]
async fn health_raw_put_and_symptoms_stay_in_the_space_of_the_key() {
    use base64::Engine;
    let h = health_setup().await;
    let meta = arcula_core::Store::open(h.dir.join("arcula.db")).unwrap();
    let (key, _) = meta.create_key_full("alice", "client-sante", "health", None, Some("health")).unwrap();
    let body = base64::engine::general_purpose::STANDARD.encode(b"ligne1\nligne2\n");
    // The name must start with raw__ and be a simple name.
    for bad in ["notes.txt", "raw__", "raw__a/b", "raw__a\\b", "x_raw__a"] {
        let (error, reply) = tool(&h.app, &key, "health_raw_put", json!({ "name": bad, "base64": body })).await;
        assert!(error, "{bad}: {reply}");
    }
    let put = json!({ "name": "raw__steps__2026-01.ndjson.gz", "base64": body, "mime": "application/gzip", "if_absent": true });
    let (error, first) = tool(&h.app, &key, "health_raw_put", put.clone()).await;
    assert!(!error, "{first}");
    assert_eq!(first["space"], "health");
    assert_eq!(first["size"], 14);
    // Replay with if_absent: the same file, no second copy.
    let (error, again) = tool(&h.app, &key, "health_raw_put", put).await;
    assert!(!error, "{again}");
    assert_eq!(again["id"], first["id"]);
    // A new content with replace: a new version of the same name.
    let newer = base64::engine::general_purpose::STANDARD.encode(b"autre");
    let (error, replaced) = tool(&h.app, &key, "health_raw_put", json!({ "name": "raw__steps__2026-01.ndjson.gz", "base64": newer, "replace": true })).await;
    assert!(!error, "{replaced}");
    assert_eq!(replaced["replaces"], first["id"]);
    // Another space, an unknown field, a bad base64 and a read-only grant are refused.
    let (error, reply) = tool(&h.app, &key, "health_raw_put", json!({ "space": "other", "name": "raw__a", "base64": body })).await;
    assert!(error);
    assert_eq!(reply["error"]["code"], "space_not_allowed");
    let (error, _) = tool(&h.app, &key, "health_raw_put", json!({ "name": "raw__a", "base64": body, "as_new": true })).await;
    assert!(error);
    let (error, _) = tool(&h.app, &key, "health_raw_put", json!({ "name": "raw__a", "base64": "***" })).await;
    assert!(error);
    let (readonly, _) = meta.create_key_full("alice", "lecture", "health", None, Some("health:read")).unwrap();
    let (error, _) = tool(&h.app, &readonly, "health_raw_put", json!({ "name": "raw__a", "base64": body })).await;
    assert!(error);
    // A memory key does not have the health tools.
    let (memory, _) = meta.create_key_full("alice", "assistant", "memory", None, None).unwrap();
    for name in ["health_raw_put", "health_symptoms"] {
        let (error, reply) = tool(&h.app, &memory, name, json!({ "name": "raw__a", "base64": body })).await;
        assert!(error);
        assert_eq!(reply["error"]["code"], "unknown_tool");
    }
    // Symptoms: empty at first, then newest first, with since and limit.
    let (error, reply) = tool(&h.app, &key, "health_symptoms", json!({})).await;
    assert!(!error, "{reply}");
    assert_eq!(reply, json!({ "space": "health", "total": 0, "items": [] }));
    let entry = |id: &str, at: &str| json!({ "kind": "symptom", "id": id, "data": { "at": at, "category": "sommeil", "intensity": "leger", "label": "libelle-essai", "note": "note-essai" } });
    let records = json!([entry("s1", "2026-01-03T08:30:00+01:00"), entry("s2", "2026-01-05T21:00:00+01:00"), entry("s3", "2026-01-04T07:15:00+01:00")]);
    let (error, reply) = tool(&h.app, &key, "health_ingest", json!({ "space": "health", "source": "apple-sante", "records": records })).await;
    assert!(!error, "{reply}");
    let (error, reply) = tool(&h.app, &key, "health_symptoms", json!({})).await;
    assert!(!error, "{reply}");
    let ids: Vec<&str> = reply["items"].as_array().unwrap().iter().map(|i| i["id_entree"].as_str().unwrap()).collect();
    assert_eq!(ids, vec!["s2", "s3", "s1"]);
    assert_eq!(reply["items"][0]["libelle"], "libelle-essai");
    assert_eq!(reply["items"][0]["categorie"], "sommeil");
    let (error, reply) = tool(&h.app, &key, "health_symptoms", json!({ "since": "2026-01-04", "limit": 1 })).await;
    assert!(!error, "{reply}");
    assert_eq!(reply["total"], 2);
    assert_eq!(reply["items"].as_array().unwrap().len(), 1);
    assert_eq!(reply["items"][0]["id_entree"], "s2");
    for bad in [json!({ "since": "hier" }), json!({ "limit": 0 }), json!({ "limit": 201 }), json!({ "x": 1 })] {
        let (error, _) = tool(&h.app, &key, "health_symptoms", bad).await;
        assert!(error);
    }
}

#[tokio::test]
async fn health_status_gives_ranges_and_counts_never_a_value() {
    let h = health_setup().await;
    let meta = arcula_core::Store::open(h.dir.join("arcula.db")).unwrap();
    let (key, _) = meta.create_key_full("alice", "client-sante", "health", None, Some("health")).unwrap();
    // Nothing stored yet: both kinds are null.
    let (error, reply) = tool(&h.app, &key, "health_status", json!({ "space": "health" })).await;
    assert!(!error, "{reply}");
    assert_eq!(reply, json!({ "space": "health", "kinds": { "vitals_day": null, "symptom": null, "workout": null } }));
    let days = json!([vitals("2026-01-01", json!(987654)), vitals("2026-01-02", json!(987654)), vitals("2026-01-05", json!(987654)), vitals("2026-01-09", json!(987654))]);
    let (error, reply) = tool(&h.app, &key, "health_ingest", json!({ "space": "health", "source": "apple-sante", "records": days })).await;
    assert!(!error, "{reply}");
    let entry = json!({ "kind": "symptom", "id": "s1", "data": { "at": "2026-01-03T08:30:00+01:00", "category": "etat_d_esprit", "intensity": "leger", "label": "libelle-secret", "note": "note-secrete" } });
    let (error, reply) = tool(&h.app, &key, "health_ingest", json!({ "space": "health", "source": "apple-sante", "records": [entry] })).await;
    assert!(!error, "{reply}");
    let (error, reply) = tool(&h.app, &key, "health_status", json!({ "space": "health" })).await;
    assert!(!error, "{reply}");
    // Gaps are most recent first.
    assert_eq!(reply["kinds"]["vitals_day"], json!({ "first": "2026-01-01", "last": "2026-01-09", "days": 4, "gaps": [["2026-01-06", "2026-01-08"], ["2026-01-03", "2026-01-04"]], "gaps_total": 2, "series": reply["kinds"]["vitals_day"]["series"] }));
    // One date per measured column that holds a value, nothing else.
    let series = reply["kinds"]["vitals_day"]["series"].as_object().unwrap();
    assert!(!series.is_empty());
    assert!(series.values().all(|last| last == "2026-01-09"), "{series:?}");
    assert_eq!(reply["kinds"]["symptom"], json!({ "first": "2026-01-03", "last": "2026-01-03", "count": 1 }));
    // No stored value comes back, whatever the shape of the answer.
    for secret in ["987654", "libelle-secret", "note-secrete", "vo2_max", "etat_d_esprit", "leger", "apple-sante"] {
        assert!(!reply.to_string().contains(secret), "{secret}: {reply}");
    }
    // Exact shape: nothing but first, last, days, gaps and gaps_total / count.
    let mut keys: Vec<&String> = reply["kinds"]["vitals_day"].as_object().unwrap().keys().collect();
    keys.sort();
    assert_eq!(keys, vec!["days", "first", "gaps", "gaps_total", "last", "series"]);
    // More than 100 gaps: the 100 most recent are listed, the total is exact.
    let many: Vec<Value> = (1..=12).flat_map(|month| (1..=27).step_by(2).map(move |day| vitals(&format!("2025-{month:02}-{day:02}"), json!(1)))).collect();
    let (error, reply) = tool(&h.app, &key, "health_ingest", json!({ "space": "health", "source": "apple-sante", "records": many })).await;
    assert!(!error, "{reply}");
    let (error, reply) = tool(&h.app, &key, "health_status", json!({ "space": "health" })).await;
    assert!(!error, "{reply}");
    assert_eq!(reply["kinds"]["vitals_day"]["gaps"].as_array().unwrap().len(), 100);
    assert!(reply["kinds"]["vitals_day"]["gaps_total"].as_u64().unwrap() > 100);
    assert_eq!(reply["kinds"]["vitals_day"]["gaps"][0], json!(["2026-01-06", "2026-01-08"]));
    // Without argument: every writable space of the key, and only those.
    let (error, reply) = tool(&h.app, &key, "health_status", json!({})).await;
    assert!(!error, "{reply}");
    let spaces: Vec<&String> = reply["spaces"].as_object().unwrap().keys().collect();
    assert_eq!(spaces, vec!["health"]);
    // A space outside the grant, an unknown argument and a read-only grant are refused.
    let (error, reply) = tool(&h.app, &key, "health_status", json!({ "space": "other" })).await;
    assert!(error);
    assert_eq!(reply["error"]["code"], "space_not_allowed");
    let (error, _) = tool(&h.app, &key, "health_status", json!({ "since": 1 })).await;
    assert!(error);
    let (readonly, _) = meta.create_key_full("alice", "lecture", "health", None, Some("health:read")).unwrap();
    let (error, reply) = tool(&h.app, &readonly, "health_status", json!({ "space": "health" })).await;
    assert!(error, "{reply}");
    // Offered to a health key with a space list only; other scopes do not have it.
    let (open, _) = meta.create_key_full("alice", "sans-espace", "health", None, None).unwrap();
    let (error, reply) = tool(&h.app, &open, "health_status", json!({})).await;
    assert!(error);
    assert_eq!(reply["error"]["code"], "unknown_tool");
    let (memory, _) = meta.create_key_full("alice", "assistant", "memory", None, None).unwrap();
    let (error, reply) = tool(&h.app, &memory, "health_status", json!({})).await;
    assert!(error);
    assert_eq!(reply["error"]["code"], "unknown_tool");
    let (_, listed) = call(h.app.clone(), &key, json!({ "jsonrpc": "2.0", "id": 4, "method": "tools/list" })).await;
    let names: Vec<&str> = listed["result"]["tools"].as_array().unwrap().iter().filter_map(|tool| tool["name"].as_str()).collect();
    assert_eq!(names, vec!["health_ingest", "health_targets", "health_status", "health_raw_put", "health_symptoms", "health_statuses", "whoami", "spaces_list"]);
}

#[tokio::test]
async fn pinned_notes_sit_in_their_own_block_and_survive_an_update() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("arcula.db");
    let store = arcula_core::Store::open(&path).unwrap();
    store.create_account("alice", None).unwrap();
    store.set_setting("storage", "sqlite").unwrap();
    let hash = arcula_server::site::hash_password("test-password-123").unwrap();
    store.set_password("alice", &hash).unwrap();
    let key = store.create_key("alice", None).unwrap();
    let session = store.create_session("alice", 3600).unwrap();
    let app = arcula_server::router_at(store, false, path.clone());
    let write = |args: Value| {
        let app = app.clone();
        let key = key.clone();
        async move {
            call(app, &key, json!({ "jsonrpc": "2.0", "id": 1, "method": "tools/call", "params": { "name": "memory_write", "arguments": args } })).await.1
        }
    };
    let first = write(json!({ "space": "inbox", "title": "Liste d exemple", "body": "premier point\nsecond point", "pinned": true })).await;
    let id = serde_json::from_str::<Value>(first["result"]["content"][0]["text"].as_str().unwrap()).unwrap()["note"]["id"].as_str().unwrap().to_string();
    write(json!({ "space": "inbox", "title": "Note libre", "body": "autre chose" })).await;
    // An update that does not mention the pin keeps it.
    write(json!({ "space": "inbox", "note_id": id, "title": "Liste d exemple", "body": "premier point\nsecond point\ntroisième" })).await;

    let cookie = format!("arcula_session={session}; arcula_csrf=good");
    let page = |route: String| {
        let app = app.clone();
        let cookie = cookie.clone();
        async move {
            let response = app.oneshot(Request::get(route).header("cookie", cookie).body(Body::empty()).unwrap()).await.unwrap();
            String::from_utf8(response.into_body().collect().await.unwrap().to_bytes().to_vec()).unwrap()
        }
    };
    let space = page("/app/space/inbox".into()).await;
    let block = space.find("id=\"pinned\"").expect(&space);
    let feed = space.find("Note libre").expect(&space);
    assert!(block < feed, "{space}");
    assert!(space.contains("troisième") && space.contains("Désépingler"), "{space}");

    let post = |csrf: &'static str, pinned: &'static str| {
        let app = app.clone();
        let cookie = cookie.clone();
        let route = format!("/app/note/inbox/{id}/epingler");
        async move {
            app.oneshot(
                Request::post(route)
                    .header("cookie", cookie)
                    .header("content-type", "application/x-www-form-urlencoded")
                    .body(Body::from(format!("csrf={csrf}&pinned={pinned}&back=note")))
                    .unwrap(),
            )
            .await
            .unwrap()
            .status()
        }
    };
    assert_eq!(post("mauvais", "0").await, StatusCode::FORBIDDEN);
    assert!(page("/app/space/inbox".into()).await.contains("id=\"pinned\""));
    assert!(post("good", "0").await.is_redirection());
    assert!(!page("/app/space/inbox".into()).await.contains("id=\"pinned\""));
    assert!(post("good", "1").await.is_redirection());
    assert!(page(format!("/app/note/inbox/{id}")).await.contains("Désépingler"));
}

#[tokio::test]
async fn new_note_form_creates_a_note() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("arcula.db");
    let store = arcula_core::Store::open(&path).unwrap();
    store.create_account("alice", None).unwrap();
    store.set_setting("storage", "sqlite").unwrap();
    let key = store.create_key("alice", None).unwrap();
    let session = store.create_session("alice", 3600).unwrap();
    let app = arcula_server::router_at(store, false, path.clone());
    let (_, written) = call(
        app.clone(),
        &key,
        json!({
            "jsonrpc": "2.0", "id": 1, "method": "tools/call",
            "params": { "name": "memory_write", "arguments": {
                "space": "inbox", "title": "Café", "body": "une note"
            }}
        }),
    )
    .await;
    assert_eq!(written["result"]["isError"], false);
    let cookie = format!("arcula_session={session}; arcula_csrf=good");
    let page = |app: axum::Router, route: &str| {
        let cookie = cookie.clone();
        let route = route.to_string();
        async move {
            let response = app
                .oneshot(
                    Request::get(route)
                        .header("cookie", cookie)
                        .body(Body::empty())
                        .unwrap(),
                )
                .await
                .unwrap();
            let status = response.status();
            let bytes = response.into_body().collect().await.unwrap().to_bytes();
            (status, String::from_utf8(bytes.to_vec()).unwrap())
        }
    };
    let (status, home) = page(app.clone(), "/app").await;
    assert_eq!(status, StatusCode::OK);
    assert!(home.contains(r#"href="/app/new""#) && home.contains("Nouvelle note"), "{home}");
    assert!(home.contains("tree-drawer"), "{home}");
    assert!(home.contains("@font-face") && home.contains("/font/geist.woff2"), "{home}");
    assert!(home.contains("stat-lbl"), "{home}");
    let (status, form) = page(app.clone(), "/app/new").await;
    assert_eq!(status, StatusCode::OK);
    assert!(form.contains("Nouvelle note") && form.contains("<option value=\"inbox\">"), "{form}");
    let post = |body: &str| {
        let app = app.clone();
        let cookie = cookie.clone();
        let body = body.to_string();
        async move {
            app.oneshot(
                Request::post("/app/new")
                    .header("cookie", cookie)
                    .header("content-type", "application/x-www-form-urlencoded")
                    .body(Body::from(body))
                    .unwrap(),
            )
            .await
            .unwrap()
        }
    };
    assert_eq!(post("csrf=mauvais&space=inbox&title=Titre&body=").await.status(), StatusCode::FORBIDDEN);
    assert_eq!(post("csrf=good&space=inbox&title=&body=").await.status(), StatusCode::BAD_REQUEST);
    assert_eq!(post("csrf=good&space=inconnu&title=Titre&body=").await.status(), StatusCode::BAD_REQUEST);
    let created = post("csrf=good&space=inbox&title=Deuxième note&body=écrite depuis le site").await;
    assert!(created.status().is_redirection(), "{}", created.status());
    let location = created.headers().get("location").unwrap().to_str().unwrap().to_string();
    assert!(location.starts_with("/app/note/inbox/"), "{location}");
    let (status, note) = page(app.clone(), &location).await;
    assert_eq!(status, StatusCode::OK);
    assert!(note.contains("Deuxième note") && note.contains("écrite depuis le site"), "{note}");
}

#[tokio::test]
async fn geist_font_is_served_locally() {
    let store = arcula_core::Store::in_memory().unwrap();
    let app = arcula_server::router_with(store, true);
    let response = app
        .oneshot(Request::get("/font/geist.woff2").body(Body::empty()).unwrap())
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::OK);
    assert_eq!(response.headers().get("content-type").unwrap(), "font/woff2");
    let bytes = response.into_body().collect().await.unwrap().to_bytes();
    assert!(bytes.starts_with(b"wOF2"));
}

#[tokio::test]
async fn note_markdown_search_and_trail() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("arcula.db");
    let store = arcula_core::Store::open(&path).unwrap();
    store.create_account("alice", None).unwrap();
    store.set_setting("storage", "sqlite").unwrap();
    let key = store.create_key("alice", None).unwrap();
    let session = store.create_session("alice", 3600).unwrap();
    let app = arcula_server::router_at(store, false, path.clone());
    let write = |args: Value| {
        let app = app.clone();
        let key = key.clone();
        async move {
            let (_, out) = call(app, &key, json!({ "jsonrpc": "2.0", "id": 1, "method": "tools/call", "params": { "name": "memory_write", "arguments": args } })).await;
            let text = out["result"]["content"][0]["text"].as_str().unwrap().to_string();
            serde_json::from_str::<Value>(&text).unwrap()["note"]["id"].as_str().unwrap().to_string()
        }
    };
    let body = "# Liste d exemple\n\n- premier point\n- **second** point\n\n[un lien](https://exemple.org) et [piège](javascript:alert(1))\n\n<script>alert(1)</script>";
    let old = write(json!({ "space": "inbox", "title": "Liste d exemple", "body": body, "pinned": true })).await;
    // A new note that replaces the first one: the first becomes a replaced version.
    let new = write(json!({ "space": "inbox", "title": "Liste d exemple", "body": body, "replaces": old, "pinned": true })).await;
    assert_ne!(old, new);

    let cookie = format!("arcula_session={session}; arcula_csrf=good");
    let page = |route: String| {
        let app = app.clone();
        let cookie = cookie.clone();
        async move {
            let response = app.oneshot(Request::get(route).header("cookie", cookie).body(Body::empty()).unwrap()).await.unwrap();
            String::from_utf8(response.into_body().collect().await.unwrap().to_bytes().to_vec()).unwrap()
        }
    };

    // Reading: Markdown rendered, raw HTML and script links neutralised.
    let note = page(format!("/app/note/inbox/{new}")).await;
    // The first line repeats the title: it is not shown again under it.
    assert!(note.contains("<h1>Liste d exemple</h1>") && note.contains("<div class=\"note md\"><ul>"), "{note}");
    assert!(!note.contains("<div class=\"note md\"><h1>"), "{note}");
    assert!(note.contains("<strong>second</strong>") && note.contains("<li>premier point</li>"), "{note}");
    assert!(note.contains("<a href=\"https://exemple.org\">un lien</a>"), "{note}");
    assert!(!note.contains("javascript:"), "{note}");
    assert!(note.contains("&lt;script&gt;alert(1)&lt;/script&gt;"), "{note}");
    // Breadcrumb: one line, each level a link.
    assert!(note.contains("<p class=\"crumbs trail\">"), "{note}");
    assert!(note.contains("<span class=\"sep\" aria-hidden=\"true\">›</span><a href=\"/app/space/inbox\""), "{note}");

    // Search: the replaced version is not a result; the preview has no Markdown syntax.
    let search = page("/app/search?q=exemple".into()).await;
    assert_eq!(search.matches("<li><a href=\"/app/note/").count(), 1, "{search}");
    assert!(search.contains(&format!("/app/note/inbox/{new}")), "{search}");
    assert!(!search.contains(&format!("/app/note/inbox/{old}")), "{search}");
    assert!(search.contains("<span class=\"excerpt\">premier point second point"), "{search}");
    assert!(!search.contains("# Liste") && !search.contains("- premier") && !search.contains("**"), "{search}");

    // Space: pinned preview without syntax, unpin as a named icon button.
    let space = page("/app/space/inbox".into()).await;
    assert!(!space.contains("# Liste") && !space.contains("- premier"), "{space}");
    assert!(space.contains("class=\"btn quiet icon-btn\" type=\"submit\" aria-label=\"Désépingler\""), "{space}");
    assert!(space.contains("<div class=\"chips row filters\">"), "{space}");
}

// ---------------------------------------------------------------------------
// Retired journals: a write aimed at them goes to their successor, with a warning.
// ---------------------------------------------------------------------------

const SIGNS_V2_BASE: &str = "Journal des signes v2";
const SYMPTOMS_BASE: &str = "Sympt\u{f4}mes";

async fn make_base(h: &Health, name: &str, columns: Value) {
    let (error, reply) = tool(&h.app, &h.admin, "base_create", json!({ "space": "health", "name": name, "columns": columns })).await;
    assert!(!error, "{reply}");
}

#[tokio::test]
async fn a_row_added_to_the_signs_journals_goes_to_the_symptoms_with_a_warning() {
    let h = health_setup().await;
    make_base(
        &h,
        SIGNS_V2_BASE,
        json!([
            { "name": "date", "kind": "date", "required": true }, { "name": "heure", "kind": "text" },
            { "name": "signe", "kind": "text", "required": true }, { "name": "intensite", "kind": "number" },
            { "name": "description", "kind": "text" }, { "name": "zone", "kind": "text" },
            { "name": "origine_id", "kind": "text" }
        ]),
    )
    .await;
    make_base(&h, "Journal des signes et sympt\u{f4}mes", json!([
        { "name": "date", "kind": "date", "required": true }, { "name": "signe", "kind": "text", "required": true }
    ]))
    .await;
    let rows = json!([{ "values": { "date": "2026-01-05", "heure": "08:30", "signe": "Mal de t\u{ea}te",
        "intensite": 5, "description": "pulsatile", "zone": "tempes", "origine_id": "source-1" } }]);
    let (error, reply) = tool(&h.app, &h.admin, "base_add", json!({ "base": SIGNS_V2_BASE, "rows": rows })).await;
    assert!(!error, "{reply}");
    assert_eq!(reply[0]["outcome"], "created");
    // The usual answer of base_add (the stored row, with its id and status) comes with the warning.
    assert!(reply[0]["row"]["id"].as_str().is_some_and(|id| !id.is_empty()), "{reply}");
    assert!(reply[0]["warning"].as_str().unwrap().contains("Sympt\u{f4}mes"), "{reply}");
    assert!(h.rows(SIGNS_V2_BASE).is_empty(), "the retired journal receives nothing");
    let stored = h.rows(SYMPTOMS_BASE);
    assert_eq!(stored.len(), 1);
    assert_eq!(stored[0]["categorie"], "headache");
    assert_eq!(stored[0]["intensite"], "modere");
    assert_eq!(stored[0]["id_entree"], "source-1");
    assert_eq!(stored[0]["note"], "pulsatile");
    let extra: Value = serde_json::from_str(&stored[0]["extra"]).unwrap();
    assert_eq!(extra, json!({ "intensite_0_10": 5.0, "zone": "tempes" }));

    // A replay writes nothing; the first generation journal is redirected the same way.
    let events = h.events();
    let (_, again) = tool(&h.app, &h.admin, "base_add", json!({ "base": SIGNS_V2_BASE, "rows": rows })).await;
    assert_eq!(again[0]["outcome"], "replayed");
    assert_eq!(h.events(), events);
    let old = json!([{ "values": { "date": "2026-01-06", "signe": "Toux" } }]);
    let (error, reply) = tool(&h.app, &h.admin, "base_add", json!({ "base": "Journal des signes et sympt\u{f4}mes", "rows": old })).await;
    assert!(!error, "{reply}");
    assert_eq!(h.rows(SYMPTOMS_BASE).len(), 2);
    assert!(h.rows("Journal des signes et sympt\u{f4}mes").is_empty());
}

#[tokio::test]
async fn a_row_added_to_the_training_log_v1_goes_to_v2() {
    let h = health_setup().await;
    make_base(&h, "Carnet d'entra\u{ee}nement v1", json!([
        { "name": "date", "kind": "date", "required": true }, { "name": "exercice", "kind": "text" }
    ]))
    .await;
    // Without a successor the write is refused, and nothing is stored in the retired base.
    let rows = json!([{ "values": { "date": "2026-01-05", "exercice": "Squat", "tempo": "3-1-1" } }]);
    let (error, reply) = tool(&h.app, &h.admin, "base_add", json!({ "base": "Carnet d'entra\u{ee}nement v1", "rows": rows })).await;
    assert!(error, "{reply}");
    assert!(h.rows("Carnet d'entra\u{ee}nement v1").is_empty());

    make_base(&h, "Carnet d'entra\u{ee}nement v2", json!([
        { "name": "date", "kind": "date", "required": true }, { "name": "exercice", "kind": "text" },
        { "name": "remarque", "kind": "text" }
    ]))
    .await;
    let (error, reply) = tool(&h.app, &h.admin, "base_add", json!({ "base": "Carnet d'entra\u{ee}nement v1", "rows": rows })).await;
    assert!(!error, "{reply}");
    assert!(reply[0]["warning"].as_str().unwrap().contains("Carnet d'entra\u{ee}nement v2"), "{reply}");
    let stored = h.rows("Carnet d'entra\u{ee}nement v2");
    assert_eq!(stored.len(), 1);
    assert_eq!(stored[0]["exercice"], "Squat");
    assert_eq!(stored[0]["remarque"], "tempo: 3-1-1", "a field without column is kept in the free text");
    assert!(h.rows("Carnet d'entra\u{ee}nement v1").is_empty());
}

#[tokio::test]
async fn the_sign_v2_kind_of_health_ingest_writes_the_symptoms_and_says_so() {
    let h = health_setup().await;
    let records = json!([{ "kind": "sign_v2", "id": "s-1", "data": { "date": "2026-01-05", "heure": "21:00", "signe": "fatigue", "severite": "l\u{e9}ger" } }]);
    let reply = h.ingest("agent", records.clone()).await;
    assert_eq!(reply["records_ok"], 1, "{reply}");
    assert!(reply["warnings"][0].as_str().unwrap().contains("Sympt\u{f4}mes"), "{reply}");
    assert!(!h.has_base(SIGNS_V2_BASE), "the retired journal is never created");
    let stored = h.rows(SYMPTOMS_BASE);
    assert_eq!((stored[0]["categorie"].as_str(), stored[0]["intensite"].as_str()), ("fatigue", "leger"));
    let events = h.events();
    h.ingest("agent", records).await;
    assert_eq!(h.events(), events, "a replay journals nothing");
}

#[tokio::test]
async fn a_severity_word_with_no_level_is_kept_and_never_becomes_a_fifth_level() {
    let h = health_setup().await;
    make_base(&h, "Journal des signes et sympt\u{f4}mes", json!([
        { "name": "date", "kind": "date", "required": true }, { "name": "signe", "kind": "text", "required": true },
        { "name": "severite", "kind": "text" }
    ]))
    .await;
    let words = [("faible", "leger"), ("importante", "severe"), ("\u{e9}lev\u{e9}e", "severe"), ("grave", "severe"), ("absente", "absent")];
    for (day, (word, level)) in words.iter().enumerate() {
        let rows = json!([{ "values": { "date": format!("2026-01-{:02}", day + 1), "signe": "Toux", "severite": word } }]);
        let (error, reply) = tool(&h.app, &h.admin, "base_add", json!({ "base": "Journal des signes et sympt\u{f4}mes", "rows": rows })).await;
        assert!(!error, "{reply}");
        let id = reply[0]["row"]["id"].as_str().unwrap().to_string();
        let _ = id;
        let stored = h.rows(SYMPTOMS_BASE);
        assert_eq!(stored.len(), day + 1, "{reply}");
        assert_eq!(stored[day]["intensite"], *level, "{word}: {reply}");
    }
    let rows = json!([{ "values": { "date": "2026-01-20", "signe": "Toux", "severite": "bizarre" } }]);
    let (error, reply) = tool(&h.app, &h.admin, "base_add", json!({ "base": "Journal des signes et sympt\u{f4}mes", "rows": rows })).await;
    assert!(!error, "{reply}");
    let stored: Vec<_> = h.rows(SYMPTOMS_BASE).into_iter().filter(|row| row["date"] == "2026-01-20").collect();
    assert_eq!(stored[0]["intensite"], "", "no level: the cell stays empty, never \"unspecified\"");
    let extra: Value = serde_json::from_str(&stored[0]["extra"]).unwrap();
    assert_eq!(extra["severite_origine"], "bizarre", "the word of the source is kept");
    assert!(h.rows(SYMPTOMS_BASE).iter().all(|row| row["intensite"] != "unspecified"));
}

#[tokio::test]
async fn a_training_field_without_column_or_of_the_wrong_type_is_kept_in_a_fallback_field() {
    let h = health_setup().await;
    make_base(&h, "Carnet d'entra\u{ee}nement v1", json!([
        { "name": "date", "kind": "date", "required": true }, { "name": "exercice", "kind": "text" }
    ]))
    .await;
    // No free text column named remarque: a v2 with only these text columns.
    make_base(&h, "Carnet d'entra\u{ee}nement v2", json!([
        { "name": "date", "kind": "date", "required": true }, { "name": "exercice", "kind": "text", "required": true },
        { "name": "commentaire_libre", "kind": "text" }, { "name": "charge", "kind": "number" }
    ]))
    .await;
    let rows = json!([{ "values": { "date": "2026-01-05", "exercice": "Squat", "charge": "tr\u{e8}s lourde", "tempo": "3-1-1" } }]);
    let (error, reply) = tool(&h.app, &h.admin, "base_add", json!({ "base": "Carnet d'entra\u{ee}nement v1", "rows": rows })).await;
    assert!(!error, "the call does not fail for a missing free text column: {reply}");
    let stored = h.rows("Carnet d'entra\u{ee}nement v2");
    assert_eq!(stored.len(), 1);
    assert_eq!(stored[0]["exercice"], "Squat");
    assert_eq!(stored[0]["charge"], "", "a text in a number column is not stored there");
    let kept = &stored[0]["commentaire_libre"];
    assert!(kept.contains("tempo: 3-1-1") && kept.contains("charge: tr\u{e8}s lourde"), "{kept}");
}

#[tokio::test]
async fn the_day_read_lists_the_distinct_workouts_of_the_day() {
    let h = health_setup().await;
    let session = |id: &str, start: &str, end: &str| {
        json!({ "kind": "workout", "id": id, "data": {
            "start": format!("2026-01-06T{start}:00+01:00"), "end": format!("2026-01-06T{end}:00+01:00"), "type": "Marche" } })
    };
    h.ingest("open-wearables", json!([session("b1", "12:05", "12:50")])).await;
    h.ingest("apple-sante", json!([session("a1", "12:00", "12:45")])).await;
    let (error, reply) = tool(&h.app, &h.admin, "health_day", json!({ "space": "health", "date": "2026-01-06" })).await;
    assert!(!error, "{reply}");
    assert_eq!(reply["seances"].as_array().unwrap().len(), 1, "the twin session is left out: {reply}");
    assert_eq!(h.rows(ACTIVITIES_BASE).len(), 2, "both stay stored");
}

// ---------------------------------------------------------------------------
// Durcissements 2026-12-20 : plafond de lignes par base, description réduite
// de la clé health, et « symptom » documenté pour health_ingest_notes.
// Every value is fictitious.
// ---------------------------------------------------------------------------

/// The cap is reached with 40 calls of 500 symptoms; the run doubles as the measurement
/// on 20 000 lines asked by the mission (elapsed time, printed with --nocapture).
#[tokio::test]
async fn a_health_base_refuses_new_rows_beyond_the_cap() {
    let h = health_setup().await;
    let started = std::time::Instant::now();
    let mut last = serde_json::Value::Null;
    for slice in 0..40 {
        let records: Vec<Value> = (0..500)
            .map(|i| {
                let n = slice * 500 + i;
                json!({ "kind": "symptom", "id": format!("s{n}"), "data": {
                    "at": "2026-01-05T08:30:00+01:00", "category": "douleur", "intensity": "leger" } })
            })
            .collect();
        let (error, reply) = tool(
            &h.app,
            &h.admin,
            "health_ingest",
            json!({ "space": "health", "source": "apple-sante", "records": records }),
        )
        .await;
        assert!(!error, "{reply}");
        last = reply;
    }
    eprintln!("20 000 lignes en {:?} (40 appels de 500)", started.elapsed());
    assert_eq!(last["created"], 500, "{last}");
    assert_eq!(h.rows("Sympt\u{f4}mes").len(), 20_000);

    // Beyond the cap, a new row is refused with an explicit row_cap error, and nothing moves.
    let one = json!([{ "kind": "symptom", "id": "s20000", "data": {
        "at": "2026-01-05T09:00:00+01:00", "category": "fatigue", "intensity": "leger" } }]);
    let (error, reply) = tool(
        &h.app,
        &h.admin,
        "health_ingest",
        json!({ "space": "health", "source": "apple-sante", "records": one }),
    )
    .await;
    assert!(!error, "the refusal is a summary error, not a call failure: {reply}");
    assert_eq!(reply["errors_by_kind"], json!({ "row_cap": 1 }), "{reply}");
    assert_eq!(reply["errors"][0]["reason"], "row_cap", "{reply}");
    assert_eq!(reply["errors"][0]["cap"], 20_000, "{reply}");
    assert_eq!(h.rows("Sympt\u{f4}mes").len(), 20_000, "nothing was written past the cap");
}

#[tokio::test]
async fn a_health_key_sees_a_reduced_description_and_the_notes_one_names_symptom() {
    let h = health_setup().await;
    let meta = arcula_core::Store::open(h.dir.join("arcula.db")).unwrap();
    let (key, _) = meta
        .create_key_full("alice", "client-sante", "health", None, Some("health"))
        .unwrap();
    let (_, listed) = call(
        h.app.clone(),
        &key,
        json!({ "jsonrpc": "2.0", "id": 1, "method": "tools/list" }),
    )
    .await;
    let tools = listed["result"]["tools"].as_array().unwrap();
    let ingest = tools.iter().find(|tool| tool["name"] == "health_ingest").unwrap();
    let description = ingest["description"].as_str().unwrap();
    assert!(description.contains("vitals_day") && description.contains("symptom"), "{description}");
    assert!(
        !description.contains("sleep_night") && !description.contains("workout") && !description.contains("mood"),
        "{description}"
    );

    // A memory or admin key keeps the full description, and health_ingest_notes now names symptom.
    let (_, listed) = call(
        h.app.clone(),
        &h.admin,
        json!({ "jsonrpc": "2.0", "id": 2, "method": "tools/list" }),
    )
    .await;
    let tools = listed["result"]["tools"].as_array().unwrap();
    let find = |name: &str| tools.iter().find(|tool| tool["name"] == name).unwrap().clone();
    assert!(find("health_ingest")["description"].as_str().unwrap().contains("sleep_night"));
    let notes = find("health_ingest_notes");
    assert!(
        notes["description"].as_str().unwrap().contains("symptom"),
        "{}",
        notes["description"]
    );
}

// ---------------------------------------------------------------------------------------------
// Built-in task rule: a request noted for the person must be tracked as a task

async fn suivi_setup() -> (axum::Router, String, tempfile::TempDir) {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("arcula.db");
    let store = arcula_core::Store::open(&path).unwrap();
    store.create_account("alice", None).unwrap();
    let key = store.create_key("alice", None).unwrap();
    let app = arcula_server::router_at(store, false, path);
    let (error, _) = tool(&app, &key, "space_create", json!({ "name": "projets", "label": "Projets" })).await;
    assert!(!error);
    (app, key, dir)
}

#[tokio::test]
async fn a_request_note_without_its_task_is_refused_and_the_task_path_is_shown() {
    let (app, key, _dir) = suivi_setup().await;
    let (_, refused) = call(
        app.clone(),
        &key,
        json!({ "jsonrpc": "2.0", "id": 1, "method": "tools/call",
            "params": { "name": "remember", "arguments": {
                "space": "projets", "text": "Ajouter une page Recettes au site", "tags": ["demande"]
            }}}),
    )
    .await;
    assert_eq!(refused["result"]["isError"], true);
    let message = refused["result"]["content"][0]["text"].as_str().unwrap();
    assert!(message.contains("demandes"), "{message}");
    assert!(message.contains("taches"), "{message}");
    assert!(message.contains("NOT written"), "{message}");
    // Nothing was kept: the request is not in the space.
    let (_, listed) = tool(&app, &key, "list", json!({ "space": "projets" })).await;
    assert!(!listed.to_string().contains("Recettes"));
}

#[tokio::test]
async fn a_request_note_with_its_row_creates_the_task_and_the_base() {
    let (app, key, _dir) = suivi_setup().await;
    let (error, written) = tool(&app, &key, "remember", json!({
        "space": "projets", "text": "Ajouter une page Recettes au site", "tags": ["demande"],
        "row": { "base": "taches", "values": { "projet": "site", "responsable": "assistant", "etat": "a faire" } }
    }))
    .await;
    assert!(!error, "{written}");
    assert!(written.to_string().contains("created"), "{written}");
    // The base of the built-in rule was created by the call.
    let (error, bases) = tool(&app, &key, "base_list", json!({ "space": "projets" })).await;
    assert!(!error);
    let bases = bases.to_string();
    assert!(bases.contains("taches"), "{bases}");
    assert!(bases.contains("projet"), "{bases}");
    // The task row is there, linked to its note.
    let (error, rows) = tool(&app, &key, "base_rows", json!({ "base": "taches" })).await;
    assert!(!error);
    let rows = rows.to_string();
    assert!(rows.contains("a faire"), "{rows}");
    assert!(rows.contains("note"), "{rows}");
}

#[tokio::test]
async fn a_plain_note_needs_no_task() {
    let (app, key, _dir) = suivi_setup().await;
    let (error, written) = tool(&app, &key, "remember", json!({
        "space": "projets", "text": "Le Portugal a pour capitale Lisbonne."
    }))
    .await;
    assert!(!error, "{written}");
    // No task base was created for a note that is not a request.
    let (error, bases) = tool(&app, &key, "base_list", json!({ "space": "projets" })).await;
    assert!(!error);
    assert!(!bases.to_string().contains("taches"), "{bases}");
}

#[tokio::test]
async fn several_requests_in_one_call_give_several_tasks() {
    let (app, key, _dir) = suivi_setup().await;
    let (error, many) = tool(&app, &key, "remember_many", json!({
        "space": "projets",
        "notes": [
            { "text": "Réserver le restaurant pour vendredi", "tags": ["demande"],
              "row": { "base": "taches", "values": { "projet": "sorties", "responsable": "assistant", "etat": "a faire" } } },
            { "text": "Acheter un filtre à café", "tags": ["demande"],
              "row": { "base": "taches", "values": { "projet": "maison", "responsable": "assistant", "etat": "a faire" } } }
        ]
    }))
    .await;
    assert!(!error, "{many}");
    let (error, rows) = tool(&app, &key, "base_rows", json!({ "base": "taches" })).await;
    assert!(!error);
    let rows = rows.to_string();
    assert!(rows.contains("sorties"), "{rows}");
    assert!(rows.contains("maison"), "{rows}");
}

#[tokio::test]
async fn the_same_request_sent_again_with_the_same_origin_does_not_duplicate_the_task() {
    let (app, key, _dir) = suivi_setup().await;
    let first = json!({
        "space": "projets", "text": "Réserver le restaurant pour vendredi", "tags": ["demande"], "origin": ["app", "r1"],
        "row": { "base": "taches", "values": { "projet": "sorties", "responsable": "assistant", "etat": "a faire" } }
    });
    let (error, written) = tool(&app, &key, "remember", first.clone()).await;
    assert!(!error, "{written}");
    let (error, replayed) = tool(&app, &key, "remember", first).await;
    assert!(!error, "{replayed}");
    assert!(replayed.to_string().contains("replayed"), "{replayed}");
    let (error, rows) = tool(&app, &key, "base_rows", json!({ "base": "taches" })).await;
    assert!(!error);
    let rows = rows.to_string();
    assert_eq!(rows.matches("sorties").count(), 1, "{rows}");
}

#[tokio::test]
async fn a_request_written_without_the_tag_is_flagged_as_debt_at_start() {
    let (app, key, _dir) = suivi_setup().await;
    let (error, written) = tool(&app, &key, "remember", json!({
        "space": "projets", "text": "Peux-tu vérifier la porte du garage ?"
    }))
    .await;
    assert!(!error, "{written}");
    let (error, started) = tool(&app, &key, "start", json!({})).await;
    assert!(!error, "{started}");
    let started = started.to_string();
    assert!(started.contains("write_debt"), "{started}");
    assert!(started.contains("demandes"), "{started}");
    assert!(started.contains("garage"), "{started}");
}

#[tokio::test]
async fn a_stored_rule_with_the_same_id_replaces_the_builtin() {
    let (app, key, _dir) = suivi_setup().await;
    let (error, _) = tool(&app, &key, "base_create", json!({
        "space": "projets", "name": "travaux",
        "columns": [ { "name": "projet", "kind": "text" } ]
    }))
    .await;
    assert!(!error);
    let (error, changed) = tool(&app, &key, "regles_modifier", json!({
        "space": "projets", "reason": "suivre les demandes dans la base travaux",
        "rules": [ { "id": "demandes", "label": "demandes", "triggers": ["demande"], "base": "travaux", "required": ["projet"], "example": { "projet": "site" } } ]
    }))
    .await;
    assert!(!error, "{changed}");
    // The rule in force is the stored one: base travaux, only projet required.
    let (error, rules) = tool(&app, &key, "regles_lire", json!({ "space": "projets" })).await;
    assert!(!error);
    let rules = rules.to_string();
    assert!(rules.contains("travaux"), "{rules}");
    let (_, refused) = call(
        app.clone(),
        &key,
        json!({ "jsonrpc": "2.0", "id": 2, "method": "tools/call",
            "params": { "name": "remember", "arguments": {
                "space": "projets", "text": "Ajouter une page Recettes au site", "tags": ["demande"]
            }}}),
    )
    .await;
    assert_eq!(refused["result"]["isError"], true);
    let message = refused["result"]["content"][0]["text"].as_str().unwrap();
    assert!(message.contains("travaux"), "{message}");
    assert!(!message.contains("\"taches\""), "{message}");
    let (error, written) = tool(&app, &key, "remember", json!({
        "space": "projets", "text": "Ajouter une page Recettes au site", "tags": ["demande"],
        "row": { "base": "travaux", "values": { "projet": "site" } }
    }))
    .await;
    assert!(!error, "{written}");
}
