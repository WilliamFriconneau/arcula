// SPDX-License-Identifier: AGPL-3.0-only
use std::collections::{HashMap, HashSet};

use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

use serde_json::{Map, Value};

use crate::error::{Error, Result};
use crate::event::{Event, EventKind, NotePayload};

#[derive(Clone, Copy, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum NoteStatus {
    Active,
    Replaced,
    Retracted,
    Confirmed,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
pub struct NoteVersion {
    pub version: u32,
    pub title: String,
    pub body: String,
    pub tags: Vec<String>,
    pub links: Vec<String>,
    pub source: Option<String>,
    pub status: NoteStatus,
    pub at: i64,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
pub struct Note {
    pub id: String,
    pub account: String,
    pub space: String,
    pub title: String,
    pub body: String,
    pub tags: Vec<String>,
    pub links: Vec<String>,
    pub source: Option<String>,
    pub status: NoteStatus,
    pub version: u32,
    pub created_at: i64,
    pub updated_at: i64,
    /// Journal position of the last event that touched this copy (tie-break between the copies of a moved note).
    pub last_seq: i64,
    pub pinned: bool,
    pub replaces: Option<String>,
    pub history: Vec<NoteVersion>,
}

impl Note {
    pub fn snapshot(&self) -> NoteVersion {
        NoteVersion {
            version: self.version,
            title: self.title.clone(),
            body: self.body.clone(),
            tags: self.tags.clone(),
            links: self.links.clone(),
            source: self.source.clone(),
            status: self.status,
            at: self.updated_at,
        }
    }

    fn apply_payload(&mut self, payload: &NotePayload, at: i64) {
        self.history.push(self.snapshot());
        self.title = payload.title.clone();
        self.body = payload.body.clone();
        self.tags = payload.tags.clone();
        self.links = payload.links.clone();
        if payload.source.is_some() {
            self.source = payload.source.clone();
        }
        self.pinned = payload.pinned;
        self.replaces = payload.replaces.clone();
        self.version += 1;
        self.updated_at = at;
        // A replaced note stays replaced when it is edited (for example unpinned).
        if self.status != NoteStatus::Replaced {
            self.status = NoteStatus::Active;
        }
    }
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
pub struct Space {
    pub account: String,
    pub space: String,
    pub created_at: i64,
    pub label: Option<String>,
    pub parent: Option<String>,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize, PartialEq)]
pub struct BaseColumn {
    pub name: String,
    #[serde(default)]
    pub kind: String,
    #[serde(default)]
    pub required: bool,
}

#[derive(Clone, Copy, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum RowStatus {
    Active,
    Superseded,
    Retired,
}

impl RowStatus {
    pub fn as_str(self) -> &'static str {
        match self {
            RowStatus::Active => "active",
            RowStatus::Superseded => "superseded",
            RowStatus::Retired => "retired",
        }
    }
}

/// One row of a base with its history: it is never erased, only superseded or retired.
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
pub struct BaseRow {
    /// 32 hexadecimal characters.
    pub id: String,
    pub base: String,
    /// Typed values keyed by column name; an empty value is absent.
    pub values: Map<String, Value>,
    pub at: i64,
    pub author: String,
    pub source: String,
    /// `[app, id]` of the writer that first sent the row, to make replays idempotent.
    pub origin: Option<(String, String)>,
    pub created_at: i64,
    pub replaces: Option<String>,
    pub status: RowStatus,
    pub reason: Option<String>,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize, PartialEq)]
pub struct Base {
    pub id: String,
    #[serde(default)]
    pub account: String,
    #[serde(default)]
    pub space: String,
    pub name: String,
    pub columns: Vec<BaseColumn>,
    /// Values (as text, in column order) of the ACTIVE rows, in order.
    pub rows: Vec<Vec<String>>,
    pub created_at: i64,
    /// Every row ever written, in journal order, whatever its status.
    #[serde(skip)]
    pub row_log: Vec<BaseRow>,
    /// Reason of the drop when the base is hidden by `base_dropped`.
    #[serde(skip)]
    pub dropped: Option<String>,
    // Indexes of the active rows in `row_log`, in the order of `rows`.
    #[serde(skip)]
    active: Vec<usize>,
    #[serde(skip)]
    by_id: HashMap<String, usize>,
    #[serde(skip)]
    origins: HashMap<(String, String), usize>,
    #[serde(skip)]
    successor: HashMap<usize, usize>,
    /// True for a computed view (never stored in the journal; read only).
    #[serde(skip)]
    pub is_view: bool,
}

