// SPDX-License-Identifier: AGPL-3.0-only
//! Status periods ("malade"): written by a health key and by an agent, read back by both, one
//! conflict rule per id, present in the health day. All names, dates and ids are made up.
#[path = "common/scratch.rs"]
mod scratch;

use axum::body::Body;
use axum::http::Request;
use http_body_util::BodyExt;
use serde_json::{json, Value};
use tower::ServiceExt;

const ID: &str = "6f0c1d2e-3a4b-4c5d-8e9f-0a1b2c3d4e5f";
const OTHER_ID: &str = "0b1c2d3e-4f50-4a6b-9c7d-8e9fa0b1c2d3";

async fn call(app: &axum::Router, key: &str, body: Value) -> Value {
    let response = app
        .clone()
        .oneshot(
            Request::post("/mcp")
                .header("authorization", format!("Bearer {key}"))
                .header("content-type", "application/json")
                .body(Body::from(body.to_string()))
                .unwrap(),
        )
        .await
        .unwrap();
    let bytes = response.into_body().collect().await.unwrap().to_bytes();
    serde_json::from_slice(&bytes).unwrap_or(Value::Null)
}

/// `(is_error, parsed text of the reply)`.
async fn tool(app: &axum::Router, key: &str, name: &str, args: Value) -> (bool, Value) {
    let reply = call(
        app,
        key,
        json!({ "jsonrpc": "2.0", "id": 1, "method": "tools/call", "params": { "name": name, "arguments": args } }),
    )
    .await;
    let text = reply["result"]["content"][0]["text"].as_str().expect("réponse d'outil");
    (reply["result"]["isError"] == json!(true), serde_json::from_str(text).unwrap_or(Value::Null))
}

struct Fixture {
    app: axum::Router,
    admin: String,
    /// Health scope, read and write on "health".
    health: String,
    /// Health scope, read-only grant.
    health_read: String,
    /// Health scope, deposit grant.
    health_deposit: String,
    /// Health scope on the other space only.
    health_other: String,
    /// Memory scope, write on "health": an agent.
    agent: String,
    /// Memory scope, read-only on "health".
    reader: String,
}

async fn fixture() -> Fixture {
    let (dir, guard) = scratch::scratch();
    let path = dir.join("arcula.db");
    let store = arcula_core::Store::open(&path).unwrap();
    store.create_account("alice", None).unwrap();
    let key = |name: &str, scope: &str, grants: Option<&str>| store.create_key_full("alice", name, scope, None, grants).unwrap().0;
    let admin = key("poste", "admin", None);
    let health = key("appli", "health", Some("health"));
    let health_read = key("lecture", "health", Some("health:read"));
    let health_deposit = key("depot", "health", Some("health:deposit"));
    let health_other = key("ailleurs", "health", Some("other"));
    let agent = key("assistant", "memory", Some("health"));
    let reader = key("relecteur", "memory", Some("health:read"));
    let app = scratch::keep(arcula_server::router_at(store, false, path), guard);
    for space in ["health", "other"] {
        let (error, _) = tool(&app, &admin, "space_create", json!({ "name": space })).await;
        assert!(!error);
    }
    Fixture { app, admin, health, health_read, health_deposit, health_other, agent, reader }
}

impl Fixture {
    /// A `health_ingest` call with one `status_period` record, as the app sends it.
    async fn ingest(&self, key: &str, source: &str, id: &str, data: Value) -> (bool, Value) {
        let records = json!([{ "kind": "status_period", "id": id, "data": data }]);
        tool(&self.app, key, "health_ingest", json!({ "space": "health", "source": source, "records": records })).await
    }

    /// Reads in the space "health" (the admin key sees two spaces and must name one).
    async fn statuses(&self, key: &str, mut args: Value) -> Value {
        if args.get("space").is_none() {
            args["space"] = "health".into();
        }
        let (error, reply) = tool(&self.app, key, "health_statuses", args).await;
        assert!(!error, "{reply}");
        reply
    }
}

fn app_data(modified: &str) -> Value {
    json!({ "type": "malade", "debut": "2026-01-05", "modifie_le": modified })
}

