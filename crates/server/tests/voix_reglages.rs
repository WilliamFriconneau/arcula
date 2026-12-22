// SPDX-License-Identifier: AGPL-3.0-only
//! Réglages de transcription par la page web.
//!
//! Le champ « fils de calcul » impose une plage (1 à 16) : une valeur hors
//! plage rend le formulaire invalide, le navigateur refuse de l'envoyer et rien
//! n'est enregistré, sans message. Un compte sans réglages enregistrés sortait
//! la valeur 0 et perdait donc chaque enregistrement.
use axum::body::Body;
use axum::extract::connect_info::ConnectInfo;
use axum::http::{Request, StatusCode};
use http_body_util::BodyExt;
use tower::ServiceExt;

const THREADS_MIN: i64 = 1;
const THREADS_MAX: i64 = 16;

struct Fixture {
    app: axum::Router,
    cookie: String,
    path: std::path::PathBuf,
    _dir: tempfile::TempDir,
}

fn fixture() -> Fixture {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("arcula.db");
    let store = arcula_core::Store::open(&path).unwrap();
    store.create_account("alice", None).unwrap();
    let cookie = format!(
        "arcula_session={}; arcula_csrf=c",
        store.create_session("alice", 3600).unwrap()
    );
    let app = arcula_server::router_at(store, false, path.clone())
        .layer(axum::Extension(ConnectInfo(std::net::SocketAddr::from((
            [127, 0, 0, 1],
            4242,
        )))));
    Fixture { app, cookie, path, _dir: dir }
}

