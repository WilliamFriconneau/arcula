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

/// A space "labo" with a base "Journal des mesures" and a rule: a note tagged mesure/* needs its row.
async fn setup() -> (axum::Router, String) {
    let dir = std::env::temp_dir().join(format!("arcula-wr-{}", uuid::Uuid::new_v4().simple()));
    std::fs::create_dir_all(&dir).unwrap();
    let path = dir.join("arcula.db");
    let store = arcula_core::Store::open(&path).unwrap();
    store.create_account("alice", None).unwrap();
    let (key, _) = store.create_key_full("alice", "poste", "admin", None, None).unwrap();
    let app = arcula_server::router_at(store, false, path);
    let (err, _) = tool(&app, &key, "space_create", json!({ "name": "labo", "label": "labo" })).await;
    assert!(!err);
    let (err, base) = tool(
        &app,
        &key,
        "base_create",
        json!({ "space": "labo", "name": "Journal des mesures", "columns": [
            { "name": "Mesure", "kind": "text", "required": true },
            { "name": "Valeur", "kind": "number" },
            { "name": "Unité", "kind": "text" },
        ]}),
    )
    .await;
    assert!(!err, "{base}");
    let (err, set) = tool(
        &app,
        &key,
        "regles_modifier",
        json!({ "space": "labo", "reason": "initial setup of the space", "rules": [{
            "id": "mesures", "label": "measures", "triggers": ["mesure/*", "constante"], "keywords": ["tension", "poids"],
            "base": "Journal des mesures", "required": ["Mesure", "Valeur"],
            "example": { "Mesure": "tension", "Valeur": 12.5, "Unité": "cmHg" }
        }]}),
    )
    .await;
    assert!(!err, "{set}");
    (app, key)
}

async fn rows_of(app: &axum::Router, key: &str, base: &str) -> usize {
    let (err, rows) = tool(app, key, "base_rows", json!({ "base": base })).await;
    assert!(!err, "{rows}");
    rows["items"].as_array().unwrap().len()
}

#[tokio::test]
async fn a_matching_note_without_its_row_is_refused_with_a_helpful_message() {
    let (app, key) = setup().await;
    let (err, refused) = tool(&app, &key, "remember", json!({ "space": "labo", "text": "Tension du matin\n12", "tags": ["mesure/tension"] })).await;
    assert!(err, "{refused}");
    assert_eq!(refused["error"]["code"], "row_required");
    let detail = refused["error"]["detail"].as_str().unwrap();
    assert!(detail.contains("Journal des mesures") && detail.contains("Mesure, Valeur") && detail.contains("\"row\""), "{detail}");
    let (_, listed) = tool(&app, &key, "list", json!({ "space": "labo" })).await;
    assert_eq!(listed["items"].as_array().map(Vec::len), Some(0), "nothing written: {listed}");

    // A note that matches no rule is written as before.
    let (err, plain) = tool(&app, &key, "remember", json!({ "space": "labo", "text": "Idée\nun test", "tags": ["idee"] })).await;
    assert!(!err, "{plain}");
    assert_eq!(plain["outcome"], "created");

    // The rules are readable by write_rules, start, access and aide.
    let (_, rules) = tool(&app, &key, "regles_lire", json!({})).await;
    assert_eq!(rules["spaces"]["labo"]["mode"], "refuse");
    assert_eq!(rules["spaces"]["labo"]["rules"][0]["base"], "Journal des mesures");
    let (_, start) = tool(&app, &key, "start", json!({})).await;
    assert!(start["regles_administration"]["spaces"]["labo"]["rules"][0]["example_call"]["arguments"]["row"].is_object(), "{start}");
    let (_, access) = tool(&app, &key, "access", json!({})).await;
    assert!(access["regles_administration"]["spaces"]["labo"].is_object());
    let (_, aide) = tool(&app, &key, "aide", json!({})).await;
    assert!(aide["regles_administration"]["spaces"]["labo"].is_object());
}

