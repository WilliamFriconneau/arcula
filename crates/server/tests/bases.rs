// SPDX-License-Identifier: AGPL-3.0-only
//! Typed tables over MCP: the tools of the usual memory-server surface, on a throwaway
//! instance with invented data.

mod common;

use arcula_core::{EventKind, Store};
use axum::body::Body;
use axum::http::Request;
use common::{detail, fixture, fixture_with, legacy_event, router, tool, tool_with, Fixture};
use http_body_util::BodyExt;
use serde_json::{json, Value};
use tower::ServiceExt;

async fn suivi(f: &Fixture) -> String {
    let base = tool(
        f,
        "base_create",
        json!({ "space": "docs", "name": "Arrosage", "columns": [
            { "name": "plante", "kind": "text", "required": true },
            { "name": "litres", "kind": "number" },
            { "name": "fait", "kind": "bool" }
        ]}),
    )
    .await
    .unwrap();
    base["id"].as_str().unwrap().to_owned()
}

#[tokio::test]
async fn every_base_tool_works_end_to_end() {
    let f = fixture().await;
    let created = tool(
        &f,
        "base_create",
        json!({ "space": "docs", "name": "Arrosage", "columns": [
            { "name": "plante", "kind": "text", "required": true },
            { "name": "litres", "kind": "number" }
        ]}),
    )
    .await
    .unwrap();
    assert_eq!(created["space"], "docs");
    assert_eq!(created["columns"][0]["required"], true);
    assert_eq!(created["columns"][1]["required"], false);
    let id = created["id"].as_str().unwrap();
    assert_eq!(id.len(), 32);

    let added = tool(
        &f,
        "base_add",
        json!({ "base": id, "rows": [
            { "values": { "plante": "Fougere", "litres": 0.5 }, "at": 1000 },
            { "values": { "plante": "Cactus", "litres": 0.1 }, "at": 2000 }
        ]}),
    )
    .await
    .unwrap();
    assert_eq!(added.as_array().unwrap().len(), 2);
    assert_eq!(added[0]["outcome"], "created");
    // The caller has the values: a created row is answered by its id.
    assert!(added[0]["row"].get("values").is_none());
    let fougere = added[0]["row"]["id"].as_str().unwrap().to_owned();
    let cactus = added[1]["row"]["id"].as_str().unwrap().to_owned();
    assert_eq!(fougere.len(), 32);

    let listed = tool(&f, "base_list", json!({})).await.unwrap();
    assert_eq!(listed[0]["name"], "Arrosage");
    assert_eq!(listed[0]["rows"], 2);
    assert_eq!(listed[0]["columns"], json!(["plante*", "litres:number"]));
    let detailed = tool(&f, "base_list", json!({ "full": true })).await.unwrap();
    assert_eq!(detailed[0]["columns"][1], json!({ "name": "litres", "kind": "number", "required": false }));
    assert_eq!(tool(&f, "base_list", json!({ "space": "autre" })).await.unwrap(), json!([]));

    // Newest first by at; oldest_first reverses; the cursor continues the same listing.
    let rows = tool(&f, "base_rows", json!({ "base": id })).await.unwrap();
    assert_eq!(rows["items"][0]["values"]["plante"], "Cactus");
    assert!(rows["items"][0]["author"].is_string());
    assert!(rows["items"][0].get("status").is_none(), "only an unusual status is said");
    assert!(rows["next_cursor"].is_null());
    let oldest = tool(&f, "base_rows", json!({ "base": id, "oldest_first": true, "limit": 1 })).await.unwrap();
    assert_eq!(oldest["items"][0]["values"]["plante"], "Fougere");
    let next = tool(&f, "base_rows", json!({ "base": id, "oldest_first": true, "limit": 1, "cursor": oldest["next_cursor"] })).await.unwrap();
    assert_eq!(next["items"][0]["values"]["plante"], "Cactus");
    assert!(next["next_cursor"].is_null());
    let filtered = tool(&f, "base_rows", json!({ "base": id, "filters": { "plante": "Fougere" }, "since": 500, "until": 1500 })).await.unwrap();
    assert_eq!(filtered["items"].as_array().unwrap().len(), 1);
    let none = tool(&f, "base_rows", json!({ "base": id, "filters": { "litres": 0.1 }, "until": 1500 })).await.unwrap();
    assert!(none["items"].as_array().unwrap().is_empty());
    let by_number = tool(&f, "base_rows", json!({ "base": id, "filters": { "litres": 0.1 } })).await.unwrap();
    assert_eq!(by_number["items"][0]["id"], cactus);

    // A replacement keeps the at, points to the old row, and leaves the old one in history.
    let updated = tool(&f, "base_update", json!({ "row": fougere, "values": { "plante": "Fougere", "litres": 0.7 }, "reason": "Mesure corrigee" })).await.unwrap();
    assert_eq!(updated["replaces"], fougere);
    assert_eq!(updated["at"], 1000);
    let current = tool(&f, "base_rows", json!({ "base": id, "oldest_first": true })).await.unwrap();
    assert_eq!(current["items"][0]["id"], updated["id"]);
    assert_eq!(current["items"][0]["values"]["litres"], 0.7);
    let old = tool(&f, "base_rows", json!({ "base": id, "status": "superseded" })).await.unwrap();
    assert_eq!(old["items"][0]["id"], fougere);
    assert_eq!(old["items"][0]["reason"], "Mesure corrigee");
    // A superseded row cannot be replaced or retired again.
    let again = tool(&f, "base_update", json!({ "row": fougere, "values": { "plante": "X" }, "reason": "r" })).await.unwrap_err();
    assert_eq!(detail(&again), "Conflict");
    let again = tool(&f, "base_retire", json!({ "row": fougere, "reason": "r" })).await.unwrap_err();
    assert_eq!(detail(&again), "Conflict");

    assert_eq!(tool(&f, "base_retire", json!({ "row": cactus, "reason": "Saisie par erreur" })).await.unwrap(), json!({}));
    assert_eq!(tool(&f, "base_list", json!({ "space": "docs" })).await.unwrap()[0]["rows"], 1);
    let retired = tool(&f, "base_rows", json!({ "base": id, "status": "retired" })).await.unwrap();
    assert_eq!(retired["items"][0]["reason"], "Saisie par erreur");
}

