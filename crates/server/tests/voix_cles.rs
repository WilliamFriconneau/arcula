// SPDX-License-Identifier: AGPL-3.0-only
//! Clés de dictée `lv_` tenues par ce serveur : création, liste, révocation,
//! vérification locale, et import depuis la base d'un service de comptes.
//! Une clé absente, invalide, révoquée ou expirée est refusée (401) ; une clé
//! valable transcrit (200).

use arcula_core::store::VoiceKeyImport;
use arcula_core::Store;
use axum::Json;
use http_body_util::BodyExt;
use serde_json::{json, Value};
use tower::ServiceExt;

/// Un faux moteur compatible OpenAI : il renvoie une transcription fixe.
async fn moteur_factice() -> u16 {
    let app = axum::Router::new().route(
        "/v1/audio/transcriptions",
        axum::routing::post(|| async {
            Json(json!({
                "text": "Bonjour la réunion de test",
                "segments": [
                    { "start": 0.0, "end": 2.5, "text": "Bonjour la réunion de test" }
                ]
            }))
        }),
    );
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
            axum::serve(listener, app).await.unwrap();
        });
    });
    port
}

fn instance() -> (tempfile::TempDir, arcula_server::App, axum::Router, String) {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("arcula.db");
    let mut store = Store::open(&path).unwrap();
    store.create_account("alice", None).unwrap();
    let clé = store.create_key("alice", None).unwrap();
    let app = arcula_server::app_at(store, false, path.clone());
    let router = arcula_server::router_with_app(app.clone())
        .layer(axum::Extension(axum::extract::connect_info::ConnectInfo(
            std::net::SocketAddr::from(([127, 0, 0, 1], 4242)),
        )));
    (dir, app, router, clé)
}

async fn appel(
    router: &axum::Router,
    clé: Option<&str>,
    méthode: &str,
    adresse: &str,
    corps: Value,
) -> (axum::http::StatusCode, Value) {
    let mut builder = axum::http::Request::builder().method(méthode).uri(adresse);
    if let Some(clé) = clé {
        builder = builder.header("authorization", format!("Bearer {clé}"));
    }
    let requête = if corps.is_null() {
        builder.body(axum::body::Body::empty()).unwrap()
    } else {
        builder
            .header("content-type", "application/json")
            .body(axum::body::Body::from(corps.to_string()))
            .unwrap()
    };
    let réponse = router.clone().oneshot(requête).await.unwrap();
    let statut = réponse.status();
    let corps = réponse.into_body().collect().await.unwrap().to_bytes();
    let valeur = if corps.is_empty() {
        Value::Null
    } else {
        serde_json::from_slice(&corps).unwrap_or(Value::String(String::from_utf8_lossy(&corps).to_string()))
    };
    (statut, valeur)
}

fn wav_fictif(data_len: usize) -> Vec<u8> {
    let data = vec![0u8; data_len];
    let mut wav = Vec::new();
    wav.extend_from_slice(b"RIFF");
    wav.extend_from_slice(&((36 + data.len()) as u32).to_le_bytes());
    wav.extend_from_slice(b"WAVEfmt ");
    wav.extend_from_slice(&16u32.to_le_bytes());
    wav.extend_from_slice(&1u16.to_le_bytes());
    wav.extend_from_slice(&1u16.to_le_bytes());
    wav.extend_from_slice(&16000u32.to_le_bytes());
    wav.extend_from_slice(&16000u32.to_le_bytes());
    wav.extend_from_slice(&2u16.to_le_bytes());
    wav.extend_from_slice(&16u16.to_le_bytes());
    wav.extend_from_slice(b"data");
    wav.extend_from_slice(&(data.len() as u32).to_le_bytes());
    wav.extend_from_slice(&data);
    wav
}

