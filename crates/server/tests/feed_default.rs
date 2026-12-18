// SPDX-License-Identifier: AGPL-3.0-only
//! The feed of the memory page opens on « Tout »; « Mes notes » is a choice. Invented data.

use axum::body::Body;
use axum::http::Request;
use http_body_util::BodyExt;
use serde_json::{json, Value};
use tower::ServiceExt;

async fn page(app: &axum::Router, route: &str, cookie: &str) -> String {
    let response = app.clone().oneshot(Request::get(route).header("cookie", cookie).body(Body::empty()).unwrap()).await.unwrap();
    String::from_utf8_lossy(&response.into_body().collect().await.unwrap().to_bytes()).to_string()
}

async fn tool(app: &axum::Router, key: &str, name: &str, arguments: Value) {
    let call = json!({"jsonrpc": "2.0", "id": 1, "method": "tools/call", "params": {"name": name, "arguments": arguments}});
    let request = Request::post("/mcp")
        .header("authorization", format!("Bearer {key}"))
        .header("content-type", "application/json")
        .header("accept", "application/json, text/event-stream")
        .body(Body::from(call.to_string()))
        .unwrap();
    app.clone().oneshot(request).await.unwrap();
}

/// The chip marked as the current one, by its label.
fn current_chip(html: &str) -> String {
    let nav = html.split("class=\"chips feed-views\"").nth(1).expect("the feed filters are shown");
    let nav = nav.split("</nav>").next().unwrap();
    let current = nav.split("<a ").find(|chip| chip.contains("aria-current")).expect("one chip is current");
    current.split('>').nth(1).unwrap().split(" <span").next().unwrap().to_owned()
}

#[tokio::test]
async fn the_feed_opens_on_all_notes_and_keeps_a_chosen_filter() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("arcula.db");
    let store = arcula_core::Store::open(&path).unwrap();
    store.create_account("alice", None).unwrap();
    store.set_setting("storage", "sqlite").unwrap();
    let cookie = format!("arcula_session={}; arcula_csrf=c", store.create_session("alice", 3600).unwrap());
    let key = store.create_key("alice", None).unwrap();
    let app = arcula_server::router_at(store, true, path);
    tool(&app, &key, "space_create", json!({"name": "perso"})).await;
    tool(&app, &key, "remember", json!({"space": "perso", "title": "Une note d'essai", "text": "Contenu inventé."})).await;

    assert_eq!(current_chip(&page(&app, "/app", &cookie).await), "Tout");
    assert_eq!(current_chip(&page(&app, "/app?vue=tout", &cookie).await), "Tout", "the former address still works");
    assert_eq!(current_chip(&page(&app, "/app?vue=mes-notes", &cookie).await), "Mes notes");
    assert_eq!(current_chip(&page(&app, "/app?vue=agents", &cookie).await), "Agents");
    // The chips keep their address: « Mes notes » names itself, « Tout » is the bare page.
    let html = page(&app, "/app", &cookie).await;
    assert!(html.contains("href=\"/app?vue=mes-notes#notes-feed\"") && html.contains("href=\"/app#notes-feed\""), "{html}");
}
