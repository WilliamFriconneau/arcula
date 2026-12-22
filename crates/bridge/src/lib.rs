// SPDX-License-Identifier: AGPL-3.0-only
//! The Rust core of the Loculus Scribe macOS app. Swift wraps it; anything
//! that decides or computes lives here.
//!
//! First slice: keep an audio in an offline outbox, then deposit it to a
//! Scribe server by its own `/voice/upload` route. A deposit starts where it
//! stopped (the task id and the server's offset are kept), a network failure
//! or the server's own failure never counts against the item, and nothing is
//! ever given up for good: change the key, flush again, it goes.
//!
//! Without a server, the same audio goes to a folder of Markdown notes
//! instead ([`folder`]).

pub mod connexion;
pub mod folder;
pub mod outbox;
pub mod upload;

use std::path::Path;
use std::sync::Mutex;

use serde::Serialize;

pub use folder::{Folder, FolderError, Note};
pub use outbox::{Entry, Outbox};
pub use upload::{DepositError, Fate, Reason, Scribe};

/// An item the server keeps refusing this many times is marked `refused` in
/// the outbox: shown to the person, tried again anyway on the next flush (the
/// key may have changed).
pub(crate) const ATTEMPTS: u32 = 5;

/// The only task states that say the server holds the whole audio and treats
/// it. Anything else: `error`, `cancelled`, or a status the app does not
/// know, is not a success; the audio stays and the failure is counted.
const ACCEPTED: [&str; 3] = ["queued", "running", "done"];

/// The server's words for an audio where nobody speaks: the one failure of
/// the transcription that is not one.
const NO_SPEECH: &str = "aucune parole détectée";

/// The item on its way right now, with how much of it went: said by the send
/// itself, for the screen, and never written down.
static ON_ITS_WAY: Mutex<Option<(String, u64)>> = Mutex::new(None);

fn on_its_way(now: Option<(String, u64)>) {
    *ON_ITS_WAY.lock().unwrap_or_else(|e| e.into_inner()) = now;
}

/// One audio, as the screen shows it.
#[derive(Debug, Serialize)]
pub struct Item {
    pub id: String,
    pub title: String,
    pub source_name: String,
    pub created_at: i64,
    /// `waiting`, `sending`, `refused`, `transcribing`, `ready` or `failed`.
    pub state: &'static str,
    /// Why, in one word; empty when there is nothing to say.
    pub reason: String,
    /// The server's own words, when it had some.
    pub detail: String,
    /// While it is sent: how much of it went, from 0 to 1.
    pub progress: f64,
    /// When the server took it (Unix time), 0 before.
    pub sent_at: i64,
    /// `space/id`, once the note is there.
    pub note: Option<String>,
    /// The app's own recording: no original elsewhere.
    pub recording: bool,
}

/// Everything the outbox holds, newest first.
pub fn items(outbox: &Outbox) -> Vec<Item> {
    let moving = ON_ITS_WAY.lock().unwrap_or_else(|e| e.into_inner()).clone();
    let mut items: Vec<Item> = Vec::new();
    // An item leaves the queue once its record is among the sent ones: read
    // in this order, one that moves meanwhile is seen, twice at worst.
    let waiting = outbox.queued();
    let sent = outbox.sent();
    for entry in sent.into_iter().chain(waiting) {
        if items.iter().any(|item| item.id == entry.id) {
            continue;
        }
        let went = moving.as_ref().filter(|(id, _)| *id == entry.id).map(|(_, bytes)| *bytes);
        let state = match (entry.state.as_str(), went) {
            ("sent", _) => "transcribing",
            ("ready", _) => "ready",
            ("failed", _) => "failed",
            (_, Some(_)) => "sending",
            _ if matches!(entry.reason.as_str(), "" | "unreachable" | "server") => "waiting",
            _ => "refused",
        };
        items.push(Item {
            state,
            progress: went.map_or(0.0, |bytes| bytes as f64 / entry.bytes.max(1) as f64),
            id: entry.id,
            title: entry.title,
            source_name: entry.source_name,
            created_at: entry.created_at,
            reason: entry.reason,
            detail: entry.detail,
            sent_at: entry.sent_at,
            note: entry.note,
            recording: entry.recording,
        });
    }
    // Several files dropped at once share their second: the id keeps the
    // order still from one look to the next.
    items.sort_by(|a, b| (b.created_at, &b.id).cmp(&(a.created_at, &a.id)));
    items
}

