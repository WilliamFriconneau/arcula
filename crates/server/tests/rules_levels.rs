// SPDX-License-Identifier: AGPL-3.0-only
//! Write rules imposed by the server, one-call note + row, debt and computed views (invented data).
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
    let text = value["result"]["content"][0]["text"].as_str().unwrap_or_else(|| panic!("{value}"));
    (value["result"]["isError"].as_bool().unwrap_or(false), serde_json::from_str(text).unwrap())
}

/// Two invented spaces with different rules, and a third without any.
async fn setup() -> (axum::Router, String, String) {
    let dir = std::env::temp_dir().join(format!("arcula-rl-{}", uuid::Uuid::new_v4().simple()));
    std::fs::create_dir_all(&dir).unwrap();
    let path = dir.join("arcula.db");
    let store = arcula_core::Store::open(&path).unwrap();
    store.create_account("alice", None).unwrap();
    let (key, _) = store.create_key_full("alice", "poste", "admin", None, None).unwrap();
    let (hkey, _) = store.create_key_full("alice", "capteur", "health", None, None).unwrap();
    let app = arcula_server::router_at(store, false, path);
    for name in ["atelier", "cave", "libre"] {
        let (err, _) = tool(&app, &key, "space_create", json!({ "name": name, "label": name })).await;
        assert!(!err);
    }
    for (space, base, col) in [("atelier", "Pannes", "Machine"), ("cave", "Bouteilles", "Cru")] {
        let (err, b) = tool(&app, &key, "base_create", json!({ "space": space, "name": base, "columns": [{ "name": col, "kind": "text", "required": true }] })).await;
        assert!(!err, "{b}");
    }
    (app, key, hkey)
}

fn rule(id: &str, trigger: &str, base: &str, col: &str, example: &str) -> Value {
    json!({ "id": id, "triggers": [trigger], "base": base, "required": [col], "example": { col: example } })
}

#[tokio::test]
async fn a_change_needs_a_reason_is_attributed_and_can_be_undone() {
    let (app, key, hkey) = setup().await;
    let args = json!({ "space": "atelier", "rules": [rule("pannes", "panne", "Pannes", "Machine", "tour")] });
    let (err, missing) = tool(&app, &key, "regles_modifier", args.clone()).await;
    assert!(err && missing["error"]["code"] == "reason_required", "{missing}");

    let mut with_reason = args.clone();
    with_reason["reason"] = json!("breakdowns must be logged");
    let (err, done) = tool(&app, &key, "regles_modifier", with_reason).await;
    assert!(!err, "{done}");
    let entry = done["entry"].as_str().unwrap().to_string();

    let (_, read) = tool(&app, &key, "regles_lire", json!({ "history": true })).await;
    assert_eq!(read["name"], "Règles d'administration");
    assert_eq!(read["spaces"]["atelier"]["rules"][0]["origin"], "user");
    assert_eq!(read["history"][0]["who"], "poste");
    assert_eq!(read["history"][0]["reason"], "breakdowns must be logged");
    assert!(read["history"][0]["at"].as_i64().unwrap() > 0);
    // A matching note is refused: the rule is in force.
    let (err, refused) = tool(&app, &key, "remember", json!({ "space": "atelier", "text": "Panne du tour\ncourroie", "tags": ["panne"] })).await;
    assert!(err && refused["error"]["code"] == "row_required", "{refused}");

    // A health-ingest key neither lists nor uses the tools that change the rules.
    let (err, denied) = tool(&app, &hkey, "regles_modifier", json!({ "space": "atelier", "mode": "warn", "reason": "sneaky change" })).await;
    assert!(err, "{denied}");

    // Undo: the rule disappears, the undo is in the history, a second undo of the same entry is a conflict.
    let (err, undone) = tool(&app, &key, "regles_annuler", json!({ "entry": entry, "reason": "it was a mistake" })).await;
    assert!(!err, "{undone}");
    let (_, read) = tool(&app, &key, "regles_lire", json!({ "history": true })).await;
    assert!(read["spaces"]["atelier"].is_null(), "{read}");
    assert_eq!(read["history"][0]["kind"], "revert");
    let (err, again) = tool(&app, &key, "regles_annuler", json!({ "entry": entry, "reason": "twice" })).await;
    assert!(err && again["error"]["code"] == "conflict", "{again}");
    let (err, ok) = tool(&app, &key, "remember", json!({ "space": "atelier", "text": "Panne du tour\ncourroie", "tags": ["panne"] })).await;
    assert!(!err, "{ok}");
}

#[tokio::test]
async fn two_spaces_keep_their_own_rules_and_a_third_stays_unchanged() {
    let (app, key, _) = setup().await;
    let (err, a) = tool(&app, &key, "regles_modifier", json!({ "space": "atelier", "mode": "refuse", "reason": "strict workshop", "rules": [rule("pannes", "panne", "Pannes", "Machine", "tour")] })).await;
    assert!(!err, "{a}");
    let (err, b) = tool(&app, &key, "regles_modifier", json!({ "space": "cave", "mode": "warn", "reason": "soft cellar", "rules": [rule("bouteilles", "bouteille/*", "Bouteilles", "Cru", "x")] })).await;
    assert!(!err, "{b}");
    let (err, r) = tool(&app, &key, "remember", json!({ "space": "atelier", "text": "Panne\nx", "tags": ["panne"] })).await;
    assert!(err && r["error"]["code"] == "row_required");
    let (err, r) = tool(&app, &key, "remember", json!({ "space": "cave", "text": "Bouteille\nx", "tags": ["bouteille/rouge"] })).await;
    assert!(!err && r["warnings"][0]["code"] == "row_missing", "{r}");
    let (err, r) = tool(&app, &key, "remember", json!({ "space": "cave", "text": "Panne en cave\nx", "tags": ["panne"] })).await;
    assert!(!err && r.get("warnings").is_none(), "{r}");
    let (err, r) = tool(&app, &key, "remember", json!({ "space": "libre", "text": "Panne bouteille\nx", "tags": ["panne", "bouteille/rouge"] })).await;
    assert!(!err && r["outcome"] == "created", "{r}");
    let (_, start) = tool(&app, &key, "start", json!({})).await;
    assert!(start["regles_administration"]["general"].is_object());
    assert!(start["regles_administration"]["spaces"]["atelier"].is_object() && start["regles_administration"]["spaces"]["cave"].is_object());
}

