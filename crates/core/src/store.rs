// SPDX-License-Identifier: AGPL-3.0-only
use std::collections::HashMap;
use std::path::Path;
use std::sync::{Arc, Mutex, OnceLock};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use rusqlite::{params, Connection, OptionalExtension};
use serde_json::Value;
use sha2::{Digest, Sha256};

use crate::error::{Error, Result};
use crate::event::{hex, Event, EventKind, NotePayload};
use crate::state::{NoteStatus, State};

const BUSY_TIMEOUT: Duration = Duration::from_secs(5);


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
    revoked_at INTEGER,
    key_id TEXT,
    name TEXT,
    scope TEXT NOT NULL DEFAULT 'memory',
    expires_at INTEGER,
    last_used_at INTEGER,
    spaces TEXT,
    workouts INTEGER NOT NULL DEFAULT 0
);
CREATE TABLE IF NOT EXISTS voice_keys (
    id INTEGER PRIMARY KEY,
    owner TEXT NOT NULL,
    name TEXT NOT NULL,
    key_hash TEXT UNIQUE NOT NULL,
    created_at INTEGER NOT NULL,
    expires_at INTEGER,
    revoked_at INTEGER,
    last_used_at INTEGER,
    deposit INTEGER NOT NULL DEFAULT 1
);
CREATE TABLE IF NOT EXISTS proposals (
    id TEXT PRIMARY KEY,
    account TEXT NOT NULL,
    kind TEXT NOT NULL,
    space TEXT NOT NULL,
    note_id TEXT NOT NULL,
    payload TEXT NOT NULL,
    status TEXT NOT NULL DEFAULT 'propose',
    created_at INTEGER NOT NULL
);
CREATE INDEX IF NOT EXISTS proposals_account ON proposals(account);
CREATE TABLE IF NOT EXISTS providers (
    id TEXT PRIMARY KEY,
    name TEXT NOT NULL,
    base_url TEXT NOT NULL,
    model TEXT NOT NULL,
    key_cipher TEXT NOT NULL,
    state TEXT NOT NULL DEFAULT 'inconnu',
    last_error TEXT,
    created_at INTEGER NOT NULL
);
CREATE TABLE IF NOT EXISTS invites (
    token TEXT PRIMARY KEY,
    created_by TEXT NOT NULL,
    created_at INTEGER NOT NULL,
    expires_at INTEGER NOT NULL,
    used_at INTEGER,
    used_by TEXT
);
CREATE TABLE IF NOT EXISTS recovery_codes (
    account TEXT NOT NULL REFERENCES accounts(id),
    code_hash TEXT NOT NULL,
    created_at INTEGER NOT NULL,
    used_at INTEGER,
    PRIMARY KEY (account, code_hash)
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
CREATE TABLE IF NOT EXISTS oauth_clients (
    client_id TEXT PRIMARY KEY,
    name TEXT NOT NULL,
    redirect_uris TEXT NOT NULL,
    secret_hash TEXT,
    created_at INTEGER NOT NULL
);
CREATE TABLE IF NOT EXISTS oauth_codes (
    code_hash TEXT PRIMARY KEY,
    client_id TEXT NOT NULL,
    account TEXT NOT NULL,
    redirect_uri TEXT NOT NULL,
    scopes TEXT NOT NULL,
    challenge TEXT NOT NULL,
    expires_at INTEGER NOT NULL,
    used_at INTEGER
);
CREATE TABLE IF NOT EXISTS oauth_tokens (
    token_hash TEXT PRIMARY KEY,
    kind TEXT NOT NULL,
    client_id TEXT NOT NULL,
    account TEXT NOT NULL REFERENCES accounts(id),
    scopes TEXT NOT NULL,
    created_at INTEGER NOT NULL,
    expires_at INTEGER,
    revoked_at INTEGER,
    last_used_at INTEGER,
    replaced_at INTEGER,
    replaces TEXT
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
CREATE TABLE IF NOT EXISTS anomalies (
    account TEXT NOT NULL,
    seq INTEGER NOT NULL,
    at INTEGER NOT NULL,
    kind TEXT NOT NULL,
    alias TEXT NOT NULL,
    client TEXT NOT NULL,
    tool TEXT,
    space TEXT,
    reason TEXT NOT NULL,
    count INTEGER NOT NULL,
    prev TEXT NOT NULL,
    hash TEXT NOT NULL,
    PRIMARY KEY (account, seq)
);
CREATE TABLE IF NOT EXISTS identities (
    sub TEXT PRIMARY KEY,
    account TEXT NOT NULL REFERENCES accounts(id),
    email TEXT,
    created_at INTEGER NOT NULL
);

CREATE TABLE IF NOT EXISTS voice_tasks (
    id TEXT PRIMARY KEY,
    account TEXT NOT NULL,
    status TEXT NOT NULL,
    title TEXT NOT NULL DEFAULT '',
    space TEXT NOT NULL DEFAULT 'journal',
    source_name TEXT NOT NULL DEFAULT '',
    mime TEXT NOT NULL DEFAULT '',
    size_bytes INTEGER NOT NULL DEFAULT 0,
    chunk_size INTEGER NOT NULL DEFAULT 0,
    chunks_done INTEGER NOT NULL DEFAULT 0,
    engine TEXT NOT NULL DEFAULT 'local',
    keep_audio INTEGER NOT NULL DEFAULT 0,
    error TEXT,
    note_id TEXT,
    created_at INTEGER NOT NULL,
    started_at INTEGER,
    finished_at INTEGER
);
CREATE INDEX IF NOT EXISTS voice_tasks_queue ON voice_tasks (status, created_at);
CREATE TABLE IF NOT EXISTS voice_settings (
    account TEXT PRIMARY KEY,
    engine TEXT NOT NULL DEFAULT 'local',
    model TEXT,
    language TEXT,
    vocabulary TEXT,
    threads INTEGER NOT NULL DEFAULT 4,
    keep_audio INTEGER NOT NULL DEFAULT 0,
    remote_base TEXT,
    remote_key TEXT
);

CREATE TABLE IF NOT EXISTS anomaly_tips (
    account TEXT PRIMARY KEY,
    seq INTEGER NOT NULL,
    hash TEXT NOT NULL
);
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
    /// SQLCipher passphrase, kept to open reader connections on the same database.
    key: Option<String>,
}

const STATE_CACHE_MAX: usize = 4;
/// How long a caller waits for another one that is building the first copy.
const STATE_WAIT: std::time::Duration = std::time::Duration::from_millis(1500);

#[derive(Clone)]
struct CachedState {
    seq: i64,
    hash: String,
    state: Arc<State>,
}

/// One per database file. The mutex guards memory work only (a pointer swap, or new events
/// applied in place): it is never held while the database is read or a state is replayed.
#[derive(Default)]
struct Slot {
    entry: Mutex<Option<CachedState>>,
    building: std::sync::atomic::AtomicBool,
}

struct Building<'a>(&'a Slot);

impl Drop for Building<'_> {
    fn drop(&mut self) {
        self.0.building.store(false, std::sync::atomic::Ordering::Release);
    }
}

impl Slot {
    fn get(&self) -> Option<CachedState> {
        self.entry.lock().unwrap_or_else(|e| e.into_inner()).clone()
    }

    /// Keeps the most advanced copy.
    fn put(&self, entry: CachedState) {
        let mut current = self.entry.lock().unwrap_or_else(|e| e.into_inner());
        if current.as_ref().is_none_or(|known| known.seq <= entry.seq) {
            *current = Some(entry);
        }
    }

    fn current(&self) -> Option<Arc<State>> {
        let guard = self.entry.lock().unwrap_or_else(|e| e.into_inner());
        guard.as_ref().map(|known| known.state.clone())
    }

    /// Last journal row the cached copy covers, without cloning the state.
    fn position(&self) -> Option<(i64, String)> {
        let guard = self.entry.lock().unwrap_or_else(|e| e.into_inner());
        guard.as_ref().map(|known| (known.seq, known.hash.clone()))
    }

    /// Applies `events` to the cached copy in place, when it still stops at `(seq, hash)`.
    /// Nothing is copied unless a reader still holds the current state (`Arc::make_mut`);
    /// the lock covers memory work only, the events were read from the database beforehand.
    /// A failed event drops the cached copy: it may be half applied.
    fn advance(&self, seq: i64, hash: &str, events: &[Event]) -> Option<Result<Arc<State>>> {
        let mut guard = self.entry.lock().unwrap_or_else(|e| e.into_inner());
        let known = guard.as_mut()?;
        if known.seq != seq || known.hash != hash {
            return None;
        }
        let state = Arc::make_mut(&mut known.state);
        for event in events {
            if let Err(error) = state.apply(event) {
                *guard = None;
                return Some(Err(error));
            }
        }
        if let Some(last) = events.last() {
            known.seq = last.seq;
            known.hash = last.hash.clone();
        }
        Some(Ok(known.state.clone()))
    }

    fn try_build(&self) -> Option<Building<'_>> {
        use std::sync::atomic::Ordering::{Acquire, Relaxed};
        self.building.compare_exchange(false, true, Acquire, Relaxed).ok().map(|_| Building(self))
    }
}

fn tick() -> u64 {
    static CLOCK: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
    CLOCK.fetch_add(1, std::sync::atomic::Ordering::Relaxed)
}

fn state_cache() -> &'static Mutex<HashMap<String, (u64, Arc<Slot>)>> {
    static CACHE: OnceLock<Mutex<HashMap<String, (u64, Arc<Slot>)>>> = OnceLock::new();
    CACHE.get_or_init(|| Mutex::new(HashMap::new()))
}

/// Tests only: makes the next full replay of one database file slow (once).
#[cfg(test)]
static SLOW_REPLAY: Mutex<Option<(String, u64)>> = Mutex::new(None);

#[cfg(test)]
fn test_delay(path: &str) {
    let mut guard = SLOW_REPLAY.lock().unwrap_or_else(|e| e.into_inner());
    if guard.as_ref().is_some_and(|(slow, _)| slow == path) {
        let (_, millis) = guard.take().unwrap();
        drop(guard);
        std::thread::sleep(std::time::Duration::from_millis(millis));
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Hash)]
enum UseKind {
    Key,
    Token,
    VoiceKey,
}

/// Dernieres utilisations de cles/jetons, gardees en memoire : l'authentification n'ecrit jamais
/// dans la base (une ecriture + fsync par appel bloquait le chemin d'authentification quand le
/// disque ralentissait). `flush_key_uses` les ecrit en lot, au plus une fois par minute et par cle.
struct PendingUse {
    at: i64,
    written: bool,
}

type PendingMap = std::sync::Mutex<std::collections::HashMap<(UseKind, String), PendingUse>>;

fn pending_uses() -> &'static PendingMap {
    static MAP: std::sync::OnceLock<PendingMap> = std::sync::OnceLock::new();
    MAP.get_or_init(Default::default)
}

fn note_use(kind: UseKind, hash: &str) {
    let at = now();
    let mut map = pending_uses().lock().unwrap_or_else(|e| e.into_inner());
    match map.get_mut(&(kind, hash.to_string())) {
        Some(entry) if at - entry.at < 60 => {}
        Some(entry) => {
            entry.at = at;
            entry.written = false;
        }
        None => {
            map.insert((kind, hash.to_string()), PendingUse { at, written: false });
        }
    }
}

/// How long a replaced refresh token may be sent again when its reply was lost: the lifetime of
/// the access token that was lost with it.
pub const REFRESH_RETRY_SECONDS: i64 = 3600;

/// How long a recovery code stays usable: one year after the page that printed it. An older code
/// is refused like a wrong one, and only a fresh batch printed from the account page helps.
pub const RECOVERY_CODE_TTL: i64 = 365 * 24 * 3600;

/// The two tokens of a renewal, in clear, returned once.
pub struct OAuthPair {
    pub access: String,
    pub refresh: String,
    pub scopes: String,
}

/// Only the hash of the token is stored. `replaces` is the hash of the refresh token it came from.
fn insert_oauth_token(
    conn: &Connection,
    client_id: &str,
    account: &str,
    scopes: &str,
    kind: &str,
    ttl_seconds: i64,
    replaces: Option<&str>,
) -> Result<String> {
    let prefix = if kind == "refresh" { "arr_" } else { "aro_" };
    let token = format!("{prefix}{}", uuid::Uuid::new_v4().simple());
    let at = now();
    conn.execute(
        "INSERT INTO oauth_tokens
         (token_hash, kind, client_id, account, scopes, created_at, expires_at, replaces)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8)",
        params![hash_key(&token), kind, client_id, account, scopes, at, at + ttl_seconds, replaces],
    )?;
    Ok(token)
}

/// True when the pair issued in exchange for this refresh token is still live and neither of its
/// tokens was ever used. A pair ended by the person, or already renewed, is not live.
fn successor_never_served(conn: &Connection, hash: &str) -> Result<bool> {
    let mut statement = conn.prepare(
        "SELECT token_hash, kind, revoked_at, last_used_at FROM oauth_tokens WHERE replaces = ?1",
    )?;
    let rows = statement
        .query_map(params![hash], |row| {
            Ok((
                row.get::<_, String>(0)?,
                row.get::<_, String>(1)?,
                row.get::<_, Option<i64>>(2)?,
                row.get::<_, Option<i64>>(3)?,
            ))
        })?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    // The last uses are written in batches: those still in memory count too.
    let pending = pending_uses().lock().unwrap_or_else(|e| e.into_inner());
    let served = rows.iter().any(|(token, _, _, used)| {
        used.is_some() || pending.contains_key(&(UseKind::Token, token.clone()))
    });
    let live = rows.iter().any(|(_, kind, revoked, _)| kind == "refresh" && revoked.is_none());
    Ok(live && !served)
}

impl Store {
    pub(crate) fn conn(&self) -> &Connection {
        &self.conn
    }

