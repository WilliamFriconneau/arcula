// SPDX-License-Identifier: AGPL-3.0-only
//! The C edge the Swift app calls. Swift only wraps: everything that decides
//! or computes is in the Rust core (`crates/bridge`). The key travels by
//! argument, from the Keychain, and is never stored here.
//!
//! Every entry point is wrapped: a panic in the core is an error code, never
//! a crash of the app that called it.

use std::ffi::{CStr, CString};
use std::os::raw::{c_char, c_int};
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::path::PathBuf;
use std::time::{SystemTime, UNIX_EPOCH};

fn now() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs() as i64)
        .unwrap_or(0)
}

/// Reads a C string; `None` on a null pointer, so a missing setting never
/// crashes the app.
fn texte(ptr: *const c_char) -> Option<String> {
    if ptr.is_null() {
        return None;
    }
    unsafe { CStr::from_ptr(ptr) }
        .to_str()
        .ok()
        .map(|s| s.to_string())
}

/// Keeps an audio file in the outbox, whatever the server's state is.
/// 0 when it is safe, 1 when the file is empty (it is not an audio), 2 on
/// any other failure, 3 on a panic in the core. The file is written whole
/// before this answers.
#[no_mangle]
pub extern "C" fn scribe_keep_audio(
    outbox: *const c_char,
    path: *const c_char,
    title: *const c_char,
) -> c_int {
    let outcome = catch_unwind(AssertUnwindSafe(|| {
        let (Some(outbox), Some(path), Some(title)) = (texte(outbox), texte(path), texte(title))
        else {
            return 2;
        };
        let config = bridge::Config {
            server: String::new(),
            key: String::new(),
            outbox: PathBuf::from(outbox),
        };
        match config.keep_audio(PathBuf::from(path).as_path(), &title, now()) {
            Ok(_) => 0,
            Err(e) if e.kind() == std::io::ErrorKind::InvalidInput => 1,
            Err(_) => 2,
        }
    }));
    outcome.unwrap_or(3)
}

/// Tries to send everything that waits, once, in one flush at a time.
/// Returns what still waits, the refused items included; never a negative
/// count: -1 on an error, -2 on a panic in the core. "Everything went" is
/// what it never says while anything remains.
#[no_mangle]
pub extern "C" fn scribe_flush(
    outbox: *const c_char,
    server: *const c_char,
    key: *const c_char,
) -> i64 {
    let outcome = catch_unwind(AssertUnwindSafe(|| {
        let (Some(outbox), Some(server), Some(key)) = (texte(outbox), texte(server), texte(key))
        else {
            return -1;
        };
        let config = bridge::Config {
            server,
            key,
            outbox: PathBuf::from(outbox),
        };
        config.flush(now()).map(|reste| reste as i64).unwrap_or(-1)
    }));
    outcome.unwrap_or(-2)
}

/// 1 when the server answers and the key is accepted; 0 otherwise, -1 on a
/// panic in the core.
#[no_mangle]
pub extern "C" fn scribe_check(server: *const c_char, key: *const c_char) -> c_int {
    let outcome = catch_unwind(AssertUnwindSafe(|| {
        let (Some(server), Some(key)) = (texte(server), texte(key)) else {
            return 0;
        };
        match bridge::Scribe::new(&server, &key) {
            Ok(scribe) => scribe.check().is_ok().into(),
            Err(_) => 0,
        }
    }));
    outcome.unwrap_or(-1)
}

/// What the outbox holds: through `waiting`, `refused` and `sent`, the counts
/// (waiting includes refused); 0 when it could be read, 1 otherwise.
#[no_mangle]
pub extern "C" fn scribe_outbox_counts(
    outbox: *const c_char,
    waiting: *mut i64,
    refused: *mut i64,
    sent: *mut i64,
) -> c_int {
    let outcome = catch_unwind(AssertUnwindSafe(|| {
        let Some(outbox) = texte(outbox) else {
            return 1;
        };
        let Ok(outbox) = bridge::Outbox::open(PathBuf::from(outbox)) else {
            return 1;
        };
        let queued = outbox.queued();
        let waiting_items = queued.iter().filter(|e| e.state == "queued").count() as i64;
        let refused_items = queued.iter().filter(|e| e.state == "refused").count() as i64;
        let sent_items = outbox.sent().len() as i64;
        if !waiting.is_null() {
            unsafe { *waiting = waiting_items + refused_items };
        }
        if !refused.is_null() {
            unsafe { *refused = refused_items };
        }
        if !sent.is_null() {
            unsafe { *sent = sent_items };
        }
        0
    }));
    outcome.unwrap_or(1)
}

/// Writes an audio and its note in the person's own folder, without a server.
/// 0 when both are there, 1 when the file is empty (it is not an audio), 2 on
/// any other failure, 3 on a panic in the core, 4 when the folder is not
/// there, 5 when it cannot be written to. Nothing is left behind by a
/// failure, and nothing that was there is written over.
#[no_mangle]
pub extern "C" fn scribe_folder_keep(
    folder: *const c_char,
    path: *const c_char,
    title: *const c_char,
) -> c_int {
    let outcome = catch_unwind(AssertUnwindSafe(|| {
        let (Some(folder), Some(path), Some(title)) = (texte(folder), texte(path), texte(title))
        else {
            return 2;
        };
        let kept = bridge::Folder::open(folder)
            .and_then(|f| f.keep_audio(PathBuf::from(path).as_path(), &title, now()));
        match kept {
            Ok(_) => 0,
            Err(bridge::FolderError::Empty) => 1,
            Err(bridge::FolderError::Missing) => 4,
            Err(bridge::FolderError::ReadOnly) => 5,
            Err(_) => 2,
        }
    }));
    outcome.unwrap_or(3)
}

