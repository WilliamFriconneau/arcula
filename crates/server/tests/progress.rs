// SPDX-License-Identifier: AGPL-3.0-only
//! The progress page: who sees it, and that nothing of it reaches the notes. Invented data.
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

const KEPT: &str = r#"{"read":{"at":NOW,"report":{"checks":[{"name":"Essais","state":"ok","at":NOW,"url":""}],"version":null,"work":[{"title":"Titre-temoin-du-depot","at":NOW,"url":""}],"changes":[],"tasks":[{"title":"Ticket-temoin-ouvert","at":NOW,"url":"https://github.com/quelquun/chose/issues/3"}]}},"checked":NOW,"failure":null}"#;

#[tokio::test]
async fn progress_is_seen_by_an_account_of_the_project_only() {
    let (dir, guard) = scratch::scratch();
    let path = dir.join("arcula.db");
    let store = arcula_core::Store::open(&path).unwrap();
    store.create_account("alice", None).unwrap();
    store.create_account("bruno", None).unwrap();
    store.set_setting("storage", "sqlite").unwrap();
    let session = |name: &str| format!("arcula_session={}; arcula_csrf=c", store.create_session(name, 3600).unwrap());
    let (alice, bruno) = (session("alice"), session("bruno"));
    let (key, _) = store.create_key_full("alice", "poste", "admin", None, None).unwrap();
    std::fs::create_dir_all(dir.join("code/.progress")).unwrap();
    std::fs::write(dir.join("code/repositories"), "# choisis\nquelquun/chose\n").unwrap();
    let now = arcula_core::now().to_string();
    std::fs::write(dir.join("code/.progress/quelquun+chose.json"), KEPT.replace("NOW", &now)).unwrap();
    let app = scratch::keep(arcula_server::router_at(store, true, path.clone()), guard);
    let request = Request::post("/mcp")
        .header("authorization", format!("Bearer {key}"))
        .header("content-type", "application/json")
        .body(Body::from(r#"{"jsonrpc":"2.0","id":1,"method":"tools/call","params":{"name":"space_create","arguments":{"name":"serre","label":"Serre"}}}"#))
        .unwrap();
    assert_eq!(send(&app, request).await.status, StatusCode::OK);

    let page = "/app/explorer/serre/suivi";
    let empty = get(&app, &alice, page).await;
    assert!(empty.body.contains("Aucun dépôt relié") && empty.body.contains("quelquun/chose"));
    let link = "/app/explorer/serre/suivi/relier";
    assert_eq!(post(&app, &alice, link, "csrf=x&name=quelquun%2Fchose").await.status, StatusCode::FORBIDDEN);
    assert_eq!(post(&app, &alice, link, "csrf=c&name=autre%2Fdepot").await.status, StatusCode::NOT_FOUND);
    assert_eq!(post(&app, &alice, link, "csrf=c&name=quelquun%2Fchose").await.status, StatusCode::SEE_OTHER);
    let shown = get(&app, &alice, page).await;
    assert!(shown.body.contains("Titre-temoin-du-depot") && shown.body.contains("Lu sur GitHub"));
    // Les tickets ouverts du dépôt : la section, le titre, et le lien vers le ticket.
    assert!(
        shown.body.contains("Tâches ouvertes") && shown.body.contains("Ticket-temoin-ouvert"),
        "la page doit montrer les tickets ouverts"
    );
    assert!(shown.body.contains("issues/3"), "chaque tâche garde son lien vers le dépôt");
    assert!(!shown.body.contains("<script src"));

    // Pour la recette : la page telle qu'elle est servie, styles compris, afin d'en faire
    // une capture sans monter une instance. Rien n'est écrit quand la variable est absente.
    if let Ok(chemin) = std::env::var("ESSAI_CAPTURE_SUIVI") {
        std::fs::write(chemin, &shown.body).unwrap();
    }

    let other = get(&app, &bruno, page).await;
    assert_eq!(other.status, StatusCode::NOT_FOUND);
    assert!(!other.body.contains("Titre-temoin") && !other.body.contains("quelquun/chose"));
    for path in [link, "/app/explorer/serre/suivi/relire"] {
        assert_eq!(post(&app, &bruno, path, "csrf=c&name=quelquun%2Fchose").await.status, StatusCode::NOT_FOUND);
    }
    let visitor = get(&app, "", page).await;
    assert_eq!(visitor.status, StatusCode::SEE_OTHER);
    assert!(!visitor.body.contains("Titre-temoin"));

    for file in ["arcula.db", "arcula.db-wal"] {
        let bytes = std::fs::read(dir.join(file)).unwrap_or_default();
        assert!(!bytes.windows(12).any(|w| w == b"Titre-temoin"), "{file}");
        assert!(!bytes.windows(13).any(|w| w == b"Ticket-temoin"), "{file}");
    }
}
