// SPDX-License-Identifier: AGPL-3.0-only
//! Page d'un espace et lecture d'une note : compteurs cohérents entre l'en-tête et les
//! onglets, titre jamais répété en tête du texte ni des extraits, en-tête de la liste des
//! espaces opaque sur bureau. Données inventées.

use axum::body::Body;
use axum::http::{Request, StatusCode};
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

async fn get(f: &Fixture, route: &str) -> (StatusCode, String) {
    let response = f
        .app
        .clone()
        .oneshot(Request::get(route).header("cookie", &f.cookie).body(Body::empty()).unwrap())
        .await
        .unwrap();
    let status = response.status();
    let bytes = response.into_body().collect().await.unwrap().to_bytes();
    (status, String::from_utf8_lossy(&bytes).into_owned())
}

async fn tool(f: &Fixture, name: &str, arguments: Value) -> Value {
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
    serde_json::from_str(value["result"]["content"][0]["text"].as_str().unwrap()).unwrap_or(Value::Null)
}

fn note_id(written: &Value) -> String {
    written["note"]["id"].as_str().or(written["id"].as_str()).expect("note id").to_string()
}

/// The page without its header and tree.
fn main_of(html: &str) -> &str {
    html.find("<section class=\"mem-main\">").map_or(html, |i| &html[i..])
}

/// Number before « notes actives » / « note active » in the header line.
fn header_count(html: &str) -> usize {
    let meta = main_of(html);
    let start = meta.find("<p class=\"muted meta\">").expect("header line") + "<p class=\"muted meta\">".len();
    meta[start..].split(' ').next().unwrap().parse().unwrap()
}

/// Tab label → count, in the order of the tabs.
fn tab_counts(html: &str) -> Vec<(String, usize)> {
    let main = main_of(html);
    let start = main.find("<div class=\"chips row filters\">").expect("tabs");
    let end = start + main[start..].find("</div>").unwrap();
    main[start..end]
        .split("<a class=\"chip\"")
        .skip(1)
        .map(|chip| {
            let text = &chip[chip.find('>').unwrap() + 1..chip.find("</a>").unwrap()];
            let (label, count) = text.rsplit_once(' ').expect("label and count");
            (label.to_string(), count.parse().expect("count"))
        })
        .collect()
}

#[tokio::test]
async fn header_and_tabs_count_the_same_live_notes() {
    let f = fixture();
    tool(&f, "space_create", json!({"name": "chantier", "label": "Chantier fictif"})).await;
    let mut kept = Vec::new();
    for i in 1..=6 {
        kept.push(note_id(&tool(&f, "memory_write", json!({"space": "chantier", "title": format!("Note {i}"), "body": format!("Texte inventé {i}.")})).await));
    }
    // Two notes replaced by a newer version, one retracted: none of them is live any more.
    for old in &kept[..2] {
        tool(&f, "memory_write", json!({"space": "chantier", "title": "Version nouvelle", "body": "Texte revu.", "replaces": old})).await;
    }
    tool(&f, "memory_retract", json!({"space": "chantier", "note_id": kept[2]})).await;
    let todo = note_id(&tool(&f, "memory_write", json!({"space": "chantier", "title": "Todo", "body": "# Todo\n\n- point inventé", "tags": ["todo"], "pinned": true})).await);
    tool(&f, "memory_write", json!({"space": "chantier", "title": "Todo", "body": "# Todo\n\n- point revu", "tags": ["todo"], "pinned": true, "replaces": todo})).await;
    tool(&f, "memory_write", json!({"space": "chantier", "title": "Consigne", "body": "Règle inventée.", "tags": ["instructions"]})).await;

    let (status, html) = get(&f, "/app/space/chantier").await;
    assert_eq!(status, StatusCode::OK);
    // Live: 3 first notes left + 2 new versions + 1 todo + 1 instruction.
    let live = 7;
    assert_eq!(header_count(&html), live, "{}", main_of(&html));
    let tabs = tab_counts(&html);
    assert_eq!(tabs[0], ("Tout".to_string(), live), "{tabs:?}");
    assert_eq!(tabs.iter().skip(1).map(|(_, n)| n).sum::<usize>(), live, "les onglets par type font le total : {tabs:?}");
    assert_eq!(tabs[1], ("Notes".to_string(), 5), "{tabs:?}");
    assert_eq!(tabs[2], ("À faire".to_string(), 1), "{tabs:?}");
    assert_eq!(tabs[3], ("Instructions".to_string(), 1), "{tabs:?}");
    // The tree badge counts the same notes.
    assert!(html.contains(&format!("<span class=\"t\">Chantier fictif</span></a><span class=\"count\">{live}</span>")), "badge de l'arbre");
    // Each tab lists as many notes as it announces (pinned notes sit in their own block).
    let (_, notes) = get(&f, "/app/space/chantier?type=note").await;
    assert_eq!(main_of(&notes).matches("<li><a href=\"/app/note/chantier/").count(), 5);
}