#[tokio::test]
async fn the_note_and_its_row_are_written_together_or_not_at_all() {
    let (app, key) = setup().await;
    let good = json!({ "space": "labo", "text": "Tension du matin\n12,5", "tags": ["mesure/tension"], "origin": ["test", "t1"],
        "row": { "base": "Journal des mesures", "values": { "Mesure": "tension", "Valeur": 12.5, "Unité": "cmHg" } } });
    let (err, first) = tool(&app, &key, "remember", good.clone()).await;
    assert!(!err, "{first}");
    assert_eq!(first["outcome"], "created");
    assert_eq!(first["rows"][0]["outcome"], "created");
    assert_eq!(rows_of(&app, &key, "Journal des mesures").await, 1);

    // The same call again (same origin) writes nothing new: idempotent for the note and the row.
    let (err, again) = tool(&app, &key, "remember", good).await;
    assert!(!err, "{again}");
    assert_eq!(again["outcome"], "replayed");
    assert_eq!(rows_of(&app, &key, "Journal des mesures").await, 1);
    let (_, listed) = tool(&app, &key, "list", json!({ "space": "labo" })).await;
    assert_eq!(listed["items"].as_array().map(Vec::len), Some(1));

    // A bad row (unknown column) fails the whole call: no note, no row.
    let (err, bad) = tool(
        &app,
        &key,
        "remember",
        json!({ "space": "labo", "text": "Poids\n70", "tags": ["mesure/poids"], "row": { "base": "Journal des mesures", "values": { "Mesure": "poids", "Inconnue": 1 } } }),
    )
    .await;
    assert!(err, "{bad}");
    // A row missing a column that the rule requires (Valeur) is refused too.
    let (err, short) = tool(
        &app,
        &key,
        "remember",
        json!({ "space": "labo", "text": "Poids\n70", "tags": ["mesure/poids"], "row": { "base": "Journal des mesures", "values": { "Mesure": "poids" } } }),
    )
    .await;
    assert!(err && short["error"]["detail"].as_str().unwrap().contains("Valeur"), "{short}");
    let (_, listed) = tool(&app, &key, "list", json!({ "space": "labo" })).await;
    assert_eq!(listed["items"].as_array().map(Vec::len), Some(1), "still one note: {listed}");
    assert_eq!(rows_of(&app, &key, "Journal des mesures").await, 1);

    // remember_many: one refused item fails the batch, nothing is written.
    let (err, many) = tool(
        &app,
        &key,
        "remember_many",
        json!({ "space": "labo", "notes": [
            { "text": "Libre\nok" },
            { "text": "Tension du soir\n13", "tags": ["constante"] },
        ]}),
    )
    .await;
    assert!(err, "{many}");
    let (_, listed) = tool(&app, &key, "list", json!({ "space": "labo" })).await;
    assert_eq!(listed["items"].as_array().map(Vec::len), Some(1));
}

#[tokio::test]
async fn warn_mode_writes_the_note_and_the_debt_is_reported_until_the_row_is_linked() {
    let (app, key) = setup().await;
    let (_, rules) = tool(&app, &key, "regles_lire", json!({})).await;
    let mut rule = rules["spaces"]["labo"]["rules"][0].clone();
    let example = rule["example_call"]["arguments"]["row"]["values"].clone();
    rule = json!({ "id": "mesures", "label": "measures", "triggers": ["mesure/*", "constante"], "keywords": ["tension", "poids"],
        "base": "Journal des mesures", "required": ["Mesure", "Valeur"], "example": example });
    let (err, _) = tool(&app, &key, "regles_modifier", json!({ "space": "labo", "mode": "warn", "reason": "soften while the team learns", "rules": [rule] })).await;
    assert!(!err);

    let (err, tagged) = tool(&app, &key, "remember", json!({ "space": "labo", "text": "Mesure du matin\n12", "tags": ["mesure/tension"] })).await;
    assert!(!err, "warn mode does not refuse: {tagged}");
    assert_eq!(tagged["warnings"][0]["code"], "row_missing");
    let tagged_id = tagged["fact"]["id"].as_str().unwrap().to_string();
    // An untagged note that talks about a measure is found by keyword.
    let (_, loose) = tool(&app, &key, "remember", json!({ "space": "labo", "text": "Ce soir la tension était haute\nvu au repos" })).await;
    let loose_id = loose["fact"]["id"].as_str().unwrap().to_string();

    for answer in [tool(&app, &key, "start", json!({})).await.1, tool(&app, &key, "access", json!({})).await.1] {
        assert_eq!(answer["write_debt"]["count"], 2, "{answer}");
        assert!(answer["write_debt"]["message"].as_str().unwrap().contains("2 measures of the day without a row"));
    }
    let (_, recalled) = tool(&app, &key, "recall", json!({ "query": "tension", "space": "labo" })).await;
    assert_eq!(recalled["write_debt"]["count"], 2, "{recalled}");

    // Writing the row with origin ["note", id] links it and clears that part of the debt.
    let (err, linked) = tool(
        &app,
        &key,
        "base_add",
        json!({ "base": "Journal des mesures", "rows": [{ "values": { "Mesure": "tension", "Valeur": 12 }, "origin": ["note", tagged_id] }] }),
    )
    .await;
    assert!(!err, "{linked}");
    let (_, access) = tool(&app, &key, "access", json!({})).await;
    assert_eq!(access["write_debt"]["count"], 1, "{access}");
    assert_eq!(access["write_debt"]["items"][0]["id"], loose_id.as_str());

    // Retiring the note that was a mistake clears the rest.
    tool(&app, &key, "retire", json!({ "id": loose_id, "reason": "test" })).await;
    let (_, access) = tool(&app, &key, "access", json!({})).await;
    assert!(access.get("write_debt").is_none(), "{access}");
}

