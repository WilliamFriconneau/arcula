// SPDX-License-Identifier: AGPL-3.0-only
//! A scratch directory removed when the test that made it ends.
#![allow(dead_code)]

use std::cell::RefCell;

thread_local! {
    // A test runs on its own thread: the directories die with it, pass or fail.
    static DIRS: RefCell<Vec<tempfile::TempDir>> = const { RefCell::new(Vec::new()) };
}

/// A fresh directory, removed when the current test thread ends.
pub fn scratch() -> (std::path::PathBuf, ()) {
    let dir = tempfile::Builder::new()
        .prefix("arcula-test-")
        .tempdir()
        .unwrap();
    let path = dir.path().to_path_buf();
    DIRS.with(|dirs| dirs.borrow_mut().push(dir));
    (path, ())
}

pub fn keep(app: axum::Router, _guard: ()) -> axum::Router {
    app
}
