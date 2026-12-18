//! Pure, deterministic mapping of one raw record to a delta on a base row.

use super::model::{self, ColumnKind};
use serde_json::{Map, Number, Value};

pub(super) const KINDS: [&str; 5] = ["vitals_day", "sleep_night", "body", "workout", "symptom"];

#[derive(Clone, Copy, PartialEq, Eq, Hash)]
pub(super) enum Target {
    Daily,
    Activity,
    Symptom,
}

/// Why a record was refused: a stable reason code (the key of `errors_by_kind`) and a message.
#[derive(Debug, PartialEq, Eq)]
pub(super) struct Reject {
    pub reason: &'static str,
    pub message: String,
}

fn reject(reason: &'static str, message: impl Into<String>) -> Reject {
    Reject {
        reason,
        message: message.into(),
    }
}

pub(super) struct Delta {
    pub target: Target,
    /// The date of a day row, the record id of a workout.
    pub key: String,
    pub kind: &'static str,
    /// Column values; null clears the column.
    pub values: Map<String, Value>,
    /// Unknown keys; null removes the key.
    pub extra: Map<String, Value>,
    pub unknown: Vec<String>,
    /// Keys of a day that are not kept (identity, or of no use): named in the summary, never stored.
    pub dropped: Vec<String>,
    /// Integer fields that held a decimal number and were rounded to the nearest whole number.
    pub rounded: u64,
}

/// Whether a key of a day goes to `extra`. Everything does (blood pressure, glucose, temperature,
/// steadiness, height, exercise time ...) except the keys of the blacklist [`is_identity_key`]:
/// a measure the model does not know is kept, an identity key is not.
pub(super) fn keeps_extra(key: &str) -> bool {
    !is_identity_key(key)
}

/// Keys that say who the person is, or free text of the source, whatever their prefix
/// (`body.` ...) and their spelling: the key is lower-cased, stripped of accents and of every
/// separator (`_`, `-`, space, `.`), then searched for the words below. Date of birth, sex and
/// gender, skin type or tone, blood type or group, wheelchair use and free notes. A blacklist: any
/// other key is a measure and is kept (blood pressure and glucose, heart rate, sleep, steps ...).
pub(super) fn is_identity_key(key: &str) -> bool {
    let flat: String = key
        .chars()
        .flat_map(char::to_lowercase)
        .map(|c| match c {
            '\u{e0}' | '\u{e2}' | '\u{e4}' => 'a',
            '\u{e7}' => 'c',
            '\u{e8}' | '\u{e9}' | '\u{ea}' | '\u{eb}' => 'e',
            '\u{ee}' | '\u{ef}' => 'i',
            '\u{f4}' | '\u{f6}' => 'o',
            '\u{f9}' | '\u{fb}' | '\u{fc}' => 'u',
            other => other,
        })
        .filter(|c| c.is_alphanumeric())
        .collect();
    const WORDS: &[&str] = &[
        "birth", "naissance", "sex", "gender", "genre", "skintype", "skintone", "skincolo", "fitzpatrick", "phototype", "typedepeau",
        "typepeau", "teintedepeau", "bloodtype", "bloodgroup", "groupesanguin", "groupsanguin", "typesanguin", "wheelchair", "fauteuil",
        "note", "comment", "memo", "remarque", "freetext",
    ];
    WORDS.iter().any(|word| flat.contains(word))
}

type Mapping = [(&'static str, &'static str)];

const SLEEP: &Mapping = &[
    ("sleep_total_h", "sommeil_total_h"),
    ("sleep_deep_h", "sommeil_profond_h"),
    ("sleep_rem_h", "sommeil_paradoxal_h"),
    ("sleep_core_h", "sommeil_leger_h"),
    ("sleep_awake_h", "sommeil_eveil_h"),
    ("sleep_start_local_h", "coucher_h"),
    ("sleep_end_local_h", "lever_h"),
];

