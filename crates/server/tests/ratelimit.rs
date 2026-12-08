// SPDX-License-Identifier: AGPL-3.0-only
use std::net::SocketAddr;

use axum::body::Body;
use axum::extract::connect_info::ConnectInfo;
use axum::http::{Request, StatusCode};
use tower::ServiceExt;

async fn status(app: &axum::Router, path: &str, forwarded: Option<&str>) -> StatusCode {
    let mut request = Request::post(path).header("content-type", "application/x-www-form-urlencoded");
    if let Some(ip) = forwarded {
        request = request.header("x-forwarded-for", ip).header("x-forwarded-proto", "https");
    }
    app.clone().oneshot(request.body(Body::from("account=x&password=y")).unwrap()).await.unwrap().status()
}

#[tokio::test]
async fn sign_in_attempts_through_the_proxy_are_limited_per_client_but_local_ones_are_not() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("arcula.db");
    let store = arcula_core::Store::open(&path).unwrap();
    let app = arcula_server::router_at(store, false, path)
        .layer(axum::Extension(ConnectInfo(SocketAddr::from(([172, 27, 0, 2], 4242)))));
    for _ in 0..20 {
        assert_ne!(status(&app, "/login", Some("203.0.113.7")).await, StatusCode::TOO_MANY_REQUESTS);
    }
    assert_eq!(status(&app, "/login", Some("203.0.113.7")).await, StatusCode::TOO_MANY_REQUESTS);
    // Another client, and a local one without proxy header, are not affected.
    assert_ne!(status(&app, "/login", Some("203.0.113.8")).await, StatusCode::TOO_MANY_REQUESTS);
    for _ in 0..40 {
        assert_ne!(status(&app, "/login", None).await, StatusCode::TOO_MANY_REQUESTS);
    }
}
