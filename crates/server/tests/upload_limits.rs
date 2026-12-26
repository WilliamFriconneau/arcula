// SPDX-License-Identifier: AGPL-3.0-only
//! Les plafonds de dépôt d'une page : un fichier de plus de 8 Mo, un corps de requête de
//! plus de 12 Mo et un fichier `.html` sont refusés proprement, avec un message clair, sans
//! rien laisser sur le disque ni facturer le compte. Données inventées.
use std::net::SocketAddr;
use std::path::{Path, PathBuf};

use axum::body::Body;
use axum::extract::connect_info::ConnectInfo;
use axum::http::{Request, StatusCode};
use base64::Engine;
use http_body_util::BodyExt;
use serde_json::{json, Value};
use tower::ServiceExt;

/// Les 8 Mo du dépôt, et les 12 Mo du corps, tels que le service les pose.
const MAX_UPLOAD: usize = 8_000_000;
const MAX_BODY: usize = 12_000_000;

struct Vault {
    dir: tempfile::TempDir,
    app: axum::Router,
    key: String,
    cookie: String,
}

fn b64(bytes: &[u8]) -> String {
    base64::engine::general_purpose::STANDARD.encode(bytes)
}

async fn vault() -> Vault {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("arcula.db");
    let store = arcula_core::Store::open(&path).unwrap();
    store.create_account("alice", None).unwrap();
    store.set_setting("storage", "sqlite").unwrap();
    let key = store.create_key("alice", None).unwrap();
    let session = store.create_session("alice", 3600).unwrap();
    let app = arcula_server::router_at(store, false, path)
        .layer(axum::Extension(ConnectInfo(SocketAddr::from(([127, 0, 0, 1], 4242)))));
    let vault = Vault {
        dir,
        app,
        key,
        cookie: format!("arcula_session={session}; arcula_csrf=c"),
    };
    tool(&vault, "space_create", json!({ "name": "docs" })).await.unwrap();
    vault
}

async fn tool(vault: &Vault, name: &str, args: Value) -> Result<Value, Value> {
    let request = Request::post("/mcp")
        .header("authorization", format!("Bearer {}", vault.key))
        .header("content-type", "application/json")
        .body(Body::from(
            json!({ "jsonrpc": "2.0", "id": 1, "method": "tools/call",
                    "params": { "name": name, "arguments": args } })
            .to_string(),
        ))
        .unwrap();
    let response = vault.app.clone().oneshot(request).await.unwrap();
    let bytes = response.into_body().collect().await.unwrap().to_bytes();
    let value: Value = serde_json::from_slice(&bytes).unwrap();
    let text: Value = serde_json::from_str(
        value["result"]["content"][0]["text"]
            .as_str()
            .unwrap_or_else(|| panic!("reponse {name}: {value}")),
    )
    .unwrap();
    if value["result"]["isError"] == true {
        Err(text)
    } else {
        Ok(text)
    }
}

/// Le corps d'un dépôt, tel que la page l'envoie : JSON, jeton de page et fichier en base64.
fn deposit_body(name: &str, base64: &str) -> String {
    format!(
        r#"{{"csrf":"c","op":"put_file","args":{{"name":"{name}","mime":"text/plain","base64":"{base64}"}}}}"#
    )
}

async fn post_page(vault: &Vault, path: &str, body: String) -> (StatusCode, String) {
    let request = Request::post(path)
        .header("cookie", &vault.cookie)
        .header("content-type", "application/json")
        .header("accept-language", "fr-FR")
        .body(Body::from(body))
        .unwrap();
    let response = vault.app.clone().oneshot(request).await.unwrap();
    let status = response.status();
    let bytes = response.into_body().collect().await.unwrap().to_bytes();
    (status, String::from_utf8_lossy(&bytes).to_string())
}

fn error_of(body: &str) -> String {
    serde_json::from_str::<Value>(body)
        .ok()
        .and_then(|value| value["error"].as_str().map(str::to_string))
        .unwrap_or_else(|| panic!("pas de message d'erreur : {body}"))
}

