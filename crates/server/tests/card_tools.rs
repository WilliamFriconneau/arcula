// SPDX-License-Identifier: AGPL-3.0-only
//! Les outils `card_*` : droits sur les espaces, dépendances, prise perdue, retrait d'espace.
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

async fn ok(app: &axum::Router, key: &str, name: &str, args: Value) -> Value {
    let (error, out) = tool(app, key, name, args).await;
    assert!(!error, "{name}: {out}");
    out
}

async fn refused(app: &axum::Router, key: &str, name: &str, args: Value, code: &str) {
    let (error, out) = tool(app, key, name, args).await;
    assert!(error && out.to_string().contains(code), "{name}: {out}");
}

/// Un compte avec les espaces `jardin` et `atelier`, et la base du compte à côté.
async fn setup() -> (axum::Router, std::path::PathBuf, String) {
    let (dir, guard) = scratch::scratch();
    let path = dir.join("arcula.db");
    let store = arcula_core::Store::open(&path).unwrap();
    store.create_account("alice", None).unwrap();
    let (admin, _) = store.create_key_full("alice", "poste", "admin", None, None).unwrap();
    let app = scratch::keep(arcula_server::router_at(store, false, path.clone()), guard);
    for name in ["jardin", "atelier"] {
        ok(&app, &admin, "space_create", json!({ "name": name, "label": name })).await;
    }
    (app, path, admin)
}

fn limited(path: &std::path::Path, name: &str, grants: &str) -> String {
    let store = arcula_core::Store::open(path).unwrap();
    store.create_key_full("alice", name, "memory", None, Some(grants)).unwrap().0
}

#[tokio::test]
async fn rights_follow_the_space_of_the_card() {
    let (app, path, admin) = setup().await;
    let reader = limited(&path, "lecteur", "jardin:read");
    let added = ok(&app, &admin, "card_add", json!({ "space": "atelier", "title": "Ranger les vis" })).await;
    let hidden = added["ids"][0].as_str().unwrap().to_string();
    let added = ok(&app, &admin, "card_add", json!({ "space": "jardin", "title": "Tailler la haie" })).await;
    let shown = added["ids"][0].as_str().unwrap().to_string();

    let listed = ok(&app, &reader, "card_list", json!({})).await;
    assert_eq!(listed["cards"].as_array().unwrap().len(), 1, "{listed}");
    refused(&app, &reader, "card_read", json!({ "id": hidden }), "card_not_found").await;
    refused(&app, &reader, "card_list", json!({ "space": "atelier" }), "space_not_allowed").await;
    refused(&app, &reader, "card_claim", json!({ "id": shown }), "space_not_allowed").await;
    refused(&app, &reader, "card_add", json!({ "space": "jardin", "title": "Arroser" }), "space_not_allowed").await;
    assert_eq!(ok(&app, &reader, "card_next", json!({})).await["card"], Value::Null);
}

#[tokio::test]
async fn dependencies_claims_and_the_retirement_of_a_space() {
    let (app, _path, admin) = setup().await;
    let cards = json!([
        { "title": "Acheter le terreau" },
        { "title": "Rempoter", "after": [0], "priority": 5 }
    ]);
    let added = ok(&app, &admin, "card_add", json!({ "space": "jardin", "cards": cards })).await;
    let (first, second) = (added["ids"][0].clone(), added["ids"][1].clone());

    assert_eq!(ok(&app, &admin, "card_next", json!({})).await["card"]["id"], first);
    refused(&app, &admin, "card_claim", json!({ "id": second }), "card_waiting").await;
    let claim = ok(&app, &admin, "card_claim", json!({ "id": first, "agent": "un" })).await;
    let token = claim["token"].clone();
    refused(&app, &admin, "card_claim", json!({ "id": first, "agent": "deux" }), "card_held").await;
    refused(&app, &admin, "card_block", json!({ "id": first, "reason": "pluie", "agent": "deux" }), "card_held").await;
    refused(&app, &admin, "card_move", json!({ "id": first, "to": "fait", "result": "ok", "token": "autre" }), "prise_perdue").await;
    refused(&app, &admin, "card_move", json!({ "id": first, "to": "fait", "token": token }), "invalid_argument").await;
    refused(&app, &admin, "space_retire", json!({ "space": "jardin" }), "space_not_empty").await;

    ok(&app, &admin, "card_move", json!({ "id": first, "to": "fait", "result": "trois sacs", "token": token, "agent": "un" })).await;
    let next = ok(&app, &admin, "card_next", json!({})).await;
    assert_eq!(next["card"]["id"], second, "{next}");
    ok(&app, &admin, "card_block", json!({ "id": second, "reason": "pas de pot" })).await;
    refused(&app, &admin, "card_claim", json!({ "id": second }), "card_blocked").await;
    ok(&app, &admin, "card_unblock", json!({ "id": second })).await;
    ok(&app, &admin, "card_assign", json!({ "id": second, "assignee": "Camille" })).await;
    ok(&app, &admin, "card_comment", json!({ "id": second, "text": "pots au garage" })).await;
    let read = ok(&app, &admin, "card_read", json!({ "id": second })).await;
    assert_eq!(read["comments"][0]["body"], "pots au garage", "{read}");
    assert_eq!(read["assignee"], "Camille", "{read}");

    ok(&app, &admin, "card_retire", json!({ "id": second, "reason": "doublon" })).await;
    ok(&app, &admin, "space_retire", json!({ "space": "jardin" })).await;
}

