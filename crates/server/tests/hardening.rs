// SPDX-License-Identifier: AGPL-3.0-only
//! Hardening: import access, GET /mcp, CORS, refresh-token reuse, client cap.

use axum::body::Body;
use axum::http::{Request, StatusCode};
use http_body_util::BodyExt;
use serde_json::{json, Value};
use tower::ServiceExt;

const CHALLENGE: &str = "E9Melhoa2OwvFrEMTJguCHaoeK1t8URWbuGJSstw-cM";

struct Fixture {
    app: axum::Router,
    owner_cookie: String,
    member_cookie: String,
    key: String,
    path: std::path::PathBuf,
    _dir: tempfile::TempDir,
}

fn fixture() -> Fixture {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("arcula.db");
    let store = arcula_core::Store::open(&path).unwrap();
    store.create_account("alice", None).unwrap();
    store.create_account("bob", None).unwrap();
    let owner = store.create_session("alice", 3600).unwrap();
    let member = store.create_session("bob", 3600).unwrap();
    let key = store.create_key("alice", Some("assistant")).unwrap();
    Fixture {
        app: arcula_server::router_at(store, true, path.clone()),
        owner_cookie: format!("arcula_session={owner}"),
        member_cookie: format!("arcula_session={member}"),
        key,
        path,
        _dir: dir,
    }
}

async fn send(app: &axum::Router, request: Request<Body>) -> (StatusCode, axum::http::HeaderMap, String) {
    let response = app.clone().oneshot(request).await.unwrap();
    let status = response.status();
    let headers = response.headers().clone();
    let bytes = response.into_body().collect().await.unwrap().to_bytes();
    (status, headers, String::from_utf8_lossy(&bytes).to_string())
}

