// SPDX-License-Identifier: AGPL-3.0-only
//! Write-time checks: duplicates, similar notes, force, tag registry and tag drift (invented data).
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
    (value["result"]["isError"].as_bool().unwrap_or(false), serde_json::from_str(text).unwrap())
}

async fn setup() -> (axum::Router, String) {
    let dir = std::env::temp_dir().join(format!("arcula-wc-{}", uuid::Uuid::new_v4().simple()));
    std::fs::create_dir_all(&dir).unwrap();
    let path = dir.join("arcula.db");
    let store = arcula_core::Store::open(&path).unwrap();
    store.create_account("alice", None).unwrap();
    store.set_setting("tag_synonyms:alice", r#"{"load":"charge","meeting":"reunion"}"#).unwrap();
    let (key, _) = store.create_key_full("alice", "poste", "admin", None, None).unwrap();
    let app = arcula_server::router_at(store, false, path);
    for name in ["labo", "autre"] {
        let (err, _) = tool(&app, &key, "space_create", json!({ "name": name, "label": name })).await;
        assert!(!err);
    }
    (app, key)
}

#[tokio::test]
async fn an_identical_note_is_not_written_twice() {
    let (app, key) = setup().await;
    let args = json!({ "space": "labo", "text": "Mesure du jour\nvaleur 12", "tags": ["suivi"] });
    let (err, first) = tool(&app, &key, "remember", args.clone()).await;
    assert!(!err);
    assert_eq!(first["outcome"], "created");
    let id = first["fact"]["id"].as_str().unwrap().to_string();

    // Same text, different case and spacing, other tags: same signature as the janitor computes.
    let (err, again) = tool(&app, &key, "remember", json!({ "space": "labo", "text": "mesure DU  jour\nValeur   12" })).await;
    assert!(!err, "a duplicate is an answer, not an error: {again}");
    assert_eq!(again["outcome"], "duplicate");
    assert_eq!(again["existing_id"], id);
    assert_eq!(again["fact"]["id"], id);
    let (_, listed) = tool(&app, &key, "list", json!({ "space": "labo" })).await;
    assert_eq!(listed["items"].as_array().map(Vec::len), Some(1), "{listed}");

    // Another space is another place: the same text is written there.
    let (_, other) = tool(&app, &key, "remember", json!({ "space": "autre", "text": "Mesure du jour\nvaleur 12" })).await;
    assert_eq!(other["outcome"], "created");

    // force goes past the check.
    let (_, forced) = tool(&app, &key, "remember", json!({ "space": "labo", "text": "Mesure du jour\nvaleur 12", "force": true })).await;
    assert_eq!(forced["outcome"], "created");

    // Inside one remember_many call, the second identical note is the duplicate of the first.
    let (err, many) = tool(&app, &key, "remember_many", json!({ "space": "labo", "notes": [
        { "text": "Lot A\nun" }, { "text": "Lot A\nun" }, { "text": "Lot B\ndeux" }
    ] })).await;
    assert!(!err);
    let outcomes: Vec<&str> = many.as_array().unwrap().iter().map(|r| r["outcome"].as_str().unwrap()).collect();
    assert_eq!(outcomes, ["created", "duplicate", "created"], "{many}");
    assert_eq!(many[1]["existing_id"], many[0]["fact"]["id"]);

    // A retired note is gone: the same text can be written again.
    let (_, gone) = tool(&app, &key, "remember", json!({ "space": "labo", "text": "Note éphémère" })).await;
    let gone_id = gone["fact"]["id"].as_str().unwrap().to_string();
    tool(&app, &key, "retire", json!({ "id": gone_id, "reason": "test" })).await;
    let (_, back) = tool(&app, &key, "remember", json!({ "space": "labo", "text": "Note éphémère" })).await;
    assert_eq!(back["outcome"], "created");
}

#[tokio::test]
async fn a_very_close_note_is_written_and_reported() {
    let (app, key) = setup().await;
    let (_, first) = tool(&app, &key, "remember", json!({
        "space": "labo", "text": "Protocole de nettoyage\nrincer la cuve puis sécher avec un chiffon propre avant usage", "tags": ["protocole"]
    })).await;
    let id = first["fact"]["id"].as_str().unwrap().to_string();

    // Same title, same tags, other body.
    let (err, same_title) = tool(&app, &key, "remember", json!({
        "space": "labo", "text": "Protocole de nettoyage\nautre contenu", "tags": ["protocole"]
    })).await;
    assert!(!err);
    assert_eq!(same_title["outcome"], "similar", "{same_title}");
    assert_eq!(same_title["similar"], json!([id]));
    assert!(same_title["advice"].as_str().unwrap().contains("supersede"));
    // The note exists anyway.
    let (_, read) = tool(&app, &key, "read", json!({ "id": same_title["fact"]["id"] })).await;
    assert_eq!(read["text"].as_str().unwrap_or(""), "Protocole de nettoyage\nautre contenu");

    // Nearly the same words, other title.
    let (_, near) = tool(&app, &key, "remember", json!({
        "space": "labo", "text": "Nettoyage\nrincer la cuve puis sécher avec un chiffon propre avant usage ok", "tags": ["protocole"]
    })).await;
    assert_eq!(near["outcome"], "similar", "{near}");

    // Not the same tags: not close.
    let (_, tags) = tool(&app, &key, "remember", json!({
        "space": "labo", "text": "Protocole de nettoyage\nencore autre chose", "tags": ["ailleurs"]
    })).await;
    assert_eq!(tags["outcome"], "created", "{tags}");

    // force: created, no hint.
    let (_, forced) = tool(&app, &key, "remember", json!({
        "space": "labo", "text": "Protocole de nettoyage\nforcé", "tags": ["protocole"], "force": true
    })).await;
    assert_eq!(forced["outcome"], "created");
    assert!(forced.get("similar").is_none());
}
