// SPDX-License-Identifier: AGPL-3.0-only
//! La table « Tâches » d'un coffre : calculée depuis les cartes, lue comme une table, jamais écrite.
//! Données inventées.
#[path = "common/scratch.rs"]
mod scratch;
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

async fn tool(app: &axum::Router, key: &str, name: &str, args: Value) -> (bool, Value) {
    let request = Request::post("/mcp")
        .header("authorization", format!("Bearer {key}"))
        .header("content-type", "application/json")
        .body(Body::from(
            json!({ "jsonrpc": "2.0", "id": 1, "method": "tools/call", "params": { "name": name, "arguments": args } }).to_string(),
        ))
        .unwrap();
    let (_, body) = send(app, request).await;
    let value: Value = serde_json::from_str(&body).unwrap();
    let text = value["result"]["content"][0]["text"].as_str().unwrap();
    let out = serde_json::from_str(text).unwrap_or_else(|_| Value::String(text.to_string()));
    (value["result"]["isError"].as_bool().unwrap_or(false), out)
}

async fn ok(app: &axum::Router, key: &str, name: &str, args: Value) -> Value {
    let (error, out) = tool(app, key, name, args).await;
    assert!(!error, "{name}: {out}");
    out
}

async fn refused(app: &axum::Router, key: &str, name: &str, args: Value, code: &str) {
    let (error, out) = tool(app, key, name, args).await;
    assert!(error && out.to_string().contains(code), "{name}: {out}");
}

