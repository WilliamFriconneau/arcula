// SPDX-License-Identifier: AGPL-3.0-only
//! Health tools: `health_ingest`, `health_ingest_notes` and `anomalies`.
//!
//! They answer like the same tools of the reference memory server: same parameters, same
//! counters, same refusals. Rows live in ordinary bases of the space, created when missing.

mod ingest;
mod journal;
mod model;
mod normalize;
mod notes;
pub mod statuses;
mod table;
mod view;

use arcula_core::{KeyAuth, State};
use ingest::{run, Context, Record};
use serde::Deserialize;
use serde_json::{json, Value};
use table::WriteError;

use crate::App;

type Fail = (&'static str, String);

pub fn handles(name: &str) -> bool {
    matches!(name, "health_ingest" | "health_ingest_notes" | "anomalies")
}

/// The same texts as the reference server.
const INVALID_ARGUMENTS: &str = "Invalid tool arguments";
const NOT_FOUND: &str = "not found";
const WRITE_REQUIRED: &str = "Write access required";

fn invalid(detail: &str) -> Fail {
    let detail: String = detail.chars().take(300).collect();
    ("invalid_argument", format!("{INVALID_ARGUMENTS}: {detail}"))
}

#[derive(Clone, Copy)]
enum Kind {
    Text,
    Boolean,
    Integer,
    Object,
    Records,
    Limit(u64),
}

type Field = (&'static str, Kind, bool);

const RECORD: &[Field] = &[
    ("kind", Kind::Text, true),
    ("id", Kind::Text, true),
    ("data", Kind::Object, true),
];

fn fields(name: &str) -> &'static [Field] {
    match name {
        "health_ingest" => &[
            ("space", Kind::Text, true),
            ("source", Kind::Text, true),
            ("records", Kind::Records, true),
        ],
        "health_status" => &[("space", Kind::Text, false)],
        "health_raw_put" => &[
            ("space", Kind::Text, false),
            ("name", Kind::Text, true),
            ("base64", Kind::Text, true),
            ("mime", Kind::Text, false),
            ("note", Kind::Text, false),
            ("replace", Kind::Boolean, false),
            ("if_absent", Kind::Boolean, false),
        ],
        "health_symptoms" => &[
            ("space", Kind::Text, false),
            ("since", Kind::Text, false),
            ("limit", Kind::Limit(200), false),
        ],
        "health_ingest_notes" => &[
            ("from_space", Kind::Text, true),
            ("source", Kind::Text, true),
            ("dry_run", Kind::Boolean, false),
        ],
        _ => &[
            ("since", Kind::Integer, false),
            ("limit", Kind::Limit(200), false),
        ],
    }
}

fn join(path: &str, name: &str) -> String {
    if path.is_empty() {
        name.to_owned()
    } else {
        format!("{path}.{name}")
    }
}

/// Says why `value` is not an object of `fields`, naming the first faulty field.
fn check_object(fields: &[Field], value: &Value, path: &str) -> Result<(), String> {
    let Some(object) = value.as_object() else {
        let what = if path.is_empty() { "arguments" } else { path };
        return Err(format!("{what} must be an object"));
    };
    if let Some(key) = object
        .keys()
        .find(|key| !fields.iter().any(|(name, _, _)| key == name))
    {
        return Err(format!("unknown field `{}`", join(path, key)));
    }
    for (name, kind, required) in fields {
        let here = join(path, name);
        match object.get(*name) {
            Some(value) => check_value(*kind, value, &here)?,
            None if *required => return Err(format!("missing field `{here}`")),
            None => {}
        }
    }
    Ok(())
}

fn check_value(kind: Kind, value: &Value, path: &str) -> Result<(), String> {
    if let Kind::Records = kind {
        let Some(array) = value.as_array() else {
            return Err(format!("`{path}` must be an array"));
        };
        if array.is_empty() {
            return Err(format!("`{path}` must not be empty"));
        }
        for (index, item) in array.iter().enumerate() {
            check_object(RECORD, item, &format!("{path}[{index}]"))?;
        }
    }
    if valid_value(kind, value) {
        Ok(())
    } else {
        Err(format!("`{path}` must be {}", expected(kind)))
    }
}

fn expected(kind: Kind) -> &'static str {
    match kind {
        Kind::Text => "a string",
        Kind::Boolean => "a boolean",
        Kind::Integer => "an integer",
        Kind::Object => "an object",
        Kind::Records => "an array of 1 to 500 records",
        Kind::Limit(_) => "an integer within the allowed range",
    }
}

