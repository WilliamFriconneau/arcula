// SPDX-License-Identifier: AGPL-3.0-only
//! Creating and moving a space needs a write right, and the tree never loops.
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
    (value["result"]["isError"].as_bool().unwrap_or(false), serde_json::from_str(text).unwrap())
}

/// An account with the tree `alpha` > `beta` > `gamma` and a second vault `delta`.
async fn setup() -> (axum::Router, std::path::PathBuf, String) {
    let (dir, guard) = scratch::scratch();
    let path = dir.join("arcula.db");
    let store = arcula_core::Store::open(&path).unwrap();
    store.create_account("alice", None).unwrap();
    let (admin, _) = store.create_key_full("alice", "poste", "admin", None, None).unwrap();
    let app = scratch::keep(arcula_server::router_at(store, false, path.clone()), guard);
    for (name, parent) in [("alpha", None), ("beta", Some("alpha")), ("gamma", Some("beta")), ("delta", None)] {
        let (error, out) = tool(&app, &admin, "space_create", json!({ "name": name, "parent": parent })).await;
        assert!(!error, "{out}");
    }
    (app, path, admin)
}

fn limited(path: &std::path::Path, grants: &str) -> String {
    let store = arcula_core::Store::open(path).unwrap();
    store.create_key_full("alice", "limitee", "memory", None, Some(grants)).unwrap().0
}

async fn parent_of(app: &axum::Router, admin: &str, name: &str) -> Value {
    // A label-only move answers with the current parent.
    let (error, out) = tool(app, admin, "space_move", json!({ "name": name })).await;
    assert!(!error, "{out}");
    out["parent"].clone()
}

#[tokio::test]
async fn a_read_or_deposit_grant_cannot_create_or_move_a_space() {
    let (app, path, admin) = setup().await;
    for grants in ["beta:read,delta", "beta:deposit,delta"] {
        let key = limited(&path, grants);
        for name in ["space_create", "space_move"] {
            let (error, out) = tool(&app, &key, name, json!({ "name": "beta", "parent": "delta" })).await;
            assert!(error, "{grants} {name}: {out}");
            assert_eq!(out["error"]["code"], "space_not_allowed", "{out}");
        }
    }
    assert_eq!(parent_of(&app, &admin, "beta").await, "alpha");
}

#[tokio::test]
async fn moving_a_space_needs_a_write_right_on_its_new_parent() {
    let (app, path, admin) = setup().await;
    let key = limited(&path, "beta,delta:read");
    let (error, out) = tool(&app, &key, "space_move", json!({ "name": "beta", "parent": "delta" })).await;
    assert!(error, "{out}");
    assert_eq!(parent_of(&app, &admin, "beta").await, "alpha");
    // Renaming keeps the parent: no right on it is asked.
    let (error, out) = tool(&app, &key, "space_move", json!({ "name": "beta", "label": "Deux" })).await;
    assert!(!error, "{out}");
    let key = limited(&path, "beta,delta");
    let (error, out) = tool(&app, &key, "space_move", json!({ "name": "beta", "parent": "delta" })).await;
    assert!(!error, "{out}");
    assert_eq!(out["parent"], "delta");
}

#[tokio::test]
async fn a_space_cannot_go_under_itself_or_its_descendants() {
    let (app, _path, admin) = setup().await;
    for (name, parent) in [("alpha", "alpha"), ("alpha", "beta"), ("alpha", "gamma")] {
        for call in ["space_move", "space_create"] {
            let (error, out) = tool(&app, &admin, call, json!({ "name": name, "parent": parent })).await;
            assert!(error, "{call} {name} under {parent}: {out}");
            assert_eq!(out["error"]["code"], "invalid_argument", "{out}");
        }
    }
    assert_eq!(parent_of(&app, &admin, "alpha").await, Value::Null);
}
