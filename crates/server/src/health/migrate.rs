// SPDX-License-Identifier: AGPL-3.0-only
//! Migration of the health tables to one table per data type.
//!
//! * the two signs journals are merged into "Symptômes" (category after the Apple model, four
//!   level severity, rows deduplicated by their origin id);
//! * the training log v1 is carried to v2;
//! * on request, identity keys (date of birth, sex, skin type ...) are taken out of the `extra`
//!   of the daily rows;
//! * on request, the retired tables (the two journals, the training log v1 and the two
//!   "(priorité)" copies) have their rows retired.
//!
//! Nothing is deleted: a retired row stays in the journal with its values (and is listed by
//! `base_rows` with `status: "retired"`), a replaced row stays as a superseded version, every
//! touched table is exported to a dated file before the first write, and `restore_old` brings
//! the retired rows back. A second run changes nothing. A dry run writes nothing, not even the
//! backup, and reports the counts the run would give.

use super::legacy::{self, Retired, SIGNS_V1, SIGNS_V2, TRAINING_V1, TRAINING_V2};
use super::model::{self, ACTIVITIES_VIEW, DAILY, DAILY_VIEW, SYMPTOMS, SYMPTOM_COLUMNS};
use super::normalize::is_identity_key;
use super::table::{same_row, Table};
use arcula_core::{Base, EventKind, NewEvent, RowStatus, Store};
use serde_json::{json, Map, Value};
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

const ACTOR: &str = "health-migrate";
/// The origin of the rows carried to another table.
const ORIGIN: &str = "migration-sante";
const ORIGIN_RESTORE: &str = "migration-sante-restauration";
/// Starts the reason of every row retired here, so that `restore_old` finds them again.
const MARK: &str = "Retired by the health migration";

pub struct Options<'a> {
    pub account: &'a str,
    pub space: &'a str,
    /// Where the dated exports go. Needed unless `dry_run`.
    pub backup_dir: Option<&'a Path>,
    pub dry_run: bool,
    /// Takes the identity keys out of the `extra` of the daily rows.
    pub scrub_identity: bool,
    /// Retires the rows of the retired tables once their rows are in their successor.
    pub retire_old: bool,
    /// Brings back the rows this migration retired (instead of migrating).
    pub restore_old: bool,
    /// The folder of the stored files of the account (`<account>/blobs`): the dashboards that
    /// read a table about to be retired are looked for there. Without it they are not checked.
    pub blobs_dir: Option<&'a Path>,
}

/// The earlier manual migrations left a remark such as "migré vers v2/ab12cd34" (or `Symptômes`,
/// `Humeur`) on the source row. A source row is already carried when it names such a target, every
/// named target exists as an active row of that table, and the dates agree. A signs v1 row that
/// points to a v2 row is carried by that row, which is merged itself.
fn carried_by_hand(state: &arcula_core::State, o: &Options, row: &arcula_core::BaseRow) -> bool {
    let text: String = row.values.values().filter_map(Value::as_str).collect::<Vec<_>>().join(" ").to_lowercase();
    let mut found = false;
    for marker in ["migr\u{e9} vers ", "\u{2192} ", "\u{2192}"] {
        for (at, _) in text.match_indices(marker) {
            let tail = &text[at + marker.len()..];
            let Some((name, id)) = tail.split_once('/') else { continue };
            let target_name = match name.trim() {
                "v2" => SIGNS_V2,
                "sympt\u{f4}mes" => SYMPTOMS,
                "humeur" => "Humeur",
                _ => continue,
            };
            let prefix: String = id.chars().take_while(char::is_ascii_hexdigit).collect();
            if prefix.len() < 8 {
                continue;
            }
            let Some(target) = find(state, o, target_name) else { return false };
            let Some(hit) = target.active_rows().find(|held| held.id.starts_with(prefix.as_str())) else { return false };
            match (row.values.get("date").and_then(Value::as_str), hit.values.get("date").and_then(Value::as_str)) {
                (Some(a), Some(b)) if a == b => {}
                _ => return false,
            }
            found = true;
        }
    }
    found
}

fn find<'a>(state: &'a arcula_core::State, o: &Options, name: &str) -> Option<&'a Base> {
    state
        .bases
        .values()
        .find(|base| base.account == o.account && base.space == o.space && !base.is_dropped() && legacy::same_name(&base.name, name))
}

