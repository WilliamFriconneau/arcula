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

use bridge::connexion;
use serde_json::json;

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

/// Takes a finished recording: same outbox as [`scribe_keep_audio`], and the
/// file leaves the recordings folder only once the outbox holds it whole.
/// The entry is marked as a recording: it has no original elsewhere.
/// 0 when it is safe, taken now or already held, 1 when the file is empty
/// (it is not an audio), 2 on any other failure, 3 on a panic.
#[no_mangle]
pub extern "C" fn scribe_take_recording(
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
        match config.take_recording(PathBuf::from(path).as_path(), &title, now()) {
            Ok(_) => 0,
            Err(e) if e.kind() == std::io::ErrorKind::InvalidInput => 1,
            Err(_) => 2,
        }
    }));
    outcome.unwrap_or(3)
}

/// Takes what a crash left in the recordings folder, at launch. The file
/// being recorded right now, named in `exclude`, is not a leftover: a null
/// name takes everything. Returns how many were taken; -1 on an error,
/// -2 on a panic in the core.
#[no_mangle]
pub extern "C" fn scribe_sweep_recordings(
    dir: *const c_char,
    outbox: *const c_char,
    exclude: *const c_char,
) -> i64 {
    let outcome = catch_unwind(AssertUnwindSafe(|| {
        let (Some(dir), Some(outbox)) = (texte(dir), texte(outbox)) else {
            return -1;
        };
        let config = bridge::Config {
            server: String::new(),
            key: String::new(),
            outbox: PathBuf::from(outbox),
        };
        match config.sweep_recordings(
            PathBuf::from(dir).as_path(),
            texte(exclude).as_deref(),
            now(),
        ) {
            Ok(n) => n as i64,
            Err(_) => -1,
        }
    }));
    outcome.unwrap_or(-2)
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

/// Asks the server what became of the audios it took. Returns how many it
/// still works on, to ask again later; -1 on an error, -2 on a panic.
#[no_mangle]
pub extern "C" fn scribe_follow(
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
        config.follow().map(|n| n as i64).unwrap_or(-1)
    }));
    outcome.unwrap_or(-2)
}

/// What the outbox holds, newest first, as a JSON array ([`bridge::Item`]).
/// Null when it cannot be read. The text goes back to [`scribe_text_free`].
#[no_mangle]
pub extern "C" fn scribe_outbox_items(outbox: *const c_char) -> *mut c_char {
    rendre(|| {
        let outbox = bridge::Outbox::open(PathBuf::from(texte(outbox)?)).ok()?;
        serde_json::to_string(&bridge::items(&outbox)).ok()
    })
}

/// Takes one item off the outbox. 0 when it is gone, 1 otherwise.
#[no_mangle]
pub extern "C" fn scribe_outbox_remove(outbox: *const c_char, id: *const c_char) -> c_int {
    let outcome = catch_unwind(AssertUnwindSafe(|| {
        let (Some(outbox), Some(id)) = (texte(outbox), texte(id)) else {
            return 1;
        };
        bridge::Outbox::open(PathBuf::from(outbox))
            .and_then(|o| o.remove(&id))
            .map_or(1, |()| 0)
    }));
    outcome.unwrap_or(1)
}

/// Opens a sign-in by the browser: `{"url", "pending"}`, or `{"error"}` in
/// one word ([`bridge::connexion::Failure::code`]). `pending` goes back
/// whole to [`scribe_sign_in_finish`]; it holds a secret of this sign-in and
/// stays in memory.
#[no_mangle]
pub extern "C" fn scribe_sign_in_start(
    server: *const c_char,
    redirect: *const c_char,
) -> *mut c_char {
    rendre(|| {
        let outcome = connexion::start(&texte(server)?, &texte(redirect)?);
        Some(match outcome {
            Ok(pending) => json!({ "url": pending.url, "pending": json!(pending).to_string() }),
            Err(failure) => json!({ "error": failure.code() }),
        }
        .to_string())
    })
}

