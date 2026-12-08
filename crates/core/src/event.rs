// SPDX-License-Identifier: AGPL-3.0-only
use serde::{Deserialize, Serialize};
use serde_json::Value;
use sha2::{Digest, Sha256};

#[derive(Clone, Copy, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum EventKind {
    SpaceCreated,
    NoteCreated,
    NoteUpdated,
    NoteRetracted,
    NoteConfirmed,
    KeyRotated,
    SpaceLabeled,
    BaseImported,
    DashboardImported,
    AliasDefined,
    KeyCreated,
    KeyRevoked,
    SpaceRetired,
    FileStored,
    FileRetired,
    BaseCreated,
    RowsAdded,
    RowSuperseded,
    RowRetired,
    BaseDropped,
}

impl EventKind {
    pub fn as_str(self) -> &'static str {
        match self {
            EventKind::SpaceCreated => "space_created",
            EventKind::NoteCreated => "note_created",
            EventKind::NoteUpdated => "note_updated",
            EventKind::NoteRetracted => "note_retracted",
            EventKind::NoteConfirmed => "note_confirmed",
            EventKind::KeyRotated => "key_rotated",
            EventKind::SpaceLabeled => "space_labeled",
            EventKind::BaseImported => "base_imported",
            EventKind::DashboardImported => "dashboard_imported",
            EventKind::AliasDefined => "alias_defined",
            EventKind::KeyCreated => "key_created",
            EventKind::KeyRevoked => "key_revoked",
            EventKind::SpaceRetired => "space_retired",
            EventKind::FileStored => "file_stored",
            EventKind::FileRetired => "file_retired",
            EventKind::BaseCreated => "base_created",
            EventKind::RowsAdded => "rows_added",
            EventKind::RowSuperseded => "row_superseded",
            EventKind::RowRetired => "row_retired",
            EventKind::BaseDropped => "base_dropped",
        }
    }

    pub fn parse(value: &str) -> Option<Self> {
        Some(match value {
            "space_created" => EventKind::SpaceCreated,
            "note_created" => EventKind::NoteCreated,
            "note_updated" => EventKind::NoteUpdated,
            "note_retracted" => EventKind::NoteRetracted,
            "note_confirmed" => EventKind::NoteConfirmed,
            "key_rotated" => EventKind::KeyRotated,
            "space_labeled" => EventKind::SpaceLabeled,
            "base_imported" => EventKind::BaseImported,
            "dashboard_imported" => EventKind::DashboardImported,
            "alias_defined" => EventKind::AliasDefined,
            "key_created" => EventKind::KeyCreated,
            "key_revoked" => EventKind::KeyRevoked,
            "space_retired" => EventKind::SpaceRetired,
            "file_stored" => EventKind::FileStored,
            "file_retired" => EventKind::FileRetired,
            "base_created" => EventKind::BaseCreated,
            "rows_added" => EventKind::RowsAdded,
            "row_superseded" => EventKind::RowSuperseded,
            "row_retired" => EventKind::RowRetired,
            "base_dropped" => EventKind::BaseDropped,
            _ => return None,
        })
    }
}

/// Payload of every note event. `note_id` is absent on a plain creation.
#[derive(Clone, Debug, Default, Serialize, Deserialize, PartialEq)]
pub struct NotePayload {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub note_id: Option<String>,
    #[serde(default)]
    pub title: String,
    #[serde(default)]
    pub body: String,
    #[serde(default)]
    pub tags: Vec<String>,
    #[serde(default)]
    pub links: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub source: Option<String>,
    #[serde(default)]
    pub pinned: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub replaces: Option<String>,
}

/// One immutable entry of the journal. The journal is the only truth.
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
pub struct Event {
    pub seq: i64,
    pub id: String,
    pub account: String,
    pub space: String,
    pub kind: EventKind,
    pub at: i64,
    pub actor: String,
    pub payload: Value,
    pub prev_hash: String,
    pub hash: String,
}

impl Event {
    pub fn new(
        account: &str,
        space: &str,
        kind: EventKind,
        actor: &str,
        payload: Value,
        at: i64,
        prev_hash: &str,
    ) -> Self {
        let mut event = Event {
            seq: 0,
            id: uuid::Uuid::new_v4().to_string(),
            account: account.to_string(),
            space: space.to_string(),
            kind,
            at,
            actor: actor.to_string(),
            payload,
            prev_hash: prev_hash.to_string(),
            hash: String::new(),
        };
        event.hash = event.calculate_hash();
        event
    }

    pub fn calculate_hash(&self) -> String {
        let mut hasher = Sha256::new();
        for part in [
            self.id.as_str(),
            self.account.as_str(),
            self.space.as_str(),
            self.kind.as_str(),
            self.actor.as_str(),
        ] {
            hasher.update(part.as_bytes());
            hasher.update(b"\x1f");
        }
        hasher.update(self.at.to_be_bytes());
        hasher.update(self.payload.to_string().as_bytes());
        hasher.update(self.prev_hash.as_bytes());
        hex(&hasher.finalize())
    }
}

pub fn hex(bytes: &[u8]) -> String {
    let mut out = String::with_capacity(bytes.len() * 2);
    for byte in bytes {
        out.push_str(&format!("{byte:02x}"));
    }
    out
}
