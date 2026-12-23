// SPDX-License-Identifier: AGPL-3.0-only
//! The two ways in, against the server's own pages: the browser's part is
//! played here, form by form, as a person would click.

use std::net::SocketAddr;

use arcula_core::Store;
use bridge::connexion::{self, Access, Failure};
use bridge::{Config, Outbox};
use serde_json::json;

const RETOUR: &str = "dev.scribe.loculus-scribe:/connexion";
const NOW: i64 = 1_800_000_000;

fn servir(router: axum::Router) -> String {
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let port = listener.local_addr().unwrap().port();
    std::thread::spawn(move || {
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap();
        runtime.block_on(async move {
            listener.set_nonblocking(true).unwrap();
            let listener = tokio::net::TcpListener::from_std(listener).unwrap();
            axum::serve(listener, router).await.unwrap();
        });
    });
    format!("http://127.0.0.1:{port}")
}

/// A Scribe server with one account and its password.
fn serveur() -> (arcula_server::App, String, String) {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("arcula.db");
    let store = Store::open(&path).unwrap();
    store.create_account("alice", None).unwrap();
    let key = store.create_key("alice", None).unwrap();
    let hash = arcula_server::site::hash_password("correct-horse").unwrap();
    store.set_password("alice", &hash).unwrap();
    let app = arcula_server::app_at(store, false, path);
    let base = servir(
        arcula_server::router_with_app(app.clone()).layer(axum::Extension(
            axum::extract::connect_info::ConnectInfo(SocketAddr::from(([127, 0, 0, 1], 0))),
        )),
    );
    std::mem::forget(dir);
    (app, base, key)
}

/// The person in their browser: they sign in, then answer the consent page.
/// Returns the address the browser is sent back to.
fn navigateur(url: &str, réponse: &[(&str, &str)]) -> String {
    let agent =
        ureq::Agent::new_with_config(ureq::config::Config::builder().max_redirects(0).build());
    let url = url::Url::parse(url).unwrap();
    let base = url.origin().ascii_serialization();
    let demande: Vec<(String, String)> = url.query_pairs().into_owned().collect();
    let cookie = |réponse: &ureq::http::Response<ureq::Body>, nom: &str| {
        réponse
            .headers()
            .get_all("set-cookie")
            .iter()
            .filter_map(|v| v.to_str().ok()?.split(';').next()?.split_once('='))
            .find(|(n, _)| *n == nom)
            .map(|(_, v)| v.to_string())
    };
    let envoyer = |chemin: &str, cookies: &str, champs: &[(&str, &str)]| {
        let corps = url::form_urlencoded::Serializer::new(String::new())
            .extend_pairs(&demande)
            .extend_pairs(champs)
            .finish();
        agent
            .post(format!("{base}{chemin}"))
            .header("Content-Type", "application/x-www-form-urlencoded")
            .header("Cookie", cookies)
            .send(corps.as_bytes())
            .unwrap()
    };
    let page = agent.get(url.as_str()).call().unwrap();
    let csrf = cookie(&page, "arcula_csrf").unwrap();
    let page = envoyer(
        "/authorize",
        &format!("arcula_csrf={csrf}"),
        &[
            ("_csrf", &csrf),
            ("account", "alice"),
            ("password", "correct-horse"),
            ("code", ""),
        ],
    );
    let session = cookie(&page, "arcula_session").unwrap();
    let csrf = cookie(&page, "arcula_csrf").unwrap();
    let mut champs = vec![("_csrf", csrf.as_str())];
    champs.extend_from_slice(réponse);
    envoyer(
        "/authorize/consent",
        &format!("arcula_session={session}; arcula_csrf={csrf}"),
        &champs,
    )
    .headers()["location"]
        .to_str()
        .unwrap()
        .to_string()
}

const OUI: [(&str, &str); 2] = [("decision", "allow"), ("scope_deposit", "yes")];

fn connecté(base: &str) -> Access {
    let demande = connexion::start(base, RETOUR).unwrap();
    connexion::finish(&demande, &navigateur(&demande.url, &OUI), NOW).unwrap()
}

#[test]
fn le_navigateur_ouvre_l_acces_et_un_audio_part() {
    let (app, base, _) = serveur();
    let access = connecté(&base);
    assert!(access.bearer.starts_with("aro_"));
    assert_eq!(access.expires_at, NOW + 3600);

    let dossiers = tempfile::tempdir().unwrap();
    let config = Config {
        server: access.server.clone(),
        key: access.bearer.clone(),
        outbox: dossiers.path().join("outbox"),
    };
    let audio = dossiers.path().join("reunion.wav");
    std::fs::write(&audio, b"RIFF un audio").unwrap();
    config.keep_audio(&audio, "Réunion", NOW).unwrap();
    assert_eq!(config.flush(NOW).unwrap(), 0);
    assert_eq!(app.store.read().voice_tasks("alice").unwrap().len(), 1);
}

