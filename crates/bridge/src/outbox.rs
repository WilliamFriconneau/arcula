// SPDX-License-Identifier: AGPL-3.0-only
//! The outbox: a folder of its own that holds only what waits to be sent, and
//! the last few that were. No database, no copy of the memory. A capture is
//! written whole (a temporary file, then a rename) before anything says it is
//! kept, so a crash or a closed lid loses nothing.
//!
//! `queue/<id>.json` is an item waiting (or refused for good), `queue/<id>.bin`
//! its bytes; `sent/<id>.json` is the short record of one that went.
//!
//! Ported from the archived hemcp-bridge core (`crates/bridge/src/outbox.rs`),
//! trimmed to what the Scribe app deposits: audio files.

use std::fs;
use std::io::Write;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

/// How many records of what went are kept to show.
const SENT_KEPT: usize = 50;
/// An item the server could not take this many times is given up (kept, marked).
const ATTEMPTS: u32 = 5;

/// One item, as stored.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Entry {
    pub id: String,
    pub title: String,
    /// The file's name as it was on the machine (kept for the deposit).
    pub source_name: String,
    pub mime: String,
    pub created_at: i64,
    pub bytes: u64,
    pub attempts: u32,
    /// `queued`, `sending`, `sent`, `refused`.
    pub state: String,
    pub detail: String,
    /// When the server took it (Unix time), 0 while it waits.
    pub sent_at: i64,
}

/// The outbox of one app install: a folder of its own.
pub struct Outbox {
    dir: PathBuf,
}

impl Outbox {
    pub fn open(dir: impl AsRef<Path>) -> std::io::Result<Outbox> {
        let dir = dir.as_ref().to_path_buf();
        fs::create_dir_all(dir.join("queue"))?;
        fs::create_dir_all(dir.join("sent"))?;
        Ok(Outbox { dir })
    }

    /// Keeps a capture: written whole before anything says it is kept.
    pub fn keep(
        &self,
        title: &str,
        source_name: &str,
        mime: &str,
        bytes: &[u8],
        now: i64,
    ) -> std::io::Result<Entry> {
        let id = format!(
            "{}-{}",
            now,
            uuid::Uuid::new_v4().simple().to_string()[..12].to_string()
        );
        let entry = Entry {
            id: id.clone(),
            title: title.to_string(),
            source_name: source_name.to_string(),
            mime: mime.to_string(),
            created_at: now,
            bytes: bytes.len() as u64,
            attempts: 0,
            state: "queued".into(),
            detail: String::new(),
            sent_at: 0,
        };
        write_whole(self.dir.join("queue").join(format!("{id}.bin.tmp")), bytes)?;
        write_whole(
            self.dir.join("queue").join(format!("{id}.json.tmp")),
            (&serde_json::to_vec(&entry).unwrap_or_default()).as_slice(),
        )?;
        fs::rename(
            self.dir.join("queue").join(format!("{id}.bin.tmp")),
            self.dir.join("queue").join(format!("{id}.bin")),
        )?;
        fs::rename(
            self.dir.join("queue").join(format!("{id}.json.tmp")),
            self.dir.join("queue").join(format!("{id}.json")),
        )?;
        Ok(entry)
    }

    /// The items that wait, oldest first.
    pub fn queued(&self) -> Vec<Entry> {
        let mut items: Vec<Entry> = self
            .queue_dir()
            .read_dir()
            .map(|entries| {
                entries
                    .filter_map(|e| e.ok())
                    .filter(|e| e.path().extension().map(|x| x == "json").unwrap_or(false))
                    .filter_map(|e| fs::read(e.path()).ok())
                    .filter_map(|data| serde_json::from_slice::<Entry>(&data).ok())
                    .collect()
            })
            .unwrap_or_default();
        items.sort_by_key(|e| e.created_at);
        items
    }

    /// What was sent lately, newest first.
    pub fn sent(&self) -> Vec<Entry> {
        let mut items: Vec<Entry> = self
            .sent_dir()
            .read_dir()
            .map(|entries| {
                entries
                    .filter_map(|e| e.ok())
                    .filter_map(|e| fs::read(e.path()).ok())
                    .filter_map(|data| serde_json::from_slice::<Entry>(&data).ok())
                    .collect()
            })
            .unwrap_or_default();
        items.sort_by_key(|e| e.created_at);
        items.reverse();
        items
    }

    pub fn bytes_of(&self, entry: &Entry) -> std::io::Result<Vec<u8>> {
        fs::read(self.queue_dir().join(format!("{}.bin", entry.id)))
    }

    /// Marks one as sent: its record moves to `sent`, its bytes leave.
    pub fn mark_sent(&self, entry: &Entry, now: i64) -> std::io::Result<()> {
        let mut done = entry.clone();
        done.state = "sent".into();
        done.detail = String::new();
        done.attempts = 0;
        done.sent_at = now;
        write_whole(
            self.sent_dir().join(format!("{}.json.tmp", entry.id)),
            &serde_json::to_vec(&done).unwrap_or_default(),
        )?;
        fs::rename(
            self.sent_dir().join(format!("{}.json.tmp", entry.id)),
            self.sent_dir().join(format!("{}.json", entry.id)),
        )?;
        let _ = fs::remove_file(self.queue_dir().join(format!("{}.bin", entry.id)));
        let _ = fs::remove_file(self.queue_dir().join(format!("{}.json", entry.id)));
        self.trim_sent();
        Ok(())
    }

    /// Notes one more failed attempt. `false` when the item is given up
    /// (kept, marked `refused`: nothing is ever deleted from the outbox).
    pub fn mark_failed(&self, entry: &Entry, detail: &str) -> std::io::Result<bool> {
        let mut failed = entry.clone();
        failed.attempts += 1;
        failed.detail = detail.to_string();
        if failed.attempts >= ATTEMPTS {
            failed.state = "refused".into();
        }
        write_whole(
            self.queue_dir().join(format!("{}.json.tmp", entry.id)),
            serde_json::to_vec(&failed).unwrap_or_default().as_slice(),
        )?;
        fs::rename(
            self.queue_dir().join(format!("{}.json.tmp", entry.id)),
            self.queue_dir().join(format!("{}.json", entry.id)),
        )?;
        Ok(failed.state != "refused")
    }

    fn queue_dir(&self) -> PathBuf {
        self.dir.join("queue")
    }

    fn sent_dir(&self) -> PathBuf {
        self.dir.join("sent")
    }

    fn trim_sent(&self) {
        let sent = self.sent();
        for entry in sent.iter().skip(SENT_KEPT) {
            let _ = fs::remove_file(self.sent_dir().join(format!("{}.json", entry.id)));
        }
    }
}

/// A capture is written whole: a temporary file, flushed, then a rename.
fn write_whole(path: PathBuf, bytes: &[u8]) -> std::io::Result<()> {
    let mut file = fs::File::create(&path)?;
    file.write_all(bytes)?;
    file.sync_all()?;
    Ok(())
}