fn count(base: Option<&Base>) -> Value {
    match base {
        None => Value::Null,
        Some(base) => {
            let retired = base.row_log.iter().filter(|row| row.status == RowStatus::Retired).count();
            json!({ "actives": base.active_count(), "retirees": retired })
        }
    }
}

fn event(o: &Options, kind: EventKind, payload: Value) -> NewEvent {
    NewEvent {
        account: o.account.to_owned(),
        space: o.space.to_owned(),
        kind,
        at: arcula_core::now(),
        actor: ACTOR.to_owned(),
        payload,
    }
}

fn new_id() -> String {
    uuid::Uuid::new_v4().simple().to_string()
}

/// The export of a table, every row of its journal whatever its status.
fn export(base: &Base, stamp: &str) -> Value {
    json!({
        "exporte_le": stamp,
        "base": { "id": base.id, "nom": base.name, "espace": base.space, "colonnes": base.columns, "creee_le": base.created_at },
        "lignes": base.row_log,
    })
}

fn slug(name: &str) -> String {
    let plain = crate::rules::norm(name);
    let mut out = String::new();
    for c in plain.chars() {
        if c.is_ascii_alphanumeric() {
            out.push(c);
        } else if !out.ends_with('-') {
            out.push('-');
        }
    }
    out.trim_matches('-').to_owned()
}

/// Whether a folder is inside a git work tree: a backup holds health data (and, in the old
/// versions, identity) and must never end up in a repository.
fn inside_repository(dir: &Path) -> bool {
    dir.ancestors().any(|folder| folder.join(".git").exists())
}

/// The absolute path of a folder that may not exist yet, with the symbolic links of its
/// existing part resolved.
fn resolve_planned(dir: &Path) -> PathBuf {
    let absolute = if dir.is_absolute() { dir.to_path_buf() } else { std::env::current_dir().unwrap_or_default().join(dir) };
    let mut rest = Vec::new();
    let mut base = absolute.as_path();
    loop {
        if let Ok(real) = std::fs::canonicalize(base) {
            return rest.iter().rev().fold(real, |path, part| path.join(part));
        }
        match (base.file_name(), base.parent()) {
            (Some(name), Some(parent)) => {
                rest.push(name.to_owned());
                base = parent;
            }
            _ => return absolute,
        }
    }
}

/// Writes a file readable by its owner only.
fn write_private(path: &Path, text: &str) -> std::io::Result<()> {
    use std::io::Write;
    #[cfg(unix)]
    let mut file = {
        use std::os::unix::fs::OpenOptionsExt;
        std::fs::OpenOptions::new().write(true).create_new(true).mode(0o600).open(path)?
    };
    #[cfg(not(unix))]
    let mut file = std::fs::OpenOptions::new().write(true).create_new(true).open(path)?;
    file.write_all(text.as_bytes())?;
    file.sync_all()
}

/// Exports the tables to dated files (mode 0600) in the folder asked for, and reads each back.
/// `label` tells apart the backup of a migration from the one before a restoration.
fn write_backups(o: &Options, bases: &[&Base], stamp: &str, label: &str) -> Result<Vec<String>, String> {
    let dir = o.backup_dir.ok_or("--backup-dir is required unless --dry-run")?;
    // Before anything is created or changed on disk.
    if inside_repository(&resolve_planned(dir)) {
        return Err("the backup folder is inside a git work tree: choose a folder outside any repository".into());
    }
    std::fs::create_dir_all(dir).map_err(|e| format!("backup folder: {e}"))?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let _ = std::fs::set_permissions(dir, std::fs::Permissions::from_mode(0o700));
    }
    let real = std::fs::canonicalize(dir).map_err(|e| format!("backup folder: {e}"))?;
    if inside_repository(&real) {
        return Err("the backup folder is inside a git work tree: choose a folder outside any repository".into());
    }
    let mut files = Vec::new();
    for base in bases {
        let stem = format!("{}{label}-{}", stamp.replace([':', 'T', 'Z', '-'], ""), slug(&base.name));
        // Never over an earlier backup of the same second: the name gets a number.
        let mut path: PathBuf = real.join(format!("{stem}.json"));
        let mut n = 2;
        while path.exists() {
            path = real.join(format!("{stem}-{n}.json"));
            n += 1;
        }
        let text = serde_json::to_string_pretty(&export(base, stamp)).map_err(|e| e.to_string())?;
        write_private(&path, &text).map_err(|e| format!("backup {}: {e}", path.display()))?;
        // The file is read back: a backup that cannot be read is no backup.
        let back = std::fs::read_to_string(&path).map_err(|e| e.to_string())?;
        let rows = serde_json::from_str::<Value>(&back).map_err(|e| e.to_string())?["lignes"].as_array().map(Vec::len);
        if rows != Some(base.row_log.len()) {
            return Err(format!("backup {} is incomplete", path.display()));
        }
        files.push(path.display().to_string());
    }
    Ok(files)
}

