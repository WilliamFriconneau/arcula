// SPDX-License-Identifier: AGPL-3.0-only
//! L'explorateur : tout le contenu d'un dossier, en lecture seule. Données inventées.
#[path = "common/scratch.rs"]
mod scratch;
use axum::body::Body;
use axum::http::{Request, StatusCode};
use base64::Engine;
use http_body_util::BodyExt;
use serde_json::{json, Value};
use tower::ServiceExt;

async fn send(app: &axum::Router, request: Request<Body>) -> (StatusCode, String) {
    let response = app.clone().oneshot(request).await.unwrap();
    let status = response.status();
    let bytes = response.into_body().collect().await.unwrap().to_bytes();
    (status, String::from_utf8_lossy(&bytes).to_string())
}

async fn ok(app: &axum::Router, key: &str, name: &str, args: Value) -> Value {
    let request = Request::post("/mcp")
        .header("authorization", format!("Bearer {key}"))
        .header("content-type", "application/json")
        .body(Body::from(
            json!({ "jsonrpc": "2.0", "id": 1, "method": "tools/call", "params": { "name": name, "arguments": args } }).to_string(),
        ))
        .unwrap();
    let (_, body) = send(app, request).await;
    let value: Value = serde_json::from_str(&body).unwrap();
    assert_ne!(value["result"]["isError"], true, "{name}: {value}");
    let text = value["result"]["content"][0]["text"].as_str().unwrap();
    serde_json::from_str(text).unwrap_or_else(|_| Value::String(text.to_string()))
}

async fn page(app: &axum::Router, cookie: &str, path: &str) -> (StatusCode, String) {
    let request = Request::get(path)
        .header("cookie", cookie)
        .header("accept-language", "fr-FR")
        .body(Body::empty())
        .unwrap();
    send(app, request).await
}

/// The names drawn in the folder, in order.
fn names(body: &str) -> Vec<String> {
    body.split("<span class=\"xp-name\" title=\"")
        .skip(1)
        .map(|part| part.split('"').next().unwrap().to_string())
        .collect()
}

