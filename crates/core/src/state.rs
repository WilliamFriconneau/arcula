// SPDX-License-Identifier: AGPL-3.0-only
use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};

use serde_json::Value;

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

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
pub struct BaseColumn {
    pub name: String,
    #[serde(default)]
    pub kind: String,
    #[serde(default)]
    pub required: bool,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
pub struct Base {
    pub id: String,
    #[serde(default)]
    pub account: String,
    #[serde(default)]
    pub space: String,
    pub name: String,
    pub columns: Vec<BaseColumn>,
    pub rows: Vec<Vec<String>>,
    pub created_at: i64,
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
    pub note: Option<String>,
    pub created_at: i64,
    pub status: FileStatus,
    pub reason: Option<String>,
    pub replaces: Option<String>,
    /// Position in the journal: orders files created in the same second.
    pub seq: u64,
}

/// Materialised view of the journal. Rebuilt by replay; never edited directly.
#[derive(Clone, Debug, Default)]
pub struct State {
    pub spaces: BTreeMap<(String, String), Space>,
    pub notes: BTreeMap<(String, String, String), Note>,
    pub bases: BTreeMap<(String, String, String), Base>,
    pub dashboards: BTreeMap<(String, String, String), Dashboard>,
    /// Dashboards whose journal event could not be decoded. They are kept aside
    /// so one broken dashboard only affects its own page, not the whole memory.
    pub broken_dashboards: BTreeMap<(String, String, String), String>,
    pub aliases: BTreeMap<String, String>,
    pub files: BTreeMap<(String, String, String), FileRecord>,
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
        match event.kind {
            EventKind::SpaceCreated => {
                self.retired_spaces.remove(&(event.account.clone(), event.space.clone()));
                self.spaces
                    .entry((event.account.clone(), event.space.clone()))
                    .or_insert(Space {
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
                let id = payload
                    .note_id
                    .clone()
                    .unwrap_or_else(|| uuid::Uuid::new_v4().to_string());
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
                            pinned: payload.pinned,
                            replaces: payload.replaces.clone(),
                            history: Vec::new(),
                        },
                    );
                }
                self.spaces
                    .entry((event.account.clone(), event.space.clone()))
                    .or_insert(Space {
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
                    note.history.push(note.snapshot());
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
                    .or_insert(Space {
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
                self.bases.insert(
                    (event.account.clone(), event.space.clone(), base.id.clone()),
                    Base {
                        account: event.account.clone(),
                        space: event.space.clone(),
                        ..base
                    },
                );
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
                    .or_insert(Space {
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
                    note.history.push(note.snapshot());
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

    pub fn notes_in(&self, account: &str, space: &str) -> Vec<&Note> {
        self.notes
            .values()
            .filter(|note| note.account == account && note.space == space)
            .collect()
    }

    pub fn note(&self, account: &str, space: &str, note_id: &str) -> Option<&Note> {
        self.notes
            .get(&(account.to_string(), space.to_string(), note_id.to_string()))
    }

    pub fn note_count(&self, account: &str, space: &str) -> usize {
        self.notes_in(account, space).len()
    }

    pub fn is_retired(&self, account: &str, space: &str) -> bool {
        self.retired_spaces.contains(&(account.to_string(), space.to_string()))
    }
}
