// SPDX-License-Identifier: AGPL-3.0-only
//! Régressions du banc de concurrence : verrous, origine rejouée, fourches de versions.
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

fn fixture() -> (std::path::PathBuf, axum::Router, String) {
    let dir = std::env::temp_dir().join(format!("arcula-regr-{}", uuid::Uuid::new_v4().simple()));
    std::fs::create_dir_all(&dir).unwrap();
    let path = dir.join("arcula.db");
    let store = arcula_core::Store::open(&path).unwrap();
    store.create_account("alice", None).unwrap();
    let (key, _) = store.create_key_full("alice", "poste", "admin", None, None).unwrap();
    let app = arcula_server::router_at(store, false, path)
        .layer(axum::Extension(ConnectInfo(SocketAddr::from(([127, 0, 0, 1], 4242)))));
    (dir, app, key)
}

fn code(error: &Value) -> &str {
    error["error"]["code"].as_str().unwrap_or("")
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn concurrent_writes_never_fail_with_a_lock_and_keep_the_chain() {
    let (dir, app, key) = fixture();
    call(&app, &key, "space_create", json!({ "name": "shared" })).await.unwrap();
    let mut tasks = Vec::new();
    for client in 0..20 {
        let (app, key) = (app.clone(), key.clone());
        tasks.push(tokio::spawn(async move {
            for n in 0..10 {
                call(&app, &key, "remember", json!({ "space": "shared", "text": format!("{} {client} {n}", uuid::Uuid::new_v4()) })).await.unwrap();
            }
        }));
    }
    for task in tasks {
        task.await.unwrap();
    }
    let store = arcula_core::Store::open(dir.join("accounts/alice/arcula.db")).unwrap();
    let created = store.events().unwrap().iter().filter(|e| e.kind == arcula_core::EventKind::NoteCreated).count();
    assert_eq!(created, 200, "aucune écriture acquittée n'est perdue");
    store.verify_chain().unwrap();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn the_same_origin_sent_by_twenty_clients_makes_one_note() {
    let (_dir, app, key) = fixture();
    call(&app, &key, "space_create", json!({ "name": "shared" })).await.unwrap();
    let mut tasks = Vec::new();
    for _ in 0..20 {
        let (app, key) = (app.clone(), key.clone());
        tasks.push(tokio::spawn(async move {
            call(&app, &key, "remember_many", json!({ "space": "shared", "notes": [{ "text": "une seule fois", "origin": ["queue", "o1"] }] })).await.unwrap()
        }));
    }
    for task in tasks {
        task.await.unwrap();
    }
    let listed = call(&app, &key, "list", json!({ "space": "shared", "limit": 50 })).await.unwrap();
    assert_eq!(listed["items"].as_array().unwrap().len(), 1, "{listed}");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn twenty_supersedes_of_one_note_leave_a_single_live_successor() {
    let (_dir, app, key) = fixture();
    call(&app, &key, "space_create", json!({ "name": "shared" })).await.unwrap();
    let id = call(&app, &key, "remember", json!({ "space": "shared", "text": "version 0" })).await.unwrap()["fact"]["id"].as_str().unwrap().to_string();
    let mut tasks = Vec::new();
    for n in 0..20 {
        let (app, key, id) = (app.clone(), key.clone(), id.clone());
        tasks.push(tokio::spawn(async move { call(&app, &key, "supersede", json!({ "id": id, "text": format!("version {n}+") })).await }));
    }
    let mut won = 0;
    for task in tasks {
        match task.await.unwrap() {
            Ok(_) => won += 1,
            Err(error) => assert!(["note_not_active", "note_replaced"].contains(&code(&error)), "{error}"),
        }
    }
    assert_eq!(won, 1, "un seul supersede gagne");
}

#[tokio::test]
async fn a_replaced_version_cannot_be_rewritten_or_brought_back_beside_its_successor() {
    let (_dir, app, key) = fixture();
    call(&app, &key, "space_create", json!({ "name": "shared" })).await.unwrap();
    let old = call(&app, &key, "remember", json!({ "space": "shared", "text": "v1" })).await.unwrap()["fact"]["id"].as_str().unwrap().to_string();
    let first = call(&app, &key, "supersede", json!({ "id": old, "text": "v2" })).await.unwrap()["fact"]["id"].as_str().unwrap().to_string();
    // The replaced version cannot be rewritten (it would become current again).
    assert_eq!(code(&call(&app, &key, "tags_set", json!({ "id": old, "tags": ["x"] })).await.unwrap_err()), "note_replaced");
    // Roll back the successor, bring the original back, edit it anew: the first successor must stay retired.
    call(&app, &key, "retire", json!({ "id": first })).await.unwrap();
    call(&app, &key, "retire", json!({ "id": old })).await.unwrap();
    call(&app, &key, "restore", json!({ "id": old })).await.unwrap();
    call(&app, &key, "supersede", json!({ "id": old, "text": "v2 bis" })).await.unwrap();
    assert_eq!(code(&call(&app, &key, "restore", json!({ "id": first })).await.unwrap_err()), "note_replaced");
}
