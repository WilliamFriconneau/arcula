// SPDX-License-Identifier: AGPL-3.0-only
//! Une base de compte ne doit jamais servir de base d'instance.

#[test]
fn account_database_is_refused_as_instance_database() {
    let dir = tempfile::tempdir().unwrap();
    let account_dir = dir.path().join("accounts").join("alice");
    std::fs::create_dir_all(&account_dir).unwrap();
    let account_db = account_dir.join("arcula.db");
    let error = arcula_server::refuse_account_database(&account_db).unwrap_err();
    assert!(error.contains("base d'un compte"), "{error}");
    assert!(!account_dir.join("accounts").exists(), "aucun compte imbriqué créé");
}

#[test]
fn instance_database_is_accepted() {
    let dir = tempfile::tempdir().unwrap();
    assert!(arcula_server::refuse_account_database(&dir.path().join("arcula.db")).is_ok());
    let other = dir.path().join("accounts").join("alice").join("autre.db");
    assert!(arcula_server::refuse_account_database(&other).is_ok());
}