#[tokio::test]
async fn a_replayed_origin_writes_once_even_inside_a_batch() {
    let f = fixture().await;
    let base = suivi(&f).await;
    let rows = json!([{ "values": { "plante": "Fougere" }, "origin": ["journal", "entree-1"] }]);
    let first = tool(&f, "base_add", json!({ "base": base, "rows": rows })).await.unwrap();
    let second = tool(&f, "base_add", json!({ "base": base, "rows": rows })).await.unwrap();
    assert_eq!(first[0]["outcome"], "created");
    assert_eq!(second[0]["outcome"], "replayed");
    assert_eq!(first[0]["row"]["id"], second[0]["row"]["id"]);
    assert_eq!(second[0]["row"]["origin"], json!(["journal", "entree-1"]));
    let twice = json!([
        { "values": { "plante": "Cactus" }, "origin": ["journal", "entree-2"] },
        { "values": { "plante": "Cactus" }, "origin": ["journal", "entree-2"] }
    ]);
    let both = tool(&f, "base_add", json!({ "base": base, "rows": twice })).await.unwrap();
    assert_eq!(both[0]["outcome"], "created");
    assert_eq!(both[1]["outcome"], "replayed");
    assert_eq!(tool(&f, "base_list", json!({})).await.unwrap()[0]["rows"], 2);
    // After a replacement, the origin answers the current version of the row.
    let row = first[0]["row"]["id"].as_str().unwrap();
    let updated = tool(&f, "base_update", json!({ "row": row, "values": { "plante": "Fougere", "litres": 1 }, "reason": "Precision" })).await.unwrap();
    let third = tool(&f, "base_add", json!({ "base": base, "rows": rows })).await.unwrap();
    assert_eq!(third[0]["outcome"], "replayed");
    assert_eq!(third[0]["row"]["id"], updated["id"]);
}

