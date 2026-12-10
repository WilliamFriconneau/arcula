// SPDX-License-Identifier: AGPL-3.0-only
//! File storage tools (`file_put`, `file_get`, `file_list`, `file_retire`) with the names,
//! parameters and answers of the usual memory-server surface. The record of a file lives
//! in the journal; its content lives on disk under its SHA-256, next to the account
//! database (`accounts/<id>/blobs/<2 hex>/<sha256>`), so it is covered by the same backup.

use std::collections::BTreeSet;
use std::io::Write;
use std::path::PathBuf;

use arcula_core::{EventKind, FileRecord, FileStatus, KeyAuth, NewEvent, State};
use base64::Engine;
use serde_json::{json, Value};
use sha2::{Digest, Sha256};

use crate::App;

type Fail = (&'static str, String);

/// Superseded versions of one name (in one space) whose content is kept.
const KEPT_VERSIONS: usize = 5;
/// Largest file file_get returns through MCP.
const DOWNLOAD_LIMIT: u64 = 8_000_000;
/// Largest file stored.
pub const MAX_FILE_SIZE: u64 = 200_000_000;
const MAX_TOTAL_BYTES: u64 = 20_000_000_000;
const MAX_FILES: usize = 100_000;
const DEFAULT_LIMIT: usize = 50;
const RESPONSE_CAP: usize = 24_000;

pub const NAMES: &[&str] = &["file_put", "file_get", "file_list", "file_retire"];

pub fn knows(name: &str) -> bool {
    NAMES.contains(&name)
}

pub fn is_write(name: &str) -> bool {
    matches!(name, "file_put" | "file_retire")
}

fn fail<T>(code: &'static str, detail: impl Into<String>) -> Result<T, Fail> {
    Err((code, detail.into()))
}

fn tool(name: &str, description: &str, properties: Value, required: &[&str]) -> Value {
    json!({
        "name": name,
        "description": description,
        "inputSchema": { "type": "object", "properties": properties, "required": required },
        "annotations": { "admin_only": false }
    })
}

fn id_schema() -> Value {
    json!({ "type": "string", "description": "Identifiant complet, ou préfixe hexadécimal d'au moins 8 caractères qui désigne un seul objet visible." })
}

pub fn tools() -> Vec<Value> {
    vec![
        tool(
            "file_put",
            "Store a file in a space. A file of the same name already there stays beside the new one. With replace true, the new file becomes a new version of the latest file of that name: the old one becomes superseded (the response carries replaces: <id>), its record stays in history and its content is kept for the last 5 replaced versions of the name, then freed. Use replace to update a file, never a second copy. if_absent true returns the already stored file of the same name and content instead of storing it again, so a retry is safe. Maximum stored size 200 MB; file_get only returns files of 8 MB or less.",
            json!({
                "space": { "type": "string" }, "name": { "type": "string" }, "base64": { "type": "string" },
                "mime": { "type": "string" }, "note": { "type": "string" },
                "replace": { "type": "boolean" }, "as_new": { "type": "boolean" }, "if_absent": { "type": "boolean" }
            }),
            &["space", "name", "base64"],
        ),
        tool(
            "file_get",
            "Read a file by id, as base64. Read only. Files over 8 MB (8,000,000 bytes) are refused with their size, although file_put can store larger ones. On not_found, find the id again with file_list.",
            json!({ "id": id_schema() }),
            &["id"],
        ),
        tool(
            "file_list",
            "List active files, newest first. Read only. Use space to narrow, limit and cursor to page.",
            json!({ "space": { "type": "string" }, "cursor": { "type": "string" }, "limit": { "type": "integer", "minimum": 1, "maximum": 200 } }),
            &[],
        ),
        tool(
            "file_retire",
            "Retire an active file, with the reason; its record stays in history. To update a file, use file_put with replace true instead.",
            json!({ "id": id_schema(), "reason": { "type": "string" } }),
            &["id", "reason"],
        ),
    ]
}

fn info(file: &FileRecord) -> Value {
    json!({
        "id": file.id, "space": file.space, "name": file.name, "mime": file.mime,
        "size": file.size, "sha256": file.sha256, "note": file.note,
        "created_at": file.created_at, "status": file.status.as_str(), "reason": file.reason,
    })
}

fn blobs_dir(app: &App, account: &str) -> Result<PathBuf, Fail> {
    if app.accounts_dir.as_os_str().is_empty() {
        return fail("store_unavailable", "stockage de fichiers indisponible");
    }
    Ok(app.accounts_dir.join(account).join("blobs"))
}

fn valid_sha(sha: &str) -> bool {
    sha.len() == 64 && sha.bytes().all(|b| b.is_ascii_hexdigit())
}

pub fn blob_path(dir: &std::path::Path, sha: &str) -> PathBuf {
    dir.join(&sha[..2]).join(sha)
}

/// Writes the content under its hash: complete before the record exists, never half written.
fn write_blob(dir: &std::path::Path, sha: &str, bytes: &[u8]) -> Result<(), Fail> {
    let io = |e: std::io::Error| ("internal_error", e.to_string());
    let path = blob_path(dir, sha);
    if path.exists() {
        return Ok(());
    }
    let shard = path.parent().ok_or(("internal_error", "chemin invalide".to_string()))?;
    std::fs::create_dir_all(shard).map_err(io)?;
    let temp = dir.join(format!(".upload-{}", uuid::Uuid::new_v4().simple()));
    let mut file = std::fs::OpenOptions::new().write(true).create_new(true).open(&temp).map_err(io)?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let _ = file.set_permissions(std::fs::Permissions::from_mode(0o600));
    }
    file.write_all(bytes).map_err(io)?;
    file.sync_all().map_err(io)?;
    std::fs::rename(&temp, &path).map_err(io)?;
    Ok(())
}