#[tokio::test]
async fn a_folder_shows_everything_it_holds_and_nothing_of_others() {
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

    ok(&app, &key, "space_create", json!({ "name": "chalet", "label": "Chalet" })).await;
    ok(&app, &key, "space_create", json!({ "name": "potager", "label": "Potager", "parent": "chalet" })).await;
    ok(&app, &key, "remember", json!({ "space": "chalet", "text": "Le robinet <dehors> se ferme en hiver." })).await;
    ok(&app, &key, "card_add", json!({ "space": "chalet", "title": "Ramoner" })).await;
    ok(&app, &key, "base_create", json!({ "space": "chalet", "name": "Arrosage", "columns": [{ "name": "plante", "kind": "text" }] })).await;
    let code = |text: &str| base64::engine::general_purpose::STANDARD.encode(text);
    let file = ok(&app, &key, "file_put", json!({ "space": "chalet", "name": "zinc.txt", "mime": "text/plain", "base64": code("abc") })).await;
    ok(&app, &key, "file_put", json!({ "space": "chalet", "name": "meteo.app.html", "mime": "text/html", "base64": code("<p>x</p>") })).await;

    let manifest = r#"{"version":2,"title":"Suivi du potager","cards":[]}"#;
    ok(&app, &key, "file_put", json!({ "space": "chalet", "name": "s1.dashboard.json", "mime": "application/json", "base64": code(manifest) })).await;

    // La racine mène au premier coffre ; l'onglet Fichiers est devenu l'explorateur.
    let (status, _) = page(&app, &alice, "/app/explorer").await;
    assert_eq!(status, StatusCode::SEE_OTHER);
    let (status, body) = page(&app, &alice, "/app/explorer/chalet").await;
    assert_eq!(status, StatusCode::OK);
    assert!(body.contains("href=\"/app/explorer\""), "{body}");
    assert!(!body.contains("href=\"/app/files\""), "{body}");
    let listed = names(&body);
    assert_eq!(listed[0], "Potager", "folders first: {listed:?}");
    for name in ["Ramoner", "Arrosage", "Suivi du potager", "zinc.txt", "meteo.app.html"] {
        assert!(listed.iter().any(|n| n == name), "{name}: {listed:?}");
    }
    assert!(listed.iter().any(|n| n.contains("&lt;dehors&gt;")), "{listed:?}");
    assert!(!body.contains("<dehors>"), "{body}");
    assert_eq!(listed.len(), 7, "{listed:?}");

    // Une recherche, une liste triée, un élément montré puis ouvert.
    let (_, found) = page(&app, &alice, "/app/explorer/chalet?q=ZINC&v=liste").await;
    assert_eq!(names(&found), ["zinc.txt"], "{found}");
    assert!(found.contains("class=\"xp-rows\""));
    let (_, sorted) = page(&app, &alice, "/app/explorer/chalet?tri=taille").await;
    assert_eq!(names(&sorted)[0], "Potager");
    let id = file["id"].as_str().or_else(|| file["ids"][0].as_str()).unwrap_or_else(|| panic!("{file}"));
    let (_, shown) = page(&app, &alice, &format!("/app/explorer/chalet?sel=f:{id}")).await;
    assert!(shown.contains("class=\"xp-panel\""), "{shown}");
    assert!(shown.contains(&format!("href=\"/app/files/chalet?fichier={id}\"")), "{shown}");
    let (status, files) = page(&app, &alice, &format!("/app/files/chalet?fichier={id}")).await;
    assert_eq!(status, StatusCode::OK);
    // The file alone: its name, its content, Download and Remove; no list, no frame.
    for wanted in ["zinc.txt", "<pre>abc</pre>", &format!("/app/files/chalet/telecharger?fichier={id}"), &format!("?fichier={id}&amp;retirer=1")] {
        assert!(files.contains(wanted), "{wanted}: {files}");
    }
    assert!(!files.contains("<iframe") && !files.contains("meteo.app.html"), "{files}");
    let (status, got) = page(&app, &alice, &format!("/app/files/chalet/telecharger?fichier={id}")).await;
    assert_eq!((status, got.as_str()), (StatusCode::OK, "abc"));
    let (status, got) = page(&app, &bruno, &format!("/app/files/chalet/telecharger?fichier={id}")).await;
    assert_eq!(status, StatusCode::NOT_FOUND, "{got}");
    // Removal asks first, and the request is refused without the token of the session.
    let (_, asked) = page(&app, &alice, &format!("/app/files/chalet?fichier={id}&retirer=1")).await;
    assert!(asked.contains("/app/files/chalet/retirer") && asked.contains("name=\"csrf\"") && asked.contains("pas effacé du serveur") | asked.contains("not erased from the server"), "{asked}");
    let remove = |session: String, token: &str| {
        axum::http::Request::post("/app/files/chalet/retirer")
            .header("cookie", session)
            .header("content-type", "application/x-www-form-urlencoded")
            .body(axum::body::Body::from(format!("csrf={token}&fichier={id}")))
            .unwrap()
    };
    let refused = app.clone().oneshot(remove(alice.clone(), "x")).await.unwrap();
    assert_eq!(refused.status(), StatusCode::FORBIDDEN);
    let done = app.clone().oneshot(remove(alice.clone(), "c")).await.unwrap();
    assert_eq!(done.status(), StatusCode::SEE_OTHER);
    let (_, after) = page(&app, &alice, "/app/explorer/chalet").await;
    assert!(!after.contains("zinc.txt"), "{after}");
    let (_, odd) = page(&app, &alice, "/app/files/chalet?fichier=%22%3E%3Cb").await;
    assert!(!odd.contains("\"><b"), "{odd}");

    // Un autre compte ne voit rien de ce coffre.
    let (status, other) = page(&app, &bruno, "/app/explorer/chalet").await;
    assert_eq!(status, StatusCode::NOT_FOUND);
    assert!(!other.contains("zinc.txt"));
    let (status, _) = page(&app, &alice, "/app/explorer/inconnu").await;
    assert_eq!(status, StatusCode::NOT_FOUND);
    let (status, _) = page(&app, "", "/app/explorer/chalet").await;
    assert_eq!(status, StatusCode::SEE_OTHER);
}

