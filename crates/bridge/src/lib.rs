// SPDX-License-Identifier: AGPL-3.0-only
//! The Rust core of the Loculus Scribe macOS app. Swift wraps it; anything
//! that decides or computes lives here (the shape of the archived
//! hemcp-bridge, whose outbox and 24 MB cutting this keeps).
//!
//! First slice: keep an audio in an offline outbox, then deposit it to a
//! Scribe server by its own `/voice/upload` route.

pub mod outbox;
pub mod upload;

pub use outbox::{Entry, Outbox};
pub use upload::{Deposit, DepositError, Scribe};

/// The biggest audio one deposit takes: a longer one is cut by the app into
/// numbered parts (hemcp-bridge's own limit, kept so no deposit changes size).
pub const MAX_AUDIO: u64 = 24 * 1024 * 1024;

/// A connection to one Scribe server, and the folder where what waits lives.
/// The key is read from the Keychain by the caller; it is never written here.
#[derive(Clone, Debug)]
pub struct Config {
    /// The server's address: `https://scribe.example.net`, no trailing slash.
    pub server: String,
    pub key: String,
    /// A folder of its own, where only what waits lives.
    pub outbox: std::path::PathBuf,
}

impl Config {
    /// Keeps an audio file in the outbox, whatever the server's state is.
    /// Returns the outbox entry's id: the file is safe before anything is sent.
    pub fn keep_audio(&self, path: &std::path::Path, title: &str, now: i64) -> std::io::Result<Entry> {
        let bytes = std::fs::read(path)?;
        let source_name = path
            .file_name()
            .map(|n| n.to_string_lossy().to_string())
            .unwrap_or_else(|| "audio.wav".into());
        let mime = mime_of(&source_name);
        let title = if title.trim().is_empty() {
            source_name.trim_end_matches(".wav").trim_end_matches(".m4a").to_string()
        } else {
            title.trim().to_string()
        };
        let outbox = Outbox::open(&self.outbox)?;
        outbox.keep(&title, &source_name, &mime, &bytes, now)
    }

    /// Tries to send everything that waits, once, without waiting around.
    /// Returns what still waits. An item the server refused for good
    /// (`refused`) stays in the outbox, marked, and is not tried again.
    pub fn flush(&self, now: i64) -> std::io::Result<usize> {
        let outbox = Outbox::open(&self.outbox)?;
        let scribe = Scribe {
            base: self.server.clone(),
            key: self.key.clone(),
        };
        for entry in outbox.queued() {
            if entry.state == "refused" {
                continue;
            }
            let bytes = outbox.bytes_of(&entry)?;
            match deposit_all_parts(&scribe, &entry, &bytes) {
                Ok(()) => {
                    outbox.mark_sent(&entry, now)?;
                }
                Err(e) => {
                    outbox.mark_failed(&entry, &e.to_string())?;
                }
            }
        }
        Ok(outbox.queued().into_iter().filter(|e| e.state == "queued").count())
    }
}

/// Deposits one outbox item, whole or in numbered parts of at most
/// [`MAX_AUDIO`] bytes: a long recording is never one oversized deposit.
/// The parts are named like the recordings of the old app:
/// `<title>-part-i-of-n`.
fn deposit_all_parts(scribe: &Scribe, entry: &Entry, bytes: &[u8]) -> Result<(), DepositError> {
    let max = MAX_AUDIO as usize;
    if bytes.len() as u64 <= MAX_AUDIO {
        scribe.deposit(&entry.title, &entry.source_name, &entry.mime, bytes)?;
        return Ok(());
    }
    let parts = bytes.len().div_ceil(max);
    for (index, piece) in bytes.chunks(max).enumerate() {
        let title = format!("{}-part-{}-of-{}", entry.title, index + 1, parts);
        let name = match name_parts(entry.source_name.as_str()) {
            Some((stem, ext)) => format!("{stem}-part-{}-of-{parts}.{ext}", index + 1),
            None => format!("{}-part-{}-of-{}", entry.source_name, index + 1, parts),
        };
        scribe.deposit(&title, &name, &entry.mime, piece)?;
    }
    Ok(())
}

/// Splits `reunion.m4a` into (`reunion`, `m4a`); `None` when the name has no
/// extension.
fn name_parts(name: &str) -> Option<(&str, &str)> {
    let position = name.rfind('.')?;
    if position == 0 {
        return None;
    }
    Some((&name[..position], &name[position + 1..]))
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
    fn a_long_name_is_split_into_stem_and_extension() {
        assert_eq!(name_parts("reunion.m4a"), Some(("reunion", "m4a")));
        assert_eq!(name_parts("sans-extension"), None);
        assert_eq!(name_parts(".cache"), None);
    }

    #[test]
    fn the_mime_type_of_the_audios_the_app_takes() {
        assert_eq!(mime_of("a.WAV"), "audio/wav");
        assert_eq!(mime_of("a.opus"), "audio/ogg");
        assert_eq!(mime_of("a.xyz"), "audio/*");
    }
}