/// The text of a value as kept in `Base::rows`.
/// A text cell made safe for a spreadsheet export (CSV, TSV): a text that starts with `=`, `+`,
/// `-`, `@`, a tab or a carriage return would be read as a formula, so it gets a leading
/// apostrophe. For the export only: what is stored is never changed.
pub fn csv_safe_cell(text: &str) -> String {
    match text.chars().next() {
        Some('=' | '+' | '-' | '@' | '\t' | '\r') => format!("'{text}"),
        _ => text.to_owned(),
    }
}

#[cfg(test)]
mod csv_safe_tests {
    use super::csv_safe_cell;

    #[test]
    fn formula_starts_get_an_apostrophe_and_other_text_is_kept() {
        for text in ["=1+1", "+1", "-2", "@SUM(A1)", "\tx", "\rx"] {
            assert_eq!(csv_safe_cell(text), format!("'{text}"));
        }
        for text in ["", "calme", "a=b", "'=déjà", "12"] {
            assert_eq!(csv_safe_cell(text), text);
        }
    }
}

pub fn cell_text(value: &Value) -> String {
    match value {
        Value::Null => String::new(),
        Value::String(text) => text.clone(),
        Value::Number(number) => match number.as_i64() {
            Some(whole) => whole.to_string(),
            None => match number.as_f64() {
                Some(float) if float.fract() == 0.0 && float.abs() < 1e15 => (float as i64).to_string(),
                _ => number.to_string(),
            },
        },
        other => other.to_string(),
    }
}

/// Typed values of a row kept as text: numbers, integers and bools come back typed.
pub fn typed_values(columns: &[BaseColumn], cells: &[String]) -> Map<String, Value> {
    let mut values = Map::new();
    for (column, text) in columns.iter().zip(cells) {
        if text.is_empty() {
            continue;
        }
        let value = match column.kind.as_str() {
            "integer" => text.parse::<i64>().map(Value::from).ok(),
            "number" => text
                .parse::<f64>()
                .ok()
                .and_then(serde_json::Number::from_f64)
                .map(Value::Number),
            "bool" => match text.as_str() {
                "true" => Some(Value::Bool(true)),
                "false" => Some(Value::Bool(false)),
                _ => None,
            },
            _ => None,
        };
        values.insert(column.name.clone(), value.unwrap_or_else(|| Value::String(text.clone())));
    }
    values
}

/// Deterministic id of a row of an imported snapshot: the same row keeps the same id from
/// one snapshot to the next. `occurrence` tells identical rows of one snapshot apart.
fn imported_row_id(account: &str, space: &str, base: &str, occurrence: usize, cells: &[String]) -> String {
    let mut hasher = Sha256::new();
    for part in ["arcula-imported-row", account, space, base] {
        hasher.update(part.as_bytes());
        hasher.update(b"\x1f");
    }
    hasher.update(occurrence.to_be_bytes());
    for cell in cells {
        hasher.update(b"\x1e");
        hasher.update(cell.as_bytes());
    }
    let digest = hasher.finalize();
    crate::event::hex(&digest[..16])
}

impl Base {
    /// A computed base: never stored in the journal, built at read time from other data (a view).
    /// Its rows are active rows in the given order.
    pub fn computed(id: String, account: &str, space: &str, name: &str, columns: Vec<BaseColumn>, rows: Vec<BaseRow>, created_at: i64) -> Base {
        let mut base = Base {
            id,
            account: account.to_string(),
            space: space.to_string(),
            name: name.to_string(),
            columns,
            rows: Vec::new(),
            created_at,
            row_log: Vec::new(),
            dropped: None,
            active: Vec::new(),
            by_id: HashMap::new(),
            origins: HashMap::new(),
            successor: HashMap::new(),
            is_view: true,
        };
        for row in rows {
            base.add_row(row);
        }
        base
    }

    /// Whether `base_dropped` hid the base.
    pub fn is_dropped(&self) -> bool {
        self.dropped.is_some()
    }

    pub fn active_count(&self) -> usize {
        self.active.len()
    }

