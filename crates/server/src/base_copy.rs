//! Copy of the active rows of one base into another, by the service itself.
//!
//! Nothing is retyped: values are read from the source base and written to the
//! destination through events. A source row is identified by its key (by default
//! the columns `date` and `source`); the same key is the `origin` of the copy, so a
//! second run changes nothing. A destination row that already carries that origin
//! and differs is replaced (superseded, never erased); a row of the destination
//! with the same key but another origin is only reported as a conflict.

use arcula_core::{cell_text, Base, BaseColumn, BaseRow, EventKind, NewEvent, Store};
use serde_json::{json, Map, Value};
use sha2::{Digest, Sha256};

pub struct CopyOptions<'a> {
    pub account: &'a str,
    pub from: &'a str,
    pub to: &'a str,
    pub origin_app: &'a str,
    pub key: Vec<String>,
    pub dry_run: bool,
}

fn find<'a>(state: &'a arcula_core::State, account: &str, id: &str) -> Result<&'a Base, String> {
    let hits: Vec<&Base> = state
        .bases
        .values()
        .filter(|b| b.account == account && !b.is_dropped() && b.id.starts_with(id))
        .collect();
    match hits.as_slice() {
        [one] => Ok(one),
        [] => Err(format!("base introuvable : {id}")),
        _ => Err(format!("identifiant ambigu : {id}")),
    }
}

fn empty(value: &Value) -> bool {
    matches!(value, Value::Null) || matches!(value, Value::String(s) if s.is_empty())
}

fn same_value(a: &Value, b: &Value) -> bool {
    match (a, b) {
        (Value::Number(x), Value::Number(y)) => x.as_f64() == y.as_f64(),
        _ => a == b,
    }
}

/// Columns whose values differ (an empty value equals an absent one).
fn differences(columns: &[BaseColumn], source: &Map<String, Value>, dest: &Map<String, Value>) -> Vec<String> {
    columns
        .iter()
        .filter(|column| {
            let a = source.get(&column.name).filter(|v| !empty(v));
            let b = dest.get(&column.name).filter(|v| !empty(v));
            match (a, b) {
                (None, None) => false,
                (Some(a), Some(b)) => !same_value(a, b),
                _ => true,
            }
        })
        .map(|column| column.name.clone())
        .collect()
}

fn key_of(row: &BaseRow, key: &[String]) -> Option<String> {
    let parts: Vec<String> = key
        .iter()
        .map(|name| row.values.get(name).filter(|v| !empty(v)).map(cell_text))
        .collect::<Option<_>>()?;
    Some(parts.join("|"))
}

/// Digest of the rows, key order, every destination column, as text.
fn digest(columns: &[BaseColumn], rows: &mut Vec<(String, Map<String, Value>)>) -> String {
    rows.sort_by(|a, b| a.0.cmp(&b.0));
    let mut hash = Sha256::new();
    for (key, values) in rows.iter() {
        hash.update(key.as_bytes());
        for column in columns {
            hash.update(b"\x1f");
            hash.update(values.get(&column.name).map(cell_text).unwrap_or_default().as_bytes());
        }
        hash.update(b"\x1e");
    }
    format!("{:x}", hash.finalize())
}