const DAY: &Mapping = &[
    ("steps", "pas"),
    ("distance_walking_running", "distance_km"),
    ("active_kcal", "kcal_actives"),
    ("basal_energy_burned", "kcal_repos"),
    ("exercise_min", "minutes_exercice"),
    ("apple_stand_hour_count", "heures_debout"),
    ("resting_heart_rate_bpm", "fc_repos"),
    ("heart_rate", "fc_moy"),
    ("heart_rate_min", "fc_min"),
    ("heart_rate_max", "fc_max"),
    ("walking_heart_rate_bpm", "fc_marche"),
    ("hrv_sdnn_ms", "vfc_ms"),
    ("spo2_pct", "spo2_pct"),
    ("respiratory_rate_per_min", "frequence_respiratoire"),
    ("wrist_temp_c", "temp_poignet_c"),
    ("time_in_daylight", "lumiere_jour_min"),
    ("walking_speed", "vitesse_marche_kmh"),
    ("walking_asymmetry_percentage", "asymetrie_marche_pct"),
];

const BODY: &Mapping = &[("weight_kg", "poids_kg")];

const WORKOUT: &Mapping = &[
    ("duration_min", "duree_min"),
    ("distance_km", "distance_km"),
    ("energy_kcal", "kcal"),
    ("avg_hr_bpm", "fc_moy"),
    ("max_hr_bpm", "fc_max"),
];

pub(super) fn normalize(kind: &str, id: &str, data: &Map<String, Value>) -> Result<Delta, Reject> {
    if id.is_empty() || id.chars().count() > 100 || id.chars().any(char::is_control) {
        return Err(reject(
            "bad_id",
            "The id must be 1 to 100 characters without control characters",
        ));
    }
    match kind {
        "vitals_day" => daily("vitals_day", id, data, &[DAY, SLEEP]),
        "sleep_night" => daily("sleep_night", id, data, &[SLEEP]),
        "body" => daily("body", id, data, &[BODY]),
        "workout" => workout(id, data),
        "symptom" => symptom(id, data),
        other => Err(reject("unknown_type", format!("Unknown kind \"{other}\""))),
    }
}

fn daily(
    kind: &'static str,
    id: &str,
    data: &Map<String, Value>,
    tables: &[&Mapping],
) -> Result<Delta, Reject> {
    let date = match data.get("date") {
        Some(Value::String(date)) => date.as_str(),
        Some(Value::Null) | None => id,
        Some(_) => return Err(reject("bad_date", "date must be text YYYY-MM-DD")),
    };
    midnight(date)
        .ok_or_else(|| reject("bad_date", format!("\"{date}\" is not a date YYYY-MM-DD")))?;
    if kind != "body" && date != id {
        return Err(reject(
            "id_mismatch",
            format!("The id \"{id}\" must equal the date \"{date}\""),
        ));
    }
    let mut delta = Delta {
        target: Target::Daily,
        key: date.to_owned(),
        kind,
        values: Map::new(),
        extra: Map::new(),
        unknown: Vec::new(),
        dropped: Vec::new(),
        rounded: 0,
    };
    delta.values.insert("date".into(), date.into());
    for (key, value) in data {
        if key == "date" {
            continue;
        }
        let column = tables
            .iter()
            .flat_map(|table| table.iter())
            .find(|(raw, _)| raw == key)
            .map(|(_, column)| *column);
        match column {
            Some(column) => {
                let kind = model::daily_kind(column).unwrap_or(ColumnKind::Number);
                let (value, rounded) = typed(kind, key, value)?;
                delta.rounded += u64::from(rounded);
                delta.values.insert(column.into(), value);
            }
            None if !keeps_extra(key) => delta.dropped.push(key.clone()),
            None => {
                let name = if kind == "vitals_day" {
                    key.clone()
                } else {
                    format!("{kind}.{key}")
                };
                delta.unknown.push(name.clone());
                delta.extra.insert(name, value.clone());
            }
        }
    }
    Ok(delta)
}

/// Intensity levels of a symptom, from none to severe.
pub(super) const INTENSITIES: [&str; 4] = ["absent", "leger", "modere", "severe"];

