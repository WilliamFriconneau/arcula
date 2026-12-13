// SPDX-License-Identifier: AGPL-3.0-only
//! Page unique « Validate the proposed setup » : pré-remplie, à plat, appliquée une seule fois.
#[path = "common/scratch.rs"]
mod scratch;
use std::net::SocketAddr;

use axum::body::Body;
use axum::extract::connect_info::ConnectInfo;
use axum::http::Request;
use http_body_util::BodyExt;
use tower::ServiceExt;

struct Fixture {
    dir: std::path::PathBuf,
    app: axum::Router,
    cookie: String,
}

fn fixture() -> Fixture {
    let (dir, guard) = scratch::scratch();
    let path = dir.join("arcula.db");
    let store = arcula_core::Store::open(&path).unwrap();
    store.create_account("alice", None).unwrap();
    let cookie = format!("arcula_session={}; arcula_csrf=c", store.create_session("alice", 3600).unwrap());
    let app = scratch::keep(arcula_server::router_at(store, false, path), guard)
        .layer(axum::Extension(ConnectInfo(SocketAddr::from(([127, 0, 0, 1], 4242)))));
    Fixture { dir, app, cookie }
}

impl Fixture {
    async fn get(&self, uri: &str) -> (u16, Option<String>, String) {
        let r = self.app.clone().oneshot(Request::get(uri).header("cookie", &self.cookie).body(Body::empty()).unwrap()).await.unwrap();
        out(r).await
    }
    async fn post(&self, form: &str) -> (u16, Option<String>, String) {
        let r = self
            .app
            .clone()
            .oneshot(
                Request::post("/app/validate")
                    .header("cookie", &self.cookie)
                    .header("content-type", "application/x-www-form-urlencoded")
                    .body(Body::from(form.to_string()))
                    .unwrap(),
            )
            .await
            .unwrap();
        out(r).await
    }
    fn setting(&self, key: &str) -> Option<String> {
        arcula_core::Store::open(self.dir.join("arcula.db")).unwrap().setting(key).unwrap()
    }
}

async fn out(r: axum::response::Response) -> (u16, Option<String>, String) {
    let status = r.status().as_u16();
    let location = r.headers().get("location").and_then(|v| v.to_str().ok()).map(str::to_string);
    (status, location, String::from_utf8(r.into_body().collect().await.unwrap().to_bytes().to_vec()).unwrap())
}

#[tokio::test]
async fn the_page_is_one_flat_prefilled_window_with_validate_and_adjust() {
    let f = fixture();
    let (status, _, html) = f.get("/app/validate").await;
    assert_eq!(status, 200, "{html}");
    assert!(html.contains("Validate the proposed setup"), "{html}");
    assert!(html.contains(">Validate<") && html.contains(">Adjust<"), "{html}");
    assert!(html.contains("A Health vault") && html.contains("Apple Health sync"), "{html}");
    assert!(!html[html.find("<main").unwrap_or(0)..].contains("<details") && !html[html.find("<main").unwrap_or(0)..].contains("<summary"), "rien ne se plie : {html}");
}

#[tokio::test]
async fn adjust_makes_the_choices_editable_with_both_sync_targets() {
    let f = fixture();
    let (_, _, html) = f.get("/app/validate?adjust=1").await;
    assert!(html.contains("type=\"checkbox\" name=\"daily_health\"") && html.contains("value=\"local\"") && html.contains("value=\"arcula\""), "{html}");
}

#[tokio::test]
async fn validate_applies_the_proposal_once_then_goes_to_the_app() {
    let f = fixture();
    let (status, location, _) = f.post("csrf=c").await;
    assert_eq!((status, location.as_deref()), (303, Some("/app")));
    let saved = f.setting("setup:alice").unwrap();
    assert!(saved.contains("\"validated\":true") && saved.contains("\"apple_health\":\"arcula\""), "{saved}");
    let (status, location, _) = f.get("/app/validate").await;
    assert_eq!((status, location.as_deref()), (303, Some("/app")), "déjà validée : plus de fenêtre");
}

#[tokio::test]
async fn adjusted_choices_are_kept_and_a_bad_csrf_changes_nothing() {
    let f = fixture();
    let (status, _, _) = f.post("csrf=nope&apple_health=local").await;
    assert_eq!(status, 403);
    assert!(f.setting("setup:alice").is_none());
    f.post("csrf=c&daily_health=1&apple_health=local").await;
    let saved = f.setting("setup:alice").unwrap();
    assert!(saved.contains("\"apple_health\":\"local\"") && saved.contains("\"health_vault\":false") && saved.contains("\"daily_health\":true"), "{saved}");
}

#[tokio::test]
async fn validating_adds_the_health_vault_to_a_configured_list_only() {
    let f = fixture();
    arcula_core::Store::open(f.dir.join("arcula.db")).unwrap().set_setting("vaults:alice", r#"[{"space":"maison"}]"#).unwrap();
    f.post("csrf=c").await;
    let vaults = f.setting("vaults:alice").unwrap();
    assert!(vaults.contains("maison") && vaults.contains("health"), "{vaults}");
}
