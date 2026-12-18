// SPDX-License-Identifier: AGPL-3.0-only
//! Deposit of the two journals the owner keeps by hand: the signs journal (kind `sign_v2`) and the
//! mood journal (kind `mood`). Unlike the three bases of the model, these bases already exist and
//! belong to the owner: they are never created here, and a record is checked against the columns
//! the base really has. A refused record leaves the others written.

use super::find_base;
use super::ingest::{ensure_table, error_entry, Context, Record, Summary, Written};
use super::model::{SYMPTOMS, SYMPTOM_COLUMNS};
use super::model::{MOOD, SIGNS_V2};
use super::normalize::Reject;
use super::table::{Table, WriteError};
use arcula_core::BaseColumn;
use serde_json::{Map, Value};
use std::collections::HashSet;

pub(super) const KINDS: [&str; 2] = ["sign_v2", "mood"];
const JOURNAL_ORIGIN: &str = "health_ingest";

pub(super) fn handles(kind: &str) -> bool {
    KINDS.contains(&kind)
}

fn base_name(kind: &str) -> &'static str {
    if kind == "sign_v2" {
        SIGNS_V2
    } else {
        MOOD
    }
}

fn reject(reason: &'static str, message: impl Into<String>) -> Reject {
    Reject {
        reason,
        message: message.into(),
    }
}

/// Lowercase without accents, for comparing words.
fn plain(text: &str) -> String {
    text.chars()
        .flat_map(char::to_lowercase)
        .map(|c| match c {
            '\u{e9}' | '\u{e8}' | '\u{ea}' | '\u{eb}' => 'e',
            '\u{e0}' | '\u{e2}' => 'a',
            '\u{ee}' | '\u{ef}' => 'i',
            '\u{f4}' => 'o',
            '\u{f9}' | '\u{fb}' => 'u',
            other => other,
        })
        .collect()
}

/// Words that say how strong a sign is: that goes in `intensite` or `severite`, not in `signe`.
const INTENSITY_WORDS: [&str; 7] = [
    "leger", "legere", "modere", "moderee", "severe", "fort", "forte",
];

/// The strengths of `severite`, as stored.
const SEVERITIES: [(&str, &str); 4] = [
    ("absent", "absent"),
    ("leger", "l\u{e9}ger"),
    ("modere", "mod\u{e9}r\u{e9}"),
    ("severe", "s\u{e9}v\u{e8}re"),
];

const CODE_STATUSES: [&str; 2] = ["verifie", "a_confirmer"];

fn clock(text: &str) -> bool {
    let bytes = text.as_bytes();
    bytes.len() == 5
        && bytes[2] == b':'
        && text[..2].parse::<u32>().is_ok_and(|h| h < 24)
        && text[3..].parse::<u32>().is_ok_and(|m| m < 60)
}

fn short_text(key: &str, value: &Value, max: usize) -> Result<String, Reject> {
    let Some(text) = value.as_str() else {
        return Err(reject("bad_text", format!("{key} must be text")));
    };
    if text.chars().count() > max || text.chars().any(|c| c.is_control() && c != '\n') {
        return Err(reject(
            "bad_text",
            format!("{key} is at most {max} characters, no control characters"),
        ));
    }
    Ok(text.trim().to_owned())
}

