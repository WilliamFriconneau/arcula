// SPDX-License-Identifier: AGPL-3.0-only
//! Le droit de déposer du son : un jeton OAuth porte ses droits (« read write
//! deposit »), et les dépôts de la voix (`/voice/upload/start`) comme les
//! réglages de transcription (`/voice/settings`) ne peuvent pas se contenter
//! d'une clé valide : il faut le droit de déposer, quels que soient le porteur
//! (jeton OAuth, clé d'API, clé d'ingestion santé).

use axum::body::Body;
use axum::extract::connect_info::ConnectInfo;
use axum::http::{Request, StatusCode};
use http_body_util::BodyExt;
use tower::ServiceExt;

struct Fixture {
    app: axum::Router,
    lecture: String,
    ecriture: String,
    depot: String,
    cle: String,
    /// Clé d'API en lecture seule sur `journal`.
    lit_journal: String,
    /// Clé d'API qui écrit dans `journal` seulement.
    ecrit_journal: String,
    sante: String,
    _dir: tempfile::TempDir,
}

fn fixture() -> Fixture {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("arcula.db");
    let store = arcula_core::Store::open(&path).unwrap();
    store.create_account("alice", None).unwrap();
    let client = store
        .oauth_add_client("Assistant", &[format!("http://127.0.0.1:9/callback")], None)
        .unwrap();
    let lecture = store
        .oauth_issue_token(&client, "alice", "read", "access", 3600)
        .unwrap();
    let ecriture = store
        .oauth_issue_token(&client, "alice", "read write", "access", 3600)
        .unwrap();
    let depot = store
        .oauth_issue_token(&client, "alice", "read deposit", "access", 3600)
        .unwrap();
    let cle = store.create_key("alice", Some("assistant")).unwrap();
    let par_espace = |scope: &str, espaces: &str| {
        store.create_key_full("alice", "essai", scope, None, Some(espaces)).unwrap().0
    };
    let lit_journal = par_espace("memory", "journal:read");
    let ecrit_journal = par_espace("memory", "journal");
    let sante = par_espace("health", "journal");
    let app = arcula_server::router_at(store, false, path)
        .layer(axum::Extension(ConnectInfo(std::net::SocketAddr::from((
            [127, 0, 0, 1], 4242,
        )))));
    Fixture { app, lecture, ecriture, depot, cle, lit_journal, ecrit_journal, sante, _dir: dir }
}

async fn post_json(app: &axum::Router, token: &str, uri: &str, body: &str) -> (StatusCode, String) {
    let response = app
        .clone()
        .oneshot(
            Request::post(uri)
                .header("authorization", format!("Bearer {token}"))
                .header("content-type", "application/json")
                .body(Body::from(body.to_string()))
                .unwrap(),
        )
        .await
        .unwrap();
    let status = response.status();
    let bytes = response.into_body().collect().await.unwrap().to_bytes();
    (status, String::from_utf8_lossy(&bytes).to_string())
}

/// Un dépôt qui ne crée rien : la taille suffit à démarrer une tâche.
const DEPART: &str = r#"{ "size_bytes": 10, "title": "Essai", "space": "journal" }"#;

#[tokio::test]
async fn un_jeton_oauth_de_lecture_seule_ne_depose_pas() {
    let f = fixture();
    let (status, body) = post_json(&f.app, &f.lecture, "/voice/upload/start", DEPART).await;
    assert_eq!(status, StatusCode::FORBIDDEN, "{status} {body}");
}