fn valid_value(kind: Kind, value: &Value) -> bool {
    match kind {
        Kind::Text => value.is_string(),
        Kind::Boolean => value.is_boolean(),
        Kind::Integer => value.is_i64(),
        Kind::Object => value.is_object(),
        Kind::Records => value.as_array().is_some_and(|items| {
            (1..=500).contains(&items.len())
                && items.iter().all(|item| {
                    item.as_object().is_some_and(|object| {
                        object
                            .keys()
                            .all(|key| RECORD.iter().any(|(name, _, _)| key == name))
                            && RECORD
                                .iter()
                                .all(|(name, kind, required)| match object.get(*name) {
                                    Some(value) => valid_value(*kind, value),
                                    None => !required,
                                })
                    })
                })
        }),
        Kind::Limit(maximum) => value.as_u64().is_some_and(|n| (1..=maximum).contains(&n)),
    }
}

#[derive(Deserialize)]
struct Ingest {
    space: String,
    source: String,
    records: Vec<Record>,
}

#[derive(Deserialize)]
struct IngestNotes {
    from_space: String,
    source: String,
    dry_run: Option<bool>,
}

fn parse<T: serde::de::DeserializeOwned>(args: &Value) -> Result<T, Fail> {
    serde_json::from_value(args.clone()).map_err(|error| invalid(&error.to_string()))
}

/// A source is a short lowercase label such as `kalios` or `apple-sante`.
pub(crate) fn is_raw_health_table(name: &str) -> bool {
    matches!(name, model::DAILY | model::ACTIVITIES | model::SYMPTOMS)
}

pub(crate) fn source_priority(source: &str) -> (Option<usize>, usize) {
    view::Rules::configured().source_priority(source)
}

fn check_source(source: &str) -> Result<(), Fail> {
    let valid = (1..=40).contains(&source.len())
        && source.bytes().all(|byte| {
            byte.is_ascii_lowercase() || byte.is_ascii_digit() || b"-_".contains(&byte)
        })
        && source.as_bytes()[0].is_ascii_alphanumeric();
    if valid {
        Ok(())
    } else {
        Err((
            "invalid_argument",
            "source must be 1 to 40 characters of a-z, 0-9, - or _".into(),
        ))
    }
}

/// Whether the space is visible to the key; a space the key cannot read, a deposit-only
/// space, a retired space and an unknown space all answer "not found".
fn visible(auth: &KeyAuth, state: &State, space: &str) -> Result<(), Fail> {
    let known = state
        .spaces
        .contains_key(&(auth.account.clone(), space.to_owned()))
        && !state.is_retired(&auth.account, space);
    if known && auth.allows_space(space) {
        Ok(())
    } else {
        Err(("space_not_allowed", NOT_FOUND.into()))
    }
}

fn writable(auth: &KeyAuth, state: &State, space: &str) -> Result<(), Fail> {
    visible(auth, state, space)?;
    if auth.write_grant(space) {
        Ok(())
    } else {
        Err(("space_not_allowed", WRITE_REQUIRED.into()))
    }
}

fn written(error: WriteError) -> Fail {
    match error {
        WriteError::Invalid(message) => ("invalid_argument", message),
        WriteError::Internal => ("internal_error", "Internal error".into()),
    }
}

/// What a deposit key (not a signed-in sender) may deposit.
const DEPOSIT_KINDS: [&str; 3] = ["vitals_day", "symptom", statuses::KIND];

/// The kinds of one deposit key: workouts only when that right was added to it.
fn deposit_kinds(auth: &KeyAuth) -> Vec<&'static str> {
    let workouts = auth.workouts.then_some("workout");
    DEPOSIT_KINDS.into_iter().chain(workouts).collect()
}

