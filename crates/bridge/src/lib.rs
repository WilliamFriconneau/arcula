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

pub mod folder;
pub mod outbox;
pub mod upload;

use std::path::Path;

pub use folder::{Folder, FolderError, Note};
pub use outbox::{Entry, Outbox};
pub use upload::{DepositError, Reason, Scribe};

/// An item the server keeps refusing this many times is marked `refused` in
/// the outbox: shown to the person, tried again anyway on the next flush (the
/// key may have changed).
pub(crate) const ATTEMPTS: u32 = 5;

/// The only task states that say the server holds the whole audio and treats
/// it. Anything else: `error`, `cancelled`, or a status the app does not
/// know, is not a success; the audio stays and the failure is counted.
const ACCEPTED: [&str; 3] = ["queued", "running", "done"];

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
        outbox.keep(&title, &source_name, &mime, &bytes, now)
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
                    let _ = outbox.mark_failed(&entry, &format!("unreadable file: {e}"), false);
                    continue;
                }
            };
            match self.deposit_one(&scribe, &outbox, &lock, &mut entry, &bytes) {
                // A record that cannot be written is said by the item's
                // staying: the next flush marks it sent again.
                Ok(()) => {
                    let _ = outbox.mark_sent(&entry, now);
                }
                Err(e) => {
                    let _ = outbox.mark_failed(&entry, &e.to_string(), e.harmless());
                }
            }
        }
        Ok(outbox.queued().len())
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