#[tokio::test]
async fn an_stl_part_opens_in_a_viewer_served_by_scribe_and_stays_intact() {
    let (dir, guard) = scratch::scratch();
    let path = dir.join("arcula.db");
    let store = arcula_core::Store::open(&path).unwrap();
    store.create_account("alice", None).unwrap();
    store.set_setting("storage", "sqlite").unwrap();
    let alice = format!("arcula_session={}; arcula_csrf=c", store.create_session("alice", 3600).unwrap());
    let (key, _) = store.create_key_full("alice", "poste", "admin", None, None).unwrap();
    let app = scratch::keep(arcula_server::router_at(store, true, path.clone()), guard);
    ok(&app, &key, "space_create", json!({ "name": "bench", "label": "Bench" })).await;
    let part = "solid cale\nfacet normal 0 0 1\nouter loop\nvertex 0 0 0\nvertex 1 0 0\nvertex 0 1 0\nendloop\nendfacet\nendsolid cale\n";
    let code = base64::engine::general_purpose::STANDARD.encode(part);
    let file = ok(&app, &key, "file_put", json!({ "space": "bench", "name": "cale.STL", "mime": "model/stl", "base64": code })).await;
    let id = file["id"].as_str().or_else(|| file["ids"][0].as_str()).unwrap_or_else(|| panic!("{file}"));

    let request = Request::get(format!("/app/files/bench?fichier={id}"))
        .header("cookie", &alice)
        .header("accept-language", "fr-FR")
        .body(Body::empty())
        .unwrap();
    let response = app.clone().oneshot(request).await.unwrap();
    let policy = response.headers()["content-security-policy"].to_str().unwrap().to_string();
    let body = String::from_utf8(response.into_body().collect().await.unwrap().to_bytes().to_vec()).unwrap();
    let source = format!("data-stl=\"/app/files/bench/telecharger?fichier={id}\"");
    assert_eq!(body.matches(&source).count(), 1, "one file per view: {body}");
    assert_eq!(body.matches("data-stl=").count(), 1, "{body}");
    // The viewer carries the nonce of the page, and the page may only call Scribe.
    let nonce = policy.split("'nonce-").nth(1).unwrap().split('\'').next().unwrap();
    assert!(body.contains(&format!("<script nonce=\"{nonce}\">// Visionneuse STL")), "{body}");
    assert!(policy.contains("default-src 'none'") && policy.contains("connect-src 'self'"), "{policy}");
    let script = body.split("// Visionneuse STL").nth(1).unwrap().split("</script>").next().unwrap();
    assert!(!script.contains("//cdn") && !script.contains("http") && !script.contains("import"), "no other site");
    assert!(body.contains("Télécharger") && !body.contains("Pas d’aperçu pour ce type"), "{body}");
    let (status, got) = page(&app, &alice, &format!("/app/files/bench/telecharger?fichier={id}")).await;
    assert_eq!((status, got.as_str()), (StatusCode::OK, part), "the original is unchanged");
}

