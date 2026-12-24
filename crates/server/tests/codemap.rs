// SPDX-License-Identifier: AGPL-3.0-only
//! The code map: who may read a copy of code, what is copied, and how the page is served. Invented data.
#[path = "common/scratch.rs"]
mod scratch;
use axum::body::Body;
use axum::http::{Request, StatusCode};
use http_body_util::BodyExt;
use tower::ServiceExt;

struct Answer {
    status: StatusCode,
    policy: String,
    cache: String,
    kind: String,
    body: String,
}

async fn send(app: &axum::Router, request: Request<Body>) -> Answer {
    let response = app.clone().oneshot(request).await.unwrap();
    let header = |name: &str| response.headers().get(name).and_then(|v| v.to_str().ok()).unwrap_or("").to_string();
    let (status, policy, cache, kind) =
        (response.status(), header("content-security-policy"), header("cache-control"), header("content-type"));
    let bytes = response.into_body().collect().await.unwrap().to_bytes();
    Answer { status, policy, cache, kind, body: String::from_utf8_lossy(&bytes).to_string() }
}

async fn get(app: &axum::Router, cookie: &str, path: &str) -> Answer {
    let request = Request::get(path).header("cookie", cookie).header("accept-language", "fr-FR").body(Body::empty()).unwrap();
    send(app, request).await
}

async fn post(app: &axum::Router, cookie: &str, path: &str, form: &str) -> Answer {
    let request = Request::post(path)
        .header("cookie", cookie)
        .header("content-type", "application/x-www-form-urlencoded")
        .header("sec-fetch-site", "same-origin")
        .body(Body::from(form.to_string()))
        .unwrap();
    send(app, request).await
}

fn repository(dir: &std::path::Path) -> std::path::PathBuf {
    let repo = dir.join("repo");
    let git = |args: &[&str]| {
        let done = std::process::Command::new("git")
            .arg("-C")
            .arg(&repo)
            // A throwaway repository: the hooks of the machine do not apply to it.
            .args(["-c", "core.hooksPath=/dev/null", "-c", "user.name=Essai", "-c", "user.email=essai@exemple.invalid", "-c", "commit.gpgsign=false"])
            .args(args)
            .output()
            .unwrap();
        assert!(done.status.success(), "{args:?}: {}", String::from_utf8_lossy(&done.stderr));
    };
    std::fs::create_dir_all(repo.join("src")).unwrap();
    std::fs::create_dir_all(repo.join("node_modules/x")).unwrap();
    git(&["init", "-q"]);
    let token = format!("ghp_{}", "a1B2c3D4e5F6g7H8i9J0");
    for (path, text) in [
        ("src/lib.rs", "pub fn arroser() { mesurer(); }\n".to_string()),
        ("src/sonde.rs", "pub fn mesurer() {}\n".to_string()),
        ("src/jeton.rs", format!("const T: &str = \"{token}\";\n")),
        ("App.swift", "func ouvrir() {}\n".to_string()),
        (".env", "SECRET=1\n".to_string()),
        ("node_modules/x/i.js", "function dependance() {}\n".to_string()),
        ("notes.txt", "rien\n".to_string()),
    ] {
        std::fs::write(repo.join(path), text).unwrap();
    }
    git(&["add", "-A", "-f"]);
    git(&["commit", "-qm", "essai"]);
    std::fs::write(repo.join("src/brouillon.rs"), "fn jamais_commis() {}\n").unwrap();
    repo
}