#[tokio::test]
async fn import_is_owner_only_and_status_needs_a_session() {
    let f = fixture();
    for (method, path) in [("GET", "/import"), ("POST", "/import/server")] {
        let request = |cookie: &str| {
            Request::builder()
                .method(method)
                .uri(path)
                .header("cookie", cookie)
                .header("content-type", "application/x-www-form-urlencoded")
                .body(Body::from("_csrf=x"))
                .unwrap()
        };
        let (status, _, _) = send(&f.app, request(&f.member_cookie)).await;
        assert_eq!(status, StatusCode::FORBIDDEN, "{method} {path} member");
    }
    let (status, _, _) = send(&f.app, Request::get("/import/status").body(Body::empty()).unwrap()).await;
    assert_eq!(status, StatusCode::UNAUTHORIZED);
    let (status, _, _) = send(
        &f.app,
        Request::get("/import/status").header("cookie", &f.member_cookie).body(Body::empty()).unwrap(),
    )
    .await;
    assert_eq!(status, StatusCode::UNAUTHORIZED);
    let (status, _, _) = send(
        &f.app,
        Request::get("/import/status").header("cookie", &f.owner_cookie).body(Body::empty()).unwrap(),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
}

#[tokio::test]
async fn get_mcp_is_401_without_token_and_405_with_one() {
    let f = fixture();
    let (status, headers, _) = send(&f.app, Request::get("/mcp").body(Body::empty()).unwrap()).await;
    assert_eq!(status, StatusCode::UNAUTHORIZED);
    assert!(headers.get("www-authenticate").is_some());
    let (status, headers, _) = send(
        &f.app,
        Request::get("/mcp").header("authorization", format!("Bearer {}", f.key)).body(Body::empty()).unwrap(),
    )
    .await;
    assert_eq!(status, StatusCode::METHOD_NOT_ALLOWED);
    assert_eq!(headers.get("allow").unwrap(), "POST");
    let (status, _, body) = send(&f.app, Request::get("/mcp/info").body(Body::empty()).unwrap()).await;
    assert_eq!(status, StatusCode::OK);
    assert!(!body.is_empty());
}

#[tokio::test]
async fn cors_allows_claude_ai_only_and_never_a_wildcard() {
    let f = fixture();
    for path in ["/mcp", "/token", "/register", "/.well-known/oauth-authorization-server"] {
        let (status, headers, _) = send(
            &f.app,
            Request::builder()
                .method("OPTIONS")
                .uri(path)
                .header("origin", "https://claude.ai")
                .header("access-control-request-method", "POST")
                .header("access-control-request-headers", "authorization")
                .body(Body::empty())
                .unwrap(),
        )
        .await;
        assert!(status.is_success(), "{path} {status}");
        assert_eq!(headers.get("access-control-allow-origin").unwrap(), "https://claude.ai", "{path}");
        assert!(headers.get("access-control-allow-headers").unwrap().to_str().unwrap().contains("Authorization"));
    }
    let (_, headers, _) = send(
        &f.app,
        Request::get("/mcp").header("origin", "https://evil.example").body(Body::empty()).unwrap(),
    )
    .await;
    assert!(headers.get("access-control-allow-origin").is_none());
    let (status, headers, _) = send(
        &f.app,
        Request::builder()
            .method("OPTIONS")
            .uri("/mcp")
            .header("origin", "https://evil.example")
            .body(Body::empty())
            .unwrap(),
    )
    .await;
    assert!(headers.get("access-control-allow-origin").is_none(), "{status}");
    let (_, headers, _) = send(&f.app, Request::get("/mcp").header("origin", "https://claude.ai").body(Body::empty()).unwrap()).await;
    assert_ne!(headers.get("access-control-allow-origin").map(|v| v.to_str().unwrap()), Some("*"));
    // Pages with a session are not opened to any origin.
    let (_, headers, _) = send(&f.app, Request::get("/app").header("origin", "https://claude.ai").body(Body::empty()).unwrap()).await;
    assert!(headers.get("access-control-allow-origin").is_none());
}

#[test]
fn refresh_reuse_revokes_the_family_and_a_wrong_client_does_not_consume() {
    let dir = tempfile::tempdir().unwrap();
    let store = arcula_core::Store::open(&dir.path().join("a.db")).unwrap();
    store.create_account("alice", None).unwrap();
    let client = store.oauth_add_client("c1", &["https://a.example/cb".into()], None).unwrap();
    let other = store.oauth_add_client("c2", &["https://b.example/cb".into()], None).unwrap();
    let r1 = store.oauth_issue_token(&client, "alice", "read", "refresh", 3600).unwrap();
    // Another client presenting it: refused, not consumed.
    assert!(store.oauth_take_refresh(&r1, &other).unwrap().is_none());
    assert!(store.oauth_take_refresh(&r1, &client).unwrap().is_some());
    // The next token of the family, then a replay of the first one.
    let r2 = store.oauth_issue_token(&client, "alice", "read", "refresh", 3600).unwrap();
    let a2 = store.oauth_issue_token(&client, "alice", "read", "access", 3600).unwrap();
    assert!(store.oauth_take_refresh(&r1, &client).unwrap().is_none());
    assert!(store.oauth_take_refresh(&r2, &client).unwrap().is_none(), "family revoked");
    let _ = a2;
}

#[test]
fn unused_clients_are_purged_and_counted() {
    let dir = tempfile::tempdir().unwrap();
    let store = arcula_core::Store::open(&dir.path().join("a.db")).unwrap();
    store.create_account("alice", None).unwrap();
    let used = store.oauth_add_client("used", &["https://a.example/cb".into()], None).unwrap();
    store.oauth_issue_token(&used, "alice", "read", "refresh", 3600).unwrap();
    store.oauth_add_client("idle", &["https://a.example/cb".into()], None).unwrap();
    assert_eq!(store.oauth_client_count().unwrap(), 2);
    assert_eq!(store.oauth_purge_unused_clients(arcula_core::now() - 10).unwrap(), 0);
    assert_eq!(store.oauth_purge_unused_clients(arcula_core::now() + 10).unwrap(), 1);
    assert_eq!(store.oauth_client_count().unwrap(), 1);
}

#[tokio::test]
async fn registration_refuses_prefix_lookalike_redirects_and_caps_clients() {
    let f = fixture();
    let register = |uri: &str| {
        Request::post("/register")
            .header("content-type", "application/json")
            .body(Body::from(json!({ "client_name": "x", "redirect_uris": [uri] }).to_string()))
            .unwrap()
    };
    let (status, _, _) = send(&f.app, register("http://localhostevil.com/cb")).await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    let (status, _, _) = send(&f.app, register("http://localhost:1234/cb")).await;
    assert_eq!(status, StatusCode::CREATED);
    // Fill up to the cap directly, then registration is refused.
    {
        let store = arcula_core::Store::open(&f.path).unwrap();
        for _ in 0..300 {
            store.oauth_add_client("fill", &["https://a.example/cb".into()], None).unwrap();
        }
    }
    let (status, _, body) = send(&f.app, register("http://localhost:1234/cb")).await;
    assert_eq!(status, StatusCode::TOO_MANY_REQUESTS, "{body}");
    let _: Value = json!(CHALLENGE);
}