/// Ends it with the address the browser came back to: `{"access"}`, to keep
/// in the Keychain, or `{"error"}`.
#[no_mangle]
pub extern "C" fn scribe_sign_in_finish(
    pending: *const c_char,
    callback: *const c_char,
) -> *mut c_char {
    rendre(|| {
        let pending: connexion::Pending = serde_json::from_str(&texte(pending)?).ok()?;
        Some(accès(connexion::finish(&pending, &texte(callback)?, now()).map(Some)))
    })
}

/// The other way in, with a key: `{"access"}` once the server says it may
/// deposit, or `{"error"}`.
#[no_mangle]
pub extern "C" fn scribe_key_access(server: *const c_char, key: *const c_char) -> *mut c_char {
    rendre(|| Some(accès(connexion::with_key(&texte(server)?, &texte(key)?).map(Some))))
}

/// A fresh access when the one given is about to end, or whatever its age
/// with `force`: `{"access"}` to keep in place of the old one at once, `{}`
/// when the old one still does, or `{"error"}`.
#[no_mangle]
pub extern "C" fn scribe_access_renew(access: *const c_char, force: c_int) -> *mut c_char {
    rendre(|| {
        let access: connexion::Access = serde_json::from_str(&texte(access)?).ok()?;
        Some(accès(connexion::renew(&access, force != 0, now())))
    })
}

/// The same access at the service's present address, to keep in place of the
/// old one: `{"access"}`, or `{}` when it did not move.
#[no_mangle]
pub extern "C" fn scribe_access_moved(access: *const c_char) -> *mut c_char {
    rendre(|| {
        let access: connexion::Access = serde_json::from_str(&texte(access)?).ok()?;
        Some(accès(Ok(connexion::moved(&access))))
    })
}

/// Whose access it is, asked to the server: `{"account"}` or `{"error"}`.
#[no_mangle]
pub extern "C" fn scribe_account(access: *const c_char) -> *mut c_char {
    rendre(|| {
        let access: connexion::Access = serde_json::from_str(&texte(access)?).ok()?;
        Some(match connexion::account(&access) {
            Ok(account) => json!({ "account": account }),
            Err(failure) => json!({ "error": failure.code() }),
        }
        .to_string())
    })
}

/// Ends the access on the server too, when it answers. It goes to the
/// network; whatever comes back, the person is out.
#[no_mangle]
pub extern "C" fn scribe_sign_out(access: *const c_char) {
    let _ = catch_unwind(AssertUnwindSafe(|| {
        if let Some(access) = texte(access).and_then(|a| serde_json::from_str(&a).ok()) {
            connexion::revoke(&access);
        }
    }));
}

/// The outbox after the server is left: only what waits, whole. 0 when done.
#[no_mangle]
pub extern "C" fn scribe_outbox_leave(outbox: *const c_char) -> c_int {
    let outcome = catch_unwind(AssertUnwindSafe(|| {
        let Some(outbox) = texte(outbox) else {
            return 1;
        };
        bridge::Outbox::open(PathBuf::from(outbox))
            .and_then(|o| o.leave())
            .map_or(1, |()| 0)
    }));
    outcome.unwrap_or(1)
}

/// `access` travels as a text of its own: Swift keeps it whole, without
/// having to know what is in it.
fn accès(outcome: Result<Option<connexion::Access>, connexion::Failure>) -> String {
    match outcome {
        Ok(Some(access)) => json!({ "access": json!(access).to_string() }),
        Ok(None) => json!({}),
        Err(failure) => json!({ "error": failure.code() }),
    }
    .to_string()
}

