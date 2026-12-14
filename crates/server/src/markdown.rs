// SPDX-License-Identifier: AGPL-3.0-only
//! Markdown folder storage: the journal stays the only truth, the files are
//! copies. A file written by hand is read back and appended as a normal memory
//! event, so a note edited in Obsidian, a synced OneDrive folder or a text
//! editor goes through the same history as an edit from the site.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use arcula_core::{Error, EventKind, NotePayload, NoteStatus};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

use crate::App;

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct Report {
    pub at: i64,
    pub files: usize,
    pub written: usize,
    pub created: usize,
    pub updated: usize,
    pub skipped: usize,
    pub error: Option<String>,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
struct Manifest {
    /// Relative path -> hash of the content this server last wrote there.
    files: BTreeMap<String, String>,
}

fn hash(bytes: &[u8]) -> String {
    let mut digest = Sha256::new();
    digest.update(bytes);
    digest
        .finalize()
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect()
}

fn safe_component(value: &str) -> String {
    let mut out: String = value
        .chars()
        .map(|character| {
            if character.is_ascii_alphanumeric() || " ._-".contains(character) {
                character
            } else {
                '_'
            }
        })
        .collect();
    out = out.trim().trim_matches('.').to_string();
    if out.is_empty() {
        out = "espace".to_string();
    }
    out
}

fn manifest_path(app: &App, account: &str) -> PathBuf {
    app.accounts_dir
        .join(account)
        .join("markdown-manifest.json")
}

fn load_manifest(app: &App, account: &str) -> Manifest {
    std::fs::read_to_string(manifest_path(app, account))
        .ok()
        .and_then(|text| serde_json::from_str(&text).ok())
        .unwrap_or_default()
}

fn save_manifest(app: &App, account: &str, manifest: &Manifest) {
    if let Some(parent) = manifest_path(app, account).parent() {
        let _ = std::fs::create_dir_all(parent);
    }
    if let Ok(text) = serde_json::to_string_pretty(manifest) {
        let _ = std::fs::write(manifest_path(app, account), text);
    }
}

fn quote(value: &str) -> String {
    serde_json::to_string(value).unwrap_or_else(|_| "\"\"".to_string())
}

fn render(note: &arcula_core::state::Note) -> String {
    let tags: Vec<String> = note.tags.iter().map(|tag| quote(tag)).collect();
    let status = match note.status {
        arcula_core::NoteStatus::Active => "active",
        arcula_core::NoteStatus::Replaced => "replaced",
        arcula_core::NoteStatus::Retracted => "retracted",
        arcula_core::NoteStatus::Confirmed => "confirmed",
    };
    format!(
        "---\nid: {}\nspace: {}\ntitle: {}\ntags: [{}]\nstatus: {}\npinned: {}\ncreated: {}\nupdated: {}\nsource: {}\n---\n\n{}\n",
        note.id,
        note.space,
        quote(&note.title),
        tags.join(", "),
        status,
        note.pinned,
        note.created_at,
        note.updated_at,
        note.source.as_deref().map(quote).unwrap_or_else(|| "null".to_string()),
        note.body
    )
}

struct Parsed {
    id: Option<String>,
    title: Option<String>,
    tags: Vec<String>,
    pinned: bool,
    source: Option<String>,
    body: String,
}

fn unquote(value: &str) -> String {
    let value = value.trim();
    if let Ok(text) = serde_json::from_str::<String>(value) {
        return text;
    }
    value.trim_matches('"').trim_matches('\'').to_string()
}

fn parse_tags(raw: &str) -> Vec<String> {
    let raw = raw.trim().trim_start_matches('[').trim_end_matches(']');
    raw.split(',')
        .map(unquote)
        .filter(|tag| !tag.is_empty())
        .collect()
}

/// Read a note file written by Arcula or by hand. A file without frontmatter
/// is accepted: its first non-empty line becomes the title.
fn parse(text: &str) -> Parsed {
    if let Some(rest) = text.strip_prefix("---\n") {
        if let Some((head, body)) = rest.split_once("\n---") {
            let mut parsed = Parsed {
                id: None,
                title: None,
                tags: Vec::new(),
                pinned: false,
                source: None,
                body: body.trim_start_matches('\n').trim_end().to_string(),
            };
            for line in head.lines() {
                let Some((key, raw)) = line.split_once(':') else {
                    continue;
                };
                match key.trim() {
                    "id" => parsed.id = Some(unquote(raw)),
                    "title" => parsed.title = Some(unquote(raw)),
                    "tags" => parsed.tags = parse_tags(raw),
                    "pinned" => parsed.pinned = raw.trim() == "true",
                    "source" => {
                        if raw.trim() != "null" {
                            parsed.source = Some(unquote(raw));
                        }
                    }
                    _ => {}
                }
            }
            return parsed;
        }
    }
    let body = text.trim_end().to_string();
    Parsed {
        id: None,
        title: body
            .lines()
            .map(str::trim)
            .find(|line| !line.is_empty())
            .map(|line| line.trim_start_matches('#').trim().chars().take(80).collect()),
        tags: Vec::new(),
        pinned: false,
        source: None,
        body,
    }
}

fn walk(dir: &Path, out: &mut Vec<PathBuf>) {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return;
    };
    for entry in entries.flatten() {
        let path = entry.path();
        let name = path.file_name().and_then(|value| value.to_str()).unwrap_or("");
        if name.starts_with('.') {
            continue;
        }
        if path.is_dir() {
            walk(&path, out);
        } else if path.extension().and_then(|ext| ext.to_str()) == Some("md") {
            out.push(path);
        }
    }
}

