// SPDX-License-Identifier: AGPL-3.0-only
//! Administration tools: status, help, keys, storage and import state.
//!
//! Nothing here ever returns a key, a hash or a filesystem path: names, scopes,
//! dates, counts and sizes only.

use arcula_core::{now, KeyAuth, Store};
use serde_json::{json, Value};

use crate::App;

pub fn version() -> &'static str {
    env!("CARGO_PKG_VERSION")
}

fn setting_i64(store: &Store, key: &str) -> Option<i64> {
    store
        .setting(key)
        .ok()
        .flatten()
        .and_then(|value| value.trim().parse::<i64>().ok())
}

pub fn storage_name(store: &Store) -> String {
    store
        .setting("storage")
        .ok()
        .flatten()
        .unwrap_or_else(|| "sqlite".to_string())
}

pub fn status(app: &App, auth: &KeyAuth) -> Result<Value, String> {
    let available = app
        .memory(&auth.account)
        .map(|store| store.state().is_ok())
        .unwrap_or(false);
    let storage = if available { "sqlite" } else { "inconnu" };
    let (last_backup_at, machines_enrolled) = {
        let meta = app.store.lock().map_err(|_| "store busy".to_string())?;
        (
            setting_i64(&meta, "last_backup_at"),
            setting_i64(&meta, "machines_enrolled"),
        )
    };
    Ok(json!({
        "account": auth.account,
        "version": version(),
        "storage": storage,
        "state": if available { "disponible" } else { "verrouillée" },
        "last_backup_at": last_backup_at,
        "machines_enrolled": machines_enrolled,
        "help_url": "/aide",
    }))
}

/// Available to every valid key, even when the memory cannot be unlocked.
pub fn aide(app: &App) -> Value {
    let (storage, locked) = match app.store.lock() {
        Ok(store) => {
            let storage = storage_name(&store);
            let locked = store.state().is_err();
            (storage, locked)
        }
        Err(_) => ("inconnu".to_string(), true),
    };
    json!({
        "version": version(),
        "storage": storage,
        "state": if locked { "verrouillée" } else { "disponible" },
        "help_url": "/aide",
        "guides": arcula_core::guides::guides(),
    })
}

pub fn keys_list(app: &App, auth: &KeyAuth) -> Result<Value, String> {
    let store = app.store.lock().map_err(|_| "store busy".to_string())?;
    let keys = store
        .list_keys(&auth.account)
        .map_err(|error| error.to_string())?;
    let at = now();
    let items: Vec<Value> = keys
        .into_iter()
        .map(|key| {
            let state = if key.revoked_at.is_some() {
                "révoquée"
            } else if key.expires_at.is_some_and(|expires| expires <= at) {
                "expirée"
            } else {
                "active"
            };
            json!({
                "name": key.name,
                "scope": key.scope,
                "created_at": key.created_at,
                "last_used_at": key.last_used_at,
                "expires_at": key.expires_at,
                "revoked_at": key.revoked_at,
                "state": state,
            })
        })
        .collect();
    Ok(json!({ "keys": items, "count": items.len() }))
}

pub fn storage_list(app: &App, auth: &KeyAuth) -> Result<Value, String> {
    let store = app
        .memory(&auth.account)
        .ok_or_else(|| "memory unavailable".to_string())?;
    let kind = "sqlite";
    let text_bytes = store
        .state()
        .map(|state| crate::stats::compute(&state, &auth.account, None).text_bytes)
        .unwrap_or(0);
    let db_path = app.accounts_dir.join(&auth.account).join("arcula.db");
    let db_bytes = std::fs::metadata(&db_path).map(|meta| meta.len()).unwrap_or(0);
    let wal_bytes = std::fs::metadata(db_path.with_extension("db-wal"))
        .map(|meta| meta.len())
        .unwrap_or(0);
    let free_bytes = fs2::available_space(if db_path.as_os_str().is_empty() {
        "."
    } else {
        db_path.to_str().unwrap_or(".")
    })
    .unwrap_or(0);
    Ok(json!({
        "kind": kind,
        "db_bytes": db_bytes,
        "wal_bytes": wal_bytes,
        "free_bytes": free_bytes,
        "text_bytes": text_bytes,
        "state": "disponible",
    }))
}

pub fn import_status(app: &App) -> Result<Value, String> {
    if app.db_path.as_os_str().is_empty() {
        return Err("no import on this instance".to_string());
    }
    let progress = app
        .import
        .lock()
        .map_err(|_| "import busy".to_string())?
        .clone();
    let mut value = serde_json::to_value(progress).map_err(|error| error.to_string())?;
    if let Some(object) = value.as_object_mut() {
        object.insert("available".into(), json!(true));
    }
    Ok(value)
}
