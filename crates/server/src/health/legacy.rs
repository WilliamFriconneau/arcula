// SPDX-License-Identifier: AGPL-3.0-only
//! The retired journals: where their rows go now.
//!
//! One table per data type. The two signs journals ("Journal des signes et symptômes" and
//! "Journal des signes v2") are replaced by "Symptômes" (a category after the Apple model and a
//! four level severity); the training log v1 is replaced by v2. A write that still targets a
//! retired base is redirected, with a warning, and never lost. The same mapping serves the
//! migration of the rows already stored (see `health_migrate`).

use super::model::{self, SYMPTOMS, SYMPTOM_COLUMNS};
use super::table::Table;
use arcula_core::{Base, NewEvent, State};
use serde_json::{json, Map, Value};

type Row = Map<String, Value>;

/// The journal of signs of the first generation.
pub(crate) const SIGNS_V1: &str = "Journal des signes et sympt\u{f4}mes";
pub(crate) const SIGNS_V2: &str = "Journal des signes v2";
pub(crate) const TRAINING_V1: &str = "Carnet d'entra\u{ee}nement v1";
pub(crate) const TRAINING_V2: &str = "Carnet d'entra\u{ee}nement v2";

pub(crate) fn symptoms_name() -> &'static str {
    SYMPTOMS
}

/// Lower case without accents, with a plain apostrophe, to compare names.
pub(crate) fn same_name(left: &str, right: &str) -> bool {
    let plain = |text: &str| crate::rules::norm(&text.replace('\u{2019}', "'")).trim().to_owned();
    plain(left) == plain(right)
}

/// Where the rows of a retired base go, by the name of the base.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) enum Retired {
    SignsV1,
    SignsV2,
    TrainingV1,
}

pub(crate) fn retired(name: &str) -> Option<Retired> {
    if same_name(name, SIGNS_V1) {
        Some(Retired::SignsV1)
    } else if same_name(name, SIGNS_V2) {
        Some(Retired::SignsV2)
    } else if same_name(name, TRAINING_V1) {
        Some(Retired::TrainingV1)
    } else {
        None
    }
}

impl Retired {
    pub(crate) fn target(self) -> &'static str {
        match self {
            Self::SignsV1 | Self::SignsV2 => SYMPTOMS,
            Self::TrainingV1 => TRAINING_V2,
        }
    }

    /// The `origine` suffix of the rows that come from this base.
    pub(crate) fn kind(self) -> &'static str {
        match self {
            Self::SignsV1 => "sign_v1",
            Self::SignsV2 => "sign_v2",
            Self::TrainingV1 => "training_v1",
        }
    }

    pub(crate) fn warning(self) -> String {
        format!(
            "The base \"{}\" is retired: the row was written to \"{}\" instead.",
            match self {
                Self::SignsV1 => SIGNS_V1,
                Self::SignsV2 => SIGNS_V2,
                Self::TrainingV1 => TRAINING_V1,
            },
            self.target()
        )
    }
}

// ---------------------------------------------------------------------------
// Signs journals to "Symptômes"
// ---------------------------------------------------------------------------

/// The key of `extra` that keeps the severity word the migration could not map: the cell of the
/// severity stays empty (there is no fifth level) and the word of the source is kept here.
pub(crate) const ORIGINAL_SEVERITY: &str = "severite_origine";

/// The level of a word, by an explicit table: faible and légère are light, modérée is moderate,
/// importante, élevée, forte and grave are severe, absente is absent. Any other word has no level.
pub(crate) fn level_of_word(word: &str) -> Option<&'static str> {
    match crate::rules::norm(word).trim() {
        "absent" | "absente" | "aucun" | "aucune" | "none" | "not_present" => Some("absent"),
        "leger" | "legere" | "faible" | "mild" => Some("leger"),
        "modere" | "moderee" | "moyen" | "moyenne" | "moderate" => Some("modere"),
        "severe" | "fort" | "forte" | "intense" | "importante" | "important" | "elevee" | "eleve" | "grave" => Some("severe"),
        _ => None,
    }
}

/// The severity word of a migrated row that has no level and was kept as it was, if any.
pub(crate) fn kept_severity(row: &Row) -> Option<String> {
    let extra: Value = serde_json::from_str(row.get("extra")?.as_str()?).ok()?;
    extra.get(ORIGINAL_SEVERITY).map(text_of)
}

