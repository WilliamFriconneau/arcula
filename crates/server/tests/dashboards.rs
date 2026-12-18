// SPDX-License-Identifier: AGPL-3.0-only
//! Dashboards over MCP: `dashboards` and `dashboard_snapshot` on stored `*.dashboard.json`
//! files and on dashboards imported in the journal, with invented data.

mod common;

use arcula_core::EventKind;
use base64::Engine;
use common::{detail, fixture, fixture_with, legacy_event, tool, tool_with, Fixture};
use serde_json::{json, Value};

async fn put_manifest(f: &Fixture, space: &str, name: &str, manifest: &Value) -> String {
    put_raw(f, space, name, "application/json", manifest.to_string().as_bytes()).await
}

async fn put_raw(f: &Fixture, space: &str, name: &str, mime: &str, bytes: &[u8]) -> String {
    let stored = tool(
        f,
        "file_put",
        json!({ "space": space, "name": name, "mime": mime,
                "base64": base64::engine::general_purpose::STANDARD.encode(bytes) }),
    )
    .await
    .unwrap();
    stored["id"].as_str().unwrap().to_owned()
}

fn file_event(id: &str, name: &str) -> arcula_core::NewEvent {
    legacy_event("docs", EventKind::FileStored, json!({
        "id": id, "name": name, "mime": "application/json", "size": 2, "sha256": "0".repeat(64)
    }))
}

async fn arrosage(f: &Fixture, space: &str) -> (String, Vec<String>) {
    let base = tool(
        f,
        "base_create",
        json!({ "space": space, "name": "Arrosage", "columns": [
            { "name": "plante", "kind": "text", "required": true },
            { "name": "litres", "kind": "number" },
            { "name": "fait", "kind": "bool" }
        ]}),
    )
    .await
    .unwrap();
    let base = base["id"].as_str().unwrap().to_owned();
    let added = tool(
        f,
        "base_add",
        json!({ "base": base, "rows": [
            { "values": { "plante": "Fougere", "litres": 0.5, "fait": false }, "at": 1000 },
            { "values": { "plante": "Cactus", "litres": 0.1, "fait": false }, "at": 2000 },
            { "values": { "plante": "Violette", "litres": 0.2, "fait": true }, "at": 3000 },
            { "values": { "plante": "Mousse", "litres": 0.3, "fait": false }, "at": 4000 }
        ]}),
    )
    .await
    .unwrap();
    let ids = added.as_array().unwrap().iter().map(|r| r["row"]["id"].as_str().unwrap().to_owned()).collect();
    (base, ids)
}

fn plan(base: &str) -> Value {
    json!({ "version": 1, "title": "Plan d'arrosage", "cards": [
        { "title": "A arroser", "kind": "table", "base": base, "columns": ["plante"], "filters": { "fait": false }, "limit": 1 },
        { "title": "Eau", "kind": "metric", "base": base, "columns": ["litres"] }
    ]})
}