/// One pass: read hand edits back into the journal, then write every note out.
pub fn sync(app: &App, account: &str, root: &Path) -> Report {
    let mut report = Report {
        at: arcula_core::now(),
        ..Default::default()
    };
    if !root.is_dir() {
        report.error = Some("Le dossier n'existe pas ou n'est pas accessible.".to_string());
        return report;
    }
    let mut manifest = load_manifest(app, account);
    let mut files = Vec::new();
    walk(root, &mut files);

    // 1. Files changed by someone else become events.
    let mut pending = Vec::new();
    for path in &files {
        let Ok(relative) = path.strip_prefix(root) else {
            continue;
        };
        let relative = relative.to_string_lossy().replace('\\', "/");
        let Ok(bytes) = std::fs::read(path) else {
            continue;
        };
        let current = hash(&bytes);
        if manifest.files.get(&relative) == Some(&current) {
            continue;
        }
        let Ok(text) = String::from_utf8(bytes) else {
            report.skipped += 1;
            continue;
        };
        let parsed = parse(&text);
        let space = relative
            .split('/')
            .next()
            .filter(|part| part.ends_with(".md") == false)
            .map(safe_component);
        pending.push((parsed, space));
    }

    if !pending.is_empty() {
        if let Some(mut store) = app.memory(account) {
            let state = match store.state() {
                Ok(state) => state,
                Err(_) => {
                    report.error = Some("Mémoire illisible.".to_string());
                    return report;
                }
            };
            let known_spaces: Vec<String> = state
                .spaces
                .keys()
                .filter(|(owner, _)| owner == account)
                .map(|(_, space)| space.clone())
                .collect();
            for (parsed, folder) in pending {
                let existing = parsed.id.as_deref().and_then(|id| {
                    state
                        .notes
                        .iter()
                        .find(|((owner, _, note_id), _)| owner == account && note_id == id)
                        .map(|(_, note)| note)
                });
                let space = existing
                    .map(|note| note.space.clone())
                    .or_else(|| folder.filter(|folder| known_spaces.contains(folder)))
                    .unwrap_or_else(|| "inbox".to_string());
                let body = parsed.body;
                let title = parsed
                    .title
                    .unwrap_or_else(|| "Sans titre".to_string());
                if let Some(note) = existing {
                    if !matches!(note.status, NoteStatus::Active | NoteStatus::Confirmed) {
                        report.skipped += 1;
                        continue;
                    }
                    if note.title == title && note.body == body && note.tags == parsed.tags {
                        continue;
                    }
                    let payload = NotePayload {
                        note_id: Some(note.id.clone()),
                        title,
                        body,
                        tags: parsed.tags,
                        links: note.links.clone(),
                        source: Some("fichier".to_string()),
                        pinned: parsed.pinned,
                        replaces: note.replaces.clone(),
                    };
                    // Recheck under the write lock: the note may have been retired
                    // or replaced after the folder scan.
                    match store.update_note_checked(
                        account,
                        &note.space,
                        &note.id,
                        "file",
                        report.at,
                        EventKind::NoteUpdated,
                        &payload,
                        true,
                    ) {
                        Ok(_) => report.updated += 1,
                        Err(Error::Update(_)) => report.skipped += 1,
                        Err(error) => {
                            report.error = Some(error.to_string());
                            return report;
                        }
                    }
                } else {
                    if !known_spaces.contains(&space) {
                        let _ = store.append(
                            account,
                            &space,
                            EventKind::SpaceCreated,
                            "file",
                            serde_json::json!({}),
                        );
                    }
                    let payload = NotePayload {
                        note_id: parsed.id,
                        title,
                        body,
                        tags: parsed.tags,
                        links: Vec::new(),
                        source: parsed.source.or_else(|| Some("fichier".to_string())),
                        pinned: parsed.pinned,
                        replaces: None,
                    };
                    let _ = store.append(
                        account,
                        &space,
                        EventKind::NoteCreated,
                        "file",
                        serde_json::to_value(payload).unwrap_or_default(),
                    );
                    report.created += 1;
                }
            }
        }
    }

    // 2. Write every current note out; never delete a file.
    let Some(store) = app.memory(account) else {
        report.error = Some("Mémoire verrouillée ou indisponible.".to_string());
        return report;
    };
    let state = match store.state() {
        Ok(state) => state,
        Err(_) => {
            report.error = Some("Mémoire illisible.".to_string());
            return report;
        }
    };
    for ((owner, _, _), note) in state.notes.iter().filter(|((owner, _, _), _)| owner == account) {
        let relative = format!("{}/{}.md", safe_component(&note.space), note.id);
        let path = root.join(&relative);
        let content = render(note);
        let expected = hash(content.as_bytes());
        let unchanged = std::fs::read(&path)
            .map(|bytes| hash(&bytes) == expected)
            .unwrap_or(false);
        if !unchanged {
            if let Some(parent) = path.parent() {
                let _ = std::fs::create_dir_all(parent);
            }
            if std::fs::write(&path, &content).is_ok() {
                report.written += 1;
            }
        }
        manifest.files.insert(relative, expected);
        report.files += 1;
    }
    save_manifest(app, account, &manifest);
    report
}