#[tokio::test]
async fn ids_designate_objects_by_prefix_and_ambiguity_lists_candidates() {
    let a = "abcdef01".to_string() + &"0".repeat(24);
    let b = "abcdef01".to_string() + &"1".repeat(24);
    let c = "abcdef02".to_string() + &"2".repeat(24);
    let legacy = vec![
        legacy_event("docs", EventKind::SpaceCreated, json!({})),
        legacy_event("docs", EventKind::BaseCreated, json!({ "id": "f".repeat(32), "name": "Suivi", "columns": [{ "name": "jour", "kind": "date" }], "created_at": 1 })),
        legacy_event("docs", EventKind::RowsAdded, json!({ "base": "f".repeat(32), "rows": [
            { "id": a, "values": { "jour": "2026-01-01" }, "at": 1, "author": "x", "source": "mcp" },
            { "id": b, "values": { "jour": "2026-01-02" }, "at": 2, "author": "x", "source": "mcp" },
            { "id": c, "values": { "jour": "2026-01-03" }, "at": 3, "author": "x", "source": "mcp" }
        ]})),
    ];
    let f = fixture_with(legacy).await;
    // A unique prefix of 8 characters or more designates the row or the base.
    let found = tool(&f, "base_retire", json!({ "row": &c[..8], "reason": "test" })).await.unwrap();
    assert_eq!(found, json!({}));
    let rows = tool(&f, "base_rows", json!({ "base": &"f".repeat(12), "status": "retired" })).await.unwrap();
    assert_eq!(rows["items"][0]["id"], c);
    // An ambiguous prefix is refused with the candidates.
    let error = tool(&f, "base_retire", json!({ "row": &a[..8], "reason": "test" })).await.unwrap_err();
    assert!(detail(&error).starts_with("ambiguous: several objects match this prefix"), "{error}");
    assert!(detail(&error).contains(&a) && detail(&error).contains(&b), "{error}");
    // A prefix that is too short or unknown is not found; the full id works.
    for wanted in [&a[..7], "deadbeef", "zzzzzzzz"] {
        let error = tool(&f, "base_retire", json!({ "row": wanted, "reason": "test" })).await.unwrap_err();
        assert_eq!(detail(&error), "not found", "{wanted}");
    }
    assert_eq!(tool(&f, "base_retire", json!({ "row": b, "reason": "test" })).await.unwrap(), json!({}));
}

#[tokio::test]
async fn space_rights_apply_to_every_base_tool() {
    let f = fixture().await;
    let base = suivi(&f).await;
    let row = tool(&f, "base_add", json!({ "base": base, "rows": [{ "values": { "plante": "Fougere" } }] })).await.unwrap()[0]["row"]["id"]
        .as_str()
        .unwrap()
        .to_owned();
    let add = json!({ "base": base, "rows": [{ "values": { "plante": "Lierre" } }] });
    // A write grant reads and writes.
    assert!(tool_with(&f.app, &f.write, "base_add", add.clone()).await.is_ok());
    assert_eq!(tool_with(&f.app, &f.write, "base_list", json!({})).await.unwrap().as_array().unwrap().len(), 1);
    // A read grant reads and may not write.
    assert_eq!(tool_with(&f.app, &f.read, "base_rows", json!({ "base": base })).await.unwrap()["items"].as_array().unwrap().len(), 2);
    for (name, args) in [
        ("base_add", add.clone()),
        ("base_update", json!({ "row": row, "values": { "plante": "X" }, "reason": "r" })),
        ("base_retire", json!({ "row": row, "reason": "r" })),
        ("base_drop", json!({ "base": base, "reason": "r" })),
        ("base_create", json!({ "space": "docs", "name": "Autre", "columns": [{ "name": "a", "kind": "text" }] })),
    ] {
        let error = tool_with(&f.app, &f.read, name, args).await.unwrap_err();
        assert_eq!(error["error"]["code"], "space_not_allowed", "{name}");
        assert_eq!(detail(&error), "Write access required", "{name}");
    }
    // A deposit-only key and a key limited to another space cannot even see the base.
    for key in [&f.deposit, &f.other] {
        for (name, args) in [
            ("base_rows", json!({ "base": base })),
            ("base_add", add.clone()),
            ("base_retire", json!({ "row": row, "reason": "r" })),
            ("base_update", json!({ "row": row, "values": { "plante": "X" }, "reason": "r" })),
            ("base_drop", json!({ "base": base, "reason": "r" })),
        ] {
            let error = tool_with(&f.app, key, name, args).await.unwrap_err();
            assert_eq!(detail(&error), "not found", "{name}");
        }
        let error = tool_with(&f.app, key, "base_list", json!({ "space": "docs" })).await.unwrap_err();
        assert_eq!(detail(&error), "not found");
        assert_eq!(tool_with(&f.app, key, "base_list", json!({})).await.unwrap(), json!([]));
    }
    // Nothing was written by the refusals.
    assert_eq!(tool(&f, "base_list", json!({})).await.unwrap()[0]["rows"], 2);
    // They reached the anomaly journal with the space of the base.
    let anomalies = tool(&f, "anomalies", json!({})).await.unwrap();
    let items = anomalies["items"].as_array().unwrap();
    assert!(items.iter().any(|i| i["kind"] == "forbidden_write" && i["space"] == "docs" && i["tool"] == "base_add" && i["client"] == "lecteur"), "{items:?}");
    assert!(items.iter().any(|i| i["kind"] == "forbidden_space" && i["space"] == "docs" && i["tool"] == "base_rows"), "{items:?}");
    // The other space belongs to the key limited to it.
    let own = tool_with(&f.app, &f.other, "base_create", json!({ "space": "autre", "name": "Arrosage", "columns": [{ "name": "a", "kind": "text" }] })).await;
    assert!(own.is_ok(), "same name in another space is allowed: {own:?}");
}

