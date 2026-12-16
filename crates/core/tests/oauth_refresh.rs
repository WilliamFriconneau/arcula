// SPDX-License-Identifier: AGPL-3.0-only
//! Renewal of an OAuth grant: rotation, lost reply, replay.
use arcula_core::{OAuthPair, Store, REFRESH_RETRY_SECONDS};

struct Setup {
    dir: std::path::PathBuf,
    store: Store,
    client: String,
    first: String,
}

impl Drop for Setup {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.dir);
    }
}

fn setup() -> Setup {
    let dir = std::env::temp_dir().join(format!("arcula-oauth-{}", uuid::Uuid::new_v4().simple()));
    std::fs::create_dir_all(&dir).unwrap();
    let store = Store::open(&dir.join("arcula.db")).unwrap();
    store.create_account("alice", None).unwrap();
    let client = store.oauth_add_client("c1", &["https://a.example/cb".into()], None).unwrap();
    let first = store.oauth_issue_token(&client, "alice", "health:health", "refresh", 86_400).unwrap();
    Setup { dir, store, client, first }
}

impl Setup {
    fn renew(&self, token: &str) -> Option<OAuthPair> {
        self.store.oauth_rotate_refresh(token, &self.client, 3600, 86_400).unwrap()
    }

    fn open(&self, access: &str) -> bool {
        self.store.oauth_access(access).unwrap().is_some()
    }

    /// Moves every renewal of the database into the past.
    fn age(&self, seconds: i64) {
        rusqlite::Connection::open(self.dir.join("arcula.db"))
            .unwrap()
            .execute("UPDATE oauth_tokens SET replaced_at = replaced_at - ?1", [seconds])
            .unwrap();
    }
}

#[test]
fn a_lost_reply_gives_a_new_pair_and_cancels_the_unused_one() {
    let s = setup();
    let lost = s.renew(&s.first).unwrap();
    s.age(300);
    let second = s.renew(&s.first).expect("five minutes later, same client");
    assert_eq!(second.scopes, "health:health");
    // Lost a second time: still the same window, counted from the first renewal.
    s.age(300);
    let third = s.renew(&s.first).expect("ten minutes later");
    assert!(!s.open(&lost.access) && !s.open(&second.access));
    assert!(s.open(&third.access));
    assert!(s.renew(&third.refresh).is_some());
}

#[test]
fn a_replay_after_the_new_access_token_served_ends_the_grant() {
    let s = setup();
    let pair = s.renew(&s.first).unwrap();
    assert!(s.open(&pair.access), "the use is only in memory at this point");
    assert!(s.renew(&s.first).is_none());
    assert!(!s.open(&pair.access));
    assert!(s.renew(&pair.refresh).is_none());

    // Same answer once the use is written to the database.
    let s = setup();
    let pair = s.renew(&s.first).unwrap();
    assert!(s.open(&pair.access));
    s.store.flush_key_uses().unwrap();
    assert!(s.renew(&s.first).is_none());
    assert!(!s.open(&pair.access));
}

#[test]
fn a_replay_after_the_new_refresh_token_served_ends_the_grant() {
    let s = setup();
    let pair = s.renew(&s.first).unwrap();
    let next = s.renew(&pair.refresh).unwrap();
    assert!(s.renew(&s.first).is_none());
    assert!(!s.open(&next.access));
    assert!(s.renew(&next.refresh).is_none());
}

#[test]
fn the_cancelled_pair_reveals_a_second_holder() {
    let s = setup();
    let cancelled = s.renew(&s.first).unwrap();
    let current = s.renew(&s.first).unwrap();
    assert!(s.renew(&cancelled.refresh).is_none());
    assert!(!s.open(&current.access));
}

#[test]
fn the_window_closes() {
    let s = setup();
    let pair = s.renew(&s.first).unwrap();
    s.age(REFRESH_RETRY_SECONDS + 1);
    assert!(s.renew(&s.first).is_none());
    assert!(!s.open(&pair.access));
}

#[test]
fn another_client_gets_nothing_and_consumes_nothing() {
    let s = setup();
    let other = s.store.oauth_add_client("c2", &["https://b.example/cb".into()], None).unwrap();
    let steal = |token: &str| s.store.oauth_rotate_refresh(token, &other, 3600, 86_400).unwrap();
    assert!(steal(&s.first).is_none());
    let pair = s.renew(&s.first).unwrap();
    assert!(steal(&s.first).is_none());
    assert!(s.open(&pair.access), "a foreign client cannot end the grant either");
}

#[test]
fn an_access_the_person_withdrew_stays_withdrawn() {
    let s = setup();
    s.renew(&s.first).unwrap();
    s.store.oauth_revoke_client("alice", &s.client).unwrap();
    assert!(s.renew(&s.first).is_none());
    // Withdrawn before any renewal.
    let s = setup();
    s.store.oauth_revoke_client("alice", &s.client).unwrap();
    assert!(s.renew(&s.first).is_none());
}

#[test]
fn a_failed_renewal_changes_nothing() {
    let s = setup();
    let raw = rusqlite::Connection::open(s.dir.join("arcula.db")).unwrap();
    // The second insertion of the pair fails.
    raw.execute_batch(
        "CREATE TRIGGER broken BEFORE INSERT ON oauth_tokens WHEN NEW.kind = 'refresh'
         BEGIN SELECT RAISE(ABORT, 'broken'); END;",
    )
    .unwrap();
    assert!(s.store.oauth_rotate_refresh(&s.first, &s.client, 3600, 86_400).is_err());
    let count: i64 = raw.query_row("SELECT COUNT(*) FROM oauth_tokens", [], |row| row.get(0)).unwrap();
    assert_eq!(count, 1);
    raw.execute_batch("DROP TRIGGER broken").unwrap();
    assert!(s.renew(&s.first).is_some(), "the same token still works");
}

#[test]
fn a_database_of_an_older_version_keeps_its_connections() {
    let s = setup();
    rusqlite::Connection::open(s.dir.join("arcula.db"))
        .unwrap()
        .execute_batch("ALTER TABLE oauth_tokens DROP COLUMN replaced_at; ALTER TABLE oauth_tokens DROP COLUMN replaces;")
        .unwrap();
    let store = Store::open(&s.dir.join("arcula.db")).unwrap();
    let lost = store.oauth_rotate_refresh(&s.first, &s.client, 3600, 86_400).unwrap().unwrap();
    assert!(store.oauth_rotate_refresh(&s.first, &s.client, 3600, 86_400).unwrap().is_some());
    assert!(store.oauth_access(&lost.access).unwrap().is_none());
}