#[tokio::test]
async fn an_html_report_opens_alone_without_reaching_scribe_or_the_network() {
    let (dir, guard) = scratch::scratch();
    let path = dir.join("arcula.db");
    let store = arcula_core::Store::open(&path).unwrap();
    store.create_account("alice", None).unwrap();
    store.create_account("bruno", None).unwrap();
    store.set_setting("storage", "sqlite").unwrap();
    let alice = format!("arcula_session={}; arcula_csrf=c", store.create_session("alice", 3600).unwrap());
    let bruno = format!("arcula_session={}; arcula_csrf=c", store.create_session("bruno", 3600).unwrap());
    let (key, _) = store.create_key_full("alice", "poste", "admin", None, None).unwrap();
    let app = scratch::keep(arcula_server::router_at(store, true, path.clone()), guard);
    ok(&app, &key, "space_create", json!({ "name": "plans", "label": "Plans" })).await;
    let report = "<!doctype html><title>Compte rendu</title><p>Total 42</p><script>fetch('/mcp')</script>";
    let code = base64::engine::general_purpose::STANDARD.encode(report);
    let file = ok(&app, &key, "file_put", json!({ "space": "plans", "name": "Compte rendu du mois.html", "mime": "text/html", "base64": code })).await;
    let id = file["id"].as_str().or_else(|| file["ids"][0].as_str()).unwrap_or_else(|| panic!("{file}")).to_string();

    // Dans le dossier, un rapport se nomme et renvoie à sa page de fichier seul.
    let (_, folder) = page(&app, &alice, "/app/explorer/plans").await;
    assert!(folder.contains("Rapport") && folder.contains("Compte rendu du mois.html"), "{folder}");
    let (_, shown) = page(&app, &alice, &format!("/app/explorer/plans?sel=f:{id}")).await;
    assert!(shown.contains("class=\"xp-panel\"") && shown.contains(&format!("href=\"/app/files/plans?fichier={id}\"")), "{shown}");

    // Le fichier s'ouvre seul, dans un cadre isolé : aucun pont vers Scribe.
    let (status, body) = page(&app, &alice, &format!("/app/files/plans?fichier={id}")).await;
    assert_eq!(status, StatusCode::OK);
    assert!(body.contains(&format!("src=\"/app/files/plans/rapport?fichier={id}\"")), "{body}");
    assert!(body.contains("sandbox=\"allow-scripts\"") && body.contains("referrerpolicy=\"no-referrer\""), "{body}");
    assert!(!body.contains("data-api=") && !body.contains("arcula.call"), "aucun pont : {body}");

    // Le rapport sort tel quel, sous une règle qui ne laisse sortir aucun appel.
    let request = Request::get(format!("/app/files/plans/rapport?fichier={id}"))
        .header("cookie", &alice)
        .body(Body::empty())
        .unwrap();
    let response = app.clone().oneshot(request).await.unwrap();
    assert_eq!(response.status(), StatusCode::OK);
    let policy = response.headers()["content-security-policy"].to_str().unwrap().to_string();
    assert!(policy.contains("default-src 'none'") && policy.contains("form-action 'none'"), "{policy}");
    assert!(!policy.contains("connect-src") && !policy.contains("allow-same-origin"), "rien à joindre : {policy}");
    assert_eq!(response.headers()["content-disposition"], "inline");
    assert_eq!(response.headers()["x-content-type-options"], "nosniff");
    let got = String::from_utf8(response.into_body().collect().await.unwrap().to_bytes().to_vec()).unwrap();
    assert_eq!(got, report, "l'original n'est pas retouché");

    // Un autre compte ne lit ni le rapport ni sa page.
    let (status, _) = page(&app, &bruno, &format!("/app/files/plans/rapport?fichier={id}")).await;
    assert_eq!(status, StatusCode::NOT_FOUND);
    let (status, _) = page(&app, &bruno, &format!("/app/files/plans?fichier={id}")).await;
    assert_ne!(status, StatusCode::OK);

    // L'original reste téléchargeable, octet pour octet.
    let (status, download) = page(&app, &alice, &format!("/app/files/plans/telecharger?fichier={id}")).await;
    assert_eq!((status, download.as_str()), (StatusCode::OK, report));
}

#[test]
fn a_report_is_html_under_the_limit_and_never_an_application_page() {
    use arcula_server::apps::{is_report, REPORT_MAX};
    assert!(is_report("Compte rendu du mois.html", 1));
    assert!(is_report("BILAN.HTM", REPORT_MAX));
    assert!(!is_report("seance.app.html", 1_000), "an application page keeps its bridge");
    assert!(!is_report("Compte rendu du mois.html", REPORT_MAX + 1), "too large to open in place");
    assert!(!is_report("notes.txt", 100));
}
