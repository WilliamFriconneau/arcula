// SPDX-License-Identifier: AGPL-3.0-only
use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

use arcula_core::{BaseColumn, EventKind, NewEvent, NotePayload, Store};
use serde::Deserialize;
use serde_json::{json, Value};

#[derive(Clone, Default, serde::Serialize)]
pub struct ImportProgress {
    pub running: bool,
    pub finished: bool,
    pub error: Option<String>,
    pub spaces_total: usize,
    pub spaces_done: usize,
    pub notes: usize,
    pub bases: usize,
    pub dashboards: usize,
    pub current: String,
    pub per_space: Vec<(String, usize)>,
}

#[derive(Deserialize)]
struct SpaceMeta {
    name: String,
    #[serde(default)]
    label: Option<String>,
    #[serde(default)]
    parent: Option<String>,
}

#[derive(Deserialize)]
struct AliasMeta {
    name: String,
    id: String,
}

/// Import into a temporary database, then swap it in atomically. On any
/// failure the current database is untouched; a backup of it is kept.
pub fn run_replace(
    export: PathBuf,
    db: PathBuf,
    account: String,
    progress: Arc<Mutex<ImportProgress>>,
) {
    let temp = db.with_extension("import.tmp");
    let _ = std::fs::remove_file(&temp);
    let result = import_inner(&export, &temp, &account, &progress);
    let mut state = match progress.lock() {
        Ok(state) => state,
        Err(_) => return,
    };
    state.running = false;
    state.finished = true;
    if let Err(error) = result {
        let _ = std::fs::remove_file(&temp);
        state.error = Some(error);
        return;
    }
    let backup = db.with_extension(format!(
        "backup-{}",
        arcula_core::now()
    ));
    if std::fs::rename(&db, &backup).is_err() || std::fs::rename(&temp, &db).is_err() {
        state.error = Some("bascule impossible, la base actuelle est conservée".to_string());
        let _ = std::fs::rename(&backup, &db);
        return;
    }
}

pub fn run(export: PathBuf, db: PathBuf, account: String, progress: Arc<Mutex<ImportProgress>>) {
    let result = import_inner(&export, &db, &account, &progress);
    if let Ok(mut state) = progress.lock() {
        state.running = false;
        state.finished = true;
        if let Err(error) = result {
            state.error = Some(error);
        }
    }
}