#[tokio::test]
async fn a_title_is_never_repeated_at_the_start_of_the_text_or_of_an_excerpt() {
    let f = fixture();
    tool(&f, "space_create", json!({"name": "carnet", "label": "Carnet fictif"})).await;
    let heading = note_id(&tool(&f, "memory_write", json!({"space": "carnet", "title": "Note de veille", "body": "# Note de veille\n\nPremier paragraphe inventé.", "pinned": true})).await);
    let plain = note_id(&tool(&f, "memory_write", json!({"space": "carnet", "title": "Liste de courses", "body": "Liste de courses\nPain, lait, pommes inventés."})).await);
    // Automatic title: the first 80 characters of a longer first line.
    let line = "Relevé fictif des mesures du laboratoire pour le mois de janvier avec entrées et sorties détaillées, bilan final positif";
    let auto: String = line.chars().take(80).collect();
    let long = note_id(&tool(&f, "memory_write", json!({"space": "carnet", "title": auto, "body": format!("{line}\n\nSuite inventée.")})).await);
    let other = note_id(&tool(&f, "memory_write", json!({"space": "carnet", "title": "Idée", "body": "Un texte qui ne commence pas par son titre."})).await);

    for (id, title, starts) in [
        (&heading, "Note de veille", "<p>Premier paragraphe inventé.</p>"),
        (&plain, "Liste de courses", "<p>Pain, lait, pommes inventés.</p>"),
        (&other, "Idée", "<p>Un texte qui ne commence pas par son titre.</p>"),
    ] {
        let (status, page) = get(&f, &format!("/app/note/carnet/{id}")).await;
        assert_eq!(status, StatusCode::OK);
        assert!(page.contains(&format!("<h1>{title}</h1>")), "{title}");
        assert!(page.contains(&format!("<div class=\"note md\">{starts}")), "{title} : {}", main_of(&page));
    }
    // The cut title keeps the start of the line; the text goes on where it stops.
    let (_, page) = get(&f, &format!("/app/note/carnet/{long}")).await;
    let main = main_of(&page);
    let h1 = &main[main.find("<h1>").unwrap() + 4..main.find("</h1>").unwrap()];
    assert!(h1.ends_with('…'), "{h1}");
    let stem = h1.trim_end_matches('…');
    let body = &main[main.find("<div class=\"note md\">").unwrap()..];
    let body = &body[..body.find("</div>").unwrap()];
    assert!(!body.contains(stem), "titre répété : {body}");
    let rest = &line[stem.len()..].trim_start();
    assert!(body.starts_with(&format!("<div class=\"note md\"><p>…{rest}</p>")), "{body}");
    assert!(body.contains("Suite inventée."));

    // Excerpts: pinned block of the space and search results.
    let (_, space) = get(&f, "/app/space/carnet").await;
    assert!(space.contains("<span class=\"excerpt\">Premier paragraphe inventé.</span>"), "{}", main_of(&space));
    let (_, search) = get(&f, "/app/search?q=fictif").await;
    assert!(search.contains(&format!("<span class=\"excerpt\">…{rest} Suite inventée.")), "{}", main_of(&search));
    let (_, search) = get(&f, "/app/search?q=courses").await;
    assert!(search.contains("<span class=\"excerpt\">Pain, lait, pommes inventés.</span>"), "{}", main_of(&search));
}

#[tokio::test]
async fn the_spaces_header_is_opaque_and_the_list_stops_on_whole_rows() {
    let f = fixture();
    let (_, html) = get(&f, "/app").await;
    assert!(html.contains(".tree-title { position: sticky; top: 0; z-index: 1; background: var(--surface); }"));
    assert!(html.contains("scroll-snap-type: y mandatory"));
    assert!(html.contains(".tree li > a { scroll-snap-align: start; }"));
}