pub fn copy_rows(store: &mut Store, options: &CopyOptions) -> Result<Value, String> {
    if options.key.is_empty() {
        return Err("clé vide".into());
    }
    let state = store.state().map_err(|e| e.to_string())?;
    let source = find(&state, options.account, options.from)?;
    let dest = find(&state, options.account, options.to)?;
    if source.id == dest.id {
        return Err("source et destination identiques".into());
    }
    for column in &source.columns {
        if !dest.columns.iter().any(|c| c.name == column.name) {
            return Err(format!("colonne absente de la destination : {}", column.name));
        }
    }
    for name in &options.key {
        if !source.columns.iter().any(|c| &c.name == name) {
            return Err(format!("colonne de clé absente de la source : {name}"));
        }
    }
    let now = arcula_core::now();
    let (mut created, mut replaced, mut unchanged) = (Vec::new(), Vec::new(), 0usize);
    let (mut conflicts, mut refused) = (Vec::new(), Vec::new());
    let mut added: Vec<Value> = Vec::new();
    let mut events: Vec<NewEvent> = Vec::new();
    let mut seen = std::collections::HashSet::new();
    let (mut source_rows, mut dest_rows) = (Vec::new(), Vec::new());
    let (mut first, mut last): (Option<String>, Option<String>) = (None, None);
    let rows: Vec<&BaseRow> = source.active_rows().collect();
    let read = rows.len();
    for row in rows {
        let Some(key) = key_of(row, &options.key) else {
            refused.push(json!({"row": row.id, "reason": "clé incomplète"}));
            continue;
        };
        if !seen.insert(key.clone()) {
            refused.push(json!({"row": row.id, "key": key, "reason": "clé en double dans la source"}));
            continue;
        }
        if let Some(date) = row.values.get("date").map(cell_text) {
            if first.as_ref().map_or(true, |f| date < *f) {
                first = Some(date.clone());
            }
            if last.as_ref().map_or(true, |l| date > *l) {
                last = Some(date);
            }
        }
        source_rows.push((key.clone(), row.values.clone()));
        let existing = dest.origin_row(options.origin_app, &key).filter(|r| r.status == arcula_core::RowStatus::Active);
        let by_key = || {
            dest.active_rows()
                .find(|r| r.origin.as_ref().map_or(true, |o| o.0 != options.origin_app) && key_of(r, &options.key).as_deref() == Some(key.as_str()))
        };
        match existing {
            Some(found) => {
                let diff = differences(&dest.columns, &row.values, &found.values);
                dest_rows.push((key.clone(), found.values.clone()));
                if diff.is_empty() {
                    unchanged += 1;
                } else {
                    replaced.push(json!({"key": key, "columns": diff}));
                    let new_id = uuid::Uuid::new_v4().simple().to_string();
                    events.push(NewEvent {
                        account: options.account.into(),
                        space: dest.space.clone(),
                        kind: EventKind::RowSuperseded,
                        at: now,
                        actor: "base-copy".into(),
                        payload: json!({
                            "base": dest.id, "row": found.id,
                            "reason": format!("copie depuis {} : valeurs de la source", source.id),
                            "new": {"id": new_id, "values": row.values, "at": row.at, "author": "base-copy",
                                    "source": "copie", "origin": [options.origin_app, key]},
                        }),
                    });
                }
            }
            None => match by_key() {
                Some(other) => {
                    let diff = differences(&dest.columns, &row.values, &other.values);
                    dest_rows.push((key.clone(), other.values.clone()));
                    if diff.is_empty() {
                        unchanged += 1;
                    } else {
                        conflicts.push(json!({"key": key, "row": other.id, "columns": diff}));
                    }
                }
                None => {
                    created.push(key.clone());
                    dest_rows.push((key.clone(), row.values.clone()));
                    added.push(json!({"id": uuid::Uuid::new_v4().simple().to_string(), "values": row.values,
                        "at": row.at, "author": "base-copy", "source": "copie", "origin": [options.origin_app, key]}));
                }
            },
        }
    }
    if !options.dry_run {
        if !added.is_empty() {
            events.insert(0, NewEvent {
                account: options.account.into(),
                space: dest.space.clone(),
                kind: EventKind::RowsAdded,
                at: now,
                actor: "base-copy".into(),
                payload: json!({"base": dest.id, "rows": added}),
            });
        }
        if !events.is_empty() {
            store.append_batch(events).map_err(|e| e.to_string())?;
        }
    }
    let source_digest = digest(&dest.columns, &mut source_rows);
    // After a real run, the destination is read again: the proof is on what is stored.
    let (dest_digest, verified) = if options.dry_run {
        (digest(&dest.columns, &mut dest_rows), None)
    } else {
        let state = store.state().map_err(|e| e.to_string())?;
        let dest = find(&state, options.account, options.to)?;
        let mut stored = Vec::new();
        for (key, _) in &source_rows {
            if let Some(row) = dest.origin_row(options.origin_app, key).or_else(|| {
                dest.active_rows().find(|r| key_of(r, &options.key).as_deref() == Some(key.as_str()))
            }) {
                stored.push((key.clone(), row.values.clone()));
            }
        }
        let found = stored.len();
        (digest(&dest.columns, &mut stored), Some(found))
    };
    Ok(json!({
        "dry_run": options.dry_run,
        "source": source.id, "destination": dest.id,
        "read": read, "created": created.len(), "replaced": replaced.len(), "unchanged": unchanged,
        "conflicts": conflicts, "refused": refused,
        "replaced_detail": replaced,
        "dates": {"first": first, "last": last},
        "checksum_source": source_digest,
        "checksum_destination": dest_digest,
        "checksum_equal": source_digest == dest_digest && conflicts.is_empty() && refused.is_empty(),
        "destination_rows_found": verified,
    }))
}