#[tokio::test]
async fn validation_errors_carry_the_reference_messages() {
    let f = fixture().await;
    let base = suivi(&f).await;
    let message = |error: Value| detail(&error).to_owned();
    // Types, required columns, unknown columns, batch position.
    let error = tool(&f, "base_add", json!({ "base": base, "rows": [
        { "values": { "plante": "Fougere" } },
        { "values": { "plante": "Cactus", "litres": "beaucoup" } }
    ]})).await.unwrap_err();
    assert_eq!(message(error), "Row 2: Column \"litres\" expects a finite number");
    assert_eq!(tool(&f, "base_list", json!({})).await.unwrap()[0]["rows"], 0, "all or nothing");
    let error = tool(&f, "base_add", json!({ "base": base, "rows": [{ "values": {} }] })).await.unwrap_err();
    assert_eq!(message(error), "Row 1: Column \"plante\" is required and expects text");
    let error = tool(&f, "base_add", json!({ "base": base, "rows": [{ "values": { "plante": "x", "inconnue": 1 } }] })).await.unwrap_err();
    assert_eq!(message(error), "Row 1: Unknown column \"inconnue\"");
    let error = tool(&f, "base_add", json!({ "base": base, "rows": [{ "values": { "plante": "x", "fait": "oui" } }] })).await.unwrap_err();
    assert_eq!(message(error), "Row 1: Column \"fait\" expects a bool (true or false)");
    let error = tool(&f, "base_add", json!({ "base": base, "rows": [{ "values": { "plante": null } }] })).await.unwrap_err();
    assert_eq!(message(error), "Row 1: Column \"plante\" is required and expects text");
    let error = tool(&f, "base_add", json!({ "base": base, "rows": [{ "values": { "litres": 1 } }] })).await.unwrap_err();
    assert_eq!(message(error), "Row 1: Column \"plante\" is required and expects text");
    let error = tool(&f, "base_add", json!({ "base": base, "rows": [{ "values": { "plante": "x" }, "at": 4_000_000_000_i64 }] })).await.unwrap_err();
    assert_eq!(message(error), "Row 1: Capture time cannot be more than five minutes in the future");
    let big = "x".repeat(20_001);
    let error = tool(&f, "base_add", json!({ "base": base, "rows": [{ "values": { "plante": big } }] })).await.unwrap_err();
    assert_eq!(message(error), "Row 1: The values of a row cannot exceed 20,000 bytes");
    let error = tool(&f, "base_rows", json!({ "base": base, "filters": { "fait": "oui" } })).await.unwrap_err();
    assert_eq!(message(error), "Column \"fait\" expects a bool (true or false)");
    let error = tool(&f, "base_rows", json!({ "base": base, "filters": { "inconnue": 1 } })).await.unwrap_err();
    assert_eq!(message(error), "Unknown column \"inconnue\"");
    let error = tool(&f, "base_rows", json!({ "base": base, "cursor": "pasuncurseur" })).await.unwrap_err();
    assert_eq!(message(error), "Invalid list cursor");
    // Dates and integers.
    let dated = tool(&f, "base_create", json!({ "space": "docs", "name": "Dates", "columns": [
        { "name": "jour", "kind": "date" }, { "name": "n", "kind": "integer" }
    ]})).await.unwrap();
    let dated = dated["id"].as_str().unwrap();
    for (values, expect) in [
        (json!({ "jour": "2026-02-30" }), "Row 1: Column \"jour\" expects a date (YYYY-MM-DD)"),
        (json!({ "jour": "2026-1-1" }), "Row 1: Column \"jour\" expects a date (YYYY-MM-DD)"),
        (json!({ "n": 1.5 }), "Row 1: Column \"n\" expects an integer"),
    ] {
        let error = tool(&f, "base_add", json!({ "base": dated, "rows": [{ "values": values }] })).await.unwrap_err();
        assert_eq!(message(error), expect);
    }
    assert!(tool(&f, "base_add", json!({ "base": dated, "rows": [{ "values": { "jour": "2028-02-29", "n": 3 } }] })).await.is_ok());
}