#[tokio::test]
async fn each_vault_with_cards_has_a_read_only_task_table() {
    let (dir, guard) = scratch::scratch();
    let path = dir.join("arcula.db");
    let store = arcula_core::Store::open(&path).unwrap();
    store.create_account("alice", None).unwrap();
    store.set_setting("storage", "sqlite").unwrap();
    let cookie = format!("arcula_session={}; arcula_csrf=c", store.create_session("alice", 3600).unwrap());
    let (admin, _) = store.create_key_full("alice", "poste", "admin", None, None).unwrap();
    let app = scratch::keep(arcula_server::router_at(store, true, path.clone()), guard);

    ok(&app, &admin, "space_create", json!({ "name": "chalet", "label": "Chalet" })).await;
    ok(&app, &admin, "space_create", json!({ "name": "potager", "label": "Potager", "parent": "chalet" })).await;
    ok(&app, &admin, "space_create", json!({ "name": "cave", "label": "Cave" })).await;
    // Aucune carte : aucune table.
    assert_eq!(ok(&app, &admin, "base_list", json!({})).await, json!([]));

    let added = ok(&app, &admin, "card_add", json!({ "space": "chalet", "title": "Ramoner", "due": "2026-12-28" })).await;
    let sweep = added["ids"][0].as_str().unwrap().to_string();
    ok(&app, &admin, "card_add", json!({ "space": "potager", "title": "Semer les <radis>", "priority": 1 })).await;
    ok(&app, &admin, "card_block", json!({ "id": sweep, "reason": "pas de rendez-vous" })).await;

    let listed = ok(&app, &admin, "base_list", json!({})).await;
    assert_eq!(listed.as_array().unwrap().len(), 1, "{listed}");
    let table = &listed[0];
    assert_eq!((table["name"].as_str(), table["space"].as_str()), (Some("Tâches"), Some("chalet")), "{listed}");
    assert_eq!((table["derived"].as_bool(), table["rows"].as_u64()), (Some(true), Some(2)), "{listed}");
    let id = table["id"].as_str().unwrap().to_string();

    let rows = ok(&app, &admin, "base_rows", json!({ "base": id, "filters": { "Dossier": "Potager" } })).await;
    assert_eq!(rows["items"].as_array().unwrap().len(), 1, "{rows}");
    assert_eq!(rows["items"][0]["values"]["Titre"], "Semer les <radis>", "{rows}");
    assert_eq!(rows["items"][0]["values"]["État"], "À faire", "{rows}");
    assert_eq!(rows["items"][0]["values"]["Priorité"], true, "{rows}");
    // Par son nom aussi, et l'identifiant ne change pas quand les cartes changent.
    let by_name = ok(&app, &admin, "base_rows", json!({ "base": "Tâches" })).await;
    assert_eq!(by_name["items"].as_array().unwrap().len(), 2, "{by_name}");
    assert_eq!(ok(&app, &admin, "base_list", json!({})).await[0]["id"], id.as_str());

    // Faite : plus « bloquée », comme au tableau.
    ok(&app, &admin, "card_move", json!({ "id": sweep, "to": "fait", "result": "ok" })).await;
    let done = ok(&app, &admin, "base_rows", json!({ "base": id, "filters": { "État": "Fait" } })).await;
    assert!(done["items"][0]["values"].get("Bloquée").is_none(), "{done}");

    // Lecture seule : on écrit par les outils card_*.
    refused(&app, &admin, "base_add", json!({ "base": id, "rows": [{ "values": { "Titre": "x" } }] }), "card_*").await;
    refused(&app, &admin, "base_drop", json!({ "base": id, "reason": "x" }), "card_*").await;
    let row = done["items"][0]["id"].clone();
    refused(&app, &admin, "base_retire", json!({ "row": row, "reason": "x" }), "not_found").await;

    // Droits : sans le dossier, ses cartes ne sont pas dans la table ; sans le coffre, pas de table.
    let key = |name: &str, grants: &str| {
        let store = arcula_core::Store::open(&path).unwrap();
        store.create_key_full("alice", name, "memory", None, Some(grants)).unwrap().0
    };
    let vault_only = key("coffre", "chalet:read");
    let seen = ok(&app, &vault_only, "base_list", json!({})).await;
    let potager_readable = ok(&app, &vault_only, "card_list", json!({})).await["cards"].as_array().unwrap().len() == 2;
    let count = ok(&app, &vault_only, "base_rows", json!({ "base": id })).await["items"].as_array().unwrap().len();
    assert_eq!(count, if potager_readable { 2 } else { 1 }, "{seen}");
    let elsewhere = key("ailleurs", "cave:read");
    assert_eq!(ok(&app, &elsewhere, "base_list", json!({})).await, json!([]));
    refused(&app, &elsewhere, "base_rows", json!({ "base": id }), "base_not_found").await;

    // Une table enregistrée du même nom garde la priorité, et se crée toujours.
    ok(&app, &admin, "base_create", json!({ "space": "cave", "name": "Tâches", "columns": [{ "name": "quoi", "kind": "text" }] })).await;
    let mine = ok(&app, &admin, "base_rows", json!({ "base": "Tâches" })).await;
    assert_eq!(mine["items"], json!([]), "{mine}");
    ok(&app, &admin, "base_create", json!({ "space": "chalet", "name": "Tâches", "columns": [{ "name": "quoi", "kind": "text" }] })).await;

    // Sur le web : dans Tables, en lecture seule, avec l'export et le lien vers le tableau.
    let get = |route: String, language: &'static str| {
        let request = Request::get(route).header("cookie", &cookie).header("accept-language", language).body(Body::empty()).unwrap();
        let app = app.clone();
        async move { send(&app, request).await }
    };
    let base = format!("/app/base/chalet/{id}");
    let (_, tables) = get("/app/bases".into(), "fr").await;
    assert!(tables.contains(&base) && tables.contains("2 lignes"), "{tables}");
    let (status, page) = get(base.clone(), "fr").await;
    assert_eq!(status, StatusCode::OK);
    assert!(page.contains("/app/dashboard/chalet/taches") && page.contains("export.csv"), "{page}");
    let (_, grid) = get(format!("{base}/grille"), "en").await;
    assert!(grid.contains("\"readonly\":true") && grid.contains("\"Title\""), "{grid}");
    let (_, csv) = get(format!("{base}/export.csv"), "fr").await;
    assert!(csv.contains("Titre") && csv.contains("Ramoner"), "{csv}");
    let api = |op: &str, token: &str| {
        let request = Request::post(format!("{base}/api"))
            .header("cookie", &cookie)
            .header("accept-language", "en")
            .header("content-type", "application/json")
            .body(Body::from(json!({ "csrf": token, "op": op, "args": {} }).to_string()))
            .unwrap();
        let app = app.clone();
        async move { send(&app, request).await }
    };
    let (status, rows) = api("rows", "c").await;
    assert_eq!(status, StatusCode::OK, "{rows}");
    let rows: Value = serde_json::from_str(&rows).unwrap();
    assert_eq!(rows["items"][0]["values"]["State"], "To do", "{rows}");
    for op in ["add", "update", "retire", "files"] {
        assert_eq!(api(op, "c").await.0, StatusCode::BAD_REQUEST, "{op}");
    }
    assert_eq!(api("rows", "x").await.0, StatusCode::FORBIDDEN);
}
