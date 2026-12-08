// SPDX-License-Identifier: AGPL-3.0-only
//! Navigation selon le rôle, pages Connexions et Administration, arbre des espaces.

use axum::body::Body;
use axum::http::{Request, StatusCode};
use http_body_util::BodyExt;
use serde_json::{json, Value};
use tower::ServiceExt;

struct Fixture {
    app: axum::Router,
    admin: String,
    member: String,
    key: String,
    _dir: tempfile::TempDir,
}

fn fixture() -> Fixture {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("arcula.db");
    let store = arcula_core::Store::open(&path).unwrap();
    store.create_account("alice", None).unwrap();
    store.create_account("bob", None).unwrap();
    store.set_setting("storage", "sqlite").unwrap();
    let admin = format!("arcula_session={}; arcula_csrf=c", store.create_session("alice", 3600).unwrap());
    let member = format!("arcula_session={}; arcula_csrf=c", store.create_session("bob", 3600).unwrap());
    let key = store.create_key("alice", None).unwrap();
    Fixture { app: arcula_server::router_at(store, true, path), admin, member, key, _dir: dir }
}

async fn get(f: &Fixture, route: &str, cookie: &str) -> (StatusCode, String) {
    let response = f
        .app
        .clone()
        .oneshot(Request::get(route).header("cookie", cookie).body(Body::empty()).unwrap())
        .await
        .unwrap();
    let status = response.status();
    let bytes = response.into_body().collect().await.unwrap().to_bytes();
    (status, String::from_utf8_lossy(&bytes).to_string())
}

async fn tool(f: &Fixture, name: &str, arguments: Value) {
    let response = f
        .app
        .clone()
        .oneshot(
            Request::post("/mcp")
                .header("authorization", format!("Bearer {}", f.key))
                .header("content-type", "application/json")
                .body(Body::from(
                    json!({"jsonrpc":"2.0","id":1,"method":"tools/call","params":{"name":name,"arguments":arguments}}).to_string(),
                ))
                .unwrap(),
        )
        .await
        .unwrap();
    let bytes = response.into_body().collect().await.unwrap().to_bytes();
    let value: Value = serde_json::from_slice(&bytes).unwrap();
    assert_eq!(value["result"]["isError"], false, "{name}: {value}");
}

#[tokio::test]
async fn a_member_never_sees_administration_in_the_menu() {
    let f = fixture();
    let (status, html) = get(&f, "/app", &f.member).await;
    assert_eq!(status, StatusCode::OK);
    for expected in ["href=\"/app\"", "href=\"/app/dashboards\"", "href=\"/connexions\"", "href=\"/account\""] {
        assert!(html.contains(expected), "{expected}");
    }
    for hidden in ["href=\"/admin\"", "href=\"/settings\"", "href=\"/storage\"", "href=\"/users\"", "href=\"/import\""] {
        assert!(!html.contains(hidden), "un membre voit {hidden}");
    }
    assert!(!html.contains("Administration"));
    // Les pages réservées répondent par un refus qui dit quoi faire.
    for route in ["/admin", "/settings", "/storage", "/users", "/import", "/providers", "/janitor"] {
        let (status, html) = get(&f, route, &f.member).await;
        assert_eq!(status, StatusCode::FORBIDDEN, "{route}");
        assert!(html.contains("réservée aux administrateurs"), "{route}");
        assert!(html.contains("href=\"/app\""), "{route}");
    }
}

#[tokio::test]
async fn an_admin_gets_the_administration_section_and_its_sub_menu() {
    let f = fixture();
    let (_, html) = get(&f, "/app", &f.admin).await;
    assert!(html.contains("href=\"/admin\""));
    assert!(!html.contains("class=\"subtabs\""), "le sous-menu n'apparaît que dans l'administration");
    let (status, html) = get(&f, "/admin", &f.admin).await;
    assert_eq!(status, StatusCode::OK);
    for page in ["/users", "/import", "/storage", "/providers", "/janitor", "/settings"] {
        assert!(html.contains(&format!("href=\"{page}\"")), "{page}");
    }
    let (status, html) = get(&f, "/users", &f.admin).await;
    assert_eq!(status, StatusCode::OK);
    assert!(html.contains("class=\"subtabs\""));
    assert!(html.contains("aria-current=\"page\">Utilisateurs"));
}

#[tokio::test]
async fn the_connections_page_explains_both_ways_in() {
    let f = fixture();
    let (status, html) = get(&f, "/connexions", &f.member).await;
    assert_eq!(status, StatusCode::OK);
    assert!(html.contains("/mcp"));
    assert!(html.contains("Connexion par autorisation"));
    assert!(html.contains("Connexion par clé"));
    let anonymous = f.app.clone().oneshot(Request::get("/connexions").body(Body::empty()).unwrap()).await.unwrap();
    assert!(anonymous.status().is_redirection());
}

