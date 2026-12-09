// SPDX-License-Identifier: AGPL-3.0-only
//! Pages web des tableaux de bord : formulaire de saisie, tous les types de bloc, bloc inconnu.
//! Données inventées.

use axum::body::Body;
use axum::http::{Request, StatusCode};
use base64::Engine;
use http_body_util::BodyExt;
use serde_json::{json, Value};
use tower::ServiceExt;

struct Fixture {
    app: axum::Router,
    cookie: String,
    key: String,
    _dir: tempfile::TempDir,
}

fn fixture() -> Fixture {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("arcula.db");
    let store = arcula_core::Store::open(&path).unwrap();
    store.create_account("alice", None).unwrap();
    store.set_setting("storage", "sqlite").unwrap();
    let cookie = format!("arcula_session={}; arcula_csrf=c", store.create_session("alice", 3600).unwrap());
    let key = store.create_key("alice", None).unwrap();
    Fixture { app: arcula_server::router_at(store, true, path), cookie, key, _dir: dir }
}

async fn send(f: &Fixture, request: Request<Body>) -> (StatusCode, String, Option<String>) {
    let response = f.app.clone().oneshot(request).await.unwrap();
    let status = response.status();
    let location = response.headers().get("location").and_then(|v| v.to_str().ok()).map(str::to_string);
    let bytes = response.into_body().collect().await.unwrap().to_bytes();
    (status, String::from_utf8_lossy(&bytes).to_string(), location)
}

async fn get(f: &Fixture, route: &str) -> (StatusCode, String) {
    let (status, html, _) = send(f, Request::get(route).header("cookie", &f.cookie).body(Body::empty()).unwrap()).await;
    (status, html)
}

async fn post(f: &Fixture, route: &str, body: &str, csrf_cookie: bool) -> (StatusCode, String, Option<String>) {
    let cookie = if csrf_cookie { f.cookie.clone() } else { f.cookie.replace("; arcula_csrf=c", "") };
    send(
        f,
        Request::post(route)
            .header("cookie", cookie)
            .header("content-type", "application/x-www-form-urlencoded")
            .body(Body::from(body.to_string()))
            .unwrap(),
    )
    .await
}

async fn tool(f: &Fixture, name: &str, arguments: Value) -> Value {
    let (_, body, _) = send(
        f,
        Request::post("/mcp")
            .header("authorization", format!("Bearer {}", f.key))
            .header("content-type", "application/json")
            .body(Body::from(json!({"jsonrpc":"2.0","id":1,"method":"tools/call","params":{"name":name,"arguments":arguments}}).to_string()))
            .unwrap(),
    )
    .await;
    let value: Value = serde_json::from_str(&body).unwrap();
    assert_eq!(value["result"]["isError"], false, "{name}: {value}");
    serde_json::from_str(value["result"]["content"][0]["text"].as_str().unwrap()).unwrap()
}

async fn put_manifest(f: &Fixture, space: &str, name: &str, manifest: &Value) -> String {
    let stored = tool(
        f,
        "file_put",
        json!({"space": space, "name": name, "mime": "application/json",
               "base64": base64::engine::general_purpose::STANDARD.encode(manifest.to_string())}),
    )
    .await;
    stored["id"].as_str().unwrap().to_owned()
}

async fn training_base(f: &Fixture) -> String {
    tool(f, "space_create", json!({"name": "sport"})).await;
    let base = tool(
        f,
        "base_create",
        json!({"space": "sport", "name": "Séries", "columns": [
            {"name": "date", "kind": "date", "required": true},
            {"name": "seance", "kind": "text"},
            {"name": "exercice", "kind": "text", "required": true},
            {"name": "serie", "kind": "integer"},
            {"name": "charge", "kind": "number"},
            {"name": "reps", "kind": "integer"},
            {"name": "rpe", "kind": "number"},
            {"name": "remarque", "kind": "text"},
            {"name": "statut", "kind": "text"}
        ]}),
    )
    .await;
    base["id"].as_str().unwrap().to_owned()
}

fn entry_manifest(base: &str) -> Value {
    json!({"version": 2, "title": "Entraînement", "cards": [
        {"type": "entry", "title": "Saisir une série", "base": base, "entry": {
            "columns": ["date", "seance", "exercice", "serie", "charge", "reps", "rpe", "remarque", "statut"],
            "defaults": {"date": "today", "statut": "fait"}, "repeat_last": true}}
    ]})
}