// ---------------------------------------------------------------------------
// Les tâches qui reviennent
// ---------------------------------------------------------------------------

/// Deux dates d'essai relatives : l'échéance posée, et celle d'une semaine plus tard.
fn week_apart(first: i64) -> (String, String) {
    let today = arcula_server::civil::paris_today(arcula_core::now());
    (
        arcula_server::civil::format_date(today + first),
        arcula_server::civil::format_date(today + first + 7),
    )
}

#[tokio::test]
async fn a_weekly_task_comes_back_with_its_date_moved_on() {
    let (app, _path, admin) = setup().await;
    let (due, expected) = week_apart(3);
    let added = ok(
        &app,
        &admin,
        "card_add",
        json!({ "space": "jardin", "title": "Arroser les semis", "due": due, "repeat": "week" }),
    )
    .await;
    let id = added["ids"][0].as_str().unwrap().to_string();
    let done = ok(&app, &admin, "card_move", json!({ "id": id, "to": "fait", "result": "Arrosé" })).await;
    assert_eq!(done["repeats"]["due"], expected, "la suivante est à une semaine : {done}");
    let next = done["repeats"]["id"].as_str().unwrap().to_string();
    assert_ne!(next, id);
    let read = ok(&app, &admin, "card_read", json!({ "id": next })).await;
    assert_eq!(read["state"], "a_faire");
    assert_eq!(read["due"], expected);
    assert_eq!(read["repeats"], "week");
    assert_eq!(read["title"], "Arroser les semis");
    // Le coffre porte les deux : celle qui est faite et celle qui revient.
    let list = ok(&app, &admin, "card_list", json!({ "space": "jardin" })).await;
    assert_eq!(list["cards"].as_array().map(Vec::len), Some(2), "{list}");
}

#[tokio::test]
async fn a_task_without_a_rhythm_comes_back_never() {
    let (app, _path, admin) = setup().await;
    let added = ok(&app, &admin, "card_add", json!({ "space": "jardin", "title": "Tailler la haie" })).await;
    let id = added["ids"][0].as_str().unwrap().to_string();
    let done = ok(&app, &admin, "card_move", json!({ "id": id, "to": "fait", "result": "Taillée" })).await;
    assert!(done.get("repeats").is_none(), "rien ne doit revenir : {done}");
    let list = ok(&app, &admin, "card_list", json!({ "space": "jardin" })).await;
    assert_eq!(list["cards"].as_array().map(Vec::len), Some(1), "{list}");
}

#[tokio::test]
async fn a_rhythm_the_server_does_not_know_is_refused() {
    let (app, _path, admin) = setup().await;
    refused(
        &app,
        &admin,
        "card_add",
        json!({ "space": "jardin", "title": "Chaque heure", "repeat": "hour" }),
        "repeat",
    )
    .await;
}

#[tokio::test]
async fn a_monthly_task_comes_back_on_the_same_day_next_month() {
    let (app, _path, admin) = setup().await;
    let today = arcula_server::civil::paris_today(arcula_core::now());
    // Le 15 du mois prochain, pour ne pas dépendre de la longueur du mois en cours.
    let (year, month, _) = arcula_server::civil::civil_from_days(today);
    let (year, month) = if month == 12 { (year + 1, 1) } else { (year, month + 1) };
    let due = arcula_server::civil::format_date(arcula_server::civil::days_from_civil(year, month, 15));
    let added = ok(
        &app,
        &admin,
        "card_add",
        json!({ "space": "atelier", "title": "Ranger l'établi", "due": due, "repeat": "month" }),
    )
    .await;
    let id = added["ids"][0].as_str().unwrap().to_string();
    let done = ok(&app, &admin, "card_move", json!({ "id": id, "to": "fait", "result": "Rangé" })).await;
    let (next_year, next_month) = if month == 12 { (year + 1, 1) } else { (year, month + 1) };
    let expected = arcula_server::civil::format_date(arcula_server::civil::days_from_civil(next_year, next_month, 15));
    assert_eq!(done["repeats"]["due"], expected, "{done}");
}
