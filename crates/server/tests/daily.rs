// SPDX-License-Identifier: AGPL-3.0-only
//! La page du jour : routage, idempotence, confidentialité.
#[path = "common/scratch.rs"]
mod scratch;
use std::net::SocketAddr;

use axum::body::Body;
use axum::extract::connect_info::ConnectInfo;
use axum::http::Request;
use http_body_util::BodyExt;
use serde_json::{json, Value};
use tower::ServiceExt;

struct Fixture {
    dir: std::path::PathBuf,
    app: axum::Router,
    admin: String,
}

async fn call(app: &axum::Router, key: &str, name: &str, args: Value) -> Result<Value, Value> {
    let response = app
        .clone()
        .oneshot(
            Request::post("/mcp")
                .header("authorization", format!("Bearer {key}"))
                .header("content-type", "application/json")
                .body(Body::from(
                    json!({ "jsonrpc": "2.0", "id": 1, "method": "tools/call",
                            "params": { "name": name, "arguments": args } })
                    .to_string(),
                ))
                .unwrap(),
        )
        .await
        .unwrap();
    let bytes = response.into_body().collect().await.unwrap().to_bytes();
    let value: Value = serde_json::from_slice(&bytes).unwrap();
    let text: Value =
        serde_json::from_str(value["result"]["content"][0]["text"].as_str().unwrap_or_else(|| panic!("{name}: {value}"))).unwrap();
    if value["result"]["isError"] == true {
        Err(text)
    } else {
        Ok(text)
    }
}

async fn fixture() -> Fixture {
    let (dir, guard) = scratch::scratch();
    let path = dir.join("arcula.db");
    let store = arcula_core::Store::open(&path).unwrap();
    store.create_account("alice", None).unwrap();
    let (admin, _) = store.create_key_full("alice", "poste", "admin", None, None).unwrap();
    let app = scratch::keep(arcula_server::router_at(store, false, path), guard)
        .layer(axum::Extension(ConnectInfo(SocketAddr::from(([127, 0, 0, 1], 4242)))));
    for space in ["docs", "autre"] {
        call(&app, &admin, "space_create", json!({ "name": space })).await.unwrap();
    }
    Fixture { dir, app, admin }
}

impl Fixture {
    fn key(&self, spaces: &str) -> String {
        let meta = arcula_core::Store::open(self.dir.join("arcula.db")).unwrap();
        meta.create_key_full("alice", "limitee", "memory", None, Some(spaces)).unwrap().0
    }
    async fn admin(&self, name: &str, args: Value) -> Result<Value, Value> {
        call(&self.app, &self.admin, name, args).await
    }
    /// The live notes of a space, as (text, tags, links, source).
    /// A session of alice and the web form that saves a whole page.
    async fn save_text(&self, date: &str, text: &str) -> axum::http::StatusCode {
        let meta = arcula_core::Store::open(self.dir.join("arcula.db")).unwrap();
        let cookie = format!("arcula_session={}; arcula_csrf=c", meta.create_session("alice", 3600).unwrap());
        let body = format!("csrf=c&date={date}&text={}", urlencode(text));
        let response = self
            .app
            .clone()
            .oneshot(
                Request::post("/journal")
                    .header("cookie", cookie)
                    .header("content-type", "application/x-www-form-urlencoded")
                    .body(Body::from(body))
                    .unwrap(),
            )
            .await
            .unwrap();
        response.status()
    }
    /// (number of notes, highest journal position): moves when anything is written.
    fn stamp(&self) -> (usize, i64) {
        let memory = arcula_core::Store::open(self.dir.join("accounts/alice/arcula.db")).unwrap();
        let state = memory.state().unwrap();
        (state.notes.len(), state.notes.values().map(|n| n.last_seq).max().unwrap_or(0))
    }
    async fn notes(&self, space: &str) -> Vec<Value> {
        let list = self.admin("list", json!({ "space": space })).await.unwrap();
        list["items"].as_array().cloned().unwrap_or_default()
    }
}