/// The rows of the retired tables that this migration retired, to bring back.
fn restore(store: &mut Store, o: &Options, report: &mut Map<String, Value>) -> Result<(), String> {
    let state = store.state().map_err(|e| e.to_string())?;
    let mut events = Vec::new();
    let mut restored = BTreeMap::new();
    let mut touched: Vec<&Base> = Vec::new();
    for name in [SIGNS_V1, SIGNS_V2, TRAINING_V1, DAILY_VIEW, ACTIVITIES_VIEW] {
        let Some(base) = find(&state, o, name) else { continue };
        let rows: Vec<Value> = base
            .row_log
            .iter()
            .filter(|row| row.status == RowStatus::Retired && row.reason.as_deref().is_some_and(|reason| reason.starts_with(MARK)))
            .filter(|row| base.origin_row(ORIGIN_RESTORE, &row.id).is_none())
            .map(|row| {
                json!({ "id": new_id(), "values": row.values, "at": row.at, "author": ACTOR, "source": ORIGIN,
                        "origin": [ORIGIN_RESTORE, row.id] })
            })
            .collect();
        restored.insert(name.to_owned(), rows.len());
        if !rows.is_empty() {
            touched.push(base);
            events.push(event(o, EventKind::RowsAdded, json!({ "base": base.id, "rows": rows })));
        }
    }
    if !o.dry_run && !events.is_empty() {
        // The tables that receive rows are exported first, like before a migration.
        let stamp = chrono::Utc::now().format("%Y-%m-%dT%H:%M:%SZ").to_string();
        report.insert("sauvegardes".into(), json!(write_backups(o, &touched, &stamp, "-avant-restauration")?));
        store.append_batch(events).map_err(|e| e.to_string())?;
    }
    report.insert("restaurees".into(), json!(restored));
    Ok(())
}