fn symptom(id: &str, data: &Map<String, Value>) -> Result<Delta, Reject> {
    for (key, value) in data {
        if !matches!(key.as_str(), "at" | "category" | "intensity" | "label" | "note") {
            return Err(reject("unknown_field", format!("Unknown field \"{key}\" for a symptom")));
        }
        if value.is_null() {
            return Err(reject("null_not_allowed", format!("{key} must not be null")));
        }
    }
    let required = |key: &str| -> Result<&str, Reject> {
        text(data, key)?.ok_or_else(|| reject("missing_field", format!("{key} is required")))
    };
    let at = required("at")?;
    if at.len() < 25 && !at.ends_with('Z') {
        return Err(reject("bad_timestamp", "at needs a UTC offset (+HH:MM or Z)"));
    }
    let (date, _) = parse_instant(at).map_err(|message| reject("bad_timestamp", message))?;
    let category = required("category")?;
    let slug = !category.is_empty()
        && category.chars().count() <= 40
        && category.chars().all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '_');
    if !slug {
        return Err(reject("bad_category", "category is 1 to 40 characters of [a-z0-9_]"));
    }
    let intensity = required("intensity")?;
    if !INTENSITIES.contains(&intensity) {
        return Err(reject("bad_intensity", "intensity is absent, leger, modere or severe"));
    }
    let short = |key: &str, max: usize| -> Result<Option<String>, Reject> {
        match text(data, key)? {
            Some(value) if value.chars().count() > max || value.chars().any(|c| c.is_control() && c != '\n') => {
                Err(reject("bad_text", format!("{key} is at most {max} characters, no control characters")))
            }
            Some(value) => Ok(Some(value.to_owned())),
            None => Ok(None),
        }
    };
    let label = short("label", 100)?;
    let note = short("note", 500)?;
    let mut delta = Delta {
        target: Target::Symptom,
        key: id.to_owned(),
        kind: "symptom",
        values: Map::new(),
        extra: Map::new(),
        unknown: Vec::new(),
        dropped: Vec::new(),
        rounded: 0,
    };
    delta.values.insert("id_entree".into(), id.into());
    delta.values.insert("date".into(), date.into());
    delta.values.insert("instant".into(), at.into());
    delta.values.insert("categorie".into(), category.into());
    delta.values.insert("intensite".into(), intensity.into());
    if let Some(label) = label {
        delta.values.insert("libelle".into(), label.into());
    }
    if let Some(note) = note {
        delta.values.insert("note".into(), note.into());
    }
    Ok(delta)
}

fn workout(id: &str, data: &Map<String, Value>) -> Result<Delta, Reject> {
    if let Some(value) = data.get("id") {
        if value.as_str() != Some(id) {
            return Err(reject("id_mismatch", "data.id must equal the record id"));
        }
    }
    let start = text(data, "start")?;
    if let Some(end) = text(data, "end")? {
        parse_instant(end).map_err(|message| reject("bad_timestamp", message))?;
    }
    let date = match start {
        Some(start) => {
            parse_instant(start)
                .map_err(|message| reject("bad_timestamp", message))?
                .0
        }
        None => {
            let date = text(data, "date")?
                .ok_or_else(|| reject("missing_date", "A workout needs a start or a date"))?;
            midnight(date).ok_or_else(|| {
                reject("bad_date", format!("\"{date}\" is not a date YYYY-MM-DD"))
            })?;
            date.to_owned()
        }
    };
    let mut delta = Delta {
        target: Target::Activity,
        key: id.to_owned(),
        kind: "workout",
        values: Map::new(),
        extra: Map::new(),
        unknown: Vec::new(),
        dropped: Vec::new(),
        rounded: 0,
    };
    delta.values.insert("id_seance".into(), id.into());
    delta.values.insert("date".into(), date.into());
    for (key, value) in data {
        let text_column = match key.as_str() {
            "id" | "date" => continue,
            "start" => Some("debut"),
            "end" => Some("fin"),
            "type" => Some("type"),
            _ => None,
        };
        if let Some(column) = text_column {
            if !value.is_string() && !value.is_null() {
                return Err(reject("bad_field_type", format!("{key} must be text")));
            }
            delta.values.insert(column.into(), value.clone());
        } else if let Some((_, column)) = WORKOUT.iter().find(|(raw, _)| raw == key) {
            let (value, rounded) = typed(ColumnKind::Number, key, value)?;
            delta.rounded += u64::from(rounded);
            delta.values.insert((*column).into(), value);
        } else {
            delta.unknown.push(key.clone());
            delta.extra.insert(key.clone(), value.clone());
        }
    }
    Ok(delta)
}

