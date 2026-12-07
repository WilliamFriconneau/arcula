// SPDX-License-Identifier: AGPL-3.0-only
use axum::body::Body;
use axum::http::Request;
use http_body_util::BodyExt;
use serde_json::{json, Value};
use tower::ServiceExt;

async fn tool(app: &axum::Router, key: &str, name: &str, args: Value) -> (bool, Value) {
    let response = app
        .clone()
        .oneshot(
            Request::post("/mcp")
                .header("authorization", format!("Bearer {key}"))
                .header("content-type", "application/json")
                .body(Body::from(
                    json!({ "jsonrpc": "2.0", "id": 1, "method": "tools/call",
                            "params": { "name": name, "arguments": args } })
                    .to_string(),
                ))
                .unwrap(),
        )
        .await
        .unwrap();
    let bytes = response.into_body().collect().await.unwrap().to_bytes();
    let value: Value = serde_json::from_slice(&bytes).unwrap();
    let text = value["result"]["content"][0]["text"].as_str().unwrap();
    (
        value["result"]["isError"].as_bool().unwrap_or(false),
        serde_json::from_str(text).unwrap(),
    )
}

async fn setup() -> (axum::Router, String) {
    let dir = std::env::temp_dir().join(format!("arcula-parity-{}", uuid::Uuid::new_v4().simple()));
    std::fs::create_dir_all(&dir).unwrap();
    let path = dir.join("arcula.db");
    let store = arcula_core::Store::open(&path).unwrap();
    store.create_account("alice", None).unwrap();
    let (key, _) = store.create_key_full("alice", "poste", "admin", None, None).unwrap();
    (arcula_server::router_at(store, false, path), key)
}

#[tokio::test]
async fn memory_surface_end_to_end() {
    let (app, key) = setup().await;
    let (err, _) = tool(&app, &key, "space_create", json!({ "name": "proj", "label": "Projet" })).await;
    assert!(!err);
    let (err, _) = tool(&app, &key, "space_create", json!({ "name": "autre", "label": "Autre", "parent": "proj" })).await;
    assert!(!err);

    // remember, idempotent origin, linked copy
    let (_, first) = tool(&app, &key, "remember", json!({
        "space": "proj", "text": "Première version\nsuite", "tags": ["todo", "etat"],
        "origin": ["test", "n1"], "also_in": ["autre"]
    })).await;
    let id = first["fact"]["id"].as_str().unwrap().to_string();
    assert_eq!(first["outcome"], "created");
    assert_eq!(first["linked"].as_array().unwrap().len(), 1);
    let (_, again) = tool(&app, &key, "remember", json!({
        "space": "proj", "text": "Première version\nsuite", "origin": ["test", "n1"]
    })).await;
    assert_eq!(again["outcome"], "replayed");
    assert_eq!(again["fact"]["id"], id);

    // pin by prefix, then supersede keeps the pin on the new version only
    let (err, _) = tool(&app, &key, "pin", json!({ "id": &id[..8] })).await;
    assert!(!err);
    let (_, replaced) = tool(&app, &key, "supersede", json!({ "id": id, "text": "Seconde version", "reason": "maj" })).await;
    let new_id = replaced["fact"]["id"].as_str().unwrap().to_string();
    assert_ne!(new_id, id);
    assert_eq!(replaced["fact"]["pinned"], true);
    assert_eq!(replaced["fact"]["tags"], json!(["todo", "etat"]));
    let (_, old) = tool(&app, &key, "read", json!({ "id": id })).await;
    assert_eq!(old["status"], "superseded");
    assert_eq!(old["pinned"], false);

    // active notes only in list and recall; pinned filter finds the todo
    let (_, listed) = tool(&app, &key, "list", json!({ "space": "proj", "pinned": true })).await;
    assert_eq!(listed.as_array().unwrap().len(), 1);
    assert_eq!(listed[0]["id"], new_id);
    let (_, hits) = tool(&app, &key, "recall", json!({ "query": "version", "tags": ["todo"] })).await;
    assert!(hits.as_array().unwrap().iter().all(|n| n["status"] == "active"));
    let (_, hist) = tool(&app, &key, "history", json!({ "id": new_id })).await;
    assert_eq!(hist["versions"].as_array().unwrap().len(), 2);

    // tags, alias following supersede, confirm and review
    let (_, _) = tool(&app, &key, "tags_set", json!({ "id": new_id, "tags": ["etat"] })).await;
    let (_, _) = tool(&app, &key, "alias_set", json!({ "name": "ma-note", "id": new_id })).await;
    let (_, via_alias) = tool(&app, &key, "read", json!({ "id": "@ma-note" })).await;
    assert_eq!(via_alias["id"], new_id);
    let (err, confirmed) = tool(&app, &key, "confirm", json!({ "id": new_id })).await;
    assert!(!err, "{confirmed}");
    let (_, review) = tool(&app, &key, "review", json!({ "days": 1 })).await;
    assert_eq!(review["count"], 0);

    // move keeps the identifier, retire and restore round-trip
    let (_, moved) = tool(&app, &key, "move", json!({ "ids": [new_id], "to_space": "autre" })).await;
    assert_eq!(moved["moved"].as_array().unwrap().len(), 1);
    let (_, in_target) = tool(&app, &key, "list", json!({ "space": "autre" })).await;
    assert!(in_target.as_array().unwrap().iter().any(|n| n["id"] == new_id));
    let (err, _) = tool(&app, &key, "retire", json!({ "id": new_id, "reason": "test" })).await;
    assert!(!err);
    let (err, _) = tool(&app, &key, "restore", json!({ "id": new_id })).await;
    assert!(!err);

    // many at once, spaces with counts, ambiguous or unknown ids are refused
    let (_, many) = tool(&app, &key, "remember_many", json!({
        "space": "proj", "notes": [{ "text": "a" }, { "text": "b", "tags": ["x"] }]
    })).await;
    assert_eq!(many["results"].as_array().unwrap().len(), 2);
    let (_, spaces) = tool(&app, &key, "spaces", json!({})).await;
    assert!(spaces.as_array().unwrap().iter().any(|s| s["name"] == "proj" && s["notes"] == 2));
    let (err, _) = tool(&app, &key, "read", json!({ "id": "zzzzzzzz" })).await;
    assert!(err);
    let (_, rm) = tool(&app, &key, "alias_remove", json!({ "name": "ma-note" })).await;
    assert_eq!(rm["removed"], "ma-note");
}