pub fn read_blob(app: &App, account: &str, sha: &str) -> Result<Vec<u8>, Fail> {
    if !valid_sha(sha) {
        return fail("internal_error", "empreinte invalide");
    }
    let dir = blobs_dir(app, account)?;
    std::fs::read(blob_path(&dir, sha)).map_err(|e| ("file_content_missing", e.to_string()))
}

/// Hashes of the contents that must stay on disk: active files and the latest superseded
/// versions of each name.
fn kept_hashes(state: &State, account: &str) -> BTreeSet<String> {
    let mut kept = BTreeSet::new();
    let mut by_name: std::collections::BTreeMap<(&str, &str), Vec<&FileRecord>> = Default::default();
    for file in state.files.values().filter(|f| f.account == account) {
        match file.status {
            FileStatus::Active => {
                kept.insert(file.sha256.clone());
            }
            FileStatus::Superseded => by_name.entry((&file.space, &file.name)).or_default().push(file),
            FileStatus::Retired => {
                // A retired file keeps its content: nothing is erased on a retirement.
                kept.insert(file.sha256.clone());
            }
        }
    }
    for (_, mut versions) in by_name {
        versions.sort_by_key(|f| std::cmp::Reverse(f.seq));
        for file in versions.into_iter().take(KEPT_VERSIONS) {
            kept.insert(file.sha256.clone());
        }
    }
    kept
}

/// Frees the contents pushed out of the kept versions of `name` in `space`.
fn free_dropped(dir: &std::path::Path, state: &State, account: &str, space: &str, name: &str) {
    let kept = kept_hashes(state, account);
    let mut versions: Vec<&FileRecord> = state
        .files
        .values()
        .filter(|f| f.account == account && f.space == space && f.name == name && f.status == FileStatus::Superseded)
        .collect();
    versions.sort_by_key(|f| std::cmp::Reverse(f.seq));
    for file in versions.into_iter().skip(KEPT_VERSIONS) {
        if valid_sha(&file.sha256) && !kept.contains(&file.sha256) {
            let _ = std::fs::remove_file(blob_path(dir, &file.sha256));
        }
    }
}

fn validate_name(name: &str) -> Result<(), Fail> {
    if name.is_empty() || name == "." || name == ".." || name.contains(['/', '\\']) || name.chars().any(char::is_control) {
        return fail("invalid_argument", "Un nom de fichier doit être un nom simple");
    }
    Ok(())
}

fn resolve<'a>(state: &'a State, auth: &KeyAuth, wanted: &str, any_status: bool) -> Result<&'a FileRecord, Fail> {
    let visible = |f: &&FileRecord| {
        f.account == auth.account && auth.allows_space(&f.space) && (any_status || f.status == FileStatus::Active)
    };
    if let Some(file) = state.files.values().filter(visible).find(|f| f.id == wanted) {
        return Ok(file);
    }
    if wanted.len() < 8 || !wanted.bytes().all(|b| b.is_ascii_hexdigit()) {
        return fail("file_not_found", wanted);
    }
    let found: Vec<&FileRecord> = state.files.values().filter(visible).filter(|f| f.id.starts_with(wanted)).collect();
    match found.len() {
        0 => fail("file_not_found", wanted),
        1 => Ok(found[0]),
        _ => fail(
            "ambiguous_id",
            format!(
                "préfixe ambigu, candidats : {}",
                found.iter().take(5).map(|f| f.id.as_str()).collect::<Vec<_>>().join(", ")
            ),
        ),
    }
}

