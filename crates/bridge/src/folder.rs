// SPDX-License-Identifier: AGPL-3.0-only
//! The folder mode: no server, a folder of the person's own. One audio gives
//! two files side by side, `2026/12/2026-12-22 14h05 Title.md` and the audio
//! under the same name: readable in Finder, in any editor, in ten years.
//!
//! The folder is its own index. Nothing is remembered elsewhere, so what the
//! app shows is what is there: a note moved to another month, renamed or
//! deleted by hand is followed at the next look. A file that already exists
//! is never written over, and the folder itself is never created here: a disk
//! that is not plugged in must not give birth to an empty twin.

use std::fs::{self, File, OpenOptions};
use std::io::{ErrorKind, Read, Write};
use std::path::{Path, PathBuf};

use chrono::{DateTime, FixedOffset, Local, SecondsFormat, TimeZone};
use serde::Serialize;

use crate::heard::{clock, Heard};

/// A name holds 255 bytes on the disks that matter. The date, the number of a
/// namesake and the extension need their part.
const TITLE_BYTES: usize = 160;

/// Where the markers of what was taken live, inside the recordings folder.
const MARKER_DIR: &str = "pris";

/// The front matter is at the very top: a note of a hundred pages does not
/// have to be read whole to be listed.
const HEAD_BYTES: u64 = 8 * 1024;

/// Why nothing was written.
#[derive(Debug)]
pub enum FolderError {
    /// The folder is not there: moved, deleted, or on a disk that is away.
    Missing,
    /// The folder is there and refuses to be written to.
    ReadOnly,
    /// The audio has no bytes: it is not an audio.
    Empty,
    /// The audio itself cannot be read.
    Unreadable(std::io::Error),
    Other(std::io::Error),
}

impl std::fmt::Display for FolderError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            FolderError::Missing => write!(f, "the folder is not there"),
            FolderError::ReadOnly => write!(f, "the folder cannot be written to"),
            FolderError::Empty => write!(f, "the file is empty"),
            FolderError::Unreadable(e) => write!(f, "unreadable file: {e}"),
            FolderError::Other(e) => write!(f, "{e}"),
        }
    }
}

impl std::error::Error for FolderError {}

impl From<std::io::Error> for FolderError {
    fn from(e: std::io::Error) -> FolderError {
        match e.kind() {
            ErrorKind::PermissionDenied | ErrorKind::ReadOnlyFilesystem => FolderError::ReadOnly,
            _ => FolderError::Other(e),
        }
    }
}

/// One note of the folder, as the app lists it.
#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct Note {
    pub title: String,
    /// Unix time.
    pub created_at: i64,
    /// The Markdown file.
    pub path: PathBuf,
    /// The audio beside it; `None` once it was removed.
    pub audio: Option<PathBuf>,
    /// As the note says it, `04:07`; `None` before the audio was read.
    pub duration: Option<String>,
    /// The audio is there and its words are not written yet.
    pub waiting: bool,
    /// A meeting the app recorded, not an audio the person brought.
    pub recording: bool,
}

/// The person's folder.
pub struct Folder {
    root: PathBuf,
}

impl Folder {
    /// The folder has to be there already: it is the person's, chosen by hand.
    pub fn open(root: impl AsRef<Path>) -> Result<Folder, FolderError> {
        let root = root.as_ref().to_path_buf();
        if !root.is_dir() {
            return Err(FolderError::Missing);
        }
        Ok(Folder { root })
    }

    /// Writes one audio and its note, dated in the machine's own time zone.
    pub fn keep_audio(&self, audio: &Path, title: &str, now: i64) -> Result<Note, FolderError> {
        let when = Local
            .timestamp_opt(now, 0)
            .single()
            .ok_or_else(|| FolderError::Other(ErrorKind::InvalidInput.into()))?;
        self.keep_audio_at(audio, title, when.fixed_offset())
    }

