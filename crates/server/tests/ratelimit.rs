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

async fn get_status(app: &axum::Router, path: &str, forwarded: Option<&str>) -> StatusCode {
    let mut request = Request::get(path);
    if let Some(ip) = forwarded {
        request = request.header("x-forwarded-for", ip).header("x-forwarded-proto", "https");
    }
    app.clone().oneshot(request.body(Body::empty()).unwrap()).await.unwrap().status()
}

#[tokio::test]
async fn sign_in_pages_through_the_proxy_are_limited_per_client_but_local_ones_are_not() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("arcula.db");
    let store = arcula_core::Store::open(&path).unwrap();
    let app = arcula_server::router_at(store, false, path)
        .layer(axum::Extension(ConnectInfo(SocketAddr::from(([172, 27, 0, 2], 4242)))));
    for _ in 0..20 {
        assert_ne!(get_status(&app, "/authorize", Some("203.0.113.7")).await, StatusCode::TOO_MANY_REQUESTS);
    }
    assert_eq!(get_status(&app, "/authorize", Some("203.0.113.7")).await, StatusCode::TOO_MANY_REQUESTS);
    // Another client, and a local one without proxy header, are not affected.
    assert_ne!(get_status(&app, "/authorize", Some("203.0.113.8")).await, StatusCode::TOO_MANY_REQUESTS);
    for _ in 0..40 {
        assert_ne!(get_status(&app, "/authorize", None).await, StatusCode::TOO_MANY_REQUESTS);
    }
}

#[tokio::test]
async fn ten_failed_sign_ins_from_one_client_block_it_even_with_other_account_names() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("arcula.db");
    let store = arcula_core::Store::open(&path).unwrap();
    let app = arcula_server::router_at(store, false, path)
        .layer(axum::Extension(ConnectInfo(SocketAddr::from(([172, 27, 0, 2], 4242)))));
    // Each attempt uses a different account name, so the per-account limit never trips.
    for index in 0..10 {
        let request = Request::post("/login")
            .header("content-type", "application/x-www-form-urlencoded")
            .header("x-forwarded-for", "203.0.113.20")
            .header("x-forwarded-proto", "https")
            .body(Body::from(format!("account=essai{index}&password=y")))
            .unwrap();
        let answer = app.clone().oneshot(request).await.unwrap().status();
        assert_ne!(answer, StatusCode::TOO_MANY_REQUESTS, "attempt {index}");
    }
    let blocked = Request::post("/login")
        .header("content-type", "application/x-www-form-urlencoded")
        .header("x-forwarded-for", "203.0.113.20")
        .header("x-forwarded-proto", "https")
        .body(Body::from("account=autre&password=y"))
        .unwrap();
    // 10 failures within a minute: the sign-in budget (20 per minute) is not what stops this one.
    assert_eq!(app.clone().oneshot(blocked).await.unwrap().status(), StatusCode::TOO_MANY_REQUESTS);
    assert_ne!(status(&app, "/login", Some("203.0.113.21")).await, StatusCode::TOO_MANY_REQUESTS);
}
