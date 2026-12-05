use axum::body::Body;
use axum::http::{Request, StatusCode};
use http_body_util::BodyExt;
use serde_json::{json, Value};
use tower::ServiceExt;

async fn call(app: axum::Router, key: &str, body: Value) -> (StatusCode, Value) {
    let response = app
        .oneshot(
            Request::post("/mcp")
                .header("authorization", format!("Bearer {key}"))
                .header("content-type", "application/json")
                .body(Body::from(body.to_string()))
                .unwrap(),
        )
        .await
        .unwrap();
    let status = response.status();
    let bytes = response.into_body().collect().await.unwrap().to_bytes();
    let value = serde_json::from_slice(&bytes).unwrap_or(Value::Null);
    (status, value)
}

#[tokio::test]
async fn write_read_and_search_through_mcp() {
    let store = arcula_core::Store::in_memory().unwrap();
    store.create_account("alice", None).unwrap();
    let key = store.create_key("alice", None).unwrap();
    let app = arcula_server::router(store);

    let (status, init) = call(
        app.clone(),
        &key,
        json!({ "jsonrpc": "2.0", "id": 1, "method": "initialize", "params": {} }),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(init["result"]["serverInfo"]["name"], "arcula");

    let (_, listed) = call(
        app.clone(),
        &key,
        json!({ "jsonrpc": "2.0", "id": 2, "method": "tools/list" }),
    )
    .await;
    let names: Vec<&str> = listed["result"]["tools"]
        .as_array()
        .unwrap()
        .iter()
        .map(|tool| tool["name"].as_str().unwrap())
        .collect();
    assert!(names.contains(&"memory_write"));
    assert!(names.contains(&"memory_search"));

    let (_, written) = call(
        app.clone(),
        &key,
        json!({
            "jsonrpc": "2.0", "id": 3, "method": "tools/call",
            "params": { "name": "memory_write", "arguments": {
                "space": "inbox", "title": "Café", "body": "note de test", "tags": ["test"]
            }}
        }),
    )
    .await;
    assert_eq!(written["result"]["isError"], false);
    let text: Value = serde_json::from_str(
        written["result"]["content"][0]["text"].as_str().unwrap(),
    )
    .unwrap();
    let note_id = text["note"]["id"].as_str().unwrap().to_string();
    assert_eq!(text["note"]["title"], "Café");

    let (_, read) = call(
        app.clone(),
        &key,
        json!({
            "jsonrpc": "2.0", "id": 4, "method": "tools/call",
            "params": { "name": "memory_read", "arguments": { "space": "inbox", "note_id": note_id }}
        }),
    )
    .await;
    assert_eq!(read["result"]["isError"], false);

    let (_, searched) = call(
        app.clone(),
        &key,
        json!({
            "jsonrpc": "2.0", "id": 5, "method": "tools/call",
            "params": { "name": "memory_search", "arguments": { "query": "café" }}
        }),
    )
    .await;
    let hits: Value = serde_json::from_str(
        searched["result"]["content"][0]["text"].as_str().unwrap(),
    )
    .unwrap();
    assert_eq!(hits["count"], 1);
}

#[tokio::test]
async fn rejects_missing_key() {
    let store = arcula_core::Store::in_memory().unwrap();
    let app = arcula_server::router(store);
    let response = app
        .oneshot(
            Request::post("/mcp")
                .header("content-type", "application/json")
                .body(Body::from("{}"))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::UNAUTHORIZED);
}