async fn get(app: &axum::Router, cookie: &str, uri: &str) -> (StatusCode, String) {
    let response = app
        .clone()
        .oneshot(
            Request::get(uri)
                .header("cookie", cookie)
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    let status = response.status();
    let bytes = response.into_body().collect().await.unwrap().to_bytes();
    (status, String::from_utf8_lossy(&bytes).to_string())
}

async fn post(app: &axum::Router, cookie: &str, uri: &str, body: String) -> (StatusCode, String) {
    let response = app
        .clone()
        .oneshot(
            Request::post(uri)
                .header("cookie", cookie)
                .header("content-type", "application/x-www-form-urlencoded")
                .body(Body::from(body))
                .unwrap(),
        )
        .await
        .unwrap();
    let status = response.status();
    let bytes = response.into_body().collect().await.unwrap().to_bytes();
    (status, String::from_utf8_lossy(&bytes).to_string())
}

/// Valeur du champ « fils de calcul » telle que la page la rend.
fn threads_value(body: &str) -> i64 {
    let name = body.find("name=\"threads\"").expect("champ threads présent");
    let rest = &body[name..];
    let end = rest.find('>').expect("balise fermée");
    let tag = &rest[..end];
    let start = tag.find("value=\"").expect("valeur du champ") + "value=\"".len();
    let stop = tag[start..].find('"').expect("fin de valeur") + start;
    tag[start..stop].parse().expect("valeur numérique")
}

/// Un compte neuf doit rendre un champ valide pour le navigateur.
#[tokio::test]
async fn fils_de_calcul_rendus_dans_la_plage() {
    let f = fixture();
    let (status, body) = get(&f.app, &f.cookie, "/voice").await;
    assert_eq!(status, StatusCode::OK);
    let value = threads_value(&body);
    assert!(
        (THREADS_MIN..=THREADS_MAX).contains(&value),
        "fils de calcul rendus hors plage : {value}"
    );
}

/// Un réglage enregistré par la page est relu par la page et par la base.
#[tokio::test]
async fn reglages_enregistres_puis_relus() {
    let f = fixture();
    let (status, _) = post(
        &f.app,
        &f.cookie,
        "/voice/settings/web",
        "engine=local&remote_base=&model=&language=en&vocabulary=Reunion,ordre+du+jour&threads=6&keep_audio=1"
            .to_string(),
    )
    .await;
    assert!(status.is_redirection(), "enregistrement non redirigé : {status}");

    let (status, body) = get(&f.app, &f.cookie, "/voice").await;
    assert_eq!(status, StatusCode::OK);
    assert!(
        body.contains("name=\"language\" value=\"en\""),
        "la langue enregistrée n'est pas relue"
    );
    assert!(
        body.contains("name=\"keep_audio\" value=\"1\" checked"),
        "la case « garder l'audio » n'est pas relue cochée"
    );
    assert_eq!(threads_value(&body), 6);

    let store = arcula_core::Store::open(&f.path).unwrap();
    let saved = store.voice_settings("alice").unwrap();
    assert_eq!(saved.language.as_deref(), Some("en"));
    assert!(saved.keep_audio);
    assert_eq!(saved.threads, 6);
    assert_eq!(saved.vocabulary.as_deref(), Some("Reunion,ordre du jour"));
}

/// Une valeur enregistrée hors plage ne doit pas bloquer le formulaire.
#[tokio::test]
async fn valeur_hors_plage_rendue_dans_la_plage() {
    let f = fixture();
    let store = arcula_core::Store::open(&f.path).unwrap();
    let mut settings = store.voice_settings("alice").unwrap();
    settings.threads = 99;
    store.voice_settings_set("alice", &settings).unwrap();

    let (status, body) = get(&f.app, &f.cookie, "/voice").await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(threads_value(&body), THREADS_MAX);
}

/// La page crée une clé limitée à la dictée par défaut, dit le droit de chaque
/// clé dans la langue du navigateur, et le change d'un bouton.
#[tokio::test]
async fn droit_des_cles_choisi_affiche_et_change_par_la_page() {
    let f = fixture();
    let (status, body) = post(&f.app, &f.cookie, "/voice/keys/web", "name=clavier&days=".into()).await;
    assert_eq!(status, StatusCode::OK);
    assert!(body.contains("elle ne fait rien d'autre"), "{body}");
    let (_, body) = post(&f.app, &f.cookie, "/voice/keys/web", "name=ordinateur&days=&deposit=1".into()).await;
    assert!(body.contains("peut déposer des notes"), "{body}");

    let store = arcula_core::Store::open(&f.path).unwrap();
    let droits = || {
        let mut keys = store.voice_keys_list("alice").unwrap();
        keys.reverse();
        keys.into_iter().map(|key| (key.id, key.deposit)).collect::<Vec<_>>()
    };
    let (first, second) = (droits()[0].0, droits()[1].0);
    assert_eq!(droits(), [(first, false), (second, true)]);

    let (_, body) = get(&f.app, &f.cookie, "/voice").await;
    assert!(body.contains("<strong>clavier</strong><div>Dictée seule</div>"), "{body}");
    assert!(body.contains("<strong>ordinateur</strong><div>Dictée et dépôt de notes</div>"), "{body}");
    assert!(body.contains("Permettre le dépôt de notes") && body.contains("Limiter à la dictée"));
    let response = f.app.clone().oneshot(
        Request::get("/voice")
            .header("cookie", &f.cookie)
            .header("accept-language", "en")
            .body(Body::empty())
            .unwrap(),
    );
    let bytes = response.await.unwrap().into_body().collect().await.unwrap().to_bytes();
    let body = String::from_utf8_lossy(&bytes);
    assert!(body.contains("<strong>clavier</strong><div>Dictation only</div>"), "{body}");
    assert!(body.contains("Allow note deposit") && !body.contains("Dictée seule"), "{body}");

    for (id, deposit, expected) in [(first, "1", [true, true]), (second, "", [true, false])] {
        let form = format!("id={id}&deposit={deposit}");
        let (status, _) = post(&f.app, &f.cookie, "/voice/keys/deposit/web", form).await;
        assert!(status.is_redirection());
        assert_eq!(droits().iter().map(|key| key.1).collect::<Vec<_>>(), expected);
    }
    // Sans session, rien ne change.
    post(&f.app, "arcula_csrf=c", "/voice/keys/deposit/web", format!("id={first}&deposit=")).await;
    assert!(droits()[0].1);
}