#[tokio::test]
async fn a_copy_of_code_is_read_by_its_owner_only() {
    let (dir, guard) = scratch::scratch();
    let path = dir.join("arcula.db");
    let store = arcula_core::Store::open(&path).unwrap();
    store.create_account("alice", None).unwrap();
    store.create_account("bruno", None).unwrap();
    store.set_setting("storage", "sqlite").unwrap();
    let session = |name: &str| format!("arcula_session={}; arcula_csrf=c", store.create_session(name, 3600).unwrap());
    let (alice, bruno) = (session("alice"), session("bruno"));
    let (key, _) = store.create_key_full("alice", "poste", "admin", None, None).unwrap();
    let app = scratch::keep(arcula_server::router_at(store, true, path.clone()), guard);
    let request = Request::post("/mcp")
        .header("authorization", format!("Bearer {key}"))
        .header("content-type", "application/json")
        .body(Body::from(r#"{"jsonrpc":"2.0","id":1,"method":"tools/call","params":{"name":"space_create","arguments":{"name":"potager","label":"Potager"}}}"#))
        .unwrap();
    assert_eq!(send(&app, request).await.status, StatusCode::OK);

    let copy = arcula_server::codemap::pack(&repository(&dir), "HEAD", "arrosage").unwrap();
    // Swift is read like the other languages: `App.swift` is kept.
    assert_eq!(copy.files.keys().collect::<Vec<_>>(), ["App.swift", "src/lib.rs", "src/sonde.rs"]);
    assert_eq!(copy.skipped.secret, 1, "{:?}", copy.skipped);

    // Without any copy the explorer says nothing of the map.
    assert!(!get(&app, &alice, "/app/explorer/potager").await.body.contains("/carte\""));
    arcula_server::codemap::add(&dir, "alice", "arrosage", copy.clone()).unwrap();
    assert!(arcula_server::codemap::add(&dir, "alice", "../sortir", copy).is_err());
    let folder = get(&app, &alice, "/app/explorer/potager").await;
    assert!(folder.body.contains("href=\"/app/explorer/potager/carte\""), "{}", folder.body);
    assert!(!folder.policy.contains("worker-src") && !folder.policy.contains("wasm"), "{}", folder.policy);

    let page = "/app/explorer/potager/carte";
    let data = "/app/explorer/potager/carte/donnees";
    let relier = "/app/explorer/potager/carte/relier";
    let unlinked = get(&app, &alice, page).await;
    assert!(unlinked.body.contains("Aucun dépôt relié"), "{}", unlinked.body);
    assert_eq!(get(&app, &alice, data).await.status, StatusCode::NOT_FOUND);
    assert_eq!(post(&app, &alice, relier, "csrf=faux&name=arrosage").await.status, StatusCode::FORBIDDEN);
    assert_eq!(post(&app, &alice, relier, "csrf=c&name=autre").await.status, StatusCode::NOT_FOUND);
    assert_eq!(post(&app, &alice, relier, "csrf=c&name=arrosage").await.status, StatusCode::SEE_OTHER);

    let linked = get(&app, &alice, page).await;
    // Nothing is announced as unread any more, Swift included.
    assert!(linked.body.contains("id=\"cm-app\"") && !linked.body.contains("Swift"), "{}", linked.body);
    assert!(linked.policy.contains("worker-src 'self'") && linked.policy.contains("'wasm-unsafe-eval'"), "{}", linked.policy);
    assert!(linked.policy.contains("frame-ancestors 'none'") && !linked.policy.contains("github"), "{}", linked.policy);
    let read = get(&app, &alice, data).await;
    assert_eq!(read.status, StatusCode::OK);
    assert!(read.body.contains("mesurer") && read.body.contains("ouvrir") && !read.body.contains("ghp_") &&
        !read.body.contains("dependance"), "{}", read.body);
    assert!(read.cache.contains("no-store"), "{}", read.cache);

    // Another account, and no session: neither the map, nor the sources, nor the link.
    for cookie in [bruno.as_str(), ""] {
        for path in [page, data] {
            let answer = get(&app, cookie, path).await;
            assert_ne!(answer.status, StatusCode::OK, "{path}");
            assert!(!answer.body.contains("mesurer") && !answer.body.contains("cm-app"), "{}", answer.body);
        }
        assert_ne!(post(&app, cookie, relier, "csrf=c&name=arrosage").await.status, StatusCode::OK);
    }
    // The key of an assistant is not a session: the sources are not in its reach.
    let request = Request::get(data).header("authorization", format!("Bearer {key}")).body(Body::empty()).unwrap();
    assert_ne!(send(&app, request).await.status, StatusCode::OK);

    // The vendored files, from this server, kept by the browser.
    let version = env!("CARGO_PKG_VERSION");
    for (file, kind) in [("codemap.js", "javascript"), ("worker.js", "javascript"), ("toml/index.js", "javascript"), ("tree-sitter-rust.wasm", "wasm"), ("tree-sitter-swift.wasm", "wasm"), ("VERSIONS.md", "text")] {
        let answer = get(&app, "", &format!("/codemap/{version}/{file}")).await;
        assert_eq!(answer.status, StatusCode::OK, "{file}");
        assert!(answer.kind.contains(kind) && answer.cache.contains("immutable"), "{file}: {} {}", answer.kind, answer.cache);
        assert!(answer.policy.starts_with("default-src 'none'"), "{}", answer.policy);
    }
    assert_eq!(get(&app, "", &format!("/codemap/{version}/../lib.rs")).await.status, StatusCode::NOT_FOUND);

    assert_eq!(post(&app, &alice, relier, "csrf=c&name=").await.status, StatusCode::SEE_OTHER);
    assert_eq!(get(&app, &alice, data).await.status, StatusCode::NOT_FOUND);
}