    pub(crate) fn conn_mut(&mut self) -> &mut Connection {
        &mut self.conn
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, serde::Serialize)]
#[serde(rename_all = "snake_case")]
pub enum KeyScope {
    /// Read and write the memory.
    Memory,
    /// Memory plus the administration tools.
    Admin,
    /// Health ingestion only: the `health_ingest` tool, `vitals_day` records, in the
    /// spaces the key is granted. Nothing else, no reading.
    Health,
}

impl KeyScope {
    pub fn as_str(self) -> &'static str {
        match self {
            KeyScope::Memory => "memory",
            KeyScope::Admin => "admin",
            KeyScope::Health => "health",
        }
    }

    pub fn parse(value: &str) -> Self {
        let value = value.trim();
        if value.eq_ignore_ascii_case("admin") {
            KeyScope::Admin
        } else if value.eq_ignore_ascii_case("health") {
            KeyScope::Health
        } else {
            KeyScope::Memory
        }
    }
}

/// One space a key may touch. `write` true is read and write; `deposit` true with
/// `write` false is deposit only: the key may add notes in the space but read nothing
/// from it; both false is read.
#[derive(Clone, Debug, serde::Serialize)]
pub struct SpaceGrant {
    pub name: String,
    pub write: bool,
    pub deposit: bool,
}

impl SpaceGrant {
    /// `name` (read + write), `name:deposit` (write without read), `name:read` (read only).
    pub fn parse(entry: &str) -> Option<Self> {
        match entry.rsplit_once(':') {
            Some((name, "deposit")) if !name.trim().is_empty() => Some(Self {
                name: name.trim().to_string(),
                write: false,
                deposit: true,
            }),
            Some((name, "read")) if !name.trim().is_empty() => Some(Self {
                name: name.trim().to_string(),
                write: false,
                deposit: false,
            }),
            Some((name, "write")) if !name.trim().is_empty() => Some(Self {
                name: name.trim().to_string(),
                write: true,
                deposit: false,
            }),
            Some(_) => None,
            None if !entry.trim().is_empty() => Some(Self {
                name: entry.trim().to_string(),
                write: true,
                deposit: false,
            }),
            None => None,
        }
    }
}

/// Validate a comma-separated list of space grants and return it in canonical form
/// (blanks dropped, duplicates removed). `None` when the list is empty.
pub fn normalize_space_grants(list: &str) -> std::result::Result<Option<String>, String> {
    let mut seen: Vec<String> = Vec::new();
    for entry in list
        .split(',')
        .map(str::trim)
        .filter(|entry| !entry.is_empty())
    {
        let grant =
            SpaceGrant::parse(entry).ok_or_else(|| format!("Espace invalide : « {entry} »."))?;
        if grant.name.contains(char::is_whitespace) {
            return Err(format!("Espace invalide : « {entry} »."));
        }
        let canonical = entry.to_string();
        if !seen.contains(&canonical) {
            seen.push(canonical);
        }
    }
    Ok(if seen.is_empty() {
        None
    } else {
        Some(seen.join(","))
    })
}

/// What a valid key may do: its account, its scope and its allowed spaces.
#[derive(Clone, Debug, serde::Serialize)]
pub struct KeyAuth {
    pub account: String,
    pub key_id: String,
    pub name: String,
    pub scope: KeyScope,
    pub expires_at: Option<i64>,
    /// `None` means every space of the account.
    pub spaces: Option<Vec<SpaceGrant>>,
    /// Rights carried by an OAuth access token, as space-separated scope names
    /// (`read write deposit`). `None` for an API key, whose rights come from
    /// its scope and its space grants.
    pub rights: Option<String>,
    /// A health key that may also deposit workouts. Off unless granted to that very key.
    pub workouts: bool,
}

/// Une session telle que la page « Mes appareils » la montre. Le jeton n'y est
/// jamais : seul un doigté court permet de désigner la session à fermer.
#[derive(Clone, Debug, serde::Serialize)]
pub struct SessionInfo {
    pub id: String,
    pub created_at: i64,
    pub expires_at: i64,
    pub last_used_at: Option<i64>,
    pub agent: Option<String>,
}

fn session_fingerprint(token: &str) -> String {
    hex(&Sha256::digest(token.as_bytes())[..8])
}

/// Réglages de transcription d'un compte. Le vocabulaire personnel vit ici,
/// en base, jamais dans une ligne de commande ni dans le code.
#[derive(Clone, Debug, serde::Serialize)]
pub struct VoiceSettings {
    pub engine: String,
    pub model: Option<String>,
    pub language: Option<String>,
    pub vocabulary: Option<String>,
    pub threads: i64,
    pub keep_audio: bool,
    pub remote_base: Option<String>,
    /// Secret du moteur distant : jamais journalisé, jamais renvoyé tel quel.
    pub remote_key: Option<String>,
}

/// Un compte sans réglages enregistrés part sur quatre fils, comme la colonne
/// `threads` de la base. Un zéro par défaut sortait de la plage du champ
/// (1 à 16) et le navigateur refusait alors d'envoyer tout le formulaire.
impl Default for VoiceSettings {
    fn default() -> Self {
        Self {
            engine: String::new(),
            model: None,
            language: None,
            vocabulary: None,
            threads: 4,
            keep_audio: false,
            remote_base: None,
            remote_key: None,
        }
    }
}

/// Une tâche de transcription asynchrone.
#[derive(Clone, Debug, serde::Serialize)]
pub struct VoiceTask {
    pub id: String,
    pub account: String,
    pub status: String,
    pub title: String,
    pub space: String,
    pub source_name: String,
    pub mime: String,
    pub size_bytes: i64,
    pub chunk_size: i64,
    pub chunks_done: i64,
    pub engine: String,
    pub keep_audio: bool,
    pub error: Option<String>,
    pub note_id: Option<String>,
    pub created_at: i64,
    pub started_at: Option<i64>,
    pub finished_at: Option<i64>,
}

fn voice_task_row(r: &rusqlite::Row) -> rusqlite::Result<VoiceTask> {
    Ok(VoiceTask {
        id: r.get(0)?,
        account: r.get(1)?,
        status: r.get(2)?,
        title: r.get(3)?,
        space: r.get(4)?,
        source_name: r.get(5)?,
        mime: r.get(6)?,
        size_bytes: r.get(7)?,
        chunk_size: r.get(8)?,
        chunks_done: r.get(9)?,
        engine: r.get(10)?,
        keep_audio: r.get::<_, i64>(11)? != 0,
        error: r.get(12)?,
        note_id: r.get(13)?,
        created_at: r.get(14)?,
        started_at: r.get(15)?,
        finished_at: r.get(16)?,
    })
}

impl KeyAuth {
    /// A local stdio session runs on the machine itself: full trust.
    pub fn local(account: &str) -> Self {
        KeyAuth {
            account: account.to_string(),
            key_id: String::new(),
            name: "stdio".to_string(),
            scope: KeyScope::Admin,
            expires_at: None,
            spaces: None,
            rights: None,
            workouts: false,
        }
    }

    pub fn is_admin(&self) -> bool {
        self.scope == KeyScope::Admin
    }

    /// A genuine write right (not a deposit, not a health-ingest key, not read only).
    pub fn has_write_right(&self) -> bool {
        self.scope != KeyScope::Health && self.has_right(&["write"])
    }

    /// The right to deposit: a write or deposit right, never a health-ingest key
    /// (ingestion of wellbeing records is its own path). The voice endpoints rest
    /// on it, as the note endpoints rest on `writes_space`.
    pub fn has_deposit_right(&self) -> bool {
        self.scope != KeyScope::Health && self.has_right(&["write", "deposit"])
    }

    fn has_right(&self, names: &[&str]) -> bool {
        match &self.rights {
            None => true,
            Some(rights) => rights
                .split_whitespace()
                .any(|right| names.contains(&right)),
        }
    }

    /// Read access to a space. A deposit-only grant gives none.
    pub fn allows_space(&self, space: &str) -> bool {
        if !self.has_right(&["read", "write"]) {
            return false;
        }
        match &self.spaces {
            None => true,
            Some(spaces) => spaces
                .iter()
                .any(|grant| grant.name == space && (grant.write || !grant.deposit)),
        }
    }

    /// Write access to a space. A deposit-only grant gives it.
    pub fn writes_space(&self, space: &str) -> bool {
        if !self.has_right(&["write", "deposit"]) {
            return false;
        }
        match &self.spaces {
            None => true,
            Some(spaces) => spaces
                .iter()
                .any(|grant| grant.name == space && (grant.write || grant.deposit)),
        }
    }

    /// Whether the key has a genuine write grant on the space (a deposit grant does not
    /// count): the check used to pick the default space of `start`.
    pub fn write_grant(&self, space: &str) -> bool {
        if !self.has_right(&["write"]) {
            return false;
        }
        match &self.spaces {
            None => true,
            Some(spaces) => spaces.iter().any(|grant| grant.name == space && grant.write),
        }
    }
}

/// An OAuth client created by dynamic client registration.
#[derive(Clone, Debug, serde::Serialize)]
pub struct OAuthClient {
    pub client_id: String,
    pub name: String,
    pub redirect_uris: Vec<String>,
    pub has_secret: bool,
}

/// A one-time authorization code, after it has been redeemed.
#[derive(Clone, Debug)]
pub struct OAuthCode {
    pub client_id: String,
    pub account: String,
    pub redirect_uri: String,
    pub scopes: String,
    pub challenge: String,
}

#[derive(Clone, Debug, serde::Serialize)]
pub struct KeyInfo {
    pub key_id: String,
    pub name: String,
    pub scope: String,
    pub created_at: i64,
    pub last_used_at: Option<i64>,
    pub expires_at: Option<i64>,
    pub revoked_at: Option<i64>,
    pub spaces: Option<String>,
    /// The added right of a health key to deposit workouts.
    pub workouts: bool,
}

/// Une cle vocale `lv_` telle qu'elle est listee : jamais le hash ni la cle.
#[derive(Clone, Debug, serde::Serialize)]
pub struct VoiceKeyInfo {
    pub id: i64,
    pub name: String,
    pub created_at: i64,
    pub expires_at: Option<i64>,
    pub revoked_at: Option<i64>,
    pub last_used_at: Option<i64>,
    /// Dictation and note deposit, or dictation alone.
    pub deposit: bool,
}

