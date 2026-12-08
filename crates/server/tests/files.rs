// SPDX-License-Identifier: AGPL-3.0-only
use std::net::SocketAddr;

use axum::body::Body;
use axum::extract::connect_info::ConnectInfo;
use axum::http::Request;
use base64::Engine;
use http_body_util::BodyExt;
use serde_json::{json, Value};
use tower::ServiceExt;

struct Fixture {
    dir: tempfile::TempDir,
    app: axum::Router,
    key: String,
    limited: String,
}

fn b64(bytes: &[u8]) -> String {
    base64::engine::general_purpose::STANDARD.encode(bytes)
}

async fn fixture() -> Fixture {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("arcula.db");
    let store = arcula_core::Store::open(&path).unwrap();
    store.create_account("alice", None).unwrap();
    let key = store.create_key("alice", None).unwrap();
    let (limited, _) = store.create_key_full("alice", "limitee", "memory", None, Some("autre")).unwrap();
    let app = arcula_server::router_at(store, false, path)
        .layer(axum::Extension(ConnectInfo(SocketAddr::from(([127, 0, 0, 1], 4242)))));
    let fixture = Fixture { dir, app, key, limited };
    for space in ["docs", "autre"] {
        tool(&fixture, "space_create", json!({ "name": space })).await.unwrap();
    }
    fixture
}