fn text<'a>(data: &'a Map<String, Value>, key: &str) -> Result<Option<&'a str>, Reject> {
    match data.get(key) {
        Some(Value::String(text)) => Ok(Some(text)),
        Some(Value::Null) | None => Ok(None),
        Some(_) => Err(reject("bad_field_type", format!("{key} must be text"))),
    }
}

/// A column value from a raw one, and whether it was rounded. A whole-number column takes a
/// decimal and rounds it to the nearest integer (half away from zero); it refuses what is not
/// a number and any negative number. A number column takes any finite number.
fn typed(kind: ColumnKind, key: &str, value: &Value) -> Result<(Value, bool), Reject> {
    if value.is_null() {
        return Ok((Value::Null, false));
    }
    let number = value.as_f64().filter(|number| number.is_finite());
    if kind != ColumnKind::Integer {
        return number
            .and_then(Number::from_f64)
            .map(|number| (Value::Number(number), false))
            .ok_or_else(|| reject("not_a_number", format!("{key} must be a finite number")));
    }
    let Some(number) = number else {
        return Err(reject("not_a_number", format!("{key} must be a number")));
    };
    if number < 0.0 {
        return Err(reject(
            "negative_number",
            format!("{key} must not be negative"),
        ));
    }
    if number >= 9e15 {
        return Err(reject("out_of_range", format!("{key} is too large")));
    }
    // A non-negative number far below the i64 range, so the cast is exact.
    let whole = number.round() as i64;
    Ok((Value::from(whole), number.fract() != 0.0))
}

/// `2026-01-06T12:14:09+01:00` gives its local date and its Unix time.
pub(super) fn parse_instant(text: &str) -> Result<(String, i64), String> {
    let bad = || format!("\"{text}\" is not a timestamp YYYY-MM-DDTHH:MM:SS[+HH:MM]");
    let bytes = text.as_bytes();
    if !text.is_ascii() || bytes.len() < 19 || bytes[10] != b'T' {
        return Err(bad());
    }
    let date = &text[..10];
    let number = |range: std::ops::Range<usize>| {
        if text[range.clone()].bytes().all(|b| b.is_ascii_digit()) {
            text[range].parse::<i64>().map_err(|_| bad())
        } else {
            Err(bad())
        }
    };
    let (hour, minute, second) = (number(11..13)?, number(14..16)?, number(17..19)?);
    if bytes[13] != b':' || bytes[16] != b':' || hour > 23 || minute > 59 || second > 60 {
        return Err(bad());
    }
    let offset = match &text[19..] {
        "" | "Z" => 0,
        rest if rest.len() == 6 && rest.as_bytes()[3] == b':' => {
            let sign = match rest.as_bytes()[0] {
                b'+' => 1,
                b'-' => -1,
                _ => return Err(bad()),
            };
            let hours = number_in(rest, 1..3).ok_or_else(bad)?;
            let minutes = number_in(rest, 4..6).ok_or_else(bad)?;
            if hours > 14 || minutes > 59 {
                return Err(bad());
            }
            sign * (hours * 3600 + minutes * 60)
        }
        _ => return Err(bad()),
    };
    let at = midnight(date).ok_or_else(bad)? + hour * 3600 + minute * 60 + second - offset;
    Ok((date.to_owned(), at))
}

fn number_in(text: &str, range: std::ops::Range<usize>) -> Option<i64> {
    let part = text.get(range)?;
    if part.bytes().all(|b| b.is_ascii_digit()) {
        part.parse().ok()
    } else {
        None
    }
}

