// SPDX-License-Identifier: AGPL-3.0-only
//! Le tableau « Tâches » d'office : en tête des tableaux de bord, un par coffre, dossiers compris.
//! Données inventées.

use axum::body::Body;
use axum::http::{Request, StatusCode};
use http_body_util::BodyExt;
use serde_json::{json, Value};
use tower::ServiceExt;

async fn send(app: &axum::Router, request: Request<Body>) -> (StatusCode, String) {
    let response = app.clone().oneshot(request).await.unwrap();
    let status = response.status();
    let bytes = response.into_body().collect().await.unwrap().to_bytes();
    (status, String::from_utf8_lossy(&bytes).to_string())
}

#[tokio::test]
async fn each_vault_has_its_task_board_with_the_cards_of_its_folders() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("arcula.db");
    let store = arcula_core::Store::open(&path).unwrap();
    store.create_account("alice", None).unwrap();
    store.set_setting("storage", "sqlite").unwrap();
    let cookie = format!("arcula_session={}; arcula_csrf=c", store.create_session("alice", 3600).unwrap());
    let key = store.create_key("alice", None).unwrap();
    let app = arcula_server::router_with_app(arcula_server::app_at(store, true, path));
    let tool = |name: &'static str, arguments: Value| {
        let request = Request::post("/mcp")
            .header("authorization", format!("Bearer {key}"))
            .header("content-type", "application/json")
            .body(Body::from(json!({"jsonrpc":"2.0","id":1,"method":"tools/call","params":{"name":name,"arguments":arguments}}).to_string()))
            .unwrap();
        let app = app.clone();
        async move {
            let (_, body) = send(&app, request).await;
            let value: Value = serde_json::from_str(&body).unwrap();
            assert_eq!(value["result"]["isError"], false, "{name}: {value}");
        }
    };
    let get = |route: &'static str| {
        let request = Request::get(route).header("cookie", &cookie).body(Body::empty()).unwrap();
        let app = app.clone();
        async move { send(&app, request).await }
    };

    tool("space_create", json!({"name": "chalet", "label": "Chalet"})).await;
    tool("space_create", json!({"name": "potager", "label": "Potager", "parent": "chalet"})).await;
    let (_, home) = get("/app/dashboards").await;
    assert!(home.contains("/app/dashboard/chalet/taches") && !home.contains("/app/dashboard/potager/taches"), "{home}");

    tool("card_add", json!({"space": "potager", "title": "Semer les <radis>"})).await;
    let (status, board) = get("/app/dashboard/chalet/taches").await;
    assert_eq!(status, StatusCode::OK, "{board}");
    for wanted in ["Tâches · Chalet", "À faire", "En cours", "Fait", "Semer les &lt;radis&gt;", "Potager"] {
        assert!(board.contains(wanted), "{wanted}: {board}");
    }
    assert!(!board.contains("À contrôler"), "{board}");
    assert_eq!(get("/app/dashboard/inconnu/taches").await.0, StatusCode::NOT_FOUND);
}
