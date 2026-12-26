// SPDX-License-Identifier: AGPL-3.0-only
//! Recent files of the home page and their thumbnails, with invented data.
#![cfg(target_os = "linux")]

use std::net::SocketAddr;
use std::process::Command;

use axum::body::Body;
use axum::extract::connect_info::ConnectInfo;
use axum::http::{HeaderMap, Request, StatusCode};
use base64::Engine;
use http_body_util::BodyExt;
use serde_json::{json, Value};
use tower::ServiceExt;

struct Fixture {
    dir: tempfile::TempDir,
    app: axum::Router,
    key: String,
    cookie: String,
    stranger: String,
}

fn b64(bytes: &[u8]) -> String {
    base64::engine::general_purpose::STANDARD.encode(bytes)
}

async fn fixture() -> Fixture {
    std::env::set_var("SCRIBE_THUMB_WORKER", env!("CARGO_BIN_EXE_scribe"));
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("arcula.db");
    let store = arcula_core::Store::open(&path).unwrap();
    store.create_account("alice", None).unwrap();
    store.create_account("bob", None).unwrap();
    store.set_setting("storage", "sqlite").unwrap();
    let key = store.create_key("alice", None).unwrap();
    let cookie = format!("arcula_session={}", store.create_session("alice", 3600).unwrap());
    let stranger = format!("arcula_session={}", store.create_session("bob", 3600).unwrap());
    let app = arcula_server::router_at(store, false, path)
        .layer(axum::Extension(ConnectInfo(SocketAddr::from(([127, 0, 0, 1], 4242)))));
    let f = Fixture { dir, app, key, cookie, stranger };
    for space in ["cellier", "grenier"] {
        tool(&f, "space_create", json!({ "name": space })).await;
    }
    tool(&f, "space_create", json!({ "name": "malle", "parent": "grenier" })).await;
    f
}

async fn tool(f: &Fixture, name: &str, args: Value) -> Value {
    let body = json!({ "jsonrpc": "2.0", "id": 1, "method": "tools/call", "params": { "name": name, "arguments": args } });
    let request = Request::post("/mcp")
        .header("authorization", format!("Bearer {}", f.key))
        .header("content-type", "application/json")
        .body(Body::from(body.to_string()))
        .unwrap();
    let response = f.app.clone().oneshot(request).await.unwrap();
    let bytes = response.into_body().collect().await.unwrap().to_bytes();
    let value: Value = serde_json::from_slice(&bytes).unwrap();
    serde_json::from_str(value["result"]["content"][0]["text"].as_str().unwrap_or_else(|| panic!("{name}: {value}"))).unwrap()
}

async fn put(f: &Fixture, space: &str, name: &str, content: &[u8], extra: Value) -> String {
    let mut args = json!({ "space": space, "name": name, "base64": b64(content) });
    for (key, value) in extra.as_object().unwrap() {
        args[key] = value.clone();
    }
    let stored = tool(f, "file_put", args).await;
    stored["id"].as_str().unwrap_or_else(|| panic!("file_put {name}: {stored}")).to_string()
}

async fn get(f: &Fixture, uri: &str, cookie: Option<&str>, tag: Option<&str>) -> (StatusCode, HeaderMap, Vec<u8>) {
    let mut request = Request::get(uri);
    if let Some(cookie) = cookie {
        request = request.header("cookie", cookie);
    }
    if let Some(tag) = tag {
        request = request.header("if-none-match", tag);
    }
    let response = f.app.clone().oneshot(request.body(Body::empty()).unwrap()).await.unwrap();
    let (status, headers) = (response.status(), response.headers().clone());
    (status, headers, response.into_body().collect().await.unwrap().to_bytes().to_vec())
}

async fn home(f: &Fixture) -> String {
    let (status, _, body) = get(f, "/app", Some(&f.cookie), None).await;
    assert_eq!(status, StatusCode::OK);
    String::from_utf8(body).unwrap()
}

async fn thumb(f: &Fixture, id: &str) -> (StatusCode, HeaderMap, Vec<u8>) {
    get(f, &format!("/app/thumb/{id}"), Some(&f.cookie), None).await
}

/// Ces essais passent par ffmpeg et, pour le PDF, par pdftoppm. Le serveur les appelle avec
/// un PATH reduit a /usr/bin:/bin (voir `confined`), donc on regarde la, et pas dans le PATH
/// de la session : un ffmpeg ailleurs ne sert a rien au serveur. Outil absent = essai declare
/// ignore, au lieu d'un rouge permanent qui finit par cacher les vrais.
fn sans_outil_image(manquants: &[&str]) -> bool {
    let absents: Vec<&str> = manquants
        .iter()
        .copied()
        .filter(|outil| {
            Command::new(outil)
                .arg("-version")
                .env_clear()
                .env("PATH", "/usr/bin:/bin")
                .output()
                .is_err()
        })
        .collect();
    if absents.is_empty() {
        return false;
    }
    eprintln!(
        "essai ignore : pas d'outil d'image dans /usr/bin:/bin dans cette session ({})",
        absents.join(", ")
    );
    true
}