#[tokio::test]
async fn malformed_requests_are_clean_errors() {
    let f = fixture().await;
    let base = suivi(&f).await;
    let too_many: Vec<Value> = (0..501).map(|_| json!({ "values": { "plante": "x" } })).collect();
    let columns: Vec<Value> = (0..41).map(|i| json!({ "name": format!("c{i}"), "kind": "text" })).collect();
    for (name, args) in [
        ("base_create", json!({ "space": "docs", "name": "Pots" })),
        ("base_create", json!({ "space": "docs", "name": "Pots", "columns": [{ "name": "taille", "kind": "monnaie" }] })),
        ("base_create", json!({ "space": "docs", "name": "Pots", "columns": "taille" })),
        ("base_create", json!({ "space": "docs", "name": "Pots", "columns": [] })),
        ("base_create", json!({ "space": "docs", "name": "Pots", "columns": columns })),
        ("base_add", json!({ "base": base, "rows": [] })),
        ("base_add", json!({ "base": base, "rows": too_many })),
        ("base_add", json!({ "base": base, "rows": [{ "values": [1] }] })),
        ("base_add", json!({ "base": base, "rows": [{ "at": 1 }] })),
        ("base_add", json!({ "base": base, "rows": [{ "values": {}, "x": 1 }] })),
        ("base_add", json!({ "base": base, "rows": [{ "values": {}, "origin": ["a"] }] })),
        ("base_rows", json!({ "base": base, "filters": "plante" })),
        ("base_rows", json!({ "base": base, "limit": 0 })),
        ("base_rows", json!({ "base": base, "limit": 201 })),
        ("base_rows", json!({ "base": base, "status": "active", "extra": 1 })),
        ("base_rows", json!({ "base": base, "status": "inconnu" })),
        ("base_update", json!({ "row": "x", "values": {} })),
        ("base_retire", json!({ "row": 3, "reason": "x" })),
        ("base_drop", json!({ "base": base })),
    ] {
        let error = tool(&f, name, args).await.unwrap_err();
        assert!(detail(&error).starts_with("Invalid tool arguments: "), "{name}: {error}");
        assert_eq!(error["error"]["code"], "invalid_argument");
    }
    // Rules checked after the shape.
    for (columns, expect) in [
        (json!([{ "name": "a", "kind": "text" }, { "name": "A", "kind": "text" }]), "Column name \"A\" is already used or reserved"),
        (json!([{ "name": "id", "kind": "text" }]), "Column name \"id\" is already used or reserved"),
        (json!([{ "name": "At", "kind": "text" }]), "Column name \"At\" is already used or reserved"),
        (json!([{ "name": "", "kind": "text" }]), "A column name must be 1 to 40 characters without control characters"),
    ] {
        let error = tool(&f, "base_create", json!({ "space": "docs", "name": "Regles", "columns": columns })).await.unwrap_err();
        assert_eq!(detail(&error), expect);
    }
    let error = tool(&f, "base_create", json!({ "space": "docs", "name": "", "columns": [{ "name": "a", "kind": "text" }] })).await.unwrap_err();
    assert_eq!(detail(&error), "A base name must be 1 to 80 characters without control characters");
    let error = tool(&f, "base_create", json!({ "space": "absent", "name": "Pots", "columns": [{ "name": "a", "kind": "text" }] })).await.unwrap_err();
    assert_eq!(detail(&error), "not found");
    // A name is unique per space whatever its case, and an identical request does not duplicate it.
    let error = tool(&f, "base_create", json!({ "space": "docs", "name": "arrosage", "columns": [{ "name": "taille", "kind": "integer" }] })).await.unwrap_err();
    assert_eq!(detail(&error), "Conflict");
    let error = tool(&f, "base_create", json!({ "space": "docs", "name": "ARROSAGE", "columns": [{ "name": "plante", "kind": "text", "required": true }, { "name": "litres", "kind": "number" }, { "name": "fait", "kind": "bool" }] })).await.unwrap_err();
    assert_eq!(detail(&error), "Conflict");
    assert_eq!(tool(&f, "base_list", json!({})).await.unwrap().as_array().unwrap().len(), 1);
    // An unknown tool or base is a clean refusal.
    assert_eq!(detail(&tool(&f, "base_rows", json!({ "base": "inconnue" })).await.unwrap_err()), "not found");
}

