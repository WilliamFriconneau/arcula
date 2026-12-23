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
    let (status, _, html) = get_language(f, route, cookie, None).await;
    (status, html)
}

async fn get_language(
    f: &Fixture,
    route: &str,
    cookie: &str,
    language: Option<&str>,
) -> (StatusCode, axum::http::HeaderMap, String) {
    let mut request = Request::get(route).header("cookie", cookie);
    if let Some(language) = language {
        request = request.header("accept-language", language);
    }
    let response = f
        .app
        .clone()
        .oneshot(request.body(Body::empty()).unwrap())
        .await
        .unwrap();
    let (parts, body) = response.into_parts();
    let bytes = body.collect().await.unwrap().to_bytes();
    (parts.status, parts.headers, String::from_utf8_lossy(&bytes).into_owned())
}

#[tokio::test]
async fn memory_pages_follow_the_browser_language() {
    let f = fixture();
    tool(&f, "space_create", json!({"name": "demo", "label": "Carnet fictif"})).await;
    tool(&f, "memory_write", json!({"space": "demo", "title": "Première note", "pinned": true})).await;
    for (route, english, french) in [
        ("/app", "My memory", "Ma mémoire"),
        ("/app/space/demo", "Pinned notes", "Épinglées"),
        ("/app/space/missing", "Space not found", "Espace introuvable"),
    ] {
        for (requested, lang, label, nav) in [
            (Some("de, en-GB;q=0.8, fr;q=0.5"), "en", english, "Main menu"),
            (Some("en;q=0.5, fr-CA"), "fr", french, "Menu principal"),
            (Some("en;q=0, *;q=0.8"), "fr", french, "Menu principal"),
            (Some("de"), "fr", french, "Menu principal"),
            (None, "fr", french, "Menu principal"),
        ] {
            let (status, headers, html) = get_language(&f, route, &f.admin, requested).await;
            let expected = if route.ends_with("missing") { StatusCode::NOT_FOUND } else { StatusCode::OK };
            assert_eq!(status, expected, "{route}");
            assert!(html.contains(&format!("<html lang=\"{lang}\">")), "{route} {requested:?}");
            assert!(html.contains(label) && html.contains(nav), "{route} {requested:?}");
            assert_eq!(headers["content-language"], lang);
            assert!(headers.get_all("vary").iter().any(|value| {
                value.to_str().unwrap().split(',').any(|name| name.trim().eq_ignore_ascii_case("accept-language"))
            }));
            if !route.ends_with("missing") {
                assert!(html.contains("Première note") && html.contains("Carnet fictif"));
            }
        }
    }
}