#[tokio::test]
async fn un_jeton_oauth_de_lecture_seule_ne_change_pas_les_reglages() {
    let f = fixture();
    let (status, body) = post_json(&f.app, &f.lecture, "/voice/settings", r#"{ "threads": 4 }"#).await;
    assert_eq!(status, StatusCode::FORBIDDEN, "{status} {body}");
}

#[tokio::test]
async fn un_jeton_oauth_avec_depot_depose() {
    let f = fixture();
    let (status, body) = post_json(&f.app, &f.depot, "/voice/upload/start", DEPART).await;
    assert_eq!(status, StatusCode::CREATED, "{status} {body}");
}

#[tokio::test]
async fn un_jeton_oauth_avec_ecriture_depose() {
    let f = fixture();
    let (status, body) = post_json(&f.app, &f.ecriture, "/voice/upload/start", DEPART).await;
    assert_eq!(status, StatusCode::CREATED, "{status} {body}");
}

#[tokio::test]
async fn une_cle_du_compte_depose_toujours() {
    let f = fixture();
    let (status, body) = post_json(&f.app, &f.cle, "/voice/upload/start", DEPART).await;
    assert_eq!(status, StatusCode::CREATED, "{status} {body}");
}

/// Un appel d'outil MCP ; renvoie le texte de la réponse.
async fn outil(app: &axum::Router, token: &str, nom: &str, arguments: &str) -> String {
    let corps = format!(
        r#"{{"jsonrpc":"2.0","id":1,"method":"tools/call","params":{{"name":"{nom}","arguments":{arguments}}}}}"#
    );
    post_json(app, token, "/mcp", &corps).await.1
}

#[tokio::test]
async fn une_cle_sans_droit_ne_fabrique_pas_de_cle_vocale() {
    let f = fixture();
    for token in [&f.lecture, &f.depot, &f.lit_journal, &f.ecrit_journal, &f.sante] {
        let (status, body) = post_json(&f.app, token, "/voice/keys", r#"{ "deposit": true }"#).await;
        assert_eq!(status, StatusCode::FORBIDDEN, "{status} {body}");
    }
    let (status, body) = post_json(&f.app, &f.ecriture, "/voice/keys", r#"{ "deposit": false }"#).await;
    assert_eq!(status, StatusCode::OK, "{status} {body}");
}

#[tokio::test]
async fn les_limites_d_espace_valent_pour_le_depot() {
    let f = fixture();
    let ailleurs = r#"{ "size_bytes": 10, "space": "prive" }"#;
    for (token, depart) in [(&f.lit_journal, DEPART), (&f.sante, DEPART), (&f.ecrit_journal, ailleurs)] {
        let (status, body) = post_json(&f.app, token, "/voice/upload/start", depart).await;
        assert_eq!(status, StatusCode::FORBIDDEN, "{status} {body}");
        let texte = outil(&f.app, token, "voice_upload_start", depart).await;
        assert!(!texte.contains("task_id"), "{texte}");
    }
    let (status, body) = post_json(&f.app, &f.ecrit_journal, "/voice/upload/start", DEPART).await;
    assert_eq!(status, StatusCode::CREATED, "{status} {body}");
}

#[tokio::test]
async fn les_outils_des_assistants_suivent_les_memes_droits() {
    let f = fixture();
    let texte = outil(&f.app, &f.lecture, "voice_upload_start", DEPART).await;
    assert!(texte.contains("forbidden_scope"), "{texte}");
    let texte = outil(&f.app, &f.lecture, "voice_settings", r#"{ "threads": 2 }"#).await;
    assert!(texte.contains("forbidden_scope"), "{texte}");
    let texte = outil(&f.app, &f.ecriture, "voice_upload_start", DEPART).await;
    assert!(texte.contains("task_id"), "{texte}");
}

#[tokio::test]
async fn le_moteur_distant_demande_l_ecriture_sur_tout_le_compte() {
    let f = fixture();
    let distant = r#"{ "remote_base": "http://127.0.0.1:1" }"#;
    for token in [&f.depot, &f.ecrit_journal] {
        let (status, body) = post_json(&f.app, token, "/voice/settings", distant).await;
        assert_eq!(status, StatusCode::FORBIDDEN, "{status} {body}");
        let texte = outil(&f.app, token, "voice_settings", distant).await;
        assert!(texte.contains("forbidden_scope"), "{texte}");
    }
    let (status, body) = post_json(&f.app, &f.ecriture, "/voice/settings", distant).await;
    assert_eq!(status, StatusCode::OK, "{status} {body}");
}

#[tokio::test]
async fn une_cle_en_lecture_ou_sante_ne_regle_ne_suit_ni_ne_transcrit() {
    let f = fixture();
    for token in [&f.lit_journal, &f.sante] {
        for (uri, corps) in [("/voice/settings", r#"{ "threads": 2 }"#), ("/v1/audio/transcriptions", "{}")] {
            let (status, body) = post_json(&f.app, token, uri, corps).await;
            assert_eq!(status, StatusCode::FORBIDDEN, "{uri} {status} {body}");
        }
        for (nom, arguments) in [("voice_settings", r#"{ "threads": 2 }"#), ("voice_tasks", "{}")] {
            let texte = outil(&f.app, token, nom, arguments).await;
            assert!(texte.contains("forbidden_scope") || texte.contains("unknown_tool"), "{nom} {texte}");
        }
    }
    let (status, body) = post_json(&f.app, &f.ecrit_journal, "/voice/settings", r#"{ "threads": 2 }"#).await;
    assert_eq!(status, StatusCode::OK, "{status} {body}");
}

#[tokio::test]
async fn une_cle_vocale_avec_depot_ne_change_pas_les_reglages() {
    let f = fixture();
    let (status, body) = post_json(&f.app, &f.ecriture, "/voice/keys", r#"{ "deposit": true }"#).await;
    assert_eq!(status, StatusCode::OK, "{status} {body}");
    let cle = serde_json::from_str::<serde_json::Value>(&body).unwrap()["key"].as_str().unwrap().to_string();
    for corps in [r#"{ "remote_base": "http://127.0.0.1:1" }"#, r#"{ "threads": 2 }"#] {
        let (status, body) = post_json(&f.app, &cle, "/voice/settings", corps).await;
        assert_eq!(status, StatusCode::FORBIDDEN, "{status} {body}");
    }
    let (status, body) = post_json(&f.app, &cle, "/voice/upload/start", DEPART).await;
    assert_eq!(status, StatusCode::CREATED, "{status} {body}");
}

#[tokio::test]
async fn le_suivi_respecte_les_limites_d_espace() {
    let f = fixture();
    let (status, body) = post_json(&f.app, &f.ecriture, "/voice/upload/start", r#"{ "size_bytes": 10, "title": "Ailleurs", "space": "prive" }"#).await;
    assert_eq!(status, StatusCode::CREATED, "{status} {body}");
    let id = serde_json::from_str::<serde_json::Value>(&body).unwrap()["task_id"].as_str().unwrap().to_string();
    let texte = outil(&f.app, &f.ecrit_journal, "voice_tasks", "{}").await;
    assert!(!texte.contains("Ailleurs"), "{texte}");
    let texte = outil(&f.app, &f.ecrit_journal, "voice_task", &format!(r#"{{ "task_id": "{id}" }}"#)).await;
    assert!(texte.contains("forbidden_scope"), "{texte}");
    let (status, body) = post_json(&f.app, &f.ecrit_journal, &format!("/voice/upload/{id}/finish"), "{}").await;
    assert_eq!(status, StatusCode::FORBIDDEN, "{status} {body}");
}
