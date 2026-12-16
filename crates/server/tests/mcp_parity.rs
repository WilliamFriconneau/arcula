// SPDX-License-Identifier: AGPL-3.0-only
#[path = "common/scratch.rs"]
mod scratch;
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
    let (dir, guard) = scratch::scratch();
    let path = dir.join("arcula.db");
    let store = arcula_core::Store::open(&path).unwrap();
    store.create_account("alice", None).unwrap();
    let (key, _) = store.create_key_full("alice", "poste", "admin", None, None).unwrap();
    (scratch::keep(arcula_server::router_at(store, false, path), guard), key)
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
    assert_eq!(first["links"].as_array().unwrap().len(), 2);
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
    assert_eq!(listed["items"].as_array().unwrap().len(), 1);
    assert_eq!(listed["items"][0]["id"], new_id);
    let (_, hits) = tool(&app, &key, "recall", json!({ "query": "version", "tags": ["todo"] })).await;
    // An active note is the normal case: only another status would be said.
    assert!(hits.as_array().unwrap().iter().all(|n| n["fact"].get("status").is_none() && n["fact"]["id"] != id));
    assert!(hits.as_array().unwrap().iter().any(|n| n["fact"]["id"] == new_id));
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
    assert!(in_target["items"].as_array().unwrap().iter().any(|n| n["id"] == new_id));
    let (err, _) = tool(&app, &key, "retire", json!({ "id": new_id, "reason": "test" })).await;
    assert!(!err);
    let (err, _) = tool(&app, &key, "restore", json!({ "id": new_id })).await;
    assert!(!err);

    // many at once, spaces with counts, ambiguous or unknown ids are refused
    let (_, many) = tool(&app, &key, "remember_many", json!({
        "space": "proj", "notes": [{ "text": "a" }, { "text": "b", "tags": ["x"] }]
    })).await;
    assert_eq!(many.as_array().unwrap().len(), 2);
    let (_, spaces) = tool(&app, &key, "spaces", json!({})).await;
    assert!(spaces.as_array().unwrap().iter().any(|s| s["name"] == "proj" && s["notes"] == 2));

    // recall: full text, compact mode above ten hits, cursor bound to its search
    for i in 0..12 {
        let (err, _) = tool(&app, &key, "remember", json!({
            "space": "proj", "text": format!("lot de test numero {i} avec le mot clef")
        })).await;
        assert!(!err);
    }
    let (_, first) = tool(&app, &key, "recall", json!({ "query": "lot test" })).await;
    assert_eq!(first["items"].as_array().unwrap().len(), 10, "ten by default");
    assert_eq!(first["total"], 12);
    assert!(first["items"].as_array().unwrap().iter().all(|n| n["fact"]["text"].is_string() && n.get("snippet").is_none()));
    let (_, rest) = tool(&app, &key, "recall", json!({ "query": "lot test", "cursor": first["next_cursor"] })).await;
    assert_eq!(rest["items"].as_array().unwrap().len(), 2);
    // a long note is an excerpt with the passage that matches, and whole when it is the only hit
    let long = format!("Note longue\n\n{}motrare {}", "blabla ".repeat(150), "suite ".repeat(50));
    for text in [long.as_str(), "Autre motrare courte"] {
        tool(&app, &key, "remember", json!({ "space": "proj", "text": text })).await;
    }
    let (_, two) = tool(&app, &key, "recall", json!({ "query": "motrare" })).await;
    let cut = two.as_array().unwrap().iter().find(|n| n["fact"]["truncated"] == true).unwrap();
    assert!(cut["snippet"].as_str().unwrap().contains("motrare") && cut["fact"].get("text").is_none());
    let (_, one) = tool(&app, &key, "recall", json!({ "query": "motrare blabla" })).await;
    assert_eq!(one[0]["fact"]["text"].as_str().unwrap().trim(), long.trim());
    let (_, compact) = tool(&app, &key, "recall", json!({ "query": "lot test", "limit": 50 })).await;
    let items = compact.as_array().unwrap();
    assert_eq!(items.len(), 12);
    assert!(items.iter().all(|n| n["fact"]["excerpt"].is_string()));
    let (_, full) = tool(&app, &key, "recall", json!({ "query": "lot test", "limit": 50, "full": true })).await;
    assert!(full.as_array().unwrap().iter().all(|n| n["fact"]["text"].is_string()));
    let (_, page1) = tool(&app, &key, "list", json!({ "space": "proj", "limit": 5 })).await;
    assert_eq!(page1["items"].as_array().unwrap().len(), 5);
    let cursor = page1["next_cursor"].as_str().unwrap().to_string();
    let (_, page2) = tool(&app, &key, "list", json!({ "space": "proj", "limit": 5, "cursor": &cursor })).await;
    assert_eq!(page2["items"].as_array().unwrap().len(), 5);
    assert_ne!(page1["items"][0]["id"], page2["items"][0]["id"]);
    // a cursor from another search is refused
    let (err, _) = tool(&app, &key, "list", json!({ "space": "autre", "limit": 5, "cursor": &cursor })).await;
    assert!(err);
    let (err, _) = tool(&app, &key, "read", json!({ "id": "zzzzzzzz" })).await;
    assert!(err);
    let (_, rm) = tool(&app, &key, "alias_remove", json!({ "name": "ma-note" })).await;
    assert_eq!(rm["removed"], "ma-note");
}