    /// The active rows, in the order of `rows`.
    pub fn active_rows(&self) -> impl Iterator<Item = &BaseRow> + '_ {
        self.active.iter().map(|index| &self.row_log[*index])
    }

    pub fn row_by_id(&self, id: &str) -> Option<&BaseRow> {
        self.by_id.get(id).map(|index| &self.row_log[*index])
    }

    /// Position of a row in the journal order, to tell rows of the same `at` apart.
    pub fn row_position(&self, id: &str) -> Option<usize> {
        self.by_id.get(id).copied()
    }

    /// The current version of the row first written with this origin: the end of its
    /// chain of replacements.
    pub fn origin_row(&self, app: &str, id: &str) -> Option<&BaseRow> {
        let mut index = *self.origins.get(&(app.to_string(), id.to_string()))?;
        while let Some(next) = self.successor.get(&index) {
            index = *next;
        }
        Some(&self.row_log[index])
    }

    fn cells_of(&self, values: &Map<String, Value>) -> Vec<String> {
        self.columns
            .iter()
            .map(|column| values.get(&column.name).map(cell_text).unwrap_or_default())
            .collect()
    }

    fn insert_log(&mut self, row: BaseRow) -> usize {
        let index = self.row_log.len();
        self.by_id.insert(row.id.clone(), index);
        if let Some(origin) = &row.origin {
            self.origins.entry(origin.clone()).or_insert(index);
        }
        self.row_log.push(row);
        index
    }

    fn add_row(&mut self, row: BaseRow) {
        if self.by_id.contains_key(&row.id) {
            return;
        }
        let cells = self.cells_of(&row.values);
        let index = self.insert_log(row);
        self.active.push(index);
        self.rows.push(cells);
    }

    fn supersede_row(&mut self, old: &str, reason: Option<String>, new: BaseRow) {
        let Some(&old_index) = self.by_id.get(old) else { return };
        let Some(position) = self.active.iter().position(|index| *index == old_index) else {
            return;
        };
        if self.by_id.contains_key(&new.id) {
            return;
        }
        self.row_log[old_index].status = RowStatus::Superseded;
        self.row_log[old_index].reason = reason;
        let cells = self.cells_of(&new.values);
        let new_index = self.insert_log(new);
        self.successor.insert(old_index, new_index);
        self.active[position] = new_index;
        self.rows[position] = cells;
    }

    fn retire_row(&mut self, id: &str, reason: Option<String>) {
        let Some(&index) = self.by_id.get(id) else { return };
        let Some(position) = self.active.iter().position(|held| *held == index) else {
            return;
        };
        self.row_log[index].status = RowStatus::Retired;
        self.row_log[index].reason = reason;
        self.active.remove(position);
        self.rows.remove(position);
    }

    /// Replaces the active rows by a snapshot. Rows that stay keep their id and history;
    /// rows that are gone are retired, not erased.
    fn import_rows(
        &mut self,
        rows: Vec<Vec<String>>,
        ids: Option<Vec<String>>,
        ats: Option<Vec<i64>>,
        event: &Event,
    ) {
        let previous = std::mem::take(&mut self.active);
        let mut occurrences: HashMap<String, usize> = HashMap::new();
        let mut kept: HashSet<usize> = HashSet::new();
        for (position, cells) in rows.iter().enumerate() {
            let given = ids
                .as_ref()
                .and_then(|ids| ids.get(position))
                .filter(|id| !id.is_empty())
                .filter(|id| self.by_id.get(*id).is_none_or(|index| !kept.contains(index)));
            let id = match given {
                Some(id) => id.clone(),
                None => {
                    let counter = occurrences.entry(cells.join("\x1e")).or_insert(0);
                    let id = imported_row_id(&event.account, &event.space, &self.id, *counter, cells);
                    *counter += 1;
                    id
                }
            };
            let values = typed_values(&self.columns, cells);
            let at = ats.as_ref().and_then(|ats| ats.get(position)).copied().unwrap_or(event.at);
            let index = match self.by_id.get(&id).copied() {
                Some(index) if !kept.contains(&index) => {
                    let row = &mut self.row_log[index];
                    row.status = RowStatus::Active;
                    row.reason = None;
                    row.values = values;
                    index
                }
                Some(_) => continue,
                None => self.insert_log(BaseRow {
                    id,
                    base: self.id.clone(),
                    values,
                    at,
                    author: event.actor.clone(),
                    source: "import".into(),
                    origin: None,
                    created_at: event.at,
                    replaces: None,
                    status: RowStatus::Active,
                    reason: None,
                }),
            };
            kept.insert(index);
            self.active.push(index);
        }
        for index in previous {
            if !kept.contains(&index) {
                let row = &mut self.row_log[index];
                row.status = RowStatus::Retired;
                row.reason = Some("Absent from the import".into());
            }
        }
        self.rows = rows;
    }
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
pub struct Dashboard {
    pub id: String,
    #[serde(default)]
    pub account: String,
    #[serde(default)]
    pub space: String,
    pub title: String,
    pub definition: Value,
    /// File name of the manifest when the import kept it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
    /// Time of the journal event that wrote it.
    #[serde(default)]
    pub updated_at: i64,
}

#[derive(Clone, Copy, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum FileStatus {
    Active,
    Retired,
    Superseded,
}

impl FileStatus {
    pub fn as_str(self) -> &'static str {
        match self {
            FileStatus::Active => "active",
            FileStatus::Retired => "retired",
            FileStatus::Superseded => "superseded",
        }
    }
}

