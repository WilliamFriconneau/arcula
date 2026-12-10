// SPDX-License-Identifier: AGPL-3.0-only
use std::io::{BufRead, Write};
use std::path::PathBuf;

use arcula_core::{KeyAuth, Store};
use serde_json::{json, Value};

use crate::mcp;

/// Newline-delimited JSON-RPC over stdin/stdout.
/// Same handler and same canonical state as HTTP: no second server, no second store.
/// A stdio session runs on the machine itself, so it gets the admin scope.
pub fn run(store: Store, account: &str, db_path: PathBuf) -> std::io::Result<()> {
    // Le chemin de la base désigne aussi les mémoires de compte, comme pour le serveur HTTP.
    let app = crate::app_at(store, crate::public_from_env(), db_path);
    let auth = KeyAuth::local(account);
    let stdin = std::io::stdin();
    let mut stdout = std::io::stdout();

    for line in stdin.lock().lines() {
        let line = line?;
        if line.trim().is_empty() {
            continue;
        }
        let response = match serde_json::from_str::<Value>(&line) {
            Ok(request) => mcp::dispatch(&app, &auth, &request),
            Err(error) => Some(json!({
                "jsonrpc": "2.0",
                "id": Value::Null,
                "error": { "code": -32700, "message": format!("parse error: {error}") }
            })),
        };
        if let Some(response) = response {
            serde_json::to_writer(&mut stdout, &response)?;
            stdout.write_all(b"\n")?;
            stdout.flush()?;
        }
    }
    Ok(())
}
