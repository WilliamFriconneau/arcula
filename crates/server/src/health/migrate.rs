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
use super::table::Table;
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

fn write_backups(o: &Options, bases: &[&Base], stamp: &str) -> Result<Vec<String>, String> {
    let dir = o.backup_dir.ok_or("--backup-dir is required unless --dry-run")?;
    std::fs::create_dir_all(dir).map_err(|e| format!("backup folder: {e}"))?;
    let mut files = Vec::new();
    for base in bases {
        let path: PathBuf = dir.join(format!("{}-{}.json", stamp.replace([':', 'T', 'Z', '-'], ""), slug(&base.name)));
        let text = serde_json::to_string_pretty(&export(base, stamp)).map_err(|e| e.to_string())?;
        std::fs::write(&path, text).map_err(|e| format!("backup {}: {e}", path.display()))?;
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
            events.push(event(o, EventKind::RowsAdded, json!({ "base": base.id, "rows": rows })));
        }
    }
    if !o.dry_run && !events.is_empty() {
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
    // Rows that could not be carried: their table is never retired.
    let mut blocked: Vec<&str> = Vec::new();

    // --- the two signs journals into "Symptômes" ---
    let mut table = match symptoms {
        Some(base) => Table::from_base(base),
        None => Table::new(SYMPTOMS, model::columns(SYMPTOM_COLUMNS)),
    };
    let mut merged = Map::new();
    for (which, name, base) in [(Retired::SignsV2, SIGNS_V2, v2), (Retired::SignsV1, SIGNS_V1, v1)] {
        let Some(base) = base else { continue };
        let (mut written, mut already, mut refused) = (0, 0, Vec::new());
        let read = base.active_count();
        for row in base.active_rows() {
            let id = format!("{}:{}", which.kind(), row.id);
            let mapped = match legacy::symptom_from_legacy(&row.values, &id, ORIGIN, which.kind()) {
                Ok(mapped) => mapped,
                Err(reason) => {
                    refused.push(json!({ "ligne": row.id, "raison": reason }));
                    continue;
                }
            };
            let (key, source) = (mapped["id_entree"].as_str().unwrap_or("").to_owned(), mapped["source"].as_str().unwrap_or("").to_owned());
            let present = table.rows().any(|held| {
                held.get("id_entree").and_then(Value::as_str) == Some(key.as_str())
                    && held.get("source").and_then(Value::as_str) == Some(source.as_str())
            });
            if present {
                already += 1;
            } else {
                table.insert(mapped, Some((ORIGIN.to_owned(), id)));
                written += 1;
            }
        }
        if !refused.is_empty() {
            blocked.push(name);
        }
        merged.insert(
            name.to_owned(),
            json!({ "lues": read, "ecrites": written, "deja_presentes": already, "refusees": refused }),
        );
    }
    let symptoms_after = table.rows().count();
    events.extend(table.take_events(o.account, o.space, ACTOR));
    report.insert("fusion_signes".into(), Value::Object(merged));

    // --- the training log v1 into v2 ---
    let mut carried = Value::Null;
    let mut training_after = None;
    if let (Some(from), Some(to)) = (training_v1, training_v2) {
        let (mut rows, mut already, mut refused) = (Vec::new(), 0, Vec::new());
        for row in from.active_rows() {
            let key = format!("{}:{}", Retired::TrainingV1.kind(), row.id);
            if to.origin_row(ORIGIN, &key).is_some() {
                already += 1;
                continue;
            }
            match legacy::carry_to(to, &row.values) {
                Ok(values) => rows.push(json!({ "id": new_id(), "values": values, "at": row.at, "author": ACTOR, "source": ORIGIN, "origin": [ORIGIN, key] })),
                Err(reason) => refused.push(json!({ "ligne": row.id, "raison": reason })),
            }
        }
        if !refused.is_empty() {
            blocked.push(TRAINING_V1);
        }
        carried = json!({ "lues": from.active_count(), "ecrites": rows.len(), "deja_presentes": already, "refusees": refused });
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
        scrubbed = json!({ "lignes_modifiees": rows, "cles_retirees": names });
    }
    report.insert("identite".into(), scrubbed);

    // --- retirement of the tables that are replaced ---
    let mut retired = Map::new();
    let mut after_retired: BTreeMap<&str, usize> = BTreeMap::new();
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
            if blocked.contains(&name) {
                retired.insert(name.to_owned(), json!({ "ignore": "some rows could not be carried: the table is kept as it is" }));
                continue;
            }
            let mut done = 0;
            for row in base.active_rows() {
                events.push(event(o, EventKind::RowRetired, json!({ "base": base.id, "row": row.id, "reason": format!("{MARK} ({}): {why}", stamp_day()) })));
                done += 1;
            }
            after_retired.insert(name, done);
            retired.insert(name.to_owned(), json!({ "lignes_retirees": done }));
        }
    }
    report.insert("retrait".into(), Value::Object(retired));

    // --- backups, then writes ---
    let stamp = chrono::Utc::now().format("%Y-%m-%dT%H:%M:%SZ").to_string();
    let mut to_save: Vec<&Base> = [v1, v2, symptoms, training_v1, training_v2].into_iter().flatten().collect();
    if o.scrub_identity {
        to_save.extend(daily);
    }
    if o.retire_old {
        to_save.extend([daily_view, activities_view].into_iter().flatten());
    }
    if o.dry_run {
        report.insert("sauvegardes_prevues".into(), json!(to_save.iter().map(|base| slug(&base.name)).collect::<Vec<_>>()));
    } else {
        // Written, and read back, before the first change.
        report.insert("sauvegardes".into(), json!(write_backups(o, &to_save, &stamp)?));
        if !events.is_empty() {
            store.append_batch(events).map_err(|e| e.to_string())?;
        }
    }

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

fn stamp_day() -> String {
    chrono::Utc::now().format("%Y-%m-%d").to_string()
}