async fn tool_with(app: &axum::Router, key: &str, name: &str, args: Value) -> Result<Value, Value> {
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

async fn tool(f: &Fixture, name: &str, args: Value) -> Result<Value, Value> {
    tool_with(&f.app, &f.key, name, args).await
}

async fn put(f: &Fixture, space: &str, name: &str, content: &[u8], extra: Value) -> Value {
    let mut args = json!({ "space": space, "name": name, "base64": b64(content) });
    for (key, value) in extra.as_object().unwrap() {
        args[key] = value.clone();
    }
    tool(f, "file_put", args).await.unwrap()
}

fn blob_count(f: &Fixture) -> usize {
    let root = f.dir.path().join("accounts").join("alice").join("blobs");
    let Ok(shards) = std::fs::read_dir(root) else { return 0 };
    shards
        .flatten()
        .filter(|s| s.path().is_dir())
        .map(|s| std::fs::read_dir(s.path()).unwrap().count())
        .sum()
}

#[tokio::test]
async fn a_file_is_stored_by_hash_and_read_back() {
    let f = fixture().await;
    let stored = put(&f, "docs", "note.txt", b"bonjour", json!({ "mime": "text/plain", "note": "essai" })).await;
    assert_eq!(stored["status"], "active");
    assert_eq!(stored["size"], 7);
    assert_eq!(stored["mime"], "text/plain");
    let sha = stored["sha256"].as_str().unwrap();
    assert!(f.dir.path().join("accounts/alice/blobs").join(&sha[..2]).join(sha).exists());
    let got = tool(&f, "file_get", json!({ "id": stored["id"] })).await.unwrap();
    assert_eq!(got["base64"], b64(b"bonjour"));
    // A hexadecimal prefix of 8 characters designates the file too.
    let prefix = &stored["id"].as_str().unwrap()[..8];
    assert_eq!(tool(&f, "file_get", json!({ "id": prefix })).await.unwrap()["id"], stored["id"]);
    assert!(tool(&f, "file_get", json!({ "id": &prefix[..4] })).await.is_err());
}

#[tokio::test]
async fn same_name_stays_beside_unless_replace_or_if_absent() {
    let f = fixture().await;
    let first = put(&f, "docs", "a.txt", b"un", json!({})).await;
    let again = put(&f, "docs", "a.txt", b"un", json!({ "if_absent": true })).await;
    assert_eq!(again["id"], first["id"]);
    let beside = put(&f, "docs", "a.txt", b"deux", json!({})).await;
    assert_ne!(beside["id"], first["id"]);
    assert!(beside.get("replaces").is_none());
    let listed = tool(&f, "file_list", json!({ "space": "docs" })).await.unwrap();
    assert_eq!(listed["items"].as_array().unwrap().len(), 2);
    let newer = put(&f, "docs", "a.txt", b"trois", json!({ "replace": true })).await;
    assert_eq!(newer["replaces"], beside["id"]);
    let listed = tool(&f, "file_list", json!({ "space": "docs" })).await.unwrap();
    let ids: Vec<&str> = listed["items"].as_array().unwrap().iter().map(|i| i["id"].as_str().unwrap()).collect();
    assert_eq!(ids.len(), 2);
    assert!(ids.contains(&newer["id"].as_str().unwrap()) && ids.contains(&first["id"].as_str().unwrap()));
    // A superseded file is no longer readable by id, its content stays on disk.
    assert!(tool(&f, "file_get", json!({ "id": beside["id"] })).await.is_err());
    assert_eq!(blob_count(&f), 3);
    assert!(tool(&f, "file_put", json!({ "space": "docs", "name": "a.txt", "base64": b64(b"x"), "replace": true, "as_new": true }))
        .await
        .is_err());
}

#[tokio::test]
async fn only_the_five_latest_superseded_versions_keep_their_content() {
    let f = fixture().await;
    for index in 0..8 {
        put(&f, "docs", "v.txt", format!("version {index}").as_bytes(), json!({ "replace": true })).await;
    }
    // 1 active + 5 superseded kept (2 oldest freed).
    assert_eq!(blob_count(&f), 6);
}

#[tokio::test]
async fn retire_hides_the_file_and_keeps_the_content() {
    let f = fixture().await;
    let stored = put(&f, "docs", "r.txt", b"garde", json!({})).await;
    assert!(tool(&f, "file_retire", json!({ "id": stored["id"] })).await.is_err(), "reason is required");
    let retired = tool(&f, "file_retire", json!({ "id": stored["id"], "reason": "doublon" })).await.unwrap();
    assert_eq!(retired["status"], "retired");
    assert_eq!(retired["reason"], "doublon");
    assert!(tool(&f, "file_get", json!({ "id": stored["id"] })).await.is_err());
    let listed = tool(&f, "file_list", json!({})).await.unwrap();
    assert!(listed["items"].as_array().unwrap().is_empty());
    assert_eq!(blob_count(&f), 1);
}

#[tokio::test]
async fn listing_pages_newest_first() {
    let f = fixture().await;
    for index in 0..5 {
        put(&f, "docs", &format!("f{index}.txt"), format!("c{index}").as_bytes(), json!({})).await;
    }
    let first = tool(&f, "file_list", json!({ "space": "docs", "limit": 2 })).await.unwrap();
    assert_eq!(first["items"].as_array().unwrap().len(), 2);
    assert_eq!(first["items"][0]["name"], "f4.txt");
    let cursor = first["next_cursor"].as_str().unwrap();
    let second = tool(&f, "file_list", json!({ "space": "docs", "limit": 2, "cursor": cursor })).await.unwrap();
    assert_eq!(second["items"][0]["name"], "f2.txt");
    let last = tool(&f, "file_list", json!({ "space": "docs", "limit": 2, "cursor": second["next_cursor"] })).await.unwrap();
    assert_eq!(last["items"].as_array().unwrap().len(), 1);
    assert!(last["next_cursor"].is_null());
    assert!(tool(&f, "file_list", json!({ "limit": 500 })).await.is_err());
}

#[tokio::test]
async fn names_spaces_and_rights_are_checked() {
    let f = fixture().await;
    for bad in ["", "..", "a/b", "a\\b", "tab\tname"] {
        assert!(tool(&f, "file_put", json!({ "space": "docs", "name": bad, "base64": b64(b"x") })).await.is_err(), "{bad:?}");
    }
    assert!(tool(&f, "file_put", json!({ "space": "inconnu", "name": "a", "base64": b64(b"x") })).await.is_err());
    assert!(tool(&f, "file_put", json!({ "space": "docs", "name": "a", "base64": "***" })).await.is_err());
    let stored = put(&f, "docs", "secret.txt", b"prive", json!({})).await;
    // A key limited to another space can neither read, list nor write here.
    let limited = f.limited.clone();
    assert!(tool_with(&f.app, &limited, "file_get", json!({ "id": stored["id"] })).await.is_err());
    assert!(tool_with(&f.app, &limited, "file_list", json!({ "space": "docs" })).await.is_err());
    assert!(tool_with(&f.app, &limited, "file_put", json!({ "space": "docs", "name": "x", "base64": b64(b"x") })).await.is_err());
    let own = tool_with(&f.app, &limited, "file_put", json!({ "space": "autre", "name": "x", "base64": b64(b"x") })).await;
    assert!(own.is_ok(), "{own:?}");
    let seen = tool_with(&f.app, &limited, "file_list", json!({})).await.unwrap();
    assert_eq!(seen["items"].as_array().unwrap().len(), 1);
}

#[tokio::test]
async fn a_large_file_is_stored_but_not_returned_through_mcp() {
    let f = fixture().await;
    let big = vec![7u8; 9_000_000];
    let stored = put(&f, "docs", "gros.bin", &big, json!({})).await;
    assert_eq!(stored["size"], 9_000_000);
    let refused = tool(&f, "file_get", json!({ "id": stored["id"] })).await.unwrap_err();
    assert!(refused.to_string().contains("9000000"), "{refused}");
}