/// A stored file: the record lives in the journal, the content on disk under its hash.
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
pub struct FileRecord {
    pub id: String,
    pub account: String,
    pub space: String,
    pub name: String,
    pub mime: String,
    pub size: u64,
    pub sha256: String,
    /// Hash of the preview image given at deposit, kept with the blobs.
    #[serde(default)]
    pub preview: Option<String>,
    pub note: Option<String>,
    pub created_at: i64,
    pub status: FileStatus,
    pub reason: Option<String>,
    pub replaces: Option<String>,
    /// Position in the journal: orders files created in the same second.
    pub seq: u64,
}

/// Value shared between successive snapshots of the state. Cloning is a reference-count bump;
/// the first mutable access copies just this value when a reader still holds the old one.
#[derive(Debug, Default)]
pub struct Shared<T>(std::sync::Arc<T>);

impl<T> Shared<T> {
    pub fn new(value: T) -> Self {
        Shared(std::sync::Arc::new(value))
    }
}
impl<T> From<T> for Shared<T> {
    fn from(value: T) -> Self {
        Shared::new(value)
    }
}
impl<T> Clone for Shared<T> {
    fn clone(&self) -> Self {
        Shared(self.0.clone())
    }
}
impl<T> std::ops::Deref for Shared<T> {
    type Target = T;
    fn deref(&self) -> &T {
        &self.0
    }
}
impl<T: Clone> std::ops::DerefMut for Shared<T> {
    fn deref_mut(&mut self) -> &mut T {
        std::sync::Arc::make_mut(&mut self.0)
    }
}
impl<T: PartialEq> PartialEq for Shared<T> {
    fn eq(&self, other: &Self) -> bool {
        self.0 == other.0
    }
}

/// Ordered map with structural sharing: cloning the whole state costs O(1), and an update copies
/// only the path to the changed entry. Values are `Shared`, so a changed entry is copied alone.
pub struct SharedMap<K: Ord + Clone, V: Clone>(im::OrdMap<K, Shared<V>>);

impl<K: Ord + Clone, V: Clone> Default for SharedMap<K, V> {
    fn default() -> Self {
        SharedMap(im::OrdMap::new())
    }
}
impl<K: Ord + Clone, V: Clone> Clone for SharedMap<K, V> {
    fn clone(&self) -> Self {
        SharedMap(self.0.clone())
    }
}
impl<K: Ord + Clone + std::fmt::Debug, V: Clone + std::fmt::Debug> std::fmt::Debug for SharedMap<K, V> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_map().entries(self.iter()).finish()
    }
}
impl<K: Ord + Clone, V: Clone> SharedMap<K, V> {
    pub fn get<Q: Ord + ?Sized>(&self, key: &Q) -> Option<&V>
    where
        K: std::borrow::Borrow<Q>,
    {
        self.0.get(key).map(|value| &**value)
    }
    pub fn get_mut<Q: Ord + ?Sized>(&mut self, key: &Q) -> Option<&mut V>
    where
        K: std::borrow::Borrow<Q>,
    {
        self.0.get_mut(key).map(|value| &mut **value)
    }
    pub fn contains_key<Q: Ord + ?Sized>(&self, key: &Q) -> bool
    where
        K: std::borrow::Borrow<Q>,
    {
        self.0.contains_key(key)
    }
    pub fn insert(&mut self, key: K, value: V) {
        self.0.insert(key, Shared::new(value));
    }
    pub fn remove<Q: Ord + ?Sized>(&mut self, key: &Q) -> Option<Shared<V>>
    where
        K: std::borrow::Borrow<Q>,
    {
        self.0.remove(key)
    }
    pub fn values(&self) -> impl DoubleEndedIterator<Item = &V> {
        self.0.values().map(|value| &**value)
    }
    pub fn iter(&self) -> impl DoubleEndedIterator<Item = (&K, &V)> {
        self.0.iter().map(|(key, value)| (key, &**value))
    }
    pub fn keys(&self) -> impl DoubleEndedIterator<Item = &K> {
        self.0.keys()
    }
    pub fn len(&self) -> usize {
        self.0.len()
    }
    pub fn is_empty(&self) -> bool {
        self.0.is_empty()
    }
    /// The entry for `key`, created with `make` when missing.
    pub fn entry(&mut self, key: K) -> Entry<'_, K, V> {
        Entry { map: self, key }
    }
}
pub struct Entry<'a, K: Ord + Clone, V: Clone> {
    map: &'a mut SharedMap<K, V>,
    key: K,
}
impl<'a, K: Ord + Clone, V: Clone> Entry<'a, K, V> {
    pub fn or_insert_with(self, make: impl FnOnce() -> V) -> &'a mut V {
        &mut **self.map.0.entry(self.key).or_insert_with(|| Shared::new(make()))
    }
}
impl<'a, K: Ord + Clone, V: Clone> IntoIterator for &'a SharedMap<K, V> {
    type Item = (&'a K, &'a V);
    type IntoIter = Box<dyn DoubleEndedIterator<Item = (&'a K, &'a V)> + 'a>;
    fn into_iter(self) -> Self::IntoIter {
        Box::new(self.iter())
    }
}
impl<K: Ord + Clone, V: Clone, Q: Ord + ?Sized> std::ops::Index<&Q> for SharedMap<K, V>
where
    K: std::borrow::Borrow<Q>,
{
    type Output = V;
    fn index(&self, key: &Q) -> &V {
        self.get(key).expect("key present in the map")
    }
}