    fn keep_audio_at(
        &self,
        audio: &Path,
        title: &str,
        when: DateTime<FixedOffset>,
    ) -> Result<Note, FolderError> {
        let mut source = File::open(audio).map_err(FolderError::Unreadable)?;
        if source.metadata().map_err(FolderError::Unreadable)?.len() == 0 {
            return Err(FolderError::Empty);
        }
        let title = match title.trim() {
            "" => audio
                .file_stem()
                .unwrap_or_default()
                .to_string_lossy()
                .to_string(),
            title => title.to_string(),
        };
        let extension = audio
            .extension()
            .map(|e| for_a_name(&e.to_string_lossy()).to_ascii_lowercase())
            .filter(|e| !e.is_empty())
            .unwrap_or_else(|| "audio".into());

        let month = self.root.join(when.format("%Y/%m").to_string());
        fs::create_dir_all(&month)?;
        let name = format!("{} {}", when.format("%Y-%m-%d %Hh%M"), for_a_name(&title));
        let place = Place::take(&month, name.trim_end(), &extension)?;

        // The note is written last: once it is there, its audio is whole.
        let mut waiting = place.waiting()?;
        copy_all(&mut source, &mut waiting.file)?;
        waiting.becomes(&place.audio)?;
        let mut waiting = place.waiting()?;
        waiting
            .file
            .write_all(render(&title, &when, &place.audio_name()).as_bytes())?;
        waiting.becomes(&place.note)?;
        sync_dir(&month)?;
        Ok(place.kept(title, when.timestamp()))
    }

    /// A recording the app just finished: kept like any audio, and the file
    /// leaves the recordings folder only once its note is whole. A marker
    /// beside it says it was taken, so a crash before the removal never makes
    /// two notes. `at` is when the recording began: the note's own date.
    /// Returns false when the marker was already there: the file just goes.
    pub fn take_recording(&self, audio: &Path, title: &str, at: i64) -> Result<bool, FolderError> {
        let name = audio
            .file_name()
            .ok_or_else(|| FolderError::Other(ErrorKind::InvalidInput.into()))?
            .to_os_string();
        let dir = audio.parent().unwrap_or(Path::new("."));
        let marker = dir.join(MARKER_DIR).join(&name);
        if marker.is_file() {
            fs::remove_file(audio)?;
            return Ok(false);
        }
        let note = self.keep_audio(audio, title, at)?;
        mark_recording(&note.path)?;
        fs::create_dir_all(dir.join(MARKER_DIR))?;
        fs::write(&marker, b"")?;
        fs::remove_file(audio)?;
        Ok(true)
    }

    /// The words of an audio go into its note: whatever the person wrote
    /// there meanwhile stays. The audio beside it goes unless it is to be
    /// kept, or unless nothing was heard in it: then it is all there is.
    /// `nothing` is what the note says of an audio where nobody speaks.
    pub fn write_text(
        &self,
        note: &Path,
        heard: &Heard,
        keep_audio: bool,
        nothing: &str,
    ) -> Result<(), FolderError> {
        let known = read_note(note)
            .filter(|_| note.starts_with(&self.root))
            .ok_or(FolderError::Missing)?;
        let audio = known
            .audio
            .filter(|_| !keep_audio && !heard.segments.is_empty());
        let mut text = fs::read_to_string(note).map_err(FolderError::Unreadable)?;
        text = with_key(&text, "duration", &quote(&clock(heard.seconds)));
        text = with_key(&text, "transcription", "done");
        if let Some(name) = audio.as_ref().and_then(|a| a.file_name()) {
            // Only the link this app wrote.
            let link = format!("[Audio](<{}>)", name.to_string_lossy());
            text = text
                .split_inclusive('\n')
                .filter(|l| l.trim_end() != link)
                .collect();
        }
        text.truncate(text.trim_end().len());
        text.push_str("\n\n## Transcription\n\n");
        if heard.segments.is_empty() {
            text.push_str(&format!("_{nothing}_\n"));
        }
        for segment in &heard.segments {
            text.push_str(&format!("[{}] {}\n", clock(segment.start), segment.text));
        }
        let month = note.parent().ok_or(FolderError::Missing)?;
        let mut waiting = Waiting::beside(note)?;
        waiting.file.write_all(text.as_bytes())?;
        waiting.becomes(note)?;
        sync_dir(month)?;
        // Last: the words are on the disk.
        if let Some(audio) = audio {
            fs::remove_file(audio)?;
        }
        Ok(())
    }

