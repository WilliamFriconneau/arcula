// SPDX-License-Identifier: AGPL-3.0-only
//! Coffres et chemins : noms courts en alias, descendants, clés aux anciens noms, page du jour.
#[path = "common/scratch.rs"]
mod scratch;
use std::net::SocketAddr;

use axum::body::Body;
use axum::extract::connect_info::ConnectInfo;
use axum::http::Request;
use http_body_util::BodyExt;
use serde_json::{json, Value};
use tower::ServiceExt;

const DAY: &str = "2026-12-09";

async fn call(app: &axum::Router, key: &str, name: &str, args: Value) -> Result<Value, Value> {
    let response = app
        .clone()
        .oneshot(
            Request::post("/mcp")
                .header("authorization", format!("Bearer {key}"))
                .header("content-type", "application/json")
                .body(Body::from(
                    json!({ "jsonrpc": "2.0", "id": 1, "method": "tools/call", "params": { "name": name, "arguments": args } })
                        .to_string(),
                ))
                .unwrap(),
        )
        .await
        .unwrap();
    let bytes = response.into_body().collect().await.unwrap().to_bytes();
    let value: Value = serde_json::from_slice(&bytes).unwrap();
    let text: Value =
        serde_json::from_str(value["result"]["content"][0]["text"].as_str().unwrap_or_else(|| panic!("{name}: {value}"))).unwrap();
    if value["result"]["isError"] == true {
        Err(text)
    } else {
        Ok(text)
    }
}

struct Fixture {
    dir: std::path::PathBuf,
    app: axum::Router,
    admin: String,
}

/// Données inventées : « sante » (id interne `health`) a deux enfants ; « ancien-nom » vise `inbox2`.
async fn fixture() -> Fixture {
    let (dir, guard) = scratch::scratch();
    let path = dir.join("arcula.db");
    let store = arcula_core::Store::open(&path).unwrap();
    store.create_account("alice", None).unwrap();
    let (admin, _) = store.create_key_full("alice", "poste", "admin", None, None).unwrap();
    let app = scratch::keep(arcula_server::router_at(store, false, path), guard)
        .layer(axum::Extension(ConnectInfo(SocketAddr::from(([127, 0, 0, 1], 4242)))));
    let f = Fixture { dir, app, admin };
    for (name, parent) in [("health", None), ("owner-kalios", Some("health")), ("owner-sante", Some("health")), ("inbox2", None), ("maison", None)] {
        let mut args = json!({ "name": name });
        if let Some(parent) = parent {
            args["parent"] = json!(parent);
        }
        f.admin("space_create", args).await.unwrap();
    }
    f.admin("daily_alias_set", json!({ "alias": "sante", "space": "health" })).await.unwrap();
    f.admin("daily_alias_set", json!({ "alias": "kalios", "space": "owner-kalios" })).await.unwrap();
    f.admin("daily_alias_set", json!({ "alias": "ancien-nom", "space": "inbox2" })).await.unwrap();
    f
}

impl Fixture {
    async fn admin(&self, name: &str, args: Value) -> Result<Value, Value> {
        call(&self.app, &self.admin, name, args).await
    }
    fn key(&self, spaces: &str) -> String {
        let meta = arcula_core::Store::open(self.dir.join("arcula.db")).unwrap();
        meta.create_key_full("alice", "limitee", "memory", None, Some(spaces)).unwrap().0
    }
    async fn count(&self, space: &str) -> usize {
        self.admin("list", json!({ "space": space })).await.unwrap()["items"].as_array().map_or(0, Vec::len)
    }
    async fn page(&self) -> String {
        let meta = arcula_core::Store::open(self.dir.join("arcula.db")).unwrap();
        let cookie = format!("arcula_session={}; arcula_csrf=c", meta.create_session("alice", 3600).unwrap());
        let response = self
            .app
            .clone()
            .oneshot(Request::get(format!("/journal?date={DAY}")).header("cookie", cookie).body(Body::empty()).unwrap())
            .await
            .unwrap();
        String::from_utf8(response.into_body().collect().await.unwrap().to_bytes().to_vec()).unwrap()
    }
}

#[tokio::test]
async fn a_short_name_reaches_the_same_space_as_the_internal_id() {
    let f = fixture().await;
    f.admin("remember", json!({ "space": "sante", "text": "t b" })).await.unwrap();
    assert_eq!(f.count("health").await, 1);
    assert_eq!(f.count("sante").await, 1);
}

#[tokio::test]
async fn reading_a_vault_includes_its_descendants_and_search_too() {
    let f = fixture().await;
    f.admin("remember", json!({ "space": "owner-kalios", "text": "sommeil dort bien" })).await.unwrap();
    f.admin("remember", json!({ "space": "maison", "text": "autre dort bien aussi" })).await.unwrap();
    assert_eq!(f.count("sante").await, 1, "la note de l'enfant est dans le coffre");
    assert_eq!(f.count("kalios").await, 1);
    let found = f.admin("memory_search", json!({ "query": "dort", "space": "sante" })).await.unwrap();
    assert!(found.to_string().contains("sommeil") && !found.to_string().contains("autre"), "{found}");
}

#[tokio::test]
async fn a_key_granted_an_old_name_works_with_the_short_name_and_the_id() {
    let f = fixture().await;
    let key = f.key("ancien-nom");
    call(&f.app, &key, "remember", json!({ "space": "inbox2", "text": "a b" })).await.unwrap();
    call(&f.app, &key, "remember", json!({ "space": "ancien-nom", "text": "c d" })).await.unwrap();
    assert!(call(&f.app, &key, "remember", json!({ "space": "maison", "text": "x y" })).await.is_err());
    assert_eq!(f.count("inbox2").await, 2);
}

