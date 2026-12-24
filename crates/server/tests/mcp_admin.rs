// SPDX-License-Identifier: AGPL-3.0-only
#[path = "common/scratch.rs"]
mod scratch;
use std::collections::BTreeSet;

use arcula_core::{KeyAuth, KeyScope};
use axum::body::Body;
use axum::http::Request;
use http_body_util::BodyExt;
use serde_json::{json, Value};
use tower::ServiceExt;

async fn call(app: axum::Router, key: &str, body: Value) -> Value {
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
    let bytes = response.into_body().collect().await.unwrap().to_bytes();
    serde_json::from_slice(&bytes).unwrap_or(Value::Null)
}

fn tool_names(listed: &Value) -> Vec<String> {
    listed["result"]["tools"]
        .as_array()
        .unwrap()
        .iter()
        .map(|tool| tool["name"].as_str().unwrap().to_string())
        .collect()
}

fn payload(call: &Value) -> Value {
    serde_json::from_str(call["result"]["content"][0]["text"].as_str().unwrap()).unwrap()
}

/// Registry, MCP tools and CLI commands must expose exactly the same names.
#[test]
fn registry_matches_both_surfaces() {
    let registry: BTreeSet<&str> = arcula_core::COMMANDS.iter().map(|spec| spec.name).collect();

    let auth = KeyAuth::local("alice");
    let statuses = arcula_server::health::statuses::agent_tools();
    let compat: BTreeSet<String> = arcula_server::compat::tools()
        .iter()
        .chain(arcula_server::files::tools().iter())
        .chain(arcula_server::bases::tools().iter())
        .chain(arcula_server::dashboards::tools().iter())
        .chain(arcula_server::voice::tools().iter())
        .chain(arcula_server::cards::tools().iter())
        .chain(statuses.iter())
        .chain(arcula_server::daily::tools(&auth).iter())
        .chain(arcula_server::rules::tools(&auth).iter())
        .filter_map(|tool| tool["name"].as_str().map(str::to_string))
        .collect();
    let mcp: BTreeSet<String> = arcula_server::mcp::tool_names_for(&auth)
        .into_iter()
        .filter(|name| !compat.contains(name))
        .collect();
    // Answered but not offered: recall, read, remember, retire and spaces do the same.
    let older = ["memory_read", "memory_retract", "memory_search", "memory_write", "spaces_list"];
    let offered: BTreeSet<&str> = registry.iter().copied().filter(|name| !older.contains(name)).collect();
    assert_eq!(
        offered,
        mcp.iter().map(String::as_str).collect::<BTreeSet<_>>(),
        "MCP tools differ from the registry"
    );

    let cli: BTreeSet<String> = arcula_server::cli::api_command()
        .get_subcommands()
        .map(|command| command.get_name().to_string())
        .collect();
    assert_eq!(
        registry,
        cli.iter().map(String::as_str).collect::<BTreeSet<_>>(),
        "CLI commands differ from the registry"
    );
}

/// Every CLI alias still reaches a command of the registry.
#[test]
fn cli_aliases_still_work() {
    let command = arcula_server::cli::api_command();
    for spec in arcula_core::COMMANDS {
        let subcommand = command
            .get_subcommands()
            .find(|command| command.get_name() == spec.name)
            .unwrap_or_else(|| panic!("{} is missing from the CLI", spec.name));
        for alias in spec.aliases {
            assert!(
                subcommand.get_all_aliases().any(|name| name == *alias),
                "alias {alias} of {} is refused",
                spec.name
            );
        }
    }
}

async fn router_with_keys() -> (axum::Router, String, String) {
    let (dir, guard) = scratch::scratch();
    let path = dir.join("arcula.db");
    let store = arcula_core::Store::open(&path).unwrap();
    store.create_account("alice", None).unwrap();
    let (admin, _) = store
        .create_key_full("alice", "poste", "admin", None, None)
        .unwrap();
    let (memory, _) = store
        .create_key_full("alice", "téléphone", "memory", None, Some("inbox"))
        .unwrap();
    (scratch::keep(arcula_server::router_at(store, false, path), guard), admin, memory)
}

#[tokio::test]
async fn memory_key_neither_lists_nor_calls_admin_tools() {
    let (app, _, memory) = router_with_keys().await;

    let listed = call(
        app.clone(),
        &memory,
        json!({ "jsonrpc": "2.0", "id": 1, "method": "tools/list" }),
    )
    .await;
    let names = tool_names(&listed);
    assert!(names.contains(&"recall".to_string()));
    assert!(names.contains(&"aide".to_string()));
    for hidden in [
        "status",
        "keys_list",
        "storage_list",
        "import_status",
        "janitor_status",
        "janitor_run",
        "janitor_review",
    ] {
        assert!(!names.contains(&hidden.to_string()), "{hidden} is listed");
    }

    let refused = call(
        app,
        &memory,
        json!({
            "jsonrpc": "2.0", "id": 2, "method": "tools/call",
            "params": { "name": "status", "arguments": {} }
        }),
    )
    .await;
    assert_eq!(refused["result"]["isError"], true);
    let error = payload(&refused)["error"].clone();
    assert_eq!(error["code"], "admin_scope_required");
    assert!(error["message"]
        .as_str()
        .unwrap()
        .contains("Outil réservé aux clés d'administration"));
    assert!(!error["guide"].as_array().unwrap().is_empty());
}

