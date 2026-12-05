use std::path::Path;
use std::time::{SystemTime, UNIX_EPOCH};

use rusqlite::{params, Connection, OptionalExtension};
use serde_json::Value;
use sha2::{Digest, Sha256};

use crate::error::{Error, Result};
use crate::event::{hex, Event, EventKind, NotePayload};
use crate::state::State;

const SCHEMA: &str = r#"
PRAGMA journal_mode = WAL;
PRAGMA foreign_keys = ON;
CREATE TABLE IF NOT EXISTS schema_version (version INTEGER NOT NULL);
CREATE TABLE IF NOT EXISTS accounts (
    id TEXT PRIMARY KEY,
    email TEXT,
    created_at INTEGER NOT NULL
);
CREATE TABLE IF NOT EXISTS api_keys (
    key_hash TEXT PRIMARY KEY,
    account TEXT NOT NULL REFERENCES accounts(id),
    label TEXT,
    created_at INTEGER NOT NULL,
    revoked_at INTEGER
);
CREATE TABLE IF NOT EXISTS settings (
    key TEXT PRIMARY KEY,
    value TEXT NOT NULL
);
CREATE TABLE IF NOT EXISTS onboarding_windows (
    id INTEGER PRIMARY KEY AUTOINCREMENT,
    opened_at INTEGER NOT NULL,
    expires_at INTEGER NOT NULL,
    closed_at INTEGER,
    closed_reason TEXT
);
CREATE TABLE IF NOT EXISTS sessions (
    token TEXT PRIMARY KEY,
    account TEXT NOT NULL REFERENCES accounts(id),
    created_at INTEGER NOT NULL,
    expires_at INTEGER NOT NULL
);
CREATE TABLE IF NOT EXISTS events (
    seq INTEGER PRIMARY KEY AUTOINCREMENT,
    id TEXT NOT NULL UNIQUE,
    account TEXT NOT NULL,
    space TEXT NOT NULL,
    kind TEXT NOT NULL,
    at INTEGER NOT NULL,
    actor TEXT NOT NULL,
    payload TEXT NOT NULL,
    prev_hash TEXT NOT NULL,
    hash TEXT NOT NULL
);
CREATE INDEX IF NOT EXISTS events_account_space ON events (account, space, seq);
"#;

pub fn now() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs() as i64)
        .unwrap_or(0)
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, serde::Serialize)]
#[serde(rename_all = "snake_case")]
pub enum StorageKind {
    /// Plain SQLite file.
    Sqlite,
    /// SQLCipher file: unreadable without the passphrase.
    SqlCipher,
}

pub struct Store {
    conn: Connection,
}

/// One event to insert in a bulk import.
pub struct NewEvent {
    pub account: String,
    pub space: String,
    pub kind: EventKind,
    pub at: i64,
    pub actor: String,
    pub payload: Value,
}

impl Store {
    pub fn open(path: impl AsRef<Path>) -> Result<Self> {
        let conn = Connection::open(path)?;
        Self::from_connection(conn)
    }

    pub fn in_memory() -> Result<Self> {
        Self::from_connection(Connection::open_in_memory()?)
    }

    /// Open a database protected by a passphrase (SQLCipher).
    pub fn open_with_key(path: impl AsRef<Path>, passphrase: &str) -> Result<Self> {
        let conn = Connection::open(path)?;
        apply_key(&conn, passphrase)?;
        // Force a read so a wrong passphrase fails here, not later.
        conn.query_row("SELECT count(*) FROM sqlite_master", [], |row| {
            row.get::<_, i64>(0)
        })?;
        Self::from_connection(conn)
    }

    /// Detect the on-disk format without opening the database with a key.
    pub fn detect_storage(path: impl AsRef<Path>) -> Result<StorageKind> {
        use std::io::Read;
        let mut file = std::fs::File::open(path)?;
        let mut header = [0u8; 16];
        let read = file.read(&mut header)?;
        const PLAIN: &[u8; 16] = b"SQLite format 3\0";
        if read == 16 && &header == PLAIN {
            Ok(StorageKind::Sqlite)
        } else {
            Ok(StorageKind::SqlCipher)
        }
    }

