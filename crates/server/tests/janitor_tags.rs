// SPDX-License-Identifier: AGPL-3.0-only
//! Janitor : normalisation en masse des étiquettes synonymes, réversible (données inventées).
use std::net::SocketAddr;

use axum::body::Body;
use axum::extract::connect_info::ConnectInfo;
use axum::http::Request;
use http_body_util::BodyExt;
use serde_json::{json, Value};
use tower::ServiceExt;

async fn call(app: &axum::Router, key: &str, name: &str, args: Value) -> Result<Value, Value> {
    let response = app
        .clone()
        .oneshot(
            Request::post("/mcp")
                .header("authorization", format!("Bearer {key}"))
                .header("content-type", "application/json")
                .body(Body::from(
                    json!({ "jsonrpc": "2.0", "id": 1, "method": "tools/call", "params": { "name": name, "arguments": args } }).to_string(),
                ))
                .unwrap(),
        )
        .await
        .unwrap();
    let bytes = response.into_body().collect().await.unwrap().to_bytes();
    let value: Value = serde_json::from_slice(&bytes).unwrap();
    let text: Value = serde_json::from_str(value["result"]["content"][0]["text"].as_str().unwrap_or_else(|| panic!("{name}: {value}"))).unwrap();
    if value["result"]["isError"] == true {
        Err(text)
    } else {
        Ok(text)
    }
}

struct F {
    dir: std::path::PathBuf,
    app: axum::Router,
    key: String,
    ids: Vec<String>,
}

/// a: [load] ; b: [load, charge] ; c: [meeting, x] ; d: [load] mais retirée ; e: [autre]
async fn fixture() -> F {
    let dir = std::env::temp_dir().join(format!("arcula-jt-{}", uuid::Uuid::new_v4().simple()));
    std::fs::create_dir_all(&dir).unwrap();
    let path = dir.join("arcula.db");
    let store = arcula_core::Store::open(&path).unwrap();
    store.create_account("alice", None).unwrap();
    let (key, _) = store.create_key_full("alice", "poste", "admin", None, None).unwrap();
    let registry_path = path.clone();
    let app = arcula_server::router_at(store, false, path)
        .layer(axum::Extension(ConnectInfo(SocketAddr::from(([127, 0, 0, 1], 4242)))));
    call(&app, &key, "space_create", json!({ "name": "inbox" })).await.unwrap();
    let mut ids = Vec::new();
    for (text, tags) in [
        ("alpha premier sujet", json!(["load"])),
        ("bravo deuxième sujet", json!(["load", "charge"])),
        ("charlie troisième sujet", json!(["meeting", "x"])),
        ("delta quatrième sujet", json!(["load"])),
        ("echo cinquième sujet", json!(["autre"])),
    ] {
        let r = call(&app, &key, "remember", json!({ "space": "inbox", "text": text, "tags": tags })).await.unwrap();
        ids.push(r["fact"]["id"].as_str().unwrap().to_string());
    }
    call(&app, &key, "retire", json!({ "id": ids[3] })).await.unwrap();
    // The registry is filled after the notes are written: they stand for notes written before it existed
    // (a note written with an alias now already gets the canonical tag).
    arcula_core::Store::open(&registry_path)
        .unwrap()
        .set_setting("tag_synonyms:alice", r#"{"load":"charge","meeting":"reunion"}"#)
        .unwrap();
    F { dir, app, key, ids }
}

impl F {
    async fn tags(&self, n: usize) -> Vec<String> {
        let r = call(&self.app, &self.key, "read", json!({ "id": self.ids[n] })).await.unwrap();
        let mut tags: Vec<String> = r["tags"].as_array().unwrap_or_else(|| panic!("{r}")).iter().map(|t| t.as_str().unwrap().to_string()).collect();
        tags.sort();
        tags
    }
    async fn run(&self, args: Value) -> Value {
        call(&self.app, &self.key, "janitor_run", args).await.unwrap()
    }
    async fn active(&self) -> u64 {
        call(&self.app, &self.key, "stats", json!({})).await.unwrap()["active"].as_u64().unwrap()
    }
}

fn s(items: &[&str]) -> Vec<String> {
    items.iter().map(|i| i.to_string()).collect()
}

#[tokio::test]
async fn a_dry_run_changes_nothing_and_counts_what_it_would_rewrite() {
    let f = fixture().await;
    let report = f.run(json!({ "apply": false })).await;
    assert_eq!(report["tag_synonyms"]["notes"], 3, "{report}");
    assert_eq!(f.tags(0).await, s(&["load"]));
}

#[tokio::test]
async fn apply_rewrites_synonym_tags_in_bulk_without_losing_or_touching_other_notes() {
    let f = fixture().await;
    let before = f.active().await;
    let report = f.run(json!({ "apply": true })).await;
    assert_eq!(report["tag_synonyms"]["notes"], 3, "{report}");
    assert_eq!(f.tags(0).await, s(&["charge"]));
    assert_eq!(f.tags(1).await, s(&["charge"]), "pas de doublon d'étiquette");
    assert_eq!(f.tags(2).await, s(&["reunion", "x"]));
    assert_eq!(f.tags(4).await, s(&["autre"]));
    assert_eq!(f.active().await, before, "aucune note ajoutée ni retirée");
    // The retired note is not rewritten, and a second pass finds nothing to do.
    let again = f.run(json!({ "apply": true })).await;
    assert_eq!(again["tag_synonyms"]["notes"], 0, "{again}");
    // The journal keeps the rewrites under their own actor, and the chain is intact.
    let store = arcula_core::Store::open(f.dir.join("accounts/alice/arcula.db")).unwrap();
    store.verify_chain().unwrap();
    let rewrites = store.events().unwrap().iter().filter(|e| e.actor.starts_with("janitor:tag-synonym:")).count();
    assert_eq!(rewrites, 3);
    let review = call(&f.app, &f.key, "janitor_review", json!({})).await.unwrap();
    assert!(!review.to_string().contains("tag_synonym"), "plus de synonyme à proposer : {review}");
}

#[tokio::test]
async fn undo_by_old_tag_or_by_batch_brings_the_old_tags_back() {
    let f = fixture().await;
    let report = f.run(json!({ "apply": true })).await;
    let batch = report["tag_synonyms"]["batch"].as_str().unwrap().to_string();
    let undone = f.run(json!({ "undo": "load" })).await;
    assert_eq!(undone["undone"], 2, "{undone}");
    assert_eq!(f.tags(0).await, s(&["load"]));
    assert_eq!(f.tags(1).await, s(&["charge", "load"]), "l'étiquette déjà présente est conservée");
    assert_eq!(f.tags(2).await, s(&["reunion", "x"]), "l'autre motif reste appliqué");
    let rest = f.run(json!({ "undo": batch })).await;
    assert_eq!(rest["undone"], 1, "{rest}");
    assert_eq!(f.tags(2).await, s(&["meeting", "x"]));
    let store = arcula_core::Store::open(f.dir.join("accounts/alice/arcula.db")).unwrap();
    store.verify_chain().unwrap();
}

#[tokio::test]
async fn undo_keeps_what_was_edited_after_the_pass() {
    let f = fixture().await;
    f.run(json!({ "apply": true })).await;
    call(&f.app, &f.key, "tags_set", json!({ "id": f.ids[0], "tags": ["charge", "extra"] })).await.unwrap();
    f.run(json!({ "undo": "load" })).await;
    assert_eq!(f.tags(0).await, s(&["extra", "load"]));
}