fn picture(colour: &str, size: &str) -> Vec<u8> {
    let out = Command::new("ffmpeg")
        .args(["-nostdin", "-loglevel", "error", "-f", "lavfi", "-i", &format!("color=c={colour}:s={size}"), "-frames:v", "1", "-c:v", "png", "-f", "image2pipe", "-"])
        .output()
        .expect("ffmpeg");
    assert!(out.status.success());
    out.stdout
}

fn pdf() -> Vec<u8> {
    let objects = [
        "<< /Type /Catalog /Pages 2 0 R >>".to_string(),
        "<< /Type /Pages /Kids [3 0 R] /Count 1 >>".to_string(),
        "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 200 280] /Contents 4 0 R >>".to_string(),
        "<< /Length 24 >>\nstream\n0 0 1 rg 20 20 160 90 re f\nendstream".to_string(),
    ];
    let mut out = "%PDF-1.4\n".to_string();
    let mut offsets = Vec::new();
    for (index, object) in objects.iter().enumerate() {
        offsets.push(out.len());
        out.push_str(&format!("{} 0 obj\n{object}\nendobj\n", index + 1));
    }
    let table = out.len();
    out.push_str("xref\n0 5\n0000000000 65535 f \n");
    for offset in offsets {
        out.push_str(&format!("{offset:010} 00000 n \n"));
    }
    out.push_str(&format!("trailer\n<< /Size 5 /Root 1 0 R >>\nstartxref\n{table}\n%%EOF\n"));
    out.into_bytes()
}

fn rows(f: &Fixture) -> i64 {
    let db = f.dir.path().join("accounts/alice/derive.db");
    rusqlite::Connection::open(db).unwrap().query_row("SELECT count(*) FROM thumbs", [], |r| r.get(0)).unwrap()
}

fn is_webp(body: &[u8]) -> bool {
    body.len() > 12 && &body[8..12] == b"WEBP"
}

#[tokio::test]
async fn images_and_pdfs_get_a_thumbnail_on_the_home_page() {
    if sans_outil_image(&["ffmpeg", "pdftoppm"]) {
        return;
    }
    let f = fixture().await;
    let image = put(&f, "cellier", "rendu.png", &picture("red", "1200x800"), json!({})).await;
    let doc = put(&f, "cellier", "plan.pdf", &pdf(), json!({})).await;
    put(&f, "cellier", "liste.txt", b"trois bocaux", json!({})).await;

    let page = home(&f).await;
    assert!(page.contains("class=\"day-objects\""), "cards of the day missing");
    assert!(page.contains(&format!("/app/thumb/{image}?v=")) && page.contains(&format!("/app/thumb/{doc}?v=")));
    assert!(page.contains("liste.txt") && page.contains(">TXT<") && page.contains(">PDF<"));

    for id in [&image, &doc] {
        let (status, headers, body) = thumb(&f, id).await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(headers["content-type"], "image/webp");
        assert_eq!(headers["cache-control"], "private, no-cache");
        assert_eq!(headers["vary"].to_str().unwrap().contains("Cookie"), true);
        assert!(is_webp(&body) && body.len() < 100_000);
        let tag = headers["etag"].to_str().unwrap().to_string();
        let (status, headers, body) = get(&f, &format!("/app/thumb/{id}"), Some(&f.cookie), Some(&tag)).await;
        assert_eq!((status, body.len()), (StatusCode::NOT_MODIFIED, 0));
        assert_eq!(headers["cache-control"], "private, no-cache");
        // Knowing the address and the hash is not enough.
        for cookie in [None, Some(f.stranger.as_str())] {
            let (status, _, body) = get(&f, &format!("/app/thumb/{id}"), cookie, Some(&tag)).await;
            assert!(status != StatusCode::OK && status != StatusCode::NOT_MODIFIED, "{status}");
            assert!(!is_webp(&body));
        }
    }
    assert_eq!(rows(&f), 2);
}