    /// Encrypt the current database in place with a passphrase.
    pub fn rekey(&self, passphrase: &str) -> Result<()> {
        let escaped = passphrase.replace('\'', "''");
        self.conn
            .execute_batch(&format!("PRAGMA rekey = '{escaped}';"))?;
        Ok(())
    }

    /// Copy the whole database to a plain SQLite file (for export).
    pub fn export_plain(&self, target: impl AsRef<Path>) -> Result<()> {
        let target = target.as_ref();
        if target.exists() {
            return Err(Error::Invalid(format!(
                "export target already exists: {}",
                target.display()
            )));
        }
        let escaped = target.display().to_string().replace('\'', "''");
        self.conn.execute_batch(&format!("VACUUM INTO '{escaped}';"))?;
        Ok(())
    }

    fn from_connection(conn: Connection) -> Result<Self> {
        conn.execute_batch(SCHEMA)?;
        let version: Option<i64> = conn
            .query_row("SELECT version FROM schema_version LIMIT 1", [], |row| {
                row.get(0)
            })
            .optional()?;
        if version.is_none() {
            conn.execute("INSERT INTO schema_version (version) VALUES (1)", [])?;
        }
        Ok(Store { conn })
    }

    pub fn create_account(&self, id: &str, email: Option<&str>) -> Result<()> {
        if id.trim().is_empty() {
            return Err(Error::Invalid("empty account id".into()));
        }
        self.conn.execute(
            "INSERT INTO accounts (id, email, created_at) VALUES (?1, ?2, ?3)",
            params![id, email, now()],
        )?;
        Ok(())
    }

    pub fn setting(&self, key: &str) -> Result<Option<String>> {
        self.conn
            .query_row("SELECT value FROM settings WHERE key = ?1", params![key], |row| {
                row.get(0)
            })
            .optional()
            .map_err(Error::from)
    }

    pub fn set_setting(&self, key: &str, value: &str) -> Result<()> {
        self.conn.execute(
            "INSERT INTO settings (key, value) VALUES (?1, ?2)
             ON CONFLICT(key) DO UPDATE SET value = excluded.value",
            params![key, value],
        )?;
        Ok(())
    }

    pub fn account_count(&self) -> Result<i64> {
        Ok(self.conn.query_row("SELECT COUNT(*) FROM accounts", [], |row| row.get(0))?)
    }

    /// The first account created is the owner of the instance.
    pub fn owner(&self) -> Result<Option<String>> {
        self.conn
            .query_row(
                "SELECT id FROM accounts ORDER BY created_at ASC, id ASC LIMIT 1",
                [],
                |row| row.get(0),
            )
            .optional()
            .map_err(Error::from)
    }

    /// Open a first-account window. Returns the deadline (unix seconds).
    pub fn open_onboarding_window(&self, minutes: i64) -> Result<i64> {
        let now = now();
        let expires_at = now + minutes * 60;
        self.conn.execute(
            "UPDATE onboarding_windows SET closed_at = ?1, closed_reason = 'replaced'
             WHERE closed_at IS NULL",
            params![now],
        )?;
        self.conn.execute(
            "INSERT INTO onboarding_windows (opened_at, expires_at) VALUES (?1, ?2)",
            params![now, expires_at],
        )?;
        Ok(expires_at)
    }

    pub fn onboarding_window_open(&self) -> Result<bool> {
        let count: i64 = self.conn.query_row(
            "SELECT COUNT(*) FROM onboarding_windows
             WHERE closed_at IS NULL AND expires_at > ?1",
            params![now()],
            |row| row.get(0),
        )?;
        Ok(count > 0)
    }

    /// Close every open window; returns true when one was still open.
    pub fn close_onboarding_window(&self, reason: &str) -> Result<bool> {
        let changed = self.conn.execute(
            "UPDATE onboarding_windows SET closed_at = ?1, closed_reason = ?2
             WHERE closed_at IS NULL",
            params![now(), reason],
        )?;
        Ok(changed > 0)
    }

    pub fn create_session(&self, account: &str, ttl_seconds: i64) -> Result<String> {
        let token = uuid::Uuid::new_v4().simple().to_string();
        let now = now();
        self.conn.execute(
            "INSERT INTO sessions (token, account, created_at, expires_at) VALUES (?1, ?2, ?3, ?4)",
            params![token, account, now, now + ttl_seconds],
        )?;
        Ok(token)
    }