/// Une cle vocale a importer depuis un service de comptes externe : le hash
/// deja calcule (SHA-256 hexa) voyage tel quel, la cle en clair n'existe plus.
#[derive(Clone, Debug)]
pub struct VoiceKeyImport {
    pub owner: String,
    pub name: String,
    pub key_hash: String,
    pub created_at: i64,
    pub expires_at: Option<i64>,
    pub revoked_at: Option<i64>,
    pub last_used_at: Option<i64>,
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
        Self::open_file(path.as_ref(), None)
    }

    pub fn in_memory() -> Result<Self> {
        let conn = Connection::open_in_memory()?;
        conn.busy_timeout(BUSY_TIMEOUT)?;
        Self::from_connection(conn)
    }

    /// Open a database protected by a passphrase (SQLCipher).
    pub fn open_with_key(path: impl AsRef<Path>, passphrase: &str) -> Result<Self> {
        Self::open_file(path.as_ref(), Some(passphrase))
    }

    fn open_file(path: &Path, passphrase: Option<&str>) -> Result<Self> {
        let store = Self::retry_open(|timeout| Self::try_open_file(path, passphrase, timeout))?;
        store.conn.busy_timeout(BUSY_TIMEOUT)?;
        Ok(store)
    }

    fn try_open_file(path: &Path, passphrase: Option<&str>, timeout: Duration) -> Result<Self> {
        let conn = Connection::open(path)?;
        conn.busy_timeout(timeout)?;
        if let Some(key) = passphrase {
            apply_key(&conn, key)?;
            // Force a read so a wrong passphrase fails here, not later.
            conn.query_row("SELECT count(*) FROM sqlite_master", [], |row| {
                row.get::<_, i64>(0)
            })?;
        }
        let mut store = Self::from_connection(conn)?;
        store.key = passphrase.map(str::to_owned);
        Ok(store)
    }

    fn retry_open(mut open: impl FnMut(Duration) -> Result<Self>) -> Result<Self> {
        // WAL cleanup, recovery or a slow checkpoint can hold the lock past one busy
        // window: the handler waits it out, then reports SQLITE_BUSY. Reopen with a
        // fresh connection; each attempt gets its own full window.
        const ATTEMPTS: u32 = 3;
        for attempt in 0..ATTEMPTS {
            let result = open(BUSY_TIMEOUT);
            match result {
                Err(Error::Sqlite(ref err))
                    if err.sqlite_error_code() == Some(rusqlite::ErrorCode::DatabaseBusy)
                        && attempt + 1 < ATTEMPTS =>
                {
                    std::thread::sleep(Duration::from_millis(50));
                }
                _ => return result,
            }
        }
        unreachable!("every attempt returns")
    }

    /// A second, read-only connection on the same database file (WAL: it never waits for the
    /// writer and the writer never waits for it). `None` for an in-memory database.
    pub fn open_reader(&self) -> Result<Option<Store>> {
        let Some(path) = self.conn.path().filter(|p| !p.is_empty()).map(str::to_owned) else {
            return Ok(None);
        };
        let conn = Connection::open_with_flags(
            &path,
            rusqlite::OpenFlags::SQLITE_OPEN_READ_WRITE | rusqlite::OpenFlags::SQLITE_OPEN_NO_MUTEX,
        )?;
        if let Some(key) = &self.key {
            apply_key(&conn, key)?;
        }
        conn.busy_timeout(BUSY_TIMEOUT)?;
        // Reads only: a reader that tried to write would queue behind the single writer.
        conn.execute_batch("PRAGMA query_only = ON;")?;
        Ok(Some(Store { conn, key: self.key.clone() }))
    }

    /// Whether the database at `path` is SQLCipher-encrypted. One place for the
    /// check used by the site and the CLI.
    pub fn is_encrypted(path: impl AsRef<Path>) -> bool {
        matches!(Self::detect_storage(path), Ok(StorageKind::SqlCipher))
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

    /// Write an encrypted copy of this plaintext database (SQLCipher export).
    pub fn export_encrypted(&self, target: impl AsRef<Path>, key: &str) -> Result<()> {
        let target = target.as_ref();
        if target.exists() {
            return Err(Error::Invalid(format!(
                "target already exists: {}",
                target.display()
            )));
        }
        let path = target.display().to_string().replace('\'', "''");
        let key = key.replace('\'', "''");
        self.conn.execute_batch(&format!(
            "ATTACH DATABASE '{path}' AS encrypted KEY '{key}';
             SELECT sqlcipher_export('encrypted');
             DETACH DATABASE encrypted;"
        ))?;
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
        self.conn.execute_batch(&format!(
            "ATTACH DATABASE '{escaped}' AS plaintext KEY '';
             SELECT sqlcipher_export('plaintext');
             DETACH DATABASE plaintext;"
        ))?;
        Ok(())
    }

    /// Write a plain SQLite copy from an encrypted database (the reverse of
    /// [`Store::export_encrypted`]). Used when the user switches back from
    /// SQLCipher to SQLite; the journal is copied as-is.
    pub fn decrypt_to(&self, target: impl AsRef<Path>) -> Result<()> {
        self.export_plain(target)
    }

    fn from_connection(conn: Connection) -> Result<Self> {
        conn.execute_batch(SCHEMA)?;
        conn.execute_batch(crate::cards::CARD_SCHEMA)?;
        let version: Option<i64> = conn
            .query_row("SELECT version FROM schema_version LIMIT 1", [], |row| {
                row.get(0)
            })
            .optional()?;
        if version.is_none() {
            conn.execute("INSERT INTO schema_version (version) VALUES (1)", [])?;
        }
        // Migrate an instance created before multiple keys existed.
        for (column, ddl) in [
            ("key_id", "ALTER TABLE api_keys ADD COLUMN key_id TEXT"),
            ("name", "ALTER TABLE api_keys ADD COLUMN name TEXT"),
            (
                "scope",
                "ALTER TABLE api_keys ADD COLUMN scope TEXT NOT NULL DEFAULT 'memory'",
            ),
            ("expires_at", "ALTER TABLE api_keys ADD COLUMN expires_at INTEGER"),
            ("last_used_at", "ALTER TABLE api_keys ADD COLUMN last_used_at INTEGER"),
            ("spaces", "ALTER TABLE api_keys ADD COLUMN spaces TEXT"),
            ("workouts", "ALTER TABLE api_keys ADD COLUMN workouts INTEGER NOT NULL DEFAULT 0"),
        ] {
            ensure_column(&conn, "api_keys", column, ddl)?;
        }
        for (column, ddl) in [
            ("replaced_at", "ALTER TABLE oauth_tokens ADD COLUMN replaced_at INTEGER"),
            ("replaces", "ALTER TABLE oauth_tokens ADD COLUMN replaces TEXT"),
        ] {
            ensure_column(&conn, "oauth_tokens", column, ddl)?;
        }
        for (column, ddl) in [
            ("password_hash", "ALTER TABLE accounts ADD COLUMN password_hash TEXT"),
            ("password_set_at", "ALTER TABLE accounts ADD COLUMN password_set_at INTEGER"),
            ("totp_secret", "ALTER TABLE accounts ADD COLUMN totp_secret TEXT"),
            ("totp_confirmed", "ALTER TABLE accounts ADD COLUMN totp_confirmed INTEGER NOT NULL DEFAULT 0"),
        ] {
            ensure_column(&conn, "accounts", column, ddl)?;
        }
        // A key from before the choice existed could deposit: it still can. The
        // default says so, for a row an older server writes too.
        ensure_column(
            &conn,
            "voice_keys",
            "deposit",
            "ALTER TABLE voice_keys ADD COLUMN deposit INTEGER NOT NULL DEFAULT 1",
        )?;
        // Une tâche peut revenir : la colonne dit à quel rythme, rien si elle ne revient pas.
        ensure_column(
            &conn,
            "cards",
            "repeats",
            "ALTER TABLE cards ADD COLUMN repeats TEXT",
        )?;
        // Une session se souvient de sa derniere utilisation et de l appareil qui
        // l a ouverte : la page « Mes appareils » ne peut rien dire sans cela.
        for (column, ddl) in [
            ("last_used_at", "ALTER TABLE sessions ADD COLUMN last_used_at INTEGER"),
            ("agent", "ALTER TABLE sessions ADD COLUMN agent TEXT"),
        ] {
            ensure_column(&conn, "sessions", column, ddl)?;
        }
        // Migration backfills: only take a write lock when there is actually
        // something to backfill, so a fresh database opens without locking.
        let needs_key_id: i64 = conn
            .query_row("SELECT count(*) FROM api_keys WHERE key_id IS NULL", [], |r| r.get(0))?;
        if needs_key_id > 0 {
            conn.execute(
                "UPDATE api_keys SET key_id = lower(hex(randomblob(8))) WHERE key_id IS NULL",
                [],
            )?;
        }
        let needs_name: i64 = conn
            .query_row("SELECT count(*) FROM api_keys WHERE name IS NULL", [], |r| r.get(0))?;
        if needs_name > 0 {
            conn.execute(
                "UPDATE api_keys SET name = coalesce(name, label, 'clé') WHERE name IS NULL",
                [],
            )?;
        }
        let needs_scope: i64 = conn
            .query_row("SELECT count(*) FROM api_keys WHERE scope IS NULL OR scope = ''", [], |r| r.get(0))?;
        if needs_scope > 0 {
            conn.execute("UPDATE api_keys SET scope = 'admin' WHERE scope IS NULL OR scope = ''", [])?;
        }
        Ok(Store { conn, key: None })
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


    pub fn account_email(&self, account: &str) -> Result<Option<String>> {
        self.conn
            .query_row(
                "SELECT email FROM accounts WHERE id = ?1",
                params![account],
                |row| row.get::<_, Option<String>>(0),
            )
            .optional()
            .map(|value| value.flatten())
            .map_err(Error::from)
    }

    /// The account's email is optional: passing None clears it.
    pub fn set_email(&self, account: &str, email: Option<&str>) -> Result<()> {
        self.conn.execute(
            "UPDATE accounts SET email = ?2 WHERE id = ?1",
            params![account, email],
        )?;
        Ok(())
    }

    pub fn account_created_at(&self, account: &str) -> Result<Option<i64>> {
        self.conn
            .query_row(
                "SELECT created_at FROM accounts WHERE id = ?1",
                params![account],
                |row| row.get(0),
            )
            .optional()
            .map_err(Error::from)
    }

    /// Signs out every other browser after a password change, keeping the
    /// session that made the change.
    pub fn delete_other_sessions(&self, account: &str, keep: &str) -> Result<usize> {
        self.conn
            .execute(
                "DELETE FROM sessions WHERE account = ?1 AND token <> ?2",
                params![account, keep],
            )
            .map_err(Error::from)
    }

    pub fn password_hash(&self, account: &str) -> Result<Option<String>> {
        self.conn
            .query_row(
                "SELECT password_hash FROM accounts WHERE id = ?1",
                params![account],
                |row| row.get::<_, Option<String>>(0),
            )
            .optional()
            .map(|value| value.flatten())
            .map_err(Error::from)
    }

    pub fn set_password(&self, account: &str, hash: &str) -> Result<()> {
        self.conn.execute(
            "UPDATE accounts SET password_hash = ?2, password_set_at = ?3 WHERE id = ?1",
            params![account, hash, now()],
        )?;
        Ok(())
    }

    pub fn replace_recovery_codes(&self, account: &str, hashes: &[String]) -> Result<()> {
        let tx = self.conn.unchecked_transaction()?;
        tx.execute("DELETE FROM recovery_codes WHERE account = ?1", params![account])?;
        for hash in hashes {
            tx.execute(
                "INSERT INTO recovery_codes (account, code_hash, created_at) VALUES (?1, ?2, ?3)",
                params![account, hash, now()],
            )?;
        }
        tx.commit()?;
        Ok(())
    }

    pub fn recovery_code_hashes(&self, account: &str) -> Result<Vec<String>> {
        self.recovery_code_hashes_younger_than(account, RECOVERY_CODE_TTL)
    }

    /// Codes encore utilisables : non consommés et créés depuis moins de `ttl` secondes.
    /// Un code plus vieux n'ouvre plus rien, il ne le fait pas savoir : même refus qu'un
    /// mauvais code.
    pub fn recovery_code_hashes_younger_than(&self, account: &str, ttl: i64) -> Result<Vec<String>> {
        let mut statement = self.conn.prepare(
            "SELECT code_hash FROM recovery_codes
             WHERE account = ?1 AND used_at IS NULL AND created_at >= ?2",
        )?;
        let rows = statement.query_map(params![account, now() - ttl], |row| row.get::<_, String>(0))?;
        rows.collect::<rusqlite::Result<Vec<_>>>().map_err(Error::from)
    }

    pub fn consume_recovery_code(&self, account: &str, hash: &str) -> Result<bool> {
        let changed = self.conn.execute(
            "UPDATE recovery_codes SET used_at = ?3
             WHERE account = ?1 AND code_hash = ?2 AND used_at IS NULL",
            params![account, hash, now()],
        )?;
        Ok(changed > 0)
    }

    pub fn set_totp_secret(&self, account: &str, secret: &str) -> Result<()> {
        self.conn.execute(
            "UPDATE accounts SET totp_secret = ?2, totp_confirmed = 0 WHERE id = ?1",
            params![account, secret],
        )?;
        Ok(())
    }

    pub fn confirm_totp(&self, account: &str) -> Result<()> {
        self.conn.execute(
            "UPDATE accounts SET totp_confirmed = 1 WHERE id = ?1",
            params![account],
        )?;
        Ok(())
    }

    pub fn totp_state(&self, account: &str) -> Result<(Option<String>, bool)> {
        self.conn
            .query_row(
                "SELECT totp_secret, totp_confirmed FROM accounts WHERE id = ?1",
                params![account],
                |row| Ok((row.get(0)?, row.get::<_, i64>(1)? != 0)),
            )
            .optional()
            .map(|value| value.unwrap_or((None, false)))
            .map_err(Error::from)
    }


    pub fn create_invite(&self, created_by: &str, ttl_seconds: i64) -> Result<String> {
        let token = uuid::Uuid::new_v4().simple().to_string();
        let now = now();
        self.conn.execute(
            "INSERT INTO invites (token, created_by, created_at, expires_at) VALUES (?1, ?2, ?3, ?4)",
            params![token, created_by, now, now + ttl_seconds],
        )?;
        Ok(token)
    }

    pub fn list_invites(&self) -> Result<Vec<(String, i64, Option<i64>, Option<String>)>> {
        let mut statement = self.conn.prepare(
            "SELECT token, expires_at, used_at, used_by FROM invites ORDER BY created_at DESC",
        )?;
        let rows = statement.query_map([], |row| {
            Ok((row.get(0)?, row.get(1)?, row.get(2)?, row.get(3)?))
        })?;
        rows.collect::<rusqlite::Result<Vec<_>>>().map_err(Error::from)
    }

    pub fn revoke_invite(&self, token: &str) -> Result<bool> {
        let changed = self
            .conn
            .execute("DELETE FROM invites WHERE token = ?1 AND used_at IS NULL", params![token])?;
        Ok(changed > 0)
    }

    /// Consume an invite; returns false when unknown, expired or already used.
    pub fn consume_invite(&self, token: &str, account: &str) -> Result<bool> {
        let changed = self.conn.execute(
            "UPDATE invites SET used_at = ?3, used_by = ?4
             WHERE token = ?1 AND used_at IS NULL AND expires_at > ?2",
            params![token, now(), now(), account],
        )?;
        Ok(changed > 0)
    }


    pub fn add_provider(
        &self,
        name: &str,
        base_url: &str,
        model: &str,
        key_cipher: &str,
    ) -> Result<String> {
        let id = uuid::Uuid::new_v4().simple().to_string()[..16].to_string();
        self.conn.execute(
            "INSERT INTO providers (id, name, base_url, model, key_cipher, created_at)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
            params![id, name, base_url, model, key_cipher, now()],
        )?;
        Ok(id)
    }

    pub fn list_providers(&self) -> Result<Vec<(String, String, String, String, String, Option<String>)>> {
        let mut statement = self.conn.prepare(
            "SELECT id, name, base_url, model, state, last_error FROM providers ORDER BY created_at ASC",
        )?;
        let rows = statement.query_map([], |row| {
            Ok((
                row.get(0)?,
                row.get(1)?,
                row.get(2)?,
                row.get(3)?,
                row.get(4)?,
                row.get(5)?,
            ))
        })?;
        rows.collect::<rusqlite::Result<Vec<_>>>().map_err(Error::from)
    }

    pub fn provider_cipher(&self, id: &str) -> Result<Option<(String, String)>> {
        self.conn
            .query_row(
                "SELECT key_cipher, base_url FROM providers WHERE id = ?1",
                params![id],
                |row| Ok((row.get(0)?, row.get(1)?)),
            )
            .optional()
            .map_err(Error::from)
    }

    pub fn set_provider_state(&self, id: &str, state: &str, error: Option<&str>) -> Result<()> {
        self.conn.execute(
            "UPDATE providers SET state = ?2, last_error = ?3 WHERE id = ?1",
            params![id, state, error],
        )?;
        Ok(())
    }

    pub fn delete_provider(&self, id: &str) -> Result<bool> {
        Ok(self
            .conn
            .execute("DELETE FROM providers WHERE id = ?1", params![id])?
            > 0)
    }


    pub fn add_proposal(
        &self,
        account: &str,
        kind: &str,
        space: &str,
        note_id: &str,
        payload: &serde_json::Value,
    ) -> Result<String> {
        let id = uuid::Uuid::new_v4().simple().to_string()[..16].to_string();
        self.conn.execute(
            "INSERT INTO proposals (id, account, kind, space, note_id, payload, created_at)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)",
            params![id, account, kind, space, note_id, payload.to_string(), now()],
        )?;
        Ok(id)
    }

    /// Adds many proposals in ONE transaction (a single disk sync), for the janitor.
    pub fn add_proposals(
        &self,
        account: &str,
        rows: &[(&'static str, String, String, serde_json::Value)],
    ) -> Result<usize> {
        let tx = self.conn.unchecked_transaction()?;
        {
            let mut statement = tx.prepare(
                "INSERT INTO proposals (id, account, kind, space, note_id, payload, created_at)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)",
            )?;
            let at = now();
            for (kind, space, note_id, payload) in rows {
                let id = uuid::Uuid::new_v4().simple().to_string()[..16].to_string();
                statement.execute(params![id, account, kind, space, note_id, payload.to_string(), at])?;
            }
        }
        tx.commit()?;
        Ok(rows.len())
    }

    pub fn list_proposals(&self, account: &str) -> Result<Vec<(String, String, String, String, serde_json::Value, String)>> {
        let mut statement = self.conn.prepare(
            "SELECT id, kind, space, note_id, payload, status FROM proposals
             WHERE account = ?1 ORDER BY created_at ASC",
        )?;
        let rows = statement.query_map(params![account], |row| {
            let payload: String = row.get(4)?;
            Ok((
                row.get(0)?,
                row.get(1)?,
                row.get(2)?,
                row.get(3)?,
                serde_json::from_str(&payload).unwrap_or(serde_json::Value::Null),
                row.get(5)?,
            ))
        })?;
        rows.collect::<rusqlite::Result<Vec<_>>>().map_err(Error::from)
    }

    pub fn proposal(
        &self,
        account: &str,
        id: &str,
    ) -> Result<Option<(String, String, String, serde_json::Value, String)>> {
        self.conn
            .query_row(
                "SELECT kind, space, note_id, payload, status FROM proposals WHERE account = ?1 AND id = ?2",
                params![account, id],
                |row| {
                    let payload: String = row.get(3)?;
                    Ok((
                        row.get(0)?,
                        row.get(1)?,
                        row.get(2)?,
                        serde_json::from_str(&payload).unwrap_or(serde_json::Value::Null),
                        row.get(4)?,
                    ))
                },
            )
            .optional()
            .map_err(Error::from)
    }

    pub fn set_proposal_status(&self, account: &str, id: &str, status: &str) -> Result<bool> {
        Ok(self.conn.execute(
            "UPDATE proposals SET status = ?3 WHERE account = ?1 AND id = ?2 AND status = 'propose'",
            params![account, id, status],
        )? > 0)
    }

    /// Remove at most one batch, so a large proposal refresh can release the writer lock.
    pub fn clear_proposals_batch(&self, account: &str, limit: u32) -> Result<usize> {
        Ok(self.conn.execute(
            "DELETE FROM proposals WHERE rowid IN (
                 SELECT rowid FROM proposals WHERE account = ?1 LIMIT ?2
             )",
            params![account, limit],
        )?)
    }

    pub fn clear_proposals(&self, account: &str) -> Result<()> {
        self.conn
            .execute("DELETE FROM proposals WHERE account = ?1", params![account])?;
        Ok(())
    }

    pub fn account_count(&self) -> Result<i64> {
        Ok(self.conn.query_row("SELECT COUNT(*) FROM accounts", [], |row| row.get(0))?)
    }

    /// All account names, oldest first.
    pub fn accounts(&self) -> Result<Vec<String>> {
        let mut statement = self
            .conn
            .prepare("SELECT id FROM accounts ORDER BY created_at ASC, id ASC")?;
        let rows = statement.query_map([], |row| row.get::<_, String>(0))?;
        let mut out = Vec::new();
        for row in rows {
            out.push(row?);
        }
        Ok(out)
    }

    /// Administrators: the owner, plus every account the owner promoted.
    pub fn account_is_admin(&self, account: &str) -> Result<bool> {
        if self.owner()?.as_deref() == Some(account) {
            return Ok(true);
        }
        Ok(self.setting(&format!("admin:{account}"))?.as_deref() == Some("1"))
    }

    pub fn set_admin(&self, account: &str, admin: bool) -> Result<()> {
        self.set_setting(&format!("admin:{account}"), if admin { "1" } else { "0" })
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

    /// Notes the use of a session, at most once every five minutes so a page view
    /// does not mean a write, and keeps the first device that opened it.
    pub fn touch_session(&self, token: &str, at: i64, agent: Option<&str>) -> Result<()> {
        self.conn.execute(
            "UPDATE sessions SET last_used_at = ?2
             WHERE token = ?1 AND (last_used_at IS NULL OR last_used_at < ?2 - 300)",
            params![token, at],
        )?;
        if let Some(agent) = agent.map(str::trim).filter(|a| !a.is_empty()) {
            self.conn.execute(
                "UPDATE sessions SET agent = ?2 WHERE token = ?1 AND agent IS NULL",
                params![token, &agent[..agent.len().min(120)]],
            )?;
        }
        Ok(())
    }

    /// The sessions of one account, the open ones first. A session is shown by a
    /// short fingerprint, never by its token: a page must not hand out a way in.
    pub fn sessions_of(&self, account: &str, now: i64) -> Result<Vec<SessionInfo>> {
        let mut statement = self.conn.prepare(
            "SELECT token, created_at, expires_at, last_used_at, agent
             FROM sessions WHERE account = ?1 AND expires_at > ?2
             ORDER BY coalesce(last_used_at, created_at) DESC",
        )?;
        let rows = statement.query_map(params![account, now], |row| {
            let token: String = row.get(0)?;
            Ok(SessionInfo {
                id: session_fingerprint(&token),
                created_at: row.get(1)?,
                expires_at: row.get(2)?,
                last_used_at: row.get(3)?,
                agent: row.get(4)?,
            })
        })?;
        let mut list = Vec::new();
        for row in rows {
            list.push(row?);
        }
        Ok(list)
    }

    /// Closes one session of this account, given its fingerprint. A session of
    /// another account is simply not found.
    pub fn close_session(&self, account: &str, id: &str) -> Result<bool> {
        let mut statement = self
            .conn
            .prepare("SELECT token FROM sessions WHERE account = ?1")?;
        let rows = statement.query_map(params![account], |row| row.get::<_, String>(0))?;
        let mut tokens = Vec::new();
        for row in rows {
            tokens.push(row?);
        }
        for token in tokens {
            if session_fingerprint(&token) == id {
                self.delete_session(&token)?;
                return Ok(true);
            }
        }
        Ok(false)
    }

    /// Compte Scribe lie a un identifiant Loculus (le `sub` du jeton d'identite).
    pub fn identity_account(&self, sub: &str) -> Result<Option<String>> {
        self.conn
            .query_row("SELECT account FROM identities WHERE sub = ?1", params![sub], |row| row.get(0))
            .optional()
            .map_err(Error::from)
    }

    /// Identifiant Loculus lie a un compte, s'il y en a un.
    pub fn account_identity(&self, account: &str) -> Result<Option<String>> {
        self.conn
            .query_row("SELECT sub FROM identities WHERE account = ?1", params![account], |row| row.get(0))
            .optional()
            .map_err(Error::from)
    }

    /// Lie un identifiant Loculus a un compte. Refuse si l'un ou l'autre est deja lie.
    pub fn bind_identity(&self, sub: &str, account: &str, email: Option<&str>) -> Result<()> {
        if self.account_identity(account)?.is_some() {
            return Err(Error::Invalid("account already linked".into()));
        }
        self.conn.execute(
            "INSERT INTO identities (sub, account, email, created_at) VALUES (?1, ?2, ?3, ?4)",
            params![sub, account, email, now()],
        )?;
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
        self.create_key_full(account, label.unwrap_or("clé"), "admin", None, None)
            .map(|(key, _)| key)
    }

    pub fn create_key_full(
        &self,
        account: &str,
        name: &str,
        scope: &str,
        expires_at: Option<i64>,
        spaces: Option<&str>,
    ) -> Result<(String, String)> {
        if !self.account_exists(account)? {
            return Err(Error::NotFound(format!("account {account}")));
        }
        let key = format!("ark_{}", uuid::Uuid::new_v4().simple());
        let key_id = uuid::Uuid::new_v4().simple().to_string()[..16].to_string();
        self.conn.execute(
            "INSERT INTO api_keys (key_hash, account, label, created_at, key_id, name, scope, expires_at, spaces)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9)",
            params![
                hash_key(&key),
                account,
                name,
                now(),
                key_id,
                name,
                scope,
                expires_at,
                spaces
            ],
        )?;
        Ok((key, key_id))
    }

    /// Ecrit en lot les dates de derniere utilisation notees en memoire. Appele hors du chemin
    /// d'authentification, par une tache de fond. Renvoie le nombre de lignes ecrites.
    pub fn flush_key_uses(&self) -> Result<usize> {
        let batch: Vec<(UseKind, String, i64)> = {
            let mut map = pending_uses().lock().unwrap_or_else(|e| e.into_inner());
            map.iter_mut()
                .filter(|(_, entry)| !entry.written)
                .map(|((kind, hash), entry)| {
                    entry.written = true;
                    (*kind, hash.clone(), entry.at)
                })
                .collect()
        };
        for (kind, hash, at) in &batch {
            let sql = match kind {
                UseKind::Key => {
                    "UPDATE api_keys SET last_used_at = ?2
                     WHERE key_hash = ?1 AND (last_used_at IS NULL OR last_used_at < ?2)"
                }
                UseKind::Token => {
                    "UPDATE oauth_tokens SET last_used_at = ?2
                     WHERE token_hash = ?1 AND (last_used_at IS NULL OR last_used_at < ?2)"
                }
                UseKind::VoiceKey => {
                    "UPDATE voice_keys SET last_used_at = ?2
                     WHERE key_hash = ?1 AND (last_used_at IS NULL OR last_used_at < ?2)"
                }
            };
            self.conn.execute(sql, params![hash, at])?;
        }
        Ok(batch.len())
    }

    /// Resolve a plaintext key to its account, scope and allowed spaces.
    /// Expired and revoked keys resolve to `None`.
    pub fn account_for_key(&self, key: &str) -> Result<Option<KeyAuth>> {
        if !key.starts_with("ark_") {
            return Ok(None);
        }
        let hash = hash_key(key);
        let row: Option<(String, String, Option<String>, Option<String>, Option<String>, Option<i64>, bool)> = self
            .conn
            .query_row(
                "SELECT account, scope, name, key_id, spaces, expires_at, workouts FROM api_keys
                 WHERE key_hash = ?1 AND revoked_at IS NULL
                   AND (expires_at IS NULL OR expires_at > ?2)",
                params![hash, now()],
                |row| {
                    Ok((
                        row.get(0)?,
                        row.get(1)?,
                        row.get(2)?,
                        row.get(3)?,
                        row.get(4)?,
                        row.get(5)?,
                        row.get(6)?,
                    ))
                },
            )
            .optional()?;
        let Some((account, scope, name, key_id, spaces, expires_at, workouts)) = row else {
            return Ok(None);
        };
        note_use(UseKind::Key, &hash);
        let scope = KeyScope::parse(scope.as_str());
        Ok(Some(KeyAuth {
            account,
            key_id: key_id.unwrap_or_default(),
            name: name.unwrap_or_else(|| "clé".to_string()),
            scope,
            expires_at,
            spaces: spaces.and_then(|list| {
                let parsed: Vec<SpaceGrant> = list
                    .split(',')
                    .filter_map(SpaceGrant::parse)
                    .collect();
                if parsed.is_empty() {
                    None
                } else {
                    Some(parsed)
                }
            }),
            rights: None,
            workouts: workouts && scope == KeyScope::Health,
        }))
    }

    pub fn list_keys(&self, account: &str) -> Result<Vec<KeyInfo>> {
        let mut statement = self.conn.prepare(
            "SELECT key_id, name, scope, created_at, last_used_at, expires_at, revoked_at, spaces, workouts
             FROM api_keys WHERE account = ?1 ORDER BY created_at ASC",
        )?;
        let rows = statement.query_map(params![account], |row| {
            Ok(KeyInfo {
                key_id: row.get::<_, Option<String>>(0)?.unwrap_or_default(),
                name: row.get::<_, Option<String>>(1)?.unwrap_or_default(),
                scope: row.get::<_, Option<String>>(2)?.unwrap_or_else(|| "memory".into()),
                created_at: row.get(3)?,
                last_used_at: row.get(4)?,
                expires_at: row.get(5)?,
                revoked_at: row.get(6)?,
                spaces: row.get(7)?,
                workouts: row.get(8)?,
            })
        })?;
        rows.collect::<rusqlite::Result<Vec<_>>>().map_err(Error::from)
    }

    /// Cree une cle vocale `lv_` : seul le hash SHA-256 est stocke, la cle en
    /// clair est renvoyee une seule fois. `days` a None : la cle n'expire pas.
    /// `deposit` : la cle depose aussi des notes ; sinon elle transcrit seulement.
    pub fn voice_key_create(&self, owner: &str, name: &str, days: Option<i64>, deposit: bool) -> Result<String> {
        let name = name.trim();
        let name = if name.is_empty() { "cle vocale" } else { name };
        let key = format!("lv_{}", uuid::Uuid::new_v4().simple());
        let expires_at = days.map(|days| now() + days * 86400);
        self.conn.execute(
            "INSERT INTO voice_keys (owner, name, key_hash, created_at, expires_at, deposit)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
            params![owner, name, hash_key(&key), now(), expires_at, deposit],
        )?;
        Ok(key)
    }

    /// Change le droit d'une cle vocale encore valable : dictee seule, ou dictee
    /// et depot de notes. Faux quand la cle est inconnue ou deja revoquee.
    pub fn voice_key_set_deposit(&self, owner: &str, id: i64, deposit: bool) -> Result<bool> {
        let changed = self.conn.execute(
            "UPDATE voice_keys SET deposit = ?3 WHERE owner = ?1 AND id = ?2 AND revoked_at IS NULL",
            params![owner, id, deposit],
        )?;
        Ok(changed > 0)
    }

    /// Vrai quand cette cle vocale, tenue par ce serveur, peut deposer des notes.
    /// Une cle inconnue ne le peut pas.
    pub fn voice_key_may_deposit(&self, key: &str) -> Result<bool> {
        if !key.starts_with("lv_") || key.len() > 80 {
            return Ok(false);
        }
        let deposit: Option<bool> = self
            .conn
            .query_row(
                "SELECT deposit FROM voice_keys WHERE key_hash = ?1",
                params![hash_key(key)],
                |row| row.get(0),
            )
            .optional()?;
        Ok(deposit.unwrap_or(false))
    }

    /// Les cles vocales d'un proprietaire, sans le hash ni la cle.
    pub fn voice_keys_list(&self, owner: &str) -> Result<Vec<VoiceKeyInfo>> {
        let mut statement = self.conn.prepare(
            "SELECT id, name, created_at, expires_at, revoked_at, last_used_at, deposit
             FROM voice_keys WHERE owner = ?1 ORDER BY id DESC",
        )?;
        let rows = statement.query_map(params![owner], |row| {
            Ok(VoiceKeyInfo {
                id: row.get(0)?,
                name: row.get(1)?,
                created_at: row.get(2)?,
                expires_at: row.get(3)?,
                revoked_at: row.get(4)?,
                last_used_at: row.get(5)?,
                deposit: row.get(6)?,
            })
        })?;
        rows.collect::<rusqlite::Result<Vec<_>>>().map_err(Error::from)
    }

    /// Revoque une cle vocale : une cle revoquee ou deja expiree reste refusee.
    pub fn voice_key_revoke(&self, owner: &str, id: i64) -> Result<bool> {
        let changed = self.conn.execute(
            "UPDATE voice_keys SET revoked_at = ?3 WHERE owner = ?1 AND id = ?2 AND revoked_at IS NULL",
            params![owner, id, now()],
        )?;
        Ok(changed > 0)
    }

    /// Verifie une cle vocale localement : active si le hash existe et qu'elle
    /// n'est ni revoquee ni expiree. Renvoie son proprietaire, note la derniere
    /// utilisation. Jamais la cle ni le hash hors de la base.
    pub fn voice_key_local_active(&self, key: &str) -> Result<Option<String>> {
        if !key.starts_with("lv_") || key.len() > 80 {
            return Ok(None);
        }
        let hash = hash_key(key);
        let owner: Option<String> = self
            .conn
            .query_row(
                "SELECT owner FROM voice_keys WHERE key_hash = ?1
                   AND revoked_at IS NULL AND (expires_at IS NULL OR expires_at > ?2)",
                params![hash, now()],
                |row| row.get(0),
            )
            .optional()?;
        // La derniere utilisation est notee en memoire, ecrite en lot : ce
        // chemin passe par un lecteur en lecture seule, il n ecrit jamais.
        if owner.is_some() {
            note_use(UseKind::VoiceKey, &hash);
        }
        Ok(owner)
    }

    /// Une cle vocale connue de cette base, active ou non : revoquee ou expiree ici, elle ne doit pas
    /// repasser par le service de comptes (qui ignore la revocation faite ici).
    pub fn voice_key_known(&self, key: &str) -> Result<bool> {
        if !key.starts_with("lv_") || key.len() > 80 {
            return Ok(false);
        }
        let found: Option<i64> = self
            .conn
            .query_row(
                "SELECT id FROM voice_keys WHERE key_hash = ?1",
                params![hash_key(key)],
                |row| row.get(0),
            )
            .optional()?;
        Ok(found.is_some())
    }

    /// Importe des cles vocales depuis un service de comptes externe, hash par
    /// hash : les cles valables restent valables, les revoquees et expirees
    /// restent refusees. Idempotent : une cle deja presente est ignoree.
    /// Renvoie (importees, ignorees).
    pub fn voice_keys_import(&self, rows: &[VoiceKeyImport]) -> Result<(usize, usize)> {
        let mut imported = 0;
        let mut skipped = 0;
        for row in rows {
            if row.key_hash.trim().is_empty() {
                skipped += 1;
                continue;
            }
            let exists: Option<i64> = self
                .conn
                .query_row(
                    "SELECT id FROM voice_keys WHERE key_hash = ?1",
                    params![row.key_hash],
                    |r| r.get(0),
                )
                .optional()?;
            if exists.is_some() {
                skipped += 1;
                continue;
            }
            self.conn.execute(
                "INSERT INTO voice_keys (owner, name, key_hash, created_at, expires_at, revoked_at, last_used_at)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)",
                params![
                    row.owner,
                    row.name,
                    row.key_hash,
                    row.created_at,
                    row.expires_at,
                    row.revoked_at,
                    row.last_used_at
                ],
            )?;
            imported += 1;
        }
        Ok((imported, skipped))
    }

    pub fn active_admin_keys(&self, account: &str) -> Result<i64> {
        Ok(self.conn.query_row(
            "SELECT COUNT(*) FROM api_keys
             WHERE account = ?1 AND revoked_at IS NULL AND scope = 'admin'
               AND (expires_at IS NULL OR expires_at > ?2)",
            params![account, now()],
            |row| row.get(0),
        )?)
    }

    pub fn revoke_key_id(&self, account: &str, key_id: &str) -> Result<bool> {
        let changed = self.conn.execute(
            "UPDATE api_keys SET revoked_at = ?3
             WHERE account = ?1 AND key_id = ?2 AND revoked_at IS NULL",
            params![account, key_id, now()],
        )?;
        Ok(changed > 0)
    }

    pub fn set_key_expiry(
        &self,
        account: &str,
        key_id: &str,
        expires_at: Option<i64>,
    ) -> Result<bool> {
        let changed = self.conn.execute(
            "UPDATE api_keys SET expires_at = ?3 WHERE account = ?1 AND key_id = ?2",
            params![account, key_id, expires_at],
        )?;
        Ok(changed > 0)
    }

    /// Replace the space grants of one active key. Nothing else of the key changes. The caller
    /// validates the list: an empty one would read back as every space.
    pub fn set_key_spaces(&self, account: &str, key_id: &str, spaces: &str) -> Result<bool> {
        if spaces.split(',').all(|entry| entry.trim().is_empty()) {
            return Err(Error::Invalid("empty space list".into()));
        }
        let changed = self.conn.execute(
            "UPDATE api_keys SET spaces = ?3
             WHERE account = ?1 AND key_id = ?2 AND revoked_at IS NULL",
            params![account, key_id, spaces],
        )?;
        Ok(changed > 0)
    }

    /// Give one active health key the right to deposit workouts, or take it back. Nothing changes,
    /// and `false` comes back, for a key of another scope or a revoked key.
    pub fn set_key_workouts(&self, account: &str, key_id: &str, allowed: bool) -> Result<bool> {
        let changed = self.conn.execute(
            "UPDATE api_keys SET workouts = ?3
             WHERE account = ?1 AND key_id = ?2 AND scope = 'health' AND revoked_at IS NULL",
            params![account, key_id, allowed],
        )?;
        Ok(changed > 0)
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

    // --- OAuth 2.1: clients, authorization codes and tokens -----------------

    /// Store a client created by dynamic client registration. The caller keeps
    /// the plaintext secret; only its hash is stored.
    pub fn oauth_add_client(
        &self,
        name: &str,
        redirect_uris: &[String],
        secret_hash: Option<&str>,
    ) -> Result<String> {
        let client_id = format!("arcula_{}", uuid::Uuid::new_v4().simple());
        self.conn.execute(
            "INSERT INTO oauth_clients (client_id, name, redirect_uris, secret_hash, created_at)
             VALUES (?1, ?2, ?3, ?4, ?5)",
            params![client_id, name, redirect_uris.join(" "), secret_hash, now()],
        )?;
        Ok(client_id)
    }

    pub fn oauth_client(&self, client_id: &str) -> Result<Option<OAuthClient>> {
        let row: Option<(String, String, String, Option<String>)> = self
            .conn
            .query_row(
                "SELECT client_id, name, redirect_uris, secret_hash
                 FROM oauth_clients WHERE client_id = ?1",
                params![client_id],
                |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?, row.get(3)?)),
            )
            .optional()?;
        Ok(row.map(|(client_id, name, uris, secret)| OAuthClient {
            client_id,
            name,
            redirect_uris: uris.split_whitespace().map(str::to_string).collect(),
            has_secret: secret.is_some(),
        }))
    }

    /// True when the client is public, or the secret matches its stored hash.
    pub fn oauth_client_secret_ok(&self, client_id: &str, secret: &str) -> Result<bool> {
        let stored: Option<Option<String>> = self
            .conn
            .query_row(
                "SELECT secret_hash FROM oauth_clients WHERE client_id = ?1",
                params![client_id],
                |row| row.get(0),
            )
            .optional()?;
        Ok(match stored.flatten() {
            Some(hash) => hash == hash_key(secret),
            None => true,
        })
    }

    pub fn oauth_create_code(
        &self,
        client_id: &str,
        account: &str,
        redirect_uri: &str,
        scopes: &str,
        challenge: &str,
        ttl_seconds: i64,
    ) -> Result<String> {
        let code = format!("arc_{}", uuid::Uuid::new_v4().simple());
        self.conn.execute(
            "INSERT INTO oauth_codes
             (code_hash, client_id, account, redirect_uri, scopes, challenge, expires_at)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)",
            params![
                hash_key(&code),
                client_id,
                account,
                redirect_uri,
                scopes,
                challenge,
                now() + ttl_seconds
            ],
        )?;
        Ok(code)
    }

    /// Redeem an authorization code once. Expired or already used codes give
    /// `None`.
    pub fn oauth_take_code(&self, code: &str) -> Result<Option<OAuthCode>> {
        let hash = hash_key(code);
        let row: Option<(String, String, String, String, String)> = self
            .conn
            .query_row(
                "SELECT client_id, account, redirect_uri, scopes, challenge
                 FROM oauth_codes WHERE code_hash = ?1 AND used_at IS NULL AND expires_at > ?2",
                params![hash, now()],
                |row| {
                    Ok((
                        row.get(0)?,
                        row.get(1)?,
                        row.get(2)?,
                        row.get(3)?,
                        row.get(4)?,
                    ))
                },
            )
            .optional()?;
        let Some((client_id, account, redirect_uri, scopes, challenge)) = row else {
            return Ok(None);
        };
        let changed = self.conn.execute(
            "UPDATE oauth_codes SET used_at = ?2 WHERE code_hash = ?1 AND used_at IS NULL",
            params![hash, now()],
        )?;
        if changed == 0 {
            return Ok(None);
        }
        Ok(Some(OAuthCode {
            client_id,
            account,
            redirect_uri,
            scopes,
            challenge,
        }))
    }

    /// Issue an access (`aro_`) or refresh (`arr_`) token; only its hash is
    /// stored.
    pub fn oauth_issue_token(
        &self,
        client_id: &str,
        account: &str,
        scopes: &str,
        kind: &str,
        ttl_seconds: i64,
    ) -> Result<String> {
        insert_oauth_token(&self.conn, client_id, account, scopes, kind, ttl_seconds, None)
    }

    /// Resolve an OAuth access token to the rights it carries.
    pub fn oauth_access(&self, token: &str) -> Result<Option<KeyAuth>> {
        if !token.starts_with("aro_") {
            return Ok(None);
        }
        let hash = hash_key(token);
        let row: Option<(String, String, String, i64)> = self
            .conn
            .query_row(
                "SELECT account, client_id, scopes, expires_at FROM oauth_tokens
                 WHERE token_hash = ?1 AND kind = 'access' AND revoked_at IS NULL
                   AND (expires_at IS NULL OR expires_at > ?2)",
                params![hash, now()],
                |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?, row.get(3)?)),
            )
            .optional()?;
        let Some((account, client_id, scopes, expires_at)) = row else {
            return Ok(None);
        };
        note_use(UseKind::Token, &hash);
        let name = self
            .oauth_client(&client_id)?
            .map(|client| client.name)
            .unwrap_or_else(|| "OAuth".to_string());
        // A health grant (`health:<space>`) is a health key limited to that one space: deposit of
        // wellbeing records, nothing else.
        let health_space = scopes
            .split_whitespace()
            .find_map(|scope| scope.strip_prefix("health:"))
            .filter(|space| !space.is_empty());
        let (scope, spaces, rights) = match health_space {
            Some(space) => (KeyScope::Health, SpaceGrant::parse(space).map(|grant| vec![grant]), None),
            None => (KeyScope::Memory, None, Some(scopes)),
        };
        Ok(Some(KeyAuth {
            account,
            key_id: format!("oauth:{client_id}"),
            name,
            scope,
            expires_at: Some(expires_at),
            spaces,
            rights,
            workouts: false,
        }))
    }

    /// End the grant a token belongs to, when that token was issued to this client.
    pub fn oauth_revoke_token(&self, client_id: &str, token: &str) -> Result<usize> {
        let account: Option<String> = self
            .conn
            .query_row(
                "SELECT account FROM oauth_tokens WHERE token_hash = ?1 AND client_id = ?2",
                params![hash_key(token), client_id],
                |row| row.get(0),
            )
            .optional()?;
        match account {
            Some(account) => self.oauth_revoke_client(&account, client_id),
            None => Ok(0),
        }
    }

    /// Exchange a refresh token for a new pair, in one transaction: either the old token is
    /// replaced and the pair exists, or nothing changed and the same token can be sent again.
    ///
    /// A token presented a second time is a sign of theft (RFC 9700 section 4.14.2) and ends the
    /// whole grant, except in one case: the reply that carried the new pair was lost. The server
    /// sees it when neither token of that pair ever served. Within `REFRESH_RETRY_SECONDS` the
    /// same client then gets another pair and the unused one is cancelled. Accepted risk: a stolen
    /// token replayed before the new pair first serves also gets a pair. Theft then shows at the
    /// next renewal instead of at once: whoever holds the cancelled pair ends the grant by
    /// presenting it.
    pub fn oauth_rotate_refresh(
        &self,
        token: &str,
        client_id: &str,
        access_ttl: i64,
        refresh_ttl: i64,
    ) -> Result<Option<OAuthPair>> {
        if !token.starts_with("arr_") {
            return Ok(None);
        }
        let hash = hash_key(token);
        let at = now();
        let tx = rusqlite::Transaction::new_unchecked(
            &self.conn,
            rusqlite::TransactionBehavior::Immediate,
        )?;
        // The client is checked before the token is consumed.
        let row: Option<(String, String, Option<i64>, Option<i64>)> = tx
            .query_row(
                "SELECT account, scopes, revoked_at, replaced_at FROM oauth_tokens
                 WHERE token_hash = ?1 AND client_id = ?2 AND kind = 'refresh'
                   AND (expires_at IS NULL OR expires_at > ?3)",
                params![hash, client_id, at],
                |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?, row.get(3)?)),
            )
            .optional()?;
        let Some((account, scopes, revoked, replaced)) = row else {
            return Ok(None);
        };
        if revoked.is_some() {
            let retry = replaced.is_some_and(|since| at - since <= REFRESH_RETRY_SECONDS)
                && successor_never_served(&tx, &hash)?;
            if !retry {
                tx.execute(
                    "UPDATE oauth_tokens SET revoked_at = ?3
                     WHERE client_id = ?1 AND account = ?2 AND revoked_at IS NULL",
                    params![client_id, account, at],
                )?;
                tx.commit()?;
                eprintln!("oauth: jeton de rafraichissement reutilise, famille revoquee (client {client_id})");
                return Ok(None);
            }
            tx.execute(
                "UPDATE oauth_tokens SET revoked_at = ?2 WHERE replaces = ?1 AND revoked_at IS NULL",
                params![hash, at],
            )?;
            eprintln!("oauth: reponse de renouvellement perdue, nouvelle paire emise (client {client_id})");
        } else {
            tx.execute(
                "UPDATE oauth_tokens SET revoked_at = ?2, replaced_at = ?2 WHERE token_hash = ?1",
                params![hash, at],
            )?;
        }
        let access = insert_oauth_token(&tx, client_id, &account, &scopes, "access", access_ttl, Some(&hash))?;
        let refresh = insert_oauth_token(&tx, client_id, &account, &scopes, "refresh", refresh_ttl, Some(&hash))?;
        tx.commit()?;
        Ok(Some(OAuthPair { access, refresh, scopes }))
    }

    pub fn oauth_client_count(&self) -> Result<i64> {
        self.conn
            .query_row("SELECT COUNT(*) FROM oauth_clients", [], |row| row.get(0))
            .map_err(Error::from)
    }

    /// Supprime les clients enregistres avant `older_than` qui n'ont jamais obtenu ni code ni jeton.
    pub fn oauth_purge_unused_clients(&self, older_than: i64) -> Result<usize> {
        self.conn
            .execute(
                "DELETE FROM oauth_clients WHERE created_at < ?1
                   AND client_id NOT IN (SELECT client_id FROM oauth_tokens)
                   AND client_id NOT IN (SELECT client_id FROM oauth_codes)",
                params![older_than],
            )
            .map_err(Error::from)
    }

    /// Revoke every OAuth token of an account, used when its password changes.
    pub fn oauth_revoke_account(&self, account: &str) -> Result<usize> {
        let changed = self.conn.execute(
            "UPDATE oauth_tokens SET revoked_at = ?2 WHERE account = ?1 AND revoked_at IS NULL",
            params![account, now()],
        )?;
        Ok(changed)
    }

    /// Revoke one client's tokens for an account (the account page "retirer
    /// l'accès" button).
    pub fn oauth_revoke_client(&self, account: &str, client_id: &str) -> Result<usize> {
        let changed = self.conn.execute(
            "UPDATE oauth_tokens SET revoked_at = ?3
             WHERE account = ?1 AND client_id = ?2 AND revoked_at IS NULL",
            params![account, client_id, now()],
        )?;
        Ok(changed)
    }

    /// Live OAuth grants of an account, one row per client and rights: (client_id, name,
    /// scopes, first authorized, last call). An access token lives one hour and renewals
    /// replace it: the dates are read from every token the client ever had.
    pub fn oauth_grants(
        &self,
        account: &str,
    ) -> Result<Vec<(String, String, String, i64, Option<i64>)>> {
        let mut statement = self.conn.prepare(
            "SELECT client_id, scopes,
                    (SELECT MIN(created_at) FROM oauth_tokens past
                     WHERE past.account = live.account AND past.client_id = live.client_id) AS first,
                    (SELECT MAX(last_used_at) FROM oauth_tokens past
                     WHERE past.account = live.account AND past.client_id = live.client_id)
             FROM oauth_tokens live
             WHERE account = ?1 AND revoked_at IS NULL
               AND (expires_at IS NULL OR expires_at > ?2)
             GROUP BY client_id, scopes ORDER BY first DESC",
        )?;
        let rows = statement.query_map(params![account, now()], |row| {
            Ok((
                row.get::<_, String>(0)?,
                row.get::<_, String>(1)?,
                row.get::<_, i64>(2)?,
                row.get::<_, Option<i64>>(3)?,
            ))
        })?;
        let mut out = Vec::new();
        for row in rows {
            let (client_id, scopes, created, used) = row?;
            let name = self
                .oauth_client(&client_id)?
                .map(|client| client.name)
                .unwrap_or_else(|| "Application".to_string());
            out.push((client_id, name, scopes, created, used));
        }
        Ok(out)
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
        // A descheduled thread can hold the write lock past the busy window;
        // retry with a fresh transaction. A failed attempt wrote nothing, and
        // the chain tip is re-read on every attempt.
        const ATTEMPTS: u32 = 3;
        for attempt in 0..ATTEMPTS {
            let result = self.append_once(account, space, kind, actor, &payload);
            match result {
                Err(Error::Sqlite(ref err))
                    if err.sqlite_error_code() == Some(rusqlite::ErrorCode::DatabaseBusy)
                        && attempt + 1 < ATTEMPTS =>
                {
                    std::thread::sleep(Duration::from_millis(50));
                }
                _ => return result,
            }
        }
        unreachable!("every attempt returns")
    }

    /// One append. IMMEDIATE: the write lock is taken before the chain tip is
    /// read. A deferred transaction that reads first and writes second fails
    /// at once with "database is locked" (stale snapshot, the busy timeout
    /// does not apply) when another connection committed in between.
    fn append_once(
        &mut self,
        account: &str,
        space: &str,
        kind: EventKind,
        actor: &str,
        payload: &Value,
    ) -> Result<Event> {
        let tx = self.conn.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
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
            payload.clone(),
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
        // Same retry as append: a descheduled thread can hold the write lock
        // past the busy window; a failed attempt wrote nothing.
        const ATTEMPTS: u32 = 3;
        for attempt in 0..ATTEMPTS {
            let result = self.append_batch_once(&batch);
            match result {
                Err(Error::Sqlite(ref err))
                    if err.sqlite_error_code() == Some(rusqlite::ErrorCode::DatabaseBusy)
                        && attempt + 1 < ATTEMPTS =>
                {
                    std::thread::sleep(Duration::from_millis(50));
                }
                _ => return result,
            }
        }
        unreachable!("every attempt returns")
    }

    /// One batch. IMMEDIATE: the write lock is taken first, so the chain tip
    /// read below cannot go stale and a second writer waits (busy timeout)
    /// instead of failing with "database is locked".
    fn append_batch_once(&mut self, batch: &[NewEvent]) -> Result<usize> {
        let tx = self.conn.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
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
                item.payload.clone(),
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
        self.events_inner(true)
    }

    /// Reads the journal in order. With `strict` false, a dashboard event whose
    /// raw payload no longer parses is replaced by a marker instead of failing
    /// the whole read, so one broken dashboard cannot hide the rest.
    fn events_inner(&self, strict: bool) -> Result<Vec<Event>> {
        self.events_after(strict, 0)
    }

    fn events_after(&self, strict: bool, after: i64) -> Result<Vec<Event>> {
        events_after_on(&self.conn, strict, after)
    }

    /// The writes of one note, oldest first: time, actor and body of each
    /// creation or update event that carries this note id.
    // Voix : réglages de transcription et file de tâches, persistés en base.

    pub fn voice_settings(&self, account: &str) -> Result<VoiceSettings> {
        let row = self
            .conn
            .query_row(
                "SELECT engine, model, language, vocabulary, threads, keep_audio, remote_base,
                        remote_key
                 FROM voice_settings WHERE account = ?1",
                params![account],
                |r| {
                    Ok(VoiceSettings {
                        engine: r.get(0)?,
                        model: r.get(1)?,
                        language: r.get(2)?,
                        vocabulary: r.get(3)?,
                        threads: r.get(4)?,
                        keep_audio: r.get::<_, i64>(5)? != 0,
                        remote_base: r.get(6)?,
                        remote_key: r.get(7)?,
                    })
                },
            )
            .optional()?;
        Ok(row.unwrap_or_default())
    }

    pub fn voice_settings_set(&self, account: &str, s: &VoiceSettings) -> Result<()> {
        self.conn.execute(
            "INSERT INTO voice_settings
                (account, engine, model, language, vocabulary, threads, keep_audio,
                 remote_base, remote_key)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9)
             ON CONFLICT(account) DO UPDATE SET
                engine = ?2, model = ?3, language = ?4, vocabulary = ?5, threads = ?6,
                keep_audio = ?7, remote_base = ?8, remote_key = ?9",
            params![
                account,
                s.engine,
                s.model,
                s.language,
                s.vocabulary,
                s.threads,
                s.keep_audio as i64,
                s.remote_base,
                s.remote_key
            ],
        )?;
        Ok(())
    }

    pub fn voice_task_add(&self, t: &VoiceTask) -> Result<()> {
        self.conn.execute(
            "INSERT INTO voice_tasks
                (id, account, status, title, space, source_name, mime, size_bytes, chunk_size,
                 engine, keep_audio, created_at)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12)",
            params![
                t.id,
                t.account,
                t.status,
                t.title,
                t.space,
                t.source_name,
                t.mime,
                t.size_bytes,
                t.chunk_size,
                t.engine,
                t.keep_audio as i64,
                t.created_at
            ],
        )?;
        Ok(())
    }

    pub fn voice_task(&self, id: &str) -> Result<Option<VoiceTask>> {
        self.conn
            .query_row(
                "SELECT id, account, status, title, space, source_name, mime, size_bytes,
                        chunk_size, chunks_done, engine, keep_audio, error, note_id,
                        created_at, started_at, finished_at
                 FROM voice_tasks WHERE id = ?1",
                params![id],
                voice_task_row,
            )
            .optional()
            .map_err(Into::into)
    }

    pub fn voice_task_set_status(
        &self,
        id: &str,
        status: &str,
        error: Option<&str>,
        note_id: Option<&str>,
    ) -> Result<()> {
        let stamp = match status {
            "running" => Some(now()),
            "done" | "error" | "cancelled" => Some(now()),
            _ => None,
        };
        match status {
            "running" => {
                self.conn.execute(
                    "UPDATE voice_tasks SET status = ?2, error = ?3, started_at = ?4
                     WHERE id = ?1 AND status != 'cancelled'",
                    params![id, status, error, stamp],
                )?;
            }
            "done" | "error" | "cancelled" => {
                self.conn.execute(
                    "UPDATE voice_tasks SET status = ?2, error = ?3, note_id = ?4,
                            finished_at = ?5
                     WHERE id = ?1 AND status != 'cancelled'",
                    params![id, status, error, note_id, stamp],
                )?;
            }
            _ => {
                self.conn
                    .execute("UPDATE voice_tasks SET status = ?2 WHERE id = ?1", params![id, status])?;
            }
        }
        Ok(())
    }

    pub fn voice_task_progress(&self, id: &str, chunks_done: i64) -> Result<()> {
        self.conn.execute(
            "UPDATE voice_tasks SET chunks_done = ?2 WHERE id = ?1",
            params![id, chunks_done],
        )?;
        Ok(())
    }

    /// Les tâches en file, la plus ancienne d'abord.
    /// Tasks left "running" by a server that stopped go back to the queue.
    pub fn voice_tasks_requeue_running(&self) -> Result<usize> {
        Ok(self.conn.execute(
            "UPDATE voice_tasks SET status = 'queued', started_at = NULL WHERE status = 'running'",
            [],
        )?)
    }

    pub fn voice_tasks_queued(&self) -> Result<Vec<VoiceTask>> {
        let mut stmt = self.conn.prepare(
            "SELECT id, account, status, title, space, source_name, mime, size_bytes,
                    chunk_size, chunks_done, engine, keep_audio, error, note_id,
                    created_at, started_at, finished_at
             FROM voice_tasks WHERE status = 'queued' ORDER BY created_at",
        )?;
        let rows = stmt
            .query_map([], voice_task_row)?
            .collect::<std::result::Result<Vec<_>, _>>()?;
        Ok(rows)
    }

    pub fn voice_tasks(&self, account: &str) -> Result<Vec<VoiceTask>> {
        let mut stmt = self.conn.prepare(
            "SELECT id, account, status, title, space, source_name, mime, size_bytes,
                    chunk_size, chunks_done, engine, keep_audio, error, note_id,
                    created_at, started_at, finished_at
             FROM voice_tasks WHERE account = ?1 ORDER BY created_at DESC LIMIT 100",
        )?;
        let rows = stmt
            .query_map(params![account], voice_task_row)?
            .collect::<std::result::Result<Vec<_>, _>>()?;
        Ok(rows)
    }

    pub fn note_writes(&self, account: &str, space: &str, note_id: &str) -> Result<Vec<(i64, String, String)>> {
        let needle = format!("\"{note_id}\"");
        let mut statement = self.conn.prepare(
            "SELECT at, actor, payload FROM events
             WHERE account = ?1 AND space = ?2 AND kind IN ('note_created', 'note_updated') AND instr(payload, ?3) > 0
             ORDER BY seq ASC",
        )?;
        let rows = statement.query_map(rusqlite::params![account, space, needle], |row| {
            Ok((row.get::<_, i64>(0)?, row.get::<_, String>(1)?, row.get::<_, String>(2)?))
        })?;
        let mut writes = Vec::new();
        for row in rows {
            let (at, actor, payload) = row?;
            let Ok(payload) = serde_json::from_str::<Value>(&payload) else { continue };
            if payload["note_id"].as_str() != Some(note_id) {
                continue;
            }
            let body = payload["body"].as_str().unwrap_or_default().to_string();
            writes.push((at, actor, body));
        }
        Ok(writes)
    }
}