/// Default destination of a health export, named like the folder Apple Health exports.
const DEFAULT_SPACE: &str = "apple-health-export";

/// Tool offered to a health key only: where it may deposit and what it may deposit.
pub fn targets_tool() -> Value {
    json!({
        "name": "health_targets",
        "description": "Liste les espaces où cette clé peut déposer des relevés (même règle que health_ingest), l'espace par défaut (apple-health-export, s'il est autorisé) et les kinds acceptés. Lecture seule, sans argument, ne renvoie aucune valeur stockée.",
        "inputSchema": { "type": "object", "properties": {}, "required": [], "additionalProperties": false }
    })
}

/// `health_targets`: names only, never a stored value. A space is listed when
/// `health_ingest` would accept it (it exists, is not retired, is writable by the key).
pub fn targets(app: &App, auth: &KeyAuth, args: &Value) -> Result<Value, Fail> {
    if !(args.is_null() || args.as_object().is_some_and(|object| object.is_empty())) {
        return Err(invalid("health_targets ne prend aucun argument"));
    }
    let store = app
        .memory(&auth.account)
        .ok_or(("store_unavailable", "magasin occupé".to_string()))?;
    let state = store
        .state()
        .map_err(|_| ("internal_error", "Internal error".to_string()))?;
    let mut spaces: Vec<&str> = state
        .spaces
        .keys()
        .filter(|(owner, _)| owner == &auth.account)
        .map(|(_, space)| space.as_str())
        .filter(|space| writable(auth, &state, space).is_ok())
        .collect();
    spaces.sort_unstable();
    // The default destination is only offered when the key can really write there.
    let default = spaces.iter().find(|space| **space == DEFAULT_SPACE);
    let kinds: Vec<&str> = if auth.key_id.starts_with("oauth:") {
        normalize::KINDS.iter().copied().chain([statuses::KIND]).collect()
    } else {
        deposit_kinds(auth)
    };
    Ok(json!({ "spaces": spaces, "default": default, "kinds": kinds }))
}

/// Most recent gaps listed by `health_status`; older ones are counted only.
const STATUS_GAP_LIMIT: usize = 100;

/// Tool offered to a health key only (with `health_targets`).
pub fn status_tool() -> Value {
    json!({
        "name": "health_status",
        "description": "Plage déjà reçue par kind (première et dernière date, jours présents, trous, dernière date de chaque mesure dans series) dans un espace autorisé, ou dans tous. Lecture seule : uniquement des dates et des comptes, jamais une valeur stockée.",
        "inputSchema": {
            "type": "object",
            "properties": { "space": { "type": "string" } },
            "required": [],
            "additionalProperties": false
        }
    })
}

/// Every file name written with `health_raw_put` starts with this prefix.
pub const RAW_PREFIX: &str = "raw__";

/// Tool offered to a health key only: deposit of the raw export, one file per call.
pub fn raw_put_tool() -> Value {
    json!({
        "name": "health_raw_put",
        "description": "Dépose un fichier de relevés bruts (par exemple raw__<type>__AAAA-MM.ndjson.gz) dans l'espace de la clé. Le nom commence obligatoirement par raw__ et reste un nom simple (ni / ni \\). Contenu en base64, 200 Mo au plus par fichier. replace true : nouvelle version du fichier de même nom (les 5 dernières sont gardées) ; if_absent true : renvoie le fichier déjà stocké de même nom et de même contenu, sûr pour rejouer un envoi. space est facultatif quand la clé n'a qu'un espace. Écriture seule : aucun fichier n'est relisible avec cette clé.",
        "inputSchema": {
            "type": "object",
            "properties": {
                "space": { "type": "string" }, "name": { "type": "string" }, "base64": { "type": "string" },
                "mime": { "type": "string" }, "note": { "type": "string" },
                "replace": { "type": "boolean" }, "if_absent": { "type": "boolean" }
            },
            "required": ["name", "base64"],
            "additionalProperties": false
        }
    })
}