#[test]
fn un_non_est_un_non() {
    let (_app, base, _) = serveur();
    let demande = connexion::start(&base, RETOUR).unwrap();
    let retour = navigateur(&demande.url, &[("decision", "deny")]);
    assert_eq!(
        connexion::finish(&demande, &retour, NOW),
        Err(Failure::Denied)
    );
}

#[test]
fn un_acces_sans_le_droit_de_deposer_n_est_pas_garde() {
    let (_app, base, _) = serveur();
    let demande = connexion::start(&base, RETOUR).unwrap();
    let retour = navigateur(
        &demande.url,
        &[("decision", "allow"), ("scope_read", "yes")],
    );
    assert_eq!(
        connexion::finish(&demande, &retour, NOW),
        Err(Failure::NoDeposit)
    );
}

#[test]
fn la_reponse_d_une_autre_demande_est_refusee() {
    let (_app, base, _) = serveur();
    let une = connexion::start(&base, RETOUR).unwrap();
    let autre = connexion::start(&base, RETOUR).unwrap();
    let retour = navigateur(&une.url, &OUI);
    assert_eq!(
        connexion::finish(&autre, &retour, NOW),
        Err(Failure::Mismatch)
    );
    // The code is still good for the one that asked, and only once.
    assert!(connexion::finish(&une, &retour, NOW).is_ok());
    assert_eq!(
        connexion::finish(&une, &retour, NOW),
        Err(Failure::Mismatch)
    );
}

#[test]
fn l_acces_se_renouvelle_avant_de_finir() {
    let (_app, base, _) = serveur();
    let access = connecté(&base);
    assert_eq!(connexion::renew(&access, false, NOW + 60), Ok(None));
    let neuf = connexion::renew(&access, false, NOW + 3000)
        .unwrap()
        .unwrap();
    assert_ne!(neuf.bearer, access.bearer);
    assert_eq!(neuf.expires_at, NOW + 3000 + 3600);
    let forcé = connexion::renew(&neuf, true, NOW + 3001).unwrap().unwrap();
    assert_ne!(forcé.bearer, neuf.bearer);
}

#[test]
fn se_deconnecter_finit_l_acces_sur_le_serveur() {
    let (_app, base, _) = serveur();
    let access = connecté(&base);
    connexion::revoke(&access);
    assert_eq!(connexion::renew(&access, true, NOW), Err(Failure::Ended));
    assert_eq!(
        connexion::with_key(&base, &access.bearer),
        Err(Failure::Key)
    );
}

#[test]
fn le_serveur_dit_quel_compte_c_est() {
    let (_app, base, key) = serveur();
    let access = connecté(&base);
    assert_eq!(connexion::account(&access).as_deref(), Ok("alice"));
    let clé = connexion::with_key(&base, &key).unwrap();
    assert_eq!(connexion::account(&clé).as_deref(), Ok("alice"));
    connexion::revoke(&access);
    assert_eq!(connexion::account(&access), Err(Failure::Key));
    let loin = Access {
        server: "http://127.0.0.1:1".into(),
        ..clé.clone()
    };
    assert_eq!(connexion::account(&loin), Err(Failure::Unreachable));
    let site = servir(axum::Router::new().fallback(|| async { "<html>" }));
    assert_eq!(
        connexion::account(&Access {
            server: site,
            ..clé
        }),
        Err(Failure::NotScribe)
    );
}

#[test]
fn l_acces_suit_le_service_a_sa_nouvelle_adresse() {
    let ancien = Access {
        server: "https://arcula.loculus.dev".into(),
        bearer: "aro_a".into(),
        client_id: Some("c".into()),
        refresh: Some("r".into()),
        expires_at: NOW,
    };
    let neuf = connexion::moved(&ancien).unwrap();
    assert_eq!(
        neuf,
        Access {
            server: "https://scribe.loculus.dev".into(),
            ..ancien
        }
    );
    // Once there, or anywhere else, it stays.
    assert_eq!(connexion::moved(&neuf), None);
    let ailleurs = Access {
        server: "https://scribe.example.net".into(),
        ..neuf
    };
    assert_eq!(connexion::moved(&ailleurs), None);
}

#[test]
fn seul_le_mot_du_serveur_finit_un_acces() {
    let access = |server: String| Access {
        server,
        bearer: "a".into(),
        client_id: Some("c".into()),
        refresh: Some("r".into()),
        expires_at: 0,
    };
    assert_eq!(
        connexion::renew(&access("http://127.0.0.1:1".into()), false, NOW),
        Err(Failure::Unreachable)
    );
    // A proxy with a page of its own, or a server that restarts.
    for statut in [400u16, 404, 503] {
        let base = servir(axum::Router::new().fallback(move || async move {
            (axum::http::StatusCode::from_u16(statut).unwrap(), "<html>")
        }));
        assert_eq!(
            connexion::renew(&access(base), false, NOW),
            Err(Failure::Server)
        );
    }
}