#[tokio::test]
async fn the_daily_page_obeys_the_same_rule() {
    let (app, key) = setup().await;
    let (err, refused) = tool(&app, &key, "daily_append", json!({ "text": "- tension 12 #labo #mesure/tension" })).await;
    assert!(err, "{refused}");
    assert_eq!(refused["error"]["code"], "row_required");
    let (err, done) = tool(
        &app,
        &key,
        "daily_append",
        json!({ "text": "- tension 12 #labo #mesure/tension", "row": { "base": "Journal des mesures", "values": { "Mesure": "tension", "Valeur": 12 } } }),
    )
    .await;
    assert!(!err, "{done}");
    assert_eq!(done["rows"][0]["outcome"], "created");
    assert_eq!(rows_of(&app, &key, "Journal des mesures").await, 1);
    // Sending the same text again is a no-op: no second row.
    let (err, _) = tool(&app, &key, "daily_append", json!({ "text": "- tension 12 #labo #mesure/tension" })).await;
    assert!(!err);
    assert_eq!(rows_of(&app, &key, "Journal des mesures").await, 1);
}

#[tokio::test]
async fn a_computed_view_follows_its_source_at_every_read() {
    let (app, key) = setup().await;
    let add = |mesure: &'static str| {
        json!({ "base": "Journal des mesures", "rows": [{ "values": { "Mesure": mesure, "Valeur": 1 } }] })
    };
    for mesure in ["fatigue", "Fatigue", "toux"] {
        let (err, r) = tool(&app, &key, "base_add", add(mesure)).await;
        assert!(!err, "{r}");
    }
    let (err, view) = tool(
        &app,
        &key,
        "view_set",
        json!({ "space": "labo", "name": "Fréquence des mesures", "source": "Journal des mesures", "group_by": "Mesure",
                "metrics": ["count", "last"], "labels": { "count": "Fois", "last": "Dernière" } }),
    )
    .await;
    assert!(!err, "{view}");
    let id = view["id"].as_str().unwrap().to_string();

    let (_, listed) = tool(&app, &key, "base_list", json!({ "space": "labo" })).await;
    let entry = listed.as_array().unwrap().iter().find(|b| b["id"] == id.as_str()).expect("the view is listed");
    assert_eq!(entry["derived"], true);

    let counts = |rows: &Value| -> Vec<(String, i64)> {
        rows["items"].as_array().unwrap().iter().map(|r| (r["values"]["Mesure"].as_str().unwrap().to_lowercase(), r["values"]["Fois"].as_i64().unwrap())).collect()
    };
    let (err, rows) = tool(&app, &key, "base_rows", json!({ "base": "Fréquence des mesures" })).await;
    assert!(!err, "{rows}");
    let mut seen = counts(&rows);
    seen.sort();
    assert_eq!(seen, vec![("fatigue".to_string(), 2), ("toux".to_string(), 1)]);

    // A new row in the source shows at the next read, by id as well as by name.
    tool(&app, &key, "base_add", add("toux")).await;
    let (_, rows) = tool(&app, &key, "base_rows", json!({ "base": id })).await;
    let mut seen = counts(&rows);
    seen.sort();
    assert_eq!(seen, vec![("fatigue".to_string(), 2), ("toux".to_string(), 2)]);

    // A view is read only.
    let (err, refused) = tool(&app, &key, "base_add", json!({ "base": id, "rows": [{ "values": { "Mesure": "x" } }] })).await;
    assert!(err, "{refused}");
}
