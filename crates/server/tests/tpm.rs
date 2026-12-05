// SPDX-License-Identifier: AGPL-3.0-only
//! Tests for the TPM option. Every test uses [`FakeTpm`]: no test reads or
//! writes the real chip, and none touches the boot loader or LUKS.

use std::path::PathBuf;

use arcula_core::{StorageKind, Store};
use arcula_server::tpm::{self, FakeTpm, TpmError, TpmPaths};

const PASSPHRASE: &str = "correct horse battery staple";

fn paths(dir: &tempfile::TempDir) -> TpmPaths {
    TpmPaths::new(dir.path().join("tpm"), dir.path().join("units"))
}

/// Create a real SQLCipher database protected by `passphrase`, with one note.
fn encrypted_db(dir: &tempfile::TempDir, passphrase: &str) -> PathBuf {
    let path = dir.path().join("arcula.db");
    {
        // Opening a new file with a key makes SQLCipher write it encrypted.
        let store = Store::open_with_key(&path, passphrase).unwrap();
        store.create_account("alice", None).unwrap();
    }
    assert_eq!(
        Store::detect_storage(&path).unwrap(),
        StorageKind::SqlCipher,
        "the test database must be encrypted"
    );
    path
}

fn audit(paths: &TpmPaths) -> String {
    std::fs::read_to_string(paths.audit()).unwrap_or_default()
}

#[test]
fn enroll_then_disable() {
    let dir = tempfile::tempdir().unwrap();
    let paths = paths(&dir);
    let db = encrypted_db(&dir, PASSPHRASE);
    let tpm = FakeTpm::present();

    tpm::enroll(&tpm, &paths, PASSPHRASE).unwrap();

    let status = tpm::status(&tpm, &paths);
    assert!(status.available);
    assert!(status.enrolled);
    assert!(status.last_error.is_none());
    assert!(paths.credential().exists());
    assert!(paths.dropin().exists());
    assert!(audit(&paths).contains("enroll"));
    assert_eq!(
        tpm::unseal_passphrase(&tpm, &paths).unwrap(),
        PASSPHRASE,
        "the TPM must give back the same passphrase"
    );

    // The sealed file holds no clear secret, even with the fake implementation.
    let credential = std::fs::read_to_string(paths.credential()).unwrap();
    assert!(!credential.contains(PASSPHRASE));
    let dropin = std::fs::read_to_string(paths.dropin()).unwrap();
    assert!(dropin.contains("LoadCredentialEncrypted=arcula-db-key:"));

    tpm::disable(&paths).unwrap();

    let status = tpm::status(&tpm, &paths);
    assert!(!status.enrolled);
    assert!(!paths.credential().exists());
    assert!(!paths.dropin().exists());
    assert!(audit(&paths).contains("disable"));

    // The database is still encrypted and still readable with the passphrase.
    let store = Store::open_with_key(&db, PASSPHRASE).unwrap();
    assert!(store.account_exists("alice").unwrap());
}

#[test]
fn disable_then_reenroll() {
    let dir = tempfile::tempdir().unwrap();
    let paths = paths(&dir);
    let _db = encrypted_db(&dir, PASSPHRASE);
    let tpm = FakeTpm::present();

    // Disabling before any enrollment is a harmless no-op.
    tpm::disable(&paths).unwrap();
    assert!(!tpm::status(&tpm, &paths).enrolled);

    tpm::enroll(&tpm, &paths, PASSPHRASE).unwrap();
    tpm::disable(&paths).unwrap();
    assert!(!tpm::status(&tpm, &paths).enrolled);

    // Re-enrolling after a disable (or a motherboard change) works.
    tpm::reenroll(&tpm, &paths, PASSPHRASE).unwrap();
    let status = tpm::status(&tpm, &paths);
    assert!(status.enrolled);
    assert!(status.last_error.is_none());
    assert_eq!(tpm::unseal_passphrase(&tpm, &paths).unwrap(), PASSPHRASE);
    assert!(audit(&paths).contains("reenroll"));
}

#[test]
fn replay_unsealed_passphrase_opens_the_encrypted_database() {
    // Full replay of the boot path: the TPM gives the passphrase back, then
    // that passphrase opens a real encrypted database and its note is read.
    let dir = tempfile::tempdir().unwrap();
    let paths = paths(&dir);
    let db = encrypted_db(&dir, PASSPHRASE);
    let tpm = FakeTpm::present();
    tpm::enroll(&tpm, &paths, PASSPHRASE).unwrap();

    let unsealed = tpm::unseal_passphrase(&tpm, &paths).unwrap();
    let store = Store::open_with_key(&db, &unsealed).unwrap();
    assert_eq!(Store::detect_storage(&db).unwrap(), StorageKind::SqlCipher);
    assert!(store.account_exists("alice").unwrap());
    assert!(store.events().unwrap().is_empty());
}

#[test]
fn encrypted_database_converts_to_a_plain_copy() {
    let dir = tempfile::tempdir().unwrap();
    let db = encrypted_db(&dir, PASSPHRASE);
    let mut store = Store::open_with_key(&db, PASSPHRASE).unwrap();
    store
        .append(
            "alice",
            "inbox",
            arcula_core::EventKind::NoteCreated,
            "test",
            serde_json::json!({ "title": "Café", "body": "bonjour" }),
        )
        .unwrap();
    let plain = dir.path().join("plain.db");
    store.decrypt_to(&plain).unwrap();
    drop(store);
    assert_eq!(
        Store::detect_storage(&plain).unwrap(),
        StorageKind::Sqlite,
        "the converted copy must be plain SQLite"
    );
    let copy = Store::open(&plain).unwrap();
    assert_eq!(copy.events().unwrap().len(), 1);
}