pub fn migrate(store: &mut Store, o: &Options) -> Result<Value, String> {
    let mut report = Map::new();
    report.insert("dry_run".into(), o.dry_run.into());
    report.insert("espace".into(), o.space.into());
    if o.restore_old {
        restore(store, o, &mut report)?;
        return Ok(Value::Object(report));
    }
    let state = store.state().map_err(|e| e.to_string())?;
    let v1 = find(&state, o, SIGNS_V1);
    let v2 = find(&state, o, SIGNS_V2);
    let symptoms = find(&state, o, SYMPTOMS);
    let training_v1 = find(&state, o, TRAINING_V1);
    let training_v2 = find(&state, o, TRAINING_V2);
    let daily = find(&state, o, DAILY);
    let daily_view = find(&state, o, DAILY_VIEW);
    let activities_view = find(&state, o, ACTIVITIES_VIEW);
    let known = [
        (SIGNS_V1, v1),
        (SIGNS_V2, v2),
        (SYMPTOMS, symptoms),
        (TRAINING_V1, training_v1),
        (TRAINING_V2, training_v2),
        (DAILY, daily),
        (DAILY_VIEW, daily_view),
        (ACTIVITIES_VIEW, activities_view),
    ];
    let mut before = Map::new();
    for (name, base) in known {
        before.insert(name.to_owned(), count(base));
    }
    report.insert("avant".into(), Value::Object(before));

    if let Some(base) = symptoms {
        for (column, kind, _) in SYMPTOM_COLUMNS {
            if !base.columns.iter().any(|held| held.name == *column && held.kind == kind.as_str()) {
                return Err(format!("\"{}\" lacks the column \"{column}\": nothing was written", base.name));
            }
        }
    }

    let mut events: Vec<NewEvent> = Vec::new();
    // Rows that could not be carried, or that differ from what is already there: their table is never retired.
    let mut blocked: Vec<&str> = Vec::new();
    // What the target tables must hold once the carry is written, checked against the stored state.
    let mut expected_signs: Vec<Map<String, Value>> = Vec::new();
    let mut expected_training: Vec<String> = Vec::new();

    // --- the two signs journals into "Symptômes" ---
    let mut table = match symptoms {
        Some(base) => Table::from_base(base),
        None => Table::new(SYMPTOMS, model::columns(SYMPTOM_COLUMNS)),
    };
    let mut merged = Map::new();
    for (which, name, base) in [(Retired::SignsV2, SIGNS_V2, v2), (Retired::SignsV1, SIGNS_V1, v1)] {
        let Some(base) = base else { continue };
        let (mut written, mut already, mut refused, mut different, mut kept_words) = (0, 0, Vec::new(), Vec::new(), Vec::new());
        let mut by_hand = 0;
        let read = base.active_count();
        for row in base.active_rows() {
            let id = format!("{}:{}", which.kind(), row.id);
            if carried_by_hand(&state, o, row) {
                // Already carried by an earlier manual migration: writing it again would double it.
                by_hand += 1;
                continue;
            }
            let mapped = match legacy::symptom_from_legacy(&row.values, &id, ORIGIN, which.kind()) {
                Ok(mapped) => mapped,
                Err(reason) => {
                    refused.push(json!({ "ligne": row.id, "raison": reason }));
                    continue;
                }
            };
            if let Some(word) = legacy::kept_severity(&mapped) {
                kept_words.push(json!({ "ligne": row.id, "valeur": word }));
            }
            let (key, source) = (mapped["id_entree"].as_str().unwrap_or("").to_owned(), mapped["source"].as_str().unwrap_or("").to_owned());
            let held = table.rows().find(|held| {
                held.get("id_entree").and_then(Value::as_str) == Some(key.as_str())
                    && held.get("source").and_then(Value::as_str) == Some(source.as_str())
            });
            match held {
                Some(held) if same_row(&held, &mapped) => already += 1,
                Some(_) => {
                    // Never overwritten: a row of the same key that holds other values is a conflict.
                    different.push(json!({ "ligne": row.id, "raison": "a row of \"Sympt\u{f4}mes\" with the same id_entree and source holds other values" }));
                    continue;
                }
                None => {
                    table.insert(mapped.clone(), Some((ORIGIN.to_owned(), id)));
                    written += 1;
                }
            }
            expected_signs.push(mapped);
        }
        if !refused.is_empty() || !different.is_empty() {
            blocked.push(name);
        }
        merged.insert(
            name.to_owned(),
            json!({ "lues": read, "ecrites": written, "deja_presentes": already, "reprises_a_la_main": by_hand, "refusees": refused, "differentes": different,
                    "severite_conservee": { "lignes": kept_words.len(), "valeurs": kept_words } }),
        );
    }
    let symptoms_after = table.rows().count();
    events.extend(table.take_events(o.account, o.space, ACTOR));
    report.insert("fusion_signes".into(), Value::Object(merged));

    // --- the training log v1 into v2 ---
    let mut carried = Value::Null;
    let mut training_after = None;
    if let (Some(from), Some(to)) = (training_v1, training_v2) {
        let (mut rows, mut already, mut refused, mut spare) = (Vec::new(), 0, Vec::new(), Vec::new());
        for row in from.active_rows() {
            let key = format!("{}:{}", Retired::TrainingV1.kind(), row.id);
            if to.origin_row(ORIGIN, &key).is_some() {
                already += 1;
                expected_training.push(key);
                continue;
            }
            match legacy::carry_to(to, &row.values) {
                Ok(done) => {
                    if let Some(column) = done.spare_in {
                        spare.push(json!({ "ligne": row.id, "colonne": column }));
                    }
                    expected_training.push(key.clone());
                    rows.push(json!({ "id": new_id(), "values": done.values, "at": row.at, "author": ACTOR, "source": ORIGIN, "origin": [ORIGIN, key] }));
                }
                Err(reason) => refused.push(json!({ "ligne": row.id, "raison": reason })),
            }
        }
        if !refused.is_empty() {
            blocked.push(TRAINING_V1);
        }
        carried = json!({ "lues": from.active_count(), "ecrites": rows.len(), "deja_presentes": already, "refusees": refused,
                          "champ_de_repli": spare });
        training_after = Some(to.active_count() + rows.len());
        if !rows.is_empty() {
            events.push(event(o, EventKind::RowsAdded, json!({ "base": to.id, "rows": rows })));
        }
    } else if training_v1.is_some() {
        blocked.push(TRAINING_V1);
        carried = json!({ "ignore": format!("\"{TRAINING_V2}\" does not exist: nothing carried") });
    }
    report.insert("carnet_v1_vers_v2".into(), carried);

    // --- identity keys out of the daily rows ---
    // The old versions of those rows are not rewritten: they stay in the history (and in the
    // backup) with what they held. This only writes a new, clean version of each row.
    let mut scrubbed = Value::Null;
    if let (true, Some(base)) = (o.scrub_identity, daily) {
        let mut daily_table = Table::from_base(base);
        let (mut rows, mut names) = (0usize, BTreeMap::<String, usize>::new());
        let changes: Vec<(String, String, Map<String, Value>)> = daily_table
            .rows()
            .filter_map(|row| {
                let mut extra: Map<String, Value> = serde_json::from_str(row.get("extra")?.as_str()?).ok()?;
                let found: Vec<String> = extra.keys().filter(|key| is_identity_key(key)).cloned().collect();
                if found.is_empty() {
                    return None;
                }
                for key in &found {
                    extra.remove(key);
                    *names.entry(key.clone()).or_default() += 1;
                }
                let mut next = row.clone();
                if extra.is_empty() {
                    next.remove("extra");
                } else {
                    next.insert("extra".into(), Value::Object(extra).to_string().into());
                }
                Some((row.get("date")?.as_str()?.to_owned(), row.get("source")?.as_str()?.to_owned(), next))
            })
            .collect();
        for (date, source, next) in changes {
            daily_table.upsert(
                |row| row.get("date").and_then(Value::as_str) == Some(date.as_str()) && row.get("source").and_then(Value::as_str) == Some(source.as_str()),
                |_| next.clone(),
            );
            rows += 1;
        }
        events.extend(daily_table.take_events(o.account, o.space, ACTOR));
        scrubbed = json!({
            "lignes_modifiees": rows,
            "cles_retirees": names,
            "limite": "the previous versions of these rows keep the identity (history and backup): only a new version is written",
        });
    }
    report.insert("identite".into(), scrubbed);

    // --- dashboards that read a table about to be retired ---
    let priority = [(DAILY_VIEW, daily_view), (ACTIVITIES_VIEW, activities_view), (SIGNS_V1, v1), (SIGNS_V2, v2), (TRAINING_V1, training_v1)];
    let readers = dashboards_reading(&state, o, &priority);
    // Fail closed: when the dashboards could not all be read, nothing is retired.
    let unverified = readers.0["verifies"] != true || readers.0["illisibles"].as_array().is_some_and(|files| !files.is_empty());
    report.insert("tableaux_de_bord".into(), readers.0);

    // --- the tables that would be retired, and why one is refused ---
    let mut retired = Map::new();
    let mut plan: Vec<(&str, &Base, String)> = Vec::new();
    if o.retire_old {
        let targets = [
            (SIGNS_V1, v1, format!("rows carried to \"{SYMPTOMS}\"")),
            (SIGNS_V2, v2, format!("rows carried to \"{SYMPTOMS}\"")),
            (TRAINING_V1, training_v1, format!("rows carried to \"{TRAINING_V2}\"")),
            (DAILY_VIEW, daily_view, format!("copy of \"{DAILY}\": the priority is computed on reading")),
            (ACTIVITIES_VIEW, activities_view, "copy of \"Activit\u{e9}s\": the priority is computed on reading".to_owned()),
        ];
        for (name, base, why) in targets {
            let Some(base) = base else { continue };
            if unverified {
                retired.insert(name.to_owned(), json!({ "refuse": "the dashboards could not all be checked (folder of the files missing or a dashboard unreadable): nothing is retired" }));
            } else if blocked.contains(&name) {
                retired.insert(name.to_owned(), json!({ "refuse": "some rows could not be carried, or differ from the row already there: the table is kept as it is" }));
            } else if let Some(who) = readers.1.get(name) {
                retired.insert(name.to_owned(), json!({ "refuse": format!("read by dashboards ({}): point their cards to the successor table first", who.join(", ")) }));
            } else {
                plan.push((name, base, why));
            }
        }
    }
    let retire_events = |plan: &[(&str, &Base, String)]| -> Vec<NewEvent> {
        let mut out = Vec::new();
        for (_, base, why) in plan {
            for row in base.active_rows() {
                out.push(event(o, EventKind::RowRetired, json!({ "base": base.id, "row": row.id, "reason": format!("{MARK} ({}): {why}", stamp_day()) })));
            }
        }
        out
    };

    // --- backups, then writes ---
    let stamp = chrono::Utc::now().format("%Y-%m-%dT%H:%M:%SZ").to_string();
    let mut to_save: Vec<&Base> = [v1, v2, symptoms, training_v1, training_v2].into_iter().flatten().collect();
    if o.scrub_identity {
        to_save.extend(daily);
    }
    if o.retire_old {
        to_save.extend([daily_view, activities_view].into_iter().flatten());
    }
    let mut after_retired: BTreeMap<&str, usize> = BTreeMap::new();
    if o.dry_run {
        report.insert("sauvegardes_prevues".into(), json!(to_save.iter().map(|base| slug(&base.name)).collect::<Vec<_>>()));
        for (name, base, _) in &plan {
            after_retired.insert(name, base.active_count());
            retired.insert((*name).to_owned(), json!({ "lignes_retirees": base.active_count() }));
        }
    } else {
        // Written, and read back, before the first change.
        report.insert("sauvegardes".into(), json!(write_backups(o, &to_save, &stamp, "")?));
        if !events.is_empty() {
            store.append_batch(events).map_err(|e| e.to_string())?;
        }
        // What was written is read back: the counts, and the content of every row carried.
        let problems = verify(store, o, symptoms_after, &expected_signs, training_after, &expected_training)?;
        report.insert("verification".into(), json!({ "ok": problems.is_empty(), "problemes": problems }));
        if !plan.is_empty() && !problems.is_empty() {
            for (name, _, _) in &plan {
                retired.insert((*name).to_owned(), json!({ "refuse": "the check of the carried rows failed: nothing is retired" }));
            }
            plan.clear();
        }
        let state = store.state().map_err(|e| e.to_string())?;
        let mut retire = Vec::new();
        for (name, _, why) in &plan {
            // The source rows are read again: only what is active now is retired.
            if let Some(base) = find(&state, o, name) {
                retire.extend(retire_events(&[(*name, base, why.clone())]));
                after_retired.insert(name, base.active_count());
                retired.insert((*name).to_owned(), json!({ "lignes_retirees": base.active_count() }));
            }
        }
        if !retire.is_empty() {
            store.append_batch(retire).map_err(|e| e.to_string())?;
            let state = store.state().map_err(|e| e.to_string())?;
            let left: Vec<&str> = plan.iter().map(|(name, _, _)| *name).filter(|name| find(&state, o, name).is_some_and(|base| base.active_count() > 0)).collect();
            report.insert("verification_retrait".into(), json!({ "ok": left.is_empty(), "tables_non_videes": left }));
        }
    }
    report.insert("retrait".into(), Value::Object(retired));

    // --- counts after ---
    let mut after = Map::new();
    if o.dry_run {
        let projected = |name: &str, base: Option<&Base>| -> Value {
            let Some(base) = base else { return Value::Null };
            let removed = after_retired.get(name).copied().unwrap_or(0);
            let actives = match name {
                SYMPTOMS => symptoms_after,
                TRAINING_V2 => training_after.unwrap_or(base.active_count()),
                _ => base.active_count() - removed,
            };
            json!({ "actives": actives, "retirees": count(Some(base))["retirees"].as_u64().unwrap_or(0) as usize + removed })
        };
        for (name, base) in known {
            after.insert(name.to_owned(), if name == SYMPTOMS && base.is_none() { json!({ "actives": symptoms_after, "retirees": 0 }) } else { projected(name, base) });
        }
    } else {
        let state = store.state().map_err(|e| e.to_string())?;
        for (name, _) in known {
            after.insert(name.to_owned(), count(find(&state, o, name)));
        }
    }
    report.insert("apres".into(), Value::Object(after));
    Ok(Value::Object(report))
}