#[tokio::test]
async fn dashboards_lists_active_readable_manifests_from_files_and_imports_without_duplicates() {
    let imported_only = "11111111".to_string() + &"a".repeat(24);
    let both = "22222222".to_string() + &"b".repeat(24);
    let retired = "33333333".to_string() + &"c".repeat(24);
    let manifest = |title: &str| json!({ "version": 1, "title": title, "cards": [] });
    let dash = |id: &str, title: &str| legacy_event("docs", EventKind::DashboardImported, json!({ "id": id, "title": title, "definition": manifest(title) }));
    let legacy = vec![
        legacy_event("docs", EventKind::SpaceCreated, json!({})),
        legacy_event("autre", EventKind::SpaceCreated, json!({})),
        dash(&imported_only, "Importe seul"),
        dash(&both, "Importe et fichier"),
        dash(&retired, "Importe puis fichier retire"),
        legacy_event("docs", EventKind::BaseImported, json!({ "id": "b0", "name": "B", "columns": [], "rows": [], "created_at": 1 })),
        // Files with the same ids as two imported dashboards, as a synchronisation writes them.
        file_event(&both, "double.dashboard.json"),
        file_event(&retired, "retire.dashboard.json"),
        legacy_event("docs", EventKind::FileRetired, json!({ "id": retired, "reason": "Remplace" })),
    ];
    let f = fixture_with(legacy).await;
    let file_a = put_manifest(&f, "docs", "plan.dashboard.json", &manifest("Plan")).await;
    let removed = put_manifest(&f, "docs", "vieux.dashboard.json", &manifest("Vieux")).await;
    put_raw(&f, "docs", "notes.txt", "text/plain", b"x").await;
    let cache = put_manifest(&f, "autre", "cache.dashboard.json", &manifest("Cache")).await;
    tool(&f, "file_retire", json!({ "id": removed, "reason": "Remplace" })).await.unwrap();

    let all = tool(&f, "dashboards", json!({})).await.unwrap();
    let all = all.as_array().unwrap();
    let ids: Vec<&str> = all.iter().map(|d| d["id"].as_str().unwrap()).collect();
    assert_eq!(ids.len(), 4, "{all:?}");
    for id in [&imported_only, &both, &file_a, &cache] {
        assert_eq!(ids.iter().filter(|seen| *seen == id).count(), 1, "{id} listed once");
    }
    assert!(!ids.contains(&removed.as_str()), "a retired file is not listed");
    assert!(!ids.contains(&retired.as_str()), "a retired file hides the older import of the same id");
    let both_entry = all.iter().find(|d| d["id"] == both.as_str()).unwrap();
    assert_eq!(both_entry["name"], "double.dashboard.json", "the file wins over the import");
    let mut keys: Vec<_> = all[0].as_object().unwrap().keys().cloned().collect();
    keys.sort();
    assert_eq!(keys, ["id", "name", "space", "updated_at"]);
    let names: std::collections::BTreeSet<&str> = all.iter().map(|d| d["name"].as_str().unwrap()).collect();
    assert!(names.contains("plan.dashboard.json") && names.contains("Importe seul.dashboard.json"), "{names:?}");
    assert!(all.iter().all(|d| d["updated_at"].is_i64()));

    // A key only sees the manifests of the spaces it can read.
    for (key, expected) in [(&f.write, 3), (&f.read, 3), (&f.other, 1), (&f.deposit, 0)] {
        let seen = tool_with(&f.app, key, "dashboards", json!({})).await.unwrap();
        assert_eq!(seen.as_array().unwrap().len(), expected);
    }
    // No parameter is accepted.
    let error = tool(&f, "dashboards", json!({ "space": "docs" })).await.unwrap_err();
    assert!(detail(&error).starts_with("Invalid tool arguments: "));
}

#[tokio::test]
async fn a_file_manifest_gives_projected_active_rows_with_the_rights_of_its_space() {
    let f = fixture().await;
    let (base, ids) = arrosage(&f, "docs").await;
    tool(&f, "base_retire", json!({ "row": ids[3], "reason": "Retire du jeu" })).await.unwrap();
    let id = put_manifest(&f, "docs", "plan.dashboard.json", &plan(&base)).await;
    for key in [&f.admin, &f.read] {
        let snapshot = tool_with(&f.app, key, "dashboard_snapshot", json!({ "id": id })).await.unwrap();
        assert_eq!(snapshot["version"], 1);
        assert_eq!(snapshot["title"], "Plan d'arrosage");
        assert_eq!(
            snapshot["cards"][0],
            json!({ "title": "A arroser", "kind": "table", "columns": ["plante"],
                    "rows": [{ "id": ids[1], "values": { "plante": "Cactus" } }], "truncated": true })
        );
        assert_eq!(snapshot["cards"][1]["rows"].as_array().unwrap().len(), 3, "the retired row is left out");
        assert_eq!(snapshot["cards"][1]["truncated"], false);
        assert_eq!(snapshot["cards"][1]["rows"][0]["values"], json!({ "litres": 0.2 }));
    }
    // A prefix of the manifest id works.
    let by_prefix = tool(&f, "dashboard_snapshot", json!({ "id": &id[..8] })).await.unwrap();
    assert_eq!(by_prefix["title"], "Plan d'arrosage");
    // A replaced row shows its new values only.
    tool(&f, "base_update", json!({ "row": ids[1], "values": { "plante": "Cactus nain", "litres": 0.1, "fait": false }, "reason": "Nom" })).await.unwrap();
    let after = tool(&f, "dashboard_snapshot", json!({ "id": id })).await.unwrap();
    assert_eq!(after["cards"][0]["rows"][0]["values"]["plante"], "Cactus nain");
    // Keys that cannot read the space do not see the manifest.
    for key in [&f.other, &f.deposit] {
        let error = tool_with(&f.app, key, "dashboard_snapshot", json!({ "id": id })).await.unwrap_err();
        assert_eq!(detail(&error), "not found");
    }
}