/// Reads the journal from `after` (exclusive) in order, on the given
/// connection. With `strict` false, a dashboard event whose raw payload no
/// longer parses is replaced by a marker instead of failing the whole read, so
/// one broken dashboard cannot hide the rest.
fn events_after_on(conn: &Connection, strict: bool, after: i64) -> Result<Vec<Event>> {
    let mut statement = conn.prepare(
            "SELECT seq, id, account, space, kind, at, actor, payload, prev_hash, hash
             FROM events WHERE seq > ?1 ORDER BY seq ASC",
        )?;
        let rows = statement.query_map([after], |row| {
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
            let payload: Value = match serde_json::from_str(&payload) {
                Ok(payload) => payload,
                Err(error) if !strict && kind == EventKind::DashboardImported => {
                    serde_json::json!({ "id": id.clone(), "__decode_error": error.to_string() })
                }
                Err(error) => return Err(error.into()),
            };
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

/// Why an atomic supersede was refused: the note to replace is no longer in
/// the state the caller saw.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SupersedeConflict {
    /// The old version is gone, retracted, or already replaced.
    NotActive,
    /// The old version already has a live successor.
    Replaced,
}

/// Why an atomic restore was refused: the note is no longer in the state the
/// caller saw.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RestoreConflict {
    /// The note is gone or no longer retracted.
    NotRetracted,
    /// The note, or its predecessor, already has a live version.
    Replaced,
}

/// Why an atomic note update was refused: the note is no longer in the state
/// the caller saw.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum UpdateConflict {
    /// The note is gone.
    NotFound,
    /// The note is retracted (or, when a live status is required, already
    /// replaced): an edit would bring it back as a live version and fork the
    /// chain, or would touch a version that is no longer current.
    NotLive,
    /// The note already has a live successor.
    Replaced,
}