/// One record checked against the columns of its base, as the cells to store.
pub(super) fn validate(
    kind: &str,
    columns: &[BaseColumn],
    id: &str,
    data: &Map<String, Value>,
    source: &str,
) -> Result<Map<String, Value>, Reject> {
    if id.is_empty() || id.chars().count() > 100 || id.chars().any(char::is_control) {
        return Err(reject(
            "bad_id",
            "The id must be 1 to 100 characters without control characters",
        ));
    }
    let mut out = Map::new();
    for (key, value) in data {
        let Some(column) = columns.iter().find(|column| &column.name == key) else {
            return Err(reject(
                "unknown_field",
                format!("Unknown field \"{key}\" for {kind}"),
            ));
        };
        if value.is_null() {
            return Err(reject(
                "null_not_allowed",
                format!("{key} must not be null"),
            ));
        }
        let checked = match column.kind.as_str() {
            "date" => {
                let text = short_text(key, value, 10)?;
                chrono::NaiveDate::parse_from_str(&text, "%Y-%m-%d")
                    .map_err(|_| reject("bad_date", format!("{key} must be a date YYYY-MM-DD")))?;
                Value::String(text)
            }
            "integer" => match value.as_i64().or_else(|| {
                value
                    .as_f64()
                    .filter(|n| n.fract() == 0.0)
                    .map(|n| n as i64)
            }) {
                Some(number) => Value::from(number),
                None => {
                    return Err(reject(
                        "bad_number",
                        format!("{key} must be a whole number"),
                    ))
                }
            },
            "number" => match value.as_f64().filter(|n| n.is_finite()) {
                Some(_) => value.clone(),
                None => return Err(reject("bad_number", format!("{key} must be a number"))),
            },
            _ => Value::String(short_text(key, value, 1000)?),
        };
        out.insert(key.clone(), checked);
    }
    if columns.iter().any(|column| column.name == "origine_id") {
        match out.get("origine_id").and_then(Value::as_str) {
            Some(given) if given != id => {
                return Err(reject(
                    "id_mismatch",
                    "data.origine_id must equal the record id",
                ));
            }
            _ => {
                out.insert("origine_id".into(), id.into());
            }
        }
    }
    if columns.iter().any(|column| column.name == "source") && !out.contains_key("source") {
        out.insert("source".into(), source.into());
    }
    if let Some(time) = out.get("heure").and_then(Value::as_str) {
        if !time.is_empty() && !clock(time) {
            return Err(reject("bad_time", "heure must be HH:MM"));
        }
    }
    for column in columns.iter().filter(|column| column.required) {
        let present = out
            .get(&column.name)
            .is_some_and(|value| value.as_str().map_or(true, |text| !text.is_empty()));
        if !present {
            return Err(reject(
                "missing_field",
                format!("{} is required", column.name),
            ));
        }
    }
    if kind == "sign_v2" {
        sign_rules(&mut out)?;
    } else if let Some(valence) = out.get("valence").and_then(Value::as_i64) {
        if !(1..=7).contains(&valence) {
            return Err(reject("bad_valence", "valence must be between 1 and 7"));
        }
    }
    Ok(out)
}

/// The decisions kept for the signs journal: one concept in `signe`, strength elsewhere, a code
/// that says whether it was checked.
fn sign_rules(out: &mut Map<String, Value>) -> Result<(), Reject> {
    let sign = out
        .get("signe")
        .and_then(Value::as_str)
        .unwrap_or("")
        .to_owned();
    if sign.contains(',') {
        return Err(reject(
            "sign_not_single",
            "signe holds one concept: no comma (one record per sign)",
        ));
    }
    if plain(&sign)
        .split(|c: char| !c.is_alphanumeric())
        .any(|word| INTENSITY_WORDS.contains(&word))
    {
        return Err(reject(
            "sign_has_intensity",
            "signe holds no strength word (leger, modere, severe, fort): use intensite (0-10) or severite",
        ));
    }
    if let Some(strength) = out
        .get("severite")
        .and_then(Value::as_str)
        .filter(|text| !text.is_empty())
    {
        let key = plain(strength);
        match SEVERITIES.iter().find(|(plain_name, _)| *plain_name == key) {
            Some((_, stored)) => {
                out.insert("severite".into(), (*stored).into());
            }
            None => {
                return Err(reject(
                    "bad_severity",
                    "severite is absent, leger, modere or severe",
                ))
            }
        }
    }
    if let Some(intensity) = out.get("intensite").and_then(Value::as_f64) {
        if !(0.0..=10.0).contains(&intensity) {
            return Err(reject("bad_intensity", "intensite is between 0 and 10"));
        }
    }
    let code = out.get("code_snomed").and_then(Value::as_str).unwrap_or("");
    if !code.is_empty() && !(6..=18).contains(&code.len())
        || code.chars().any(|c| !c.is_ascii_digit())
    {
        return Err(reject("bad_code", "code_snomed is 6 to 18 digits"));
    }
    let status = out.get("statut_code").and_then(Value::as_str).unwrap_or("");
    if !status.is_empty() && !CODE_STATUSES.contains(&status) {
        return Err(reject(
            "bad_code_status",
            "statut_code is verifie or a_confirmer",
        ));
    }
    if !code.is_empty() && status.is_empty() {
        return Err(reject(
            "missing_field",
            "statut_code is required with a code_snomed",
        ));
    }
    Ok(())
}