/// Tool offered to a health key only: the signs entered by the person, newest first.
pub fn symptoms_tool() -> Value {
    json!({
        "name": "health_symptoms",
        "description": "Lit les signes saisis (kind symptom) de l'espace de la clé, du plus récent au plus ancien : id, date, instant, categorie, intensite, libelle, note, source. since (AAAA-MM-JJ) garde les signes à partir de cette date, limit 1 à 200 (50 par défaut). Lecture seule ; space est facultatif quand la clé n'a qu'un espace.",
        "inputSchema": {
            "type": "object",
            "properties": {
                "space": { "type": "string" }, "since": { "type": "string" },
                "limit": { "type": "integer", "minimum": 1, "maximum": 200 }
            },
            "required": [],
            "additionalProperties": false
        }
    })
}

/// The space of a call: the one named, or the only space the key may write.
fn call_space(auth: &KeyAuth, state: &State, args: &Value) -> Result<String, Fail> {
    if let Some(space) = args.get("space").and_then(Value::as_str) {
        writable(auth, state, space)?;
        return Ok(space.to_owned());
    }
    let mut spaces: Vec<&str> = state
        .spaces
        .keys()
        .filter(|(owner, _)| owner == &auth.account)
        .map(|(_, space)| space.as_str())
        .filter(|space| writable(auth, state, space).is_ok())
        .collect();
    spaces.sort_unstable();
    match spaces.as_slice() {
        [only] => Ok((*only).to_owned()),
        _ => Err(invalid("space is required when the key has several spaces")),
    }
}

/// `health_raw_put`: a file store restricted to the space of the key and to the `raw__` names.
pub fn raw_put(app: &App, auth: &KeyAuth, args: &Value) -> Result<Value, Fail> {
    check_object(fields("health_raw_put"), args, "").map_err(|detail| invalid(&detail))?;
    let name = args.get("name").and_then(Value::as_str).unwrap_or("");
    if !name.starts_with(RAW_PREFIX) || name.len() == RAW_PREFIX.len() {
        return Err(invalid("name must start with raw__"));
    }
    let space = {
        let store = app
            .memory(&auth.account)
            .ok_or(("store_unavailable", "magasin occupé".to_string()))?;
        let state = store
            .state()
            .map_err(|_| ("internal_error", "Internal error".to_string()))?;
        call_space(auth, &state, args)?
    };
    let mut forwarded = args.clone();
    forwarded["space"] = Value::String(space);
    crate::files::call(app, auth, "file_put", &forwarded)
        .unwrap_or(Err(("internal_error", "Internal error".into())))
}

/// `health_symptoms`: the rows of the symptoms base, newest first.
pub fn symptoms(app: &App, auth: &KeyAuth, args: &Value) -> Result<Value, Fail> {
    check_object(fields("health_symptoms"), args, "").map_err(|detail| invalid(&detail))?;
    let since = match args.get("since").and_then(Value::as_str) {
        Some(text) => Some(
            chrono::NaiveDate::parse_from_str(text, "%Y-%m-%d")
                .map_err(|_| invalid("since must be a date YYYY-MM-DD"))?
                .to_string(),
        ),
        None => None,
    };
    let limit = args.get("limit").and_then(Value::as_u64).unwrap_or(50) as usize;
    let store = app
        .memory(&auth.account)
        .ok_or(("store_unavailable", "magasin occupé".to_string()))?;
    let state = store
        .state()
        .map_err(|_| ("internal_error", "Internal error".to_string()))?;
    let space = call_space(auth, &state, args)?;
    let Some(base) = find_base(&state, &auth.account, &space, model::SYMPTOMS) else {
        return Ok(json!({ "space": space, "total": 0, "items": [] }));
    };
    let column = |name: &str| base.columns.iter().position(|c| c.name == name);
    let names = [
        "id_entree",
        "date",
        "instant",
        "categorie",
        "intensite",
        "libelle",
        "note",
        "source",
    ];
    let positions: Vec<Option<usize>> = names.iter().map(|name| column(name)).collect();
    let mut rows: Vec<serde_json::Map<String, Value>> = base
        .rows
        .iter()
        .map(|row| -> serde_json::Map<String, Value> {
            names
                .iter()
                .zip(&positions)
                .map(|(name, at)| {
                    let value = at
                        .and_then(|i| row.get(i))
                        .map(String::as_str)
                        .unwrap_or("");
                    ((*name).to_string(), Value::String(value.to_string()))
                })
                .collect()
        })
        .filter(|row| match &since {
            Some(since) => row["date"].as_str().unwrap_or("") >= since.as_str(),
            None => true,
        })
        .collect();
    rows.sort_by(|a, b| {
        let key = |row: &serde_json::Map<String, Value>| {
            (
                row["date"].as_str().unwrap_or("").to_owned(),
                row["instant"].as_str().unwrap_or("").to_owned(),
            )
        };
        key(b).cmp(&key(a))
    });
    let total = rows.len();
    rows.truncate(limit);
    Ok(json!({ "space": space, "total": total, "items": rows }))
}