#[tokio::test]
async fn the_manifest_and_its_bases_must_share_a_readable_space() {
    let f = fixture().await;
    let (base, _) = arrosage(&f, "docs").await;
    let cross = put_manifest(&f, "autre", "croise.dashboard.json", &plan(&base)).await;
    for key in [&f.admin] {
        let error = tool_with(&f.app, key, "dashboard_snapshot", json!({ "id": cross })).await.unwrap_err();
        assert_eq!(detail(&error), "not found");
    }
    let anomalies = tool(&f, "anomalies", json!({})).await.unwrap();
    assert!(
        anomalies["items"].as_array().unwrap().iter().any(|i| i["kind"] == "forbidden_space" && i["space"] == "docs" && i["tool"] == "dashboard_snapshot"),
        "{anomalies}"
    );
    // Unknown column, bad manifests and refused shapes.
    let mut unknown = plan(&base);
    unknown["cards"][0]["columns"] = json!(["inconnue"]);
    let id = put_manifest(&f, "docs", "a.dashboard.json", &unknown).await;
    assert_eq!(detail(&tool(&f, "dashboard_snapshot", json!({ "id": id })).await.unwrap_err()), "Unknown dashboard card column \"inconnue\"");
    let mut filtered = plan(&base);
    filtered["cards"][0]["filters"] = json!({ "fait": "oui" });
    let id = put_manifest(&f, "docs", "b.dashboard.json", &filtered).await;
    assert_eq!(detail(&tool(&f, "dashboard_snapshot", json!({ "id": id })).await.unwrap_err()), "Column \"fait\" expects a bool (true or false)");
    let mut absent = plan(&base);
    absent["cards"][0]["base"] = json!("inconnue");
    let id = put_manifest(&f, "docs", "c.dashboard.json", &absent).await;
    assert_eq!(detail(&tool(&f, "dashboard_snapshot", json!({ "id": id })).await.unwrap_err()), "not found");
    let id = put_raw(&f, "docs", "d.dashboard.json", "application/json", b"pas du json").await;
    assert_eq!(detail(&tool(&f, "dashboard_snapshot", json!({ "id": id })).await.unwrap_err()), "Invalid dashboard manifest");
    let id = put_raw(&f, "docs", "e.dashboard.json", "text/plain", b"{}").await;
    assert_eq!(
        detail(&tool(&f, "dashboard_snapshot", json!({ "id": id })).await.unwrap_err()),
        "A dashboard manifest must be application/json and at most 32768 bytes"
    );
    let id = put_manifest(&f, "docs", "f.dashboard.json", &json!({ "version": 1, "title": "Vide", "cards": [] })).await;
    assert_eq!(detail(&tool(&f, "dashboard_snapshot", json!({ "id": id })).await.unwrap_err()), "A dashboard needs 1 to 12 cards");
    let id = put_manifest(&f, "docs", "g.dashboard.json", &json!({ "version": 3, "title": "T", "cards": [] })).await;
    assert_eq!(detail(&tool(&f, "dashboard_snapshot", json!({ "id": id })).await.unwrap_err()), "Unsupported dashboard version");
    assert_eq!(detail(&tool(&f, "dashboard_snapshot", json!({ "id": "pas-un-id" })).await.unwrap_err()), "not found");
}