    pub fn account_for_session(&self, token: &str) -> Result<Option<String>> {
        self.conn
            .query_row(
                "SELECT account FROM sessions WHERE token = ?1 AND expires_at > ?2",
                params![token, now()],
                |row| row.get(0),
            )
            .optional()
            .map_err(Error::from)
    }

    pub fn delete_session(&self, token: &str) -> Result<()> {
        self.conn
            .execute("DELETE FROM sessions WHERE token = ?1", params![token])?;
        Ok(())
    }

    pub fn account_exists(&self, id: &str) -> Result<bool> {
        let count: i64 = self.conn.query_row(
            "SELECT COUNT(*) FROM accounts WHERE id = ?1",
            params![id],
            |row| row.get(0),
        )?;
        Ok(count > 0)
    }

    /// Returns the plaintext key once; only its hash is stored.
    pub fn create_key(&self, account: &str, label: Option<&str>) -> Result<String> {
        if !self.account_exists(account)? {
            return Err(Error::NotFound(format!("account {account}")));
        }
        let key = format!("ark_{}", uuid::Uuid::new_v4().simple());
        self.conn.execute(
            "INSERT INTO api_keys (key_hash, account, label, created_at) VALUES (?1, ?2, ?3, ?4)",
            params![hash_key(&key), account, label, now()],
        )?;
        Ok(key)
    }

    pub fn account_for_key(&self, key: &str) -> Result<Option<String>> {
        if !key.starts_with("ark_") {
            return Ok(None);
        }
        self.conn
            .query_row(
                "SELECT account FROM api_keys WHERE key_hash = ?1 AND revoked_at IS NULL",
                params![hash_key(key)],
                |row| row.get(0),
            )
            .optional()
            .map_err(Error::from)
    }

    /// Revoke every key of an account; returns how many were still active.
    pub fn revoke_all_keys(&self, account: &str) -> Result<usize> {
        let changed = self.conn.execute(
            "UPDATE api_keys SET revoked_at = ?2 WHERE account = ?1 AND revoked_at IS NULL",
            params![account, now()],
        )?;
        Ok(changed)
    }

    pub fn active_key_count(&self, account: &str) -> Result<i64> {
        Ok(self.conn.query_row(
            "SELECT COUNT(*) FROM api_keys WHERE account = ?1 AND revoked_at IS NULL",
            params![account],
            |row| row.get(0),
        )?)
    }

    pub fn revoke_key(&self, key: &str) -> Result<bool> {
        let changed = self.conn.execute(
            "UPDATE api_keys SET revoked_at = ?2 WHERE key_hash = ?1 AND revoked_at IS NULL",
            params![hash_key(key), now()],
        )?;
        Ok(changed > 0)
    }

    pub fn append(
        &mut self,
        account: &str,
        space: &str,
        kind: EventKind,
        actor: &str,
        payload: Value,
    ) -> Result<Event> {
        if matches!(
            kind,
            EventKind::NoteCreated
                | EventKind::NoteUpdated
                | EventKind::NoteRetracted
                | EventKind::NoteConfirmed
        ) {
            serde_json::from_value::<NotePayload>(payload.clone())?;
        }
        let tx = self.conn.transaction()?;
        let prev_hash: String = tx
            .query_row(
                "SELECT hash FROM events ORDER BY seq DESC LIMIT 1",
                [],
                |row| row.get(0),
            )
            .optional()?
            .unwrap_or_default();
        let mut event = Event::new(
            account,
            space,
            kind,
            actor,
            payload,
            now(),
            &prev_hash,
        );
        tx.execute(
            "INSERT INTO events (id, account, space, kind, at, actor, payload, prev_hash, hash)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9)",
            params![
                event.id,
                event.account,
                event.space,
                event.kind.as_str(),
                event.at,
                event.actor,
                event.payload.to_string(),
                event.prev_hash,
                event.hash,
            ],
        )?;
        event.seq = tx.last_insert_rowid();
        tx.commit()?;
        Ok(event)
    }