fn import_inner(
    export: &Path,
    db: &Path,
    account: &str,
    progress: &Arc<Mutex<ImportProgress>>,
) -> std::result::Result<(), String> {
    let mut store = Store::open(db).map_err(|error| error.to_string())?;
    let mut total_notes = 0usize;

    let spaces: Vec<SpaceMeta> = read_json(&export.join("_spaces.json")).unwrap_or_default();
    let aliases: Vec<AliasMeta> = read_json(&export.join("_aliases.json")).unwrap_or_default();

    if let Ok(mut state) = progress.lock() {
        state.spaces_total = spaces.len();
        state.running = true;
    }

    if let Ok(mut state) = progress.lock() {
        state.current = "alias".to_string();
    }
    let mut alias_batch = Vec::new();
    for alias in aliases {
        alias_batch.push(NewEvent {
            account: account.to_string(),
            space: "_instance".to_string(),
            kind: EventKind::AliasDefined,
            at: arcula_core::now(),
            actor: "import".to_string(),
            payload: json!({ "name": alias.name, "id": alias.id }),
        });
    }
    if !alias_batch.is_empty() {
        store.append_batch(alias_batch).map_err(|e| e.to_string())?;
    }

    for (index, meta) in spaces.iter().enumerate() {
        let space_dir = export.join(&meta.name);
        if !space_dir.is_dir() {
            continue;
        }
        if let Ok(mut state) = progress.lock() {
            state.current = meta.name.clone();
        }

        let mut batch = Vec::new();
        let mut history_ids: std::collections::BTreeSet<String> = std::collections::BTreeSet::new();
        batch.push(NewEvent {
            account: account.to_string(),
            space: meta.name.clone(),
            kind: EventKind::SpaceLabeled,
            at: arcula_core::now(),
            actor: "import".to_string(),
            payload: json!({ "label": meta.label, "parent": meta.parent }),
        });

        // Notes, current versions and history, rebuilt in creation order.
        let mut versions: BTreeMap<String, Vec<(i64, NotePayload)>> = BTreeMap::new();
        collect_notes(&space_dir, &mut versions, true);
        // Earlier versions kept by the source (superseded or retired notes): they are
        // imported for history, then retracted so that only current notes stay active.
        let mut earlier: BTreeMap<String, Vec<(i64, NotePayload)>> = BTreeMap::new();
        collect_notes(&space_dir.join("_history"), &mut earlier, false);
        for (id, items) in earlier {
            if !versions.contains_key(&id) {
                let retracted: Vec<(i64, NotePayload)> = items
                    .into_iter()
                    .map(|(at, mut payload)| {
                        payload.pinned = false;
                        (at, payload)
                    })
                    .collect();
                history_ids.insert(id.clone());
                versions.insert(id, retracted);
            }
        }
        // An earlier version replaced by a note of this space becomes "replaced" by the
        // journal itself; the others (retired in the source) are retracted below.
        let replaced_here: std::collections::BTreeSet<String> = versions
            .values()
            .flat_map(|items| items.iter().filter_map(|(_, payload)| payload.replaces.clone()))
            .collect();
        let mut space_notes = 0usize;
        for (id, mut items) in versions {
            if items.is_empty() {
                continue;
            }
            items.sort_by_key(|(at, _)| *at);
            let mut first = true;
            let last_at = items.last().map(|(at, _)| *at).unwrap_or(0);
            for (at, payload) in items {
                batch.push(NewEvent {
                    account: account.to_string(),
                    space: meta.name.clone(),
                    kind: if first {
                        EventKind::NoteCreated
                    } else {
                        EventKind::NoteUpdated
                    },
                    at,
                    actor: "import".to_string(),
                    payload: serde_json::to_value(payload).map_err(|e| e.to_string())?,
                });
                first = false;
            }
            if history_ids.contains(&id) && !replaced_here.contains(&id) {
                batch.push(NewEvent {
                    account: account.to_string(),
                    space: meta.name.clone(),
                    kind: EventKind::NoteRetracted,
                    at: last_at,
                    actor: "import".to_string(),
                    payload: serde_json::to_value(NotePayload {
                        note_id: Some(id.clone()),
                        ..Default::default()
                    })
                    .map_err(|e| e.to_string())?,
                });
            }
            space_notes += 1;
        }

        // Bases: definition plus CSV rows.
        let bases_dir = space_dir.join("_bases");
        let mut space_bases = 0usize;
        if let Ok(entries) = fs::read_dir(&bases_dir) {
            for entry in entries.flatten() {
                let path = entry.path();
                if path.extension().and_then(|e| e.to_str()) != Some("md") {
                    continue;
                }
                if let Some(payload) = read_base(&space_dir, &path) {
                    batch.push(NewEvent {
                        account: account.to_string(),
                        space: meta.name.clone(),
                        kind: EventKind::BaseImported,
                        at: arcula_core::now(),
                        actor: "import".to_string(),
                        payload,
                    });
                    space_bases += 1;
                }
            }
        }

        // Dashboards stored under _files/<id>/*.dashboard.json.
        let mut space_dashboards = 0usize;
        let files_dir = space_dir.join("_files");
        if let Ok(entries) = fs::read_dir(&files_dir) {
            for entry in entries.flatten() {
                let dir = entry.path();
                if !dir.is_dir() {
                    continue;
                }
                let id = match dir.file_name().and_then(|n| n.to_str()) {
                    Some(id) => id.to_string(),
                    None => continue,
                };
                if let Ok(files) = fs::read_dir(&dir) {
                    for file in files.flatten() {
                        let path = file.path();
                        if !path.to_string_lossy().ends_with(".dashboard.json") {
                            continue;
                        }
                        if let Some(definition) = read_json::<Value>(&path) {
                            let title = definition
                                .get("title")
                                .and_then(Value::as_str)
                                .unwrap_or("Tableau de bord")
                                .to_string();
                            batch.push(NewEvent {
                                account: account.to_string(),
                                space: meta.name.clone(),
                                kind: EventKind::DashboardImported,
                                at: arcula_core::now(),
                                actor: "import".to_string(),
                                payload: json!({ "id": id, "title": title, "definition": definition }),
                            });
                            space_dashboards += 1;
                        }
                    }
                }
            }
        }

        store.append_batch(batch).map_err(|e| e.to_string())?;
        total_notes += space_notes;

        if let Ok(mut state) = progress.lock() {
            state.spaces_done = index + 1;
            state.notes += space_notes;
            state.bases += space_bases;
            state.dashboards += space_dashboards;
            state.per_space.push((meta.name.clone(), space_notes));
        }
    }

    if total_notes == 0 {
        return Err("export vide ou illisible, rien n'a été importé".to_string());
    }
    Ok(())
}

fn collect_notes(
    dir: &Path,
    versions: &mut BTreeMap<String, Vec<(i64, NotePayload)>>,
    recursive: bool,
) {
    let Ok(entries) = fs::read_dir(dir) else {
        return;
    };
    for entry in entries.flatten() {
        let path = entry.path();
        if path.is_dir() {
            if recursive
                && path
                    .file_name()
                    .and_then(|n| n.to_str())
                    .is_some_and(|name| name == "_bases" || name == "_files" || name == "_history")
            {
                continue;
            }
            if recursive {
                collect_notes(&path, versions, true);
            }
            continue;
        }
        if path.extension().and_then(|e| e.to_str()) != Some("md") {
            continue;
        }
        if let Some((id, at, payload)) = read_note(&path) {
            versions.entry(id).or_default().push((at, payload));
        }
    }
}