#[tokio::test]
async fn a_dropped_base_is_hidden_not_erased_and_comes_back_with_base_create() {
    let f = fixture().await;
    let base = suivi(&f).await;
    let added = tool(&f, "base_add", json!({ "base": base, "rows": [
        { "values": { "plante": "Fougere" }, "at": 10 }, { "values": { "plante": "Cactus" }, "at": 20 }
    ]})).await.unwrap();
    // Refused while active rows remain, with their number.
    let error = tool(&f, "base_drop", json!({ "base": base, "reason": "Plus utile" })).await.unwrap_err();
    assert_eq!(detail(&error), "The base still has 2 active rows: retire them first");
    for row in added.as_array().unwrap() {
        tool(&f, "base_retire", json!({ "row": row["row"]["id"], "reason": "Nettoyage" })).await.unwrap();
    }
    assert_eq!(tool(&f, "base_drop", json!({ "base": base, "reason": "Plus utile" })).await.unwrap(), json!({}));
    assert_eq!(tool(&f, "base_list", json!({})).await.unwrap(), json!([]));
    assert_eq!(detail(&tool(&f, "base_rows", json!({ "base": base })).await.unwrap_err()), "not found");
    assert_eq!(detail(&tool(&f, "base_drop", json!({ "base": base, "reason": "x" })).await.unwrap_err()), "not found");
    // Other columns: refused, the dropped base stays as it was.
    let error = tool(&f, "base_create", json!({ "space": "docs", "name": "arrosage", "columns": [{ "name": "autre", "kind": "text" }] })).await.unwrap_err();
    assert_eq!(detail(&error), "A dropped base of that name exists with other columns");
    // The same name and columns bring it back, with its id and its history.
    let back = tool(&f, "base_create", json!({ "space": "docs", "name": "Arrosage", "columns": [
        { "name": "plante", "kind": "text", "required": true },
        { "name": "litres", "kind": "number" },
        { "name": "fait", "kind": "bool" }
    ]})).await.unwrap();
    assert_eq!(back["id"], base);
    assert_eq!(tool(&f, "base_list", json!({})).await.unwrap()[0]["rows"], 0);
    let history = tool(&f, "base_rows", json!({ "base": base, "status": "retired" })).await.unwrap();
    assert_eq!(history["items"].as_array().unwrap().len(), 2);
    assert!(tool(&f, "base_add", json!({ "base": base, "rows": [{ "values": { "plante": "Lierre" } }] })).await.is_ok());
    // It survives a restart of the instance.
    let path = f.dir.path().join("arcula.db");
    let app = router(&path, Store::open(&path).unwrap());
    let listed = tool_with(&app, &f.admin, "base_list", json!({})).await.unwrap();
    assert_eq!(listed[0]["id"], base);
    assert_eq!(listed[0]["rows"], 1);
}