fn find_base<'a>(
    state: &'a State,
    account: &'a str,
    space: &str,
    name: &str,
) -> Option<&'a arcula_core::Base> {
    state
        .live_bases(account)
        .find(|base| base.space == space && base.name.to_lowercase() == name.to_lowercase())
}

/// Days (sorted, distinct) of the `date` column of a base.
fn base_days(base: &arcula_core::Base) -> Vec<chrono::NaiveDate> {
    let Some(column) = base.columns.iter().position(|column| column.name == "date") else {
        return Vec::new();
    };
    let mut days: Vec<chrono::NaiveDate> = base
        .rows
        .iter()
        .filter_map(|row| row.get(column))
        .filter_map(|text| chrono::NaiveDate::parse_from_str(text, "%Y-%m-%d").ok())
        .collect();
    days.sort_unstable();
    days.dedup();
    days
}

/// Range of what is stored in one kind: dates and counts only, never a value.
fn kind_status(state: &State, account: &str, space: &str, kind: &str) -> Value {
    let name = match kind {
        "vitals_day" => model::DAILY,
        "workout" => model::ACTIVITIES,
        _ => model::SYMPTOMS,
    };
    let Some(base) = find_base(state, account, space, name) else {
        return Value::Null;
    };
    let days = base_days(base);
    let (Some(first), Some(last)) = (days.first(), days.last()) else {
        return Value::Null;
    };
    let mut out = json!({ "first": first.to_string(), "last": last.to_string() });
    if kind != "vitals_day" {
        out["count"] = json!(base.rows.len());
        return out;
    }
    let mut gaps = Vec::new();
    for pair in days.windows(2) {
        let (before, after) = (pair[0], pair[1]);
        if (after - before).num_days() > 1 {
            gaps.push((
                before + chrono::Duration::days(1),
                after - chrono::Duration::days(1),
            ));
        }
    }
    let total = gaps.len();
    // Most recent first: an export that goes back in time wants those first.
    let listed: Vec<Value> = gaps
        .iter()
        .rev()
        .take(STATUS_GAP_LIMIT)
        .map(|(from, to)| json!([from.to_string(), to.to_string()]))
        .collect();
    out["days"] = json!(days.len());
    out["gaps"] = json!(listed);
    out["gaps_total"] = json!(total);
    out["series"] = series_last(base);
    out
}

/// Last date holding a value for each measured column, so a sender knows what is still missing.
fn series_last(base: &arcula_core::Base) -> Value {
    let mut out = serde_json::Map::new();
    let Some(date) = base.columns.iter().position(|column| column.name == "date") else {
        return Value::Object(out);
    };
    for (index, column) in base.columns.iter().enumerate() {
        if index == date || matches!(column.name.as_str(), "source" | "origine" | "extra") {
            continue;
        }
        let last = base
            .rows
            .iter()
            .filter(|row| row.get(index).is_some_and(|value| !value.is_empty()))
            .filter_map(|row| row.get(date))
            .filter_map(|text| chrono::NaiveDate::parse_from_str(text, "%Y-%m-%d").ok())
            .max();
        if let Some(last) = last {
            out.insert(column.name.clone(), json!(last.to_string()));
        }
    }
    Value::Object(out)
}