#[tokio::test]
async fn a_health_key_writes_a_status_and_reads_it_back() {
    let f = fixture().await;
    let (error, reply) = f.ingest(&f.health, "app", ID, app_data("2026-01-05T08:00:00Z")).await;
    assert!(!error, "{reply}");
    assert_eq!(reply["records_ok"], 1);
    assert_eq!(reply["stored"], 1);
    assert_eq!(
        reply["statuses"][0],
        json!({
            "id": ID, "outcome": "created", "applied": true,
            "state": { "id": ID, "type": "malade", "debut": "2026-01-04T23:00:00Z", "fin": null,
                       "source": "app", "modifie_le": "2026-01-05T08:00:00Z", "retire": false }
        })
    );
    // Active now (no end), at an instant inside, and not before the start.
    let now = f.statuses(&f.health, json!({})).await;
    assert_eq!(now["total"], 1);
    assert_eq!(now["items"][0]["id"], ID);
    assert_eq!(now["items"][0]["actif"], true);
    assert!(now["at"].is_string());
    let inside = f.statuses(&f.health, json!({ "at": "2026-01-05T12:00:00Z" })).await;
    assert_eq!(inside["total"], 1);
    let before = f.statuses(&f.health, json!({ "at": "2026-01-04T22:00:00Z" })).await;
    assert_eq!(before["total"], 0);
    assert_eq!(before["items"], json!([]));
    // A date alone is the start of that day in Paris.
    let by_date = f.statuses(&f.health, json!({ "at": "2026-01-05" })).await;
    assert_eq!(by_date["total"], 1);
    // The same status is read by the agent and by a read-only memory key.
    for key in [&f.agent, &f.reader, &f.admin] {
        assert_eq!(f.statuses(key, json!({ "space": "health" })).await["items"][0]["id"], ID);
    }
    // The FHIR column is a Condition made by the server from the columns.
    let (_, listed) = tool(&f.app, &f.admin, "base_list", json!({ "space": "health" })).await;
    let base = listed.as_array().unwrap().iter().find(|base| base["name"] == "Statuts").unwrap();
    let (_, rows) = tool(&f.app, &f.admin, "base_rows", json!({ "base": base["id"] })).await;
    let fhir: Value = serde_json::from_str(rows["items"][0]["values"]["fhir_json"].as_str().unwrap()).unwrap();
    assert_eq!(fhir["resourceType"], "Condition");
    assert_eq!(fhir["onsetDateTime"], "2026-01-04T23:00:00Z");
    assert_eq!(fhir["code"]["coding"][1]["code"], "367391008");
    assert_eq!(fhir["meta"]["source"], "urn:arcula:source:app");
}