#[tokio::test]
async fn an_old_journal_replays_with_stable_ids_and_takes_the_new_tools() {
    let legacy = || vec![
        legacy_event("docs", EventKind::SpaceCreated, json!({})),
        legacy_event("docs", EventKind::BaseImported, json!({
            "id": "b-ancienne", "name": "Poids",
            "columns": [{ "name": "jour", "kind": "date", "required": true }, { "name": "kg", "kind": "number" }],
            "rows": [["2026-01-01", "70.5"], ["2026-01-02", "70"], ["2026-01-02", "70"]],
            "created_at": 1_700_000_000
        })),
    ];
    let f = fixture_with(legacy()).await;
    let listed = tool(&f, "base_list", json!({})).await.unwrap();
    assert_eq!(listed[0]["id"], "b-ancienne");
    assert_eq!(listed[0]["rows"], 3);
    let rows = tool(&f, "base_rows", json!({ "base": "b-ancienne", "oldest_first": true })).await.unwrap();
    let items = rows["items"].as_array().unwrap();
    assert_eq!(items.len(), 3);
    assert_eq!(items[0]["values"], json!({ "jour": "2026-01-01", "kg": 70.5 }));
    assert_eq!(items[0]["source"], "import");
    let ids: Vec<String> = items.iter().map(|row| row["id"].as_str().unwrap().to_owned()).collect();
    assert!(ids.iter().all(|id| id.len() == 32 && id.bytes().all(|b| b.is_ascii_hexdigit())));
    assert_eq!(ids.iter().collect::<std::collections::BTreeSet<_>>().len(), 3);

    // Replaying the same old journal on another instance gives the same ids.
    let again = fixture_with(legacy()).await;
    let rows = tool(&again, "base_rows", json!({ "base": "b-ancienne", "oldest_first": true })).await.unwrap();
    let same: Vec<String> = rows["items"].as_array().unwrap().iter().map(|row| row["id"].as_str().unwrap().to_owned()).collect();
    assert_eq!(ids, same);

    // The new tools work on an old base: add, replace, retire; the active view follows.
    let row = &ids[0];
    let updated = tool(&f, "base_update", json!({ "row": row, "values": { "jour": "2026-01-01", "kg": 71 }, "reason": "Balance" })).await.unwrap();
    assert_eq!(updated["replaces"], *row);
    tool(&f, "base_retire", json!({ "row": ids[1], "reason": "Doublon" })).await.unwrap();
    tool(&f, "base_add", json!({ "base": "b-ancienne", "rows": [{ "values": { "jour": "2026-01-03", "kg": 69.8 } }] })).await.unwrap();
    assert_eq!(tool(&f, "base_list", json!({})).await.unwrap()[0]["rows"], 3);
    // The old pages and exports keep reading the active rows in order.
    let state = Store::open(f.dir.path().join("accounts/alice/arcula.db")).unwrap().state().unwrap();
    let base = &state.bases[&("alice".to_string(), "docs".to_string(), "b-ancienne".to_string())];
    assert_eq!(
        base.rows,
        vec![
            vec!["2026-01-01".to_string(), "71".to_string()],
            vec!["2026-01-02".to_string(), "70".to_string()],
            vec!["2026-01-03".to_string(), "69.8".to_string()],
        ]
    );
}

