// SPDX-License-Identifier: AGPL-3.0-only
#[cfg(unix)]
use std::os::unix::fs::PermissionsExt;

#[test]
fn provider_key_is_encrypted_at_rest() {
    let dir = tempfile::tempdir().unwrap();
    let cipher = arcula_server::providers::encrypt(dir.path(), "sk-secret-value").unwrap();
    assert!(!cipher.contains("sk-secret-value"));
    let clear = arcula_server::providers::decrypt(dir.path(), &cipher).unwrap();
    assert_eq!(clear, "sk-secret-value");
    let key_file = arcula_server::providers::key_path(dir.path());
    let mode = std::fs::metadata(&key_file).unwrap().permissions().mode() & 0o777;
    assert_eq!(mode, 0o600);
}

#[test]
fn providers_are_listed_without_their_secret() {
    let store = arcula_core::Store::in_memory().unwrap();
    store.create_account("owner", None).unwrap();
    let id = store
        .add_provider("Fournisseur d essai", "https://example.tld/v1", "model", "cipher")
        .unwrap();
    let providers = store.list_providers().unwrap();
    assert_eq!(providers.len(), 1);
    assert_eq!(providers[0].0, id);
    assert_eq!(providers[0].1, "Fournisseur d essai");
    let (cipher, _) = store.provider_cipher(&id).unwrap().unwrap();
    assert_eq!(cipher, "cipher");
    assert!(store.delete_provider(&id).unwrap());
}
#[test]
fn proposals_are_listed_and_decided_once() {
    let store = arcula_core::Store::in_memory().unwrap();
    store.create_account("owner", None).unwrap();
    let id = store
        .add_proposal(
            "owner",
            "tag",
            "inbox",
            "note1",
            &serde_json::json!({ "tag": "inbox" }),
        )
        .unwrap();
    let items = store.list_proposals("owner").unwrap();
    assert_eq!(items.len(), 1);
    assert_eq!(items[0].5, "propose");
    assert!(store.set_proposal_status("owner", &id, "accepte").unwrap());
    assert!(!store.set_proposal_status("owner", &id, "refuse").unwrap());
    assert_eq!(store.list_proposals("owner").unwrap()[0].5, "accepte");
    store.clear_proposals("owner").unwrap();
    assert!(store.list_proposals("owner").unwrap().is_empty());
}

#[test]
fn a_429_is_retried_with_growing_delays() {
    let mut attempts = 0;
    let mut delays = Vec::new();
    let result = arcula_server::providers::call_with_backoff(
        || {
            attempts += 1;
            if attempts < 3 {
                Err("HTTP 429".to_string())
            } else {
                Ok(())
            }
        },
        |seconds| delays.push(seconds),
    );
    assert!(result.is_ok());
    assert_eq!(attempts, 3);
    assert_eq!(delays, vec![2, 4]);
}

#[test]
fn a_non_429_error_is_not_retried() {
    let mut attempts = 0;
    let result = arcula_server::providers::call_with_backoff(
        || {
            attempts += 1;
            Err("HTTP 401".to_string())
        },
        |_| {},
    );
    assert!(result.is_err());
    assert_eq!(attempts, 1);
}
