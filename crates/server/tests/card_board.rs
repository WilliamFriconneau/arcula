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

#[tokio::test]
async fn a_card_opens_to_read_and_write_its_result_and_comments() {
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
            value["result"]["content"][0]["text"].as_str().unwrap().to_string()
        }
    };
    let get = |route: String| {
        let request = Request::get(route).header("cookie", &cookie).body(Body::empty()).unwrap();
        let app = app.clone();
        async move { send(&app, request).await }
    };
    let post = |route: String, body: String| {
        let request = Request::post(route)
            .header("cookie", &cookie)
            .header("content-type", "application/x-www-form-urlencoded")
            .body(Body::from(body))
            .unwrap();
        let app = app.clone();
        async move { send(&app, request).await.0 }
    };

    tool("space_create", json!({"name": "chalet", "label": "Chalet"})).await;
    tool("space_create", json!({"name": "cave", "label": "Cave"})).await;
    tool("card_add", json!({"space": "chalet", "title": "Poser <l'évier>", "body": "Plan : https://exemple.org/plan"})).await;
    let (_, board) = get("/app/dashboard/chalet/taches".into()).await;
    let card = board.split("name=\"card\" value=\"").nth(1).unwrap().split('"').next().unwrap().to_string();
    let at = format!("/app/dashboard/chalet/taches/carte/{card}");
    assert!(board.contains(&format!("href=\"{at}\"")), "{board}");

    let (status, page) = get(at.clone()).await;
    assert_eq!(status, StatusCode::OK, "{page}");
    for wanted in ["Poser &lt;l'évier&gt;", "href=\"https://exemple.org/plan\"", "À faire", "Résultat", "Commentaires"] {
        assert!(page.contains(wanted), "{wanted}: {page}");
    }
    // Une carte d'un autre coffre ou inconnue n'est pas lisible par cette adresse.
    assert_eq!(get(format!("/app/dashboard/cave/taches/carte/{card}")).await.0, StatusCode::NOT_FOUND);
    assert_eq!(get("/app/dashboard/chalet/taches/carte/inconnue".into()).await.0, StatusCode::NOT_FOUND);

    for (route, status) in [("commenter", "commentaire"), ("resultat", "resultat")] {
        let to = format!("{at}/{route}");
        assert_eq!(post(to.clone(), "csrf=x&text=non".into()).await, StatusCode::FORBIDDEN);
        assert_eq!(post(to.clone(), "csrf=c&text=++".into()).await, StatusCode::BAD_REQUEST);
        assert_eq!(post(to.clone(), format!("csrf=c&text={}", "a".repeat(17_000))).await, StatusCode::BAD_REQUEST);
        let elsewhere = format!("/app/dashboard/cave/taches/carte/{card}/{route}");
        assert_eq!(post(elsewhere, "csrf=c&text=non".into()).await, StatusCode::NOT_FOUND);
        assert_eq!(post(to, "csrf=c&text=Joint+%3Cpos%C3%A9%3E%0D%0Aet+v%C3%A9rifi%C3%A9".into()).await, StatusCode::SEE_OTHER);
        assert!(get(format!("{at}?dit={status}")).await.1.contains("role=\"status\""));
    }
    let (_, page) = get(at.clone()).await;
    assert_eq!(page.matches("Joint &lt;posé&gt;\net vérifié").count(), 3, "{page}");
    assert!(!page.contains("non</p>") && page.contains("Modifier le résultat"), "{page}");
    let (_, board) = get("/app/dashboard/chalet/taches".into()).await;
    assert!(board.contains("Résultat · 1 commentaire"), "{board}");

    // Les agents relisent ce que la personne a écrit ; le même résultat renvoyé ne s'ajoute pas.
    let read = tool("card_read", json!({"id": card})).await;
    assert!(read.contains("Joint <posé>\\net vérifié"), "{read}");
    assert_eq!(post(format!("{at}/resultat"), "csrf=c&text=Joint+%3Cpos%C3%A9%3E%0D%0Aet+v%C3%A9rifi%C3%A9".into()).await, StatusCode::SEE_OTHER);
    let read: Value = serde_json::from_str(&tool("card_read", json!({"id": card})).await).unwrap();
    let results = read["history"].as_array().unwrap().iter().filter(|entry| entry["action"] == "result").count();
    assert_eq!(results, 1, "{read}");
}