/// The level of an intensity from 0 to 10: 0 absent, 1 to 3 light, 4 to 6 moderate, 7 to 10 severe.
pub(crate) fn level_of_number(value: f64) -> Option<&'static str> {
    match value {
        v if !v.is_finite() || !(0.0..=10.0).contains(&v) => None,
        v if v < 0.5 => Some("absent"),
        v if v <= 3.5 => Some("leger"),
        v if v <= 6.5 => Some("modere"),
        _ => Some("severe"),
    }
}

/// The category of a sign after the Apple model (the identifiers of the category types of
/// symptoms), by the French word of the sign. A sign that has no Apple type keeps its own
/// name as a slug: nothing is lost.
pub(crate) fn category_of(sign: &str) -> String {
    const KNOWN: &[(&[&str], &str)] = &[
        (&["fatigue", "fatigue generale"], "fatigue"),
        (&["mal de tete", "maux de tete", "cephalee", "migraine"], "headache"),
        (&["fievre"], "fever"),
        (&["nausee", "nausees"], "nausea"),
        (&["vomissement", "vomissements"], "vomiting"),
        (&["toux"], "coughing"),
        (&["mal de dos", "douleur lombaire", "lombalgie", "douleurs lombaires"], "lower_back_pain"),
        (&["frissons", "frisson"], "chills"),
        (&["palpitations", "palpitation"], "rapid_pounding_or_fluttering_heartbeat"),
        (&["vertige", "vertiges", "etourdissement", "etourdissements"], "dizziness"),
        (&["diarrhee"], "diarrhea"),
        (&["constipation"], "constipation"),
        (&["ballonnements", "ballonnement"], "bloating"),
        (&["crampes abdominales", "douleur abdominale", "mal au ventre", "douleurs abdominales"], "abdominal_cramps"),
        (&["brulures d'estomac", "reflux", "brulure d'estomac"], "heartburn"),
        (&["essoufflement", "souffle court"], "shortness_of_breath"),
        (&["mal de gorge", "gorge irritee"], "sore_throat"),
        (&["nez qui coule", "rhinorrhee"], "runny_nose"),
        (&["nez bouche", "congestion nasale", "congestion"], "sinus_congestion"),
        (&["eternuements", "eternuement"], "sneezing"),
        (&["douleur thoracique", "douleurs thoraciques", "oppression thoracique"], "chest_tightness_or_pain"),
        (&["perte d'odorat", "perte de l'odorat"], "loss_of_smell"),
        (&["perte de gout", "perte du gout"], "loss_of_taste"),
        (&["sueurs nocturnes"], "night_sweats"),
        (&["bouffees de chaleur"], "hot_flashes"),
        (&["douleurs pelviennes", "douleur pelvienne"], "pelvic_pain"),
        (&["acne"], "acne"),
        (&["peau seche", "secheresse cutanee"], "dry_skin"),
        (&["perte de cheveux", "chute de cheveux"], "hair_loss"),
        (&["courbatures", "douleurs musculaires", "douleurs diffuses"], "generalized_body_ache"),
        (&["troubles du sommeil", "insomnie"], "sleep_changes"),
        (&["changements d'humeur", "irritabilite"], "mood_changes"),
        (&["perte d'appetit", "changement d'appetit", "appetit"], "appetite_changes"),
        (&["evanouissement", "malaise"], "fainting"),
        (&["sifflement", "sifflements"], "wheezing"),
        (&["douleur aux seins", "douleurs mammaires"], "breast_pain"),
        (&["trou de memoire", "troubles de la memoire"], "memory_lapse"),
        (&["battement saute", "extrasystole", "extrasystoles"], "skipped_heartbeat"),
    ];
    let plain = crate::rules::norm(&sign.replace('\u{2019}', "'")).trim().to_owned();
    if let Some((_, slug)) = KNOWN.iter().find(|(words, _)| words.contains(&plain.as_str())) {
        return (*slug).to_owned();
    }
    let mut slug = String::new();
    for c in plain.chars() {
        if c.is_ascii_alphanumeric() {
            slug.push(c);
        } else if !slug.ends_with('_') && !slug.is_empty() {
            slug.push('_');
        }
    }
    let slug = slug.trim_end_matches('_');
    if slug.is_empty() {
        "other".to_owned()
    } else {
        slug.chars().take(40).collect()
    }
}