    /// The notes this app wrote, newest first. Any other Markdown file of the
    /// folder is the person's own business and is left out.
    pub fn notes(&self) -> Result<Vec<Note>, FolderError> {
        let mut notes = Vec::new();
        for year in dirs_named(&self.root, 4)? {
            // A month that cannot be read does not hide the others.
            for month in dirs_named(&year, 2).unwrap_or_default() {
                let Ok(files) = fs::read_dir(&month) else {
                    continue;
                };
                notes.extend(files.flatten().filter_map(|f| read_note(&f.path())));
            }
        }
        notes.sort_by(|a, b| (b.created_at, &b.path).cmp(&(a.created_at, &a.path)));
        Ok(notes)
    }
}

/// Two names, held from the start: nobody else can take them, and nobody's
/// file was there before. Dropped before the note is written, they are given
/// back.
struct Place {
    audio: PathBuf,
    note: PathBuf,
    kept: bool,
}

impl Place {
    /// The first free pair: `name`, then `name (2)`, and so on. Creating the
    /// file is the only question asked: a check followed by a write could
    /// still erase what came in between.
    fn take(dir: &Path, name: &str, extension: &str) -> Result<Place, FolderError> {
        for n in 1..10_000 {
            let stem = if n == 1 {
                name.to_string()
            } else {
                format!("{name} ({n})")
            };
            let note = dir.join(format!("{stem}.md"));
            let audio = dir.join(format!("{stem}.{extension}"));
            if !create_new(&note)? {
                continue;
            }
            match create_new(&audio) {
                Ok(true) => {
                    return Ok(Place {
                        audio,
                        note,
                        kept: false,
                    });
                }
                taken_or_failed => {
                    let _ = fs::remove_file(&note);
                    taken_or_failed?;
                }
            }
        }
        Err(FolderError::Other(ErrorKind::AlreadyExists.into()))
    }

    fn audio_name(&self) -> String {
        self.audio
            .file_name()
            .unwrap_or_default()
            .to_string_lossy()
            .to_string()
    }

    /// Where the bytes go until they are all there.
    fn waiting(&self) -> std::io::Result<Waiting> {
        Waiting::beside(&self.note)
    }

    fn kept(mut self, title: String, created_at: i64) -> Note {
        self.kept = true;
        Note {
            title,
            created_at,
            path: self.note.clone(),
            audio: Some(self.audio.clone()),
            duration: None,
            waiting: true,
            recording: false,
        }
    }
}

impl Drop for Place {
    fn drop(&mut self) {
        if !self.kept {
            let _ = fs::remove_file(&self.audio);
            let _ = fs::remove_file(&self.note);
        }
    }
}

/// A file on its way: flushed to the disk, then renamed onto the name that
/// was held for it. Dropped before that, it leaves nothing behind.
struct Waiting {
    path: PathBuf,
    file: File,
}

impl Waiting {
    fn beside(name: &Path) -> std::io::Result<Waiting> {
        let id = uuid::Uuid::new_v4().simple().to_string();
        let path = name.with_file_name(format!(".{id}.part"));
        let file = OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&path)?;
        Ok(Waiting { path, file })
    }

    fn becomes(self, name: &Path) -> std::io::Result<()> {
        self.file.sync_all()?;
        fs::rename(&self.path, name)
    }
}

impl Drop for Waiting {
    fn drop(&mut self) {
        let _ = fs::remove_file(&self.path);
    }
}

/// Holds a name. `false` when something already has it.
fn create_new(path: &Path) -> std::io::Result<bool> {
    match OpenOptions::new().write(true).create_new(true).open(path) {
        Ok(_) => Ok(true),
        Err(e) if e.kind() == ErrorKind::AlreadyExists => Ok(false),
        Err(e) => Err(e),
    }
}