/// A connection to one Scribe server, and the folder where what waits lives.
/// The key is read from the Keychain by the caller; it is never written here.
pub struct Config {
    /// The server's address: `https://scribe.example.net`.
    pub server: String,
    pub key: String,
    /// A folder of its own, where only what waits lives.
    pub outbox: std::path::PathBuf,
}

impl std::fmt::Debug for Config {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Config")
            .field("server", &self.server)
            .field("key", &"***")
            .field("outbox", &self.outbox)
            .finish()
    }
}

impl Config {
    /// Keeps an audio file in the outbox, whatever the server's state is.
    /// An empty file is refused: it is not an audio. Returns the outbox
    /// entry's id: the file is safe before anything is sent.
    pub fn keep_audio(&self, path: &Path, title: &str, now: i64) -> std::io::Result<Entry> {
        let bytes = std::fs::read(path)?;
        if bytes.is_empty() {
            return Err(std::io::Error::new(
                std::io::ErrorKind::InvalidInput,
                "the file is empty",
            ));
        }
        let source_name = path
            .file_name()
            .map(|n| n.to_string_lossy().to_string())
            .unwrap_or_else(|| "audio.wav".into());
        let mime = mime_of(&source_name);
        let title = if title.trim().is_empty() {
            source_name.rsplit_once('.').map_or(source_name.as_str(), |(s, _)| s).to_string()
        } else {
            title.trim().to_string()
        };
        let outbox = Outbox::open(&self.outbox)?;
        outbox.keep(&title, &source_name, &mime, &bytes, now, false)
    }

    /// A recording the app just finished: it goes through the same outbox as
    /// a deposit, and the file leaves the recordings folder only once the
    /// outbox holds it whole. A recording the outbox already has (its file
    /// name) is not taken twice: the leftover is just removed. The entry is
    /// marked as a recording: it has no original elsewhere.
    pub fn take_recording(&self, path: &Path, title: &str, now: i64) -> std::io::Result<bool> {
        let name = path
            .file_name()
            .map(|n| n.to_string_lossy().to_string())
            .unwrap_or_default();
        if self.outbox_holds(&name)? {
            std::fs::remove_file(path)?;
            return Ok(false);
        }
        let bytes = std::fs::read(path)?;
        if bytes.is_empty() {
            return Err(std::io::Error::new(
                std::io::ErrorKind::InvalidInput,
                "the file is empty",
            ));
        }
        let mime = mime_of(&name);
        let title = if title.trim().is_empty() {
            name.rsplit_once('.').map_or(name.as_str(), |(s, _)| s).to_string()
        } else {
            title.trim().to_string()
        };
        let outbox = Outbox::open(&self.outbox)?;
        outbox.keep(&title, &name, &mime, &bytes, now, true)?;
        std::fs::remove_file(path)?;
        Ok(true)
    }

    /// What a crash or a closed lid left in the recordings folder is taken at
    /// launch: a stopped recording is never lost. The file being recorded
    /// right now, named in `exclude`, is not a leftover: the sweep leaves it
    /// alone. Returns how many were taken.
    pub fn sweep_recordings(
        &self,
        dir: &Path,
        exclude: Option<&str>,
        now: i64,
    ) -> std::io::Result<usize> {
        let mut taken = 0;
        // The outbox is opened first: a broken one says so, it does not
        // quietly leave the leftovers where they are.
        Outbox::open(&self.outbox)?;
        let files = match std::fs::read_dir(dir) {
            Ok(files) => files,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(0),
            Err(e) => return Err(e),
        };
        for file in files {
            let Ok(file) = file else { continue };
            let path = file.path();
            if !path.is_file() {
                continue;
            }
            if exclude.map_or(false, |n| {
                path.file_name().map_or(false, |f| f == n)
            }) {
                continue;
            }
            match self.take_recording(&path, "", now) {
                Ok(true) => taken += 1,
                // Already kept: the leftover just goes.
                Ok(false) => {}
                // An empty file is not an audio: it goes, it says nothing.
                Err(e) if e.kind() == std::io::ErrorKind::InvalidInput => {
                    let _ = std::fs::remove_file(&path);
                }
                // A file that cannot be read stays: the next launch retries.
                Err(_) => {}
            }
        }
        Ok(taken)
    }