fn urlencode(text: &str) -> String {
    text.bytes().map(|b| format!("%{b:02X}")).collect()
}

const DAY: &str = "2026-12-09";

#[tokio::test]
async fn three_blocks_go_to_the_space_and_the_inbox_and_resaving_writes_nothing() {
    let f = fixture().await;
    let first = f
        .admin("daily_append", json!({ "date": DAY, "text": "- un point #docs\n- une idée #vague\n- sans étiquette\n" }))
        .await
        .unwrap();
    assert_eq!(first["created"], 3, "{first}");
    assert_eq!(first["written"], true);
    let page_id = first["page_id"].as_str().unwrap().to_string();

    let docs = f.notes("docs").await;
    assert_eq!(docs.len(), 1, "{docs:?}");
    assert_eq!(docs[0]["text"], "un point #docs");
    let inbox = f.notes("inbox").await;
    assert_eq!(inbox.len(), 2, "{inbox:?}");
    let texts: Vec<&str> = inbox.iter().map(|n| n["text"].as_str().unwrap()).collect();
    assert!(texts.contains(&"une idée #vague") && texts.contains(&"sans étiquette"));
    let page = f.admin("daily_read", json!({ "date": DAY })).await.unwrap();
    assert_eq!(page["page_id"], page_id);
    assert!(page["text"].as_str().unwrap().contains(" ^"), "les repères sont ajoutés");
    let tagged = inbox.iter().find(|n| n["text"] == "une idée #vague").unwrap();
    assert!(tagged["tags"].as_array().unwrap().iter().any(|t| t == "vague"));
    // Each derived note carries its origin and points at the page.
    let read = f.admin("read", json!({ "id": docs[0]["id"] })).await.unwrap();
    assert_eq!(read["origin"][0], "daily");
    assert!(read["origin"][1].as_str().unwrap().starts_with(&format!("{DAY}#")));

    // The same page saved again: nothing is written.
    let again = f.admin("daily_read", json!({ "date": DAY })).await.unwrap();
    let before = f.stamp();
    let status = f.save_text(DAY, again["text"].as_str().unwrap()).await;
    assert_eq!(status, axum::http::StatusCode::SEE_OTHER);
    assert_eq!(f.stamp(), before, "enregistrer sans changement n'écrit rien");
    assert_eq!(f.notes("docs").await.len(), 1);
    assert_eq!(f.notes("inbox").await.len(), 2);

    // The unmarked text saved again does not duplicate either.
    f.save_text(DAY, "- un point #docs\n- une idée #vague\n- sans étiquette\n").await;
    assert_eq!(f.stamp().0, before.0);
    assert_eq!(f.notes("inbox").await.len(), 2);
}

#[tokio::test]
async fn editing_a_block_supersedes_its_note_and_removing_it_retires_it() {
    let f = fixture().await;
    f.admin("daily_append", json!({ "date": DAY, "text": "- premier #docs\n- second #docs" })).await.unwrap();
    let page = f.admin("daily_read", json!({ "date": DAY })).await.unwrap();
    let marked = page["text"].as_str().unwrap().to_string();
    assert_eq!(f.notes("docs").await.len(), 2);

    // One block edited (its marker kept): one new version, no duplicate.
    let edited = marked.replacen("premier", "premier modifié", 1);
    f.save_text(DAY, &edited).await;
    let docs = f.notes("docs").await;
    assert_eq!(docs.len(), 2, "{docs:?}");
    assert!(docs.iter().any(|n| n["text"] == "premier modifié #docs"));
    assert!(!docs.iter().any(|n| n["text"] == "premier #docs"));
    let current = docs.iter().find(|n| n["text"] == "premier modifié #docs").unwrap();
    assert!(current["replaces"].is_string(), "{current}");

    // One block removed: its note is retired.
    let kept: String = edited.lines().filter(|l| !l.contains("second")).collect::<Vec<_>>().join("\n");
    f.save_text(DAY, &kept).await;
    let docs = f.notes("docs").await;
    assert_eq!(docs.len(), 1, "{docs:?}");
    assert_eq!(docs[0]["text"], "premier modifié #docs");
    // A block moved to another space leaves the first one.
    let moved = kept.replace("#docs", "#autre");
    f.save_text(DAY, &moved).await;
    assert!(f.notes("docs").await.is_empty());
    assert_eq!(f.notes("autre").await.len(), 1);
}