#[tokio::test]
async fn the_old_row_tools_are_replaced_and_the_schemas_follow_the_reference() {
    let f = fixture().await;
    let response = f
        .app
        .clone()
        .oneshot(
            Request::post("/mcp")
                .header("authorization", format!("Bearer {}", f.admin))
                .header("content-type", "application/json")
                .body(Body::from(json!({ "jsonrpc": "2.0", "id": 1, "method": "tools/list" }).to_string()))
                .unwrap(),
        )
        .await
        .unwrap();
    let bytes = response.into_body().collect().await.unwrap().to_bytes();
    let listing: Value = serde_json::from_slice(&bytes).unwrap();
    let tools = listing["result"]["tools"].as_array().unwrap();
    let names: Vec<&str> = tools.iter().map(|t| t["name"].as_str().unwrap()).collect();
    let unique: std::collections::BTreeSet<&&str> = names.iter().collect();
    assert_eq!(unique.len(), names.len(), "no tool name twice");
    let find = |name: &str| tools.iter().find(|t| t["name"] == name).unwrap_or_else(|| panic!("{name}"));
    for name in ["base_create", "base_list", "base_rows", "base_add", "base_update", "base_retire", "base_drop", "dashboards", "dashboard_snapshot"] {
        assert_eq!(find(name)["inputSchema"]["additionalProperties"], false, "{name}");
    }
    let add = find("base_add");
    assert_eq!(add["inputSchema"]["required"], json!(["base", "rows"]));
    assert_eq!(add["inputSchema"]["properties"]["rows"]["maxItems"], 500);
    assert_eq!(add["inputSchema"]["properties"]["rows"]["items"]["properties"]["origin"]["minItems"], 2);
    assert!(add["inputSchema"]["properties"].get("row").is_none());
    assert_eq!(find("base_create")["inputSchema"]["properties"]["columns"]["maxItems"], 40);
    assert_eq!(find("base_rows")["inputSchema"]["properties"]["limit"]["maximum"], 200);
    assert_eq!(find("base_update")["inputSchema"]["required"], json!(["row", "values", "reason"]));
    // The previous shape (space, base_id, row[]) is refused.
    let error = tool(&f, "base_add", json!({ "space": "docs", "base_id": "x", "row": ["a"] })).await.unwrap_err();
    assert!(detail(&error).starts_with("Invalid tool arguments: "));
}

#[tokio::test]
async fn health_ingest_writes_rows_with_ids_and_keeps_replaced_versions() {
    let f = fixture().await;
    let record = |steps: i64| {
        json!([{ "kind": "vitals_day", "id": "2026-01-05", "data": { "date": "2026-01-05", "steps": steps, "resting_heart_rate_bpm": 54 } }])
    };
    let ingest = |steps: i64| tool(&f, "health_ingest", json!({ "space": "docs", "source": "kalios", "records": record(steps) }));
    assert_eq!(ingest(7000).await.unwrap()["created"], 1);
    let bases = tool(&f, "base_list", json!({ "space": "docs" })).await.unwrap();
    let names: Vec<&str> = bases.as_array().unwrap().iter().map(|b| b["name"].as_str().unwrap()).collect();
    assert_eq!(names, ["Sant\u{e9} quotidienne"], "one table per data type: no priority copy");
    let daily = bases.as_array().unwrap().iter().find(|b| b["name"] == "Sant\u{e9} quotidienne").unwrap();
    assert_eq!(daily["rows"], 1);
    let id = daily["id"].as_str().unwrap();
    // A replay changes nothing, a changed value replaces the row and keeps the old version.
    assert_eq!(ingest(7000).await.unwrap()["unchanged"], 1);
    assert_eq!(ingest(7100).await.unwrap()["updated"], 1);
    let active = tool(&f, "base_rows", json!({ "base": id })).await.unwrap();
    assert_eq!(active["items"].as_array().unwrap().len(), 1);
    assert_eq!(active["items"][0]["values"]["pas"], 7100);
    assert_eq!(active["items"][0]["values"]["date"], "2026-01-05");
    let old = tool(&f, "base_rows", json!({ "base": id, "status": "superseded" })).await.unwrap();
    assert_eq!(old["items"].as_array().unwrap().len(), 1);
    assert_eq!(old["items"][0]["values"]["pas"], 7000);
    assert_eq!(active["items"][0]["replaces"], old["items"][0]["id"]);
    assert_eq!(active["items"][0]["id"].as_str().unwrap().len(), 32);
    // The table tools and the health tools see the same rows.
    let corrected = tool(&f, "base_update", json!({ "row": active["items"][0]["id"], "values": { "date": "2026-01-05", "pas": 7200, "source": "kalios" }, "reason": "Correction" })).await;
    assert!(corrected.is_ok(), "{corrected:?}");
    // The manual correction dropped a value the source still sends: health_ingest restores it.
    assert_eq!(ingest(7200).await.unwrap()["updated"], 1);
}