/// Copies to the end, and says which side failed: an audio that cannot be
/// read is not a folder that cannot be written.
fn copy_all(from: &mut File, to: &mut File) -> Result<(), FolderError> {
    let mut buffer = vec![0u8; 1024 * 1024];
    loop {
        match from.read(&mut buffer) {
            Ok(0) => return Ok(()),
            Ok(n) => to.write_all(&buffer[..n])?,
            Err(e) if e.kind() == ErrorKind::Interrupted => {}
            Err(e) => return Err(FolderError::Unreadable(e)),
        }
    }
}

/// The folder entries must reach the disk too, or a rename can vanish.
fn sync_dir(path: &Path) -> std::io::Result<()> {
    File::open(path)?.sync_all()
}

/// The same front matter as the server's own Markdown folder reads: a folder
/// started without a server can be handed to one later.
fn render(title: &str, when: &DateTime<FixedOffset>, audio: &str) -> String {
    let line = title.split_whitespace().collect::<Vec<_>>().join(" ");
    format!(
        "---\ntitle: {}\ndate: {}\naudio: {}\ntranscription: waiting\n---\n\n# {line}\n\n[Audio](<{audio}>)\n",
        quote(&line),
        when.to_rfc3339_opts(SecondsFormat::Secs, false),
        quote(audio),
    )
}

/// The note with one more line in its front matter, or that line changed.
fn with_key(text: &str, key: &str, value: &str) -> String {
    let mut out = String::with_capacity(text.len() + 32);
    let mut lines = text.split_inclusive('\n');
    out.push_str(lines.next().unwrap_or_default());
    let mut inside = true;
    for line in lines {
        if inside && line.trim_end() == "---" {
            out.push_str(&format!("{key}: {value}\n"));
            inside = false;
        }
        if !(inside && line.split_once(':').is_some_and(|(k, _)| k == key)) {
            out.push_str(line);
        }
    }
    out
}

/// Says in the note itself that it is a meeting: the folder is the only index.
fn mark_recording(note: &Path) -> Result<(), FolderError> {
    let text = fs::read_to_string(note).map_err(FolderError::Unreadable)?;
    let mut waiting = Waiting::beside(note)?;
    waiting
        .file
        .write_all(with_key(&text, "recording", "true").as_bytes())?;
    waiting.becomes(note)?;
    Ok(())
}

/// A JSON string is a YAML string.
fn quote(value: &str) -> String {
    serde_json::to_string(value).unwrap_or_else(|_| "\"\"".into())
}

/// The note as it stands, whatever the person changed in it; `None` for a
/// file this app did not write.
fn read_note(path: &Path) -> Option<Note> {
    if path.extension()? != "md" {
        return None;
    }
    let mut head = Vec::new();
    File::open(path)
        .ok()?
        .take(HEAD_BYTES)
        .read_to_end(&mut head)
        .ok()?;
    let head = String::from_utf8_lossy(&head);
    let mut lines = head.lines();
    if lines.next()?.trim_end() != "---" {
        return None;
    }
    let (mut title, mut date, mut audio) = (None, None, None);
    let (mut duration, mut waiting, mut recording) = (None, false, false);
    for line in lines.take_while(|l| l.trim_end() != "---") {
        match line.split_once(':') {
            Some(("title", value)) => title = Some(unquote(value)),
            Some(("date", value)) => date = DateTime::parse_from_rfc3339(&unquote(value)).ok(),
            Some(("audio", value)) => audio = Some(unquote(value)),
            Some(("duration", value)) => duration = Some(unquote(value)),
            Some(("transcription", value)) => waiting = unquote(value) == "waiting",
            Some(("recording", value)) => recording = unquote(value) == "true",
            _ => {}
        }
    }
    // Only a name: a note never points out of its own folder.
    let audio = audio?;
    let beside = Path::new(&audio)
        .file_name()
        .filter(|name| *name == audio.as_str())
        .map(|name| path.with_file_name(name))
        .filter(|a| a.is_file());
    Some(Note {
        title: title.filter(|t| !t.is_empty()).unwrap_or_else(|| {
            path.file_stem()
                .unwrap_or_default()
                .to_string_lossy()
                .to_string()
        }),
        created_at: date?.timestamp(),
        path: path.to_path_buf(),
        waiting: waiting && beside.is_some(),
        audio: beside,
        duration: duration.filter(|d| !d.is_empty()),
        recording,
    })
}

