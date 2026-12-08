// SPDX-License-Identifier: AGPL-3.0-only
//! Helpers shared by the table and dashboard tests: a throwaway instance with invented data.
#![allow(dead_code)]

use std::net::SocketAddr;

use arcula_core::{EventKind, NewEvent, Store};
use axum::body::Body;
use axum::extract::connect_info::ConnectInfo;
use axum::http::Request;
use http_body_util::BodyExt;
use serde_json::{json, Value};
use tower::ServiceExt;

pub struct Fixture {
    pub dir: tempfile::TempDir,
    pub app: axum::Router,
    pub admin: String,
    pub write: String,
    pub read: String,
    pub deposit: String,
    pub other: String,
}

pub fn router(path: &std::path::Path, store: Store) -> axum::Router {
    arcula_server::router_at(store, false, path.to_path_buf())
        .layer(axum::Extension(ConnectInfo(SocketAddr::from(([127, 0, 0, 1], 4242)))))
}

/// Journal events written before the instance starts, as an old version would have.
pub fn legacy_event(space: &str, kind: EventKind, payload: Value) -> NewEvent {
    NewEvent {
        account: "alice".into(),
        space: space.into(),
        kind,
        at: 1_700_000_000,
        actor: "import".into(),
        payload,
    }
}

pub async fn fixture_with(legacy: Vec<NewEvent>) -> Fixture {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("arcula.db");
    let mut store = Store::open(&path).unwrap();
    store.create_account("alice", None).unwrap();
    let admin = store.create_key("alice", None).unwrap();
    let key = |store: &Store, label: &str, spaces: &str| store.create_key_full("alice", label, "memory", None, Some(spaces)).unwrap().0;
    let write = key(&store, "ecrivain", "docs");
    let read = key(&store, "lecteur", "docs:read");
    let deposit = key(&store, "depot", "docs:deposit");
    let other = key(&store, "autre", "autre");
    store.append_batch(legacy).unwrap();
    let app = router(&path, store);
    let fixture = Fixture { dir, app, admin, write, read, deposit, other };
    for space in ["docs", "autre"] {
        // The space may already exist when an old journal created it.
        let _ = tool(&fixture, "space_create", json!({ "name": space })).await;
    }
    fixture
}

pub async fn fixture() -> Fixture {
    fixture_with(Vec::new()).await
}

pub async fn tool_with(app: &axum::Router, key: &str, name: &str, args: Value) -> Result<Value, Value> {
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
    let text: Value = serde_json::from_str(value["result"]["content"][0]["text"].as_str().unwrap_or_else(|| panic!("reponse {name}: {value}"))).unwrap();
    if value["result"]["isError"] == true {
        Err(text)
    } else {
        Ok(text)
    }
}

pub async fn tool(f: &Fixture, name: &str, args: Value) -> Result<Value, Value> {
    tool_with(&f.app, &f.admin, name, args).await
}

pub fn detail(error: &Value) -> &str {
    error["error"]["detail"].as_str().unwrap_or_else(|| panic!("{error}"))
}