/// Hands a text over, or null; a panic is null too.
fn rendre(faire: impl FnOnce() -> Option<String>) -> *mut c_char {
    catch_unwind(AssertUnwindSafe(faire))
        .ok()
        .flatten()
        .and_then(|texte| CString::new(texte).ok())
        .map_or(std::ptr::null_mut(), CString::into_raw)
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

/// Takes a finished recording into the folder, like [`scribe_folder_keep`]:
/// the file leaves the recordings folder only once its note is whole.
/// 0 when it is safe, taken now or already kept, 1 when the file is empty,
/// 2 on any other failure, 3 on a panic, 4 when the folder is not there,
/// 5 when it refuses to be written to.
#[no_mangle]
pub extern "C" fn scribe_take_recording_to_folder(
    folder: *const c_char,
    path: *const c_char,
    title: *const c_char,
) -> c_int {
    let outcome = catch_unwind(AssertUnwindSafe(|| {
        let (Some(folder), Some(path), Some(title)) = (texte(folder), texte(path), texte(title))
        else {
            return 2;
        };
        let taken = bridge::Folder::open(folder)
            .and_then(|f| f.take_recording(PathBuf::from(path).as_path(), &title, now()));
        match taken {
            Ok(_) => 0,
            Err(bridge::FolderError::Empty) => 1,
            Err(bridge::FolderError::Missing) => 4,
            Err(bridge::FolderError::ReadOnly) => 5,
            Err(_) => 2,
        }
    }));
    outcome.unwrap_or(3)
}

/// Takes what a crash left in the recordings folder into the folder, at
/// launch. The file being recorded right now, named in `exclude`, is not a
/// leftover: a null name takes everything. Returns how many were taken;
/// -1 on an error, -2 on a panic in the core.
#[no_mangle]
pub extern "C" fn scribe_sweep_recordings_to_folder(
    dir: *const c_char,
    folder: *const c_char,
    exclude: *const c_char,
) -> i64 {
    let outcome = catch_unwind(AssertUnwindSafe(|| {
        let (Some(dir), Some(folder)) = (texte(dir), texte(folder)) else {
            return -1;
        };
        let sweep = bridge::Folder::open(folder).and_then(|f| {
            f.sweep_recordings(
                PathBuf::from(dir).as_path(),
                texte(exclude).as_deref(),
                now(),
            )
        });
        match sweep {
            Ok(n) => n as i64,
            Err(_) => -1,
        }
    }));
    outcome.unwrap_or(-2)
}

/// The folder's notes, newest first, as a JSON array of `title`, `created_at`
/// (Unix time), `path` and `audio` (absent audio: null). Null when the folder
/// cannot be read. The caller gives the text back to [`scribe_text_free`].
#[no_mangle]
pub extern "C" fn scribe_folder_notes(folder: *const c_char) -> *mut c_char {
    rendre(|| {
        let notes = bridge::Folder::open(texte(folder)?).ok()?.notes().ok()?;
        serde_json::to_string(&notes).ok()
    })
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

    fn lire(texte: *mut c_char) -> serde_json::Value {
        assert!(!texte.is_null());
        let lu = serde_json::from_str(unsafe { CStr::from_ptr(texte) }.to_str().unwrap()).unwrap();
        unsafe { scribe_text_free(texte) };
        lu
    }

    #[test]
    fn what_the_outbox_shows_and_lets_go() {
        let dossiers = tempfile::tempdir().unwrap();
        let c = |t: &str| CString::new(t).unwrap();
        let outbox = c(dossiers.path().join("outbox").to_str().unwrap());
        let audio = dossiers.path().join("a.wav");
        std::fs::write(&audio, b"audio").unwrap();
        let (chemin, titre) = (c(audio.to_str().unwrap()), c("Dictée"));
        assert_eq!(scribe_keep_audio(outbox.as_ptr(), chemin.as_ptr(), titre.as_ptr()), 0);
        let items = lire(scribe_outbox_items(outbox.as_ptr()));
        assert_eq!(items[0]["title"], "Dictée");
        assert_eq!(items[0]["state"], "waiting");
        // Only an item of the outbox can be removed.
        let ailleurs = c("../../a");
        assert_eq!(scribe_outbox_remove(outbox.as_ptr(), ailleurs.as_ptr()), 1);
        assert!(audio.exists());
        let id = c(items[0]["id"].as_str().unwrap());
        assert_eq!(scribe_outbox_remove(outbox.as_ptr(), id.as_ptr()), 0);
        assert_eq!(lire(scribe_outbox_items(outbox.as_ptr())), json!([]));
        assert!(audio.exists(), "the person's own file is never touched");
        assert!(scribe_outbox_items(std::ptr::null()).is_null());
    }

    #[test]
    fn the_answers_of_a_sign_in() {
        let c = |t: &str| CString::new(t).unwrap();
        let (loin, clé) = (c("http://scribe.example.net"), c("k"));
        let erreur = json!({ "error": "address" });
        assert_eq!(lire(scribe_sign_in_start(loin.as_ptr(), clé.as_ptr())), erreur);
        assert_eq!(lire(scribe_key_access(loin.as_ptr(), clé.as_ptr())), erreur);
        assert!(scribe_sign_in_finish(clé.as_ptr(), clé.as_ptr()).is_null());
        // A key does not end on its own, and a refused one is over.
        let accès = c(r#"{"server":"https://scribe.example.net","bearer":"k"}"#);
        assert_eq!(lire(scribe_access_renew(accès.as_ptr(), 0)), json!({}));
        assert_eq!(lire(scribe_access_renew(accès.as_ptr(), 1)), json!({ "error": "ended" }));
        assert!(scribe_access_renew(clé.as_ptr(), 0).is_null());
        assert_eq!(lire(scribe_access_moved(accès.as_ptr())), json!({}));
        let ancien = c(r#"{"server":"https://arcula.loculus.dev","bearer":"k"}"#);
        let neuf = lire(scribe_access_moved(ancien.as_ptr()));
        assert!(neuf["access"].as_str().unwrap().contains("https://scribe.loculus.dev"));
        let muet = c(r#"{"server":"http://127.0.0.1:1","bearer":"k"}"#);
        assert_eq!(lire(scribe_account(muet.as_ptr())), json!({ "error": "unreachable" }));
        assert!(scribe_account(clé.as_ptr()).is_null());
        scribe_sign_out(std::ptr::null());
        assert_eq!(scribe_outbox_leave(std::ptr::null()), 1);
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

    #[test]
    fn the_codes_scribe_take_recording_answers() {
        let dossiers = tempfile::tempdir().unwrap();
        let c = |p: std::path::PathBuf| CString::new(p.to_str().unwrap()).unwrap();
        let outbox = c(dossiers.path().join("outbox"));
        let titre = CString::new("Dictée").unwrap();
        std::fs::create_dir_all(dossiers.path().join("enregistrements")).unwrap();
        // Taken: same code as a keep, and the file leaves.
        std::fs::write(dossiers.path().join("enregistrements/a.caf"), b"audio").unwrap();
        let chemin = c(dossiers.path().join("enregistrements/a.caf"));
        assert_eq!(
            scribe_take_recording(outbox.as_ptr(), chemin.as_ptr(), titre.as_ptr()),
            0
        );
        assert!(!dossiers.path().join("enregistrements/a.caf").exists());
        // The screen sees it as a recording: no original elsewhere.
        let items = lire(scribe_outbox_items(outbox.as_ptr()));
        assert_eq!(items[0]["recording"], true);
        // An empty file is its own answer.
        std::fs::write(dossiers.path().join("enregistrements/vide.caf"), b"").unwrap();
        let vide = c(dossiers.path().join("enregistrements/vide.caf"));
        assert_eq!(
            scribe_take_recording(outbox.as_ptr(), vide.as_ptr(), titre.as_ptr()),
            1
        );
        assert_eq!(
            scribe_take_recording(outbox.as_ptr(), c(dossiers.path().join("absent")).as_ptr(), titre.as_ptr()),
            2
        );
    }

    #[test]
    fn the_sweep_leaves_the_live_recording_alone() {
        let dossiers = tempfile::tempdir().unwrap();
        let c = |p: std::path::PathBuf| CString::new(p.to_str().unwrap()).unwrap();
        let outbox = c(dossiers.path().join("outbox"));
        let dir = dossiers.path().join("enregistrements");
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("vivant.caf"), b"en cours").unwrap();
        std::fs::write(dir.join("mort.caf"), b"reliquat").unwrap();
        // The live file is named: the sweep leaves it alone.
        let vivant = c(std::path::PathBuf::from("vivant.caf"));
        assert_eq!(
            scribe_sweep_recordings(
                c(dir.clone()).as_ptr(),
                outbox.as_ptr(),
                vivant.as_ptr()
            ),
            1
        );
        assert!(dir.join("vivant.caf").exists());
        assert!(!dir.join("mort.caf").exists());
        // A null name takes everything that is left.
        assert_eq!(
            scribe_sweep_recordings(c(dir.clone()).as_ptr(), outbox.as_ptr(), std::ptr::null()),
            1
        );
        assert!(!dir.join("vivant.caf").exists());
        // Nothing more to take: 0, not -1, when the outbox is sound.
        assert_eq!(
            scribe_sweep_recordings(c(dir.clone()).as_ptr(), outbox.as_ptr(), std::ptr::null()),
            0
        );
        // A broken outbox says -1, never a count.
        std::fs::write(dir.join("mort.caf"), b"reliquat").unwrap();
        let casse = c(dossiers.path().join("outbox-casse"));
        std::fs::write(dossiers.path().join("outbox-casse"), b"pas un dossier").unwrap();
        assert_eq!(
            scribe_sweep_recordings(c(dir.clone()).as_ptr(), casse.as_ptr(), std::ptr::null()),
            -1
        );
        assert!(dir.join("mort.caf").exists(), "the leftover stays");
    }

    #[test]
    fn the_codes_scribe_take_recording_to_folder_answers() {
        let dossiers = tempfile::tempdir().unwrap();
        let c = |p: std::path::PathBuf| CString::new(p.to_str().unwrap()).unwrap();
        let notes = dossiers.path().join("notes");
        std::fs::create_dir_all(&notes).unwrap();
        let folder = c(notes.clone());
        let titre = CString::new("Dictée").unwrap();
        let dir = dossiers.path().join("enregistrements");
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("a.caf"), b"audio").unwrap();
        let chemin = c(dir.join("a.caf"));
        assert_eq!(
            scribe_take_recording_to_folder(folder.as_ptr(), chemin.as_ptr(), titre.as_ptr()),
            0
        );
        assert!(!dir.join("a.caf").exists());
        assert_eq!(dir.join("pris").join("a.caf").exists(), true);
        // The same name comes back: it was kept already, no second note.
        std::fs::write(dir.join("a.caf"), b"audio").unwrap();
        assert_eq!(
            scribe_take_recording_to_folder(folder.as_ptr(), chemin.as_ptr(), titre.as_ptr()),
            0
        );
        let lu = lire(scribe_folder_notes(folder.as_ptr()));
        assert_eq!(lu.as_array().unwrap().len(), 1, "one recording, one note");
        // The folder away and the empty file keep their own codes.
        std::fs::write(dir.join("vide.caf"), b"").unwrap();
        let vide = c(dir.join("vide.caf"));
        assert_eq!(
            scribe_take_recording_to_folder(folder.as_ptr(), vide.as_ptr(), titre.as_ptr()),
            1
        );
        assert_eq!(
            scribe_take_recording_to_folder(
                c(dossiers.path().join("ailleurs")).as_ptr(),
                chemin.as_ptr(),
                titre.as_ptr()
            ),
            4
        );
        // The sweep, folder side: the live file is left alone.
        std::fs::write(dir.join("vivant.caf"), b"en cours").unwrap();
        std::fs::write(dir.join("mort.caf"), b"reliquat").unwrap();
        let vivant = c(std::path::PathBuf::from("vivant.caf"));
        assert_eq!(
            scribe_sweep_recordings_to_folder(
                c(dir.clone()).as_ptr(),
                folder.as_ptr(),
                vivant.as_ptr()
            ),
            1
        );
        assert!(dir.join("vivant.caf").exists());
        assert!(!dir.join("mort.caf").exists());
    }
}
