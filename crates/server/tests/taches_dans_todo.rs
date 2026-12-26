// SPDX-License-Identifier: AGPL-3.0-only
//! Les taches remontent dans les deux outils que lisent deja les autres assistants :
//! `todo` et `start`. Une carte et une tache y designent la meme chose, dans les deux sens.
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
    (
        value["result"]["isError"].as_bool().unwrap_or(false),
        serde_json::from_str(text).unwrap_or(Value::Null),
    )
}

async fn setup() -> (axum::Router, String) {
    let (dir, guard) = scratch::scratch();
    let path = dir.join("arcula.db");
    let store = arcula_core::Store::open(&path).unwrap();
    store.create_account("alice", None).unwrap();
    let (key, _) = store.create_key_full("alice", "poste", "admin", None, None).unwrap();
    (scratch::keep(arcula_server::router_at(store, false, path), guard), key)
}

async fn ok(app: &axum::Router, key: &str, name: &str, args: Value) -> Value {
    let (err, value) = tool(app, key, name, args).await;
    assert!(!err, "{name} a echoue : {value}");
    value
}

/// Les identifiants de taches vus dans la liste de `todo`.
fn taches_de_todo(value: &Value) -> Vec<String> {
    let mut ids: Vec<String> = value["todo"]
        .as_array()
        .expect("todo : une liste")
        .iter()
        .filter(|item| item["kind"] == "tache")
        .filter_map(|item| item["id"].as_str().map(str::to_string))
        .collect();
    ids.sort();
    ids
}

fn taches_de_start(value: &Value) -> Vec<String> {
    let mut ids: Vec<String> = value["tasks"]
        .as_array()
        .unwrap_or_else(|| panic!("start : une liste de taches, recu {value}"))
        .iter()
        .filter_map(|item| item["id"].as_str().map(str::to_string))
        .collect();
    ids.sort();
    ids
}

#[tokio::test]
async fn une_carte_creee_se_lit_dans_todo_et_dans_start() {
    let (app, key) = setup().await;
    ok(&app, &key, "space_create", json!({ "name": "jardin", "label": "Jardin" })).await;
    // Une note de todo ordinaire, pour verifier que les deux genres cohabitent.
    ok(
        &app,
        &key,
        "memory_write",
        json!({
            "space": "jardin",
            "title": "Le travail du jardin",
            "body": "- [ ] tailler la haie",
            "tags": ["todo"],
            "pinned": true
        }),
    )
    .await;
    let added = ok(
        &app,
        &key,
        "card_add",
        json!({ "space": "jardin", "title": "Sortir les pots", "due": "2026-12-28" }),
    )
    .await;
    let carte = added["ids"][0].as_str().unwrap().to_string();

    let todo = ok(&app, &key, "todo", json!({ "space": "jardin" })).await;
    let vues = taches_de_todo(&todo);
    assert_eq!(vues, vec![carte.clone()], "la carte doit se lire dans todo : {todo}");
    let item = todo["todo"]
        .as_array()
        .unwrap()
        .iter()
        .find(|item| item["id"] == carte.as_str())
        .unwrap();
    assert_eq!(item["title"], "Sortir les pots", "{item}");
    assert_eq!(item["state"], "a_faire", "{item}");
    assert_eq!(item["due"], "2026-12-28", "{item}");
    assert_eq!(todo["notes"], 1, "la note de todo reste comptee a part : {todo}");
    assert_eq!(todo["taches"], 1, "{todo}");
    assert_eq!(todo["count"], 2, "{todo}");

    let start = ok(&app, &key, "start", json!({})).await;
    assert_eq!(start["space"], "jardin", "{start}");
    assert_eq!(taches_de_start(&start), vec![carte], "la meme carte dans start : {start}");
}