#[tokio::test]
async fn a_space_hardens_the_general_rule_but_cannot_weaken_it_silently() {
    let (app, key, _) = setup().await;
    let (err, g) = tool(&app, &key, "regles_modifier", json!({ "similar": "refuse", "reason": "no near copies anywhere" })).await;
    assert!(!err, "{g}");
    let (err, weaker) = tool(&app, &key, "regles_modifier", json!({ "space": "libre", "similar": "warn", "mode": "warn", "reason": "let us soften here", "rules": [rule("x", "t", "Pannes", "Machine", "m")] })).await;
    assert!(err && weaker["error"]["code"] == "weaker_than_general", "{weaker}");

    let (err, first) = tool(&app, &key, "remember", json!({ "space": "libre", "text": "Cuve numéro 4\nrempli à 80 pour cent le lundi", "tags": ["cuve"] })).await;
    assert!(!err && first["outcome"] == "created");
    let (err, near) = tool(&app, &key, "remember", json!({ "space": "libre", "text": "Cuve numéro 4\nrempli à 80 pour cent le mardi", "tags": ["cuve"] })).await;
    assert!(!err, "{near}");
    assert_eq!(near["outcome"], "refused", "{near}");
    assert_eq!(near["code"], "similar_refused");
    // Softening is possible, visibly: the general rule is changed with a reason, then the write passes.
    let (err, _) = tool(&app, &key, "regles_modifier", json!({ "similar": "warn", "reason": "back to warnings" })).await;
    assert!(!err);
    let (_, near) = tool(&app, &key, "remember", json!({ "space": "libre", "text": "Cuve numéro 4\nrempli à 80 pour cent le mardi", "tags": ["cuve"] })).await;
    assert_eq!(near["outcome"], "similar");
}

#[tokio::test]
async fn force_is_traced_and_can_be_forbidden_by_the_general_rule() {
    let (app, key, _) = setup().await;
    let text = json!({ "space": "libre", "text": "Inventaire du jeudi\n12 caisses" });
    let (_, first) = tool(&app, &key, "remember", text.clone()).await;
    assert_eq!(first["outcome"], "created");
    let mut forced = text.clone();
    forced["force"] = json!(true);
    let (err, second) = tool(&app, &key, "remember", forced.clone()).await;
    assert!(!err && second["outcome"] == "created" && second["forced"] == "duplicate", "{second}");
    let note = second["fact"]["id"].as_str().unwrap().to_string();
    let (_, read) = tool(&app, &key, "regles_lire", json!({ "history": true })).await;
    assert_eq!(read["history"][0]["kind"], "force");
    assert_eq!(read["history"][0]["note"], note);
    assert_eq!(read["history"][0]["who"], "poste");

    let (err, _) = tool(&app, &key, "regles_modifier", json!({ "force": "forbidden", "reason": "no more silent copies" })).await;
    assert!(!err);
    let (_, third) = tool(&app, &key, "remember", forced).await;
    assert_eq!(third["outcome"], "refused", "{third}");
    assert_eq!(third["code"], "force_not_allowed");
}

#[tokio::test]
async fn a_template_proposes_but_never_rewrites_an_existing_rule() {
    let (app, key, _) = setup().await;
    let mut proposed = json!({ "space": "atelier", "origin": "template", "reason": "proposed by the workshop template", "rules": [rule("pannes", "panne", "Pannes", "Machine", "tour")] });
    let (err, r) = tool(&app, &key, "regles_modifier", proposed.clone()).await;
    assert!(!err, "{r}");
    assert_eq!(r["regles_administration"]["spaces"]["atelier"]["rules"][0]["origin"], "template");
    // The user edits it: the rule is now theirs.
    let (err, r) = tool(&app, &key, "regles_modifier", json!({ "space": "atelier", "reason": "user keeps it, adds a keyword", "rules": [{ "id": "pannes", "triggers": ["panne", "arret"], "base": "Pannes", "required": ["Machine"], "example": { "Machine": "tour" } }] })).await;
    assert!(!err, "{r}");
    assert_eq!(r["regles_administration"]["spaces"]["atelier"]["rules"][0]["origin"], "user");
    // A template update cannot rewrite it, but can add a new rule.
    proposed["rules"] = json!([{ "id": "pannes", "triggers": ["panne"], "base": "Pannes", "required": ["Machine"], "example": { "Machine": "fraiseuse" } }]);
    let (err, r) = tool(&app, &key, "regles_modifier", proposed).await;
    assert!(err && r["error"]["code"] == "template_cannot_rewrite", "{r}");
}
