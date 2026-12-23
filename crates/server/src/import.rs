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
    if let Err(error) = keep_cards(&db, &temp) {
        let _ = std::fs::remove_file(&temp);
        state.error = Some(format!("cartes non recopiées, la base actuelle est conservée : {error}"));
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

/// The fresh import rebuilds the journal only: the task cards of the current database follow.
fn keep_cards(current: &Path, fresh: &Path) -> std::result::Result<(), String> {
    if !current.exists() {
        return Ok(());
    }
    Store::open(fresh)
        .and_then(|store| store.copy_cards_from(current))
        .map_err(|error| error.to_string())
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
                                payload: json!({ "id": id, "title": title, "definition": definition, "name": path.file_name().and_then(|n| n.to_str()) }),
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
    let (rows, row_ids, row_at) = read_base_rows(space_dir, &id, columns.len());

    let mut payload = json!({
        "id": id,
        "name": name,
        "columns": columns,
        "rows": rows,
        "created_at": created,
    });
    // The source ids and times of the rows are kept: the rows keep their identity here.
    if !row_ids.is_empty() {
        payload["row_ids"] = json!(row_ids);
        payload["row_at"] = json!(row_at);
    }
    Some(payload)
}

/// The rows of the CSV export, with the id and the time it gives each of them when it has
/// those two leading columns.
fn read_base_rows(space_dir: &Path, id: &str, column_count: usize) -> (Vec<Vec<String>>, Vec<String>, Vec<i64>) {
    let path = space_dir.join("_bases").join(format!("{id}.csv"));
    let Ok(mut reader) = csv::ReaderBuilder::new()
        .has_headers(true)
        .flexible(true)
        .from_path(&path)
    else {
        return (Vec::new(), Vec::new(), Vec::new());
    };
    let mut rows = Vec::new();
    let mut ids = Vec::new();
    let mut ats = Vec::new();
    for record in reader.records().flatten() {
        let values: Vec<String> = record.iter().map(str::to_string).collect();
        // The export prefixes each row with its id and timestamp.
        let row = if values.len() >= column_count + 2 {
            ids.push(values[0].clone());
            ats.push(values[1].parse::<i64>().unwrap_or(0));
            values[2..2 + column_count].to_vec()
        } else {
            values
        };
        rows.push(row);
    }
    // Ids are kept only when every row has one.
    if ids.len() != rows.len() {
        ids.clear();
        ats.clear();
    }
    (rows, ids, ats)
}

fn read_json<T: serde::de::DeserializeOwned>(path: &Path) -> Option<T> {
    let text = fs::read_to_string(path).ok()?;
    serde_json::from_str(&text).ok()
}

// ---------------------------------------------------------------------------
// Incremental one-way synchronisation (source export -> Scribe).
//
// Unlike `run` / `run_replace` this never swaps or deletes anything: it only
// appends events to the journal, by note id, for what is new or changed in the
// export. Notes, bases and spaces that exist only in Scribe are never touched,
// and an object last edited from Scribe itself (an actor other than
// import/sync) is reported as a conflict instead of being overwritten.
// ---------------------------------------------------------------------------

/// Actor written on every event of the synchronisation.
const SYNC_ACTOR: &str = "sync";

/// Actors whose writes mean "came from the source": safe to refresh from it.
fn imported_owned(actor: Option<&String>) -> bool {
    matches!(actor.map(String::as_str), None | Some("import") | Some(SYNC_ACTOR))
}

#[derive(Clone, Debug, Default, serde::Serialize)]
pub struct SyncReport {
    pub spaces_seen: usize,
    pub spaces_new: usize,
    pub spaces_relabeled: usize,
    pub notes_seen: usize,
    pub notes_created: usize,
    pub notes_updated: usize,
    pub notes_retracted: usize,
    pub notes_unchanged: usize,
    pub bases_new: usize,
    pub bases_updated: usize,
    pub rows_added: usize,
    pub rows_retired: usize,
    pub dashboards_new: usize,
    pub dashboards_updated: usize,
    pub aliases_new: usize,
    pub events_appended: usize,
    pub files_new: usize,
    pub files_retired: usize,
    pub files_missing_content: Vec<(String, String, String)>,
    pub conflicts: Vec<String>,
}

type Owners = std::collections::HashMap<(String, String), String>;

fn tags_equal(left: &[String], right: &[String]) -> bool {
    let mut a: Vec<&String> = left.iter().collect();
    let mut b: Vec<&String> = right.iter().collect();
    a.sort();
    b.sort();
    a == b
}

fn retract_payload(id: &str) -> std::result::Result<Value, String> {
    serde_json::to_value(NotePayload {
        note_id: Some(id.to_string()),
        ..Default::default()
    })
    .map_err(|e| e.to_string())
}

/// Synchronise one export folder into the account of `store`. With `dry_run`
/// the journal is not written; the report says what would be appended.
pub fn sync_incremental(
    store: &mut Store,
    export: &Path,
    account: &str,
    dry_run: bool,
) -> std::result::Result<SyncReport, String> {
    sync_incremental_with(store, export, account, dry_run, None)
}

/// Same, with the folder holding the file contents (`blobs`): files are then synchronised
/// too (record by id, content by hash). A file whose content is not in the export is listed
/// in `files_missing_content` so that the caller can fetch it and run again.
pub fn sync_incremental_with(
    store: &mut Store,
    export: &Path,
    account: &str,
    dry_run: bool,
    blobs: Option<&Path>,
) -> std::result::Result<SyncReport, String> {
    let spaces: Vec<SpaceMeta> = read_json(&export.join("_spaces.json"))
        .ok_or_else(|| "export illisible : _spaces.json absent ou invalide".to_string())?;
    if spaces.is_empty() {
        return Err("export vide : aucun espace, rien n'est synchronisé".to_string());
    }
    let aliases: Vec<AliasMeta> = read_json(&export.join("_aliases.json")).unwrap_or_default();

    let events = store.events().map_err(|e| e.to_string())?;
    let state = store.state().map_err(|e| e.to_string())?;
    // Last writer of each note, base, dashboard and space label.
    let mut note_owner: Owners = Owners::new();
    let mut base_owner: Owners = Owners::new();
    let mut dash_owner: Owners = Owners::new();
    let mut file_owner: Owners = Owners::new();
    let mut label_owner: std::collections::HashMap<String, String> = Default::default();
    for event in &events {
        if event.account != account {
            continue;
        }
        let id = event
            .payload
            .get("note_id")
            .or_else(|| event.payload.get("id"))
            .and_then(Value::as_str)
            .map(str::to_string);
        match event.kind {
            EventKind::NoteCreated
            | EventKind::NoteUpdated
            | EventKind::NoteRetracted
            | EventKind::NoteConfirmed => {
                if let Some(id) = id {
                    note_owner.insert((event.space.clone(), id), event.actor.clone());
                }
            }
            EventKind::BaseImported => {
                if let Some(id) = id {
                    base_owner.insert((event.space.clone(), id), event.actor.clone());
                }
            }
            EventKind::DashboardImported => {
                if let Some(id) = id {
                    dash_owner.insert((event.space.clone(), id), event.actor.clone());
                }
            }
            EventKind::FileStored | EventKind::FileRetired => {
                if let Some(id) = id {
                    file_owner.insert((event.space.clone(), id), event.actor.clone());
                }
            }
            EventKind::SpaceLabeled => {
                label_owner.insert(event.space.clone(), event.actor.clone());
            }
            _ => {}
        }
    }

    let mut report = SyncReport::default();
    let mut batch: Vec<NewEvent> = Vec::new();
    let new_event = |space: &str, kind: EventKind, at: i64, payload: Value| NewEvent {
        account: account.to_string(),
        space: space.to_string(),
        kind,
        at: if at > 0 { at } else { arcula_core::now() },
        actor: SYNC_ACTOR.to_string(),
        payload,
    };

    for alias in aliases {
        if let Some(existing) = state.aliases.get(&alias.name) {
            if existing != &alias.id {
                // An alias already set on the Scribe side is never overwritten.
                report.conflicts.push(format!(
                    "alias {} : Scribe le garde sur {}, la source le donne a {}",
                    alias.name, existing, alias.id
                ));
            }
            continue;
        }
        {
            report.aliases_new += 1;
            batch.push(new_event(
                "_instance",
                EventKind::AliasDefined,
                0,
                json!({ "name": alias.name, "id": alias.id }),
            ));
        }
    }

    for meta in &spaces {
        let space_dir = export.join(&meta.name);
        if !space_dir.is_dir() {
            continue;
        }
        report.spaces_seen += 1;
        let space_key = (account.to_string(), meta.name.clone());
        let existing_space = state.spaces.get(&space_key);
        let retired = state.retired_spaces.contains(&space_key);
        match existing_space {
            None => {
                report.spaces_new += 1;
                batch.push(new_event(
                    &meta.name,
                    EventKind::SpaceLabeled,
                    0,
                    json!({ "label": meta.label, "parent": meta.parent }),
                ));
            }
            Some(space)
                if (space.label != meta.label || space.parent != meta.parent)
                    && !retired
                    && imported_owned(label_owner.get(&meta.name)) =>
            {
                report.spaces_relabeled += 1;
                batch.push(new_event(
                    &meta.name,
                    EventKind::SpaceLabeled,
                    0,
                    json!({ "label": meta.label, "parent": meta.parent }),
                ));
            }
            Some(_) => {}
        }

        let mut current: BTreeMap<String, Vec<(i64, NotePayload)>> = BTreeMap::new();
        collect_notes(&space_dir, &mut current, true);
        let mut earlier: BTreeMap<String, Vec<(i64, NotePayload)>> = BTreeMap::new();
        collect_notes(&space_dir.join("_history"), &mut earlier, false);
        let replaced_here: std::collections::BTreeSet<String> = current
            .values()
            .chain(earlier.values())
            .flat_map(|items| items.iter().filter_map(|(_, p)| p.replaces.clone()))
            .collect();

        for (id, mut items) in current {
            if items.is_empty() {
                continue;
            }
            report.notes_seen += 1;
            items.sort_by_key(|(at, _)| *at);
            let key = (account.to_string(), meta.name.clone(), id.clone());
            let owner_key = (meta.name.clone(), id.clone());
            match state.notes.get(&key) {
                None => {
                    // New note: its versions in creation order.
                    let mut first = true;
                    for (at, payload) in items {
                        batch.push(new_event(
                            &meta.name,
                            if first { EventKind::NoteCreated } else { EventKind::NoteUpdated },
                            at,
                            serde_json::to_value(payload).map_err(|e| e.to_string())?,
                        ));
                        first = false;
                    }
                    report.notes_created += 1;
                }
                Some(note) => {
                    let (at, latest) = items.pop().expect("non-empty");
                    let same = note.title == latest.title
                        && note.body == latest.body
                        && tags_equal(&note.tags, &latest.tags)
                        && note.pinned == latest.pinned
                        && note.replaces == latest.replaces
                        && note.status != arcula_core::NoteStatus::Retracted;
                    if same {
                        report.notes_unchanged += 1;
                    } else if !imported_owned(note_owner.get(&owner_key)) {
                        report.conflicts.push(format!(
                            "note {}/{} modifiée dans Scribe, non écrasée",
                            meta.name, id
                        ));
                    } else {
                        let mut payload = latest;
                        payload.links = note.links.clone();
                        batch.push(new_event(
                            &meta.name,
                            EventKind::NoteUpdated,
                            at.max(note.updated_at),
                            serde_json::to_value(payload).map_err(|e| e.to_string())?,
                        ));
                        report.notes_updated += 1;
                    }
                }
            }
        }

        // Notes the source no longer holds as current: retired or replaced there.
        // Only ids named in _history are considered; a Scribe-only note is
        // never in that list and is therefore left alone.
        for (id, items) in earlier {
            let key = (account.to_string(), meta.name.clone(), id.clone());
            match state.notes.get(&key) {
                None => {
                    // Never seen here: import for history, retract unless replaced.
                    let mut items: Vec<(i64, NotePayload)> = items
                        .into_iter()
                        .map(|(at, mut payload)| {
                            payload.pinned = false;
                            (at, payload)
                        })
                        .collect();
                    if items.is_empty() {
                        continue;
                    }
                    items.sort_by_key(|(at, _)| *at);
                    let last_at = items.last().map(|(at, _)| *at).unwrap_or(0);
                    let mut first = true;
                    for (at, payload) in items {
                        batch.push(new_event(
                            &meta.name,
                            if first { EventKind::NoteCreated } else { EventKind::NoteUpdated },
                            at,
                            serde_json::to_value(payload).map_err(|e| e.to_string())?,
                        ));
                        first = false;
                    }
                    if !replaced_here.contains(&id) {
                        batch.push(new_event(
                            &meta.name,
                            EventKind::NoteRetracted,
                            last_at,
                            retract_payload(&id)?,
                        ));
                        report.notes_retracted += 1;
                    }
                    report.notes_created += 1;
                }
                Some(note) => {
                    let live = matches!(
                        note.status,
                        arcula_core::NoteStatus::Active | arcula_core::NoteStatus::Confirmed
                    );
                    if live && !replaced_here.contains(&id) {
                        if imported_owned(note_owner.get(&(meta.name.clone(), id.clone()))) {
                            batch.push(new_event(
                                &meta.name,
                                EventKind::NoteRetracted,
                                0,
                                retract_payload(&id)?,
                            ));
                            report.notes_retracted += 1;
                        } else {
                            report.conflicts.push(format!(
                                "note {}/{} retirée dans la source mais modifiée dans Scribe, conservée",
                                meta.name, id
                            ));
                        }
                    }
                }
            }
        }

        // Bases: new, or rows/columns changed in the source.
        if let Ok(entries) = fs::read_dir(space_dir.join("_bases")) {
            let mut paths: Vec<PathBuf> = entries
                .flatten()
                .map(|e| e.path())
                .filter(|p| p.extension().and_then(|e| e.to_str()) == Some("md"))
                .collect();
            paths.sort();
            for path in paths {
                let Some(payload) = read_base(&space_dir, &path) else { continue };
                let id = payload.get("id").and_then(Value::as_str).unwrap_or("").to_string();
                let key = (account.to_string(), meta.name.clone(), id.clone());
                match state.bases.get(&key) {
                    None => {
                        report.bases_new += 1;
                        batch.push(new_event(&meta.name, EventKind::BaseImported, 0, payload));
                    }
                    Some(base) => {
                        let incoming: Option<arcula_core::Base> =
                            serde_json::from_value(payload.clone()).ok();
                        let Some(incoming) = incoming else { continue };
                        let source_ids: Vec<String> = payload
                            .get("row_ids")
                            .and_then(Value::as_array)
                            .map(|ids| ids.iter().filter_map(|v| v.as_str().map(str::to_string)).collect())
                            .unwrap_or_default();
                        let same_shape = incoming.name == base.name && incoming.columns == base.columns;
                        let active: Vec<&arcula_core::BaseRow> = base
                            .row_log
                            .iter()
                            .filter(|row| row.status == arcula_core::RowStatus::Active)
                            .collect();
                        if same_shape && !source_ids.is_empty() && source_ids.len() == incoming.rows.len() {
                            // Row by row, by id: new rows are added, rows gone from the source are
                            // retired (only those that came from the synchronisation or the import).
                            // Une ligne retirée dans Scribe (à la main, avec une raison) est définitive :
                            // on compte toutes les lignes connues, quel que soit leur état, pour ne
                            // jamais la ré-ajouter depuis la source (pierre tombale respectée).
                            let have: std::collections::BTreeSet<&str> =
                                base.row_log.iter().map(|r| r.id.as_str()).collect();
                            let wanted: std::collections::BTreeSet<&str> = source_ids.iter().map(String::as_str).collect();
                            let ats: Vec<i64> = payload
                                .get("row_at")
                                .and_then(Value::as_array)
                                .map(|a| a.iter().filter_map(Value::as_i64).collect())
                                .unwrap_or_default();
                            let mut added = Vec::new();
                            for (index, row_id) in source_ids.iter().enumerate() {
                                if have.contains(row_id.as_str()) {
                                    continue;
                                }
                                added.push(json!({
                                    "id": row_id,
                                    "values": arcula_core::typed_values(&incoming.columns, &incoming.rows[index]),
                                    "at": ats.get(index).copied().unwrap_or(0),
                                    "author": SYNC_ACTOR,
                                    "source": SYNC_ACTOR,
                                }));
                            }
                            let mut retired = 0usize;
                            for row in &active {
                                if wanted.contains(row.id.as_str()) {
                                    continue;
                                }
                                if matches!(row.author.as_str(), "import" | SYNC_ACTOR) {
                                    retired += 1;
                                    batch.push(new_event(
                                        &meta.name,
                                        EventKind::RowRetired,
                                        0,
                                        json!({ "base": id, "row": row.id, "reason": "retirée ou remplacée dans la source" }),
                                    ));
                                } else {
                                    report.conflicts.push(format!(
                                        "ligne {} de la base {}/{} écrite dans Scribe, conservée",
                                        row.id, meta.name, id
                                    ));
                                }
                            }
                            if !added.is_empty() {
                                report.rows_added += added.len();
                                for chunk in added.chunks(500) {
                                    batch.push(new_event(
                                        &meta.name,
                                        EventKind::RowsAdded,
                                        0,
                                        json!({ "base": id, "rows": chunk }),
                                    ));
                                }
                            }
                            report.rows_retired += retired;
                            if !added.is_empty() || retired > 0 {
                                report.bases_updated += 1;
                            }
                            continue;
                        }
                        // No ids on either side, or another shape: compare the values only.
                        let same = same_shape && incoming.rows == base.rows;
                        if same {
                            continue;
                        }
                        if !imported_owned(base_owner.get(&(meta.name.clone(), id.clone()))) {
                            report.conflicts.push(format!(
                                "base {}/{} modifiée dans Scribe, non écrasée",
                                meta.name, id
                            ));
                        } else {
                            report.bases_updated += 1;
                            batch.push(new_event(&meta.name, EventKind::BaseImported, 0, payload));
                        }
                    }
                }
            }
        }

        // Dashboards stored as _files/<id>/*.dashboard.json.
        if let Ok(entries) = fs::read_dir(space_dir.join("_files")) {
            let mut dirs: Vec<PathBuf> =
                entries.flatten().map(|e| e.path()).filter(|p| p.is_dir()).collect();
            dirs.sort();
            for dir in dirs {
                let Some(id) = dir.file_name().and_then(|n| n.to_str()).map(str::to_string) else {
                    continue;
                };
                let Ok(files) = fs::read_dir(&dir) else { continue };
                let mut files: Vec<PathBuf> = files.flatten().map(|f| f.path()).collect();
                files.sort();
                for path in files {
                    if !path.to_string_lossy().ends_with(".dashboard.json") {
                        continue;
                    }
                    let Some(definition) = read_json::<Value>(&path) else { continue };
                    let title = definition
                        .get("title")
                        .and_then(Value::as_str)
                        .unwrap_or("Tableau de bord")
                        .to_string();
                    let key = (account.to_string(), meta.name.clone(), id.clone());
                    let payload = json!({ "id": id, "title": title, "definition": definition, "name": path.file_name().and_then(|n| n.to_str()) });
                    match state.dashboards.get(&key) {
                        None => {
                            report.dashboards_new += 1;
                            batch.push(new_event(
                                &meta.name,
                                EventKind::DashboardImported,
                                0,
                                payload,
                            ));
                        }
                        Some(dash) if dash.definition == definition && dash.title == title => {}
                        Some(_) => {
                            if imported_owned(dash_owner.get(&(meta.name.clone(), id.clone()))) {
                                report.dashboards_updated += 1;
                                batch.push(new_event(
                                    &meta.name,
                                    EventKind::DashboardImported,
                                    0,
                                    payload,
                                ));
                            } else {
                                report.conflicts.push(format!(
                                    "tableau de bord {}/{} modifié dans Scribe, non écrasé",
                                    meta.name, id
                                ));
                            }
                        }
                    }
                }
            }
        }

        // Files: records by id, content by hash. Never removes content; a file gone from
        // the source is retired (soft) only if it came from the synchronisation itself.
        if let Some(blobs) = blobs {
            let files_dir = space_dir.join("_files");
            let mut seen: std::collections::BTreeSet<String> = Default::default();
            if let Ok(entries) = fs::read_dir(&files_dir) {
                let mut cards: Vec<PathBuf> = entries
                    .flatten()
                    .map(|e| e.path())
                    .filter(|p| p.extension().and_then(|e| e.to_str()) == Some("md"))
                    .collect();
                cards.sort();
                for card in cards {
                    let Some(card) = read_file_card(&card) else { continue };
                    seen.insert(card.id.clone());
                    let key = (account.to_string(), meta.name.clone(), card.id.clone());
                    if state.files.contains_key(&key) {
                        continue;
                    }
                    let content = files_dir.join(&card.id).join(&card.name);
                    let Ok(bytes) = fs::read(&content) else {
                        report.files_missing_content.push((meta.name.clone(), card.id.clone(), card.name.clone()));
                        continue;
                    };
                    use sha2::{Digest, Sha256};
                    let sha = format!("{:x}", Sha256::digest(&bytes));
                    if sha != card.sha256 {
                        report.conflicts.push(format!(
                            "fichier {}/{} : contenu différent de l'empreinte annoncée, ignoré",
                            meta.name, card.id
                        ));
                        continue;
                    }
                    if !dry_run {
                        crate::files::store_blob(blobs, &sha, &bytes)?;
                    }
                    let mut payload = json!({
                        "id": card.id, "name": card.name, "mime": card.mime,
                        "size": bytes.len(), "sha256": sha,
                    });
                    if let Some(note) = card.note {
                        payload["note"] = json!(note);
                    }
                    report.files_new += 1;
                    batch.push(new_event(&meta.name, EventKind::FileStored, card.created, payload));
                }
            }
            if !seen.is_empty() {
                for ((owner_account, owner_space, id), file) in state.files.iter() {
                    if owner_account == account
                        && owner_space == &meta.name
                        && file.status == arcula_core::FileStatus::Active
                        && !seen.contains(id)
                        && imported_owned(file_owner.get(&(meta.name.clone(), id.clone())))
                    {
                        report.files_retired += 1;
                        batch.push(new_event(
                            &meta.name,
                            EventKind::FileRetired,
                            0,
                            json!({ "id": id, "reason": "retiré ou remplacé dans la source" }),
                        ));
                    }
                }
            }
        }
    }

    if report.notes_seen == 0 {
        return Err("export sans aucune note : rien n'est synchronisé".to_string());
    }
    report.events_appended = batch.len();
    if !dry_run && !batch.is_empty() {
        store.append_batch(batch).map_err(|e| e.to_string())?;
    }
    Ok(report)
}

/// Removes exactly one pair of surrounding double quotes (a JSON string when it parses), so a
/// name that itself starts or ends with an apostrophe or a quote is kept whole.
fn unquote_exact(value: &str) -> String {
    if value.len() >= 2 && value.starts_with('"') && value.ends_with('"') {
        return serde_json::from_str::<String>(value).unwrap_or_else(|_| value[1..value.len() - 1].to_string());
    }
    value.to_string()
}

struct FileCard {
    id: String,
    name: String,
    mime: String,
    created: i64,
    sha256: String,
    note: Option<String>,
}

/// `_files/<id>.md` of an export: front matter (id, name, mime, created, sha256), then the note.
fn read_file_card(path: &Path) -> Option<FileCard> {
    let text = fs::read_to_string(path).ok()?;
    let rest = text.strip_prefix("---\n")?;
    let (head, body) = rest.split_once("\n---")?;
    let (mut id, mut name, mut mime, mut created, mut sha256) = (None, None, None, 0i64, None);
    for line in head.lines() {
        let Some((key, raw)) = line.split_once(':') else { continue };
        let raw = raw.trim();
        match key.trim() {
            "id" => id = Some(unquote_exact(raw)),
            "name" => name = Some(unquote_exact(raw)),
            "mime" => mime = Some(unquote_exact(raw)),
            "created" => created = raw.parse().unwrap_or(0),
            "sha256" => sha256 = Some(unquote_exact(raw)),
            _ => {}
        }
    }
    let note = body.trim().to_string();
    Some(FileCard {
        id: id?,
        name: name?,
        mime: mime.unwrap_or_else(|| "application/octet-stream".into()),
        created,
        sha256: sha256?,
        note: if note.is_empty() { None } else { Some(note) },
    })
}

#[cfg(test)]
mod sync_tests {
    use super::*;

    fn write(path: &Path, text: &str) {
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, text).unwrap();
    }

    fn note_file(id: &str, title: &str, body: &str, tags: &str, pinned: bool, replaces: &str, at: i64) -> String {
        format!(
            "---\nid: \"{id}\"\ntitle: \"{title}\"\nauthor: \"src\"\ncreated: {at}\npinned: {pinned}\nreplaces: {replaces}\ntags: {tags}\n---\n{body}\n"
        )
    }

    fn base_files(dir: &Path, id: &str, rows: &str) {
        write(
            &dir.join("_bases").join(format!("{id}.md")),
            &format!("---\nid: \"{id}\"\nname: \"Mesures\"\ncolumns: [{{\"kind\":\"text\",\"name\":\"a\",\"required\":true}}]\ncreated: 100\n---\n"),
        );
        write(&dir.join("_bases").join(format!("{id}.csv")), &format!("id,at,a\n{rows}"));
    }

    fn export_with(root: &Path) {
        write(&root.join("_spaces.json"), r#"[{"name":"health","label":"Etiquette"}]"#);
        write(&root.join("_aliases.json"), r#"[{"name":"sante","id":"health"}]"#);
        let dir = root.join("health");
        write(&dir.join("2026-12/n1.md"), &note_file("n1", "Un", "corps un", "[\"todo\"]", true, "null", 1000));
        write(&dir.join("2026-12/n2.md"), &note_file("n2", "Deux", "corps deux", "[]", false, "null", 2000));
        base_files(&dir, "b1", "r1,1,x\n");
    }

    fn account_state(store: &Store) -> arcula_core::State {
        (*store.state().unwrap()).clone()
    }

    #[test]
    fn first_run_creates_then_second_run_changes_nothing() {
        let tmp = tempfile::tempdir().unwrap();
        export_with(tmp.path());
        let mut store = Store::in_memory().unwrap();
        let first = sync_incremental(&mut store, tmp.path(), "w", false).unwrap();
        assert_eq!(first.notes_created, 2);
        assert_eq!(first.bases_new, 1);
        assert_eq!(first.aliases_new, 1);
        let count = store.events().unwrap().len();
        let second = sync_incremental(&mut store, tmp.path(), "w", false).unwrap();
        assert_eq!(second.events_appended, 0, "{second:?}");
        assert_eq!(second.notes_unchanged, 2);
        assert_eq!(store.events().unwrap().len(), count);
        store.verify_chain().unwrap();
    }

    #[test]
    fn an_alias_already_set_in_arcula_is_not_overwritten() {
        let tmp = tempfile::tempdir().unwrap();
        export_with(tmp.path());
        let mut store = Store::in_memory().unwrap();
        sync_incremental(&mut store, tmp.path(), "w", false).unwrap();
        write(&tmp.path().join("_aliases.json"), r#"[{"name":"sante","id":"autre"}]"#);
        let again = sync_incremental(&mut store, tmp.path(), "w", false).unwrap();
        assert_eq!(again.aliases_new, 0);
        assert_eq!(again.conflicts.len(), 1, "{again:?}");
        assert_eq!(account_state(&store).aliases.get("sante").map(String::as_str), Some("health"));
    }

    #[test]
    fn leaves_arcula_only_notes_alone() {
        let tmp = tempfile::tempdir().unwrap();
        export_with(tmp.path());
        let mut store = Store::in_memory().unwrap();
        sync_incremental(&mut store, tmp.path(), "w", false).unwrap();
        store
            .append_batch(vec![NewEvent {
                account: "w".into(),
                space: "health".into(),
                kind: EventKind::NoteCreated,
                at: 5000,
                actor: "autre-acteur".into(),
                payload: json!({ "note_id": "arcula-only", "title": "Autre", "body": "ecrit ici", "tags": [] }),
            }])
            .unwrap();
        let report = sync_incremental(&mut store, tmp.path(), "w", false).unwrap();
        assert_eq!(report.events_appended, 0);
        let state = account_state(&store);
        let note = state.notes.get(&("w".into(), "health".into(), "arcula-only".into())).unwrap();
        assert_eq!(note.status, arcula_core::NoteStatus::Active);
        assert_eq!(note.body, "ecrit ici");
    }

    #[test]
    fn new_version_pin_and_tags_are_applied() {
        let tmp = tempfile::tempdir().unwrap();
        export_with(tmp.path());
        let mut store = Store::in_memory().unwrap();
        sync_incremental(&mut store, tmp.path(), "w", false).unwrap();
        let dir = tmp.path().join("health");
        write(&dir.join("2026-12/n1.md"), &note_file("n1", "Un", "corps un modifié", "[\"todo\",\"etat\"]", false, "null", 3000));
        let report = sync_incremental(&mut store, tmp.path(), "w", false).unwrap();
        assert_eq!(report.notes_updated, 1);
        let state = account_state(&store);
        let note = state.notes.get(&("w".into(), "health".into(), "n1".into())).unwrap();
        assert_eq!(note.body, "corps un modifié");
        assert!(!note.pinned);
        assert!(note.tags.contains(&"etat".to_string()));
        assert_eq!(note.version, 2);
        // And a third run is quiet again.
        let again = sync_incremental(&mut store, tmp.path(), "w", false).unwrap();
        assert_eq!(again.events_appended, 0, "{again:?}");
    }

    #[test]
    fn note_retired_in_source_is_retracted_here() {
        let tmp = tempfile::tempdir().unwrap();
        export_with(tmp.path());
        let mut store = Store::in_memory().unwrap();
        sync_incremental(&mut store, tmp.path(), "w", false).unwrap();
        let dir = tmp.path().join("health");
        let text = fs::read_to_string(dir.join("2026-12/n2.md")).unwrap();
        fs::remove_file(dir.join("2026-12/n2.md")).unwrap();
        write(&dir.join("_history/n2.md"), &text);
        let report = sync_incremental(&mut store, tmp.path(), "w", false).unwrap();
        assert_eq!(report.notes_retracted, 1);
        let state = account_state(&store);
        let note = state.notes.get(&("w".into(), "health".into(), "n2".into())).unwrap();
        assert_eq!(note.status, arcula_core::NoteStatus::Retracted);
        let again = sync_incremental(&mut store, tmp.path(), "w", false).unwrap();
        assert_eq!(again.events_appended, 0, "{again:?}");
    }

    #[test]
    fn note_edited_in_arcula_is_a_conflict_not_overwritten() {
        let tmp = tempfile::tempdir().unwrap();
        export_with(tmp.path());
        let mut store = Store::in_memory().unwrap();
        sync_incremental(&mut store, tmp.path(), "w", false).unwrap();
        store
            .append_batch(vec![NewEvent {
                account: "w".into(),
                space: "health".into(),
                kind: EventKind::NoteUpdated,
                at: 9000,
                actor: "autre-acteur".into(),
                payload: json!({ "note_id": "n2", "title": "Deux", "body": "reecrit dans Scribe", "tags": [] }),
            }])
            .unwrap();
        let report = sync_incremental(&mut store, tmp.path(), "w", false).unwrap();
        assert_eq!(report.conflicts.len(), 1);
        assert_eq!(report.events_appended, 0);
        let state = account_state(&store);
        let note = state.notes.get(&("w".into(), "health".into(), "n2".into())).unwrap();
        assert_eq!(note.body, "reecrit dans Scribe");
    }

    #[test]
    fn base_rows_added_in_source_are_synced_and_new_base_added() {
        let tmp = tempfile::tempdir().unwrap();
        export_with(tmp.path());
        let mut store = Store::in_memory().unwrap();
        sync_incremental(&mut store, tmp.path(), "w", false).unwrap();
        let dir = tmp.path().join("health");
        base_files(&dir, "b1", "r1,1,x\nr2,2,y\n");
        base_files(&dir, "b2", "r1,1,z\n");
        let report = sync_incremental(&mut store, tmp.path(), "w", false).unwrap();
        assert_eq!(report.bases_updated, 1);
        assert_eq!(report.bases_new, 1);
        let state = account_state(&store);
        assert_eq!(state.bases.get(&("w".into(), "health".into(), "b1".into())).unwrap().rows.len(), 2);
        assert!(state.bases.contains_key(&("w".into(), "health".into(), "b2".into())));
    }

    #[test]
    fn dry_run_writes_nothing_and_empty_export_is_refused() {
        let tmp = tempfile::tempdir().unwrap();
        export_with(tmp.path());
        let mut store = Store::in_memory().unwrap();
        let report = sync_incremental(&mut store, tmp.path(), "w", true).unwrap();
        assert!(report.events_appended > 0);
        assert_eq!(store.events().unwrap().len(), 0);
        let empty = tempfile::tempdir().unwrap();
        assert!(sync_incremental(&mut store, empty.path(), "w", false).is_err());
        write(&empty.path().join("_spaces.json"), "[]");
        assert!(sync_incremental(&mut store, empty.path(), "w", false).is_err());
    }

    fn file_card(dir: &Path, id: &str, name: &str, content: Option<&[u8]>) -> String {
        use sha2::{Digest, Sha256};
        let sha = format!("{:x}", Sha256::digest(content.unwrap_or(b"absent")));
        write(
            &dir.join("_files").join(format!("{id}.md")),
            &format!("---\nid: \"{id}\"\nname: \"{name}\"\nmime: \"text/plain\"\ncreated: 1500\nsha256: \"{sha}\"\n---\nune note\n"),
        );
        if let Some(bytes) = content {
            let path = dir.join("_files").join(id).join(name);
            fs::create_dir_all(path.parent().unwrap()).unwrap();
            fs::write(path, bytes).unwrap();
        }
        sha
    }

    #[test]
    fn files_are_synced_by_id_with_content_by_hash_and_missing_ones_are_listed() {
        let tmp = tempfile::tempdir().unwrap();
        let blobs = tempfile::tempdir().unwrap();
        export_with(tmp.path());
        let dir = tmp.path().join("health");
        let sha = file_card(&dir, "f1", "a.txt", Some(b"contenu"));
        file_card(&dir, "f2", "b.txt", None);
        let mut store = Store::in_memory().unwrap();
        let first = sync_incremental_with(&mut store, tmp.path(), "w", false, Some(blobs.path())).unwrap();
        assert_eq!(first.files_new, 1);
        assert_eq!(first.files_missing_content, vec![("health".to_string(), "f2".to_string(), "b.txt".to_string())]);
        assert!(blobs.path().join(&sha[..2]).join(&sha).exists());
        let state = store.state().unwrap();
        let file = state.files.get(&("w".into(), "health".into(), "f1".into())).unwrap();
        assert_eq!(file.size, 7);
        assert_eq!(file.note.as_deref(), Some("une note"));
        // Content arrives later: only the missing one is added, then nothing changes.
        file_card(&dir, "f2", "b.txt", Some(b"autre"));
        let second = sync_incremental_with(&mut store, tmp.path(), "w", false, Some(blobs.path())).unwrap();
        assert_eq!((second.files_new, second.files_missing_content.len()), (1, 0));
        let third = sync_incremental_with(&mut store, tmp.path(), "w", false, Some(blobs.path())).unwrap();
        assert_eq!(third.events_appended, 0, "{third:?}");
        // A file gone from the source is retired here, not erased.
        fs::remove_file(dir.join("_files/f1.md")).unwrap();
        let fourth = sync_incremental_with(&mut store, tmp.path(), "w", false, Some(blobs.path())).unwrap();
        assert_eq!(fourth.files_retired, 1);
        let state = store.state().unwrap();
        assert_eq!(
            state.files.get(&("w".into(), "health".into(), "f1".into())).unwrap().status,
            arcula_core::FileStatus::Retired
        );
        assert!(blobs.path().join(&sha[..2]).join(&sha).exists());
    }

    #[test]
    fn a_file_with_a_wrong_hash_is_not_imported() {
        let tmp = tempfile::tempdir().unwrap();
        let blobs = tempfile::tempdir().unwrap();
        export_with(tmp.path());
        let dir = tmp.path().join("health");
        file_card(&dir, "f1", "a.txt", Some(b"contenu"));
        fs::write(dir.join("_files/f1/a.txt"), b"altere").unwrap();
        let mut store = Store::in_memory().unwrap();
        let report = sync_incremental_with(&mut store, tmp.path(), "w", false, Some(blobs.path())).unwrap();
        assert_eq!(report.files_new, 0);
        assert_eq!(report.conflicts.len(), 1);
    }

    #[test]
    fn a_file_name_starting_with_an_apostrophe_is_kept_whole() {
        let tmp = tempfile::tempdir().unwrap();
        let blobs = tempfile::tempdir().unwrap();
        export_with(tmp.path());
        let dir = tmp.path().join("health");
        file_card(&dir, "f9", "'cours.pdf", Some(b"pdf"));
        let mut store = Store::in_memory().unwrap();
        let report = sync_incremental_with(&mut store, tmp.path(), "w", false, Some(blobs.path())).unwrap();
        assert_eq!(report.files_new, 1, "{report:?}");
        let state = store.state().unwrap();
        assert_eq!(state.files.get(&("w".into(), "health".into(), "f9".into())).unwrap().name, "'cours.pdf");
    }

    #[test]
    fn a_base_imported_without_ids_takes_the_source_row_ids_once() {
        let tmp = tempfile::tempdir().unwrap();
        export_with(tmp.path());
        let dir = tmp.path().join("health");
        let id1 = "a".repeat(32);
        base_files(&dir, "b1", &format!("{id1},1,x\n"));
        let mut store = Store::in_memory().unwrap();
        // A legacy snapshot: same values, no row ids.
        store
            .append_batch(vec![NewEvent {
                account: "w".into(),
                space: "health".into(),
                kind: EventKind::BaseImported,
                at: 50,
                actor: "import".into(),
                payload: json!({ "id": "b1", "name": "Mesures", "created_at": 100,
                    "columns": [{ "kind": "text", "name": "a", "required": true }], "rows": [["x"]] }),
            }])
            .unwrap();
        let first = sync_incremental(&mut store, tmp.path(), "w", false).unwrap();
        assert_eq!(first.bases_updated, 1, "{first:?}");
        let state = store.state().unwrap();
        let base = state.bases.get(&("w".into(), "health".into(), "b1".into())).unwrap();
        let active: Vec<&str> = base
            .row_log
            .iter()
            .filter(|r| r.status == arcula_core::RowStatus::Active)
            .map(|r| r.id.as_str())
            .collect();
        assert_eq!(active, vec![id1.as_str()]);
        assert_eq!(base.rows, vec![vec!["x".to_string()]]);
        let second = sync_incremental(&mut store, tmp.path(), "w", false).unwrap();
        assert_eq!(second.bases_updated, 0, "{second:?}");
    }

    #[test]
    fn rows_are_added_and_retired_by_id_and_rows_written_here_are_kept() {
        let tmp = tempfile::tempdir().unwrap();
        export_with(tmp.path());
        let dir = tmp.path().join("health");
        let (a, b, c) = ("a".repeat(32), "b".repeat(32), "c".repeat(32));
        base_files(&dir, "b1", &format!("{a},1,x\n{b},2,y\n"));
        let mut store = Store::in_memory().unwrap();
        sync_incremental(&mut store, tmp.path(), "w", false).unwrap();
        // A row written here, through the usual tool path (another author).
        store
            .append_batch(vec![NewEvent {
                account: "w".into(),
                space: "health".into(),
                kind: EventKind::RowsAdded,
                at: 9000,
                actor: "autre-acteur".into(),
                payload: json!({ "base": "b1", "rows": [{ "id": "d".repeat(32), "values": { "a": "ici" }, "at": 9000 }] }),
            }])
            .unwrap();
        base_files(&dir, "b1", &format!("{b},2,y\n{c},3,z\n"));
        let report = sync_incremental(&mut store, tmp.path(), "w", false).unwrap();
        assert_eq!((report.rows_added, report.rows_retired), (1, 1), "{report:?}");
        assert_eq!(report.conflicts.len(), 1, "{report:?}");
        let state = store.state().unwrap();
        let base = state.bases.get(&("w".into(), "health".into(), "b1".into())).unwrap();
        let mut active: Vec<String> = base
            .row_log
            .iter()
            .filter(|r| r.status == arcula_core::RowStatus::Active)
            .map(|r| r.id.clone())
            .collect();
        active.sort();
        assert_eq!(active, vec![b.clone(), c.clone(), "d".repeat(32)]);
        let again = sync_incremental(&mut store, tmp.path(), "w", false).unwrap();
        assert_eq!((again.rows_added, again.rows_retired), (0, 0), "{again:?}");
    }

    #[test]
    fn a_row_retired_here_is_never_added_back_from_the_source() {
        let tmp = tempfile::tempdir().unwrap();
        export_with(tmp.path());
        let dir = tmp.path().join("health");
        let (a, b) = ("a".repeat(32), "b".repeat(32));
        base_files(&dir, "b1", &format!("{a},1,x\n{b},2,y\n"));
        let mut store = Store::in_memory().unwrap();
        sync_incremental(&mut store, tmp.path(), "w", false).unwrap();
        // Retrait manuel, avec raison, dans Scribe.
        store
            .append_batch(vec![NewEvent {
                account: "w".into(),
                space: "health".into(),
                kind: EventKind::RowRetired,
                at: 9000,
                actor: "autre-acteur".into(),
                payload: json!({ "base": "b1", "row": a, "reason": "refusé par le propriétaire" }),
            }])
            .unwrap();
        // La source contient toujours la ligne retirée : plusieurs passages ne la ressuscitent pas.
        for _ in 0..3 {
            let report = sync_incremental(&mut store, tmp.path(), "w", false).unwrap();
            assert_eq!(report.rows_added, 0, "{report:?}");
        }
        let state = store.state().unwrap();
        let base = state.bases.get(&("w".into(), "health".into(), "b1".into())).unwrap();
        let active: Vec<String> = base
            .row_log
            .iter()
            .filter(|r| r.status == arcula_core::RowStatus::Active)
            .map(|r| r.id.clone())
            .collect();
        assert_eq!(active, vec![b.clone()]);
    }
}