#[tokio::test]
async fn an_imported_dashboard_answers_like_a_file_and_a_file_of_the_same_id_wins() {
    let manifest_id = "44444444".to_string() + &"d".repeat(24);
    let legacy = |definition: Value| {
        vec![
            legacy_event("docs", EventKind::SpaceCreated, json!({})),
            legacy_event("docs", EventKind::BaseImported, json!({
                "id": "b-ancienne", "name": "Poids",
                "columns": [{ "name": "jour", "kind": "date" }, { "name": "kg", "kind": "number" }],
                "rows": [["2026-01-01", "70.5"], ["2026-01-02", "70"]],
                "created_at": 1
            })),
            legacy_event("docs", EventKind::DashboardImported, json!({ "id": manifest_id, "title": "Poids", "definition": definition })),
        ]
    };
    let definition = json!({ "version": 1, "title": "Poids", "cards": [
        { "title": "Mesures", "kind": "table", "base": "b-ancienne", "columns": ["jour", "kg"] }
    ]});
    let f = fixture_with(legacy(definition.clone())).await;
    let snapshot = tool(&f, "dashboard_snapshot", json!({ "id": manifest_id })).await.unwrap();
    assert_eq!(snapshot["cards"][0]["rows"].as_array().unwrap().len(), 2);
    assert_eq!(snapshot["cards"][0]["rows"][0]["values"]["jour"], "2026-01-02");
    assert_eq!(snapshot["cards"][0]["rows"][0]["values"]["kg"].as_f64(), Some(70.0));
    assert_eq!(snapshot["cards"][0]["truncated"], false);
    // The key of another space does not see it.
    let error = tool_with(&f.app, &f.other, "dashboard_snapshot", json!({ "id": manifest_id })).await.unwrap_err();
    assert_eq!(detail(&error), "not found");
    assert_eq!(tool(&f, "dashboards", json!({})).await.unwrap().as_array().unwrap().len(), 1);

    // A stored file under the same id is the one manifest listed and read.
    let mut other = definition.clone();
    other["title"] = json!("Poids du fichier");
    let file_id = {
        let stored = tool(&f, "file_put", json!({ "space": "docs", "name": "poids.dashboard.json", "mime": "application/json",
            "base64": base64::engine::general_purpose::STANDARD.encode(other.to_string()) })).await.unwrap();
        stored["id"].as_str().unwrap().to_owned()
    };
    let listed = tool(&f, "dashboards", json!({})).await.unwrap();
    assert_eq!(listed.as_array().unwrap().len(), 2, "different ids: both listed once");
    assert!(listed.as_array().unwrap().iter().any(|d| d["id"] == file_id.as_str()));
    // A broken imported definition is a clean refusal.
    let broken = fixture_with(legacy(json!({ "cards": "non" }))).await;
    assert_eq!(detail(&tool(&broken, "dashboard_snapshot", json!({ "id": manifest_id })).await.unwrap_err()), "Invalid dashboard manifest");
}

#[tokio::test]
async fn a_version_2_manifest_computes_its_figures_from_active_rows() {
    let f = fixture().await;
    let base = tool(
        &f,
        "base_create",
        json!({ "space": "docs", "name": "Poids", "columns": [
            { "name": "jour", "kind": "date", "required": true },
            { "name": "kg", "kind": "number" },
            { "name": "pas", "kind": "integer" }
        ]}),
    )
    .await
    .unwrap();
    let base = base["id"].as_str().unwrap();
    let added = tool(
        &f,
        "base_add",
        json!({ "base": base, "rows": [
            { "values": { "jour": "2026-01-01", "kg": 70.0, "pas": 1000 }, "at": 1 },
            { "values": { "jour": "2026-01-02", "kg": 71.0, "pas": 2000 }, "at": 2 },
            { "values": { "jour": "2026-01-03", "kg": 72.0, "pas": 3000 }, "at": 3 },
            { "values": { "jour": "2026-01-04", "kg": 500.0, "pas": 4000 }, "at": 4 }
        ]}),
    )
    .await
    .unwrap();
    tool(&f, "base_retire", json!({ "row": added[3]["row"]["id"], "reason": "Aberrant" })).await.unwrap();
    let manifest = json!({ "version": 2, "title": "Suivi", "cards": [
        { "type": "kpi", "title": "Dernier poids", "base": base, "columns": ["kg"], "aggregate": "last", "units": { "kg": "kg" } },
        { "type": "kpi", "title": "Total pas", "base": base, "columns": ["pas"], "aggregate": "sum" },
        { "type": "kpi", "title": "Moyenne", "base": base, "columns": ["kg"], "aggregate": "avg" },
        { "type": "line", "title": "Courbe", "base": base, "x": "jour", "y": ["kg"] },
        { "type": "table", "title": "Mesures", "base": base, "columns": ["jour", "kg"], "sort": "-jour", "limit": 2 },
        { "type": "entry", "title": "Saisie", "base": base, "entry": { "columns": ["jour", "kg"], "defaults": { "jour": "today" } } }
    ]});
    let id = put_manifest(&f, "docs", "suivi.dashboard.json", &manifest).await;
    let snapshot = tool(&f, "dashboard_snapshot", json!({ "id": id })).await.unwrap();
    assert_eq!(snapshot["version"], 2);
    let cards = snapshot["cards"].as_array().unwrap();
    assert_eq!(cards.len(), 6);
    assert_eq!(cards[0]["value"].as_f64(), Some(72.0));
    assert_eq!(cards[0]["schema"][0]["unit"], "kg");
    assert_eq!(cards[0]["writable"], true);
    assert_eq!(cards[1]["value"], 6000);
    assert_eq!(cards[2]["value"].as_f64(), Some(71.0));
    assert_eq!(cards[3]["type"], "line");
    let points: Vec<&str> = cards[3]["rows"].as_array().unwrap().iter().map(|r| r["values"]["jour"].as_str().unwrap()).collect();
    assert_eq!(points, ["2026-01-01", "2026-01-02", "2026-01-03"], "points in order of x, the retired row left out");
    assert_eq!(cards[4]["rows"].as_array().unwrap().len(), 2);
    assert_eq!(cards[4]["rows"][0]["values"]["jour"], "2026-01-03");
    assert_eq!(cards[4]["truncated"], true);
    assert_eq!(cards[5]["type"], "entry");
    assert_eq!(cards[5]["entry"]["columns"], json!(["jour", "kg"]));
    assert!(cards[5]["entry"]["defaults"]["jour"].as_str().unwrap().len() == 10);
    // A reader sees the same figures with writable false.
    let reader = tool_with(&f.app, &f.read, "dashboard_snapshot", json!({ "id": id })).await.unwrap();
    assert_eq!(reader["cards"][1]["value"], 6000);
    assert_eq!(reader["cards"][0]["writable"], false);
    // A figure that cannot be computed is refused or null, never guessed.
    let bad = json!({ "version": 2, "title": "Faux", "cards": [
        { "type": "kpi", "title": "Somme de texte", "base": base, "columns": ["jour"], "aggregate": "sum" }
    ]});
    let id = put_manifest(&f, "docs", "faux.dashboard.json", &bad).await;
    assert_eq!(detail(&tool(&f, "dashboard_snapshot", json!({ "id": id })).await.unwrap_err()), "The aggregate needs the numeric column \"jour\"");
}