    /// The outbox already holds this recording: its name is on an entry that
    /// waits or one that went.
    fn outbox_holds(&self, name: &str) -> std::io::Result<bool> {
        let outbox = Outbox::open(&self.outbox)?;
        Ok(outbox
            .queued()
            .iter()
            .chain(outbox.sent().iter())
            .any(|entry| entry.source_name == name))
    }

    /// Tries to send everything that waits, once, without waiting around.
    /// One item's failure never stops the next, and neither does a record
    /// that cannot be written: the loop always goes on. Returns what still
    /// waits, the items the server keeps refusing included: they are not
    /// given up.
    pub fn flush(&self, now: i64) -> std::io::Result<usize> {
        let outbox = Outbox::open(&self.outbox)?;
        let lock = match outbox.acquire_flush()? {
            Some(lock) => lock,
            None => return Ok(outbox.queued().len()),
        };
        let scribe = Scribe::new(&self.server, &self.key).map_err(|e| {
            std::io::Error::new(std::io::ErrorKind::InvalidInput, e.to_string())
        })?;
        for mut entry in outbox.queued() {
            lock.refresh();
            let bytes = match outbox.bytes_of(&entry) {
                Ok(bytes) => bytes,
                Err(e) => {
                    // An item whose bytes are gone must not hide the others.
                    let _ = outbox.mark_failed(&entry, "unreadable", &e.to_string(), false);
                    continue;
                }
            };
            on_its_way(Some((entry.id.clone(), 0)));
            match self.deposit_one(&scribe, &outbox, &lock, &mut entry, &bytes) {
                // A record that cannot be written is said by the item's
                // staying: the next flush marks it sent again.
                Ok(()) => {
                    let _ = outbox.mark_sent(&entry, now);
                }
                Err(e) => {
                    let _ = outbox.mark_failed(&entry, e.code(), &e.to_string(), e.harmless());
                }
            }
            on_its_way(None);
        }
        Ok(outbox.queued().len())
    }

    /// Asks what became of the audios the server took, once each. Returns how
    /// many are still being worked on: the caller asks again later. A server
    /// that does not answer changes nothing.
    pub fn follow(&self) -> std::io::Result<usize> {
        let outbox = Outbox::open(&self.outbox)?;
        let scribe = Scribe::new(&self.server, &self.key).map_err(|e| {
            std::io::Error::new(std::io::ErrorKind::InvalidInput, e.to_string())
        })?;
        let mut working = 0;
        for mut entry in outbox.sent().into_iter().filter(|e| e.state == "sent") {
            let fate = match &entry.task_id {
                Some(task) => scribe.fate(task),
                None => Ok(Fate::Unknown),
            };
            match fate {
                Ok(Fate::Working) | Err(_) => {
                    working += 1;
                    continue;
                }
                Ok(Fate::Ready(note)) => {
                    entry.state = "ready".into();
                    entry.note = Some(note);
                }
                Ok(Fate::Failed(words)) => {
                    entry.state = "failed".into();
                    entry.reason = if words == NO_SPEECH { "no_speech" } else { "engine" }.into();
                    entry.detail = words;
                }
                Ok(Fate::Unknown) => {
                    entry.state = "failed".into();
                    entry.reason = "forgotten".into();
                }
            }
            outbox.set_fate(&entry)?;
        }
        Ok(working)
    }