#[tokio::test]
async fn an_agent_sets_ends_and_cancels_a_status() {
    let f = fixture().await;
    // No id: one is made, the start is now, the source is the agent.
    let (error, set) = tool(&f.app, &f.agent, "health_status_set", json!({})).await;
    assert!(!error, "{set}");
    assert_eq!(set["space"], "health");
    assert_eq!(set["outcome"], "created");
    assert_eq!(set["state"]["source"], "agent");
    assert_eq!(set["state"]["fin"], Value::Null);
    let id = set["id"].as_str().unwrap().to_owned();
    assert_eq!(id.len(), 36);
    assert_eq!(f.statuses(&f.admin, json!({})).await["items"][0]["id"], id.as_str());
    // The health key of the app sees what the agent wrote.
    assert_eq!(f.statuses(&f.health, json!({})).await["items"][0]["source"], "agent");
    // End it: the end is kept, the other fields stay, it is no longer active.
    let (error, ended) = tool(&f.app, &f.agent, "health_status_end", json!({ "id": id, "fin": "2026-01-07T08:00:00Z", "modifie_le": "2100-01-01T00:00:00Z" })).await;
    assert!(error, "a stamp more than a day ahead is refused: {ended}");
    let (error, ended) = tool(&f.app, &f.agent, "health_status_end", json!({ "id": id })).await;
    assert!(!error, "{ended}");
    assert_eq!(ended["outcome"], "updated");
    assert!(ended["state"]["fin"].is_string());
    assert_eq!(ended["state"]["debut"], set["state"]["debut"]);
    assert_eq!(f.statuses(&f.agent, json!({})).await["total"], 0);
    // An end before the start, an unknown id, an unknown type: refused.
    let (error, _) = tool(&f.app, &f.agent, "health_status_end", json!({ "id": id, "fin": "2000-01-01T00:00:00Z" })).await;
    assert!(error);
    let (error, _) = tool(&f.app, &f.agent, "health_status_end", json!({ "id": OTHER_ID })).await;
    assert!(error);
    let (error, _) = tool(&f.app, &f.agent, "health_status_set", json!({ "type": "fievre" })).await;
    assert!(error);
    // A period set with explicit bounds, then cancelled: hidden unless asked for.
    let (error, set) = tool(&f.app, &f.agent, "health_status_set", json!({ "id": OTHER_ID, "debut": "2026-02-01", "fin": "2026-02-03T10:00:00Z", "modifie_le": "2026-02-03T10:00:00Z" })).await;
    assert!(!error, "{set}");
    let listed = f.statuses(&f.agent, json!({ "from": "2026-02-01", "to": "2026-02-28" })).await;
    assert_eq!(listed["total"], 1);
    assert_eq!(listed["items"][0]["actif"], false);
    let (error, gone) = tool(&f.app, &f.agent, "health_status_set", json!({ "id": OTHER_ID, "retire": true, "modifie_le": "2026-02-04T10:00:00Z" })).await;
    assert!(!error, "{gone}");
    assert_eq!(gone["state"]["retire"], true);
    assert_eq!(gone["state"]["fin"], "2026-02-03T10:00:00Z", "the omitted fields keep the retained value");
    let listed = f.statuses(&f.agent, json!({ "from": "2026-02-01", "to": "2026-02-28" })).await;
    assert_eq!(listed["total"], 0);
    let listed = f.statuses(&f.agent, json!({ "from": "2026-02-01", "to": "2026-02-28", "include_retired": true })).await;
    assert_eq!(listed["total"], 1);
    assert_eq!(listed["items"][0]["retire"], true);
    // at excludes the interval.
    let (error, _) = tool(&f.app, &f.agent, "health_statuses", json!({ "at": "2026-02-02", "from": "2026-02-01" })).await;
    assert!(error);
}

#[tokio::test]
async fn the_latest_change_of_an_id_wins_whoever_wrote_it() {
    let f = fixture().await;
    f.ingest(&f.health, "app", ID, app_data("2026-01-05T08:00:00Z")).await;
    // The agent ends the status at a later modification.
    let (error, ended) = tool(&f.app, &f.agent, "health_status_end", json!({ "id": ID, "fin": "2026-01-07T08:00:00Z", "modifie_le": "2026-01-07T09:00:00Z" })).await;
    assert!(!error, "{ended}");
    assert_eq!(ended["outcome"], "updated");
    // The app replays an older state (still running): ignored, and the retained state comes back.
    let (error, reply) = f.ingest(&f.health, "app", ID, app_data("2026-01-06T00:00:00Z")).await;
    assert!(!error, "{reply}");
    let kept = &reply["statuses"][0];
    assert_eq!((kept["outcome"].as_str(), kept["applied"].as_bool(), kept["reason"].as_str()), (Some("ignored"), Some(false), Some("older")));
    assert_eq!(kept["state"]["fin"], "2026-01-07T08:00:00Z");
    assert_eq!(kept["state"]["source"], "agent");
    assert_eq!(kept["state"]["modifie_le"], "2026-01-07T09:00:00Z");
    assert_eq!(f.statuses(&f.health, json!({ "at": "2026-01-08T00:00:00Z" })).await["total"], 0);
    // Same instant, different content: the stored row stays; the identical replay too.
    let mut tie = app_data("2026-01-07T09:00:00Z");
    tie["retire"] = true.into();
    let (_, reply) = f.ingest(&f.health, "app", ID, tie).await;
    assert_eq!(reply["statuses"][0]["outcome"], "unchanged");
    assert_eq!(reply["statuses"][0]["reason"], "same_instant");
    assert_eq!(reply["statuses"][0]["state"]["retire"], false);
    assert_eq!(reply["statuses"][0]["state"]["source"], "agent");
    // The agent writing older than the app's later change is ignored in the same way.
    let (_, reply) = f.ingest(&f.health, "app", ID, json!({ "type": "malade", "debut": "2026-01-05", "fin": "2026-01-06T20:00:00Z", "modifie_le": "2026-01-07T10:00:00Z" })).await;
    assert_eq!(reply["statuses"][0]["outcome"], "updated");
    assert_eq!(reply["statuses"][0]["state"]["source"], "app");
    let (error, late) = tool(&f.app, &f.agent, "health_status_end", json!({ "id": ID, "fin": "2026-01-09T00:00:00Z", "modifie_le": "2026-01-07T09:30:00Z" })).await;
    assert!(!error, "{late}");
    assert_eq!(late["outcome"], "ignored");
    assert_eq!(late["applied"], false);
    assert_eq!(late["state"]["fin"], "2026-01-06T20:00:00Z");
    // Another id is independent.
    let (_, reply) = f.ingest(&f.health, "app", OTHER_ID, app_data("2020-01-01T00:00:00Z")).await;
    assert_eq!(reply["statuses"][0]["outcome"], "created");
    // A cancelled period can be taken back only by a later change.
    let (_, gone) = tool(&f.app, &f.agent, "health_status_set", json!({ "id": ID, "retire": true, "modifie_le": "2026-01-08T00:00:00Z" })).await;
    assert_eq!(gone["outcome"], "updated");
    let (_, back) = f.ingest(&f.health, "app", ID, app_data("2026-01-07T23:00:00Z")).await;
    assert_eq!(back["statuses"][0]["outcome"], "ignored");
    assert_eq!(back["statuses"][0]["state"]["retire"], true);
}