/// Unix seconds of 00:00 UTC on a valid `YYYY-MM-DD` date.
pub(super) fn midnight(date: &str) -> Option<i64> {
    let bytes = date.as_bytes();
    if !date.is_ascii() || bytes.len() != 10 || bytes[4] != b'-' || bytes[7] != b'-' {
        return None;
    }
    let digits = |range: std::ops::Range<usize>| {
        let part = &date[range];
        part.bytes()
            .all(|byte| byte.is_ascii_digit())
            .then(|| part.parse::<i64>().ok())
            .flatten()
    };
    let (year, month, day) = (digits(0..4)?, digits(5..7)?, digits(8..10)?);
    let leap = year % 4 == 0 && (year % 100 != 0 || year % 400 == 0);
    let days = match month {
        1 | 3 | 5 | 7 | 8 | 10 | 12 => 31,
        4 | 6 | 9 | 11 => 30,
        2 if leap => 29,
        2 => 28,
        _ => return None,
    };
    if !(1..=days).contains(&day) {
        return None;
    }
    let year = if month <= 2 { year - 1 } else { year };
    let era = year.div_euclid(400);
    let year_of_era = year - era * 400;
    let day_of_year = (153 * (month + if month > 2 { -3 } else { 9 }) + 2) / 5 + day - 1;
    let day_of_era = year_of_era * 365 + year_of_era / 4 - year_of_era / 100 + day_of_year;
    Some((era * 146_097 + day_of_era - 719_468) * 86_400)
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    #[test]
    fn a_symptom_instant_needs_a_valid_offset() {
        let at = |text: &str| {
            let data = serde_json::json!({"at": text, "category": "x", "intensity": "leger"});
            super::normalize("symptom", "a", data.as_object().unwrap()).is_ok()
        };
        for good in ["2026-01-05T08:30:00Z", "2026-01-05T08:30:00+01:00", "2026-01-05T08:30:00-05:00"] {
            assert!(at(good), "{good}");
        }
        for bad in ["2026-01-05T08:30:00", "2026-01-05T08:30:00+15:00", "2026-01-05T08:30:00+01:60", "2026-01-05T08:30:00+1:00", "2026-01-05T08:30:00+0100", "2026-01-05T08:30:00.5Z", "2026-01-05T08:30:00+0é:00", "2026-01-05"] {
            assert!(!at(bad), "{bad}");
        }
    }

    #[test]
    fn a_symptom_needs_its_fields_and_refuses_the_rest() {
        let data = |value: serde_json::Value| value.as_object().unwrap().clone();
        let ok = data(serde_json::json!({"at":"2026-01-05T08:30:00+01:00","category":"douleur","intensity":"modere"}));
        let delta = super::normalize("symptom", "a", &ok).unwrap();
        assert_eq!(delta.values["date"], "2026-01-05");
        assert_eq!(delta.values["intensite"], "modere");
        for bad in [
            serde_json::json!({"at":"2026-01-05T08:30:00+01:00","category":"douleur"}),
            serde_json::json!({"at":"2026-01-05T08:30:00+01:00","category":"douleur","intensity":"fort"}),
            serde_json::json!({"at":"2026-01-05T08:30:00+01:00","category":"Dou leur","intensity":"leger"}),
            serde_json::json!({"at":"2026-01-05T08:30:00+01:00","category":"x","intensity":"leger","note":null}),
            serde_json::json!({"at":"2026-01-05T08:30:00+01:00","category":"x","intensity":"leger","autre":1}),
        ] {
            assert!(super::normalize("symptom", "a", &data(bad)).is_err());
        }
    }

    #[test]
    fn a_workout_heart_rate_lands_in_its_columns_under_a_stable_key() {
        let data = serde_json::json!({"start": "2026-01-05T08:30:00+01:00", "type": "running", "avg_hr_bpm": 142.5, "max_hr_bpm": 156});
        let first = normalize("workout", "w1", data.as_object().unwrap()).unwrap();
        let again = normalize("workout", "w1", data.as_object().unwrap()).unwrap();
        assert_eq!(first.values["fc_moy"], 142.5);
        assert_eq!(first.values["fc_max"], 156.0);
        // The key of the row is the workout id: a re-sent record is the same row, not a new one.
        assert_eq!((first.key.as_str(), again.key.as_str()), ("w1", "w1"));
        assert_eq!(first.values, again.values);
    }

    use super::*;

    fn vitals(steps: Value) -> Result<Delta, Reject> {
        let data = serde_json::json!({"steps": steps, "heart_rate": 61.5});
        normalize("vitals_day", "2026-01-05", data.as_object().unwrap())
    }

    #[test]
    fn integer_fields_round_decimals_to_the_nearest() {
        for (raw, want, rounded) in [
            (serde_json::json!(7212), 7212, 0),
            (serde_json::json!(7212.0), 7212, 0),
            (serde_json::json!(7212.4), 7212, 1),
            (serde_json::json!(7212.5), 7213, 1),
            (serde_json::json!(0.2), 0, 1),
        ] {
            let delta = vitals(raw.clone()).unwrap();
            assert_eq!(delta.values["pas"], want, "{raw}");
            // heart_rate is a number column: kept as is, never counted.
            assert_eq!(delta.values["fc_moy"], 61.5);
            assert_eq!(delta.rounded, rounded, "{raw}");
        }
    }

    #[test]
    fn refusals_carry_a_stable_reason() {
        let reason = |kind: &str, id: &str, data: Value| {
            normalize(kind, id, data.as_object().unwrap())
                .err()
                .map(|refused| refused.reason)
        };
        let day = "2026-01-05";
        assert_eq!(
            reason("vitals_day", day, serde_json::json!({"steps": "x"})),
            Some("not_a_number")
        );
        assert_eq!(
            reason("vitals_day", day, serde_json::json!({"steps": -1})),
            Some("negative_number")
        );
        assert_eq!(
            reason("vitals_day", "2026-13-40", serde_json::json!({})),
            Some("bad_date")
        );
        assert_eq!(
            reason("vitals_day", day, serde_json::json!({"date": "2026-01-06"})),
            Some("id_mismatch")
        );
        assert_eq!(
            reason("event", "x", serde_json::json!({})),
            Some("unknown_type")
        );
        assert_eq!(
            reason("workout", "w", serde_json::json!({})),
            Some("missing_date")
        );
        assert_eq!(
            reason("workout", "w", serde_json::json!({"start": "soon"})),
            Some("bad_timestamp")
        );
        assert_eq!(
            reason("workout", "w", serde_json::json!({"date": day, "type": 3})),
            Some("bad_field_type")
        );
    }

    #[test]
    fn integer_fields_refuse_text_negatives_and_absurd_values() {
        for raw in [
            serde_json::json!("many"),
            serde_json::json!(true),
            serde_json::json!([1]),
            serde_json::json!(-1),
            serde_json::json!(-0.4),
            serde_json::json!(1e300),
        ] {
            assert!(vitals(raw.clone()).is_err(), "{raw}");
        }
        assert_eq!(vitals(Value::Null).unwrap().rounded, 0);
        // A number column still accepts a negative.
        let data = serde_json::json!({"wrist_temp_c": -1.5});
        let delta = normalize("vitals_day", "2026-01-05", data.as_object().unwrap()).unwrap();
        assert_eq!(delta.values["temp_poignet_c"], -1.5);
    }

    #[test]
    fn midnight_matches_known_dates() {
        assert_eq!(midnight("1970-01-01"), Some(0));
        assert_eq!(midnight("2026-01-05"), Some(1_767_571_200));
        assert_eq!(midnight("2026-02-30"), None);
        assert_eq!(midnight("2026-1-05"), None);
    }

    #[test]
    fn instants_apply_their_offset() {
        assert_eq!(
            parse_instant("2026-01-06T12:14:09+01:00"),
            Ok((
                "2026-01-06".to_owned(),
                1_767_571_200 + 86_400 + 11 * 3600 + 14 * 60 + 9
            ))
        );
        assert!(parse_instant("2026-01-06 midi").is_err());
    }
}