/// Materialised view of the journal. Rebuilt by replay; never edited directly.
#[derive(Clone, Debug, Default)]
pub struct State {
    pub spaces: SharedMap<(String, String), Space>,
    pub notes: SharedMap<(String, String, String), Note>,
    pub bases: SharedMap<(String, String, String), Base>,
    pub dashboards: SharedMap<(String, String, String), Dashboard>,
    /// Dashboards whose journal event could not be decoded. They are kept aside
    /// so one broken dashboard only affects its own page, not the whole memory.
    pub broken_dashboards: im::OrdMap<(String, String, String), String>,
    pub aliases: im::OrdMap<String, String>,
    pub files: SharedMap<(String, String, String), FileRecord>,
    file_seq: u64,
    /// Retired spaces, hidden from listings but not erased: a `space_created` or
    /// `space_labeled` event on the same name brings the space back.
    pub retired_spaces: std::collections::BTreeSet<(String, String)>,
    /// Notes named by a `replaces` link before they exist: marked replaced on creation.
    pending_replaced: std::collections::BTreeSet<(String, String, String)>,
}

impl State {
    pub fn replay(events: &[Event]) -> Result<Self> {
        let mut state = State::default();
        for event in events {
            state.apply(event)?;
        }
        Ok(state)
    }

    pub fn apply(&mut self, event: &Event) -> Result<()> {
        self.apply_inner(event)?;
        if let Some(note_id) = event.payload.get("note_id").and_then(Value::as_str) {
            if let Some(note) = self.notes.get_mut(&(event.account.clone(), event.space.clone(), note_id.to_string())) {
                note.last_seq = event.seq;
            }
        }
        Ok(())
    }

