// SPDX-License-Identifier: AGPL-3.0-only
//! The outbox: a folder of its own that holds only what waits to be sent, and
//! the last few that were. No database, no copy of the memory. A capture is
//! written whole (a temporary file, then a rename) before anything says it is
//! kept, so a crash or a closed lid loses nothing.
//!
//! `queue/<id>.json` is an item waiting (or one the server keeps refusing),
//! `queue/<id>.bin` its bytes; `sent/<id>.json` is the short record of one
//! that went. The item remembers the deposit's task id: an interrupted send
//! resumes at the server's own offset, it does not start a duplicate.

use std::fs;
use std::io::Write;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

/// How many records of what went are kept to show.
const SENT_KEPT: usize = 50;

/// How long without a heartbeat a flush's lock is judged dead. A single
/// request is capped at 600 s by the network timeouts, and the flush says
/// it is alive at every chunk: anything this old is a flush that crashed.
pub(crate) const FLUSH_STALE: u64 = 20 * 60;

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
    /// `queued`, `refused` (the server keeps saying no; tried again anyway);
    /// once sent: `sent`, then `ready` or `failed`.
    pub state: String,
    pub detail: String,
    /// When the server took it (Unix time), 0 while it waits.
    pub sent_at: i64,
    /// The deposit's task id once the server opened it, with the chunk size
    /// it asked for, for a resume without a duplicate and without a guess.
    #[serde(default)]
    pub task_id: Option<String>,
    #[serde(default)]
    pub chunk: Option<u64>,
    /// Why the last try failed, in one word ([`crate::DepositError::code`]);
    /// once sent, why the transcription did. Empty when nothing did.
    #[serde(default)]
    pub reason: String,
    /// The note the audio became: `space/id`.
    #[serde(default)]
    pub note: Option<String>,
    /// The app's own recording: it has no original elsewhere, and the screen
    /// says so when it is about to be removed.
    #[serde(default)]
    pub recording: bool,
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
        recording: bool,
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
            task_id: None,
            chunk: None,
            reason: String::new(),
            note: None,
            recording,
        };
        write_whole(self.dir.join("queue").join(format!("{id}.bin.tmp")), bytes)?;
        write_whole(
            self.dir.join("queue").join(format!("{id}.json.tmp")),
            &serde_json::to_vec(&entry).unwrap_or_default(),
        )?;
        rename_durably(
            self.dir.join("queue").join(format!("{id}.bin.tmp")),
            self.dir.join("queue").join(format!("{id}.bin")),
        )?;
        rename_durably(
            self.dir.join("queue").join(format!("{id}.json.tmp")),
            self.dir.join("queue").join(format!("{id}.json")),
        )?;
        Ok(entry)
    }

    /// The items that wait, oldest first: the queued ones and the ones the
    /// server keeps refusing, all of them tried again on the next flush.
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

    /// Remembers the deposit's task id and its chunk size before anything
    /// heavy is pushed: an interrupted send resumes, it does not duplicate.
    pub fn set_task(&self, entry: &Entry, task_id: &str, chunk: usize) -> std::io::Result<()> {
        let mut with_task = entry.clone();
        with_task.task_id = Some(task_id.to_string());
        with_task.chunk = Some(chunk as u64);
        write_whole(
            self.queue_dir().join(format!("{}.json.tmp", entry.id)),
            &serde_json::to_vec(&with_task).unwrap_or_default(),
        )?;
        rename_durably(
            self.queue_dir().join(format!("{}.json.tmp", entry.id)),
            self.queue_dir().join(format!("{}.json", entry.id)),
        )
    }

    /// Marks one as sent: the record is written and renamed into `sent`
    /// first, then the bytes leave. A removal that fails is said, never
    /// swallowed: the next flush sees an item without its bytes.
    pub fn mark_sent(&self, entry: &Entry, now: i64) -> std::io::Result<()> {
        let mut done = entry.clone();
        done.state = "sent".into();
        done.detail = String::new();
        done.reason = String::new();
        done.attempts = 0;
        done.sent_at = now;
        write_whole(
            self.sent_dir().join(format!("{}.json.tmp", entry.id)),
            &serde_json::to_vec(&done).unwrap_or_default(),
        )?;
        rename_durably(
            self.sent_dir().join(format!("{}.json.tmp", entry.id)),
            self.sent_dir().join(format!("{}.json", entry.id)),
        )?;
        fs::remove_file(self.queue_dir().join(format!("{}.bin", entry.id)))?;
        fs::remove_file(self.queue_dir().join(format!("{}.json", entry.id)))?;
        sync_dir(&self.queue_dir())?;
        self.trim_sent();
        Ok(())
    }

    /// Notes one failed attempt. A network failure or the server's own
    /// failure (`harmless`) changes nothing: it is not the item's fault.
    /// A refusal counts; after [`ATTEMPTS`] refusals the item is marked
    /// `refused`, shown to the person, and tried again anyway on the next
    /// flush: the key may have changed.
    pub fn mark_failed(
        &self,
        entry: &Entry,
        reason: &str,
        detail: &str,
        harmless: bool,
    ) -> std::io::Result<bool> {
        let mut failed = entry.clone();
        failed.reason = reason.to_string();
        failed.detail = detail.to_string();
        if !harmless {
            failed.attempts += 1;
            if failed.attempts >= crate::ATTEMPTS {
                failed.state = "refused".into();
            } else {
                failed.state = "queued".into();
            }
        }
        write_whole(
            self.queue_dir().join(format!("{}.json.tmp", entry.id)),
            &serde_json::to_vec(&failed).unwrap_or_default(),
        )?;
        rename_durably(
            self.queue_dir().join(format!("{}.json.tmp", entry.id)),
            self.queue_dir().join(format!("{}.json", entry.id)),
        )?;
        Ok(failed.state != "refused")
    }

    /// Writes down what became of an audio the server took.
    pub fn set_fate(&self, entry: &Entry) -> std::io::Result<()> {
        write_whole(
            self.sent_dir().join(format!("{}.json.tmp", entry.id)),
            &serde_json::to_vec(entry).unwrap_or_default(),
        )?;
        rename_durably(
            self.sent_dir().join(format!("{}.json.tmp", entry.id)),
            self.sent_dir().join(format!("{}.json", entry.id)),
        )
    }

    /// Takes one item off, because the person asked: a waiting one leaves
    /// with the app's copy of its audio, a sent one is only its record. The
    /// file the person pointed at, and the note, are never touched.
    pub fn remove(&self, id: &str) -> std::io::Result<()> {
        // An id is a name the outbox gave, never a way out of its folder.
        if id.is_empty() || !id.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-') {
            return Err(std::io::Error::new(
                std::io::ErrorKind::InvalidInput,
                "not an item",
            ));
        }
        for path in [
            self.queue_dir().join(format!("{id}.json")),
            self.queue_dir().join(format!("{id}.bin")),
            self.sent_dir().join(format!("{id}.json")),
        ] {
            match fs::remove_file(path) {
                Err(e) if e.kind() != std::io::ErrorKind::NotFound => return Err(e),
                _ => {}
            }
        }
        Ok(())
    }

    /// The person leaves the server: what it took is its own business now,
    /// and the tasks it opened mean nothing to the next one. What waits
    /// stays, whole.
    pub fn leave(&self) -> std::io::Result<()> {
        for entry in self.sent() {
            self.remove(&entry.id)?;
        }
        for mut entry in self.queued() {
            entry.task_id = None;
            entry.chunk = None;
            entry.attempts = 0;
            entry.state = "queued".into();
            entry.reason = String::new();
            entry.detail = String::new();
            write_whole(
                self.queue_dir().join(format!("{}.json.tmp", entry.id)),
                &serde_json::to_vec(&entry).unwrap_or_default(),
            )?;
            rename_durably(
                self.queue_dir().join(format!("{}.json.tmp", entry.id)),
                self.queue_dir().join(format!("{}.json", entry.id)),
            )?;
        }
        Ok(())
    }

    /// One flush at a time: the folder is its own lock. `Ok(None)` when
    /// another flush already runs. A flush that runs says it is alive
    /// ([`Guard::refresh`], at every chunk): a lock whose heartbeat is
    /// older than [`FLUSH_STALE`] belongs to a flush that died, and the
    /// next one takes it over.
    pub fn acquire_flush(&self) -> std::io::Result<Option<Guard>> {
        let lock = self.dir.join(".flush");
        match fs::create_dir(&lock) {
            Ok(()) => {
                let guard = Guard { dir: lock };
                guard.refresh();
                Ok(Some(guard))
            }
            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => {
                let fresh = fs::metadata(lock.join("alive"))
                    .and_then(|m| m.modified())
                    .or_else(|_| fs::metadata(&lock).and_then(|m| m.modified()))
                    .ok()
                    .and_then(|t| t.elapsed().ok())
                    .map(|age| age.as_secs() < FLUSH_STALE)
                    .unwrap_or(true);
                if fresh {
                    Ok(None)
                } else {
                    let _ = fs::remove_dir_all(&lock);
                    fs::create_dir(&lock)?;
                    let guard = Guard { dir: lock };
                    guard.refresh();
                    Ok(Some(guard))
                }
            }
            Err(e) => Err(e),
        }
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

/// The flush's guard: the folder exists, the lock holds; dropped, it goes.
/// While the flush runs it says so: [`refresh`](Guard::refresh) touches the
/// heartbeat file, or a long flush would be judged dead and doubled.
pub struct Guard {
    dir: PathBuf,
}

impl Guard {
    /// Says the flush is still alive. The deposit calls this at every chunk:
    /// an hour-long audio must never look like a crashed flush.
    pub fn refresh(&self) {
        let _ = fs::File::create(self.dir.join("alive"));
    }
}

impl Drop for Guard {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.dir);
    }
}

/// A capture is written whole: a temporary file, flushed, then a rename that
/// is flushed too.
fn write_whole(path: PathBuf, bytes: &[u8]) -> std::io::Result<()> {
    let mut file = fs::File::create(&path)?;
    file.write_all(bytes)?;
    file.sync_all()?;
    Ok(())
}

fn rename_durably(from: PathBuf, to: PathBuf) -> std::io::Result<()> {
    fs::rename(&from, &to)?;
    if let Some(parent) = to.parent() {
        sync_dir(parent)?;
    }
    Ok(())
}

/// The folder entry itself must reach the disk, or a rename can vanish on a
/// crash.
fn sync_dir(path: &Path) -> std::io::Result<()> {
    fs::File::open(path)?.sync_all()
}