fn setting(app: &App, key: &str) -> Option<String> {
    app.store
        .lock()
        .ok()
        .and_then(|store| store.setting(key).ok().flatten())
}

/// Called by the background ticker. Runs only for the owner, only when active,
/// and at most once every 60 seconds.
pub fn tick(app: &App) {
    if setting(app, "markdown_active").as_deref() != Some("1") {
        return;
    }
    let Some(root) = setting(app, "markdown_dir").filter(|value| !value.trim().is_empty()) else {
        return;
    };
    let now = arcula_core::now();
    let last = setting(app, "markdown_last_sync")
        .and_then(|value| value.parse::<i64>().ok())
        .unwrap_or(0);
    if now - last < 55 {
        return;
    }
    let Some(account) = app
        .store
        .lock()
        .ok()
        .and_then(|store| store.owner().ok().flatten())
    else {
        return;
    };
    let report = sync(app, &account, Path::new(&root));
    if let Ok(store) = app.store.lock() {
        let _ = store.set_setting("markdown_last_sync", &now.to_string());
        if let Ok(text) = serde_json::to_string(&report) {
            let _ = store.set_setting("markdown_last_report", &text);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use arcula_core::Store;
    use serde_json::json;

    #[test]
    fn changed_markdown_does_not_restore_a_retracted_note() {
        let data = tempfile::tempdir().unwrap();
        let db_path = data.path().join("arcula.db");
        let store = Store::open(&db_path).unwrap();
        store.create_account("sample", None).unwrap();
        let app = crate::app_at(store, false, db_path);
        let mut memory = app.memory("sample").unwrap();
        memory
            .append(
                "sample",
                "inbox",
                EventKind::NoteCreated,
                "test",
                json!({"note_id": "sample-note", "title": "Sample", "body": "Original"}),
            )
            .unwrap();

        let folder = tempfile::tempdir().unwrap();
        assert_eq!(sync(&app, "sample", folder.path()).written, 1);
        let file = folder.path().join("inbox/sample-note.md");
        let original = std::fs::read_to_string(&file).unwrap();

        memory
            .append(
                "sample",
                "inbox",
                EventKind::NoteRetracted,
                "test",
                json!({"note_id": "sample-note"}),
            )
            .unwrap();
        std::fs::write(&file, original.replace("Original", "Offline change")).unwrap();

        let report = sync(&app, "sample", folder.path());
        let state = memory.state().unwrap();
        let note = state.note("sample", "inbox", "sample-note").unwrap();
        assert_eq!(note.status, NoteStatus::Retracted);
        assert_eq!(note.body, "Original");
        assert_eq!(report.updated, 0);
        assert!(std::fs::read_to_string(&file).unwrap().contains("status: retracted"));
    }
}