    fn apply_inner(&mut self, event: &Event) -> Result<()> {
        match event.kind {
            EventKind::SpaceCreated => {
                self.retired_spaces.remove(&(event.account.clone(), event.space.clone()));
                self.spaces
                    .entry((event.account.clone(), event.space.clone()))
                    .or_insert_with(|| Space {
                        account: event.account.clone(),
                        space: event.space.clone(),
                        created_at: event.at,
                        label: None,
                        parent: None,
                    });
            }
            EventKind::NoteCreated | EventKind::NoteUpdated => {
                let payload: NotePayload = serde_json::from_value(event.payload.clone())
                    .map_err(|error| Error::Invalid(format!("note payload: {error}")))?;
                // Without an id of its own, a note takes the one of its creation event: a random
                // one would give it a new address on every replay.
                let id = payload.note_id.clone().unwrap_or_else(|| event.id.clone());
                let key = (event.account.clone(), event.space.clone(), id.clone());
                let note_key_id = id.clone();
                let replaces_target = payload.replaces.clone();
                if let Some(note) = self.notes.get_mut(&key) {
                    note.apply_payload(&payload, event.at);
                } else {
                    self.notes.insert(
                        key,
                        Note {
                            id,
                            account: event.account.clone(),
                            space: event.space.clone(),
                            title: payload.title,
                            body: payload.body,
                            tags: payload.tags,
                            links: payload.links,
                            source: payload.source,
                            status: NoteStatus::Active,
                            version: 1,
                            created_at: event.at,
                            updated_at: event.at,
                            last_seq: event.seq,
                            pinned: payload.pinned,
                            replaces: payload.replaces.clone(),
                            history: Vec::new(),
                        },
                    );
                }
                self.spaces
                    .entry((event.account.clone(), event.space.clone()))
                    .or_insert_with(|| Space {
                        account: event.account.clone(),
                        space: event.space.clone(),
                        created_at: event.at,
                        label: None,
                        parent: None,
                    });
                self.link_replacement(&event.account, &event.space, &note_key_id, replaces_target);
            }
            EventKind::NoteRetracted => {
                let payload: NotePayload = serde_json::from_value(event.payload.clone())
                    .map_err(|error| Error::Invalid(format!("note payload: {error}")))?;
                if let Some(note_id) = payload.note_id {
                    let key = (event.account.clone(), event.space.clone(), note_id);
                    let note = self
                        .notes
                        .get_mut(&key)
                        .ok_or_else(|| Error::NotFound("note to retract".into()))?;
                    let snapshot = note.snapshot();
                    note.history.push(snapshot);
                    note.status = NoteStatus::Retracted;
                    note.version += 1;
                    note.updated_at = event.at;
                }
            }
            EventKind::KeyRotated | EventKind::KeyCreated | EventKind::KeyRevoked => {}
            EventKind::SpaceLabeled => {
                self.retired_spaces.remove(&(event.account.clone(), event.space.clone()));
                let label = event
                    .payload
                    .get("label")
                    .and_then(Value::as_str)
                    .map(str::to_string);
                let parent = event
                    .payload
                    .get("parent")
                    .and_then(Value::as_str)
                    .map(str::to_string);
                let space = self
                    .spaces
                    .entry((event.account.clone(), event.space.clone()))
                    .or_insert_with(|| Space {
                        account: event.account.clone(),
                        space: event.space.clone(),
                        created_at: event.at,
                        label: None,
                        parent: None,
                    });
                space.label = label;
                space.parent = parent;
            }
            EventKind::BaseImported => {
                let base: Base = serde_json::from_value(event.payload.clone())
                    .map_err(|error| Error::Invalid(format!("base payload: {error}")))?;
                let ids: Option<Vec<String>> = event
                    .payload
                    .get("row_ids")
                    .and_then(Value::as_array)
                    .map(|items| items.iter().map(|id| id.as_str().unwrap_or("").to_string()).collect())
                    .filter(|ids: &Vec<String>| ids.len() == base.rows.len());
                let ats: Option<Vec<i64>> = event
                    .payload
                    .get("row_at")
                    .and_then(Value::as_array)
                    .map(|items| items.iter().map(|at| at.as_i64().unwrap_or(event.at)).collect())
                    .filter(|ats: &Vec<i64>| ats.len() == base.rows.len());
                let key = (event.account.clone(), event.space.clone(), base.id.clone());
                let rows = base.rows.clone();
                let mut next = Base {
                    account: event.account.clone(),
                    space: event.space.clone(),
                    rows: Vec::new(),
                    ..base
                };
                if let Some(mut old) = self.bases.remove(&key) {
                    next.row_log = std::mem::take(&mut old.row_log);
                    next.by_id = std::mem::take(&mut old.by_id);
                    next.origins = std::mem::take(&mut old.origins);
                    next.successor = std::mem::take(&mut old.successor);
                    next.active = std::mem::take(&mut old.active);
                }
                next.import_rows(rows, ids, ats, event);
                self.bases.insert(key, next);
            }
            EventKind::BaseCreated => {
                let text = |name: &str| event.payload.get(name).and_then(Value::as_str).map(str::to_string);
                let (Some(id), Some(name)) = (text("id"), text("name")) else {
                    return Err(Error::Invalid("base payload".into()));
                };
                let columns: Vec<BaseColumn> = serde_json::from_value(
                    event.payload.get("columns").cloned().unwrap_or(Value::Null),
                )
                .map_err(|error| Error::Invalid(format!("base payload: {error}")))?;
                let key = (event.account.clone(), event.space.clone(), id.clone());
                match self.bases.get_mut(&key) {
                    // The same base again after a drop brings it back.
                    Some(base) => base.dropped = None,
                    None => {
                        self.bases.insert(
                            key,
                            Base {
                                id,
                                account: event.account.clone(),
                                space: event.space.clone(),
                                name,
                                columns,
                                rows: Vec::new(),
                                created_at: event.payload.get("created_at").and_then(Value::as_i64).unwrap_or(event.at),
                                row_log: Vec::new(),
                                dropped: None,
                                active: Vec::new(),
                                by_id: HashMap::new(),
                                origins: HashMap::new(),
                                successor: HashMap::new(),
                                is_view: false,
                            },
                        );
                    }
                }
                self.spaces
                    .entry((event.account.clone(), event.space.clone()))
                    .or_insert_with(|| Space {
                        account: event.account.clone(),
                        space: event.space.clone(),
                        created_at: event.at,
                        label: None,
                        parent: None,
                    });
            }
            EventKind::RowsAdded => {
                let Some(base) = self.base_for_event(event) else { return Ok(()) };
                let rows = event.payload.get("rows").and_then(Value::as_array).cloned().unwrap_or_default();
                for item in &rows {
                    if let Some(row) = row_from_payload(&base.id, item, event, None) {
                        base.add_row(row);
                    }
                }
            }
            EventKind::RowSuperseded => {
                let Some(base) = self.base_for_event(event) else { return Ok(()) };
                let old = event.payload.get("row").and_then(Value::as_str).unwrap_or("").to_string();
                let reason = event.payload.get("reason").and_then(Value::as_str).map(str::to_string);
                if let Some(new) = event
                    .payload
                    .get("new")
                    .and_then(|item| row_from_payload(&base.id, item, event, Some(old.clone())))
                {
                    base.supersede_row(&old, reason, new);
                }
            }
            EventKind::RowRetired => {
                let Some(base) = self.base_for_event(event) else { return Ok(()) };
                let id = event.payload.get("row").and_then(Value::as_str).unwrap_or("").to_string();
                let reason = event.payload.get("reason").and_then(Value::as_str).map(str::to_string);
                base.retire_row(&id, reason);
            }
            EventKind::BaseDropped => {
                if let Some(base) = self.base_for_event(event) {
                    base.dropped = Some(
                        event.payload.get("reason").and_then(Value::as_str).unwrap_or("").to_string(),
                    );
                }
            }
            EventKind::DashboardImported => {
                let key = |id: String| (event.account.clone(), event.space.clone(), id);
                match serde_json::from_value::<Dashboard>(event.payload.clone()) {
                    Ok(dashboard) => {
                        self.broken_dashboards.remove(&key(dashboard.id.clone()));
                        self.dashboards.insert(
                            key(dashboard.id.clone()),
                            Dashboard {
                                account: event.account.clone(),
                                space: event.space.clone(),
                                updated_at: event.at,
                                ..dashboard
                            },
                        );
                    }
                    // A dashboard whose payload no longer decodes is recorded
                    // aside: its own page reports the problem, every other
                    // space, note and dashboard keeps working.
                    Err(error) => {
                        let id = event
                            .payload
                            .get("id")
                            .and_then(Value::as_str)
                            .filter(|id| !id.is_empty())
                            .unwrap_or(event.id.as_str())
                            .to_string();
                        self.dashboards.remove(&key(id.clone()));
                        self.broken_dashboards.insert(
                            key(id),
                            format!("dashboard payload: {error}"),
                        );
                    }
                }
            }
            EventKind::AliasDefined => {
                if let (Some(name), Some(id)) = (
                    event.payload.get("name").and_then(Value::as_str),
                    event.payload.get("id").and_then(Value::as_str),
                ) {
                    if id.is_empty() {
                        self.aliases.remove(name);
                    } else {
                        self.aliases.insert(name.to_string(), id.to_string());
                    }
                }
            }
            EventKind::FileStored => {
                let text = |name: &str| event.payload.get(name).and_then(Value::as_str).map(str::to_string);
                let (Some(id), Some(name), Some(sha256)) = (text("id"), text("name"), text("sha256")) else {
                    return Err(Error::Invalid("file payload".into()));
                };
                let replaces = text("replaces").filter(|old| old != &id);
                self.file_seq += 1;
                self.files.insert(
                    (event.account.clone(), event.space.clone(), id.clone()),
                    FileRecord {
                        id: id.clone(),
                        account: event.account.clone(),
                        space: event.space.clone(),
                        name,
                        mime: text("mime").unwrap_or_else(|| "application/octet-stream".into()),
                        size: event.payload.get("size").and_then(Value::as_u64).unwrap_or(0),
                        sha256,
                        preview: text("preview"),
                        note: text("note"),
                        created_at: event.at,
                        status: FileStatus::Active,
                        reason: None,
                        replaces: replaces.clone(),
                        seq: self.file_seq,
                    },
                );
                if let Some(old) = replaces {
                    if let Some(previous) =
                        self.files.get_mut(&(event.account.clone(), event.space.clone(), old))
                    {
                        if previous.status == FileStatus::Active {
                            previous.status = FileStatus::Superseded;
                            previous.reason = Some(format!("Replaced by {id}"));
                        }
                    }
                }
                self.spaces
                    .entry((event.account.clone(), event.space.clone()))
                    .or_insert_with(|| Space {
                        account: event.account.clone(),
                        space: event.space.clone(),
                        created_at: event.at,
                        label: None,
                        parent: None,
                    });
            }
            EventKind::FileRetired => {
                if let Some(id) = event.payload.get("id").and_then(Value::as_str) {
                    if let Some(file) =
                        self.files.get_mut(&(event.account.clone(), event.space.clone(), id.to_string()))
                    {
                        file.status = FileStatus::Retired;
                        file.reason = event.payload.get("reason").and_then(Value::as_str).map(str::to_string);
                    }
                }
            }
            EventKind::SpaceRetired => {
                self.retired_spaces.insert((event.account.clone(), event.space.clone()));
            }
            EventKind::NoteConfirmed => {
                let payload: NotePayload = serde_json::from_value(event.payload.clone())
                    .map_err(|error| Error::Invalid(format!("note payload: {error}")))?;
                if let Some(note_id) = payload.note_id {
                    let key = (event.account.clone(), event.space.clone(), note_id);
                    let note = self
                        .notes
                        .get_mut(&key)
                        .ok_or_else(|| Error::NotFound("note to confirm".into()))?;
                    let snapshot = note.snapshot();
                    note.history.push(snapshot);
                    note.status = NoteStatus::Confirmed;
                    note.version += 1;
                    note.updated_at = event.at;
                }
            }
        }
        Ok(())
    }