#[tokio::test]
async fn several_spaces_give_copies_and_an_alias_routes() {
    let f = fixture().await;
    f.admin("daily_alias_set", json!({ "alias": "travail", "space": "docs" })).await.unwrap();
    f.admin("daily_append", json!({ "date": DAY, "text": "- à deux endroits #travail #autre" })).await.unwrap();
    assert_eq!(f.notes("docs").await.len(), 1);
    assert_eq!(f.notes("autre").await.len(), 1);
    assert!(f.notes("inbox").await.is_empty());
    // An alias to a missing space is refused, and removing one stops the routing.
    assert!(f.admin("daily_alias_set", json!({ "alias": "x1", "space": "nulle-part" })).await.is_err());
    f.admin("daily_alias_set", json!({ "alias": "travail" })).await.unwrap();
    f.admin("daily_append", json!({ "date": "2026-12-10", "text": "- encore #travail" })).await.unwrap();
    assert_eq!(f.notes("inbox").await.len(), 1);
}

#[tokio::test]
async fn a_key_limited_to_a_space_reads_neither_the_page_nor_the_other_blocks() {
    let f = fixture().await;
    f.admin("daily_append", json!({ "date": DAY, "text": "- note de travail #docs\n- pensée perso #autre\n- vrac inconnu #zzz" })).await.unwrap();
    let docs_key = f.key("docs");
    let other_key = f.key("autre");

    // No tool reads the journal or the other spaces.
    for key in [&docs_key, &other_key] {
        let error = call(&f.app, key, "daily_read", json!({ "date": DAY })).await.unwrap_err();
        assert_eq!(error["error"]["code"], "space_not_allowed", "{error}");
        assert!(call(&f.app, key, "daily_append", json!({ "text": "- piège #docs" })).await.is_err());
        let error = call(&f.app, key, "list", json!({ "space": "journal" })).await.unwrap_err();
        assert_eq!(error["error"]["code"], "space_not_allowed", "{error}");
        let error = call(&f.app, key, "list", json!({ "space": "inbox" })).await.unwrap_err();
        assert_eq!(error["error"]["code"], "space_not_allowed", "{error}");
        assert!(call(&f.app, key, "daily_alias_set", json!({ "alias": "pirate", "space": "docs" })).await.is_err());
    }
    // It lists and searches only its own space: nothing of the page, nothing of the others.
    let own = call(&f.app, &docs_key, "list", json!({ "space": "docs" })).await.unwrap();
    assert_eq!(own["items"].as_array().unwrap().len(), 1);
    for word in ["pensée", "vrac", "perso"] {
        let found = call(&f.app, &docs_key, "recall", json!({ "query": word })).await.unwrap();
        assert!(!found.to_string().contains(word), "{word}: {found}");
    }
    let found = call(&f.app, &docs_key, "recall", json!({ "query": "note de travail" })).await.unwrap();
    assert!(found.to_string().contains("note de travail"));
    // The key of a space holding a grant on the journal reads the page.
    let with_journal = f.key("docs,journal");
    let page = call(&f.app, &with_journal, "daily_read", json!({ "date": DAY })).await.unwrap();
    assert_eq!(page["blocks"].as_array().unwrap().len(), 3);
    // A read-only grant on the journal reads but does not write.
    let reader = f.key("journal:read");
    assert!(call(&f.app, &reader, "daily_read", json!({ "date": DAY })).await.is_ok());
    assert!(call(&f.app, &reader, "daily_append", json!({ "text": "- non" })).await.is_err());
}