/// The value of the first column of `row` called one of `names` (accents and case ignored)
/// that is not empty, with the name of that column.
fn pick<'a>(row: &'a Row, names: &[&str]) -> Option<(&'a str, &'a Value)> {
    names.iter().find_map(|wanted| {
        row.iter()
            .find(|(key, value)| same_name(key, wanted) && !blank(value))
            .map(|(key, value)| (key.as_str(), value))
    })
}

fn blank(value: &Value) -> bool {
    value.is_null() || value.as_str().is_some_and(|text| text.trim().is_empty())
}

fn text_of(value: &Value) -> String {
    match value {
        Value::String(text) => text.trim().to_owned(),
        other => other.to_string(),
    }
}

/// One row of a signs journal as a row of "Symptômes".
///
/// `id` is used when the row carries no `origine_id`. The date and the hour become the
/// `instant` (local time, no offset: the journals never had one). Nothing is lost: what has no
/// column of "Symptômes" goes to `extra`, and the intensity from 0 to 10 stays there.
pub(crate) fn symptom_from_legacy(row: &Row, id: &str, fallback_source: &str, kind: &str) -> Result<Row, String> {
    let date = pick(row, &["date", "jour"]).map(|(_, value)| text_of(value)).unwrap_or_default();
    if chrono::NaiveDate::parse_from_str(&date, "%Y-%m-%d").is_err() {
        return Err("the row has no date YYYY-MM-DD".into());
    }
    let (sign_column, sign) = match pick(row, &["signe", "symptome", "sign", "libelle", "nom"]) {
        Some((column, value)) => (Some(column), text_of(value)),
        None => (None, String::new()),
    };
    let hour = pick(row, &["heure", "time"]).map(|(_, value)| text_of(value)).unwrap_or_default();
    let clock = if hour.len() >= 5 && hour.as_bytes()[2] == b':' { &hour[..5] } else { "00:00" };
    let source = pick(row, &["source"]).map_or_else(|| fallback_source.to_owned(), |(_, value)| text_of(value));
    let key = pick(row, &["origine_id", "id_entree"]).map_or_else(|| id.to_owned(), |(_, value)| text_of(value));

    // The strength: a word of severity first, then the intensity as a word or as a number.
    let mut used: Vec<&str> = Vec::new();
    let mut level = None;
    let mut scale = None;
    // A word with no level is never turned into one: it is kept as it was.
    let mut unmapped: Vec<String> = Vec::new();
    if let Some((column, value)) = pick(row, &["severite", "gravite"]) {
        used.push(column);
        level = level_of_word(&text_of(value));
        if level.is_none() {
            unmapped.push(text_of(value));
        }
    }
    if let Some((column, value)) = pick(row, &["intensite", "intensity"]) {
        used.push(column);
        let number = value.as_f64().or_else(|| text_of(value).replace(',', ".").parse().ok());
        match number {
            Some(number) => {
                scale = Some(number);
                level = level.or_else(|| level_of_number(number));
            }
            None => match level_of_word(&text_of(value)) {
                Some(found) => level = level.or(Some(found)),
                None => unmapped.push(text_of(value)),
            },
        }
    }
    unmapped.dedup();

    let mut extra = Map::new();
    if !unmapped.is_empty() {
        extra.insert(ORIGINAL_SEVERITY.into(), unmapped.join(" | ").into());
    }
    if let Some(scale) = scale {
        extra.insert("intensite_0_10".into(), json!(scale));
    }
    // The longest free text is the note; the others stay in `extra`.
    let note_columns = ["description", "citation", "remarque", "note", "commentaire"];
    let note = pick(row, &note_columns);
    let note_column = note.map(|(column, _)| column);
    for (key_name, value) in row {
        let consumed = [sign_column, note_column].contains(&Some(key_name.as_str()))
            || used.contains(&key_name.as_str())
            || ["date", "jour", "heure", "time", "source", "origine_id", "id_entree"]
                .iter()
                .any(|name| same_name(key_name, name));
        if !consumed && !blank(value) {
            extra.insert(key_name.clone(), value.clone());
        }
    }

    // No level: the cell stays empty.
    let level = level.unwrap_or("");
    let mut out = Map::new();
    out.insert("id_entree".into(), key.into());
    out.insert("date".into(), date.clone().into());
    out.insert("instant".into(), format!("{date}T{clock}:00").into());
    out.insert("categorie".into(), category_of(&sign).into());
    out.insert("intensite".into(), level.into());
    if !sign.is_empty() {
        out.insert("libelle".into(), sign.into());
    }
    if let Some((_, note)) = note {
        out.insert("note".into(), text_of(note).into());
    }
    out.insert("source".into(), source.clone().into());
    out.insert("origine".into(), format!("{source}:{kind}").into());
    if !extra.is_empty() {
        out.insert("extra".into(), Value::Object(extra).to_string().into());
    }
    Ok(out)
}