#[tokio::test]
async fn the_space_tree_nests_opens_the_current_branch_and_encodes_names() {
    let f = fixture();
    tool(&f, "space_create", json!({"name": "pro", "label": "Travail"})).await;
    tool(&f, "space_create", json!({"name": "pro-clients", "label": "Clients été", "parent": "pro"})).await;
    tool(&f, "space_create", json!({"name": "pro-clients-a", "label": "Client A", "parent": "pro-clients"})).await;
    tool(&f, "space_create", json!({"name": "maison", "label": "Foyer"})).await;
    tool(&f, "remember", json!({"space": "pro-clients-a", "text": "Compte rendu\n\nTexte fictif."})).await;
    let (_, home) = get(&f, "/app", &f.admin).await;
    assert!(home.contains("<details"), "arbre repliable");
    assert!(home.contains("Client A") && home.contains("Clients été"), "libellés affichés");
    // Sur l'accueil, aucune branche n'est dépliée.
    assert!(!home.contains("<details open><summary><a href=\"/app/space/pro\""));
    let (status, page) = get(&f, "/app/space/pro-clients-a", &f.admin).await;
    assert_eq!(status, StatusCode::OK);
    assert!(page.contains("<details open><summary><a href=\"/app/space/pro\""), "parents dépliés");
    assert!(page.contains("aria-current=\"page\">Client A"));
    assert!(page.contains("Mémoire</a> › <a href=\"/app/space/pro\">Travail</a> › <a href=\"/app/space/pro-clients\">Clients été</a>"), "{page}");
    assert!(page.contains("Compte rendu"));
    // Un espace sans note dit quoi faire.
    let (_, empty) = get(&f, "/app/space/maison", &f.admin).await;
    assert!(empty.contains("Aucune note dans cet espace"));
}

#[tokio::test]
async fn hundreds_of_nested_spaces_still_render() {
    let f = fixture();
    for top in 0..6 {
        tool(&f, "space_create", json!({"name": format!("t{top}"), "label": format!("Thème {top}")})).await;
        for mid in 0..8 {
            let name = format!("t{top}-m{mid}");
            tool(&f, "space_create", json!({"name": name, "label": format!("Dossier {top}.{mid}"), "parent": format!("t{top}")})).await;
            for leaf in 0..3 {
                tool(&f, "space_create", json!({"name": format!("{name}-f{leaf}"), "label": format!("Fiche {leaf}"), "parent": name})).await;
            }
        }
    }
    let (status, html) = get(&f, "/app", &f.admin).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(html.matches("<li>").count() + html.matches("<li><details").count() >= 198, true);
    assert!(html.contains("<strong>198</strong>espaces"));
}

#[tokio::test]
async fn the_header_search_keeps_the_query_and_empty_states_say_what_to_do() {
    let f = fixture();
    let (_, html) = get(&f, "/app/search?q=%22%3Cb%3E", &f.admin).await;
    assert!(html.contains("value=\"&quot;&lt;b&gt;\""), "{html}");
    assert!(!html.contains("value=\"\"<b>"));
    let (_, html) = get(&f, "/app/search?q=introuvable", &f.admin).await;
    assert!(html.contains("Aucune note ne correspond"));
    let (_, home) = get(&f, "/app", &f.admin).await;
    assert!(home.contains("Votre mémoire est vide"));
    assert!(home.contains("href=\"/connexions\""));
}

#[tokio::test]
async fn texts_are_plain_and_admin_guides_stay_with_admins() {
    let f = fixture();
    let (_, aide) = get(&f, "/aide", &f.member).await;
    assert!(aide.contains("Brancher un nouvel appareil"));
    assert!(!aide.contains("Restauration d'une sauvegarde"), "guide d'administration visible d'un membre");
    assert!(aide.contains("href=\"/connexions\""));
    let (_, aide) = get(&f, "/aide", &f.admin).await;
    assert!(aide.contains("Restauration d'une sauvegarde"));
    let (_, compte) = get(&f, "/account", &f.member).await;
    assert!(!compte.contains("OAuth"), "jargon dans la page Compte");
    assert!(compte.contains("Clés API pour vos assistants"));
    assert!(compte.contains("Pour en ajouter une, ouvrez Connexions"));
    assert!(compte.contains("class=\"danger small\"") || compte.contains("Aucune clé"), "boutons de retrait");
    let (_, tableaux) = get(&f, "/app/dashboards", &f.member).await;
    assert!(tableaux.contains("Aucun tableau de bord pour l'instant"));
    let (_, janitor) = get(&f, "/janitor", &f.admin).await;
    assert!(janitor.contains("<h1>Ménage</h1>") && !janitor.contains("Janitor"));
}

#[tokio::test]
async fn public_pages_have_a_brand_header_and_no_menu() {
    let f = fixture();
    let (_, home) = get(&f, "/", "").await;
    assert!(home.contains("class=\"brand\""));
    assert!(!home.contains("nav class=\"tabs\""));
}