#[tokio::test]
async fn a_path_goes_to_its_deepest_space_and_an_unknown_end_stays_a_tag() {
    let f = fixture().await;
    f.admin("daily_append", json!({ "date": DAY, "text": "- bonne nuit #sante/kalios\n- un autre #sante/nouveau-sujet" })).await.unwrap();
    assert_eq!(f.count("owner-kalios").await, 1);
    let direct = f.admin("list", json!({ "space": "health", "full": true })).await.unwrap();
    assert!(direct.to_string().contains("sante/nouveau-sujet"), "{direct}");
}

#[tokio::test]
async fn the_page_shows_every_vault_and_child_flat() {
    let f = fixture().await;
    let html = f.page().await;
    assert!(html.contains("data-tag=\"maison\""), "{html}");
    assert!(html.contains("data-tag=\"sante\""), "{html}");
    assert!(html.contains("data-tag=\"sante/kalios\""), "{html}");
    let chips = chips_of(&html);
    assert!(chips.contains("data-tag=\"sante/kalios\"") && !chips.contains("<details") && !chips.contains("<summary"), "rien ne se plie ni ne se déplie dans les puces : {html}");
    assert!(!html.contains("data-tag=\"owner-kalios\""), "le coffre de rattachement reste caché");
    assert!(html.contains("id=\"journal-suggest\""), "{html}");
}

#[tokio::test]
async fn the_configured_vaults_replace_the_default_roots_and_stay_visible() {
    let f = fixture().await;
    let meta = arcula_core::Store::open(f.dir.join("arcula.db")).unwrap();
    meta.set_setting(
        "vaults:alice",
        &json!([{ "space": "health", "name": "sante" }, { "space": "maison", "folded": true }]).to_string(),
    )
    .unwrap();
    let html = f.page().await;
    assert!(html.contains("data-tag=\"sante\""), "{html}");
    assert!(html.contains("data-tag=\"maison\"") && !chips_of(&html).contains("<details"), "{html}");
    assert!(!html.contains("data-tag=\"inbox2\""), "un coffre non configuré ne s'affiche pas");
}

#[tokio::test]
async fn an_alias_cannot_hide_a_live_space_and_a_retired_child_stays_out() {
    let f = fixture().await;
    assert!(f.admin("daily_alias_set", json!({ "alias": "maison", "space": "health" })).await.is_err());
    f.admin("space_create", json!({ "name": "vieux", "parent": "health" })).await.unwrap();
    f.admin("space_retire", json!({ "space": "vieux" })).await.unwrap();
    f.admin("remember", json!({ "space": "owner-kalios", "text": "vivante" })).await.unwrap();
    assert_eq!(f.count("sante").await, 1);
    assert!(f.page().await.contains("<div id=\"journal-chips\">"));
}

#[tokio::test]
async fn the_janitor_proposes_without_changing_anything() {
    let f = fixture().await;
    let meta = arcula_core::Store::open(f.dir.join("arcula.db")).unwrap();
    meta.set_setting("vaults:alice", &json!([{ "space": "health", "name": "sante" }]).to_string()).unwrap();
    f.admin("remember", json!({ "space": "maison", "text": "x", "tags": ["Sante", "sleep", "libre", "sante/sommeil"] })).await.unwrap();
    // The registry arrives after the note: a note written now would already carry the canonical tag.
    meta.set_setting("tag_synonyms:alice", &json!({ "sleep": "sommeil" }).to_string()).unwrap();
    let before = f.count("maison").await;
    let review = f.admin("janitor_review", json!({})).await.unwrap();
    let proposals = review["tag_proposals"].as_array().unwrap();
    let has = |kind: &str, key: &str, value: &str| proposals.iter().any(|p| p["kind"] == kind && p[key] == value);
    assert!(has("space_outside_tree", "space", "maison"), "{review}");
    assert!(has("tag_variant", "tag", "Sante"), "{review}");
    assert!(has("tag_synonym", "tag", "sleep"), "{review}");
    assert!(has("tag_outside_tree", "tag", "libre"), "{review}");
    assert!(!proposals.iter().any(|p| p["tag"] == "sante/sommeil"), "un chemin sous un coffre est rattaché");
    assert_eq!(f.count("maison").await, before, "rien n'est modifié");
}

#[tokio::test]
async fn the_logo_is_public_and_the_pages_link_the_icons() {
    let f = fixture().await;
    for (path, kind) in [("/logo.svg", "image/svg+xml"), ("/favicon-32.png", "image/png"), ("/apple-touch-icon.png", "image/png")] {
        let response = f.app.clone().oneshot(Request::get(path).body(Body::empty()).unwrap()).await.unwrap();
        assert_eq!(response.status(), 200, "{path}");
        assert_eq!(response.headers()["content-type"], kind);
    }
    let html = f.page().await;
    assert!(html.contains("rel=\"apple-touch-icon\""), "{html}");
    assert!(html.contains("src=\"/logo.svg\""), "{html}");
}

/// The vault chips of the Journal editor, all shown flat (the editor itself may be folded).
fn chips_of(html: &str) -> &str {
    let start = html.find("<div id=\"journal-chips\">").expect("chips");
    let end = start + html[start..].find("</div>").expect("end of chips");
    &html[start..end]
}