#[tokio::test]
async fn retire_after_move_hits_the_live_copy() {
    let (app, key) = setup().await;
    for name in ["a", "b"] {
        let (err, _) = tool(&app, &key, "space_create", json!({ "name": name, "label": name })).await;
        assert!(!err);
    }
    for round in 0..8 {
        let (_, made) = tool(&app, &key, "remember", json!({ "space": "a", "text": format!("note {round}") })).await;
        let id = made["fact"]["id"].as_str().unwrap().to_string();
        let (err, _) = tool(&app, &key, "move", json!({ "ids": [id], "to_space": "b" })).await;
        assert!(!err);
        let (err, out) = tool(&app, &key, "retire", json!({ "id": id, "reason": "test" })).await;
        assert!(!err, "{out}");
        assert_eq!(out["outcome"], "ok", "round {round}: {out}");
        let (_, listed) = tool(&app, &key, "list", json!({ "space": "b", "status": "active" })).await;
        assert!(!listed["items"].as_array().unwrap().iter().any(|n| n["id"] == id), "round {round}");
    }
}

#[tokio::test]
async fn writing_into_an_unknown_space_is_refused() {
    let (app, key) = setup().await;
    let (err, out) = tool(&app, &key, "remember", json!({ "space": "inconnu", "text": "x" })).await;
    assert!(err, "{out}");
    assert_eq!(out["error"]["code"], "space_not_found");
    let (_, spaces) = tool(&app, &key, "spaces", json!({})).await;
    assert!(!spaces.as_array().unwrap().iter().any(|s| s["name"] == "inconnu"));
    let (_, _) = tool(&app, &key, "space_create", json!({ "name": "reel", "label": "Reel" })).await;
    let (err, _) = tool(&app, &key, "remember", json!({ "space": "reel", "text": "x", "also_in": ["inconnu"] })).await;
    assert!(err);
    let (err, _) = tool(&app, &key, "remember", json!({ "space": "reel", "text": "x" })).await;
    assert!(!err);
}

#[tokio::test]
async fn recall_prefers_an_exact_title_to_repeated_body_mentions() {
    let (app, key) = setup().await;
    let (err, _) = tool(&app, &key, "space_create", json!({ "name": "proj" })).await;
    assert!(!err);
    let (err, pinned) = tool(&app, &key, "remember", json!({
        "space": "proj", "text": format!("Journal des essais\n{}", "opaline ".repeat(80))
    })).await;
    assert!(!err);
    let (err, _) = tool(&app, &key, "pin", json!({ "id": pinned["fact"]["id"] })).await;
    assert!(!err);
    let (err, exact) = tool(&app, &key, "remember", json!({
        "space": "proj", "text": "Opaline\nFiche de référence."
    })).await;
    assert!(!err);
    let (err, hits) = tool(&app, &key, "recall", json!({
        "query": "opaline", "space": "proj", "limit": 1
    })).await;
    assert!(!err);
    assert_eq!(hits["items"][0]["fact"]["id"], exact["fact"]["id"]);
}

#[tokio::test]
async fn recall_ranks_relevance_before_pinning() {
    let (app, key) = setup().await;
    let (err, _) = tool(&app, &key, "space_create", json!({ "name": "proj", "label": "Projet" })).await;
    assert!(!err);
    // A pinned note that only mentions the keyword once, and a normal note that
    // mentions it three times: the more relevant note must come out first, so a
    // large pinned note cannot push real results out of the way.
    let (_, pinned) = tool(&app, &key, "remember", json!({ "space": "proj", "text": "un mot clef ça tourne" })).await;
    let pinned_id = pinned["fact"]["id"].as_str().unwrap().to_string();
    let (err, _) = tool(&app, &key, "pin", json!({ "id": pinned_id })).await;
    assert!(!err);
    let (_, best) = tool(&app, &key, "remember", json!({ "space": "proj", "text": "mot clef en tête, mot clef au milieu, mot clef à la fin" })).await;
    let best_id = best["fact"]["id"].as_str().unwrap().to_string();

    let (err, hits) = tool(&app, &key, "recall", json!({ "query": "mot clef" })).await;
    assert!(!err, "{hits}");
    let ids: Vec<String> = hits
        .as_array()
        .unwrap()
        .iter()
        .map(|n| n["fact"]["id"].as_str().unwrap().to_string())
        .collect();
    let pos = |id: &str| ids.iter().position(|x| x == id).unwrap();
    assert!(
        pos(&best_id) < pos(&pinned_id),
        "la note pertinente doit précéder l'épinglée: {ids:?}"
    );

    // Without query words the pinned note keeps first place (relevance is tied).
    let (_, hits) = tool(&app, &key, "recall", json!({ "query": "" })).await;
    let ids: Vec<String> = hits
        .as_array()
        .unwrap()
        .iter()
        .map(|n| n["fact"]["id"].as_str().unwrap().to_string())
        .collect();
    assert_eq!(ids.first(), Some(&pinned_id), "l'épinglée reste première sans requête: {ids:?}");
}