/// An editor may have dropped the quotes, or changed them.
fn unquote(value: &str) -> String {
    let value = value.trim();
    serde_json::from_str::<String>(value)
        .unwrap_or_else(|_| value.trim_matches(['"', '\'']).to_string())
}

/// The folders whose name is `digits` digits: a year, a month.
fn dirs_named(dir: &Path, digits: usize) -> std::io::Result<Vec<PathBuf>> {
    Ok(fs::read_dir(dir)?
        .flatten()
        .filter(|e| {
            let name = e.file_name();
            let name = name.to_string_lossy();
            name.len() == digits && name.bytes().all(|b| b.is_ascii_digit())
        })
        .map(|e| e.path())
        .filter(|p| p.is_dir())
        .collect())
}

/// A title as part of a file's name: what a disk, a synced folder or a
/// Markdown link refuses becomes a dash, and the length is held.
fn for_a_name(title: &str) -> String {
    let clean: String = title
        .chars()
        .map(|c| {
            if c.is_control() || r#"/\:*?"<>|#^[]"#.contains(c) {
                '-'
            } else {
                c
            }
        })
        .collect();
    let mut name = clean.split_whitespace().collect::<Vec<_>>().join(" ");
    while name.len() > TITLE_BYTES {
        name.pop();
    }
    name.trim_matches(['.', ' ']).to_string()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn at(text: &str) -> DateTime<FixedOffset> {
        DateTime::parse_from_rfc3339(text).unwrap()
    }

    fn audio(dir: &Path, name: &str, bytes: &[u8]) -> PathBuf {
        let path = dir.join(name);
        fs::write(&path, bytes).unwrap();
        path
    }

    /// Every file under a folder, sorted, relative.
    fn tree(root: &Path) -> Vec<String> {
        fn walk(root: &Path, dir: &Path, out: &mut Vec<String>) {
            for entry in fs::read_dir(dir).unwrap().flatten() {
                let path = entry.path();
                if path.is_dir() {
                    walk(root, &path, out);
                } else {
                    out.push(
                        path.strip_prefix(root)
                            .unwrap()
                            .to_string_lossy()
                            .to_string(),
                    );
                }
            }
        }
        let mut out = Vec::new();
        walk(root, root, &mut out);
        out.sort();
        out
    }

    #[test]
    fn one_audio_gives_a_readable_note_and_its_audio_side_by_side() {
        let (src, dir) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
        let file = audio(src.path(), "enregistrement.M4A", b"some audio");
        let folder = Folder::open(dir.path()).unwrap();
        let note = folder
            .keep_audio_at(
                &file,
                "Point d'équipe : budget 1/2",
                at("2026-12-22T14:05:09+01:00"),
            )
            .unwrap();
        assert_eq!(
            tree(dir.path()),
            [
                "2026/12/2026-12-22 14h05 Point d'équipe - budget 1-2.m4a",
                "2026/12/2026-12-22 14h05 Point d'équipe - budget 1-2.md",
            ]
        );
        assert_eq!(
            fs::read_to_string(&note.path).unwrap(),
            "---\n\
             title: \"Point d'équipe : budget 1/2\"\n\
             date: 2026-12-22T14:05:09+01:00\n\
             audio: \"2026-12-22 14h05 Point d'équipe - budget 1-2.m4a\"\n\
             transcription: waiting\n\
             ---\n\n\
             # Point d'équipe : budget 1/2\n\n\
             [Audio](<2026-12-22 14h05 Point d'équipe - budget 1-2.m4a>)\n"
        );
        assert_eq!(fs::read(note.audio.unwrap()).unwrap(), b"some audio");
        assert!(file.exists(), "the person's own file stays where it was");
    }

    fn heard(lines: &[(f64, &str)]) -> Heard {
        Heard {
            seconds: 2525.4,
            segments: lines
                .iter()
                .map(|(start, text)| crate::heard::Segment {
                    start: *start,
                    end: start + 2.0,
                    text: text.to_string(),
                })
                .collect(),
        }
    }

    #[test]
    fn the_words_come_into_the_note_and_the_audio_goes() {
        let (src, dir) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
        let folder = Folder::open(dir.path()).unwrap();
        let note = folder
            .keep_audio_at(
                &audio(src.path(), "a.m4a", b"sound"),
                "Point",
                at("2026-12-22T14:05:09+01:00"),
            )
            .unwrap();
        assert!(note.waiting && folder.notes().unwrap()[0].waiting);
        // The person wrote in it while it was read.
        let mine = fs::read_to_string(&note.path).unwrap() + "\nMa remarque : rappeler Léa.\n";
        fs::write(&note.path, mine).unwrap();
        folder
            .write_text(
                &note.path,
                &heard(&[(0.4, "Bonjour."), (2461.0, "Au revoir.")]),
                false,
                "Rien.",
            )
            .unwrap();
        assert_eq!(
            fs::read_to_string(&note.path).unwrap(),
            "---\n\
             title: \"Point\"\n\
             date: 2026-12-22T14:05:09+01:00\n\
             audio: \"2026-12-22 14h05 Point.m4a\"\n\
             duration: \"42:05\"\n\
             transcription: done\n\
             ---\n\n\
             # Point\n\n\n\
             Ma remarque : rappeler Léa.\n\n\
             ## Transcription\n\n\
             [00:00] Bonjour.\n\
             [41:01] Au revoir.\n"
        );
        assert_eq!(tree(dir.path()), ["2026/12/2026-12-22 14h05 Point.md"]);
        let listed = &folder.notes().unwrap()[0];
        assert_eq!(listed.duration.as_deref(), Some("42:05"));
        assert!(!listed.waiting && listed.audio.is_none());
    }

    #[test]
    fn the_audio_stays_when_asked_or_when_nobody_speaks() {
        let (src, dir) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
        let folder = Folder::open(dir.path()).unwrap();
        let when = at("2026-12-22T14:05:09+01:00");
        for (name, lines, keep) in [
            ("kept", &[(0.0, "Oui.")][..], true),
            ("silent", &[][..], false),
        ] {
            let note = folder
                .keep_audio_at(&audio(src.path(), "a.m4a", b"sound"), name, when)
                .unwrap();
            folder
                .write_text(&note.path, &heard(lines), keep, "Aucune parole.")
                .unwrap();
            assert!(note.audio.unwrap().is_file(), "{name}");
            let text = fs::read_to_string(&note.path).unwrap();
            assert!(text.contains("[Audio](<"), "{name}");
            assert_eq!(text.contains("_Aucune parole._"), name == "silent");
        }
        assert!(folder.notes().unwrap().iter().all(|n| !n.waiting));
    }

    #[test]
    fn words_never_go_outside_the_folder_nor_into_a_foreign_file() {
        let (src, dir) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
        let folder = Folder::open(dir.path()).unwrap();
        let foreign = audio(
            src.path(),
            "autre.md",
            b"---\ntitle: a\ndate: 2026-12-22T14:05:09+01:00\naudio: a.m4a\n---\n",
        );
        let mine = audio(dir.path(), "mine.md", b"# mine\n");
        for note in [&foreign, &mine] {
            let before = fs::read(note).unwrap();
            assert!(folder
                .write_text(note, &heard(&[(0.0, "Oui.")]), false, "")
                .is_err());
            assert_eq!(fs::read(note).unwrap(), before);
        }
    }

    #[test]
    fn a_file_already_there_is_never_written_over() {
        let (src, dir) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
        let when = at("2026-12-22T14:05:09+01:00");
        let month = dir.path().join("2026/12");
        fs::create_dir_all(&month).unwrap();
        // One name is taken by a note, the next by an audio alone.
        fs::write(month.join("2026-12-22 14h05 Point.md"), "mine").unwrap();
        fs::write(month.join("2026-12-22 14h05 Point (2).wav"), "mine too").unwrap();
        let folder = Folder::open(dir.path()).unwrap();
        let first = folder
            .keep_audio_at(&audio(src.path(), "a.wav", b"one"), "Point", when)
            .unwrap();
        let second = folder
            .keep_audio_at(&audio(src.path(), "b.wav", b"two"), "Point", when)
            .unwrap();
        assert!(first.path.ends_with("2026-12-22 14h05 Point (3).md"));
        assert!(second.path.ends_with("2026-12-22 14h05 Point (4).md"));
        assert_eq!(
            fs::read(month.join("2026-12-22 14h05 Point.md")).unwrap(),
            b"mine"
        );
        assert_eq!(
            fs::read(month.join("2026-12-22 14h05 Point (2).wav")).unwrap(),
            b"mine too"
        );
        assert!(
            !month.join("2026-12-22 14h05 Point (2).md").exists(),
            "a held name is given back"
        );
        assert_eq!(fs::read(first.audio.unwrap()).unwrap(), b"one");
        assert_eq!(fs::read(second.audio.unwrap()).unwrap(), b"two");
    }

    #[test]
    fn deposits_at_the_same_second_each_get_their_own_files() {
        let (src, dir) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
        let when = at("2026-12-22T14:05:09+01:00");
        std::thread::scope(|s| {
            for n in 0..8 {
                let file = audio(
                    src.path(),
                    &format!("{n}.wav"),
                    format!("audio {n}").as_bytes(),
                );
                let root = dir.path();
                s.spawn(move || {
                    Folder::open(root)
                        .unwrap()
                        .keep_audio_at(&file, "Point", when)
                        .unwrap();
                });
            }
        });
        let notes = Folder::open(dir.path()).unwrap().notes().unwrap();
        let mut heard: Vec<_> = notes
            .iter()
            .map(|n| fs::read_to_string(n.audio.as_ref().unwrap()).unwrap())
            .collect();
        heard.sort();
        assert_eq!(
            heard,
            (0..8).map(|n| format!("audio {n}")).collect::<Vec<_>>()
        );
    }

    #[test]
    fn the_folder_is_its_own_index_at_the_next_launch() {
        let (src, dir) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
        let file = audio(src.path(), "a.wav", b"audio");
        let first = Folder::open(dir.path()).unwrap();
        first
            .keep_audio_at(&file, "Ancienne", at("2026-11-30T23:59:00+01:00"))
            .unwrap();
        let recent = first
            .keep_audio_at(&file, "Récente \"citée\"", at("2026-12-22T14:05:09+01:00"))
            .unwrap();
        // The person's own files are not the app's notes.
        fs::write(dir.path().join("2026/12/courses.md"), "# Courses\n").unwrap();
        fs::write(
            dir.path().join("2026/12/autre.md"),
            "---\ntitle: Autre\n---\n",
        )
        .unwrap();
        fs::create_dir_all(dir.path().join("Archives/12")).unwrap();

        let notes = Folder::open(dir.path()).unwrap().notes().unwrap();
        assert_eq!(
            notes.iter().map(|n| n.title.as_str()).collect::<Vec<_>>(),
            ["Récente \"citée\"", "Ancienne"]
        );
        assert_eq!(notes[0], recent);

        // What was changed by hand is what is shown.
        let text = fs::read_to_string(&recent.path).unwrap();
        fs::write(
            &recent.path,
            text.replace(r#""Récente \"citée\"""#, "Renommée"),
        )
        .unwrap();
        fs::remove_file(recent.audio.unwrap()).unwrap();
        fs::remove_file(&notes[1].path).unwrap();
        let notes = Folder::open(dir.path()).unwrap().notes().unwrap();
        assert_eq!(notes.len(), 1);
        assert_eq!(notes[0].title, "Renommée");
        assert_eq!(notes[0].audio, None);
    }

    #[test]
    fn a_note_never_points_out_of_its_folder() {
        let dir = tempfile::tempdir().unwrap();
        fs::create_dir_all(dir.path().join("2026/12")).unwrap();
        fs::write(dir.path().join("secret.wav"), b"x").unwrap();
        fs::write(
            dir.path().join("2026/12/a.md"),
            "---\ntitle: A\ndate: 2026-12-22T14:05:09+01:00\naudio: \"../../secret.wav\"\n---\n",
        )
        .unwrap();
        assert_eq!(
            Folder::open(dir.path()).unwrap().notes().unwrap()[0].audio,
            None
        );
    }

    #[test]
    fn a_folder_that_is_away_is_said_and_never_created() {
        let dir = tempfile::tempdir().unwrap();
        let away = dir.path().join("disque absent");
        assert!(matches!(Folder::open(&away), Err(FolderError::Missing)));
        assert!(!away.exists());
    }

    #[test]
    fn an_empty_or_unreadable_audio_writes_nothing() {
        let (src, dir) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
        let folder = Folder::open(dir.path()).unwrap();
        let empty = audio(src.path(), "vide.wav", b"");
        assert!(matches!(
            folder.keep_audio(&empty, "", 1),
            Err(FolderError::Empty)
        ));
        let absent = src.path().join("absent.wav");
        assert!(matches!(
            folder.keep_audio(&absent, "", 1),
            Err(FolderError::Unreadable(_))
        ));
        assert!(tree(dir.path()).is_empty());
    }

    #[cfg(unix)]
    #[test]
    fn a_read_only_folder_is_said_and_left_as_it_was() {
        use std::os::unix::fs::PermissionsExt;
        let (src, dir) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
        let file = audio(src.path(), "a.wav", b"audio");
        let when = at("2026-12-22T14:05:09+01:00");
        let folder = Folder::open(dir.path()).unwrap();
        let note = folder.keep_audio_at(&file, "Point", when).unwrap();
        let before = tree(dir.path());
        let month = dir.path().join("2026/12");
        // Root writes anywhere: the refusal cannot be staged for it.
        let set = |mode| {
            for d in [dir.path(), month.as_path()] {
                fs::set_permissions(d, fs::Permissions::from_mode(mode)).unwrap();
            }
        };
        set(0o555);
        let root = File::create(month.join("essai")).is_ok();
        let this_month = folder.keep_audio_at(&file, "Point", when);
        let next_year = folder.keep_audio_at(&file, "Point", at("2027-01-02T08:00:00+01:00"));
        let listed = folder.notes();
        set(0o755);
        if root {
            return;
        }
        assert!(matches!(this_month, Err(FolderError::ReadOnly)));
        assert!(matches!(next_year, Err(FolderError::ReadOnly)));
        assert_eq!(listed.unwrap(), [note], "what is there can still be read");
        assert_eq!(tree(dir.path()), before);
    }

    #[test]
    fn a_title_becomes_a_name_every_disk_takes() {
        assert_eq!(
            for_a_name("  a/b\\c:d*e?\"<>|#^[]\n f. "),
            "a-b-c-d-e---------- f"
        );
        assert_eq!(for_a_name("..."), "");
        let long = for_a_name(&"é".repeat(400));
        assert!(long.len() <= TITLE_BYTES && long.chars().all(|c| c == 'é'));
    }

    #[test]
    fn a_very_long_title_or_none_still_gets_its_files() {
        let (src, dir) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
        let file = audio(src.path(), "a.wav", b"audio");
        let folder = Folder::open(dir.path()).unwrap();
        let when = at("2026-12-22T14:05:09+01:00");
        let title = "réunion ".repeat(100);
        let long = folder.keep_audio_at(&file, &title, when).unwrap();
        assert_eq!(folder.notes().unwrap()[0].title, title.trim());
        assert!(long.audio.unwrap().is_file());
        // Nothing left of the title: the date alone is a name.
        let bare = folder.keep_audio_at(&file, "...", when).unwrap();
        assert!(bare.path.ends_with("2026-12-22 14h05.md"));
        // No title at all: the file's own name.
        assert_eq!(folder.keep_audio_at(&file, " ", when).unwrap().title, "a");
    }
}