#[tokio::test]
async fn admin_key_lists_admin_tools_and_never_a_secret() {
    let (app, admin, _) = router_with_keys().await;

    let listed = call(
        app.clone(),
        &admin,
        json!({ "jsonrpc": "2.0", "id": 1, "method": "tools/list" }),
    )
    .await;
    let names = tool_names(&listed);
    for expected in ["status", "keys_list", "storage_list", "janitor_status"] {
        assert!(
            names.contains(&expected.to_string()),
            "{expected} is missing"
        );
    }

    let keys = call(
        app.clone(),
        &admin,
        json!({
            "jsonrpc": "2.0", "id": 2, "method": "tools/call",
            "params": { "name": "keys_list", "arguments": {} }
        }),
    )
    .await;
    assert_eq!(keys["result"]["isError"], false);
    let text = keys["result"]["content"][0]["text"].as_str().unwrap();
    assert!(!text.contains(&admin), "the key leaked");
    assert!(!text.contains("ark_"));
    assert!(!text.contains("hash"));
    let body = payload(&keys);
    assert_eq!(body["count"], 2);
    for key in body["keys"].as_array().unwrap() {
        let object = key.as_object().unwrap();
        let mut fields: Vec<&String> = object.keys().collect();
        fields.sort();
        assert_eq!(
            fields,
            vec![
                "created_at",
                "expires_at",
                "last_used_at",
                "name",
                "revoked_at",
                "scope",
                "state",
                "workouts"
            ]
        );
    }

    let status = call(
        app,
        &admin,
        json!({
            "jsonrpc": "2.0", "id": 3, "method": "tools/call",
            "params": { "name": "status", "arguments": {} }
        }),
    )
    .await;
    let status = payload(&status);
    assert_eq!(status["version"], env!("CARGO_PKG_VERSION"));
    assert_eq!(status["storage"], "sqlite");
    assert_eq!(status["state"], "disponible");
}

#[tokio::test]
async fn aide_answers_even_for_a_memory_key() {
    let (app, _, memory) = router_with_keys().await;
    let answer = call(
        app,
        &memory,
        json!({
            "jsonrpc": "2.0", "id": 1, "method": "tools/call",
            "params": { "name": "aide", "arguments": {} }
        }),
    )
    .await;
    assert_eq!(answer["result"]["isError"], false);
    let body = payload(&answer);
    assert!(body["version"].is_string());
    let ids: Vec<&str> = body["guides"]
        .as_array()
        .unwrap()
        .iter()
        .map(|guide| guide["id"].as_str().unwrap())
        .collect();
    for expected in [
        "recuperation",
        "migration",
        "nouvel-appareil",
        "depot-sante",
        "page-du-jour",
        "mise-a-jour",
        "restauration",
    ] {
        assert!(ids.contains(&expected));
    }
}

#[tokio::test]
async fn a_memory_key_stays_inside_its_spaces() {
    let (app, _, memory) = router_with_keys().await;
    let refused = call(
        app.clone(),
        &memory,
        json!({
            "jsonrpc": "2.0", "id": 1, "method": "tools/call",
            "params": { "name": "memory_write", "arguments": {
                "space": "health", "title": "hors périmètre"
            }}
        }),
    )
    .await;
    assert_eq!(refused["result"]["isError"], true);
    assert_eq!(payload(&refused)["error"]["code"], "space_not_allowed");

    let written = call(
        app,
        &memory,
        json!({
            "jsonrpc": "2.0", "id": 2, "method": "tools/call",
            "params": { "name": "memory_write", "arguments": {
                "space": "inbox", "title": "dans le périmètre"
            }}
        }),
    )
    .await;
    assert_eq!(written["result"]["isError"], false);
}

#[tokio::test]
async fn janitor_reviews_then_retracts_exact_duplicates() {
    let (app, admin, _) = router_with_keys().await;
    for _ in 0..2 {
        let written = call(
            app.clone(),
            &admin,
            json!({
                "jsonrpc": "2.0", "id": 1, "method": "tools/call",
                "params": { "name": "memory_write", "arguments": {
                    "space": "inbox", "title": "Même note", "body": "même corps"
                }}
            }),
        )
        .await;
        assert_eq!(written["result"]["isError"], false);
    }

    let review = call(
        app.clone(),
        &admin,
        json!({
            "jsonrpc": "2.0", "id": 2, "method": "tools/call",
            "params": { "name": "janitor_review", "arguments": {} }
        }),
    )
    .await;
    let report = payload(&review);
    assert_eq!(report["duplicate_notes"], 1);
    assert_eq!(report["candidates"].as_array().unwrap().len(), 1);

    let run = call(
        app,
        &admin,
        json!({
            "jsonrpc": "2.0", "id": 3, "method": "tools/call",
            "params": { "name": "janitor_run", "arguments": { "apply": true } }
        }),
    )
    .await;
    assert_eq!(payload(&run)["applied"], 1);
}

#[test]
fn local_stdio_session_is_admin() {
    let auth = KeyAuth::local("alice");
    assert_eq!(auth.scope, KeyScope::Admin);
    assert!(auth.is_admin());
    assert!(auth.allows_space("anything"));
}