    /// A note created with `replaces` makes the older note replaced. The older note may
    /// arrive later in the journal (an import writes in identifier order): it is then
    /// marked on creation.
    fn link_replacement(
        &mut self,
        account: &str,
        space: &str,
        new_id: &str,
        target: Option<String>,
    ) {
        let own = (account.to_string(), space.to_string(), new_id.to_string());
        if self.pending_replaced.remove(&own) {
            if let Some(note) = self.notes.get_mut(&own) {
                if matches!(note.status, NoteStatus::Active | NoteStatus::Confirmed) {
                    note.status = NoteStatus::Replaced;
                }
            }
        }
        let Some(target) = target.filter(|target| target != new_id) else {
            return;
        };
        let key = (account.to_string(), space.to_string(), target);
        match self.notes.get_mut(&key) {
            Some(note) => {
                if matches!(note.status, NoteStatus::Active | NoteStatus::Confirmed) {
                    note.status = NoteStatus::Replaced;
                }
            }
            None => {
                self.pending_replaced.insert(key);
            }
        }
    }

    fn base_for_event(&mut self, event: &Event) -> Option<&mut Base> {
        let id = event.payload.get("base").and_then(Value::as_str)?;
        self.bases
            .get_mut(&(event.account.clone(), event.space.clone(), id.to_string()))
    }

