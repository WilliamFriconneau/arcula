// SPDX-License-Identifier: AGPL-3.0-only
//! `scribe backup-done` is what makes `status` report the last backup.
#[path = "common/scratch.rs"]
mod scratch;
use std::path::Path;
use std::process::Command;

use arcula_core::Store;
use axum::body::Body;
use axum::http::Request;
use http_body_util::BodyExt;
use serde_json::{json, Value};
use tower::ServiceExt;

fn backup_done(db: &Path) -> bool {
    Command::new(env!("CARGO_BIN_EXE_scribe"))
        .arg("--db")
        .arg(db)
        .arg("backup-done")
        .output()
        .unwrap()
        .status
        .success()
}

async fn last_backup_at(db: &Path, key: &str) -> Value {
    let app = arcula_server::router_at(Store::open(db).unwrap(), false, db.to_path_buf());
    let call = json!({
        "jsonrpc": "2.0", "id": 1, "method": "tools/call",
        "params": { "name": "status", "arguments": {} }
    });
    let response = app
        .oneshot(
            Request::post("/mcp")
                .header("authorization", format!("Bearer {key}"))
                .header("content-type", "application/json")
                .body(Body::from(call.to_string()))
                .unwrap(),
        )
        .await
        .unwrap();
    let bytes = response.into_body().collect().await.unwrap().to_bytes();
    let answer: Value = serde_json::from_slice(&bytes).unwrap();
    let text = answer["result"]["content"][0]["text"].as_str().unwrap();
    serde_json::from_str::<Value>(text).unwrap()["last_backup_at"].clone()
}

#[tokio::test]
async fn status_reports_the_backup_that_was_recorded() {
    let (dir, _guard) = scratch::scratch();
    let db = dir.join("arcula.db");
    let key = {
        let store = Store::open(&db).unwrap();
        store.create_account("alice", None).unwrap();
        store.create_key("alice", None).unwrap()
    };
    assert_eq!(last_backup_at(&db, &key).await, Value::Null);

    let before = arcula_core::now();
    assert!(backup_done(&db));
    let at = last_backup_at(&db, &key).await.as_i64().unwrap();
    assert!(at >= before && at <= arcula_core::now(), "{at}");
}

#[test]
fn a_wrong_path_records_nothing_and_creates_nothing() {
    let (dir, _guard) = scratch::scratch();
    let db = dir.join("missing.db");
    assert!(!backup_done(&db));
    assert!(!db.exists());
}