    /// Insert many events in one transaction, keeping the hash chain.
    pub fn append_batch(&mut self, batch: Vec<NewEvent>) -> Result<usize> {
        let tx = self.conn.transaction()?;
        let mut previous: String = tx
            .query_row(
                "SELECT hash FROM events ORDER BY seq DESC LIMIT 1",
                [],
                |row| row.get(0),
            )
            .optional()?
            .unwrap_or_default();
        let mut inserted = 0;
        for item in batch {
            let event = Event::new(
                &item.account,
                &item.space,
                item.kind,
                &item.actor,
                item.payload,
                item.at,
                &previous,
            );
            tx.execute(
                "INSERT INTO events (id, account, space, kind, at, actor, payload, prev_hash, hash)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9)",
                params![
                    event.id,
                    event.account,
                    event.space,
                    event.kind.as_str(),
                    event.at,
                    event.actor,
                    event.payload.to_string(),
                    event.prev_hash,
                    event.hash,
                ],
            )?;
            previous = event.hash;
            inserted += 1;
        }
        tx.commit()?;
        Ok(inserted)
    }

    pub fn events(&self) -> Result<Vec<Event>> {
        let mut statement = self.conn.prepare(
            "SELECT seq, id, account, space, kind, at, actor, payload, prev_hash, hash
             FROM events ORDER BY seq ASC",
        )?;
        let rows = statement.query_map([], |row| {
            let kind: String = row.get(4)?;
            let payload: String = row.get(7)?;
            Ok((
                row.get::<_, i64>(0)?,
                row.get::<_, String>(1)?,
                row.get::<_, String>(2)?,
                row.get::<_, String>(3)?,
                kind,
                row.get::<_, i64>(5)?,
                row.get::<_, String>(6)?,
                payload,
                row.get::<_, String>(8)?,
                row.get::<_, String>(9)?,
            ))
        })?;
        let mut events = Vec::new();
        for row in rows {
            let (seq, id, account, space, kind, at, actor, payload, prev_hash, hash) = row?;
            let kind = EventKind::parse(&kind)
                .ok_or_else(|| Error::Invalid(format!("unknown event kind {kind}")))?;
            let payload: Value = serde_json::from_str(&payload)?;
            events.push(Event {
                seq,
                id,
                account,
                space,
                kind,
                at,
                actor,
                payload,
                prev_hash,
                hash,
            });
        }
        Ok(events)
    }

    pub fn state(&self) -> Result<State> {
        State::replay(&self.events()?)
    }

    /// Recomputes the hash chain; returns the number of checked events.
    pub fn verify_chain(&self) -> Result<usize> {
        let events = self.events()?;
        let mut previous = String::new();
        for event in &events {
            if event.prev_hash != previous || event.calculate_hash() != event.hash {
                return Err(Error::Integrity(event.seq));
            }
            previous = event.hash.clone();
        }
        Ok(events.len())
    }
}

fn apply_key(conn: &Connection, passphrase: &str) -> Result<()> {
    let escaped = passphrase.replace('\'', "''");
    conn.execute_batch(&format!("PRAGMA key = '{escaped}';"))?;
    Ok(())
}

fn hash_key(key: &str) -> String {
    hex(&Sha256::digest(key.as_bytes()))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::event::NotePayload;

    fn payload(title: &str) -> Value {
        serde_json::to_value(NotePayload {
            title: title.into(),
            ..Default::default()
        })
        .unwrap()
    }

    #[test]
    fn tampering_breaks_the_chain() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("arcula.db");
        {
            let mut store = Store::open(&path).unwrap();
            store
                .append("alice", "inbox", EventKind::NoteCreated, "test", payload("a"))
                .unwrap();
            store
                .append("alice", "inbox", EventKind::NoteCreated, "test", payload("b"))
                .unwrap();
            assert_eq!(store.verify_chain().unwrap(), 2);
        }
        let conn = Connection::open(&path).unwrap();
        conn.execute(
            "UPDATE events SET payload = ?1 WHERE seq = 1",
            params![payload("changed").to_string()],
        )
        .unwrap();
        drop(conn);
        let store = Store::open(&path).unwrap();
        assert!(store.verify_chain().is_err());
    }
}
