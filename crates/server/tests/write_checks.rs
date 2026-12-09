// SPDX-License-Identifier: AGPL-3.0-only
//! Write-time checks: duplicates, similar notes, force, tag registry and tag drift (invented data).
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

async fn setup() -> (axum::Router, String) {
    let dir = std::env::temp_dir().join(format!("arcula-wc-{}", uuid::Uuid::new_v4().simple()));
    std::fs::create_dir_all(&dir).unwrap();
    let path = dir.join("arcula.db");
    let store = arcula_core::Store::open(&path).unwrap();
    store.create_account("alice", None).unwrap();
    store.set_setting("tag_synonyms:alice", r#"{"load":"charge","meeting":"reunion"}"#).unwrap();
    let (key, _) = store.create_key_full("alice", "poste", "admin", None, None).unwrap();
    let app = arcula_server::router_at(store, false, path);
    for name in ["labo", "autre"] {
        let (err, _) = tool(&app, &key, "space_create", json!({ "name": name, "label": name })).await;
        assert!(!err);
    }
    (app, key)
}

#[tokio::test]
async fn an_identical_note_is_not_written_twice() {
    let (app, key) = setup().await;
    let args = json!({ "space": "labo", "text": "Mesure du jour\nvaleur 12", "tags": ["suivi"] });
    let (err, first) = tool(&app, &key, "remember", args.clone()).await;
    assert!(!err);
    assert_eq!(first["outcome"], "created");
    let id = first["fact"]["id"].as_str().unwrap().to_string();

    // Same text, different case and spacing, other tags: same signature as the janitor computes.
    let (err, again) = tool(&app, &key, "remember", json!({ "space": "labo", "text": "mesure DU  jour\nValeur   12" })).await;
    assert!(!err, "a duplicate is an answer, not an error: {again}");
    assert_eq!(again["outcome"], "duplicate");
    assert_eq!(again["existing_id"], id);
    assert_eq!(again["fact"]["id"], id);
    let (_, listed) = tool(&app, &key, "list", json!({ "space": "labo" })).await;
    assert_eq!(listed["items"].as_array().map(Vec::len), Some(1), "{listed}");

    // Another space is another place: the same text is written there.
    let (_, other) = tool(&app, &key, "remember", json!({ "space": "autre", "text": "Mesure du jour\nvaleur 12" })).await;
    assert_eq!(other["outcome"], "created");

    // force goes past the check.
    let (_, forced) = tool(&app, &key, "remember", json!({ "space": "labo", "text": "Mesure du jour\nvaleur 12", "force": true })).await;
    assert_eq!(forced["outcome"], "created");

    // Inside one remember_many call, the second identical note is the duplicate of the first.
    let (err, many) = tool(&app, &key, "remember_many", json!({ "space": "labo", "notes": [
        { "text": "Lot A\nun" }, { "text": "Lot A\nun" }, { "text": "Lot B\ndeux" }
    ] })).await;
    assert!(!err);
    let outcomes: Vec<&str> = many.as_array().unwrap().iter().map(|r| r["outcome"].as_str().unwrap()).collect();
    assert_eq!(outcomes, ["created", "duplicate", "created"], "{many}");
    assert_eq!(many[1]["existing_id"], many[0]["fact"]["id"]);

    // A retired note is gone: the same text can be written again.
    let (_, gone) = tool(&app, &key, "remember", json!({ "space": "labo", "text": "Note éphémère" })).await;
    let gone_id = gone["fact"]["id"].as_str().unwrap().to_string();
    tool(&app, &key, "retire", json!({ "id": gone_id, "reason": "test" })).await;
    let (_, back) = tool(&app, &key, "remember", json!({ "space": "labo", "text": "Note éphémère" })).await;
    assert_eq!(back["outcome"], "created");
}

#[tokio::test]
async fn a_very_close_note_is_written_and_reported() {
    let (app, key) = setup().await;
    let (_, first) = tool(&app, &key, "remember", json!({
        "space": "labo", "text": "Protocole de nettoyage\nrincer la cuve puis sécher avec un chiffon propre avant usage", "tags": ["protocole"]
    })).await;
    let id = first["fact"]["id"].as_str().unwrap().to_string();

    // Same title, same tags, other body.
    let (err, same_title) = tool(&app, &key, "remember", json!({
        "space": "labo", "text": "Protocole de nettoyage\nautre contenu", "tags": ["protocole"]
    })).await;
    assert!(!err);
    assert_eq!(same_title["outcome"], "similar", "{same_title}");
    assert_eq!(same_title["similar"], json!([id]));
    assert!(same_title["advice"].as_str().unwrap().contains("supersede"));
    // The note exists anyway.
    let (_, read) = tool(&app, &key, "read", json!({ "id": same_title["fact"]["id"] })).await;
    assert_eq!(read["text"].as_str().unwrap_or(""), "Protocole de nettoyage\nautre contenu");

    // Nearly the same words, other title.
    let (_, near) = tool(&app, &key, "remember", json!({
        "space": "labo", "text": "Nettoyage\nrincer la cuve puis sécher avec un chiffon propre avant usage ok", "tags": ["protocole"]
    })).await;
    assert_eq!(near["outcome"], "similar", "{near}");

    // Not the same tags: not close.
    let (_, tags) = tool(&app, &key, "remember", json!({
        "space": "labo", "text": "Protocole de nettoyage\nencore autre chose", "tags": ["ailleurs"]
    })).await;
    assert_eq!(tags["outcome"], "created", "{tags}");

    // force: created, no hint.
    let (_, forced) = tool(&app, &key, "remember", json!({
        "space": "labo", "text": "Protocole de nettoyage\nforcé", "tags": ["protocole"], "force": true
    })).await;
    assert_eq!(forced["outcome"], "created");
    assert!(forced.get("similar").is_none());
}

#[tokio::test]
async fn aliases_become_the_canonical_tag_and_drifting_tags_are_noticed() {
    let (app, key) = setup().await;
    // load is an alias of charge (registry), written everywhere the tags are written.
    let (_, one) = tool(&app, &key, "remember", json!({ "space": "labo", "text": "Séance 1", "tags": ["load", "Suivi"] })).await;
    assert_eq!(one["fact"]["tags"], json!(["charge", "Suivi"]), "{one}");
    assert_eq!(one["tags_normalized"], json!([{ "from": "load", "to": "charge" }]));
    assert!(one.get("warnings").is_none(), "a first tag is simply new: {one}");

    let (_, many) = tool(&app, &key, "remember_many", json!({ "space": "labo", "notes": [
        { "text": "Séance 2", "tags": ["LOAD"] }, { "text": "Séance 3", "tags": ["meeting"] }
    ] })).await;
    assert_eq!(many[0]["fact"]["tags"], json!(["charge"]));
    assert_eq!(many[1]["fact"]["tags"], json!(["reunion"]));
    assert_eq!(many[1]["tags_normalized"], json!([{ "from": "meeting", "to": "reunion" }]));

    let id = one["fact"]["id"].as_str().unwrap().to_string();
    let (_, set) = tool(&app, &key, "tags_set", json!({ "id": id, "tags": ["load", "autre"] })).await;
    assert_eq!(set["fact"]["tags"], json!(["charge", "autre"]), "{set}");
    assert_eq!(set["tags_normalized"], json!([{ "from": "load", "to": "charge" }]));

    let (_, sup) = tool(&app, &key, "supersede", json!({ "id": id, "text": "Séance 1 bis", "reason": "maj", "tags": ["meeting"] })).await;
    assert_eq!(sup["fact"]["tags"], json!(["reunion"]), "{sup}");
    assert_eq!(sup["tags_normalized"], json!([{ "from": "meeting", "to": "reunion" }]));

    // A tag that drifts from an existing one: kept, with the proposal. A real new tag: no warning.
    let (_, drift) = tool(&app, &key, "remember", json!({ "space": "labo", "text": "Séance 4", "tags": ["Charges"] })).await;
    assert_eq!(drift["fact"]["tags"], json!(["Charges"]));
    assert_eq!(drift["warnings"][0]["code"], "tag_similar", "{drift}");
    assert_eq!(drift["warnings"][0]["suggestion"], "charge");
    let (_, accent) = tool(&app, &key, "remember", json!({ "space": "labo", "text": "Séance 5", "tags": ["réunion"] })).await;
    assert_eq!(accent["warnings"][0]["suggestion"], "reunion", "{accent}");
    let (_, typo) = tool(&app, &key, "remember", json!({ "space": "labo", "text": "Séance 6", "tags": ["protocoles", "protocole"] })).await;
    assert_eq!(typo["warnings"].as_array().map(Vec::len), Some(1), "the second one is the first one's variant: {typo}");
    let (_, new_tag) = tool(&app, &key, "remember", json!({ "space": "labo", "text": "Séance 7", "tags": ["nutrition"] })).await;
    assert!(new_tag.get("warnings").is_none(), "{new_tag}");
}

#[tokio::test]
async fn the_tags_tool_counts_by_space_and_shows_the_registry() {
    let (app, key) = setup().await;
    for (space, text, tags) in [
        ("labo", "n1", json!(["charge", "suivi"])),
        ("labo", "n2", json!(["charge"])),
        ("autre", "n3", json!(["ailleurs"])),
    ] {
        tool(&app, &key, "remember", json!({ "space": space, "text": text, "tags": tags })).await;
    }
    let (err, labo) = tool(&app, &key, "tags", json!({ "space": "labo" })).await;
    assert!(!err);
    assert_eq!(labo["tags"], json!([{ "tag": "charge", "count": 2 }, { "tag": "suivi", "count": 1 }]), "{labo}");
    assert_eq!(labo["aliases"]["load"], "charge");
    let (_, all) = tool(&app, &key, "tags", json!({})).await;
    assert_eq!(all["tags"].as_array().unwrap().len(), 3, "{all}");
    let (err, missing) = tool(&app, &key, "tags", json!({ "space": "nulle-part" })).await;
    assert!(err, "{missing}");
    let (_, tools) = tool_list(&app, &key).await;
    let entry = tools.iter().find(|t| t["name"] == "tags").unwrap();
    assert!(entry["description"].as_str().unwrap().contains("Read only"));
}

async fn tool_list(app: &axum::Router, key: &str) -> (bool, Vec<Value>) {
    let response = app
        .clone()
        .oneshot(
            Request::post("/mcp")
                .header("authorization", format!("Bearer {key}"))
                .header("content-type", "application/json")
                .body(Body::from(json!({ "jsonrpc": "2.0", "id": 1, "method": "tools/list" }).to_string()))
                .unwrap(),
        )
        .await
        .unwrap();
    let bytes = response.into_body().collect().await.unwrap().to_bytes();
    let value: Value = serde_json::from_slice(&bytes).unwrap();
    (false, value["result"]["tools"].as_array().unwrap().clone())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn concurrent_identical_writes_create_one_note() {
    let (app, key) = setup().await;
    let mut handles = Vec::new();
    for _ in 0..16 {
        let (app, key) = (app.clone(), key.clone());
        handles.push(tokio::spawn(async move {
            tool(&app, &key, "remember", json!({ "space": "labo", "text": "Note concurrente\nmême texte", "tags": ["load"] })).await
        }));
    }
    let mut created = 0;
    let mut duplicates = 0;
    for handle in handles {
        let (err, result) = handle.await.unwrap();
        assert!(!err, "{result}");
        match result["outcome"].as_str().unwrap() {
            "created" => created += 1,
            "duplicate" => duplicates += 1,
            other => panic!("unexpected outcome {other}"),
        }
    }
    assert_eq!((created, duplicates), (1, 15));
    let (_, listed) = tool(&app, &key, "list", json!({ "space": "labo" })).await;
    assert_eq!(listed["items"].as_array().unwrap().len(), 1);
    assert_eq!(listed["items"][0]["tags"], json!(["charge"]));
}

#[tokio::test]
async fn write_answers_are_structured_and_the_tags_cap_is_announced() {
    let (app, key) = setup().await;
    let text = "Plan de la semaine\nlundi course facile mardi repos mercredi seuil jeudi repos vendredi sortie longue";
    let (_, first) = tool(&app, &key, "remember", json!({ "space": "labo", "text": text, "tags": ["plan"] })).await;
    let id = first["fact"]["id"].as_str().unwrap().to_string();
    let (_, dup) = tool(&app, &key, "remember", json!({ "space": "labo", "text": text })).await;
    assert_eq!(dup["skipped"][0]["id"], id.as_str());
    assert_eq!(dup["skipped"][0]["reason"], "identical");
    assert!(dup["message"].as_str().unwrap().contains("existing_id"), "{dup}");

    let close = "Plan de la semaine\nlundi course facile mardi repos mercredi seuil jeudi repos vendredi sortie courte";
    let (_, near) = tool(&app, &key, "remember", json!({ "space": "labo", "text": close, "tags": ["plan"] })).await;
    assert_eq!(near["outcome"], "similar");
    assert_eq!(near["matches"][0]["id"], id.as_str());
    let score = near["matches"][0]["score"].as_f64().unwrap();
    assert!((0.0..=1.0).contains(&score), "{near}");
    assert!(near["message"].as_str().unwrap().contains("supersede"));

    for tag in ["alpha", "alphabet", "beta"] {
        tool(&app, &key, "remember", json!({ "space": "autre", "text": format!("Note {tag}\nvaleur {tag}"), "tags": [tag] })).await;
    }
    let (_, all) = tool(&app, &key, "tags", json!({ "limit": 2 })).await;
    assert_eq!(all["returned"], 2);
    assert_eq!(all["limit"], 2);
    assert_eq!(all["truncated"], true, "{all}");
    assert!(all["total"].as_u64().unwrap() >= 4);
    assert!(all["max_limit"].as_u64().unwrap() >= 100);
    let (_, filtered) = tool(&app, &key, "tags", json!({ "query": "ALPH" })).await;
    let names: Vec<&str> = filtered["tags"].as_array().unwrap().iter().map(|t| t["tag"].as_str().unwrap()).collect();
    assert_eq!(names, ["alpha", "alphabet"], "{filtered}");
    assert_eq!(filtered["truncated"], false);
}

#[tokio::test]
async fn every_tool_carries_mcp_hints() {
    let (app, key) = setup().await;
    let response = app
        .clone()
        .oneshot(
            Request::post("/mcp")
                .header("authorization", format!("Bearer {key}"))
                .header("content-type", "application/json")
                .body(Body::from(json!({ "jsonrpc": "2.0", "id": 1, "method": "tools/list" }).to_string()))
                .unwrap(),
        )
        .await
        .unwrap();
    let bytes = response.into_body().collect().await.unwrap().to_bytes();
    let value: Value = serde_json::from_slice(&bytes).unwrap();
    let tools = value["result"]["tools"].as_array().unwrap();
    assert!(tools.len() > 30);
    for tool in tools {
        let a = &tool["annotations"];
        for hint in ["readOnlyHint", "destructiveHint", "idempotentHint"] {
            assert!(a[hint].is_boolean(), "{} lacks {hint}", tool["name"]);
        }
        assert!(tool["description"].as_str().unwrap().len() > 30, "{} description too short", tool["name"]);
    }
    let by = |n: &str| tools.iter().find(|t| t["name"] == n).unwrap()["annotations"].clone();
    assert_eq!(by("recall")["readOnlyHint"], true);
    assert_eq!(by("remember")["readOnlyHint"], false);
    assert_eq!(by("retire")["destructiveHint"], true);
    assert_eq!(by("tags")["readOnlyHint"], true);
}

#[tokio::test]
async fn supersede_with_an_expected_version_answers_a_conflict_instead_of_failing() {
    let (app, key) = setup().await;
    let (_, first) = tool(&app, &key, "remember", json!({ "space": "labo", "text": "Seuil\nvaleur 1" })).await;
    let id = first["fact"]["id"].as_str().unwrap().to_string();
    let version = first["fact"]["version"].as_u64().unwrap();

    // Both writers read the same version; the first wins.
    let (err, won) = tool(&app, &key, "supersede", json!({ "id": id, "text": "Seuil\nvaleur 2", "reason": "maj", "expected_version": version })).await;
    assert!(!err);
    assert_eq!(won["outcome"], "superseded");
    let new_id = won["fact"]["id"].as_str().unwrap().to_string();

    let (err, lost) = tool(&app, &key, "supersede", json!({ "id": id, "text": "Seuil\nvaleur 3", "reason": "maj", "expected_version": version })).await;
    assert!(!err, "a conflict is an answer, not an error: {lost}");
    assert_eq!(lost["outcome"], "conflict");
    assert_eq!(lost["reason"], "replaced");
    assert_eq!(lost["current"]["id"], new_id.as_str());
    assert_eq!(lost["current"]["text"], "Seuil\nvaleur 2");
    assert!(lost["message"].as_str().unwrap().contains("expected_version"));

    // An in-place edit moves the version: a stale expected_version is a conflict, the right one passes.
    let current_version = lost["current"]["version"].as_u64().unwrap();
    tool(&app, &key, "tags_set", json!({ "id": new_id, "tags": ["suivi"] })).await;
    let (_, stale) = tool(&app, &key, "supersede", json!({ "id": new_id, "text": "Seuil\nvaleur 4", "reason": "maj", "expected_version": current_version })).await;
    assert_eq!(stale["outcome"], "conflict", "{stale}");
    assert_eq!(stale["reason"], "modified");
    let fresh = stale["current"]["version"].as_u64().unwrap();
    let (_, ok) = tool(&app, &key, "supersede", json!({ "id": new_id, "text": "Seuil\nvaleur 4", "reason": "maj", "expected_version": fresh })).await;
    assert_eq!(ok["outcome"], "superseded", "{ok}");

    // Without expected_version the previous behaviour is unchanged.
    let (err, plain) = tool(&app, &key, "supersede", json!({ "id": id, "text": "Seuil\nvaleur 5", "reason": "maj" })).await;
    assert!(err, "{plain}");
}

#[tokio::test]
async fn recall_has_an_end_bound_and_any_or_all_tags() {
    let (app, key) = setup().await;
    for (text, tags, at) in [("Course lundi\nfacile", json!(["sport", "course"]), 1_000), ("Natation mardi\nlongue", json!(["sport", "eau"]), 2_000), ("Lecture mercredi\nroman", json!(["loisir"]), 3_000)] {
        let (err, _) = tool(&app, &key, "remember", json!({ "space": "labo", "text": text, "tags": tags, "at": at })).await;
        assert!(!err);
    }
    let titles = |v: &Value| -> Vec<String> {
        let items = v["items"].as_array().cloned().or_else(|| v.as_array().cloned()).unwrap_or_default();
        let mut out: Vec<String> = items.iter().map(|i| [&i["excerpt"], &i["text"], &i["fact"]["excerpt"], &i["fact"]["text"]].into_iter().find_map(|v| v.as_str()).unwrap_or_else(|| panic!("no text in {i}")).lines().next().unwrap().to_string()).collect();
        out.sort();
        out
    };
    let (_, all) = tool(&app, &key, "list", json!({ "space": "labo", "tags": ["sport", "eau"] })).await;
    assert_eq!(titles(&all), ["Natation mardi"]);
    let (_, any) = tool(&app, &key, "list", json!({ "space": "labo", "tags": ["course", "loisir"], "tags_mode": "any" })).await;
    assert_eq!(titles(&any), ["Course lundi", "Lecture mercredi"]);
    let (_, until) = tool(&app, &key, "list", json!({ "space": "labo", "until": 2_000 })).await;
    assert_eq!(titles(&until), ["Course lundi", "Natation mardi"]);
    let (_, window) = tool(&app, &key, "list", json!({ "space": "labo", "since": 1_500, "until": 2_500 })).await;
    assert_eq!(titles(&window), ["Natation mardi"]);
    let (_, recalled) = tool(&app, &key, "recall", json!({ "query": "sport", "tags": ["eau", "loisir"], "tags_mode": "any", "until": 2_000 })).await;
    assert_eq!(titles(&recalled), ["Natation mardi"]);
    let (err, bad) = tool(&app, &key, "list", json!({ "tags_mode": "some" })).await;
    assert!(err, "{bad}");
}

#[tokio::test]
async fn a_note_identical_once_punctuation_case_and_accents_are_ignored_is_a_duplicate() {
    let (app, key) = setup().await;
    let (err, first) = tool(&app, &key, "remember", json!({ "space": "labo", "text": "Test anti-doublons de l'atelier, 09/12 : la sauvegarde nocturne a été vérifiée" })).await;
    assert!(!err);
    assert_eq!(first["outcome"], "created");
    let id = first["fact"]["id"].as_str().unwrap().to_string();
    let (err, again) = tool(&app, &key, "remember", json!({ "space": "labo", "text": "test anti-doublons de l'atelier 09/12 - la sauvegarde nocturne a ete verifiee…" })).await;
    assert!(!err, "{again}");
    assert_eq!(again["outcome"], "duplicate", "{again}");
    assert_eq!(again["existing_id"], id);
    // A really different note is still written.
    let (_, other) = tool(&app, &key, "remember", json!({ "space": "labo", "text": "Test anti-doublons de l'atelier, 10/12 : la sauvegarde nocturne a été vérifiée" })).await;
    assert_ne!(other["outcome"], "duplicate", "{other}");
}