/// Writes the records of the two journal kinds; the others are left to the model bases.
pub(super) fn run(
    ctx: &mut Context<'_>,
    records: &[Record],
    summary: &mut Summary,
    written: &mut Written,
) -> Result<(), WriteError> {
    let mut tables: [Option<Table>; 2] = [None, None];
    // The retired signs journal: its records go to "Symptômes".
    let mut symptoms: Option<Table> = None;
    // What this call already accepted, by journal: a twin inside the same batch is a replay.
    let mut accepted: [HashSet<&str>; 2] = [HashSet::new(), HashSet::new()];
    for (index, record) in records.iter().enumerate() {
        if !handles(&record.kind) {
            continue;
        }
        if record.kind == "sign_v2" {
            redirect_sign(ctx, index, record, summary, written, &mut symptoms)?;
            continue;
        }
        let slot = usize::from(record.kind == "mood");
        let Some(base) = find_base(ctx.state, ctx.account, ctx.space, base_name(&record.kind))
        else {
            let missing = reject(
                "base_missing",
                format!(
                    "The base \"{}\" does not exist in this space",
                    base_name(&record.kind)
                ),
            );
            summary.fail(missing.reason, error_entry(index, record, &missing));
            continue;
        };
        let values = match validate(
            &record.kind,
            &base.columns,
            &record.id,
            &record.data,
            ctx.source,
        ) {
            Ok(values) => values,
            Err(refused) => {
                summary.fail(refused.reason, error_entry(index, record, &refused));
                continue;
            }
        };
        summary.records_ok += 1;
        // Row origins also work for journals without an origine_id column. Check historical
        // rows so retiring or editing a row does not make the original event new again.
        let id = record.id.as_str();
        let existing = base.origin_row(JOURNAL_ORIGIN, id).is_some()
            || base.row_log.iter().any(|row| {
                row.values.get("origine_id").and_then(Value::as_str) == Some(id)
            })
            || accepted[slot].contains(id);
        if existing {
            // A replay returns the stored row untouched.
            summary.duplicates += 1;
            summary.identical += 1;
            written.rows.unchanged += 1;
            continue;
        }
        let table = tables[slot].get_or_insert_with(|| Table::from_base(base));
        table.insert(values, Some((JOURNAL_ORIGIN.into(), id.into())));
        accepted[slot].insert(id);
        written.rows.created += 1;
    }
    for table in tables.iter_mut().chain(std::iter::once(&mut symptoms)).flatten() {
        let events = table.take_events(ctx.account, ctx.space, ctx.author);
        if !events.is_empty() {
            ctx.store
                .append_batch(events)
                .map_err(|_| WriteError::Internal)?;
        }
    }
    Ok(())
}