/// The folder's notes, newest first, as a JSON array of `title`, `created_at`
/// (Unix time), `path` and `audio` (absent audio: null). Null when the folder
/// cannot be read. The caller gives the text back to [`scribe_text_free`].
#[no_mangle]
pub extern "C" fn scribe_folder_notes(folder: *const c_char) -> *mut c_char {
    let outcome = catch_unwind(AssertUnwindSafe(|| {
        let notes = bridge::Folder::open(texte(folder)?).ok()?.notes().ok()?;
        CString::new(serde_json::to_string(&notes).ok()?).ok()
    }));
    outcome
        .ok()
        .flatten()
        .map_or(std::ptr::null_mut(), CString::into_raw)
}

/// Frees a text this library handed out; null is fine.
///
/// # Safety
/// `text` comes from this library and is freed once.
#[no_mangle]
pub unsafe extern "C" fn scribe_text_free(text: *mut c_char) {
    if !text.is_null() {
        drop(unsafe { CString::from_raw(text) });
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_codes_scribe_keep_audio_answers() {
        let dossiers = tempfile::tempdir().unwrap();
        let outbox = CString::new(dossiers.path().join("outbox").to_str().unwrap()).unwrap();
        let title = CString::new("Dictee").unwrap();
        // An empty file is its own answer: it is not an audio.
        let vide = dossiers.path().join("vide.wav");
        std::fs::write(&vide, b"").unwrap();
        let chemin = CString::new(vide.to_str().unwrap()).unwrap();
        assert_eq!(
            scribe_keep_audio(outbox.as_ptr(), chemin.as_ptr(), title.as_ptr()),
            1,
            "an empty file has its own code"
        );
        // A file that cannot be read is another failure, with its own code.
        let absent = CString::new(dossiers.path().join("absent.wav").to_str().unwrap()).unwrap();
        assert_eq!(
            scribe_keep_audio(outbox.as_ptr(), absent.as_ptr(), title.as_ptr()),
            2,
            "an unreadable file is not the empty-file answer"
        );
        // A missing title is a failure too, not a crash.
        assert_eq!(
            scribe_keep_audio(outbox.as_ptr(), chemin.as_ptr(), std::ptr::null()),
            2
        );
    }

    #[test]
    fn the_codes_scribe_flush_answers() {
        let outbox = CString::new("/nowhere/at/all").unwrap();
        let server = CString::new("https://scribe.example.net").unwrap();
        let key = CString::new("k").unwrap();
        assert_eq!(
            scribe_flush(outbox.as_ptr(), server.as_ptr(), key.as_ptr()),
            -1,
            "a broken outbox is -1, never a count"
        );
        assert_eq!(
            scribe_flush(std::ptr::null(), server.as_ptr(), key.as_ptr()),
            -1
        );
    }

    #[test]
    fn the_codes_scribe_outbox_counts_answers() {
        assert_eq!(
            scribe_outbox_counts(
                std::ptr::null(),
                std::ptr::null_mut(),
                std::ptr::null_mut(),
                std::ptr::null_mut()
            ),
            1
        );
    }

    #[test]
    fn the_codes_scribe_folder_keep_answers() {
        let dossiers = tempfile::tempdir().unwrap();
        let c = |p: PathBuf| CString::new(p.to_str().unwrap()).unwrap();
        let racine = c(dossiers.path().to_path_buf());
        let titre = CString::new("Dictée").unwrap();
        std::fs::write(dossiers.path().join("a.wav"), b"audio").unwrap();
        std::fs::write(dossiers.path().join("vide.wav"), b"").unwrap();
        let garder = |racine: &CString, nom: &str| {
            let chemin = c(dossiers.path().join(nom));
            scribe_folder_keep(racine.as_ptr(), chemin.as_ptr(), titre.as_ptr())
        };
        assert_eq!(garder(&racine, "a.wav"), 0);
        assert_eq!(garder(&racine, "vide.wav"), 1);
        assert_eq!(garder(&racine, "absent.wav"), 2);
        assert_eq!(garder(&c(dossiers.path().join("ailleurs")), "a.wav"), 4);
        assert_eq!(
            scribe_folder_keep(std::ptr::null(), titre.as_ptr(), titre.as_ptr()),
            2
        );

        let texte = scribe_folder_notes(racine.as_ptr());
        assert!(!texte.is_null());
        let lu: serde_json::Value =
            serde_json::from_str(unsafe { CStr::from_ptr(texte) }.to_str().unwrap()).unwrap();
        unsafe { scribe_text_free(texte) };
        assert_eq!(lu.as_array().unwrap().len(), 1);
        assert_eq!(lu[0]["title"], "Dictée");
        assert!(lu[0]["created_at"].as_i64().unwrap() > 0);
        assert!(lu[0]["path"].as_str().unwrap().ends_with("Dictée.md"));
        assert!(lu[0]["audio"].as_str().unwrap().ends_with("Dictée.wav"));

        assert!(scribe_folder_notes(c(dossiers.path().join("ailleurs")).as_ptr()).is_null());
        assert!(scribe_folder_notes(std::ptr::null()).is_null());
        unsafe { scribe_text_free(std::ptr::null_mut()) };
    }
}