/// Reads back what the carry wrote: the number of active rows of each target, and the content of
/// every row that was to be there. The list is empty when all is as expected.
fn verify(
    store: &Store,
    o: &Options,
    symptoms_after: usize,
    signs: &[Map<String, Value>],
    training_after: Option<usize>,
    training: &[String],
) -> Result<Vec<String>, String> {
    let state = store.state().map_err(|e| e.to_string())?;
    let mut problems = Vec::new();
    match find(&state, o, SYMPTOMS) {
        Some(base) => {
            if base.active_count() != symptoms_after {
                problems.push(format!("\"{SYMPTOMS}\" holds {} rows, expected {symptoms_after}", base.active_count()));
            }
            let held = Table::from_base(base);
            let rows: Vec<Map<String, Value>> = held.rows().collect();
            for want in signs {
                let (key, source) = (want.get("id_entree").and_then(Value::as_str), want.get("source").and_then(Value::as_str));
                let found = rows.iter().find(|row| row.get("id_entree").and_then(Value::as_str) == key && row.get("source").and_then(Value::as_str) == source);
                match found {
                    Some(row) if same_row(row, want) => {}
                    Some(_) => problems.push(format!("\"{SYMPTOMS}\": the row {} differs from the one carried", key.unwrap_or(""))),
                    None => problems.push(format!("\"{SYMPTOMS}\": the row {} is missing", key.unwrap_or(""))),
                }
            }
        }
        None if !signs.is_empty() => problems.push(format!("\"{SYMPTOMS}\" does not exist")),
        None => {}
    }
    if let (Some(expected), Some(base)) = (training_after, find(&state, o, TRAINING_V2)) {
        if base.active_count() != expected {
            problems.push(format!("\"{TRAINING_V2}\" holds {} rows, expected {expected}", base.active_count()));
        }
        for key in training {
            if base.origin_row(ORIGIN, key).is_none() {
                problems.push(format!("\"{TRAINING_V2}\": the row {key} is missing"));
            }
        }
    }
    Ok(problems)
}