#[tokio::test]
async fn the_entry_block_is_a_real_form_that_writes_to_the_base() {
    let f = fixture();
    let base = training_base(&f).await;
    tool(&f, "base_add", json!({"base": base, "rows": [
        {"values": {"date": "2026-01-02", "seance": "Haut", "exercice": "Tirage", "serie": 1, "charge": 42.5, "reps": 8, "rpe": 7.5, "statut": "fait"}}
    ]})).await;
    let id = put_manifest(&f, "sport", "entrainement.dashboard.json", &entry_manifest(&base)).await;
    let (status, html) = get(&f, &format!("/app/dashboard/sport/{id}")).await;
    assert_eq!(status, StatusCode::OK);
    assert!(!html.contains("&quot;type&quot;") && !html.contains("<pre>"), "plus de JSON brut : {html}");
    assert!(html.contains("<form class=\"entry-form\"") && html.contains("name=\"csrf\""));
    for (field, kind) in [("date", "date"), ("charge", "number"), ("reps", "number"), ("exercice", "text")] {
        assert!(html.contains(&format!("name=\"f_{field}\"")), "champ {field}");
        assert!(html.contains(&format!("id=\"f_{field}\"")) && html.contains(&format!("type=\"{kind}\"")), "type {kind}");
    }
    assert!(html.contains("name=\"f_statut\" value=\"fait\""), "valeur par défaut : {html}");
    assert!(!html.contains("name=\"f_date\" value=\"\""), "la date par défaut est aujourd'hui");
    assert!(html.contains("Reprendre la dernière série"));
    assert!(!html.contains("<details") && !html.contains("<summary"));
    // Reprendre : les champs reprennent la dernière série, la date reste celle du jour.
    let (_, again) = get(&f, &format!("/app/dashboard/sport/{id}?reprendre=0")).await;
    assert!(again.contains("name=\"f_charge\" value=\"42.5\"") && again.contains("name=\"f_exercice\" value=\"Tirage\""), "{again}");
    assert!(!again.contains("value=\"2026-01-02\""));
    // Saisie valide : écrite dans la base, retour visible.
    let (status, _, location) = post(&f, &format!("/app/dashboard/sport/{id}/saisie"), "csrf=c&card=0&f_date=2026-02-03&f_exercice=Squat&f_serie=2&f_charge=60%2C5&f_reps=5&f_statut=fait&f_remarque=", true).await;
    assert!(status.is_redirection(), "{status}");
    let location = location.unwrap();
    assert!(location.contains("?ok=0"), "{location}");
    let (_, done) = get(&f, &location).await;
    assert!(done.contains("Ligne enregistrée."));
    let rows = tool(&f, "base_rows", json!({"base": base})).await;
    let items = rows["items"].as_array().unwrap();
    assert_eq!(items.len(), 2);
    let new = items.iter().find(|r| r["values"]["exercice"] == "Squat").unwrap();
    assert_eq!(new["values"]["charge"].as_f64(), Some(60.5));
    assert_eq!(new["values"]["reps"], 5);
    assert!(new["values"].get("remarque").is_none_or(Value::is_null), "un champ vide n'est pas écrit");
    // Erreurs : champ obligatoire, valeur invalide, session sans jeton.
    let (status, html, _) = post(&f, &format!("/app/dashboard/sport/{id}/saisie"), "csrf=c&card=0&f_date=2026-02-03&f_exercice=&f_charge=12", true).await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert!(html.contains("banner err") && html.contains("obligatoire") && html.contains("name=\"f_charge\" value=\"12\""), "{html}");
    let (status, html, _) = post(&f, &format!("/app/dashboard/sport/{id}/saisie"), "csrf=c&card=0&f_date=2026-02-03&f_exercice=Dips&f_reps=abc", true).await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert!(html.contains("n'est pas valide"), "{html}");
    let (status, _, _) = post(&f, &format!("/app/dashboard/sport/{id}/saisie"), "csrf=c&card=0&f_exercice=Dips", false).await;
    assert_eq!(status, StatusCode::FORBIDDEN);
    assert_eq!(tool(&f, "base_rows", json!({"base": base})).await["items"].as_array().unwrap().len(), 2, "rien d'écrit sur erreur");
    // Un bloc qui n'est pas une saisie n'accepte pas d'écriture.
    let (status, _, _) = post(&f, &format!("/app/dashboard/sport/{id}/saisie"), "csrf=c&card=7&f_exercice=Dips", true).await;
    assert_eq!(status, StatusCode::NOT_FOUND);
    // La liste des tableaux de bord montre aussi ceux qui sont des fichiers.
    let (_, list) = get(&f, "/app/dashboards").await;
    assert!(list.contains(&format!("/app/dashboard/sport/{id}")) && list.contains("entrainement"), "{list}");
}