#[tokio::test]
async fn keys_without_the_right_grant_are_refused() {
    let f = fixture().await;
    let data = app_data("2026-01-05T08:00:00Z");
    f.ingest(&f.health, "app", ID, data.clone()).await;
    // A health key with a read or deposit grant, or a grant on another space, neither writes nor reads.
    for key in [&f.health_read, &f.health_deposit, &f.health_other] {
        let (error, _) = f.ingest(key, "app", OTHER_ID, data.clone()).await;
        assert!(error);
        let (error, _) = tool(&f.app, key, "health_statuses", json!({ "space": "health" })).await;
        assert!(error);
    }
    // Without a space it falls on the only space it has, which holds none of the data.
    let (error, reply) = tool(&f.app, &f.health_other, "health_statuses", json!({})).await;
    assert!(!error, "{reply}");
    assert_eq!((reply["space"].as_str(), reply["total"].as_u64()), (Some("other"), Some(0)));
    // A health key has the read tool only, never the agent tools, and the key of another scope can
    // not use the key's own tools.
    for name in ["health_status_set", "health_status_end", "health_day"] {
        let (error, reply) = tool(&f.app, &f.health, name, json!({ "id": ID })).await;
        assert!(error);
        assert_eq!(reply["error"]["code"], "unknown_tool");
    }
    // A read-only memory key reads, and cannot write.
    let (error, _) = tool(&f.app, &f.reader, "health_status_set", json!({})).await;
    assert!(error);
    let (error, _) = tool(&f.app, &f.reader, "health_status_end", json!({ "id": ID })).await;
    assert!(error);
    assert_eq!(f.statuses(&f.reader, json!({})).await["total"], 1);
    // Nothing was written by the refused calls.
    assert_eq!(f.statuses(&f.admin, json!({ "include_retired": true, "from": "2000-01-01" })).await["total"], 1);
    // A deposit key may not write a kind it was not given... it has this one.
    let (_, offered) = tool(&f.app, &f.health, "health_targets", json!({})).await;
    assert!(offered["kinds"].as_array().unwrap().contains(&json!("status_period")));
}

