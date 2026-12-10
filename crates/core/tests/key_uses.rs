// SPDX-License-Identifier: AGPL-3.0-only
//! L'authentification d'une clé n'écrit jamais dans la base : la date de dernière utilisation est
//! notée en mémoire puis écrite en lot (données inventées).
use arcula_core::Store;

#[test]
fn authenticating_does_not_write_and_the_batch_does() {
    let dir = tempfile::tempdir().unwrap();
    let store = Store::open(dir.path().join("arcula.db")).unwrap();
    store.create_account("alice", None).unwrap();
    let key = store.create_key("alice", Some("portable")).unwrap();

    // Un lecteur en lecture seule peut authentifier : aucune écriture n'est tentée.
    let reader = store.open_reader().unwrap().unwrap();
    assert!(reader.account_for_key(&key).unwrap().is_some());
    assert!(store.list_keys("alice").unwrap()[0].last_used_at.is_none());

    // Le lot écrit la date, une seule fois.
    assert_eq!(store.flush_key_uses().unwrap(), 1);
    assert!(store.list_keys("alice").unwrap()[0].last_used_at.is_some());
    assert_eq!(store.flush_key_uses().unwrap(), 0);
}