#[tokio::test]
async fn home_feed_groups_recent_live_notes_by_paris_day() {
    use arcula_core::{EventKind, NewEvent, Store};

    let f = fixture();
    tool(&f, "space_create", json!({"name": "demo", "label": "Carnet fictif"})).await;
    let mut store = Store::open(f._dir.path().join("accounts/alice/arcula.db")).unwrap();
    // Midnight in Paris is 22:00 UTC on this date (after the spring clock change).
    let midnight = 1_775_340_000;
    let note = |account: &str, id: &str, title: &str, at: i64, kind: EventKind| NewEvent {
        account: account.into(),
        space: "demo".into(),
        kind,
        at,
        actor: "fixture".into(),
        payload: json!({"note_id": id, "title": title, "body": "Texte fictif.", "tags": ["etiquette-interne"]}),
    };
    let create = |id: &str, title: &str, at| note("alice", id, title, at, EventKind::NoteCreated);
    let mut events = vec![
        create("b", "Même instant", midnight),
        create("previous", "", midnight - 1),
        create("new", "Note la plus récente", midnight + 60),
        create("a", "Même instant", midnight),
        create("removed", "Note retirée", midnight + 120),
        note("alice", "removed", "", midnight + 121, EventKind::NoteRetracted),
        note("bob", "private", "Note hors du compte", midnight + 180, EventKind::NoteCreated),
    ];
    for index in 0..296 {
        events.push(create(&format!("older-{index}"), &format!("Note ancienne {index:03}"), midnight - 2 - index));
    }
    store.append_batch(events).unwrap();

    fn ids(html: &str) -> impl Iterator<Item = &str> {
        html.split(r#"<li id="feed-note-"#).skip(1).map(|row| row.split_once('"').unwrap().0)
    }
    fn next(html: &str) -> Option<String> {
        let href = html.split_once(r#"data-feed-more href=""#)?.1.split_once('"')?.0;
        Some(href.split_once('#')?.0.to_string())
    }

    let (status, html) = get(&f, "/app", &f.admin).await;
    assert_eq!(status, StatusCode::OK);
    let feed = html.split_once(r#"<section class="note-feed""#).unwrap().1.split_once("</section>").unwrap().0;
    assert_eq!(feed.matches(r#"<h3 class="note-day" id="feed-day-"#).count(), 2);
    let mut seen: std::collections::HashSet<_> = ids(feed).map(str::to_string).collect();
    assert_eq!(seen.len(), 15);
    let mut rest = feed;
    for marker in [
        "5 avr. 2026", "Note la plus récente", "00:01", "Même instant, note 1", "Même instant, note 2",
        "4 avr. 2026", "Note sans titre", "23:59", "Note ancienne 010",
    ] {
        rest = rest.split_once(marker).unwrap_or_else(|| panic!("marqueur absent ou mal placé : {marker}")).1;
    }
    for hidden in ["Note ancienne 011", "Note hors du compte", "Note retirée"] {
        assert!(!feed.contains(hidden), "{hidden}");
    }
    assert!(feed.contains(r#"<span class="note-tag">etiquette-interne</span>"#));
    let continuation = next(feed).unwrap();
    // Insert at the head and edit the cursor note before fetching the next batch.
    store.append_batch(vec![
        create("inserted", "Nouvelle note intercalée", midnight + 180),
        note("alice", "older-10", "Note de la veille modifiée", midnight + 240, EventKind::NoteUpdated),
    ]).unwrap();
    let (_, fallback) = get(&f, &continuation, &f.admin).await;
    assert_eq!(ids(&fallback).count(), 15);
    assert!(fallback.contains("Revenir au début du fil"));
    assert!(fallback.contains("Note ancienne 011"));
    assert!(!fallback.contains("Note ancienne 010"));
    assert!(!fallback.contains("Nouvelle note intercalée"));
    let (_, other) = get(&f, &format!("{continuation}&fragment=1"), &f.member).await;
    assert_eq!(ids(&other).count(), 0);
    assert!(!other.contains("Note ancienne 011"));

    let mut batches = 1;
    let mut cursor = Some(continuation);
    while let Some(route) = cursor {
        let (status, batch) = get(&f, &format!("{route}&fragment=1"), &f.admin).await;
        assert_eq!(status, StatusCode::OK);
        assert!(batch.starts_with("<div data-feed-batch>"));
        assert!(!batch.contains("Nouvelle note intercalée"));
        assert!(!batch.contains("Note de la veille modifiée"));
        let rows: Vec<_> = ids(&batch).collect();
        assert_eq!(rows.len(), 15);
        for id in rows {
            assert!(seen.insert(id.to_string()), "doublon : {id}");
        }
        batches += 1;
        cursor = next(&batch);
    }
    assert_eq!(batches, 20);
    assert_eq!(seen.len(), 300);
    let (_, after_edit) = get(&f, "/app", &f.admin).await;
    let new_day = after_edit.split_once(r#"datetime="2026-04-05""#).unwrap().1
        .split_once(r#"datetime="2026-04-04""#).unwrap().0;
    // The feed follows creation dates: editing an older note does not lift it to the newest day.
    assert!(!new_day.contains("Note de la veille modifiée"));
    assert!(new_day.contains("Nouvelle note intercalée"));

    let (_, _, english) = get_language(&f, "/app", &f.admin, Some("en")).await;
    assert!(english.contains(r#"<time datetime="2026-04-05">5 April 2026</time>"#));
    assert_eq!(get(&f, "/app?before=1:1&fragment=1", "").await.0, StatusCode::SEE_OTHER);
}

#[tokio::test]
async fn account_settings_and_setup_follow_the_browser_language() {
    let f = fixture();
    for (route, cookie, english, french) in [
        ("/account", f.admin.as_str(), "Identity and password", "Identité et mot de passe"),
        ("/settings", f.admin.as_str(), "Server settings", "Paramètres du serveur"),
        ("/setup", f.admin.as_str(), "Choose where to store your memory.", "Choisissez où vit votre mémoire."),
        ("/", "", "Connect Scribe to your AI", "Brancher Scribe à votre IA"),
    ] {
        for (requested, lang, label) in [
            (Some("en-GB"), "en", english),
            (Some("fr-CA"), "fr", french),
            (None, "fr", french),
        ] {
            let (status, headers, html) = get_language(&f, route, cookie, requested).await;
            assert_eq!(status, StatusCode::OK, "{route}");
            assert_eq!(headers["content-language"], lang, "{route}");
            assert!(html.contains(&format!("<html lang=\"{lang}\">")), "{route}");
            assert!(html.contains(label), "{route}: {label}");
            assert!(headers.get_all("vary").iter().any(|value| {
                value.to_str().unwrap().split(',').any(|name| name.trim().eq_ignore_ascii_case("accept-language"))
            }));
            if route == "/" {
                assert!(!html.contains("<nav"), "the public page has no account navigation");
            }
        }
    }
}

/// The product is called Scribe: its former name stays only in technical identifiers (lowercase).
#[tokio::test]
async fn pages_only_use_the_current_product_name() {
    let f = fixture();
    let public = ["/", "/login", "/login/key", "/login/recovery", "/brancher", "/missing-page"];
    let private = [
        "/app", "/account", "/settings", "/setup", "/storage", "/connexions", "/providers", "/voice", "/aide",
        "/set-password", "/admin", "/regles", "/users", "/import", "/janitor", "/journal", "/app/bases", "/app/files",
        "/app/dashboards", "/app/search?q=note", "/account/2fa", "/onboarding", "/missing-page",
    ];
    let routes = public.map(|route| (route, "")).into_iter().chain(private.map(|route| (route, f.admin.as_str())));
    for (route, cookie) in routes {
        for language in ["fr", "en"] {
            let (_, _, html) = get_language(&f, route, cookie, Some(language)).await;
            assert!(!html.contains("Arcula"), "{route} ({language}) shows the former name");
        }
    }
}

#[tokio::test]
async fn login_providers_and_recovery_follow_the_browser_language() {
    let f = fixture();
    for (route, cookie, status, english, french) in [
        (
            "/login/key",
            "",
            StatusCode::OK,
            "Sign in with an API key",
            "Se connecter avec une clé API",
        ),
        (
            "/login/recovery",
            "",
            StatusCode::OK,
            "Recovery code",
            "Code de récupération",
        ),
        (
            "/set-password",
            f.admin.as_str(),
            StatusCode::OK,
            "Choose your password",
            "Choisissez votre mot de passe",
        ),
        (
            "/providers",
            f.admin.as_str(),
            StatusCode::OK,
            "Add a provider",
            "Ajouter un fournisseur",
        ),
        (
            "/providers",
            f.member.as_str(),
            StatusCode::FORBIDDEN,
            "This page is for administrators",
            "Cette page est réservée aux administrateurs",
        ),
        (
            "/missing-page",
            "",
            StatusCode::NOT_FOUND,
            "Page not found",
            "Page introuvable",
        ),
    ] {
        for (requested, lang, label) in [("en-GB", "en", english), ("fr-FR", "fr", french)] {
            let (actual, headers, html) = get_language(&f, route, cookie, Some(requested)).await;
            assert_eq!(actual, status, "{route}");
            assert_eq!(headers["content-language"], lang, "{route}");
            assert!(html.contains(&format!("<html lang=\"{lang}\">")), "{route}");
            assert!(html.contains(label), "{route}: {label}");
            assert!(headers.get_all("vary").iter().any(|value| {
                value
                    .to_str()
                    .unwrap()
                    .split(',')
                    .any(|name| name.trim().eq_ignore_ascii_case("accept-language"))
            }));
        }
    }
}

#[tokio::test]
async fn translated_form_errors_keep_their_http_status() {
    let f = fixture();
    for (route, cookie, payload, english, french) in [
        (
            "/setup",
            f.admin.as_str(),
            "csrf=c&storage=sqlcipher",
            "Confirm that the memory will be locked",
            "Il faut confirmer que la mémoire sera verrouillée",
        ),
        (
            "/setup",
            f.admin.as_str(),
            "csrf=c&storage=sqlcipher&accept=yes&passphrase=short&confirm=diff",
            "The passphrase is too short",
            "Phrase de passe trop courte",
        ),
        (
            "/login/key",
            "",
            "key=unknown",
            "Unknown or revoked key",
            "Clé inconnue ou révoquée",
        ),
        (
            "/login/recovery",
            "arcula_csrf=c",
            "csrf=c&account=unknown&code=wrong",
            "Incorrect account ID or recovery code",
            "Identifiant ou code de récupération incorrect",
        ),
        (
            "/providers/add",
            f.admin.as_str(),
            "csrf=c",
            "Enter a name, API key and model",
            "Donnez un nom, une clé et un modèle",
        ),
    ] {
        for (requested, lang, label) in [("en-GB", "en", english), ("fr-FR", "fr", french)] {
            let request = Request::post(route)
                .header("cookie", cookie)
                .header("accept-language", requested)
                .header("content-type", "application/x-www-form-urlencoded")
                .body(Body::from(payload))
                .unwrap();
            let response = f.app.clone().oneshot(request).await.unwrap();
            assert_eq!(response.status(), StatusCode::BAD_REQUEST, "{route}");
            assert_eq!(response.headers()["content-language"], lang, "{route}");
            let bytes = response.into_body().collect().await.unwrap().to_bytes();
            let html = std::str::from_utf8(&bytes).unwrap();
            assert!(html.contains(&format!("<html lang=\"{lang}\">")), "{route}");
            assert!(html.contains(label), "{route}: {label}");
        }
    }
}

#[tokio::test]
async fn search_and_journal_follow_the_browser_language() {
    let f = fixture();
    tool(&f, "space_create", json!({"name": "demo", "label": "Carnet fictif"})).await;
    tool(&f, "memory_write", json!({"space": "demo", "title": "Première note"})).await;
    // La page de recherche suit la langue du navigateur.
    for (requested, lang, label) in [
        (Some("en"), "en", "Search"),
        (Some("fr"), "fr", "Recherche"),
        (None, "fr", "Recherche"),
    ] {
        let (status, headers, html) = get_language(&f, "/app/search?q=note", &f.admin, requested).await;
        assert_eq!(status, StatusCode::OK, "{requested:?}");
        assert!(html.contains(&format!("<html lang=\"{lang}\">")), "{requested:?}");
        assert!(html.contains(label), "{requested:?}");
        assert_eq!(headers["content-language"], lang);
    }
    // La page du journal suit la langue du navigateur.
    for (requested, lang, label) in [
        (Some("en"), "en", "Journal for"),
        (Some("fr"), "fr", "Journal du"),
        (None, "fr", "Journal du"),
    ] {
        let (status, headers, html) = get_language(&f, "/journal", &f.admin, requested).await;
        assert_eq!(status, StatusCode::OK, "{requested:?}");
        assert!(html.contains(&format!("<html lang=\"{lang}\">")), "{requested:?}");
        assert!(html.contains(label), "{requested:?}");
        assert_eq!(headers["content-language"], lang);
    }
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
    assert!(!html.contains("class=\"side\""), "la colonne de gauche n'apparaît que dans les réglages");
    let (status, html) = get(&f, "/admin", &f.admin).await;
    assert_eq!(status, StatusCode::OK);
    for page in ["/users", "/import", "/storage", "/providers", "/janitor", "/settings"] {
        assert!(html.contains(&format!("href=\"{page}\"")), "{page}");
    }
    let (status, html) = get(&f, "/users", &f.admin).await;
    assert_eq!(status, StatusCode::OK);
    assert!(html.contains("class=\"side\""));
    assert!(html.contains("aria-current=\"page\"><svg"));
    assert!(html.contains("<span>Utilisateurs</span>"));
}

#[tokio::test]
async fn the_connections_page_explains_both_ways_in() {
    let f = fixture();
    let request = Request::get("/connexions").header("cookie", &f.member).header("host", "memoire.example.org");
    let response = f.app.clone().oneshot(request.body(Body::empty()).unwrap()).await.unwrap();
    assert_eq!(response.status(), StatusCode::OK);
    let html = String::from_utf8(response.into_body().collect().await.unwrap().to_bytes().to_vec()).unwrap();
    assert!(html.contains("https://memoire.example.org/mcp"));
    for assistant in ["claude", "chatgpt", "claude-code", "codex", "vscode", "autre"] {
        assert!(html.contains(&format!("data-open=\"connecter-{assistant}\"")), "line of {assistant}");
        assert!(html.contains(&format!("<dialog class=\"sheet\" id=\"connecter-{assistant}\"")), "window of {assistant}");
    }
    assert!(!html.contains("Connecté</span>"), "nothing is connected yet");
    assert!(html.contains("https://claude.ai/customize/connectors?modal=add-custom-connector&amp;connectorName=Scribe&amp;connectorUrl=https%3A%2F%2Fmemoire.example.org%2Fmcp"));
    assert!(html.contains("href=\"vscode:mcp/install?%7B"));
    assert!(html.contains("<pre data-copy>") && html.contains("createElement(\"button\")"), "every address has its copy button");
    assert!(html.contains("Clés pour vos assistants"));
    // Claude and ChatGPT cannot call a private address: the page says so instead of sending there.
    let (_, local) = get(&f, "/connexions", &f.member).await;
    assert!(local.contains("Claude se connecte depuis internet et ne peut pas joindre") && !local.contains("claude.ai/customize"));
    let anonymous = f.app.clone().oneshot(Request::get("/connexions").body(Body::empty()).unwrap()).await.unwrap();
    assert!(anonymous.status().is_redirection());
}

#[tokio::test]
async fn connected_assistants_are_shown_on_their_line_and_can_be_disconnected() {
    let f = account_fixture();
    let store = arcula_core::Store::open(&f.path).unwrap();
    let mut clients = Vec::new();
    for (name, redirect) in [
        ("Claude", "https://claude.ai/api/mcp/auth_callback"),
        ("Claude", "https://example.test/callback"),
        ("Carnet <b>", "http://127.0.0.1:4000/callback"),
    ] {
        let client = store.oauth_add_client(name, &[redirect.to_string()], None).unwrap();
        store.oauth_issue_token(&client, "bob", "read write", "access", 3600).unwrap();
        clients.push(client);
    }
    let (_, html) = page(&f, "/connexions", &f.member).await;
    assert!(html.contains("data-assistant=\"claude\" data-count=\"1\""), "the look-alike is not counted as Claude");
    assert!(html.contains("data-assistant=\"chatgpt\" data-count=\"0\""));
    assert!(html.contains("data-assistant=\"autre\" data-count=\"2\""));
    assert!(html.contains("<span class=\"badge on\">Connecté</span>") && html.contains("2 connectées"));
    assert!(html.contains("Carnet &lt;b&gt;") && !html.contains("Carnet <b>"));
    assert!(html.contains("Droits : lire, écrire"));
    // Someone else's connections stay theirs.
    let (_, other) = page(&f, "/connexions", &f.admin).await;
    assert!(!other.contains("Connecté</span>") && !other.contains("Carnet"));
    let status = post(&f, "/account/oauth/revoke", &f.member, &format!("csrf=c&client_id={}", clients[0])).await;
    assert!(status.is_redirection());
    let (_, html) = page(&f, "/connexions", &f.member).await;
    assert!(html.contains("data-assistant=\"claude\" data-count=\"0\""));
}

#[tokio::test]
async fn the_last_use_survives_the_one_hour_access_token() {
    let f = account_fixture();
    let store = arcula_core::Store::open(&f.path).unwrap();
    let client = store.oauth_add_client("Claude", &["https://claude.ai/cb".to_string()], None).unwrap();
    store.oauth_issue_token(&client, "bob", "read", "access", 3600).unwrap();
    store.oauth_issue_token(&client, "bob", "read", "refresh", 86_400).unwrap();
    let db = rusqlite::Connection::open(&f.path).unwrap();
    db.execute(
        "UPDATE oauth_tokens SET last_used_at = unixepoch() - 86400, created_at = created_at - 432000, expires_at = 1 WHERE kind = 'access'",
        [],
    )
    .unwrap();
    let (_, html) = page(&f, "/connexions", &f.member).await;
    assert!(html.contains("Connecté il y a 5 jours"), "first authorization, not last renewal");
    assert!(html.contains("Utilisé hier") && !html.contains("Pas encore utilisé"), "{html}");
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
    assert_eq!(main_of(&home).matches("<details").count(), 1, "un seul tiroir, rien ne se plie à l'intérieur");
    assert!(home.contains("Client A") && home.contains("Clients été"), "libellés affichés");
    // Toujours déplié : les sous-espaces sont imbriqués, jamais cachés.
    assert!(home.contains("<li><a href=\"/app/space/pro\"><span class=\"t\">Travail</span></a>") && home.contains("<ul><li><a href=\"/app/space/pro-clients\">"), "{home}");
    let (status, page) = get(&f, "/app/space/pro-clients-a", &f.admin).await;
    assert_eq!(status, StatusCode::OK);
    assert!(page.contains("<a href=\"/app/space/pro\" title=\"Travail\">Travail</a>"), "parents visibles");
    assert!(page.contains("aria-current=\"page\"><span class=\"t\">Client A</span>"));
    let sep = "<span class=\"sep\" aria-hidden=\"true\">›</span>";
    assert!(
        page.contains(&format!(
            "<p class=\"crumbs trail\"><a href=\"/app\">Mémoire</a>{sep}<a href=\"/app/space/pro\" title=\"Travail\">Travail</a>{sep}<a href=\"/app/space/pro-clients\" title=\"Clients été\">Clients été</a></p>"
        )),
        "{page}"
    );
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
    assert_eq!(html.matches("<li><a href=\"/app/space/").count() >= 198, true);
    assert!(html.contains("<strong>198</strong><span class=\"stat-lbl\">espaces</span>"));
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
async fn search_result_counts_follow_the_browser_language() {
    let f = fixture();
    tool(&f, "space_create", json!({"name": "demo", "label": "Carnet fictif"})).await;
    tool(&f, "memory_write", json!({"space": "demo", "title": "Boussole bleue"})).await;
    tool(&f, "memory_write", json!({"space": "demo", "title": "Boussole verte"})).await;

    for (language, query, expected) in [
        ("en-GB", "introuvable", "0 results for “introuvable”"),
        ("en-GB", "bleue", "1 result for “bleue”"),
        ("en-GB", "boussole", "2 results for “boussole”"),
        ("fr-FR", "introuvable", "0 résultat pour « introuvable »"),
        ("fr-FR", "bleue", "1 résultat pour « bleue »"),
        ("fr-FR", "boussole", "2 résultats pour « boussole »"),
    ] {
        let path = format!("/app/search?q={query}");
        let (status, _, html) = get_language(&f, &path, &f.admin, Some(language)).await;
        assert_eq!(status, StatusCode::OK, "{language}: {query}");
        let summary = format!("<p class=\"muted meta search-summary\">{expected}</p>");
        assert!(html.contains(&summary), "{language}: {query}, expected {summary}");
    }
}

#[tokio::test]
async fn texts_are_plain_and_admin_guides_stay_with_admins() {
    let f = fixture();
    let (_, aide) = get(&f, "/aide", &f.member).await;
    assert!(aide.contains("Brancher un nouvel appareil"));
    assert!(!aide.contains("Restaurer une sauvegarde"), "guide d'administration visible d'un membre");
    assert!(aide.contains("href=\"/connexions\""));
    let (_, aide) = get(&f, "/aide", &f.admin).await;
    assert!(aide.contains("Restaurer une sauvegarde"));
    let (_, compte) = get(&f, "/account", &f.member).await;
    assert!(!compte.contains("OAuth"), "jargon dans la page Compte");
    assert!(!compte.contains("Clés pour vos assistants"), "les clés ont quitté la page Compte");
    assert!(compte.contains("href=\"/connexions\""), "renvoi vers Connexions");
    let (_, connexions) = get(&f, "/connexions", &f.member).await;
    assert!(connexions.contains("Clés pour vos assistants"));
    assert!(connexions.contains("id=\"applications\"") && connexions.contains("Aucune clé active"));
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

// ---------------------------------------------------------------------------
// Page Compte, clés en clair, dates françaises
// ---------------------------------------------------------------------------

struct AccountFixture {
    app: axum::Router,
    path: std::path::PathBuf,
    admin: String,
    member: String,
    linked: String,
    key: String,
    _dir: tempfile::TempDir,
}

fn account_fixture() -> AccountFixture {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("arcula.db");
    let store = arcula_core::Store::open(&path).unwrap();
    store.create_account("alice", None).unwrap();
    store.create_account("bob", None).unwrap();
    store.create_account("carol", None).unwrap();
    store.bind_identity("sub-carol", "carol", None).unwrap();
    store.set_setting("storage", "sqlite").unwrap();
    let cookie = |account: &str| format!("arcula_session={}; arcula_csrf=c", store.create_session(account, 3600).unwrap());
    let (admin, member, linked) = (cookie("alice"), cookie("bob"), cookie("carol"));
    let key = store.create_key("alice", None).unwrap();
    AccountFixture { app: arcula_server::router_at(store, true, path.clone()), path, admin, member, linked, key, _dir: dir }
}

async fn page(f: &AccountFixture, route: &str, cookie: &str) -> (StatusCode, String) {
    let response = f.app.clone().oneshot(Request::get(route).header("cookie", cookie).body(Body::empty()).unwrap()).await.unwrap();
    let status = response.status();
    let bytes = response.into_body().collect().await.unwrap().to_bytes();
    (status, String::from_utf8_lossy(&bytes).to_string())
}

async fn post(f: &AccountFixture, route: &str, cookie: &str, body: &str) -> StatusCode {
    f.app
        .clone()
        .oneshot(
            Request::post(route)
                .header("cookie", cookie)
                .header("content-type", "application/x-www-form-urlencoded")
                .body(Body::from(body.to_string()))
                .unwrap(),
        )
        .await
        .unwrap()
        .status()
}

async fn mcp_tool(f: &AccountFixture, name: &str, arguments: Value) {
    let response = f
        .app
        .clone()
        .oneshot(
            Request::post("/mcp")
                .header("authorization", format!("Bearer {}", f.key))
                .header("content-type", "application/json")
                .body(Body::from(json!({"jsonrpc":"2.0","id":1,"method":"tools/call","params":{"name":name,"arguments":arguments}}).to_string()))
                .unwrap(),
        )
        .await
        .unwrap();
    let bytes = response.into_body().collect().await.unwrap().to_bytes();
    let value: Value = serde_json::from_slice(&bytes).unwrap();
    assert_eq!(value["result"]["isError"], false, "{name}: {value}");
}

#[tokio::test]
async fn a_loculus_account_sees_no_local_password_or_passkey_block() {
    std::env::set_var("ARCULA_LOCULUS_ACCOUNT_URL", "https://example.test/compte/");
    let f = account_fixture();
    let (_, linked) = page(&f, "/account", &f.linked).await;
    assert!(linked.contains("Connecté avec votre compte Loculus"));
    assert!(linked.contains("href=\"https://example.test/compte/\""));
    for hidden in ["Changer le mot de passe", "Ajouter une clé d'accès", "Codes de récupération", "Enregistrer l'adresse"] {
        assert!(!linked.contains(hidden), "un compte Loculus voit « {hidden} »");
    }
    let (_, linked_connexions) = page(&f, "/connexions", &f.linked).await;
    assert!(linked_connexions.contains("Clés pour vos assistants"), "les clés restent utiles");
    let (_, local) = page(&f, "/account", &f.member).await;
    assert!(!local.contains("Connecté avec votre compte Loculus"));
    for shown in ["Changer le mot de passe", "Ajouter une clé d'accès", "Codes de récupération"] {
        assert!(local.contains(shown), "{shown}");
    }
    assert!(!local.contains("Ils ne chiffrent rien"), "phrase technique retirée");
    assert!(local.contains("class=\"side\""), "colonne de navigation à gauche");
}

#[tokio::test]
async fn new_keys_are_chosen_in_plain_words() {
    let f = account_fixture();
    for (name, label, parent) in [("pro", "Travail", None), ("pro-clients", "Clients", Some("pro")), ("pro-clients-a", "Client A", Some("pro-clients")), ("foyer", "Foyer", None)] {
        let mut args = json!({"name": name, "label": label});
        if let Some(parent) = parent {
            args["parent"] = json!(parent);
        }
        mcp_tool(&f, "space_create", args).await;
    }
    let (_, html) = page(&f, "/connexions", &f.admin).await;
    for expected in ["Toute ma mémoire", "Seulement certains espaces", "Lecture seule", "Lire et écrire", "name=\"space\" value=\"pro-clients\"", "Clé d'administration"] {
        assert!(html.contains(expected), "{expected}");
    }
    assert!(!html.contains("reunions:read") && !html.contains("Portée"), "jargon retiré du formulaire");
    let (_, member) = page(&f, "/connexions", &f.member).await;
    assert!(!member.contains("Clé d'administration"), "case réservée aux administrateurs");

    let keys = || arcula_core::Store::open(&f.path).unwrap().list_keys("alice").unwrap();
    // Certains espaces, avec leurs sous-espaces.
    assert_eq!(post(&f, "/account/keys", &f.admin, "csrf=c&name=a&access=some&space=pro&subs=1&rights=rw&expiry=never").await, StatusCode::OK);
    assert_eq!(keys().last().unwrap().spaces.as_deref(), Some("pro,pro-clients,pro-clients-a"));
    // Sans les sous-espaces, en lecture seule.
    assert_eq!(post(&f, "/account/keys", &f.admin, "csrf=c&name=b&access=some&space=pro&rights=ro&expiry=never").await, StatusCode::OK);
    assert_eq!(keys().last().unwrap().spaces.as_deref(), Some("pro:read"));
    // Toute la mémoire en lecture seule : chaque espace connu, en lecture.
    assert_eq!(post(&f, "/account/keys", &f.admin, "csrf=c&name=c&access=all&rights=ro&expiry=never").await, StatusCode::OK);
    assert_eq!(keys().last().unwrap().spaces.as_deref(), Some("foyer:read,pro:read,pro-clients:read,pro-clients-a:read"));
    // Toute la mémoire, lecture et écriture : aucune limite.
    assert_eq!(post(&f, "/account/keys", &f.admin, "csrf=c&name=d&access=all&rights=rw&expiry=never").await, StatusCode::OK);
    assert_eq!(keys().last().unwrap().spaces, None);
    // Refus qui disent quoi faire.
    assert_eq!(post(&f, "/account/keys", &f.admin, "csrf=c&name=e&access=some&rights=rw&expiry=never").await, StatusCode::BAD_REQUEST);
    assert_eq!(post(&f, "/account/keys", &f.admin, "csrf=c&name=e&access=some&space=inconnu&rights=rw&expiry=never").await, StatusCode::BAD_REQUEST);
    assert_eq!(post(&f, "/account/keys", &f.member, "csrf=c&name=e&access=all&admin=yes&expiry=never").await, StatusCode::BAD_REQUEST);
    // Clé d'administration par un administrateur.
    assert_eq!(post(&f, "/account/keys", &f.admin, "csrf=c&name=f&admin=yes&expiry=never").await, StatusCode::OK);
    assert_eq!(keys().last().unwrap().scope, "admin");
    // Le tableau parle en clair.
    let (_, html) = page(&f, "/connexions", &f.admin).await;
    assert!(html.contains("Lecture seule · 1 espace") && html.contains("Administration") && html.contains("Toute la mémoire"));
}

#[tokio::test]
async fn key_end_dates_use_the_french_format_and_stay_visible() {
    let f = account_fixture();
    let (_, before) = page(&f, "/connexions", &f.member).await;
    assert!(!before.contains("class=\"key-end\""), "rien à modifier sans clé");
    assert_eq!(post(&f, "/account/keys", &f.admin, "csrf=c&name=k&access=all&rights=rw&expiry=never").await, StatusCode::OK);
    let (_, html) = page(&f, "/connexions", &f.admin).await;
    let keys = main_of(&html).split_once("class=\"key-end\"").expect("the key can be edited").1.to_owned();
    assert!(!keys.contains("<details"), "the end date is never folded away");
    assert!(html.contains("placeholder=\"jj/mm/aaaa\""));
    assert!(!html.contains("type=\"date\""));
    let key_id = arcula_core::Store::open(&f.path).unwrap().list_keys("alice").unwrap().last().unwrap().key_id.clone();
    let status = post(&f, "/account/keys/expiry", &f.admin, &format!("csrf=c&key_id={key_id}&date=31%2F12%2F2031")).await;
    assert!(status.is_redirection(), "{status}");
    // The day typed comes back as the day shown, whatever timezone this
    // machine runs in: the stored instant is the end of that Paris day.
    let stored = arcula_core::Store::open(&f.path)
        .unwrap()
        .list_keys("alice")
        .unwrap()
        .last()
        .unwrap()
        .expires_at
        .unwrap();
    assert_eq!(
        arcula_server::civil::paris_today(stored),
        arcula_server::civil::parse_date("2031-12-31").unwrap(),
        "the end date keeps the day that was typed"
    );
    let end = arcula_core::Store::open(&f.path).unwrap().list_keys("alice").unwrap().last().unwrap().expires_at;
    assert!(end.is_some_and(|at| at > 1_900_000_000), "{end:?}");
    // L'ancien format reste accepté.
    let status = post(&f, "/account/keys/expiry", &f.admin, &format!("csrf=c&key_id={key_id}&date=2032-01-31")).await;
    assert!(status.is_redirection());
    let (_, html) = page(&f, "/connexions", &f.admin).await;
    assert!(html.contains("31/01/2032"), "date affichée en français");
}

#[tokio::test]
async fn revoked_keys_fold_into_a_history_on_the_connections_page() {
    let f = account_fixture();
    assert_eq!(post(&f, "/account/keys", &f.admin, "csrf=c&name=active-key&access=all&rights=rw&expiry=never").await, StatusCode::OK);
    assert_eq!(post(&f, "/account/keys", &f.admin, "csrf=c&name=old-key&access=all&rights=rw&expiry=never").await, StatusCode::OK);
    let (_, before) = page(&f, "/connexions", &f.admin).await;
    assert!(!before.contains("Historique"), "pas d'historique sans clé révoquée");
    let keys = arcula_core::Store::open(&f.path).unwrap().list_keys("alice").unwrap();
    let old = keys.iter().find(|key| key.name == "old-key").unwrap().key_id.clone();
    let status = post(&f, "/account/keys/revoke", &f.admin, &format!("csrf=c&key_id={old}")).await;
    assert!(status.is_redirection());
    let (_, after) = page(&f, "/connexions", &f.admin).await;
    let history = after.find("id=\"historique-cles\"").expect("historique présent");
    assert!(after[history..].contains("old-key") && after[history..].contains("révoquée"));
    assert!(!after[..history].contains("old-key"), "une clé révoquée ne reste pas dans la liste active");
    assert!(after[..history].contains("active-key"));
    assert!(after.contains("1 clé révoquée ou expirée"));
    let (_, account) = page(&f, "/account", &f.admin).await;
    assert!(!account.contains("old-key") && !account.contains("active-key"), "plus de clés sur la page Compte");
}

#[tokio::test]
async fn every_space_shows_in_the_tree_even_with_a_parent_cycle_and_deep_chains() {
    let f = fixture();
    tool(&f, "space_create", json!({"name": "racine"})).await;
    let mut parent = "racine".to_string();
    for level in 0..20 {
        let name = format!("niveau-{level}");
        tool(&f, "space_create", json!({"name": name, "parent": parent})).await;
        parent = name;
    }
    tool(&f, "space_create", json!({"name": "boucle-a"})).await;
    tool(&f, "space_create", json!({"name": "boucle-b", "parent": "boucle-a"})).await;
    // The tools refuse a loop now; journals written before may hold one.
    arcula_core::Store::open(f._dir.path().join("accounts/alice/arcula.db"))
        .unwrap()
        .append_batch(vec![arcula_core::NewEvent {
            account: "alice".to_string(),
            space: "boucle-a".to_string(),
            kind: arcula_core::EventKind::SpaceLabeled,
            at: arcula_core::now(),
            actor: "test".to_string(),
            payload: json!({"label": null, "parent": "boucle-b"}),
        }])
        .unwrap();
    let (_, html) = get(&f, "/app", &f.admin).await;
    for name in std::iter::once("racine".to_string()).chain((0..20).map(|l| format!("niveau-{l}"))).chain(["boucle-a".to_string(), "boucle-b".to_string()]) {
        assert!(html.contains(&format!("href=\"/app/space/{name}\"")), "{name} absent de l'arbre");
    }
    assert_eq!(main_of(&html).matches("<details").count(), 1, "un seul tiroir");
    assert!(!html.contains("▸"));
}

/// The page without its header: the account bubble in the header is a `<details>` menu.
fn main_of(html: &str) -> &str {
    html.find("<main").map_or(html, |i| &html[i..])
}

#[tokio::test]
async fn the_pages_that_were_stuck_follow_the_browser_language() {
    let f = fixture();
    // Tables, dashboards, connections and transcription used to be frozen in
    // French whatever the browser asked; the memory pages were the only ones
    // to follow the language.
    for (route, english, french) in [
        (
            "/app/bases",
            ["Tables", "No tables yet", "see Connections to connect one"],
            ["Tables", "Aucune base pour l'instant", "voir Connexions pour le brancher"],
        ),
        (
            "/app/dashboards",
            ["Dashboards", "No dashboards yet", "They are created from your assistant"],
            ["Tableaux", "Aucun tableau de bord", "Ils se créent depuis votre assistant"],
        ),
        (
            "/connexions",
            [
                "Connections",
                "Connect an assistant so it reads and writes in your memory",
                "Keys for your assistants",
            ],
            [
                "Connexions",
                "Connectez un assistant pour qu'il lise et écrive dans votre mémoire",
                "Clés pour vos assistants",
            ],
        ),
        (
            "/voice",
            ["Transcription", "Keep the audio after transcription", "words separated by commas"],
            [
                "Transcription",
                "Garder l'audio après transcription",
                "mots séparés par des virgules",
            ],
        ),
    ] {
        for (requested, lang, markers) in [
            (Some("de, en-GB;q=0.8, fr;q=0.5"), "en", english),
            (Some("en;q=0.5, fr-CA"), "fr", french),
            (None, "fr", french),
        ] {
            let (status, headers, html) = get_language(&f, route, &f.admin, requested).await;
            assert_eq!(status, StatusCode::OK, "{route} {requested:?}");
            assert!(html.contains(&format!("<html lang=\"{lang}\">")), "{route} {requested:?}");
            for marker in markers {
                assert!(html.contains(marker), "{route} {requested:?} lacks {marker}");
            }
            assert_eq!(headers["content-language"], lang, "{route} {requested:?}");
            assert!(headers.get_all("vary").iter().any(|value| {
                value.to_str().unwrap().split(',').any(|name| name.trim().eq_ignore_ascii_case("accept-language"))
            }), "{route} {requested:?}");
        }
    }
}

#[tokio::test]
async fn the_voice_page_writes_french_with_its_accents() {
    let f = fixture();
    let (status, _, html) = get_language(&f, "/voice", &f.admin, Some("fr-CA")).await;
    assert_eq!(status, StatusCode::OK);
    for accentued in [
        "Chaque dépôt d'audio devient une note markdown horodatée",
        "L'audio est supprimé après transcription",
        "Modèle distant",
        "Vocabulaire personnel (mots séparés par des virgules)",
        "Garder l'audio après transcription",
    ] {
        assert!(html.contains(accentued), "il manque : {accentued}");
    }
    for stripped in ["Modele distant", "mots separes par des virgules", "Garder l audio apres"] {
        assert!(!html.contains(stripped), "le texte sans accents reste : {stripped}");
    }
}