/// Builds and inserts a note event on `conn` (inside the caller's open
/// transaction), chaining it to the current tip of the journal.
fn insert_note_event(
    conn: &Connection,
    account: &str,
    space: &str,
    kind: EventKind,
    actor: &str,
    at: i64,
    payload: &NotePayload,
) -> Result<Event> {
    let prev_hash: String = conn
        .query_row("SELECT hash FROM events ORDER BY seq DESC LIMIT 1", [], |row| row.get(0))
        .optional()?
        .unwrap_or_default();
    let mut event = Event::new(
        account,
        space,
        kind,
        actor,
        serde_json::to_value(payload)?,
        at,
        &prev_hash,
    );
    conn.execute(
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
    event.seq = conn.last_insert_rowid();
    Ok(event)
}

impl Store {
    /// Atomically replaces a note: under the write lock it re-derives the
    /// state, checks that the old version is still active and has no live
    /// successor, then appends the new version. A check against a snapshot
    /// taken before the lock is not enough: between the check and the write
    /// another writer can replace the note, and both versions would then claim
    /// the same predecessor (a fork).
    pub fn supersede_note(
        &mut self,
        account: &str,
        space: &str,
        old_id: &str,
        actor: &str,
        at: i64,
        payload: &NotePayload,
    ) -> Result<Event> {
        const ATTEMPTS: u32 = 3;
        for attempt in 0..ATTEMPTS {
            let result = self.supersede_note_once(account, space, old_id, actor, at, payload);
            match result {
                Err(Error::Sqlite(ref err))
                    if err.sqlite_error_code() == Some(rusqlite::ErrorCode::DatabaseBusy)
                        && attempt + 1 < ATTEMPTS =>
                {
                    std::thread::sleep(Duration::from_millis(50));
                }
                _ => return result,
            }
        }
        unreachable!("every attempt returns")
    }

    fn supersede_note_once(
        &mut self,
        account: &str,
        space: &str,
        old_id: &str,
        actor: &str,
        at: i64,
        payload: &NotePayload,
    ) -> Result<Event> {
        let tx = self.conn.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
        // Re-derive the state under the write lock: no other writer can commit
        // between this read and the insert below, so the check is atomic with
        // the write.
        let raw = events_after_on(&tx, false, 0)?;
        let state = State::replay(&raw)?;
        let Some(old) = state.note(account, space, old_id) else {
            return Err(Error::Supersede(SupersedeConflict::NotActive));
        };
        if old.status != NoteStatus::Active && old.status != NoteStatus::Confirmed {
            return Err(Error::Supersede(SupersedeConflict::NotActive));
        }
        if state
            .notes
            .values()
            .any(|n| {
                n.account == account
                    && n.replaces.as_deref() == Some(old_id)
                    && n.status != NoteStatus::Retracted
            })
        {
            return Err(Error::Supersede(SupersedeConflict::Replaced));
        }
        let event = insert_note_event(&tx, account, space, EventKind::NoteCreated, actor, at, payload)?;
        tx.commit()?;
        Ok(event)
    }

    /// Atomically restores a retracted note: under the write lock it
    /// re-derives the state, checks that the note is still retracted, that it
    /// has no live successor, and that its predecessor has no other live
    /// version, then appends the activation. See `supersede_note` for why the
    /// check must be atomic with the write.
    pub fn restore_note(
        &mut self,
        account: &str,
        space: &str,
        note_id: &str,
        actor: &str,
        at: i64,
        payload: &NotePayload,
    ) -> Result<Event> {
        const ATTEMPTS: u32 = 3;
        for attempt in 0..ATTEMPTS {
            let result = self.restore_note_once(account, space, note_id, actor, at, payload);
            match result {
                Err(Error::Sqlite(ref err))
                    if err.sqlite_error_code() == Some(rusqlite::ErrorCode::DatabaseBusy)
                        && attempt + 1 < ATTEMPTS =>
                {
                    std::thread::sleep(Duration::from_millis(50));
                }
                _ => return result,
            }
        }
        unreachable!("every attempt returns")
    }

    fn restore_note_once(
        &mut self,
        account: &str,
        space: &str,
        note_id: &str,
        actor: &str,
        at: i64,
        payload: &NotePayload,
    ) -> Result<Event> {
        let tx = self.conn.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
        let state = State::replay(&events_after_on(&tx, false, 0)?)?;
        let Some(note) = state.note(account, space, note_id) else {
            return Err(Error::Restore(RestoreConflict::NotRetracted));
        };
        if note.status != NoteStatus::Retracted {
            return Err(Error::Restore(RestoreConflict::NotRetracted));
        }
        if state
            .notes
            .values()
            .any(|n| {
                n.account == account
                    && n.replaces.as_deref() == Some(note_id)
                    && n.status != NoteStatus::Retracted
            })
        {
            return Err(Error::Restore(RestoreConflict::Replaced));
        }
        if let Some(previous) = note.replaces.as_deref() {
            if state
                .notes
                .values()
                .any(|n| {
                    n.account == account
                        && n.id != note_id
                        && n.replaces.as_deref() == Some(previous)
                        && n.status != NoteStatus::Retracted
                })
            {
                return Err(Error::Restore(RestoreConflict::Replaced));
            }
        }
        let event = insert_note_event(&tx, account, space, EventKind::NoteUpdated, actor, at, payload)?;
        tx.commit()?;
        Ok(event)
    }

    /// Atomically edits a note (pin, tags, confirm, janitor): under the write
    /// lock it re-derives the state and re-checks the note before appending.
    ///
    /// A check against a snapshot taken before the lock is not enough: between
    /// the check and the write another writer can retract the note, and the
    /// edit would then bring the retracted version back to life (a
    /// `NoteUpdated` on a retracted note reactivates it on replay). If the
    /// chain later gains a new version, the reanimated one and the new one are
    /// both live successors of the same predecessor: a fork.
    ///
    /// `require_live` is true for pin and confirm (the note must be active or
    /// confirmed) and false for tags and janitor edits (a replaced note whose
    /// successor was retracted may still be edited; it stays replaced).
    pub fn update_note_checked(
        &mut self,
        account: &str,
        space: &str,
        note_id: &str,
        actor: &str,
        at: i64,
        kind: EventKind,
        payload: &NotePayload,
        require_live: bool,
    ) -> Result<Event> {
        const ATTEMPTS: u32 = 3;
        for attempt in 0..ATTEMPTS {
            let result = self.update_note_checked_once(account, space, note_id, actor, at, kind, payload, require_live);
            match result {
                Err(Error::Sqlite(ref err))
                    if err.sqlite_error_code() == Some(rusqlite::ErrorCode::DatabaseBusy)
                        && attempt + 1 < ATTEMPTS =>
                {
                    std::thread::sleep(Duration::from_millis(50));
                }
                _ => return result,
            }
        }
        unreachable!("every attempt returns")
    }

    fn update_note_checked_once(
        &mut self,
        account: &str,
        space: &str,
        note_id: &str,
        actor: &str,
        at: i64,
        kind: EventKind,
        payload: &NotePayload,
        require_live: bool,
    ) -> Result<Event> {
        let tx = self.conn.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
        let state = State::replay(&events_after_on(&tx, false, 0)?)?;
        let Some(note) = state.note(account, space, note_id) else {
            return Err(Error::Update(UpdateConflict::NotFound));
        };
        if require_live {
            if note.status != NoteStatus::Active && note.status != NoteStatus::Confirmed {
                return Err(Error::Update(UpdateConflict::NotLive));
            }
        } else if note.status == NoteStatus::Retracted {
            return Err(Error::Update(UpdateConflict::NotLive));
        }
        if state
            .notes
            .values()
            .any(|n| {
                n.account == account
                    && n.replaces.as_deref() == Some(note_id)
                    && n.status != NoteStatus::Retracted
            })
        {
            return Err(Error::Update(UpdateConflict::Replaced));
        }
        // If the edit retargets the note to a different predecessor, that
        // predecessor must not already have another live version (or the
        // chain forks).
        if payload.replaces.as_deref() != note.replaces.as_deref() {
            if let Some(new_previous) = payload.replaces.as_deref() {
                if state
                    .notes
                    .values()
                    .any(|n| {
                        n.account == account
                            && n.id != note_id
                            && n.replaces.as_deref() == Some(new_previous)
                            && n.status != NoteStatus::Retracted
                    })
                {
                    return Err(Error::Update(UpdateConflict::Replaced));
                }
            }
        }
        let event = insert_note_event(&tx, account, space, kind, actor, at, payload)?;
        tx.commit()?;
        Ok(event)
    }

    /// The state of the journal, shared: it is kept in memory per database file and only
    /// the events written since the last call are applied. The cached copy is used only
    /// when the last event it knows is still the same row of the journal (same seq, same
    /// hash); otherwise (file replaced, journal rewritten) the whole journal is replayed.
    ///
    /// No lock is held while the database is read: a caller never waits for a lock that
    /// another caller holds during slow disk access. At most one caller builds the first
    /// copy; the others wait a bounded time for it, then build their own.
    pub fn state(&self) -> Result<Arc<State>> {
        // A dashboard whose stored JSON is unreadable is isolated, not fatal.
        let Some(path) = self.conn.path().filter(|p| !p.is_empty()).map(str::to_owned) else {
            return Ok(Arc::new(State::replay(&self.events_inner(false)?)?));
        };
        let slot = {
            let mut map = state_cache().lock().unwrap_or_else(|e| e.into_inner());
            if !map.contains_key(&path) && map.len() >= STATE_CACHE_MAX {
                if let Some(oldest) = map.iter().min_by_key(|(_, (used, _))| *used).map(|(k, _)| k.clone()) {
                    map.remove(&oldest);
                }
            }
            let entry = map.entry(path.clone()).or_insert_with(|| (0, Arc::new(Slot::default())));
            entry.0 = tick();
            entry.1.clone()
        };
        // Fast path: bring the cached copy up to date in place. Copying the whole state for
        // each batch of new events made a long import allocate a full copy per batch.
        if let Some((seq, hash)) = slot.position() {
            if let Some(events) = self.events_since(seq, &hash) {
                let events = events?;
                if events.is_empty() {
                    if let Some(shared) = slot.current() {
                        return Ok(shared);
                    }
                } else if let Some(result) = slot.advance(seq, &hash, &events) {
                    return result;
                }
            }
        }
        let mut known = slot.get();
        let mut building = None;
        if known.is_none() {
            if let Some(guard) = slot.try_build() {
                building = Some(guard);
            } else {
                // Someone else is building the first copy: wait for it, but not for long.
                let deadline = std::time::Instant::now() + STATE_WAIT;
                while known.is_none() && std::time::Instant::now() < deadline {
                    std::thread::sleep(std::time::Duration::from_millis(10));
                    known = slot.get();
                }
            }
        }
        let entry = match known {
            Some(entry) => match self.extend(entry) {
                Some(result) => result?,
                None => self.fresh(&path)?,
            },
            None => self.fresh(&path)?,
        };
        let shared = entry.state.clone();
        slot.put(entry);
        drop(building);
        Ok(shared)
    }

    fn fresh(&self, path: &str) -> Result<CachedState> {
        #[cfg(test)]
        test_delay(path);
        #[cfg(not(test))]
        let _ = path;
        let events = self.events_inner(false)?;
        let state = State::replay(&events)?;
        let (seq, hash) = events.last().map(|e| (e.seq, e.hash.clone())).unwrap_or((0, String::new()));
        Ok(CachedState { seq, hash, state: Arc::new(state) })
    }

    /// The journal rows after `seq`, or None when `(seq, hash)` is no longer a row of this journal.
    fn events_since(&self, seq: i64, hash: &str) -> Option<Result<Vec<Event>>> {
        let at: Option<String> = self
            .conn
            .query_row("SELECT hash FROM events WHERE seq = ?1", [seq], |row| row.get(0))
            .optional()
            .ok()?;
        match (seq, at) {
            (0, None) => {}
            (_, Some(found)) if found == hash => {}
            _ => return None,
        }
        Some(self.events_after(false, seq))
    }

    /// Brings a cached state up to date (on a copy: states already handed out are never
    /// changed), or None when it cannot be trusted.
    fn extend(&self, mut entry: CachedState) -> Option<Result<CachedState>> {
        let at: Option<String> = self
            .conn
            .query_row("SELECT hash FROM events WHERE seq = ?1", [entry.seq], |row| row.get(0))
            .optional()
            .ok()?;
        match (entry.seq, at) {
            (0, None) => {}
            (_, Some(hash)) if hash == entry.hash => {}
            _ => return None,
        }
        let events = match self.events_after(false, entry.seq) {
            Ok(events) => events,
            Err(error) => return Some(Err(error)),
        };
        if events.is_empty() {
            return Some(Ok(entry));
        }
        let state = Arc::make_mut(&mut entry.state);
        for event in &events {
            if let Err(error) = state.apply(event) {
                return Some(Err(error));
            }
        }
        if let Some(last) = events.last() {
            entry.seq = last.seq;
            entry.hash = last.hash.clone();
        }
        Some(Ok(entry))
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

fn ensure_column(conn: &Connection, table: &str, column: &str, ddl: &str) -> Result<()> {
    let mut statement = conn.prepare(&format!("PRAGMA table_info({table})"))?;
    let names = statement
        .query_map([], |row| row.get::<_, String>(1))?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    if !names.iter().any(|name| name == column) {
        conn.execute_batch(ddl)?;
    }
    Ok(())
}

fn apply_key(conn: &Connection, passphrase: &str) -> Result<()> {
    let escaped = passphrase.replace('\'', "''");
    conn.execute_batch(&format!("PRAGMA key = '{escaped}';"))?;
    Ok(())
}

/// Hex SHA-256 of a secret, for callers that store only a hash (OAuth
/// client secrets share the API key hashing).
pub fn hash_secret(secret: &str) -> String {
    hash_key(secret)
}

pub(crate) fn hash_key(key: &str) -> String {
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
    fn a_dashboard_with_unreadable_json_does_not_break_state() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("arcula.db");
        {
            let mut store = Store::open(&path).unwrap();
            store
                .append(
                    "alice",
                    "maison",
                    EventKind::DashboardImported,
                    "test",
                    serde_json::json!({ "id": "dash-bad", "title": "T", "definition": { "cards": [] } }),
                )
                .unwrap();
            store
                .append("alice", "maison", EventKind::NoteCreated, "test", payload("ok"))
                .unwrap();
        }
        {
            let conn = Connection::open(&path).unwrap();
            conn.execute(
                "UPDATE events SET payload = ?1 WHERE seq = 1",
                params!["{\"id\":"],
            )
            .unwrap();
        }
        let store = Store::open(&path).unwrap();
        let state = store.state().unwrap();
        assert_eq!(state.broken_dashboards.len(), 1);
        assert_eq!(state.notes.len(), 1);
    }

    #[test]
    fn cached_state_follows_writes_from_any_connection() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("arcula.db");
        let mut writer = Store::open(&path).unwrap();
        let reader = Store::open(&path).unwrap();
        assert_eq!(reader.state().unwrap().notes.len(), 0);
        writer.append("alice", "inbox", EventKind::NoteCreated, "test", payload("a")).unwrap();
        let before = reader.state().unwrap();
        assert_eq!(before.notes.len(), 1);
        writer.append("alice", "inbox", EventKind::NoteCreated, "test", payload("b")).unwrap();
        // A state already handed out is not changed by later writes.
        assert_eq!(before.notes.len(), 1);
        let after = reader.state().unwrap();
        assert_eq!(after.notes.len(), 2);
        // Same result as a full replay of the journal.
        let replayed = State::replay(&reader.events().unwrap()).unwrap();
        assert_eq!(replayed.notes.len(), after.notes.len());
        assert_eq!(
            replayed.notes.values().map(|n| n.title.clone()).collect::<std::collections::BTreeSet<_>>(),
            after.notes.values().map(|n| n.title.clone()).collect::<std::collections::BTreeSet<_>>()
        );
    }

    #[test]
    fn new_events_reach_the_cached_state_without_copying_it() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("arcula.db");
        let mut writer = Store::open(&path).unwrap();
        writer.append("alice", "inbox", EventKind::NoteCreated, "test", payload("a")).unwrap();
        let first = writer.state().unwrap();
        let address = Arc::as_ptr(&first);
        drop(first);
        writer.append("alice", "inbox", EventKind::NoteCreated, "test", payload("b")).unwrap();
        // No reader holds the state: it is updated where it is, not copied.
        let second = writer.state().unwrap();
        assert_eq!(Arc::as_ptr(&second), address);
        assert_eq!(second.notes.len(), 2);
        // A reader that still holds it keeps its own, unchanged view.
        writer.append("alice", "inbox", EventKind::NoteCreated, "test", payload("c")).unwrap();
        let third = writer.state().unwrap();
        assert_eq!(second.notes.len(), 2);
        assert_eq!(third.notes.len(), 3);
        assert_ne!(Arc::as_ptr(&third), Arc::as_ptr(&second));
    }

    #[test]
    fn opening_retries_when_sqlite_returns_busy_before_the_wait_limit() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("arcula.db");
        let writer = Store::open(&path).unwrap();
        // A pre-migration row: the open path must backfill it, which takes a write lock.
        writer
            .conn
            .execute("INSERT INTO accounts (id, created_at) VALUES ('alice', 1)", [])
            .unwrap();
        writer
            .conn
            .execute(
                "INSERT INTO api_keys (key_hash, account, label, created_at) VALUES ('h', 'alice', 'l', 1)",
                [],
            )
            .unwrap();
        writer.conn.execute_batch("BEGIN IMMEDIATE").unwrap();

        let mut attempts = 0;
        Store::retry_open(|_| {
            attempts += 1;
            // Disable SQLite's own wait to exercise the retry on an immediate SQLITE_BUSY.
            let result = Store::try_open_file(&path, None, Duration::ZERO);
            if attempts == 1 {
                assert!(matches!(
                    result,
                    Err(Error::Sqlite(ref err))
                        if err.sqlite_error_code() == Some(rusqlite::ErrorCode::DatabaseBusy)
                ));
                writer.conn.execute_batch("ROLLBACK").unwrap();
            }
            result
        })
        .unwrap();
        assert_eq!(attempts, 2);
    }

    #[test]
    fn opening_succeeds_when_the_lock_is_held_past_one_busy_window() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("arcula.db");
        let writer = Store::open(&path).unwrap();
        // A pre-migration row: the open path must backfill it, which takes a write lock.
        writer
            .conn
            .execute("INSERT INTO accounts (id, created_at) VALUES ('alice', 1)", [])
            .unwrap();
        writer
            .conn
            .execute(
                "INSERT INTO api_keys (key_hash, account, label, created_at) VALUES ('h', 'alice', 'l', 1)",
                [],
            )
            .unwrap();
        writer.conn.execute_batch("BEGIN IMMEDIATE").unwrap();
        let holder = std::thread::spawn(move || {
            // Hold the write lock past one full busy window.
            std::thread::sleep(BUSY_TIMEOUT + Duration::from_millis(500));
            writer.conn.execute_batch("ROLLBACK").unwrap();
        });
        // The first window expires while the lock is held; the fresh-connection
        // retry must open before the second window ends.
        let store = Store::open(&path).unwrap();
        drop(store);
        holder.join().unwrap();
    }

    #[test]
    fn concurrent_appends_from_separate_connections_never_fail_with_locked() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("arcula.db");
        Store::open(&path).unwrap();
        let handles: Vec<_> = (0..4)
            .map(|worker| {
                let path = path.clone();
                std::thread::spawn(move || {
                    let mut failures = 0;
                    for n in 0..60 {
                        // Une connexion neuve par ecriture, comme le serveur pour chaque requete.
                        let mut store = Store::open(&path).unwrap();
                        let title = format!("w{worker}-{n}");
                        if store.append("alice", "inbox", EventKind::NoteCreated, "test", payload(&title)).is_err() {
                            failures += 1;
                        }
                    }
                    failures
                })
            })
            .collect();
        let failures: usize = handles.into_iter().map(|h| h.join().unwrap()).sum();
        assert_eq!(failures, 0, "des ecritures concurrentes ont ete refusees");
        assert_eq!(Store::open(&path).unwrap().state().unwrap().notes.len(), 240);
    }

    #[test]
    fn cached_state_is_dropped_when_the_database_file_is_replaced() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("arcula.db");
        {
            let mut store = Store::open(&path).unwrap();
            store.append("alice", "inbox", EventKind::NoteCreated, "test", payload("a")).unwrap();
            store.append("alice", "inbox", EventKind::NoteCreated, "test", payload("b")).unwrap();
            assert_eq!(store.state().unwrap().notes.len(), 2);
        }
        for suffix in ["", "-wal", "-shm"] {
            let _ = std::fs::remove_file(format!("{}{suffix}", path.display()));
        }
        let mut other = Store::open(&path).unwrap();
        assert_eq!(other.state().unwrap().notes.len(), 0);
        other.append("alice", "inbox", EventKind::NoteCreated, "test", payload("c")).unwrap();
        let state = other.state().unwrap();
        assert_eq!(state.notes.len(), 1);
        assert!(state.notes.values().any(|n| n.title == "c"));
    }

    #[test]
    fn a_slow_first_replay_never_blocks_the_other_callers() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("arcula.db");
        let mut writer = Store::open(&path).unwrap();
        for title in ["a", "b", "c"] {
            writer.append("alice", "inbox", EventKind::NoteCreated, "test", payload(title)).unwrap();
        }
        let key = path.to_str().unwrap().to_owned();
        *SLOW_REPLAY.lock().unwrap() = Some((key, 4000));
        let slow_path = path.clone();
        let slow = std::thread::spawn(move || Store::open(&slow_path).unwrap().state().unwrap().notes.len());
        std::thread::sleep(std::time::Duration::from_millis(300));
        // While the first replay sleeps, 8 other callers (one write in between) all answer
        // within the bounded wait, and with the right content.
        let started = std::time::Instant::now();
        let handles: Vec<_> = (0..8)
            .map(|_| {
                let path = path.clone();
                std::thread::spawn(move || Store::open(&path).unwrap().state().unwrap().notes.len())
            })
            .collect();
        writer.append("alice", "inbox", EventKind::NoteCreated, "test", payload("d")).unwrap();
        let sizes: Vec<usize> = handles.into_iter().map(|h| h.join().unwrap()).collect();
        let waited = started.elapsed();
        *SLOW_REPLAY.lock().unwrap() = None;
        assert!(waited < std::time::Duration::from_millis(3500), "callers waited {waited:?}");
        assert!(sizes.iter().all(|n| *n == 3 || *n == 4), "{sizes:?}");
        slow.join().unwrap();
        assert_eq!(Store::open(&path).unwrap().state().unwrap().notes.len(), 4);
    }

    #[test]
    fn concurrent_readers_and_writers_agree_with_a_full_replay() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("arcula.db");
        Store::open(&path).unwrap();
        let writers: Vec<_> = (0..4)
            .map(|w| {
                let path = path.clone();
                std::thread::spawn(move || {
                    let mut store = Store::open(&path).unwrap();
                    for i in 0..25 {
                        let event = NewEvent {
                            account: "alice".into(),
                            space: "inbox".into(),
                            kind: EventKind::NoteCreated,
                            at: 1_700_000_000,
                            actor: "test".into(),
                            payload: payload(&format!("{w}-{i}")),
                        };
                        store.append_batch(vec![event]).unwrap();
                        let seen = store.state().unwrap().notes.len();
                        assert!(seen >= 1);
                    }
                })
            })
            .collect();
        let readers: Vec<_> = (0..4)
            .map(|_| {
                let path = path.clone();
                std::thread::spawn(move || {
                    let store = Store::open(&path).unwrap();
                    let mut last = 0;
                    for _ in 0..50 {
                        let now = store.state().unwrap().notes.len();
                        assert!(now >= last, "the state went back from {last} to {now}");
                        last = now;
                    }
                })
            })
            .collect();
        for handle in writers.into_iter().chain(readers) {
            handle.join().unwrap();
        }
        let store = Store::open(&path).unwrap();
        let cached = store.state().unwrap();
        let replayed = State::replay(&store.events().unwrap()).unwrap();
        assert_eq!(cached.notes.len(), 100);
        assert_eq!(cached.notes.len(), replayed.notes.len());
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