#[tokio::test]
async fn bad_records_are_refused_one_by_one_and_nothing_else_is_written() {
    let f = fixture().await;
    let good = app_data("2026-01-05T08:00:00Z");
    let with = |change: &dyn Fn(&mut Value)| {
        let mut data = good.clone();
        change(&mut data);
        data
    };
    let cases = [
        ("bad_source", "apple-sante", ID, good.clone()),
        ("bad_id", "app", "pas un id", good.clone()),
        ("unknown_type", "app", ID, with(&|d| d["type"] = "fievre".into())),
        ("bad_timestamp", "app", ID, with(&|d| d["modifie_le"] = "hier".into())),
        ("future_timestamp", "app", ID, with(&|d| d["modifie_le"] = "2999-01-01T00:00:00Z".into())),
        ("fin_before_debut", "app", ID, with(&|d| d["fin"] = "2026-01-01T00:00:00Z".into())),
        ("unknown_field", "app", ID, with(&|d| d["note"] = "x".into())),
        ("missing_field", "app", ID, with(&|d| { d.as_object_mut().unwrap().remove("debut"); })),
    ];
    for (reason, source, id, data) in cases {
        // A health key refuses nulls outright.
        let (error, reply) = f.ingest(&f.health, source, id, data).await;
        assert!(!error, "{reply}");
        assert_eq!(reply["records_ok"], 0, "{reason}");
        assert_eq!(reply["errors_by_kind"][reason], 1, "{reason}: {reply}");
        assert!(reply.get("statuses").is_none());
    }
    let (error, _) = f.ingest(&f.health, "app", ID, with(&|d| d["fin"] = Value::Null)).await;
    assert!(error);
    // None of this created the base.
    let (_, listed) = tool(&f.app, &f.admin, "base_list", json!({ "space": "health" })).await;
    assert_eq!(listed, json!([]));
    assert_eq!(f.statuses(&f.admin, json!({})).await["total"], 0);
}

#[tokio::test]
async fn the_health_day_shows_the_statuses_active_that_day() {
    let f = fixture().await;
    f.ingest(&f.health, "app", ID, json!({ "type": "malade", "debut": "2026-01-05T18:00:00Z", "fin": "2026-01-07T08:00:00Z", "modifie_le": "2026-01-07T08:05:00Z" })).await;
    let symptom = json!([{ "kind": "symptom", "id": "s1", "data": { "at": "2026-01-06T08:30:00+01:00", "category": "fievre", "intensity": "leger" } }]);
    let (error, reply) = tool(&f.app, &f.health, "health_ingest", json!({ "space": "health", "source": "app", "records": symptom })).await;
    assert!(!error, "{reply}");
    let (error, day) = tool(&f.app, &f.admin, "health_day", json!({ "space": "health", "date": "2026-01-06" })).await;
    assert!(!error, "{day}");
    assert_eq!(day["date"], "2026-01-06");
    assert_eq!(day["statuts"][0]["id"], ID);
    assert_eq!(day["statuts"][0]["actif"].as_bool().is_some(), true);
    assert_eq!(day["signes"].as_array().unwrap().len(), 1);
    assert!(day["vue_compacte"].as_str().unwrap().contains("STATUT malade"));
    let composition = &day["composition"];
    assert_eq!(composition["resourceType"], "Composition");
    assert_eq!(composition["type"]["coding"][0]["code"], "34133-9");
    assert_eq!(composition["section"][0]["entry"][0]["reference"], format!("#{ID}"));
    assert_eq!(composition["contained"][0]["resourceType"], "Condition");
    assert_eq!(composition["contained"][0]["clinicalStatus"]["coding"][0]["code"], "resolved");
    // The day it started and the day before it ended show it; the day after the end and before the start do not.
    for (date, expected) in [("2026-01-05", 1), ("2026-01-07", 1), ("2026-01-04", 0), ("2026-01-08", 0)] {
        let (_, day) = tool(&f.app, &f.reader, "health_day", json!({ "date": date })).await;
        assert_eq!(day["statuts"].as_array().unwrap().len(), expected, "{date}");
    }
    let (_, empty) = tool(&f.app, &f.agent, "health_day", json!({ "date": "2026-01-10" })).await;
    assert!(empty["composition"].get("section").is_none());
    let (error, _) = tool(&f.app, &f.agent, "health_day", json!({ "date": "hier" })).await;
    assert!(error);
}