#[tokio::test]
async fn a_dashboard_card_returns_more_than_five_hundred_rows() {
    let f = fixture().await;
    let base = tool(
        &f,
        "base_create",
        json!({ "space": "docs", "name": "Séances", "columns": [
            { "name": "jour", "kind": "date", "required": true },
            { "name": "charge", "kind": "number" },
            { "name": "reps", "kind": "integer" }
        ]}),
    )
    .await
    .unwrap();
    let base = base["id"].as_str().unwrap().to_owned();
    // 620 sets over 31 days: more than the old 500-row ceiling, all of them in the card.
    let rows: Vec<Value> = (0..620)
        .map(|i| {
            let day = 1 + i % 31;
            json!({ "values": { "jour": format!("2026-01-{day:02}"), "charge": 40 + (i % 9) * 5, "reps": 8 + i % 5 }, "at": 1 + i })
        })
        .collect();
    tool(&f, "base_add", json!({ "base": base, "rows": &rows[..400] })).await.unwrap();
    tool(&f, "base_add", json!({ "base": base, "rows": &rows[400..] })).await.unwrap();
    let spec = json!({ "mark": "bar", "data": { "values": [] } });
    let manifest = json!({ "version": 2, "title": "Progrès", "cards": [
        { "type": "vega", "title": "Charge", "base": base, "columns": ["jour", "charge", "reps"],
          "sort": "-jour", "limit": 5000, "spec": spec }
    ]});
    let id = put_manifest(&f, "docs", "progres.dashboard.json", &manifest).await;
    let snapshot = tool(&f, "dashboard_snapshot", json!({ "id": id })).await.unwrap();
    let card = &snapshot["cards"][0];
    assert_eq!(card["rows"].as_array().unwrap().len(), 620);
    assert_eq!(card["spec"]["data"]["values"].as_array().unwrap().len(), 620);
    assert_eq!(card["truncated"], false);
    // A card capped lower still says it was cut.
    let capped = json!({ "version": 2, "title": "Progrès", "cards": [
        { "type": "vega", "title": "Charge", "base": base, "columns": ["jour", "charge", "reps"],
          "sort": "-jour", "limit": 500, "spec": spec }
    ]});
    let id = put_manifest(&f, "docs", "progres-500.dashboard.json", &capped).await;
    let snapshot = tool(&f, "dashboard_snapshot", json!({ "id": id })).await.unwrap();
    assert_eq!(snapshot["cards"][0]["rows"].as_array().unwrap().len(), 500);
    assert_eq!(snapshot["cards"][0]["truncated"], true);
    // Past the scan ceiling the card is refused instead of silently cut.
    let too_many = json!({ "version": 2, "title": "Progrès", "cards": [
        { "type": "vega", "title": "Charge", "base": base, "columns": ["jour", "charge", "reps"],
          "sort": "-jour", "limit": 5001, "spec": spec }
    ]});
    let id = put_manifest(&f, "docs", "progres-5001.dashboard.json", &too_many).await;
    assert_eq!(detail(&tool(&f, "dashboard_snapshot", json!({ "id": id })).await.unwrap_err()), "A dashboard card needs a row limit from 1 to 5000");
}