// ---------------------------------------------------------------------------
// Redirection of a write to a retired base
// ---------------------------------------------------------------------------

/// What to do with a `base_add` aimed at a retired base.
pub(crate) enum Route {
    /// Not a retired base: write as asked.
    Pass,
    /// Written to "Symptômes": the events to journal, then the rows to read back (the key and the
    /// source of each, with `created` or `replayed`) to answer in the usual shape of `base_add`.
    Done { events: Vec<NewEvent>, space: String, rows: Vec<(String, String, &'static str)>, warning: String },
    /// Written to another base, with rows in its own columns.
    Retarget { base: String, rows: Vec<Value>, warning: String },
}

/// Redirects the rows of a `base_add` aimed at a retired base.
pub(crate) fn route_add(
    state: &State,
    account: &str,
    author: &str,
    base: &Base,
    rows: &[Value],
) -> Result<Route, (&'static str, String)> {
    let Some(which) = retired(&base.name) else { return Ok(Route::Pass) };
    let invalid = |message: String| ("invalid_argument", message);
    if which == Retired::TrainingV1 {
        let target = state
            .live_bases(account)
            .find(|other| other.space == base.space && same_name(&other.name, TRAINING_V2))
            .ok_or_else(|| invalid(format!("\"{TRAINING_V1}\" is retired and \"{TRAINING_V2}\" does not exist in this space")))?;
        let mut moved = Vec::new();
        for (index, item) in rows.iter().enumerate() {
            let values = item.get("values").and_then(Value::as_object).cloned().unwrap_or_default();
            let carried = carry_to(target, &values).map_err(|message| invalid(format!("Row {}: {message}", index + 1)))?;
            let mut item = item.clone();
            item["values"] = Value::Object(carried.values);
            moved.push(item);
        }
        return Ok(Route::Retarget { base: target.id.clone(), rows: moved, warning: which.warning() });
    }

    let existing = state
        .live_bases(account)
        .find(|other| other.space == base.space && same_name(&other.name, SYMPTOMS));
    let mut table = match existing {
        Some(found) => {
            for (column, kind, _) in SYMPTOM_COLUMNS {
                if !found.columns.iter().any(|held| held.name == *column && held.kind == kind.as_str()) {
                    return Err(invalid(format!("\"{}\" lacks the column \"{column}\"", found.name)));
                }
            }
            Table::from_base(found)
        }
        None => Table::new(SYMPTOMS, model::columns(SYMPTOM_COLUMNS)),
    };
    let mut lookups = Vec::new();
    for (index, item) in rows.iter().enumerate() {
        let values = item.get("values").and_then(Value::as_object).cloned().unwrap_or_default();
        let id = item
            .get("origin")
            .and_then(Value::as_array)
            .and_then(|pair| pair.get(1))
            .and_then(Value::as_str)
            .map_or_else(|| format!("{}:{}", which.kind(), fingerprint(&values)), str::to_owned);
        let mapped = symptom_from_legacy(&values, &id, author, which.kind())
            .map_err(|message| invalid(format!("Row {}: {message}", index + 1)))?;
        let (key, source) = (text_of(&mapped["id_entree"]), text_of(&mapped["source"]));
        let change = table.upsert(
            |row| {
                row.get("id_entree").and_then(Value::as_str) == Some(key.as_str())
                    && row.get("source").and_then(Value::as_str) == Some(source.as_str())
            },
            |_| mapped.clone(),
        );
        let outcome = if matches!(change, super::table::Change::Unchanged) { "replayed" } else { "created" };
        lookups.push((key, source, outcome));
    }
    let space = base.space.clone();
    Ok(Route::Done { events: table.take_events(account, &space, author), space, rows: lookups, warning: which.warning() })
}

/// A short stable key of the values of a row, for a row that has no id of its own.
fn fingerprint(values: &Row) -> String {
    let mut hash: u64 = 0xcbf2_9ce4_8422_2325;
    for byte in serde_json::to_string(values).unwrap_or_default().bytes() {
        hash ^= u64::from(byte);
        hash = hash.wrapping_mul(0x0100_0000_01b3);
    }
    format!("{hash:016x}")
}

/// A row of the training log v1 in the columns of v2.
pub(crate) struct Carried {
    pub values: Row,
    /// The column that received the fields with no column of their own, when there were some.
    pub spare_in: Option<String>,
}

/// The value as the kind of a column wants it, or `None` when it does not fit.
fn fit(kind: &str, value: &Value) -> Option<Value> {
    let number = || value.as_f64().or_else(|| value.as_str().and_then(|text| text.trim().replace(',', ".").parse().ok()));
    match kind {
        "number" => number().filter(|n| n.is_finite()).map(|n| json!(n)),
        "integer" => value
            .as_i64()
            .or_else(|| number().filter(|n| n.fract() == 0.0 && n.abs() < 9e15).map(|n| n as i64))
            .map(|n| json!(n)),
        "bool" => value.as_bool().map(Value::Bool),
        "date" => value.as_str().filter(|text| chrono::NaiveDate::parse_from_str(text, "%Y-%m-%d").is_ok()).map(|text| json!(text)),
        _ => Some(match value {
            Value::String(_) => value.clone(),
            other => Value::String(other.to_string()),
        }),
    }
}

/// The fields of a row of the training log v1 in the columns of v2: the columns of the same name
/// (accents and case ignored), when the value fits the kind of the column. What has no column,
/// or does not fit, is appended as `name: value` to a free text column (remarque, note,
/// commentaire), else to the first optional text column, else to the first text column: nothing
/// is lost. Only a target with no text column at all refuses the row, by name.
pub(crate) fn carry_to(target: &Base, values: &Row) -> Result<Carried, String> {
    let mut out = Row::new();
    let mut spare: Vec<String> = Vec::new();
    for (name, value) in values {
        let column = target.columns.iter().find(|column| same_name(&column.name, name));
        match column.and_then(|column| fit(&column.kind, value).map(|fitted| (column, fitted))) {
            Some((column, fitted)) => {
                out.insert(column.name.clone(), fitted);
            }
            None if blank(value) => {}
            None => spare.push(format!("{name}: {}", text_of(value))),
        }
    }
    if spare.is_empty() {
        return Ok(Carried { values: out, spare_in: None });
    }
    let texts = || target.columns.iter().filter(|column| column.kind == "text");
    let free = ["remarque", "note", "commentaire", "notes", "remarques"]
        .iter()
        .find_map(|wanted| texts().find(|column| same_name(&column.name, wanted)))
        .or_else(|| texts().find(|column| !column.required))
        .or_else(|| texts().next());
    let Some(column) = free else {
        return Err(format!(
            "\"{}\" has no text column to keep: {}",
            target.name,
            spare.join(" ; ")
        ));
    };
    let mut text = out.get(&column.name).map(text_of).unwrap_or_default();
    if !text.is_empty() {
        text.push_str(" | ");
    }
    text.push_str(&spare.join(" ; "));
    out.insert(column.name.clone(), text.into());
    Ok(Carried { values: out, spare_in: Some(column.name.clone()) })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn row(value: Value) -> Row {
        value.as_object().unwrap().clone()
    }

    #[test]
    fn the_retired_bases_are_found_by_name_whatever_the_accents() {
        assert_eq!(retired("Journal des signes v2"), Some(Retired::SignsV2));
        assert_eq!(retired("journal des signes et symptomes"), Some(Retired::SignsV1));
        assert_eq!(retired("Carnet d\u{2019}entra\u{ee}nement v1"), Some(Retired::TrainingV1));
        assert_eq!(retired("Sympt\u{f4}mes"), None);
        assert_eq!(retired("Carnet d'entra\u{ee}nement v2"), None);
    }

    #[test]
    fn a_row_of_the_journal_keeps_everything_in_the_symptoms_model() {
        let mapped = symptom_from_legacy(
            &row(json!({ "date": "2026-02-03", "heure": "07:30", "signe": "Fatigue", "intensite": 8,
                "description": "tres marquee", "zone": "global", "code_snomed": "84229001",
                "statut_code": "verifie", "origine_id": "abc-1", "source": "agent-x" })),
            "ignored",
            "defaut",
            "sign_v2",
        )
        .unwrap();
        assert_eq!(mapped["id_entree"], "abc-1");
        assert_eq!(mapped["instant"], "2026-02-03T07:30:00");
        assert_eq!(mapped["categorie"], "fatigue");
        assert_eq!(mapped["intensite"], "severe", "8 out of 10 is severe");
        assert_eq!(mapped["libelle"], "Fatigue");
        assert_eq!(mapped["note"], "tres marquee");
        assert_eq!(mapped["source"], "agent-x");
        assert_eq!(mapped["origine"], "agent-x:sign_v2");
        let extra: Value = serde_json::from_str(mapped["extra"].as_str().unwrap()).unwrap();
        assert_eq!(
            extra,
            json!({ "intensite_0_10": 8.0, "zone": "global", "code_snomed": "84229001", "statut_code": "verifie" })
        );
    }

    #[test]
    fn severity_is_read_from_a_word_or_a_number_and_never_invented() {
        let level = |value: Value| symptom_from_legacy(&row(value), "k", "s", "sign_v1").unwrap()["intensite"].clone();
        assert_eq!(level(json!({ "date": "2026-02-03", "severite": "l\u{e9}ger" })), "leger");
        assert_eq!(level(json!({ "date": "2026-02-03", "intensite": "mod\u{e9}r\u{e9}e" })), "modere");
        assert_eq!(level(json!({ "date": "2026-02-03", "intensite": 0 })), "absent");
        assert_eq!(level(json!({ "date": "2026-02-03", "intensite": 3 })), "leger");
        assert_eq!(level(json!({ "date": "2026-02-03", "intensite": 5 })), "modere");
        assert_eq!(level(json!({ "date": "2026-02-03", "intensite": 7 })), "severe");
        assert_eq!(level(json!({ "date": "2026-02-03", "signe": "toux" })), "", "no strength: the cell stays empty");
        assert!(symptom_from_legacy(&row(json!({ "signe": "toux" })), "k", "s", "sign_v1").is_err());
    }

    #[test]
    fn categories_follow_the_apple_names_and_unknown_signs_keep_their_own() {
        assert_eq!(category_of("Mal de t\u{ea}te"), "headache");
        assert_eq!(category_of("Palpitations"), "rapid_pounding_or_fluttering_heartbeat");
        assert_eq!(category_of("Douleur au genou gauche"), "douleur_au_genou_gauche");
        assert_eq!(category_of("???"), "other");
    }

    #[test]
    fn a_row_without_id_gets_a_stable_one() {
        let values = row(json!({ "date": "2026-02-03", "signe": "toux" }));
        assert_eq!(fingerprint(&values), fingerprint(&values.clone()));
    }

    #[test]
    fn every_severity_word_of_the_table_has_a_level_and_an_unknown_one_is_kept() {
        for (word, level) in [("faible", "leger"), ("l\u{e9}g\u{e8}re", "leger"), ("mod\u{e9}r\u{e9}e", "modere"), ("importante", "severe"),
                              ("\u{e9}lev\u{e9}e", "severe"), ("forte", "severe"), ("grave", "severe"), ("absente", "absent")] {
            let mapped = symptom_from_legacy(&row(json!({"date": "2026-01-01", "signe": "Toux", "severite": word})), "x", "s", "k").unwrap();
            assert_eq!(mapped["intensite"], json!(level), "{word}");
        }
        let odd = symptom_from_legacy(&row(json!({"date": "2026-01-01", "signe": "Toux", "severite": "bizarre"})), "x", "s", "k").unwrap();
        assert_eq!(odd["intensite"], json!(""));
        assert!(odd["extra"].as_str().unwrap().contains("bizarre"));
        assert_eq!(kept_severity(&odd).as_deref(), Some("bizarre"));
    }
}