#[tokio::test]
async fn writing_into_a_space_without_grant_is_refused_and_writes_nothing() {
    let f = fixture().await;
    let key = f.key("journal,docs");
    let before = f.stamp();
    let error = call(&f.app, &key, "daily_append", json!({ "date": DAY, "text": "- bon #docs\n- interdit #autre" })).await.unwrap_err();
    assert_eq!(error["error"]["code"], "space_not_allowed", "{error}");
    assert_eq!(f.stamp(), before);
    assert!(call(&f.app, &key, "daily_append", json!({ "date": DAY, "text": "- bon #docs" })).await.is_ok());
}

#[tokio::test]
async fn bad_dates_and_health_keys_are_refused() {
    let f = fixture().await;
    for date in ["2026-13-01", "hier", "2026-02-30"] {
        let error = f.admin("daily_append", json!({ "date": date, "text": "- x" })).await.unwrap_err();
        assert_eq!(error["error"]["code"], "invalid_argument", "{date}: {error}");
    }
    let meta = arcula_core::Store::open(f.dir.join("arcula.db")).unwrap();
    let (health, _) = meta.create_key_full("alice", "sante", "health", None, Some("docs")).unwrap();
    let error = call(&f.app, &health, "daily_read", json!({ "date": DAY })).await.unwrap_err();
    assert_eq!(error["error"]["code"], "unknown_tool", "{error}");
}