/// The dashboards (stored `*.dashboard.json` files of the space) whose cards read one of the
/// tables: the list for the report, and the names of the dashboards by table. Without the folder
/// of the files they are not checked, and the report says so.
fn dashboards_reading(state: &arcula_core::State, o: &Options, tables: &[(&str, Option<&Base>)]) -> (Value, BTreeMap<String, Vec<String>>) {
    let Some(blobs) = o.blobs_dir else {
        return (json!({ "verifies": false, "raison": "the folder of the stored files was not given: dashboards are not checked" }), BTreeMap::new());
    };
    let mut found = Vec::new();
    let mut by_table: BTreeMap<String, Vec<String>> = BTreeMap::new();
    let mut unreadable = Vec::new();
    for file in state.files.values().filter(|file| {
        file.account == o.account && file.space == o.space && file.status == arcula_core::FileStatus::Active && file.name.ends_with(crate::dashboards::MANIFEST_SUFFIX)
    }) {
        let sha = file.sha256.as_str();
        let manifest = (sha.len() == 64)
            .then(|| std::fs::read(crate::files::blob_path(blobs, sha)).ok())
            .flatten()
            .and_then(|bytes| serde_json::from_slice::<Value>(&bytes).ok());
        let Some(manifest) = manifest else {
            unreadable.push(file.name.clone());
            continue;
        };
        for (name, base) in tables {
            let Some(base) = base else { continue };
            let cards: Vec<usize> = manifest["cards"]
                .as_array()
                .map(|cards| cards.iter().enumerate().filter(|(_, card)| card["base"].as_str() == Some(base.id.as_str())).map(|(at, _)| at + 1).collect())
                .unwrap_or_default();
            if !cards.is_empty() {
                found.push(json!({ "fichier": file.name, "table": name, "cartes": cards,
                                   "action": format!("point these cards to the successor of \"{name}\" (see docs/health-ingest.md), then run again with --retire-old") }));
                by_table.entry((*name).to_owned()).or_default().push(file.name.clone());
            }
        }
    }
    (json!({ "verifies": true, "lisent_une_table_remplacee": found, "illisibles": unreadable }), by_table)
}

fn stamp_day() -> String {
    chrono::Utc::now().format("%Y-%m-%d").to_string()
}
