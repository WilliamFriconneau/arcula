// SPDX-License-Identifier: AGPL-3.0-only
//! Short addresses of application pages (`/apps/{name}/`). Invented data.
//! Own test binary: the setting is read from the environment of the process.

use axum::body::Body;
use axum::http::{Request, StatusCode};
use base64::Engine;
use http_body_util::BodyExt;
use serde_json::{json, Value};
use tower::ServiceExt;

async fn send(app: &axum::Router, route: &str, cookie: Option<&str>, auth: Option<&str>, body: Option<Value>) -> (StatusCode, String, Option<String>) {
    let mut request = if body.is_some() { Request::post(route) } else { Request::get(route) };
    if let Some(cookie) = cookie {
        request = request.header("cookie", cookie);
    }
    if let Some(key) = auth {
        request = request
            .header("authorization", format!("Bearer {key}"))
            .header("content-type", "application/json")
            .header("accept", "application/json, text/event-stream");
    }
    let body = body.map_or_else(Body::empty, |value| Body::from(value.to_string()));
    let response = app.clone().oneshot(request.body(body).unwrap()).await.unwrap();
    let status = response.status();
    let location = response.headers().get("location").and_then(|v| v.to_str().ok()).map(str::to_string);
    let bytes = response.into_body().collect().await.unwrap().to_bytes();
    (status, String::from_utf8_lossy(&bytes).to_string(), location)
}

async fn put_page(app: &axum::Router, key: &str, html: &str) -> String {
    let call = json!({"jsonrpc": "2.0", "id": 1, "method": "tools/call", "params": {"name": "file_put", "arguments": {
        "space": "sport", "name": "seance.app.html", "mime": "text/html",
        "base64": base64::engine::general_purpose::STANDARD.encode(html)}}});
    let (_, body, _) = send(app, "/mcp", None, Some(key), Some(call)).await;
    let body = body.lines().find_map(|line| line.strip_prefix("data: ")).map_or(body.clone(), str::to_string);
    let result: Value = serde_json::from_str(&body).unwrap();
    let text = result["result"]["content"][0]["text"].as_str().unwrap();
    serde_json::from_str::<Value>(text).unwrap()["id"].as_str().unwrap().to_string()
}

#[test]
fn a_route_entry_names_a_space_and_an_application_page() {
    use arcula_server::apps::app_route;
    let routes = "seance=sport/seance.app.html; notes=perso/notes.app.html";
    assert_eq!(app_route(routes, "seance"), Some(("sport".into(), "seance.app.html".into())));
    assert_eq!(app_route(routes, "notes"), Some(("perso".into(), "notes.app.html".into())));
    assert_eq!(app_route(routes, "autre"), None);
    assert_eq!(app_route("x=sport/notes.md", "x"), None, "only application pages");
    assert_eq!(app_route("x=sport/a/b.app.html", "x"), None);
    assert_eq!(app_route("", "x"), None);
}

#[tokio::test]
async fn the_short_address_opens_the_latest_page_and_keeps_the_query() {
    // Set before the router exists; this binary holds no other test that reads it.
    std::env::set_var("ARCULA_APP_ROUTES", "seance=sport/seance.app.html");
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("arcula.db");
    let store = arcula_core::Store::open(&path).unwrap();
    store.create_account("alice", None).unwrap();
    store.set_setting("storage", "sqlite").unwrap();
    let cookie = format!("arcula_session={}; arcula_csrf=c", store.create_session("alice", 3600).unwrap());
    let key = store.create_key("alice", None).unwrap();
    let app = arcula_server::router_at(store, true, path);
    let call = json!({"jsonrpc": "2.0", "id": 1, "method": "tools/call", "params": {"name": "space_create", "arguments": {"name": "sport"}}});
    send(&app, "/mcp", None, Some(&key), Some(call)).await;

    // Not configured, or not yet published: a clean 404.
    let (status, _, _) = send(&app, "/apps/inconnue/", Some(&cookie), None, None).await;
    assert_eq!(status, StatusCode::NOT_FOUND);
    let (status, _, _) = send(&app, "/apps/seance/", Some(&cookie), None, None).await;
    assert_eq!(status, StatusCode::NOT_FOUND);

    put_page(&app, &key, "<html><head><title>V1</title></head><body>v1</body></html>").await;
    let second = put_page(&app, &key, "<html><head><title>V2</title></head><body>v2</body></html>").await;

    // Same sign-in as /app: no session, back to the sign-in page.
    let (status, _, location) = send(&app, "/apps/seance/", None, None, None).await;
    assert!(status.is_redirection());
    assert_eq!(location.as_deref(), Some("/"));

    for route in ["/apps/seance/", "/apps/seance"] {
        let (status, _, location) = send(&app, route, Some(&cookie), None, None).await;
        assert!(status.is_redirection(), "{route} {status}");
        assert_eq!(location.unwrap(), format!("/app/page/sport/{second}"), "the latest version");
    }
    let (_, _, location) = send(&app, "/apps/seance/?demo=1", Some(&cookie), None, None).await;
    let location = location.unwrap();
    assert_eq!(location, format!("/app/page/sport/{second}?demo=1"));
    // The query reaches the sandboxed content, which reads its own address.
    let (status, html, _) = send(&app, &location, Some(&cookie), None, None).await;
    assert_eq!(status, StatusCode::OK);
    assert!(html.contains(&format!("src=\"/app/page/sport/{second}/contenu?demo=1\"")), "{html}");
    let (status, content, _) = send(&app, &format!("/app/page/sport/{second}/contenu?demo=1"), Some(&cookie), None, None).await;
    assert_eq!(status, StatusCode::OK);
    assert!(content.contains("v2"));
    // A hostile query stays inside the attribute value.
    let (_, html, _) = send(&app, &format!("/app/page/sport/{second}?a=%22%3E%3Cb%3E&b=1"), Some(&cookie), None, None).await;
    assert!(html.contains("contenu?a=%22%3E%3Cb%3E&amp;b=1\"") && !html.contains("<b>"), "{html}");
}