fn read_note(path: &Path) -> Option<(String, i64, NotePayload)> {
    let text = fs::read_to_string(path).ok()?;
    let rest = text.strip_prefix("---\n")?;
    let (head, body) = rest.split_once("\n---")?;
    let body = body.trim_start_matches('\n');

    let mut id = None;
    let mut tags = Vec::new();
    let mut author = None;
    let mut source = None;
    let mut created = None;
    let mut pinned = false;
    let mut replaces = None;
    let mut title_field = None;

    for line in head.lines() {
        let Some((key, raw)) = line.split_once(':') else {
            continue;
        };
        let key = key.trim();
        let raw = raw.trim();
        match key {
            "id" => id = Some(unquote(raw)),
            "title" => title_field = Some(unquote(raw)),
            "author" => author = Some(unquote(raw)),
            "source" => source = Some(unquote(raw)),
            "created" => created = raw.parse::<i64>().ok(),
            "pinned" => pinned = raw == "true",
            "replaces" => {
                if raw != "null" && !raw.is_empty() {
                    replaces = Some(unquote(raw));
                }
            }
            "tags" => tags = parse_tags(raw),
            _ => {}
        }
    }

    let id = id.or_else(|| {
        path.file_stem()
            .and_then(|stem| stem.to_str())
            .map(str::to_string)
    })?;
    let at = created.unwrap_or(0);
    let title = title_field.unwrap_or_else(|| first_line(body));
    let actor = author.unwrap_or_else(|| "import".to_string());

    Some((
        id.clone(),
        at,
        NotePayload {
            note_id: Some(id),
            title,
            body: body.trim_end().to_string(),
            tags,
            links: Vec::new(),
            source: Some(source.unwrap_or_else(|| format!("import ({actor})"))),
            pinned,
            replaces,
        },
    ))
}

fn first_line(body: &str) -> String {
    body.lines()
        .map(str::trim)
        .find(|line| !line.is_empty())
        .unwrap_or("Sans titre")
        .trim_start_matches('#')
        .trim()
        .chars()
        .take(80)
        .collect()
}

fn unquote(value: &str) -> String {
    value.trim_matches('"').trim_matches('\'').to_string()
}

fn parse_tags(raw: &str) -> Vec<String> {
    serde_json::from_str::<Vec<String>>(raw).unwrap_or_else(|_| {
        raw.trim_matches(['[', ']'])
            .split(',')
            .map(|tag| unquote(tag.trim()))
            .filter(|tag| !tag.is_empty())
            .collect()
    })
}

fn read_base(space_dir: &Path, path: &Path) -> Option<Value> {
    let text = fs::read_to_string(path).ok()?;
    let rest = text.strip_prefix("---\n")?;
    let (head, _) = rest.split_once("\n---")?;

    let mut id = None;
    let mut name = None;
    let mut columns = Vec::new();
    let mut created = 0i64;

    for line in head.lines() {
        let Some((key, raw)) = line.split_once(':') else {
            continue;
        };
        let key = key.trim();
        let raw = raw.trim();
        match key {
            "id" => id = Some(unquote(raw)),
            "name" => name = Some(unquote(raw)),
            "created" => created = raw.parse().unwrap_or(0),
            "columns" => {
                if let Ok(parsed) = serde_json::from_str::<Vec<BaseColumn>>(raw) {
                    columns = parsed;
                }
            }
            _ => {}
        }
    }

    let id = id.or_else(|| {
        path.file_stem()
            .and_then(|stem| stem.to_str())
            .map(str::to_string)
    })?;
    let name = name.unwrap_or_else(|| id.clone());
    let rows = read_base_rows(space_dir, &id, columns.len());

    Some(json!({
        "id": id,
        "name": name,
        "columns": columns,
        "rows": rows,
        "created_at": created,
    }))
}

fn read_base_rows(space_dir: &Path, id: &str, column_count: usize) -> Vec<Vec<String>> {
    let path = space_dir.join("_bases").join(format!("{id}.csv"));
    let Ok(mut reader) = csv::ReaderBuilder::new()
        .has_headers(true)
        .flexible(true)
        .from_path(&path)
    else {
        return Vec::new();
    };
    let mut rows = Vec::new();
    for record in reader.records().flatten() {
        let values: Vec<String> = record.iter().map(str::to_string).collect();
        // The export prefixes each row with its id and timestamp.
        let row = if values.len() >= column_count + 2 {
            values[2..2 + column_count].to_vec()
        } else {
            values
        };
        rows.push(row);
    }
    rows
}

fn read_json<T: serde::de::DeserializeOwned>(path: &Path) -> Option<T> {
    let text = fs::read_to_string(path).ok()?;
    serde_json::from_str(&text).ok()
}