#[tokio::test]
async fn appending_twice_keeps_one_page_and_the_web_page_needs_a_session() {
    let f = fixture().await;
    f.admin("daily_append", json!({ "date": DAY, "text": "- a #docs" })).await.unwrap();
    f.admin("daily_append", json!({ "date": DAY, "text": "- b #docs" })).await.unwrap();
    let page = f.admin("daily_read", json!({ "date": DAY })).await.unwrap();
    assert_eq!(page["blocks"].as_array().unwrap().len(), 2);
    assert_eq!(f.notes("docs").await.len(), 2);
    let journal = f.admin("list", json!({ "space": "journal" })).await.unwrap();
    assert_eq!(journal["items"].as_array().unwrap().len(), 1);
    let response = f.app.clone().oneshot(Request::get("/journal").body(Body::empty()).unwrap()).await.unwrap();
    assert!(response.status().is_redirection());
    // Without the CSRF field the page is not saved.
    let response = f
        .app
        .clone()
        .oneshot(
            Request::post("/journal")
                .header("content-type", "application/x-www-form-urlencoded")
                .body(Body::from(format!("date={DAY}&text=x")))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(response.status(), axum::http::StatusCode::FORBIDDEN);
}


#[tokio::test]
async fn the_web_save_summary_agrees_with_each_count() {
    for (language, expected) in [
        ("fr-FR", [
            "Enregistré : 1 créée, 0 modifiée, 0 retirée, 0 inchangée.",
            "Enregistré : 2 créées, 1 modifiée, 0 retirée, 0 inchangée.",
            "Enregistré : 0 créée, 0 modifiée, 2 retirées, 1 inchangée.",
        ]),
        ("en-GB", [
            "Saved: 1 created, 0 modified, 0 retired, 0 unchanged.",
            "Saved: 2 created, 1 modified, 0 retired, 0 unchanged.",
            "Saved: 0 created, 0 modified, 2 retired, 1 unchanged.",
        ]),
    ] {
        let f = fixture().await;
        let meta = arcula_core::Store::open(f.dir.join("arcula.db")).unwrap();
        let cookie = format!("arcula_session={}; arcula_csrf=c", meta.create_session("alice", 3600).unwrap());

        let mut saved_text = String::new();
        for (step, summary) in expected.into_iter().enumerate() {
            let text = match step {
                0 => "- première #docs".to_string(),
                1 => format!("{}\n- seconde #docs\n- troisième #docs", saved_text.trim_end().replace("première", "mise à jour")),
                _ => saved_text.lines().find(|line| line.contains("mise à jour")).unwrap().to_string(),
            };
            let response = f.app.clone().oneshot(
                Request::post("/journal")
                    .header("cookie", &cookie)
                    .header("accept-language", language)
                    .header("content-type", "application/x-www-form-urlencoded")
                    .body(Body::from(format!("csrf=c&date={DAY}&text={}", urlencode(&text))))
                    .unwrap(),
            ).await.unwrap();
            assert_eq!(response.status(), axum::http::StatusCode::SEE_OTHER);
            let location = response.headers()["location"].to_str().unwrap();
            let response = f.app.clone().oneshot(
                Request::get(location)
                    .header("cookie", &cookie)
                    .header("accept-language", language)
                    .body(Body::empty())
                    .unwrap(),
            ).await.unwrap();
            let html = String::from_utf8(response.into_body().collect().await.unwrap().to_bytes().to_vec()).unwrap();
            assert!(html.contains(summary), "Missing {summary} for {language} at step {step}");

            let page = f.admin("daily_read", json!({ "date": DAY })).await.unwrap();
            saved_text = page["text"].as_str().unwrap().to_string();
        }
    }
}

#[tokio::test]
async fn the_web_page_escapes_the_text_and_shows_the_routing() {
    let f = fixture().await;
    let evil = "- <script>alert(1)</script> \"x\" #vague <b>#docs</b>";
    f.save_text(DAY, evil).await;
    let meta = arcula_core::Store::open(f.dir.join("arcula.db")).unwrap();
    let cookie = format!("arcula_session={}; arcula_csrf=c", meta.create_session("alice", 3600).unwrap());
    let response = f
        .app
        .clone()
        .oneshot(Request::get(format!("/journal?date={DAY}&saved=%3Cb%3Ex")).header("cookie", cookie).body(Body::empty()).unwrap())
        .await
        .unwrap();
    assert_eq!(response.status(), axum::http::StatusCode::OK);
    let html = String::from_utf8(response.into_body().collect().await.unwrap().to_bytes().to_vec()).unwrap();
    assert!(!html.contains("<script>alert"), "{html}");
    assert!(!html.contains("<b>"), "{html}");
    assert!(html.contains("&lt;script&gt;alert(1)"));
    assert!(html.contains("ira dans l'inbox"));
    // The day row uses short dates so it fits on one phone line; the full date stays in the label.
    assert!(html.contains(r#"<nav class="daynav" aria-label="Changer de jour">"#), "{html}");
    assert!(html.contains(r#"aria-label="Jour précédent, 8 déc. 2026"><span aria-hidden="true">‹</span>8 déc.</a>"#), "{html}");
    assert!(html.contains(r#"aria-label="Jour suivant, 10 déc. 2026">10 déc.<span aria-hidden="true">›</span></a>"#), "{html}");
    // The title shows a readable date that never breaks across lines.
    assert!(html.contains("<h1 class=\"day-title\">Journal du 9\u{a0}déc.\u{a0}2026</h1>"), "{html}");
}

#[tokio::test]
async fn review_cases() {
    let f = fixture().await;
    f.admin("daily_append", json!({ "date": DAY, "text": "- SECRETPAGE #autre" })).await.unwrap();

    // A deposit-only key on the journal gets counts, never the page.
    let deposit = f.key("journal:deposit,docs:deposit");
    let out = call(&f.app, &deposit, "daily_append", json!({ "date": DAY, "text": "- depot #docs" })).await.unwrap();
    assert!(!out.to_string().contains("SECRETPAGE"), "{out}");
    assert!(out.get("text").is_none() && out.get("blocks").is_none() && out.get("page_id").is_none(), "{out}");
    assert_eq!(out["created"], 1);

    // A limited key can append although the page holds a block of a space it does not write.
    let limited = f.key("journal,docs");
    assert!(call(&f.app, &limited, "daily_append", json!({ "date": DAY, "text": "- encore #docs" })).await.is_ok());
    // The same append retried adds nothing.
    let stamp = f.stamp();
    let again = call(&f.app, &limited, "daily_append", json!({ "date": DAY, "text": "- encore #docs" })).await.unwrap();
    assert_eq!(again["created"], 0, "{again}");
    assert_eq!(f.stamp(), stamp);
    // Notes of unreadable spaces are not named to that key.
    let page = call(&f.app, &limited, "daily_read", json!({ "date": DAY })).await.unwrap();
    assert!(!page.to_string().contains("\"space\":\"autre\""), "{page}");

    // A text ending in ^abc keeps it: only Scribe's own markers are markers.
    f.admin("daily_append", json!({ "date": "2026-12-11", "text": "- calcul x ^abc #docs" })).await.unwrap();
    let page = f.admin("daily_read", json!({ "date": "2026-12-11" })).await.unwrap();
    assert_eq!(page["blocks"][0]["text"], "calcul x ^abc #docs");

    // Odd dates are refused.
    for date in ["+026-12-09", "2026-+1-09"] {
        assert!(f.admin("daily_append", json!({ "date": date, "text": "- x" })).await.is_err(), "{date}");
    }

    // A limited key sees nothing of the journal in stats, nor in the tags of start.
    let docs_only = f.key("docs");
    let stats = call(&f.app, &docs_only, "stats", json!({})).await.unwrap();
    let spaces: Vec<&str> = stats["per_space"].as_array().unwrap().iter().map(|s| s["space"].as_str().unwrap()).collect();
    assert!(spaces.iter().all(|s| *s == "docs"), "{stats}");
    let start = call(&f.app, &docs_only, "start", json!({})).await.unwrap();
    assert!(!start.to_string().contains("SECRETPAGE"));

    // A stale web save is refused and writes nothing.
    let page = f.admin("daily_read", json!({ "date": DAY })).await.unwrap();
    let meta = arcula_core::Store::open(f.dir.join("arcula.db")).unwrap();
    let cookie = format!("arcula_session={}; arcula_csrf=c", meta.create_session("alice", 3600).unwrap());
    let before = f.stamp();
    let body = format!("csrf=c&date={DAY}&base=1&text={}", urlencode("- remplacé"));
    let response = f
        .app
        .clone()
        .oneshot(Request::post("/journal").header("cookie", &cookie).header("content-type", "application/x-www-form-urlencoded").body(Body::from(body)).unwrap())
        .await
        .unwrap();
    assert_eq!(response.status(), axum::http::StatusCode::OK);
    assert_eq!(f.stamp(), before);
    let _ = page;

    // Alias endpoint: CSRF required, then it works for the owner.
    let response = f
        .app
        .clone()
        .oneshot(Request::post("/journal/alias").header("cookie", &cookie).header("content-type", "application/x-www-form-urlencoded").body(Body::from("alias=zz&space=docs")).unwrap())
        .await
        .unwrap();
    assert_eq!(response.status(), axum::http::StatusCode::FORBIDDEN);
}

#[tokio::test]
async fn the_web_page_shows_each_entry_as_a_short_summary_with_time_and_writer() {
    let f = fixture().await;
    let long = "Socle livré (poste-b, 3 févr.) : bibliothèque vendoriée, route locale, empreintes sha256 et poids. Commit 10d1d01 sur une branche, aucune publication.";
    f.admin("daily_append", json!({ "date": DAY, "text": format!("{long}\n#docs") })).await.unwrap();
    f.admin("daily_append", json!({ "date": DAY, "text": "- court #docs" })).await.unwrap();
    let meta = arcula_core::Store::open(f.dir.join("arcula.db")).unwrap();
    let cookie = format!("arcula_session={}; arcula_csrf=c", meta.create_session("alice", 3600).unwrap());
    let get = |cookie: String| {
        let app = f.app.clone();
        async move {
            let response = app.oneshot(Request::get(format!("/journal?date={DAY}")).header("cookie", cookie).body(Body::empty()).unwrap()).await.unwrap();
            String::from_utf8(response.into_body().collect().await.unwrap().to_bytes().to_vec()).unwrap()
        }
    };
    let html = get(cookie.clone()).await;
    let entries = &html[html.find("<section class=\"entries\"").unwrap()..html.find("</section>").unwrap()];
    // The summary is the first clause; the technical text is folded under « Détail ».
    assert!(entries.contains("<p class=\"entry-sum\">Socle livré</p>"), "{entries}");
    assert!(entries.contains("<details class=\"entry-more\"><summary>Détail</summary>"), "{entries}");
    assert!(entries.contains("Commit 10d1d01"), "{entries}");
    // The writer is the key name, the time is the Paris clock of the append.
    assert!(entries.contains("<span class=\"entry-who\">poste</span>"), "{entries}");
    assert!(entries.contains("<time>"), "{entries}");
    // A short entry has nothing to unfold.
    assert!(entries.contains("<p class=\"entry-sum\">court</p></article>"), "{entries}");
    // The editor is folded when the day has entries.
    assert!(html.contains("<details class=\"fold edit-page\"><summary>Modifier la page</summary>"), "{html}");

    // A block written on the web page is signed « Vous ».
    let page = f.admin("daily_read", json!({ "date": DAY })).await.unwrap();
    let text = format!("{}\n\nAjout du jour", page["text"].as_str().unwrap().trim_end());
    f.save_text(DAY, &text).await;
    let html = get(cookie).await;
    assert!(html.contains("<span class=\"entry-who\">Vous</span>"), "{html}");
}


#[tokio::test]
async fn web_save_rechecks_the_page_version_after_a_concurrent_write() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("arcula.db");
    let store = arcula_core::Store::open(&path).unwrap();
    store.create_account("sample", None).unwrap();
    let cookie = format!(
        "arcula_session={}; arcula_csrf=c",
        store.create_session("sample", 3600).unwrap(),
    );
    let app = arcula_server::app_at(store, false, path);
    let auth = arcula_core::KeyAuth::local("sample");
    let initial = arcula_server::daily::save(
        &app, &auth, DAY, arcula_server::daily::Edit::Replace("- Original".into()),
    ).unwrap();
    let version = initial["version"].to_string();
    let router = arcula_server::router_with_app(app.clone())
        .layer(axum::Extension(ConnectInfo(SocketAddr::from(([127, 0, 0, 1], 4242)))));
    let (started_tx, started_rx) = std::sync::mpsc::channel();
    let (finished_tx, finished_rx) = std::sync::mpsc::channel();

    let web = app.with_account_lock("sample", || {
        let web = std::thread::spawn(move || {
            let runtime = tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap();
            started_tx.send(()).unwrap();
            let response = runtime.block_on(router.oneshot(
                Request::post("/journal")
                    .header("cookie", cookie)
                    .header("accept-language", "en")
                    .header("content-type", "application/x-www-form-urlencoded")
                    .body(Body::from(format!("csrf=c&date={DAY}&base={}&text={}",
                        urlencode(&version),
                        urlencode("- Web draft"),
                    )))
                    .unwrap()
            )).unwrap();
            finished_tx.send(response).unwrap();
        });
        started_rx.recv().unwrap();
        let early = finished_rx.recv_timeout(std::time::Duration::from_millis(500));
        arcula_server::daily::save(
            &app, &auth, DAY, arcula_server::daily::Edit::Append("- Concurrent entry".into()),
        ).unwrap();
        (web, early.ok())
    }).unwrap();
    let (thread, early) = web;
    let response = early.unwrap_or_else(|| finished_rx.recv_timeout(std::time::Duration::from_secs(5)).unwrap());
    thread.join().unwrap();
    assert_eq!(response.status(), axum::http::StatusCode::OK);
    let html = response.into_body().collect().await.unwrap().to_bytes();
    assert!(std::str::from_utf8(&html).unwrap().contains("Web draft"));
    let saved = arcula_server::daily::read(&app, &auth, DAY).unwrap();
    let text = saved["text"].as_str().unwrap();
    assert!(text.contains("Original"));
    assert!(text.contains("Concurrent entry"));
    assert!(!text.contains("Web draft"));
}

async fn id_of(f: &Fixture, space: &str, start: &str) -> String {
    let notes = f.notes(space).await;
    let note = notes.iter().find(|n| n["text"].as_str().unwrap().starts_with(start));
    note.unwrap_or_else(|| panic!("{start}: {notes:?}"))["id"].as_str().unwrap().to_string()
}

async fn texts(f: &Fixture, space: &str) -> Vec<String> {
    let mut found: Vec<String> = f.notes(space).await.iter().map(|n| n["text"].as_str().unwrap().to_string()).collect();
    found.sort();
    found
}

#[tokio::test]
async fn a_note_replaced_moved_or_retired_by_hand_does_not_come_back() {
    let f = fixture().await;
    f.admin("daily_append", json!({ "date": DAY, "text": "- rouge\n- vert\n- bleu\n- jaune\n- double #docs #autre" }))
        .await
        .unwrap();
    let id = id_of(&f, "inbox", "rouge").await;
    f.admin("supersede", json!({ "id": id, "text": "rouge corrige" })).await.unwrap();
    let id = id_of(&f, "inbox", "vert").await;
    f.admin("move", json!({ "ids": [id], "to_space": "docs" })).await.unwrap();
    let id = id_of(&f, "inbox", "bleu").await;
    f.admin("retire", json!({ "id": id, "reason": "essai" })).await.unwrap();
    let id = id_of(&f, "inbox", "jaune").await;
    f.admin("tags_set", json!({ "id": id, "tags": ["garde"] })).await.unwrap();
    let id = id_of(&f, "docs", "double").await;
    f.admin("retire", json!({ "id": id, "reason": "essai" })).await.unwrap();

    let out = f.admin("daily_append", json!({ "date": DAY, "text": "- nouveau" })).await.unwrap();
    assert_eq!((&out["created"], &out["superseded"], &out["retired"]), (&json!(1), &json!(0), &json!(0)), "{out}");
    assert_eq!(texts(&f, "inbox").await, ["jaune", "nouveau", "rouge corrige"]);
    assert_eq!(texts(&f, "docs").await, ["vert"]);
    assert_eq!(texts(&f, "autre").await, ["double #docs #autre"]);
    let id = id_of(&f, "inbox", "jaune").await;
    let jaune = f.admin("read", json!({ "id": id })).await.unwrap();
    assert!(jaune["tags"].to_string().contains("garde"), "{jaune}");

    // A block that really changes still updates its note, where that note is now.
    let page = f.admin("daily_read", json!({ "date": DAY })).await.unwrap();
    let edited = page["text"].as_str().unwrap().replace("rouge", "rouge v2").replace("vert", "vert v2").replace("bleu", "bleu v2");
    f.save_text(DAY, &edited).await;
    assert_eq!(texts(&f, "inbox").await, ["bleu v2", "jaune", "nouveau", "rouge v2"]);
    assert_eq!(texts(&f, "docs").await, ["vert v2"]);
    for (space, start) in [("inbox", "rouge v2"), ("docs", "vert v2")] {
        let id = id_of(&f, space, start).await;
        let note = f.admin("read", json!({ "id": id })).await.unwrap();
        assert!(note["replaces"].is_string(), "{note}");
    }
    let before = f.stamp();
    let page = f.admin("daily_read", json!({ "date": DAY })).await.unwrap();
    f.save_text(DAY, page["text"].as_str().unwrap()).await;
    assert_eq!(f.stamp(), before);
}