    /// The bases of an account that `base_dropped` did not hide.
    pub fn live_bases<'a>(&'a self, account: &'a str) -> impl Iterator<Item = &'a Base> + 'a {
        self.bases
            .values()
            .map(|base| base)
            .filter(move |base| base.account == account && !base.is_dropped())
    }

    pub fn notes_in(&self, account: &str, space: &str) -> Vec<&Note> {
        self.notes
            .values()
            .map(|note| note)
            .filter(|note| note.account == account && note.space == space)
            .collect()
    }

    pub fn note(&self, account: &str, space: &str, note_id: &str) -> Option<&Note> {
        self.notes
            .get(&(account.to_string(), space.to_string(), note_id.to_string()))
            .map(|note| note)
    }

    pub fn note_count(&self, account: &str, space: &str) -> usize {
        self.notes_in(account, space).len()
    }

    pub fn is_retired(&self, account: &str, space: &str) -> bool {
        self.retired_spaces.contains(&(account.to_string(), space.to_string()))
    }

    /// A space and all its descendants through `parent` (the space itself comes first).
    pub fn subtree(&self, account: &str, space: &str) -> Vec<String> {
        let mut found = vec![space.to_string()];
        let mut index = 0;
        while index < found.len() {
            let current = found[index].clone();
            for ((owner, name), info) in &self.spaces {
                if owner == account && info.parent.as_deref() == Some(current.as_str()) && !found.contains(name) {
                    found.push(name.clone());
                }
            }
            index += 1;
        }
        found
    }
}

fn row_from_payload(base: &str, item: &Value, event: &Event, replaces: Option<String>) -> Option<BaseRow> {
    let text = |name: &str| item.get(name).and_then(Value::as_str).map(str::to_string);
    let origin = item.get("origin").and_then(Value::as_array).and_then(|pair| {
        Some((pair.first()?.as_str()?.to_string(), pair.get(1)?.as_str()?.to_string()))
    });
    Some(BaseRow {
        id: text("id")?,
        base: base.to_string(),
        values: item.get("values").and_then(Value::as_object).cloned().unwrap_or_default(),
        at: item.get("at").and_then(Value::as_i64).unwrap_or(event.at),
        author: text("author").unwrap_or_else(|| event.actor.clone()),
        source: text("source").unwrap_or_else(|| "mcp".into()),
        origin,
        created_at: event.at,
        replaces,
        status: RowStatus::Active,
        reason: None,
    })
}
