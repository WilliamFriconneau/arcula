// SPDX-License-Identifier: AGPL-3.0-only
//! The C edge the Swift app calls. Swift only wraps: everything that decides
//! or computes is in the Rust core (`crates/bridge`). The key travels by
//! argument, from the Keychain, and is never stored here.

use std::ffi::{CStr, CString};
use std::os::raw::{c_char, c_int};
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
/// Returns 0 when it is safe, 1 otherwise. The file is written whole before
/// this answers.
#[no_mangle]
pub extern "C" fn scribe_keep_audio(
    outbox: *const c_char,
    path: *const c_char,
    title: *const c_char,
) -> c_int {
    let (Some(outbox), Some(path), Some(title)) = (texte(outbox), texte(path), texte(title)) else {
        return 1;
    };
    let config = bridge::Config {
        server: String::new(),
        key: String::new(),
        outbox: PathBuf::from(outbox),
    };
    match config.keep_audio(PathBuf::from(path).as_path(), &title, now()) {
        Ok(_) => 0,
        Err(_) => 1,
    }
}

/// Tries to send everything that waits, once. Returns what still waits
/// (-1 when the outbox itself could not be read).
#[no_mangle]
pub extern "C" fn scribe_flush(
    outbox: *const c_char,
    server: *const c_char,
    key: *const c_char,
) -> i64 {
    let (Some(outbox), Some(server), Some(key)) = (texte(outbox), texte(server), texte(key)) else {
        return -1;
    };
    let config = bridge::Config {
        server,
        key,
        outbox: PathBuf::from(outbox),
    };
    config.flush(now()).map(|reste| reste as i64).unwrap_or(-1)
}

/// True (1) when the server answers and the key is accepted.
#[no_mangle]
pub extern "C" fn scribe_check(server: *const c_char, key: *const c_char) -> c_int {
    let (Some(server), Some(key)) = (texte(server), texte(key)) else {
        return 0;
    };
    let scribe = bridge::Scribe { base: server, key };
    scribe.check().is_ok().into()
}

/// What the outbox holds: through `waiting` and `sent`, the counts; 0 when it
/// could be read, 1 otherwise.
#[no_mangle]
pub extern "C" fn scribe_outbox_counts(
    outbox: *const c_char,
    waiting: *mut i64,
    sent: *mut i64,
) -> c_int {
    let Some(outbox) = texte(outbox) else {
        return 1;
    };
    let Ok(outbox) = bridge::Outbox::open(PathBuf::from(outbox)) else {
        return 1;
    };
    let queue: i64 = outbox
        .queued()
        .into_iter()
        .filter(|e| e.state == "queued")
        .count() as i64;
    let parti = outbox.sent().len() as i64;
    if !waiting.is_null() {
        unsafe { *waiting = queue };
    }
    if !sent.is_null() {
        unsafe { *sent = parti };
    }
    0
}

/// The title of what waits, newest first, as one JSON array of strings; the
/// caller frees the C string. A null pointer when nothing waits or on error.
#[no_mangle]
pub extern "C" fn scribe_outbox_waiting_titles(outbox: *const c_char) -> *mut c_char {
    let Some(outbox) = texte(outbox) else {
        return std::ptr::null_mut();
    };
    let Ok(outbox) = bridge::Outbox::open(PathBuf::from(outbox)) else {
        return std::ptr::null_mut();
    };
    let titres: Vec<String> = outbox
        .queued()
        .into_iter()
        .filter(|e| e.state == "queued")
        .map(|e| e.title)
        .collect();
    let Some(json) = serde_json::to_string(&titres).ok() else {
        return std::ptr::null_mut();
    };
    let Ok(cstring) = CString::new(json) else {
        return std::ptr::null_mut();
    };
    cstring.into_raw()
}

/// Frees what the Rust side gave.
#[no_mangle]
pub extern "C" fn scribe_free(ptr: *mut c_char) {
    if !ptr.is_null() {
        unsafe { drop(CString::from_raw(ptr)) };
    }
}