fn cursor_make(scope: &Value, offset: usize) -> String {
    base64::engine::general_purpose::STANDARD
        .encode(serde_json::to_string(&json!({ "scope": scope, "offset": offset })).unwrap_or_default())
}

fn cursor_read(cursor: &str, scope: &Value) -> Option<usize> {
    let raw = base64::engine::general_purpose::STANDARD.decode(cursor).ok()?;
    let value: Value = serde_json::from_slice(&raw).ok()?;
    if value.get("scope") != Some(scope) {
        return None;
    }
    value.get("offset")?.as_u64().map(|v| v as usize)
}

pub fn call(app: &App, auth: &KeyAuth, name: &str, args: &Value) -> Option<Result<Value, Fail>> {
    if !knows(name) {
        return None;
    }
    Some(run(app, auth, name, args))
}

fn run(app: &App, auth: &KeyAuth, name: &str, args: &Value) -> Result<Value, Fail> {
    let mut store = app.memory(&auth.account).ok_or(("store_unavailable", "magasin occupé".to_string()))?;
    let internal = |e: arcula_core::Error| ("internal_error", e.to_string());
    let state = store.state().map_err(internal)?;
    let account = auth.account.clone();
    let text = |field: &str| args.get(field).and_then(Value::as_str);
    let flag = |field: &str| args.get(field).and_then(Value::as_bool).unwrap_or(false);

    match name {
        "file_put" => {
            let space = text("space").filter(|v| !v.trim().is_empty()).ok_or(("invalid_argument", "paramètre « space » manquant".to_string()))?;
            let file_name = text("name").ok_or(("invalid_argument", "paramètre « name » manquant".to_string()))?;
            let encoded = text("base64").ok_or(("invalid_argument", "paramètre « base64 » manquant".to_string()))?;
            if !auth.writes_space(space) {
                return fail("space_not_allowed", format!("espace « {space} » (écriture)"));
            }
            if !state.spaces.contains_key(&(account.clone(), space.to_string())) || state.is_retired(&account, space) {
                return fail("space_not_found", format!("espace « {space} »"));
            }
            validate_name(file_name)?;
            let (replace, as_new, if_absent) = (flag("replace"), flag("as_new"), flag("if_absent"));
            if replace && as_new {
                return fail("invalid_argument", "replace et as_new s'excluent");
            }
            let bytes = base64::engine::general_purpose::STANDARD
                .decode(encoded)
                .map_err(|_| ("invalid_argument", "base64 invalide".to_string()))?;
            if bytes.len() as u64 > MAX_FILE_SIZE {
                return fail("file_too_large", format!("{} octets, au plus {MAX_FILE_SIZE}", bytes.len()));
            }
            let sha = format!("{:x}", Sha256::digest(&bytes));
            let existing_active: Vec<&FileRecord> = state
                .files
                .values()
                .filter(|f| f.account == account && f.space == space && f.name == file_name && f.status == FileStatus::Active)
                .collect();
            if if_absent {
                if let Some(same) = existing_active.iter().find(|f| f.sha256 == sha) {
                    return Ok(info(same));
                }
            }
            let (stored_bytes, stored_files) = state
                .files
                .values()
                .filter(|f| f.account == account && f.status != FileStatus::Retired)
                .fold((0u64, 0usize), |(b, n), f| (b + f.size, n + 1));
            if stored_bytes + bytes.len() as u64 > MAX_TOTAL_BYTES || stored_files + 1 > MAX_FILES {
                return fail("storage_quota_exceeded", "quota de stockage atteint");
            }
            let replaces = if replace {
                existing_active.iter().max_by_key(|f| f.seq).map(|f| f.id.clone())
            } else {
                None
            };
            let dir = blobs_dir(app, &account)?;
            write_blob(&dir, &sha, &bytes)?;
            let id = uuid::Uuid::new_v4().simple().to_string();
            let mime = text("mime").unwrap_or("application/octet-stream");
            let now = arcula_core::now();
            let mut payload = json!({
                "id": id, "name": file_name, "mime": mime, "size": bytes.len(), "sha256": sha,
            });
            if let Some(note) = text("note") {
                payload["note"] = json!(note);
            }
            if let Some(old) = &replaces {
                payload["replaces"] = json!(old);
            }
            store
                .append_batch(vec![NewEvent {
                    account: account.clone(),
                    space: space.to_string(),
                    kind: EventKind::FileStored,
                    at: now,
                    actor: "mcp".to_string(),
                    payload,
                }])
                .map_err(internal)?;
            let fresh = store.state().map_err(internal)?;
            if replaces.is_some() {
                free_dropped(&dir, &fresh, &account, space, file_name);
            }
            let file = fresh
                .files
                .get(&(account.clone(), space.to_string(), id))
                .ok_or(("internal_error", "fichier absent après écriture".to_string()))?;
            let mut result = info(file);
            if let Some(old) = replaces {
                result["replaces"] = json!(old);
            }
            Ok(result)
        }
        "file_get" => {
            let file = resolve(&state, auth, text("id").unwrap_or(""), false)?;
            if file.size > DOWNLOAD_LIMIT {
                return fail("file_too_large", format!("{} octets, file_get renvoie 8 000 000 octets au plus", file.size));
            }
            let bytes = read_blob(app, &account, &file.sha256)?;
            if bytes.len() as u64 != file.size {
                return fail("internal_error", "taille du contenu différente de la fiche");
            }
            let mut result = info(file);
            result["base64"] = json!(base64::engine::general_purpose::STANDARD.encode(bytes));
            Ok(result)
        }
        "file_list" => {
            let wanted = text("space");
            if let Some(space) = wanted {
                if !auth.allows_space(space) {
                    return fail("space_not_allowed", format!("espace « {space} »"));
                }
            }
            let limit = args.get("limit").and_then(Value::as_u64).map(|v| v as usize).unwrap_or(DEFAULT_LIMIT);
            if !(1..=200).contains(&limit) {
                return fail("invalid_argument", "limit de 1 à 200");
            }
            let scope = json!({ "space": wanted });
            let offset = match text("cursor") {
                Some(cursor) => cursor_read(cursor, &scope).ok_or(("invalid_cursor", "curseur invalide".to_string()))?,
                None => 0,
            };
            let mut files: Vec<&FileRecord> = state
                .files
                .values()
                .filter(|f| {
                    f.account == account
                        && f.status == FileStatus::Active
                        && auth.allows_space(&f.space)
                        && !state.is_retired(&account, &f.space)
                        && wanted.is_none_or(|s| s == f.space)
                })
                .collect();
            files.sort_by_key(|f| std::cmp::Reverse((f.created_at, f.seq)));
            let page: Vec<&FileRecord> = files.iter().skip(offset).take(limit).copied().collect();
            let mut used = 400;
            let mut keep = 0;
            for file in &page {
                let size = info(file).to_string().len() + 1;
                if keep > 0 && used + size > RESPONSE_CAP {
                    break;
                }
                used += size;
                keep += 1;
            }
            let next = if offset + keep < files.len() { Some(cursor_make(&scope, offset + keep)) } else { None };
            Ok(json!({ "items": page[..keep].iter().map(|f| info(f)).collect::<Vec<_>>(), "next_cursor": next }))
        }
        "file_retire" => {
            let reason = text("reason").filter(|r| !r.trim().is_empty()).ok_or(("invalid_argument", "paramètre « reason » manquant".to_string()))?;
            let file = resolve(&state, auth, text("id").unwrap_or(""), false)?;
            if !auth.writes_space(&file.space) {
                return fail("space_not_allowed", format!("espace « {} » (écriture)", file.space));
            }
            let (space, id) = (file.space.clone(), file.id.clone());
            store
                .append_batch(vec![NewEvent {
                    account: account.clone(),
                    space: space.clone(),
                    kind: EventKind::FileRetired,
                    at: arcula_core::now(),
                    actor: "mcp".to_string(),
                    payload: json!({ "id": id, "reason": reason }),
                }])
                .map_err(internal)?;
            let fresh = store.state().map_err(internal)?;
            let file = fresh.files.get(&(account, space, id)).ok_or(("internal_error", "fichier absent".to_string()))?;
            Ok(info(file))
        }
        _ => fail("unknown_tool", name),
    }
}

/// Stores a content under its hash in `dir` (used by the synchronisation).
pub fn store_blob(dir: &std::path::Path, sha: &str, bytes: &[u8]) -> Result<(), String> {
    if !valid_sha(sha) {
        return Err("empreinte invalide".to_string());
    }
    write_blob(dir, sha, bytes).map_err(|(_, detail)| detail)
}