#[tokio::test]
async fn the_base_is_added_alone_and_can_be_taken_away() {
    let f = fixture().await;
    let (_, before) = tool(&f.app, &f.admin, "base_create", json!({ "space": "health", "name": "Carnet", "columns": [{ "name": "texte", "kind": "text" }] })).await;
    let carnet = before["id"].as_str().unwrap().to_owned();
    let (error, _) = tool(&f.app, &f.admin, "base_add", json!({ "base": carnet, "rows": [{ "values": { "texte": "avant" } }] })).await;
    assert!(!error);
    f.ingest(&f.health, "app", ID, app_data("2026-01-05T08:00:00Z")).await;
    let (_, listed) = tool(&f.app, &f.admin, "base_list", json!({ "space": "health" })).await;
    let names: Vec<&str> = listed.as_array().unwrap().iter().map(|base| base["name"].as_str().unwrap()).collect();
    assert_eq!(names, vec!["Carnet", "Statuts"]);
    let carnet_rows = listed.as_array().unwrap().iter().find(|base| base["name"] == "Carnet").unwrap()["rows"].clone();
    assert_eq!(carnet_rows, 1);
    // Undo: retire each row, then drop the base. The statuses disappear, the other base stays.
    let statuts = listed.as_array().unwrap().iter().find(|base| base["name"] == "Statuts").unwrap()["id"].clone();
    let (_, rows) = tool(&f.app, &f.admin, "base_rows", json!({ "base": statuts })).await;
    for row in rows["items"].as_array().unwrap() {
        let (error, reply) = tool(&f.app, &f.admin, "base_retire", json!({ "row": row["id"], "reason": "retour arrière" })).await;
        assert!(!error, "{reply}");
    }
    let (error, reply) = tool(&f.app, &f.admin, "base_drop", json!({ "base": statuts, "reason": "retour arrière" })).await;
    assert!(!error, "{reply}");
    let (_, listed) = tool(&f.app, &f.admin, "base_list", json!({ "space": "health" })).await;
    assert_eq!(listed.as_array().unwrap().len(), 1);
    assert_eq!(f.statuses(&f.health, json!({})).await["total"], 0);
}

#[tokio::test]
async fn a_base_with_the_same_name_but_other_columns_is_not_written() {
    let f = fixture().await;
    let (error, _) = tool(&f.app, &f.admin, "base_create", json!({ "space": "health", "name": "Statuts", "columns": [{ "name": "texte", "kind": "text" }] })).await;
    assert!(!error);
    let (error, reply) = f.ingest(&f.health, "app", ID, app_data("2026-01-05T08:00:00Z")).await;
    assert!(error, "{reply}");
    let (error, _) = tool(&f.app, &f.agent, "health_status_set", json!({})).await;
    assert!(error);
}

#[tokio::test]
async fn the_tools_are_offered_to_the_right_keys() {
    let f = fixture().await;
    let names = |reply: &Value| -> Vec<String> {
        reply["result"]["tools"].as_array().unwrap().iter().map(|tool| tool["name"].as_str().unwrap().to_owned()).collect()
    };
    let listed = |key: String| {
        let app = f.app.clone();
        async move { names(&call(&app, &key, json!({ "jsonrpc": "2.0", "id": 1, "method": "tools/list" })).await) }
    };
    let health = listed(f.health.clone()).await;
    assert!(health.contains(&"health_statuses".to_owned()));
    for name in ["health_status_set", "health_status_end", "health_day"] {
        assert!(!health.contains(&name.to_owned()), "{name}");
    }
    let agent = listed(f.agent.clone()).await;
    for name in ["health_statuses", "health_status_set", "health_status_end", "health_day"] {
        assert!(agent.contains(&name.to_owned()), "{name}");
    }
    let reply = call(&f.app, &f.agent, json!({ "jsonrpc": "2.0", "id": 1, "method": "tools/list" })).await;
    let hint = |name: &str, key: &str| reply["result"]["tools"].as_array().unwrap().iter().find(|tool| tool["name"] == name).unwrap()["annotations"][key].clone();
    assert_eq!(hint("health_statuses", "readOnlyHint"), true);
    assert_eq!(hint("health_day", "readOnlyHint"), true);
    assert_eq!(hint("health_status_set", "readOnlyHint"), false);
    assert_eq!(hint("health_status_end", "idempotentHint"), true);
}