/// `whoami` and `spaces_list` for a health token: the spaces it may deposit in (the ones that
/// exist and are writable), never a stored value, never the other spaces of the account.
pub fn token_spaces(app: &App, auth: &KeyAuth, whoami: bool) -> Value {
    let granted: Vec<String> = app
        .memory(&auth.account)
        .and_then(|store| store.state().ok())
        .map(|state| {
            let mut names: Vec<String> = state
                .spaces
                .keys()
                .filter(|(owner, _)| owner == &auth.account)
                .map(|(_, space)| space.clone())
                .filter(|space| writable(auth, &state, space).is_ok())
                .collect();
            names.sort_unstable();
            names
        })
        .unwrap_or_default();
    if whoami {
        let kinds: Vec<&str> = if auth.key_id.starts_with("oauth:") {
            normalize::KINDS
                .iter()
                .chain(journal::KINDS.iter())
                .copied()
                .chain([statuses::KIND])
                .collect()
        } else {
            deposit_kinds(auth)
        };
        json!({
            "scope": auth.scope,
            "spaces": granted,
            "kinds": kinds,
            "expires_at": auth.expires_at,
            "version": env!("CARGO_PKG_VERSION"),
        })
    } else {
        json!({ "spaces": granted })
    }
}

/// `health_status`: what a health key already deposited, as ranges and counts.
pub fn status(app: &App, auth: &KeyAuth, args: &Value) -> Result<Value, Fail> {
    check_object(fields("health_status"), args, "").map_err(|detail| invalid(&detail))?;
    let store = app
        .memory(&auth.account)
        .ok_or(("store_unavailable", "magasin occupé".to_string()))?;
    let state = store
        .state()
        .map_err(|_| ("internal_error", "Internal error".to_string()))?;
    let one = |space: &str| {
        json!({
            "vitals_day": kind_status(&state, &auth.account, space, "vitals_day"),
            "symptom": kind_status(&state, &auth.account, space, "symptom"),
            "workout": kind_status(&state, &auth.account, space, "workout"),
        })
    };
    if let Some(space) = args.get("space").and_then(Value::as_str) {
        writable(auth, &state, space)?;
        return Ok(json!({ "space": space, "kinds": one(space) }));
    }
    let mut names: Vec<&str> = state
        .spaces
        .keys()
        .filter(|(owner, _)| owner == &auth.account)
        .map(|(_, space)| space.as_str())
        .filter(|space| writable(auth, &state, space).is_ok())
        .collect();
    names.sort_unstable();
    let spaces: serde_json::Map<String, Value> = names
        .into_iter()
        .map(|space| (space.to_string(), json!({ "kinds": one(space) })))
        .collect();
    Ok(json!({ "spaces": spaces }))
}

