// SPDX-License-Identifier: AGPL-3.0-only
//! Le tableau « Tâches » d'office : en tête des tableaux de bord, un par coffre, dossiers compris.
//! Données inventées.

use axum::body::Body;
use axum::http::{Request, StatusCode};
use http_body_util::BodyExt;
use serde_json::{json, Value};
use tower::ServiceExt;

async fn send(app: &axum::Router, request: Request<Body>) -> (StatusCode, String) {
    let response = app.clone().oneshot(request).await.unwrap();
    let status = response.status();
    let bytes = response.into_body().collect().await.unwrap().to_bytes();
    (status, String::from_utf8_lossy(&bytes).to_string())
}

#[tokio::test]
async fn each_vault_has_its_task_board_with_the_cards_of_its_folders() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("arcula.db");
    let store = arcula_core::Store::open(&path).unwrap();
    store.create_account("alice", None).unwrap();
    store.set_setting("storage", "sqlite").unwrap();
    let cookie = format!("arcula_session={}; arcula_csrf=c", store.create_session("alice", 3600).unwrap());
    let key = store.create_key("alice", None).unwrap();
    let app = arcula_server::router_with_app(arcula_server::app_at(store, true, path));
    let tool = |name: &'static str, arguments: Value| {
        let request = Request::post("/mcp")
            .header("authorization", format!("Bearer {key}"))
            .header("content-type", "application/json")
            .body(Body::from(json!({"jsonrpc":"2.0","id":1,"method":"tools/call","params":{"name":name,"arguments":arguments}}).to_string()))
            .unwrap();
        let app = app.clone();
        async move {
            let (_, body) = send(&app, request).await;
            let value: Value = serde_json::from_str(&body).unwrap();
            assert_eq!(value["result"]["isError"], false, "{name}: {value}");
        }
    };
    let get = |route: &'static str| {
        let request = Request::get(route).header("cookie", &cookie).body(Body::empty()).unwrap();
        let app = app.clone();
        async move { send(&app, request).await }
    };

    tool("space_create", json!({"name": "chalet", "label": "Chalet"})).await;
    tool("space_create", json!({"name": "potager", "label": "Potager", "parent": "chalet"})).await;
    let (_, home) = get("/app/dashboards").await;
    assert!(home.contains("/app/dashboard/chalet/taches") && !home.contains("/app/dashboard/potager/taches"), "{home}");

    tool("card_add", json!({"space": "potager", "title": "Semer les <radis>"})).await;
    let (status, board) = get("/app/dashboard/chalet/taches").await;
    assert_eq!(status, StatusCode::OK, "{board}");
    for wanted in ["Tâches · Chalet", "À faire", "En cours", "Fait", "Semer les &lt;radis&gt;", "Potager"] {
        assert!(board.contains(wanted), "{wanted}: {board}");
    }
    assert!(!board.contains("À contrôler"), "{board}");
    assert_eq!(get("/app/dashboard/inconnu/taches").await.0, StatusCode::NOT_FOUND);

    // Le tableau « Tâches » compte comme un tableau : plus de page « vide » à côté.
    let (_, home) = get("/app/dashboards").await;
    assert!(!home.contains("Aucun tableau de bord"), "{home}");

    // Déplacement à la main : formulaire, sans JavaScript.
    let card = board.split("name=\"card\" value=\"").nth(1).unwrap().split('"').next().unwrap().to_string();
    let post = |route: &str, body: String| {
        let request = Request::post(route)
            .header("cookie", &cookie)
            .header("content-type", "application/x-www-form-urlencoded")
            .body(Body::from(body))
            .unwrap();
        let app = app.clone();
        async move { send(&app, request).await.0 }
    };
    let move_to = "/app/dashboard/chalet/taches/deplacer";
    assert_eq!(post(move_to, format!("csrf=x&card={card}&to=fait")).await, StatusCode::FORBIDDEN);
    assert_eq!(post(move_to, format!("csrf=c&card={card}&to=ailleurs")).await, StatusCode::NOT_FOUND);
    tool("space_create", json!({"name": "cave", "label": "Cave"})).await;
    let elsewhere = "/app/dashboard/cave/taches/deplacer";
    assert_eq!(post(elsewhere, format!("csrf=c&card={card}&to=fait")).await, StatusCode::NOT_FOUND);
    assert!(get("/app/dashboard/chalet/taches").await.1.contains("data-state=\"a_faire\"><form"));
    for to in ["en_cours", "fait", "a_faire", "en_cours"] {
        assert_eq!(post(move_to, format!("csrf=c&card={card}&to={to}")).await, StatusCode::SEE_OTHER);
        let (_, board) = get("/app/dashboard/chalet/taches").await;
        assert!(board.contains(&format!("id=\"c-{card}\" data-state=\"{to}\"")), "{to}: {board}");
    }

    // Une carte faite ne montre plus « Bloquée » ; l'étiquette revient si elle repart sans déblocage.
    tool("card_block", json!({"id": card, "reason": "attend les graines"})).await;
    for (to, blocked) in [("en_cours", true), ("fait", false), ("a_faire", true), ("fait", false), ("en_cours", true)] {
        assert_eq!(post(move_to, format!("csrf=c&card={card}&to={to}")).await, StatusCode::SEE_OTHER);
        let (_, board) = get("/app/dashboard/chalet/taches").await;
        assert!(board.contains(&format!("id=\"c-{card}\" data-state=\"{to}\"")), "{to}: {board}");
        assert_eq!(board.contains("Bloquée : attend les graines"), blocked, "{to}: {board}");
    }

    // « + Tâche » : ajout à la main, dans le coffre ou un de ses dossiers, et nulle part ailleurs.
    let add = "/app/dashboard/chalet/taches/ajouter";
    let (_, board) = get("/app/dashboard/chalet/taches").await;
    assert!(board.contains(&format!("action=\"{add}\"")) && board.contains("<option value=\"potager\">Potager</option>"), "{board}");
    assert!(board.contains("class=\"kpick\"") && board.contains("class=\"kcol on\" data-state=\"a_faire\""), "{board}");
    assert_eq!(post(add, "csrf=x&title=Scier".to_string()).await, StatusCode::FORBIDDEN);
    assert_eq!(post(add, "csrf=c&title=Scier&folder=cave".to_string()).await, StatusCode::NOT_FOUND);
    assert_eq!(post(add, "csrf=c&title=++".to_string()).await, StatusCode::BAD_REQUEST);
    assert_eq!(post("/app/dashboard/inconnu/taches/ajouter", "csrf=c&title=Scier".to_string()).await, StatusCode::NOT_FOUND);
    assert!(!get("/app/dashboard/chalet/taches").await.1.contains("Scier"));
    assert_eq!(post(add, "csrf=c&title=Scier+%3Cle%3E+bois&folder=potager".to_string()).await, StatusCode::SEE_OTHER);
    assert_eq!(post(add, "csrf=c&title=Ranger".to_string()).await, StatusCode::SEE_OTHER);
    let (_, board) = get("/app/dashboard/chalet/taches").await;
    assert!(board.contains("Scier &lt;le&gt; bois") && board.contains("Ranger"), "{board}");
    assert!(board.contains(">À faire <span>2</span></button>"), "{board}");
}