/// Tout ce que le compte porte sur le disque, octet par octet : un dépôt refusé ne doit
/// rien y ajouter, ni fichier ni moitié de fichier.
fn snapshot(root: &Path) -> (Vec<PathBuf>, u64) {
    let mut paths = Vec::new();
    let mut bytes = 0;
    let mut stack = vec![root.to_path_buf()];
    while let Some(dir) = stack.pop() {
        let Ok(entries) = std::fs::read_dir(&dir) else { continue };
        for entry in entries.flatten() {
            let path = entry.path();
            if path.is_dir() {
                stack.push(path);
            } else {
                bytes += entry.metadata().map(|m| m.len()).unwrap_or(0);
                paths.push(path);
            }
        }
    }
    paths.sort();
    (paths, bytes)
}

async fn stored_files(vault: &Vault) -> usize {
    let listed = tool(vault, "file_list", json!({ "space": "docs" })).await.unwrap();
    listed["items"].as_array().map(|items| items.len()).unwrap_or(0)
}

#[tokio::test]
async fn a_file_over_eight_megabytes_is_refused_with_a_clear_message_and_leaves_nothing() {
    let vault = vault().await;
    let accounts = vault.dir.path().join("accounts");
    let before = snapshot(&accounts);

    // 8 Mo et quatre octets : la limite est dépassée d'un cheveu, le corps reste sous 12 Mo.
    let payload = vec![b'a'; MAX_UPLOAD + 4];
    assert!(b64(&payload).len() > MAX_UPLOAD / 3 * 4 + 4);
    let body = deposit_body("gros.txt", &b64(&payload));
    assert!(body.len() < MAX_BODY, "le corps de l'essai doit rester sous 12 Mo");

    let (status, text) = post_page(&vault, "/app/files/docs/api", body).await;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{text}");
    let error = error_of(&text);
    assert!(error.contains("8 Mo"), "message attendu sur la taille : {error}");
    assert!(error.contains("Rien n'a été déposé"), "message attendu : {error}");

    assert_eq!(stored_files(&vault).await, 0, "un fichier refusé ne doit pas apparaître");
    let after = snapshot(&accounts);
    assert_eq!(after.0, before.0, "aucun fichier nouveau sur le disque");
    assert_eq!(after.1, before.1, "aucun octet nouveau, donc rien de facturé au compte");
}

#[tokio::test]
async fn a_body_over_twelve_megabytes_is_cut_before_anything_is_written() {
    let vault = vault().await;
    let accounts = vault.dir.path().join("accounts");
    let before = snapshot(&accounts);

    // Un corps plus gros que le plafond HTTP : refusé avant tout traitement.
    let filler = "a".repeat(MAX_BODY + 100_000);
    let body = deposit_body("enorme.txt", &filler);
    assert!(body.len() > MAX_BODY);

    let (status, text) = post_page(&vault, "/app/files/docs/api", body).await;
    assert_eq!(status, StatusCode::PAYLOAD_TOO_LARGE, "{status} {text}");

    assert_eq!(stored_files(&vault).await, 0);
    let after = snapshot(&accounts);
    assert_eq!(after.0, before.0, "aucun fichier nouveau sur le disque");
    assert_eq!(after.1, before.1, "aucun octet nouveau, donc rien de facturé au compte");
}

#[tokio::test]
async fn an_html_file_is_refused_and_never_becomes_a_page() {
    let vault = vault().await;
    let accounts = vault.dir.path().join("accounts");
    let before = snapshot(&accounts);

    let (status, text) = post_page(
        &vault,
        "/app/files/docs/api",
        deposit_body("page.html", &b64(b"<h1>bonjour</h1>")),
    )
    .await;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{text}");
    let error = error_of(&text);
    assert!(error.contains("pas accepté"), "message attendu sur le genre : {error}");
    assert!(error.contains("Rien n'a été déposé"), "message attendu : {error}");

    assert_eq!(stored_files(&vault).await, 0, "aucune page ne doit être écrite");
    let after = snapshot(&accounts);
    assert_eq!(after.0, before.0);
    assert_eq!(after.1, before.1);

    // Un fichier accepté passe toujours, dans les mêmes conditions : le plafond ne bloque
    // pas le cas normal.
    let (status, text) = post_page(
        &vault,
        "/app/files/docs/api",
        deposit_body("note.txt", &b64(b"bonjour")),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{text}");
    assert_eq!(stored_files(&vault).await, 1);
}