pub fn call(app: &App, auth: &KeyAuth, name: &str, args: &Value) -> Result<Value, Fail> {
    check_object(fields(name), args, "").map_err(|detail| invalid(&detail))?;
    if name == "anomalies" {
        return anomalies(app, auth, args);
    }
    let (space, source, dry_run, records) = if name == "health_ingest" {
        let input: Ingest = parse(args)?;
        check_source(&input.source)?;
        // A signed-in sender consented to every health kind; a deposit key keeps its own list.
        if auth.scope == arcula_core::KeyScope::Health && !auth.key_id.starts_with("oauth:") {
            let kinds = deposit_kinds(auth);
            if input
                .records
                .iter()
                .any(|record| !kinds.contains(&record.kind.as_str()))
            {
                return Err(invalid(&format!(
                    "cette clé ne dépose que des relevés de kind {}",
                    kinds.join(", ")
                )));
            }
        }
        if auth.scope == arcula_core::KeyScope::Health
            && input
                .records
                .iter()
                .any(|record| record.data.values().any(serde_json::Value::is_null))
        {
            return Err(invalid(
                "cette clé ne peut pas effacer de valeur (null refusé)",
            ));
        }
        (input.space, input.source, false, Some(input.records))
    } else {
        let input: IngestNotes = parse(args)?;
        check_source(&input.source)?;
        (
            input.from_space,
            input.source,
            input.dry_run.unwrap_or(true),
            None,
        )
    };
    let mut store = app
        .memory(&auth.account)
        .ok_or(("store_unavailable", "magasin occupé".to_string()))?;
    let state = store
        .state()
        .map_err(|_| ("internal_error", "Internal error".to_string()))?;
    if dry_run {
        visible(auth, &state, &space)?;
    } else {
        writable(auth, &state, &space)?;
    }
    let mut ctx = Context {
        store: &mut store,
        state: &state,
        account: &auth.account,
        space: &space,
        source: &source,
        author: &auth.name,
    };
    let out = |value: Result<Value, serde_json::Error>| {
        value.map_err(|_| ("internal_error", "Internal error".to_string()))
    };
    match records {
        Some(records) => {
            let result = run(&mut ctx, &records).map_err(written);
            observe_receipt(app, &auth.account, &source, result.as_ref());
            let mut value = out(serde_json::to_value(result?))?;
            // The end of a batch arms the janitor (see `janitor_ingest_tick`); no right needed.
            if value["records_ok"].as_u64().unwrap_or(0) > 0 {
                if let Ok(meta) = app.store.lock() {
                    let _ = meta.set_setting(
                        &format!("janitor_ingest_at:{}", auth.account),
                        &arcula_core::now().to_string(),
                    );
                }
            }
            // A deposit-only key must not read stored values back through the summary. The
            // `statuses` array does give the outcome per record (created, updated, ignored), but
            // only a key with a full grant on the space reaches this point (`writable` above
            // refuses a deposit-only grant), and that key can read the same rows back anyway.
            if auth.scope == arcula_core::KeyScope::Health {
                if let Some(map) = value.as_object_mut() {
                    // Counters that tell new from existing or equal from different would let the
                    // key probe stored values: keep one total.
                    let total: u64 = ["created", "updated", "unchanged"]
                        .iter()
                        .filter_map(|field| map.get(*field).and_then(Value::as_u64))
                        .sum();
                    for field in [
                        "overwrites",
                        "overwritten",
                        "identical",
                        "duplicates",
                        "created",
                        "updated",
                        "unchanged",
                        "view",
                        "workouts_view",
                    ] {
                        map.remove(field);
                    }
                    map.insert("stored".into(), total.into());
                }
            }
            Ok(value)
        }
        None => {
            let found = notes::run_notes(&mut ctx, dry_run).map_err(written);
            if !dry_run {
                let outcome = found.as_ref().map(|found| {
                    (found.scan.summary.records_ok > 0, found.scan.summary.errors_total > 0)
                }).unwrap_or((false, true));
                crate::sources::record_receipt(app, &auth.account, &source, outcome);
            }
            let found = found?;
            let mut result =
                json!({"dry_run": dry_run, "notes": out(serde_json::to_value(found.scan))?});
            if let Some(done) = found.written {
                result["ingest"] = out(serde_json::to_value(done))?;
            }
            Ok(result)
        }
    }
}

fn observe_receipt(app: &App, account: &str, source: &str, report: Result<&ingest::Report, &Fail>) {
    let outcome = report
        .map(|report| (report.summary.records_ok > 0, report.summary.errors_total > 0))
        .unwrap_or((false, true));
    crate::sources::record_receipt(app, account, source, outcome);
}

#[derive(Deserialize, Default)]
struct Anomalies {
    since: Option<i64>,
    limit: Option<u64>,
}

fn anomalies(app: &App, auth: &KeyAuth, args: &Value) -> Result<Value, Fail> {
    let query: Anomalies = parse(args)?;
    let store = app
        .store
        .lock()
        .map_err(|_| ("store_unavailable", "magasin occupé".to_string()))?;
    let report = store
        .anomalies(
            &auth.account,
            query.since,
            query.limit.unwrap_or(50) as usize,
        )
        .map_err(|_| ("internal_error", "Internal error".to_string()))?;
    Ok(json!({
        "chain": if report.broken_at.is_some() { "broken" } else { "ok" },
        "kind": report.truncated.then_some("truncated"),
        "torn": false,
        "items": report.items,
    }))
}