#[tokio::test]
async fn folder_chips_filter_the_board_and_stay_after_a_gesture() {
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
        async move { send(&app, request).await.1 }
    };

    tool("space_create", json!({"name": "chalet", "label": "Chalet"})).await;
    tool("card_add", json!({"space": "chalet", "title": "Ramoner"})).await;
    let alone = get("/app/dashboard/chalet/taches").await;
    assert!(!alone.contains("kfolders\" aria"), "{alone}");

    tool("space_create", json!({"name": "potager", "label": "Potager", "parent": "chalet"})).await;
    tool("card_add", json!({"space": "potager", "title": "Semer"})).await;
    let all = get("/app/dashboard/chalet/taches").await;
    for wanted in ["kfolders", "Sans dossier", "?dossier=potager", "Ramoner", "Semer"] {
        assert!(all.contains(wanted), "{wanted}: {all}");
    }
    let potager = get("/app/dashboard/chalet/taches?dossier=potager").await;
    assert!(potager.contains("Semer") && !potager.contains("Ramoner"), "{potager}");
    assert!(potager.contains("taches/deplacer?dossier=potager") && potager.contains("taches/ajouter?dossier=potager"), "{potager}");
    assert!(potager.contains("value=\"potager\" selected"), "{potager}");
    let none = get("/app/dashboard/chalet/taches?dossier=chalet").await;
    assert!(none.contains("Ramoner") && !none.contains("Semer"), "{none}");
    let unknown = get("/app/dashboard/chalet/taches?dossier=ailleurs").await;
    assert!(unknown.contains("Ramoner") && unknown.contains("Semer"), "{unknown}");

    // Le déplacement garde le filtre ; l'ajout le fait suivre le dossier choisi.
    let card = potager.split("name=\"card\" value=\"").nth(1).unwrap().split('"').next().unwrap().to_string();
    for (route, body, kept) in [
        ("/app/dashboard/chalet/taches/deplacer?dossier=potager", format!("csrf=c&card={card}&to=fait"), "&dossier=potager#"),
        ("/app/dashboard/chalet/taches/ajouter?dossier=potager", "csrf=c&title=Bois&folder=chalet".to_string(), "&dossier=chalet#"),
    ] {
        let request = Request::post(route)
            .header("cookie", &cookie)
            .header("content-type", "application/x-www-form-urlencoded")
            .body(Body::from(body))
            .unwrap();
        let response = app.clone().oneshot(request).await.unwrap();
        let location = response.headers()["location"].to_str().unwrap().to_string();
        assert!(location.contains(kept), "{location}");
    }
}

/// Une tâche qui revient : cochée sur le tableau, la suivante apparaît le même jour, avec la
/// même consigne, une échéance avancée et la pastille qui explique pourquoi elle revient.
#[tokio::test]
async fn a_weekly_card_done_on_the_board_comes_back_next_week() {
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
        async move { send(&app, request).await.1 }
    };
    let post = |route: &'static str, body: String| {
        let request = Request::post(route)
            .header("cookie", &cookie)
            .header("content-type", "application/x-www-form-urlencoded")
            .body(Body::from(body))
            .unwrap();
        let app = app.clone();
        async move { send(&app, request).await.0 }
    };

    tool("space_create", json!({"name": "chalet", "label": "Chalet"})).await;
    tool("card_add", json!({"space": "chalet", "title": "Sortir les poubelles", "due": "2026-12-28", "repeat": "week"})).await;
    let board = get("/app/dashboard/chalet/taches").await;
    assert!(board.contains("Chaque semaine"), "la pastille : {board}");
    let card = board.split("name=\"card\" value=\"").nth(1).unwrap().split('"').next().unwrap().to_string();
    assert_eq!(post("/app/dashboard/chalet/taches/deplacer", format!("csrf=c&card={card}&to=fait")).await, StatusCode::SEE_OTHER);
    let board = get("/app/dashboard/chalet/taches").await;
    // Deux cartes sur le tableau : celle qui vient d'être faite, et la suivante qui attend.
    assert_eq!(board.matches("class=\"kcard\"").count(), 2, "deux cartes");
    assert_eq!(board.matches("Chaque semaine").count(), 2, "une pastille par carte");
    assert!(board.contains("data-state=\"a_faire\""), "la suivante attend : {board}");
}
