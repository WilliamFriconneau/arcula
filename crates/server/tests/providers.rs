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
        .add_provider("AIRouter", "https://example.tld/v1", "model", "cipher")
        .unwrap();
    let providers = store.list_providers().unwrap();
    assert_eq!(providers.len(), 1);
    assert_eq!(providers[0].0, id);
    assert_eq!(providers[0].1, "AIRouter");
    let (cipher, _) = store.provider_cipher(&id).unwrap().unwrap();
    assert_eq!(cipher, "cipher");
    assert!(store.delete_provider(&id).unwrap());
}