#[tokio::test]
async fn the_owner_sees_the_recent_files_of_every_space() {
    if sans_outil_image(&["ffmpeg"]) {
        return;
    }
    let f = fixture().await;
    let png = picture("blue", "64x64");
    let files = [
        put(&f, "cellier", "a.png", &png, json!({})).await,
        put(&f, "grenier", "b.png", &png, json!({})).await,
        put(&f, "malle", "c.png", &png, json!({ "note": "essai inventé" })).await,
    ];
    let page = home(&f).await;
    for id in &files {
        assert!(page.contains(&format!("/app/thumb/{id}?v=")));
        assert!(is_webp(&thumb(&f, id).await.2));
        let (status, _, body) = get(&f, &format!("/app/thumb/{id}"), Some(&f.stranger), None).await;
        assert_eq!(status, StatusCode::NOT_FOUND);
        assert!(!is_webp(&body));
    }
}

#[tokio::test]
async fn a_retired_or_replaced_file_leaves_the_derived_database() {
    if sans_outil_image(&["ffmpeg"]) {
        return;
    }
    let f = fixture().await;
    let old = put(&f, "cellier", "rendu.png", &picture("red", "64x64"), json!({})).await;
    assert!(is_webp(&thumb(&f, &old).await.2));
    assert_eq!(rows(&f), 1);
    let new = put(&f, "cellier", "rendu.png", &picture("green", "64x64"), json!({ "replace": true })).await;
    assert_eq!(rows(&f), 0, "replaced");
    assert_eq!(thumb(&f, &old).await.0, StatusCode::NOT_FOUND);
    assert!(is_webp(&thumb(&f, &new).await.2));
    assert_eq!(rows(&f), 1);
    tool(&f, "file_retire", json!({ "id": new, "reason": "essai" })).await;
    assert_eq!(rows(&f), 0, "retired");
    assert_eq!(thumb(&f, &new).await.0, StatusCode::NOT_FOUND);

    // The derived database is rebuilt from the files.
    let kept = put(&f, "cellier", "garde.png", &picture("red", "32x32"), json!({})).await;
    assert!(is_webp(&thumb(&f, &kept).await.2));
    std::fs::remove_file(f.dir.path().join("accounts/alice/derive.db")).unwrap();
    assert!(is_webp(&thumb(&f, &kept).await.2));
}

#[tokio::test]
async fn a_preview_given_at_deposit_is_the_thumbnail() {
    if sans_outil_image(&["ffmpeg"]) {
        return;
    }
    let f = fixture().await;
    let preview = b64(&picture("yellow", "640x400"));
    let model = put(&f, "cellier", "piece.glb", b"invented model", json!({ "preview": preview })).await;
    assert!(home(&f).await.contains(&format!("/app/thumb/{model}?v=")));
    assert!(is_webp(&thumb(&f, &model).await.2));
    for bad in [b64(b"not an image"), b64(&pdf()), "%%%".to_string()] {
        let refused = tool(&f, "file_put", json!({ "space": "cellier", "name": "x.glb", "base64": b64(b"x"), "preview": bad })).await;
        assert!(refused.to_string().contains("invalid_argument"), "{refused}");
    }
}

#[tokio::test]
async fn unreadable_or_hostile_files_leave_a_plain_card_and_the_page_whole() {
    let f = fixture().await;
    let mut bomb = picture("red", "8x8");
    bomb[16..20].copy_from_slice(&60_000u32.to_be_bytes());
    bomb[20..24].copy_from_slice(&60_000u32.to_be_bytes());
    let files = [
        put(&f, "cellier", "casse.pdf", b"%PDF-1.7\nnothing else", json!({})).await,
        put(&f, "cellier", "casse.png", b"\x89PNG\r\n\x1a\ngarbage", json!({})).await,
        put(&f, "cellier", "enorme.png", &bomb, json!({})).await,
        put(&f, "cellier", "liste.jpg", b"#EXTM3U\nfile:///etc/passwd\n", json!({})).await,
    ];
    for id in &files {
        let (status, headers, body) = thumb(&f, id).await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(headers["content-type"], "image/svg+xml");
        assert_eq!(headers["cache-control"], "no-store");
        assert!(body.starts_with(b"<svg"));
    }
    assert!(home(&f).await.contains("casse.pdf"));
}

#[test]
fn the_helper_process_reads_its_folder_only_and_has_no_network() {
    let work = tempfile::tempdir().unwrap();
    let outside = tempfile::tempdir().unwrap();
    std::fs::write(work.path().join("in"), "inside").unwrap();
    std::fs::write(outside.path().join("other"), "outside").unwrap();
    let confined = |args: &[&str]| {
        Command::new(env!("CARGO_BIN_EXE_scribe"))
            .arg("__derive-sandbox")
            .arg(work.path())
            .args(args)
            .output()
            .unwrap()
    };
    let inside = confined(&["/usr/bin/cat", work.path().join("in").to_str().unwrap()]);
    assert!(inside.status.success(), "{}", String::from_utf8_lossy(&inside.stderr));
    assert_eq!(inside.stdout, b"inside");
    let elsewhere = outside.path().join("other");
    assert!(!confined(&["/usr/bin/cat", elsewhere.to_str().unwrap()]).status.success());

    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let script = format!("exec 3<>/dev/tcp/127.0.0.1/{}", listener.local_addr().unwrap().port());
    assert!(Command::new("bash").args(["-c", &script]).status().unwrap().success(), "control");
    assert!(!confined(&["/usr/bin/bash", "-c", &script]).status.success());
}