fn multipart_wav() -> axum::body::Body {
    let frontière = "frontiere";
    let mut corps = Vec::new();
    corps.extend_from_slice(format!("--{frontière}\r\n").as_bytes());
    corps.extend_from_slice(
        b"content-disposition: form-data; name=\"file\"; filename=\"test.wav\"\r\ncontent-type: audio/wav\r\n\r\n",
    );
    // Un wav 16 kHz mono minimal, lisible par ffmpeg.
    let data = vec![0u8; 1024];
    let mut wav = Vec::new();
    wav.extend_from_slice(b"RIFF");
    wav.extend_from_slice(&((36 + data.len()) as u32).to_le_bytes());
    wav.extend_from_slice(b"WAVEfmt ");
    wav.extend_from_slice(&16u32.to_le_bytes());
    wav.extend_from_slice(&1u16.to_le_bytes());
    wav.extend_from_slice(&1u16.to_le_bytes());
    wav.extend_from_slice(&16000u32.to_le_bytes());
    wav.extend_from_slice(&16000u32.to_le_bytes());
    wav.extend_from_slice(&2u16.to_le_bytes());
    wav.extend_from_slice(&16u16.to_le_bytes());
    wav.extend_from_slice(b"data");
    wav.extend_from_slice(&(data.len() as u32).to_le_bytes());
    wav.extend_from_slice(&data);
    corps.extend_from_slice(&wav);
    corps.extend_from_slice(format!("\r\n--{frontière}--\r\n").as_bytes());
    axum::body::Body::from(corps)
}

async fn transcription(router: &axum::Router, clé: &str) -> (axum::http::StatusCode, Value) {
    let requête = axum::http::Request::builder()
        .method("POST")
        .uri("/v1/audio/transcriptions")
        .header("authorization", format!("Bearer {clé}"))
        .header("content-type", "multipart/form-data; boundary=frontiere")
        .body(multipart_wav())
        .unwrap();
    let réponse = router.clone().oneshot(requête).await.unwrap();
    let statut = réponse.status();
    let corps = réponse.into_body().collect().await.unwrap().to_bytes();
    (statut, serde_json::from_slice(&corps).unwrap_or(Value::Null))
}

#[tokio::test]
async fn une_cle_lv_se_cree_se_liste_et_se_revoque() {
    let (_dir, app, router, clé) = instance();

    // Création : la clé en clair revient une seule fois.
    let (statut, corps) = appel(&router, Some(&clé), "POST", "/voice/keys", json!({ "name": "téléphone", "days": 30 })).await;
    assert_eq!(statut, axum::http::StatusCode::OK, "{corps}");
    let lv = corps["key"].as_str().unwrap().to_string();
    assert!(lv.starts_with("lv_"), "la clé doit être un lv_");

    // Liste : jamais le hash ni la clé en clair.
    let (statut, corps) = appel(&router, Some(&clé), "GET", "/voice/keys", Value::Null).await;
    assert_eq!(statut, axum::http::StatusCode::OK, "{corps}");
    let liste = corps["keys"].as_array().unwrap();
    assert_eq!(liste.len(), 1);
    assert_eq!(liste[0]["name"], "téléphone");
    let texte = liste[0].to_string();
    assert!(!texte.contains(&lv), "la clé en clair ne doit jamais être listée");
    assert!(!texte.contains("key_hash"), "le hash ne doit jamais être listé");
    let id = liste[0]["id"].as_i64().unwrap();

    // La clé transcrit : un dépôt par morceaux, le compte étant réglé sur un
    // moteur distant factice. La clé lv_ résout vers son propriétaire, donc
    // ce sont bien ses réglages qui servent.
    let port = moteur_factice().await;
    let (statut, réglages) = appel(
        &router,
        Some(&clé),
        "POST",
        "/voice/settings",
        json!({
            "engine": "remote",
            "remote_base": format!("http://127.0.0.1:{port}"),
            "remote_key": "secret-moteur",
            "language": "fr",
        }),
    )
    .await;
    assert_eq!(statut, axum::http::StatusCode::OK, "{réglages}");
    let audio = wav_fictif(64 * 1024);
    let (statut, début) = appel(
        &router,
        Some(&lv),
        "POST",
        "/voice/upload/start",
        json!({
            "title": "Dictée de test",
            "space": "journal",
            "size_bytes": audio.len() as i64,
            "source_name": "dictee.wav",
            "mime": "audio/wav",
        }),
    )
    .await;
    assert_eq!(statut, axum::http::StatusCode::CREATED, "la clé lv_ doit déposer : {début}");
    let tâche = début["task_id"].as_str().unwrap().to_string();
    let requête = axum::http::Request::builder()
        .method("PUT")
        .uri(format!("/voice/upload/{tâche}/0"))
        .header("authorization", format!("Bearer {lv}"))
        .body(axum::body::Body::from(audio.clone()))
        .unwrap();
    let réponse = router.clone().oneshot(requête).await.unwrap();
    assert_eq!(réponse.status(), axum::http::StatusCode::NO_CONTENT);
    let (statut, fin) = appel(&router, Some(&lv), "POST", &format!("/voice/upload/{tâche}/finish"), Value::Null).await;
    assert_eq!(statut, axum::http::StatusCode::OK, "{fin}");
    assert!(arcula_server::voice::worker_step(&app).unwrap(), "tâche traitée");
    let (statut, résultat) = appel(&router, Some(&lv), "GET", &format!("/voice/task/{tâche}"), Value::Null).await;
    assert_eq!(statut, axum::http::StatusCode::OK);
    assert_eq!(résultat["status"], "done", "la transcription doit aboutir : {résultat}");
    assert!(résultat["note_id"].is_string(), "une note doit être produite : {résultat}");

    // Révocation : elle cesse immédiatement de transcrire.
    let (statut, corps) = appel(&router, Some(&clé), "POST", &format!("/voice/keys/{id}/revoke"), Value::Null).await;
    assert_eq!(statut, axum::http::StatusCode::OK, "{corps}");
    assert_eq!(corps["revoked"], true);
    let (statut, corps) = appel(&router, Some(&lv), "POST", "/voice/upload/start", json!({ "size_bytes": 8, "source_name": "x.wav" })).await;
    assert_eq!(statut, axum::http::StatusCode::UNAUTHORIZED, "{corps}");
}