/// A record of the retired signs journal, written to "Symptômes" with a warning.
fn redirect_sign(
    ctx: &Context<'_>,
    index: usize,
    record: &Record,
    summary: &mut Summary,
    written: &mut Written,
    symptoms: &mut Option<Table>,
) -> Result<(), WriteError> {
    let mut checked = Map::new();
    for (key, value) in &record.data {
        if !value.is_null() {
            checked.insert(key.clone(), value.clone());
        }
    }
    let refused = |summary: &mut Summary, reason: Reject| {
        summary.fail(reason.reason, error_entry(index, record, &reason));
    };
    if let Err(reason) = sign_rules(&mut checked) {
        refused(summary, reason);
        return Ok(());
    }
    if record.id.is_empty() || record.id.chars().count() > 100 || record.id.chars().any(char::is_control) {
        refused(summary, reject("bad_id", "The id must be 1 to 100 characters without control characters"));
        return Ok(());
    }
    checked.insert("origine_id".into(), record.id.clone().into());
    let mapped = match super::legacy::symptom_from_legacy(&checked, &record.id, ctx.source, "sign_v2") {
        Ok(mapped) => mapped,
        Err(message) => {
            refused(summary, reject("bad_text", message));
            return Ok(());
        }
    };
    summary.records_ok += 1;
    let table = match symptoms {
        Some(table) => table,
        None => symptoms.insert(ensure_table(ctx, SYMPTOMS, SYMPTOM_COLUMNS)?),
    };
    let key = record.id.clone();
    let change = table.upsert(
        |row| {
            row.get("id_entree").and_then(Value::as_str) == Some(key.as_str())
                && row.get("source").and_then(Value::as_str) == mapped.get("source").and_then(Value::as_str)
        },
        |_| mapped.clone(),
    );
    written.rows.tally(change);
    summary.warn(super::legacy::Retired::SignsV2.warning().replace("the row was", "the records were"));
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn col(name: &str, kind: &str, required: bool) -> BaseColumn {
        BaseColumn {
            name: name.into(),
            kind: kind.into(),
            required,
        }
    }

    fn signs() -> Vec<BaseColumn> {
        vec![
            col("date", "date", true),
            col("heure", "text", false),
            col("signe", "text", true),
            col("code_snomed", "text", false),
            col("statut_code", "text", false),
            col("severite", "text", false),
            col("intensite", "number", false),
            col("source", "text", false),
            col("origine_id", "text", false),
        ]
    }

    fn check(data: Value) -> Result<Map<String, Value>, Reject> {
        validate("sign_v2", &signs(), "e1", data.as_object().unwrap(), "app")
    }

    #[test]
    fn a_sign_is_kept_with_its_id_and_source() {
        let row = check(json!({"date": "2026-01-05", "signe": "fatigue", "code_snomed": "84229001", "statut_code": "verifie", "severite": "mod\u{e9}r\u{e9}"})).unwrap();
        assert_eq!(row["origine_id"], "e1");
        assert_eq!(row["source"], "app");
        assert_eq!(row["severite"], "mod\u{e9}r\u{e9}");
    }

    #[test]
    fn the_locked_decisions_are_refused() {
        for (data, reason) in [
            (
                json!({"date": "2026-01-05", "signe": "fatigue, stress"}),
                "sign_not_single",
            ),
            (
                json!({"date": "2026-01-05", "signe": "fatigue sévère"}),
                "sign_has_intensity",
            ),
            (
                json!({"date": "2026-01-05", "signe": "Douleur Forte"}),
                "sign_has_intensity",
            ),
            (
                json!({"date": "2026-01-05", "signe": "fatigue", "severite": "enorme"}),
                "bad_severity",
            ),
            (
                json!({"date": "2026-01-05", "signe": "fatigue", "intensite": 11}),
                "bad_intensity",
            ),
            (
                json!({"date": "2026-01-05", "signe": "fatigue", "code_snomed": "84229001"}),
                "missing_field",
            ),
            (
                json!({"date": "2026-01-05", "signe": "fatigue", "code_snomed": "abc"}),
                "bad_code",
            ),
            (
                json!({"date": "2026-01-05", "signe": "fatigue", "statut_code": "peut-etre"}),
                "bad_code_status",
            ),
            (
                json!({"date": "05/01/2026", "signe": "fatigue"}),
                "bad_date",
            ),
            (json!({"date": "2026-01-05"}), "missing_field"),
            (
                json!({"date": "2026-01-05", "signe": "fatigue", "heure": "25:00"}),
                "bad_time",
            ),
            (
                json!({"date": "2026-01-05", "signe": "fatigue", "inconnu": 1}),
                "unknown_field",
            ),
            (
                json!({"date": "2026-01-05", "signe": "fatigue", "origine_id": "autre"}),
                "id_mismatch",
            ),
        ] {
            let refused = check(data.clone())
                .err()
                .unwrap_or_else(|| panic!("{data} accepted"));
            assert_eq!(refused.reason, reason, "{data}");
        }
    }

    #[test]
    fn a_word_that_only_contains_a_strength_word_is_fine() {
        assert!(check(json!({"date": "2026-01-05", "signe": "effort"})).is_ok());
        assert!(check(json!({"date": "2026-01-05", "signe": "comfortable"})).is_ok());
    }

    #[test]
    fn a_mood_needs_its_required_columns() {
        let columns = vec![
            col("date", "date", true),
            col("type", "text", true),
            col("valence", "integer", true),
            col("source", "text", false),
        ];
        let ok = json!({"date": "2026-01-05", "type": "moment", "valence": 2});
        assert!(validate("mood", &columns, "m1", ok.as_object().unwrap(), "app").is_ok());
        let no_valence = json!({"date": "2026-01-05", "type": "moment"});
        assert_eq!(
            validate(
                "mood",
                &columns,
                "m1",
                no_valence.as_object().unwrap(),
                "app"
            )
            .err()
            .unwrap()
            .reason,
            "missing_field"
        );
        for bad in [0, 8, -1] {
            let out_of_range = json!({"date": "2026-01-05", "type": "moment", "valence": bad});
            assert_eq!(
                validate("mood", &columns, "m1", out_of_range.as_object().unwrap(), "app")
                    .err()
                    .unwrap()
                    .reason,
                "bad_valence"
            );
        }
        let top = json!({"date": "2026-01-05", "type": "moment", "valence": 7});
        assert!(validate("mood", &columns, "m1", top.as_object().unwrap(), "app").is_ok());
        let decimal = json!({"date": "2026-01-05", "type": "moment", "valence": 1.5});
        assert_eq!(
            validate("mood", &columns, "m1", decimal.as_object().unwrap(), "app")
                .err()
                .unwrap()
                .reason,
            "bad_number"
        );
    }

}