#[test]
fn absent_tpm_keeps_the_option_unavailable() {
    let dir = tempfile::tempdir().unwrap();
    let paths = paths(&dir);
    let _db = encrypted_db(&dir, PASSPHRASE);
    let tpm = FakeTpm::absent("Aucune puce TPM 2.0 utilisable n'a été détectée.");

    let status = tpm::status(&tpm, &paths);
    assert!(!status.available);
    assert!(!status.enrolled);
    assert!(status.reason.as_deref().unwrap_or_default().contains("TPM"));

    let error = tpm::enroll(&tpm, &paths, PASSPHRASE).unwrap_err();
    assert!(matches!(error, TpmError::Unavailable(_)));
    assert!(!paths.credential().exists());
}

#[test]
fn unseal_failure_leaves_the_database_usable_with_the_passphrase() {
    let dir = tempfile::tempdir().unwrap();
    let paths = paths(&dir);
    let db = encrypted_db(&dir, PASSPHRASE);
    let mut tpm = FakeTpm::present();

    tpm::enroll(&tpm, &paths, PASSPHRASE).unwrap();
    tpm.break_unseal();

    let error = tpm::unseal_passphrase(&tpm, &paths).unwrap_err();
    assert!(matches!(error, TpmError::Unseal(_)));

    let status = tpm::status(&tpm, &paths);
    assert!(
        status.enrolled,
        "the enrollment is kept, only the unseal failed"
    );
    assert!(status.last_error.is_some());

    // The fallback path: the passphrase still opens the database.
    let store = Store::open_with_key(&db, PASSPHRASE).unwrap();
    assert!(store.account_exists("alice").unwrap());
}

#[tokio::test]
async fn storage_page_switches_tpm_both_ways() {
    use axum::body::Body;
    use axum::http::{Request, StatusCode};
    use http_body_util::BodyExt;
    use std::sync::Arc;
    use tower::ServiceExt;

    let dir = tempfile::tempdir().unwrap();
    let db = encrypted_db(&dir, PASSPHRASE);
    let paths = paths(&dir);
    let store = Store::open_with_key(&db, PASSPHRASE).unwrap();
    store.set_setting("storage", "sqlcipher").unwrap();
    let session = store.create_session("alice", 3600).unwrap();
    let app = arcula_server::router_full(
        store,
        false,
        db.clone(),
        Arc::new(FakeTpm::present()),
        paths.clone(),
    );
    let cookie = format!("arcula_session={session}; arcula_csrf=csrf3");

    let get = |app: axum::Router, cookie: String| async move {
        let response = app
            .oneshot(
                Request::get("/storage")
                    .header("cookie", cookie)
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        let bytes = response.into_body().collect().await.unwrap().to_bytes();
        String::from_utf8(bytes.to_vec()).unwrap()
    };

    let html = get(app.clone(), cookie.clone()).await;
    assert!(html.contains("Verrouillée après chaque redémarrage"));
    assert!(html.contains("Activer"));

    let response = app
        .clone()
        .oneshot(
            Request::post("/storage/tpm")
                .header("cookie", cookie.clone())
                .header("content-type", "application/x-www-form-urlencoded")
                .body(Body::from(
                    "action=enable&passphrase=correct+horse+battery+staple&csrf=csrf3",
                ))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::SEE_OTHER);
    assert!(paths.credential().exists());

    let html = get(app.clone(), cookie.clone()).await;
    assert!(html.contains("Se déverrouille seule au démarrage"));
    assert!(html.contains("Désactiver"));

    let response = app
        .clone()
        .oneshot(
            Request::post("/storage/tpm")
                .header("cookie", cookie.clone())
                .header("content-type", "application/x-www-form-urlencoded")
                .body(Body::from("action=disable&csrf=csrf3"))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::SEE_OTHER);
    assert!(!paths.credential().exists());

    let html = get(app, cookie).await;
    assert!(html.contains("Verrouillée après chaque redémarrage"));
}

#[tokio::test]
async fn storage_page_greys_the_option_without_a_tpm() {
    use axum::body::Body;
    use axum::http::Request;
    use http_body_util::BodyExt;
    use std::sync::Arc;
    use tower::ServiceExt;

    let dir = tempfile::tempdir().unwrap();
    let db = encrypted_db(&dir, PASSPHRASE);
    let paths = paths(&dir);
    let store = Store::open_with_key(&db, PASSPHRASE).unwrap();
    store.set_setting("storage", "sqlcipher").unwrap();
    let session = store.create_session("alice", 3600).unwrap();
    let app = arcula_server::router_full(
        store,
        false,
        db,
        Arc::new(FakeTpm::absent("Aucune puce TPM 2.0 utilisable.")),
        paths,
    );
    let response = app
        .oneshot(
            Request::get("/storage")
                .header("cookie", format!("arcula_session={session}; arcula_csrf=csrf3"))
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    let bytes = response.into_body().collect().await.unwrap().to_bytes();
    let html = String::from_utf8(bytes.to_vec()).unwrap();
    assert!(html.contains("Option indisponible"));
    assert!(html.contains("Aucune puce TPM 2.0 utilisable."));
    assert!(!html.contains("name=\"passphrase\""));
}

#[test]
fn empty_passphrase_is_refused() {
    let dir = tempfile::tempdir().unwrap();
    let paths = paths(&dir);
    let tpm = FakeTpm::present();

    let error = tpm::enroll(&tpm, &paths, "").unwrap_err();
    assert!(matches!(error, TpmError::Invalid(_)));
    assert!(!paths.credential().exists());
}