#[tokio::test]
async fn cles_invalides_absentes_expirees_refusees() {
    let (_dir, app, router, clé) = instance();

    // Absente : pas d'en-tête du tout.
    let (statut, _) = appel(&router, None, "POST", "/v1/audio/transcriptions", Value::Null).await;
    assert_eq!(statut, axum::http::StatusCode::UNAUTHORIZED);

    // Invalide : une clé lv_ qui n'existe pas.
    let (statut, _) = transcription(&router, "lv_nimportequoi").await;
    assert_eq!(statut, axum::http::StatusCode::UNAUTHORIZED);

    // Invalide : une clé qui n'est pas un lv_.
    let (statut, _) = transcription(&router, "pasunecle").await;
    assert_eq!(statut, axum::http::StatusCode::UNAUTHORIZED);

    // Expirée : créée avec une durée déjà passée.
    let lv = app
        .store
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .voice_key_create("alice", "expirée", Some(-1))
        .unwrap();
    let (statut, _) = transcription(&router, &lv).await;
    assert_eq!(statut, axum::http::StatusCode::UNAUTHORIZED);

    // Connue ici, donc jamais renvoyée au service de comptes une fois refusée (la révocation faite
    // ici y est ignorée) ; une clé inconnue, elle, peut encore y être vérifiée.
    {
        let store = app.store.lock().unwrap_or_else(|e| e.into_inner());
        assert!(store.voice_key_known(&lv).unwrap());
        assert!(!store.voice_key_known("lv_nimportequoi").unwrap());
    }

    // Une clé lv_ active ne gère pas les clés : refus. Une clé expirée,
    // elle, est refusée avant même la garde (401).
    let (statut, corps) = appel(&router, Some(&clé), "POST", "/voice/keys", json!({ "name": "active" })).await;
    assert_eq!(statut, axum::http::StatusCode::OK, "{corps}");
    let active = corps["key"].as_str().unwrap().to_string();
    let (statut, _) = appel(&router, Some(&active), "GET", "/voice/keys", Value::Null).await;
    assert_eq!(statut, axum::http::StatusCode::FORBIDDEN);
}