/// Layout rules of the home page: names stay inside their card, tabs are never
/// squeezed under the search box, thumbnails fill their frame.
#[tokio::test]
async fn the_home_layout_keeps_names_and_tabs_apart() {
    let f = fixture().await;
    put(&f, "cellier", "a.png", &picture("blue", "64x64"), json!({})).await;
    let page = home(&f).await;
    for rule in [
        ".note-feed .obj-name, .note-feed .obj-meta { white-space: nowrap; overflow: hidden; text-overflow: ellipsis; }",
        ".find { flex: 0 1 17rem; min-width: 0;",
        ".note-feed img.obj-visual { object-fit: cover; }",
    ] {
        assert!(page.contains(rule), "missing rule: {rule}");
    }
}

#[tokio::test]
async fn files_tables_and_notes_are_grouped_under_today() {
    let f = fixture().await;
    put(&f, "cellier", "piece.stl", b"solid invented", json!({})).await;
    let table = tool(&f, "base_create", json!({ "space": "cellier", "name": "bocaux", "columns": [{ "name": "contenu", "kind": "text" }] })).await;
    assert!(table.get("error").is_none(), "{table}");
    tool(&f, "remember", json!({ "space": "cellier", "text": "Trois bocaux inventés." })).await;

    let page = home(&f).await;
    assert!(page.contains("data-zone=\"Europe/Paris\""));
    assert_eq!(page.matches("<div class=\"day\"").count(), 1, "one day");
    let day = page.split_once("<div class=\"day\"").unwrap().1;
    for marker in ["Aujourd’hui", "class=\"day-objects\"", "class=\"bento note-edition\"", "Trois bocaux inventés"] {
        assert!(day.contains(marker), "{marker}");
    }
    assert!(day.contains(">3D<") && day.contains(">Tableau<") && day.contains("/app/base/cellier/"));
    assert!(!page.contains("Rien encore aujourd’hui"));

    // A filter keeps the cards of its own part of the memory only.
    let (_, _, body) = get(&f, "/app?vue=agents", Some(&f.cookie), None).await;
    let filtered = String::from_utf8(body).unwrap();
    assert!(!filtered.contains("piece.stl"));
}

#[tokio::test]
async fn each_filter_counts_what_it_lists() {
    let f = fixture().await;
    put(&f, "cellier", "piece.stl", b"solid invented", json!({})).await;
    put(&f, "grenier", "mesures.csv", b"a;b\n1;2\n", json!({})).await;
    let table = tool(&f, "base_create", json!({ "space": "cellier", "name": "bocaux", "columns": [{ "name": "contenu", "kind": "text" }] })).await;
    assert!(table.get("error").is_none(), "{table}");
    for (text, tags) in [("Note inventée à moi.", json!([])), ("Note inventée d’agent.", json!(["dev"])), ("Note inventée du travail.", json!(["depuis-travail"]))] {
        let note = tool(&f, "remember", json!({ "space": "cellier", "text": text, "tags": tags })).await;
        assert!(note.get("error").is_none(), "{note}");
    }

    // Files and tables count with the notes of their part of the memory.
    for (address, chip, expected) in [("/app", "", 6), ("/app?vue=mes-notes", "?vue=mes-notes", 4), ("/app?vue=agents", "?vue=agents", 1), ("/app?vue=travail", "?vue=travail", 1)] {
        let (_, _, body) = get(&f, address, Some(&f.cookie), None).await;
        let page = String::from_utf8(body).unwrap();
        let after = page.split_once(&format!("class=\"chip\" href=\"/app{chip}#notes-feed\"")).unwrap().1;
        let count = after.split_once("class=\"chip-count\">").unwrap().1.split_once('<').unwrap().0;
        assert_eq!(count, expected.to_string(), "{address} chip");
        let notes = page.matches("<li id=\"feed-note-").count();
        let objects: usize = page.split("class=\"day-objects\"").skip(1)
            .map(|list| list.split_once("</ul>").unwrap().0.matches("<li>").count())
            .sum();
        assert_eq!(notes + objects, expected, "{address} list");
    }
}