#[cfg(test)]
mod cipher_tests {
    use super::*;
    use crate::event::NotePayload;

    #[test]
    fn rekey_then_open_with_key() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("arcula.db");
        {
            let mut store = Store::open(&path).unwrap();
            store
                .append(
                    "alice",
                    "inbox",
                    EventKind::NoteCreated,
                    "test",
                    serde_json::to_value(NotePayload {
                        title: "secret".into(),
                        ..Default::default()
                    })
                    .unwrap(),
                )
                .unwrap();
            store.export_encrypted(dir.path().join("cipher.db"), "0123abcd").unwrap();
        }
        let cipher = dir.path().join("cipher.db");
        let header = std::fs::read(&cipher).unwrap();
        assert_ne!(&header[..15], b"SQLite format 3");
        let store = Store::open_with_key(&cipher, "0123abcd").unwrap();
        assert_eq!(store.events().unwrap().len(), 1);
        assert!(Store::open_with_key(&cipher, "wrong").is_err());
    }
}

#[cfg(test)]
mod space_grant_tests {
    use super::normalize_space_grants;

    #[test]
    fn grants_are_validated_and_deduplicated() {
        assert_eq!(normalize_space_grants("").unwrap(), None);
        assert_eq!(normalize_space_grants(" a , a,b:read ").unwrap().as_deref(), Some("a,b:read"));
        assert!(normalize_space_grants("a b").is_err());
        assert!(normalize_space_grants("a:inconnu").is_err());
    }
}