#[test]
fn import_depuis_base_de_comptes() {
    // Une copie de la base d'un service de comptes : le schéma voice_keys
    // tel qu'il existe là-bas, trois clés (valable, révoquée, expirée).
    let dir = tempfile::tempdir().unwrap();
    let source = dir.path().join("compte.db");
    let db = rusqlite::Connection::open(&source).unwrap();
    db.execute_batch(
        "CREATE TABLE voice_keys(id INTEGER PRIMARY KEY, user_id TEXT NOT NULL, name TEXT NOT NULL,
         key_hash TEXT UNIQUE NOT NULL, created INTEGER NOT NULL, expires INTEGER, revoked INTEGER, last_used INTEGER);
         INSERT INTO voice_keys(user_id,name,key_hash,created,expires,revoked,last_used) VALUES
           ('alice','valable','aaaa',100,NULL,NULL,NULL),
           ('alice','révoquée','bbbb',100,NULL,150,NULL),
           ('alice','expirée','cccc',100,120,NULL,NULL);",
    )
    .unwrap();

    // L'import lit la base source, pas l'instance.
    let cible = dir.path().join("arcula.db");
    let mut store = Store::open(&cible).unwrap();
    store.create_account("alice", None).unwrap();
    let rows: Vec<VoiceKeyImport> = {
        let compte = rusqlite::Connection::open(&source).unwrap();
        let mut st = compte
            .prepare("SELECT name, key_hash, created, expires, revoked, last_used FROM voice_keys")
            .unwrap();
        st.query_map([], |row| {
            Ok(VoiceKeyImport {
                owner: "alice".into(),
                name: row.get(0).unwrap(),
                key_hash: row.get(1).unwrap(),
                created_at: row.get(2).unwrap(),
                expires_at: row.get(3).unwrap(),
                revoked_at: row.get(4).unwrap(),
                last_used_at: row.get(5).unwrap(),
            })
        })
        .unwrap()
        .collect::<Result<Vec<_>, _>>()
        .unwrap()
    };
    assert_eq!(rows.len(), 3);
    let (importées, ignorées) = store.voice_keys_import(&rows).unwrap();
    assert_eq!((importées, ignorées), (3, 0));

    // Une clé valable avant l'import l'est après ; les autres restent refusées.
    let liste = store.voice_keys_list("alice").unwrap();
    assert_eq!(liste.len(), 3);
    let now = arcula_core::now();
    let actives = liste
        .iter()
        .filter(|k| k.revoked_at.is_none() && k.expires_at.map_or(true, |e| e > now))
        .count();
    assert_eq!(actives, 1, "seule la clé valable reste active");

    // Idempotent : un second import n'ajoute rien.
    let (importées, ignorées) = store.voice_keys_import(&rows).unwrap();
    assert_eq!((importées, ignorées), (0, 3));
    assert_eq!(store.voice_keys_list("alice").unwrap().len(), 3);
}

#[test]
fn la_bonne_empreinte_d_une_cle_importee_la_verifie() {
    // Le service de comptes hache en SHA-256 hexa : l'import doit vérifier la
    // même clé en clair sans jamais l'avoir vue.
    use sha2::{Digest, Sha256};
    let dir = tempfile::tempdir().unwrap();
    let mut store = Store::open(dir.path().join("arcula.db")).unwrap();
    store.create_account("alice", None).unwrap();
    let clé_en_clair = "lv_abracadabra";
    let hash: String = Sha256::digest(clé_en_clair.as_bytes())
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect();
    store
        .voice_keys_import(&[VoiceKeyImport {
            owner: "alice".into(),
            name: "migration".into(),
            key_hash: hash,
            created_at: 100,
            expires_at: None,
            revoked_at: None,
            last_used_at: None,
        }])
        .unwrap();
    assert_eq!(store.voice_key_local_active(clé_en_clair).unwrap().as_deref(), Some("alice"));
    assert_eq!(store.voice_key_local_active("lv_autrechose").unwrap(), None);
}
