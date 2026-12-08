// SPDX-License-Identifier: AGPL-3.0-only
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
    assert!(names.contains(&"memory_write"));
    assert!(names.contains(&"memory_search"));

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
    assert!(cookie_header.contains("SameSite=Strict"));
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
    assert!(text.contains(r##"<main id="contenu">"##));
    // The focus ring is drawn by the stylesheet instead of the browser default,
    // which had a 1.13:1 contrast on the dark buttons.
    assert!(text.contains(":focus-visible { outline: 3px solid #0b5cad;"));
    assert!(text.contains("nav.tabs a[aria-current=\"page\"]"));
    // Inline links in lists keep a usable touch target on a phone.
    assert!(text.contains("min-height: 28px"));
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
    assert!(text.contains("body { background: #111214; color: #ececee; }"));
    assert!(text.contains(".card, .bento-card, nav.tabs { background: #1a1c20;"));
    // Disabled cards used to fade their text to 2.2:1 with opacity .55.
    assert!(!text.contains("opacity: .55"));
    assert!(text.contains(".bento-card.disabled { background: #f7f6f4; border-style: dashed; }"));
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
    assert!(space.contains("1 élément ·"), "{space}");
    assert!(!space.contains("1 éléments"), "{space}");
    let home = text("/app").await;
    assert!(home.contains("— 1 note</li>"), "{home}");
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
    // A long unbroken URL used to push a 350 px note wider than its column.
    assert!(text.contains("pre.note { white-space: pre-wrap; overflow-wrap: anywhere;"));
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
                        "space": "sante", "base_id": "b1",
                        "row": ["2026-12-05", "toux", "3"]
                    }}
                }),
            )
            .await
        }
    };

    let (_, first) = add(1).await;
    assert_eq!(first["result"]["isError"], false, "{first}");
    let (_, second) = add(2).await;
    assert!(second.to_string().contains("unchanged"));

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

    for (route, heading, backlink) in [
        ("/app/dashboard/maison/absent", "Tableau de bord introuvable", "Retour aux tableaux de bord"),
        ("/app/base/maison/absente", "Base introuvable", "Retour aux bases"),
        ("/app/note/maison/absente", "Note introuvable", "Retour à la mémoire"),
    ] {
        let response = app
            .clone()
            .oneshot(
                Request::get(route)
                    .header("cookie", &cookie)
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(response.status(), StatusCode::NOT_FOUND, "route {route}");
        let bytes = response.into_body().collect().await.unwrap().to_bytes();
        let html = String::from_utf8(bytes.to_vec()).unwrap();
        assert!(html.contains("<html"), "route {route}: raw body {html}");
        assert!(html.contains("<nav class=\"tabs\">"), "route {route}: no navigation");
        assert!(html.contains(heading), "route {route}: missing heading");
        assert!(html.contains(backlink), "route {route}: missing back link");
    }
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
    assert!(csrf.contains("SameSite=Strict"), "{csrf}");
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