    /// One item: deposit it whole, resuming where it stopped when it has a
    /// task id the server still knows. `entry` follows what the server said:
    /// the task it opened, or none any more once that task is dead, so what
    /// is written after a failure never brings an older task id back.
    fn deposit_one(
        &self,
        scribe: &Scribe,
        outbox: &Outbox,
        lock: &outbox::Guard,
        entry: &mut Entry,
        bytes: &[u8],
    ) -> Result<(), DepositError> {
        // The step of a resumed deposit is the one the server chose when the
        // task opened, kept beside the task id; the fallback covers an item
        // from before the step was kept. A fresh one uses what start said.
        const DEFAULT_CHUNK: usize = 4 * 1024 * 1024;
        let (task_id, pas, mut offset) = match entry.task_id.clone() {
            Some(task) => match scribe.status(&task)? {
                // The server forgot it: start over, without a duplicate.
                None => {
                    let (task, pas) = start_task(scribe, outbox, entry, bytes)?;
                    (task, pas, 0)
                }
                Some((status, next_offset)) => {
                    if ACCEPTED.contains(&status.as_str()) {
                        // The server holds the whole audio and treats it:
                        // the deposit is done.
                        return Ok(());
                    }
                    if status != "uploading" {
                        // `error`, `cancelled`, or nothing the app knows:
                        // not a success. The audio stays here, whole, and
                        // the failure is counted. A task that ended never
                        // starts again on the server: it is forgotten, and
                        // the next flush opens a new one. A status the app
                        // does not know may be one that works: it gets the
                        // usual attempts before it is given up on.
                        let ended = matches!(status.as_str(), "error" | "cancelled");
                        if ended || entry.attempts + 1 >= ATTEMPTS {
                            entry.task_id = None;
                            entry.chunk = None;
                        }
                        return Err(DepositError {
                            reason: Reason::Dead,
                            message: format!(
                                "the task is \"{status}\" on the server: the audio stays here"
                            ),
                        });
                    }
                    let pas = entry.chunk.map_or(DEFAULT_CHUNK, |c| c as usize);
                    (task, pas, next_offset)
                }
            },
            None => {
                let (task, pas) = start_task(scribe, outbox, entry, bytes)?;
                (task, pas, 0)
            }
        };
        // An offset the server never asked for means its count jumped past
        // the audio's end: everything it holds already, finish is all that
        // is left.
        if offset >= bytes.len() {
            return scribe.finish(&task_id);
        }
        while offset < bytes.len() {
            // A long audio must never look like a dead flush: say it is
            // alive at every chunk.
            lock.refresh();
            let fin = (offset + pas).min(bytes.len());
            scribe.put_chunk(&task_id, offset, &bytes[offset..fin])?;
            offset = fin;
            on_its_way(Some((entry.id.clone(), offset as u64)));
        }
        scribe.finish(&task_id)
    }
}

/// A fresh start: the server opens the task, the outbox remembers its id
/// before anything heavy is pushed (a crash resumes, it does not duplicate).
fn start_task(
    scribe: &Scribe,
    outbox: &Outbox,
    entry: &mut Entry,
    bytes: &[u8],
) -> Result<(String, usize), DepositError> {
    let (task_id, chunk_size) =
        scribe.start(&entry.title, &entry.source_name, &entry.mime, bytes.len() as u64)?;
    // The task id must reach the disk before anything heavy is pushed: a
    // crash resumes, it does not duplicate. A disk that refuses is the
    // machine's own trouble, not the network's: it counts, and the server
    // keeps an empty task that nothing here depends on.
    outbox.set_task(entry, &task_id, chunk_size).map_err(|e| DepositError {
        reason: Reason::Local,
        message: format!("the task could not be remembered: {e}"),
    })?;
    entry.task_id = Some(task_id.clone());
    entry.chunk = Some(chunk_size as u64);
    Ok((task_id, chunk_size))
}

/// The mime type of the audios the app takes; unknown files go as `audio/*`.
fn mime_of(name: &str) -> String {
    let extension = name.rsplit('.').next().unwrap_or("").to_ascii_lowercase();
    match extension.as_str() {
        "wav" => "audio/wav".into(),
        "m4a" => "audio/mp4".into(),
        "mp3" => "audio/mpeg".into(),
        "ogg" | "opus" => "audio/ogg".into(),
        "flac" => "audio/flac".into(),
        "caf" => "audio/x-caf".into(),
        "amr" => "audio/amr".into(),
        _ => "audio/*".into(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_mime_type_of_the_audios_the_app_takes() {
        assert_eq!(mime_of("a.WAV"), "audio/wav");
        assert_eq!(mime_of("a.opus"), "audio/ogg");
        assert_eq!(mime_of("a.xyz"), "audio/*");
    }

    #[test]
    fn a_plain_http_address_is_refused_except_on_this_machine() {
        assert!(Scribe::new("http://scribe.example.net", "k").is_err());
        assert!(Scribe::new("ftp://x", "k").is_err());
        assert!(Scribe::new("http://127.0.0.1:8791", "k").is_ok());
        assert!(Scribe::new("http://localhost:8791", "k").is_ok());
        assert!(Scribe::new("http://[::1]:8791", "k").is_ok());
        assert!(Scribe::new("https://scribe.example.net", "k").is_ok());
    }
}