#[test]
fn une_cle_dit_ce_qui_ne_va_pas() {
    let (_app, base, key) = serveur();
    let access = connexion::with_key(&format!(" {base}/ "), &format!("{key}\n")).unwrap();
    assert_eq!(access.server, base);
    assert_eq!(access.bearer, key);
    assert_eq!(connexion::renew(&access, false, NOW), Ok(None));
    assert_eq!(connexion::with_key(&base, "mauvaise"), Err(Failure::Key));
    assert_eq!(
        connexion::with_key("http://127.0.0.1:1", "k"),
        Err(Failure::Unreachable)
    );
    assert_eq!(
        connexion::with_key("http://scribe.example.net", "k"),
        Err(Failure::Address)
    );
    assert_eq!(connexion::with_key("", "k"), Err(Failure::Address));

    let dictée = servir(axum::Router::new().fallback(|| async {
        (
            axum::http::StatusCode::FORBIDDEN,
            axum::Json(json!({ "error": { "code": "dictation_only", "message": "x" } })),
        )
    }));
    assert_eq!(
        connexion::with_key(&dictée, "lv_x"),
        Err(Failure::DictationOnly)
    );

    // A site that is not a Scribe server, whether it says 200 or 404.
    for statut in [200u16, 404] {
        let site = servir(axum::Router::new().fallback(move || async move {
            (axum::http::StatusCode::from_u16(statut).unwrap(), "<html>")
        }));
        assert_eq!(connexion::with_key(&site, "k"), Err(Failure::NotScribe));
        assert_eq!(
            connexion::start(&site, RETOUR).err(),
            Some(Failure::NotScribe)
        );
    }
}

#[test]
fn chaque_audio_dit_ou_il_en_est() {
    let (app, base, key) = serveur();
    let dossiers = tempfile::tempdir().unwrap();
    let config = Config {
        server: base,
        key: key.clone(),
        outbox: dossiers.path().join("outbox"),
    };
    let outbox = Outbox::open(&config.outbox).unwrap();
    let garder = |titre: &str, quand: i64| {
        let audio = dossiers.path().join("a.wav");
        std::fs::write(&audio, b"RIFF un audio").unwrap();
        config.keep_audio(&audio, titre, quand).unwrap();
    };
    garder("Une", NOW);
    garder("Deux", NOW + 1);
    garder("Trois", NOW + 2);
    let états = || -> Vec<(String, &'static str, String)> {
        bridge::items(&outbox)
            .into_iter()
            .map(|i| (i.title, i.state, i.reason))
            .collect()
    };
    assert_eq!(états()[0], ("Trois".into(), "waiting", String::new()));

    // A wrong key is said at the first refusal, not at the fifth.
    let mauvaise = Config {
        server: config.server.clone(),
        key: "x".into(),
        outbox: config.outbox.clone(),
    };
    mauvaise.flush(NOW).unwrap();
    assert_eq!(états()[2], ("Une".into(), "refused", "unauthorized".into()));

    assert_eq!(config.flush(NOW + 3).unwrap(), 0);
    assert_eq!(états()[1], ("Deux".into(), "transcribing", String::new()));
    assert_eq!(
        config.follow().unwrap(),
        3,
        "the server still works on them"
    );

    let tâche = |titre: &str| {
        outbox
            .sent()
            .into_iter()
            .find(|e| e.title == titre)
            .unwrap()
            .task_id
            .unwrap()
    };
    {
        let store = app.store.lock().unwrap();
        store
            .voice_task_set_status(&tâche("Une"), "done", None, Some("n1"))
            .unwrap();
        store
            .voice_task_set_status(
                &tâche("Deux"),
                "error",
                Some("aucune parole détectée"),
                None,
            )
            .unwrap();
        store
            .voice_task_set_status(&tâche("Trois"), "error", Some("moteur absent"), None)
            .unwrap();
    }
    assert_eq!(config.follow().unwrap(), 0);
    assert_eq!(
        états(),
        [
            ("Trois".into(), "failed", "engine".into()),
            ("Deux".into(), "failed", "no_speech".into()),
            ("Une".into(), "ready", String::new()),
        ]
    );
    let items = bridge::items(&outbox);
    assert_eq!(items[0].detail, "moteur absent");
    assert_eq!(items[2].note.as_deref(), Some("journal/n1"));

    // Leaving the server: what it took is its own, what waits stays.
    garder("Quatre", NOW + 4);
    outbox.leave().unwrap();
    assert_eq!(états(), [("Quatre".into(), "waiting", String::new())]);
    assert_eq!(config.flush(NOW + 5).unwrap(), 0);
}