#[tokio::test]
async fn une_carte_cochee_quitte_les_deux_listes_et_revient_si_on_la_rouvre() {
    let (app, key) = setup().await;
    ok(&app, &key, "space_create", json!({ "name": "jardin", "label": "Jardin" })).await;
    let added = ok(&app, &key, "card_add", json!({ "space": "jardin", "title": "Rentrer l'arrosoir" })).await;
    let carte = added["ids"][0].as_str().unwrap().to_string();

    let prise = ok(&app, &key, "card_claim", json!({ "id": carte })).await;
    let token = prise["token"].clone();
    ok(
        &app,
        &key,
        "card_move",
        json!({ "id": carte, "to": "fait", "result": "Rentré", "token": token }),
    )
    .await;

    let todo = ok(&app, &key, "todo", json!({ "space": "jardin" })).await;
    assert!(taches_de_todo(&todo).is_empty(), "une carte finie quitte todo : {todo}");
    assert_eq!(todo["taches"], 0, "{todo}");
    let start = ok(&app, &key, "start", json!({})).await;
    assert!(taches_de_start(&start).is_empty(), "une carte finie quitte start : {start}");
    let lu = ok(&app, &key, "card_read", json!({ "id": carte })).await;
    assert_eq!(lu["state"], "fait", "la carte, elle, garde son etat : {lu}");

    ok(&app, &key, "card_move", json!({ "id": carte, "to": "a_faire" })).await;
    let todo = ok(&app, &key, "todo", json!({ "space": "jardin" })).await;
    assert_eq!(taches_de_todo(&todo), vec![carte.clone()], "rouverte, elle revient : {todo}");
    let start = ok(&app, &key, "start", json!({})).await;
    assert_eq!(taches_de_start(&start), vec![carte], "et dans start aussi : {start}");
}

/// Ce qu'un assistant qui lit déjà `todo` voit changer : des cartes en plus, rien d'autre.
/// Les compteurs restent cohérents avec la liste, et aucune clé n'apparaît sans être annoncée.
#[tokio::test]
async fn un_lecteur_ne_voit_que_des_cartes_en_plus() {
    let (app, key) = setup().await;
    ok(&app, &key, "space_create", json!({ "name": "jardin", "label": "Jardin" })).await;
    let vide = ok(&app, &key, "todo", json!({ "space": "jardin" })).await;
    // Les clés d'avant, plus `taches`. Rien d'autre : un ajout, jamais un retrait.
    let mut cles: Vec<&str> = vide.as_object().unwrap().keys().map(String::as_str).collect();
    cles.sort_unstable();
    assert_eq!(cles, ["count", "notes", "space", "taches", "todo"], "{vide}");
    assert_eq!(vide["count"], 0, "liste vide : {vide}");
    assert!(vide["todo"].as_array().is_some_and(Vec::is_empty), "{vide}");

    ok(&app, &key, "card_add", json!({ "space": "jardin", "title": "Tailler la haie" })).await;
    ok(&app, &key, "card_add", json!({ "space": "jardin", "title": "Rentrer les outils" })).await;
    let plein = ok(&app, &key, "todo", json!({ "space": "jardin" })).await;
    // L'invariant d'avant tient toujours : le compte est la longueur de la liste.
    let liste = plein["todo"].as_array().map(Vec::len).unwrap_or(0);
    assert_eq!(plein["count"].as_u64(), Some(liste as u64), "{plein}");
    // Et les deux nombres annoncés expliquent le total, sans le contredire.
    let notes = plein["notes"].as_u64().unwrap_or(0);
    let taches = plein["taches"].as_u64().unwrap_or(0);
    assert_eq!(notes + taches, liste as u64, "{plein}");
    assert_eq!(taches, 2, "{plein}");
    assert_eq!(notes, 0, "aucune note ici : {plein}");

    // `start` gagne `tasks` ; ses autres champs d'avant sont toujours là.
    let start = ok(&app, &key, "start", json!({})).await;
    for cle in ["rights", "todo", "instructions", "journal", "for_agent", "tasks", "space"] {
        assert!(start.get(cle).is_some(), "champ {cle} absent : {start}");
    }
    assert_eq!(taches_de_start(&start).len(), 2, "{start}");
}
