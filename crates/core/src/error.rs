// SPDX-License-Identifier: AGPL-3.0-only
use thiserror::Error;

use crate::store::{RestoreConflict, SupersedeConflict, UpdateConflict};

#[derive(Debug, Error)]
pub enum Error {
    #[error("database: {0}")]
    Sqlite(#[from] rusqlite::Error),
    #[error("io: {0}")]
    Io(#[from] std::io::Error),
    #[error("json: {0}")]
    Json(#[from] serde_json::Error),
    #[error("not found: {0}")]
    NotFound(String),
    #[error("invalid: {0}")]
    Invalid(String),
    #[error("journal integrity broken at seq {0}")]
    Integrity(i64),
    #[error("supersede conflict: {0:?}")]
    Supersede(SupersedeConflict),
    #[error("restore conflict: {0:?}")]
    Restore(RestoreConflict),
    #[error("update conflict: {0:?}")]
    Update(UpdateConflict),
}

pub type Result<T> = std::result::Result<T, Error>;
