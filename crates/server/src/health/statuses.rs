// SPDX-License-Identifier: AGPL-3.0-only
//! Statuses of the person over a period: for now "malade" (unwell), from a start to an end that
//! stays empty while the status lasts.
//!
//! One row per period in the base "Statuts" of a space, with a stable `id` given by the sender.
//! Three writers share it: a health key (`health_ingest`, kind `status_period`), an agent (the
//! tools `health_status_set` and `health_status_end`) and, later, Arcula itself. They may
//! disagree, so the rule is the same for all and applies per `id`: the latest `modifie_le`
//! wins. A write older than the stored row is ignored and the answer carries the state that was
//! kept; at the same instant the stored row is kept, so a replay changes nothing. A period is
//! cancelled with `retire`, never deleted. The FHIR R4 Condition of a row is rebuilt by the code
//! from the other columns at every change, never taken from the sender.
//!
//! The server only stores and serves the status: it adjusts no target and gives no advice.
//! The base is created with its first row, like the other health bases. There is no schema
//! migration: the journal gains one `BaseCreated` event and nothing existing is touched. A new
//! `type` is one line in [`TYPES`] and [`code_of`], with no change of the base.

use super::ingest::{self, error_entry, Context, Record, Summary, Written};
use super::model::{DAILY_VIEW, STATUSES, STATUS_COLUMNS, SYMPTOMS};
use super::normalize::Reject;
use super::table::{Table, WriteError};
use super::{check_object, find_base, invalid, visible, writable, Fail, Field, Kind, DEFAULT_SPACE};
use arcula_core::{KeyAuth, State};
use chrono::{DateTime, SecondsFormat, SubsecRound, Utc};
use serde_json::{json, Map, Value};

/// The `kind` of a record of `health_ingest`.
pub(super) const KIND: &str = "status_period";
/// The kinds of status the server knows. Open by design: adding one changes no base.
pub(super) const TYPES: &[&str] = &["malade"];
/// Who may be named as the writer of a row.
pub const SOURCES: [&str; 3] = ["app", "agent", "arcula"];
/// A change dated further ahead than this is a wrong clock: it would shut out every later write.
const MAX_AHEAD_SECONDS: i64 = 86_400;

/// Local code system: no LOINC code, and no code in the health-platform symptom lists checked, for "unwell".
pub const LOCAL_SYSTEM: &str = "urn:arcula:codes";
/// SNOMED CT 367391008 "Malaise (finding)", synonym "Feels unwell": the closest concept found.
const SNOMED_SYSTEM: &str = "http://snomed.info/sct";
const SNOMED_CODE: &str = "367391008";
const SNOMED_DISPLAY: &str = "Malaise (finding)";

pub(super) fn handles(kind: &str) -> bool {
    kind == KIND
}

fn reject(reason: &'static str, message: impl Into<String>) -> Reject {
    Reject { reason, message: message.into() }
}

/// What a writer says about one period, as of an instant.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct Entry {
    pub id: String,
    pub status_type: String,
    pub debut: DateTime<Utc>,
    pub fin: Option<DateTime<Utc>>,
    pub retire: bool,
    pub source: String,
    pub at: DateTime<Utc>,
}

/// An instant as stored: UTC, `Z`, only the fraction digits it needs.
pub(super) fn stamp(at: &DateTime<Utc>) -> String {
    at.to_rfc3339_opts(SecondsFormat::AutoSi, true)
}

/// The clock, to the millisecond: two calls of an agent in the same second are still ordered.
fn clock() -> DateTime<Utc> {
    Utc::now().trunc_subsecs(3)
}

fn instant(seconds: i64) -> DateTime<Utc> {
    DateTime::from_timestamp(seconds, 0).unwrap_or_default()
}

fn parse_instant(text: &str, field: &str) -> Result<DateTime<Utc>, Reject> {
    DateTime::parse_from_rfc3339(text).map(|at| at.with_timezone(&Utc)).map_err(|_| {
        reject(
            "bad_timestamp",
            format!("{field} must be an ISO 8601 instant with its offset: 2026-01-05T08:30:00Z"),
        )
    })
}

/// A date alone (`AAAA-MM-JJ`) is the start of that day in Europe/Paris; else a full instant.
fn parse_start(text: &str, field: &str) -> Result<DateTime<Utc>, Reject> {
    match crate::civil::parse_date(text) {
        Some(days) => Ok(instant(crate::civil::paris_day_start(days))),
        None => parse_instant(text, field),
    }
}

/// The modification time of a write: an instant, not more than a day ahead of the clock.
fn parse_modified(text: &str, now: i64) -> Result<DateTime<Utc>, Reject> {
    let at = parse_instant(text, "modifie_le")?;
    if at.timestamp() > now + MAX_AHEAD_SECONDS {
        return Err(reject("future_timestamp", "modifie_le is more than a day ahead of the server clock"));
    }
    Ok(at)
}

fn check_id(id: &str) -> Result<(), Reject> {
    let valid = (1..=48).contains(&id.len())
        && id.bytes().all(|byte| byte.is_ascii_alphanumeric() || byte == b'-');
    if valid {
        Ok(())
    } else {
        Err(reject("bad_id", "id is 1 to 48 characters of a-z, A-Z, 0-9 or - (a UUID fits)"))
    }
}

fn check_type(status_type: &str) -> Result<(), Reject> {
    if TYPES.contains(&status_type) {
        Ok(())
    } else {
        Err(reject("unknown_type", format!("type must be one of: {}", TYPES.join(", "))))
    }
}

fn check_period(debut: &DateTime<Utc>, fin: &Option<DateTime<Utc>>) -> Result<(), Reject> {
    match fin {
        Some(fin) if fin < debut => Err(reject("fin_before_debut", "fin is before debut")),
        _ => Ok(()),
    }
}

/// The record of `health_ingest`: `id` is the id of the period, `data` is `{type, debut, modifie_le,
/// fin?, retire?}`, the whole state of the period (a missing `fin` is a status still running).
/// The writer is the `source` of the call.
pub(super) fn entry_of(record: &Record, source: &str, now: i64) -> Result<Entry, Reject> {
    for (key, value) in &record.data {
        if !matches!(key.as_str(), "type" | "debut" | "fin" | "retire" | "modifie_le") {
            return Err(reject("unknown_field", format!("Unknown field \"{key}\" for a status")));
        }
        if value.is_null() {
            return Err(reject("null_not_allowed", format!("{key} must not be null: leave it out")));
        }
    }
    check_id(&record.id)?;
    if !SOURCES.contains(&source) {
        return Err(reject("bad_source", "a status comes from app, agent or arcula"));
    }
    let text = |key: &str| -> Result<Option<&str>, Reject> {
        match record.data.get(key) {
            None => Ok(None),
            Some(value) => value
                .as_str()
                .map(Some)
                .ok_or_else(|| reject("bad_field_type", format!("{key} must be text"))),
        }
    };
    let required = |key: &str| text(key)?.ok_or_else(|| reject("missing_field", format!("{key} is required")));
    let status_type = required("type")?;
    check_type(status_type)?;
    let debut = parse_start(required("debut")?, "debut")?;
    let fin = text("fin")?.map(|fin| parse_instant(fin, "fin")).transpose()?;
    check_period(&debut, &fin)?;
    let retire = match record.data.get("retire") {
        None => false,
        Some(value) => value.as_bool().ok_or_else(|| reject("bad_field_type", "retire must be true or false"))?,
    };
    let at = parse_modified(required("modifie_le")?, now)?;
    Ok(Entry { id: record.id.clone(), status_type: status_type.to_owned(), debut, fin, retire, source: source.to_owned(), at })
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Outcome {
    Created,
    Updated,
    /// Same instant as the stored row: the stored row is kept.
    Unchanged,
    /// Older than the stored row: the write is dropped.
    Ignored,
}

impl Outcome {
    fn as_str(self) -> &'static str {
        match self {
            Self::Created => "created",
            Self::Updated => "updated",
            Self::Unchanged => "unchanged",
            Self::Ignored => "ignored",
        }
    }

    fn applied(self) -> bool {
        matches!(self, Self::Created | Self::Updated)
    }
}

fn row_instant(row: &Map<String, Value>, key: &str) -> Option<DateTime<Utc>> {
    row.get(key)
        .and_then(Value::as_str)
        .and_then(|text| DateTime::parse_from_rfc3339(text).ok())
        .map(|at| at.with_timezone(&Utc))
}

/// The conflict rule, per id: the latest dated change wins, a tie keeps what is stored.
pub(super) fn decide(stored: Option<&Map<String, Value>>, at: &DateTime<Utc>) -> Outcome {
    let Some(row) = stored else { return Outcome::Created };
    match row_instant(row, "modifie_le") {
        // A stored instant nobody can read is worth nothing against a real one.
        None => Outcome::Updated,
        Some(held) if *at > held => Outcome::Updated,
        Some(held) if held == *at => Outcome::Unchanged,
        Some(_) => Outcome::Ignored,
    }
}

/// The codes of a type: the local one first, then the closest SNOMED CT concept when there is one.
fn code_of(status_type: &str) -> Value {
    let mut coding = vec![json!({
        "system": LOCAL_SYSTEM,
        "code": format!("statut-{status_type}"),
        "display": status_type,
    })];
    if status_type == "malade" {
        coding.push(json!({ "system": SNOMED_SYSTEM, "code": SNOMED_CODE, "display": SNOMED_DISPLAY }));
    }
    json!({ "coding": coding, "text": status_type })
}

/// The FHIR R4 Condition of a row: onset is the start, abatement is the end, a cancelled
/// period is `entered-in-error`. R4 forbids `clinicalStatus` on an entered-in-error condition
/// and requires a resolved one when there is an abatement; an entered-in-error one carries
/// neither.
pub(super) fn condition(row: &Map<String, Value>) -> Value {
    let get = |key: &str| row.get(key).and_then(Value::as_str).unwrap_or("");
    let retire = row.get("retire").and_then(Value::as_bool).unwrap_or(false);
    let status = |system: &str, code: &str| {
        json!({ "coding": [{ "system": format!("http://terminology.hl7.org/CodeSystem/{system}"), "code": code }] })
    };
    let mut out = json!({
        "resourceType": "Condition",
        "id": get("id"),
        "meta": { "lastUpdated": get("modifie_le"), "source": format!("urn:arcula:source:{}", get("source")) },
        "code": code_of(get("type")),
        "subject": { "display": "Titulaire du compte" },
        "onsetDateTime": get("debut"),
    });
    if retire {
        out["verificationStatus"] = status("condition-ver-status", "entered-in-error");
        return out;
    }
    out["verificationStatus"] = status("condition-ver-status", "confirmed");
    if get("fin").is_empty() {
        out["clinicalStatus"] = status("condition-clinical", "active");
    } else {
        out["clinicalStatus"] = status("condition-clinical", "resolved");
        out["abatementDateTime"] = get("fin").into();
    }
    out
}

/// The Condition as a contained resource: FHIR R4 invariant dom-4 forbids `meta.lastUpdated` and
/// `meta.versionId` there, so only the copy placed in a Composition loses them.
fn contained_condition(row: &Map<String, Value>) -> Value {
    let mut out = condition(row);
    if let Some(meta) = out.get_mut("meta").and_then(Value::as_object_mut) {
        meta.remove("lastUpdated");
        meta.remove("versionId");
    }
    out
}

fn row_of(entry: &Entry) -> Map<String, Value> {
    let mut row = Map::new();
    row.insert("id".into(), entry.id.clone().into());
    row.insert("type".into(), entry.status_type.clone().into());
    row.insert("debut".into(), stamp(&entry.debut).into());
    if let Some(fin) = &entry.fin {
        row.insert("fin".into(), stamp(fin).into());
    }
    row.insert("source".into(), entry.source.clone().into());
    row.insert("modifie_le".into(), stamp(&entry.at).into());
    row.insert("retire".into(), entry.retire.into());
    let fhir = condition(&row).to_string();
    row.insert("fhir_json".into(), fhir.into());
    row
}

/// The public part of a row (everything but the derived JSON).
fn state_of(row: &Map<String, Value>) -> Value {
    let pick = |key: &str| row.get(key).cloned().unwrap_or(Value::Null);
    json!({
        "id": pick("id"), "type": pick("type"), "debut": pick("debut"), "fin": pick("fin"),
        "source": pick("source"), "modifie_le": pick("modifie_le"),
        "retire": row.get("retire").and_then(Value::as_bool).unwrap_or(false),
    })
}

fn is_id(id: &str) -> impl Fn(&Map<String, Value>) -> bool + '_ {
    move |row| row.get("id").and_then(Value::as_str) == Some(id)
}

/// Applies the entries in order on the base, journals what changed, and says for each what was
/// kept. The base is checked against the model, or created with the first row.
pub(super) fn write(ctx: &mut Context<'_>, entries: &[Entry]) -> Result<Vec<(Outcome, Value)>, WriteError> {
    let mut table = ingest::ensure_table(ctx, STATUSES, STATUS_COLUMNS)?;
    let mut out = Vec::new();
    for entry in entries {
        let stored = table.rows().find(is_id(&entry.id));
        let outcome = decide(stored.as_ref(), &entry.at);
        let kept = if outcome.applied() {
            let row = row_of(entry);
            let desired = row.clone();
            table.upsert(is_id(&entry.id), move |_| desired.clone());
            row
        } else {
            stored.unwrap_or_default()
        };
        let mut answer = json!({
            "id": entry.id,
            "outcome": outcome.as_str(),
            "applied": outcome.applied(),
            "state": state_of(&kept),
        });
        match outcome {
            Outcome::Ignored => answer["reason"] = "older".into(),
            Outcome::Unchanged => answer["reason"] = "same_instant".into(),
            _ => {}
        }
        out.push((outcome, answer));
    }
    ingest::flush(ctx, Some(&mut table))?;
    Ok(out)
}

/// Checks the base of the statuses before anything of the batch is written, so that a base with
/// an unexpected schema refuses the call whole instead of after the other kinds were stored.
/// Nothing is created or journaled here.
pub(super) fn check_base(ctx: &Context<'_>, records: &[Record]) -> Result<(), WriteError> {
    if records.iter().any(|record| handles(&record.kind)) {
        ingest::ensure_table(ctx, STATUSES, STATUS_COLUMNS)?;
    }
    Ok(())
}

/// The records of kind `status_period` of a `health_ingest` call.
pub(super) fn run(
    ctx: &mut Context<'_>,
    records: &[Record],
    summary: &mut Summary,
    written: &mut Written,
    answers: &mut Vec<Value>,
) -> Result<(), WriteError> {
    let now = arcula_core::now();
    let mut entries = Vec::new();
    for (index, record) in records.iter().enumerate().filter(|(_, record)| handles(&record.kind)) {
        match entry_of(record, ctx.source, now) {
            Ok(entry) => {
                summary.records_ok += 1;
                entries.push(entry);
            }
            Err(refused) => summary.fail(refused.reason, error_entry(index, record, &refused)),
        }
    }
    if entries.is_empty() {
        return Ok(());
    }
    for (outcome, answer) in write(ctx, &entries)? {
        match outcome {
            Outcome::Created => written.rows.created += 1,
            Outcome::Updated => written.rows.updated += 1,
            Outcome::Unchanged | Outcome::Ignored => written.rows.unchanged += 1,
        }
        answers.push(answer);
    }
    Ok(())
}

// ---- reading ---------------------------------------------------------------------------------

/// Whether the period covers an instant, cancelled or not: started, and not yet ended.
fn covers(row: &Map<String, Value>, at: &DateTime<Utc>) -> bool {
    let Some(debut) = row_instant(row, "debut") else { return false };
    debut <= *at && row_instant(row, "fin").is_none_or(|fin| *at < fin)
}

/// Whether the status holds at an instant: not cancelled, started, and not yet ended.
fn active_at(row: &Map<String, Value>, at: &DateTime<Utc>) -> bool {
    !row.get("retire").and_then(Value::as_bool).unwrap_or(false) && covers(row, at)
}

/// Whether the period meets `[from, to)`; a missing bound is open.
fn overlaps(row: &Map<String, Value>, from: Option<&DateTime<Utc>>, to: Option<&DateTime<Utc>>) -> bool {
    let Some(debut) = row_instant(row, "debut") else { return false };
    to.is_none_or(|to| debut < *to) && from.is_none_or(|from| row_instant(row, "fin").is_none_or(|fin| fin > *from))
}

fn status_rows(state: &State, account: &str, space: &str) -> Vec<Map<String, Value>> {
    find_base(state, account, space, STATUSES)
        .map(|base| Table::from_base(base).rows().collect())
        .unwrap_or_default()
}

/// Latest start first, then by id so the order never depends on the journal.
fn sort_newest(rows: &mut [Map<String, Value>]) {
    rows.sort_by(|a, b| {
        let key = |row: &Map<String, Value>| (row_instant(row, "debut"), row.get("id").and_then(Value::as_str).map(str::to_owned));
        key(b).cmp(&key(a))
    });
}

fn item_of(row: &Map<String, Value>, at: &DateTime<Utc>) -> Value {
    let mut item = state_of(row);
    item["actif"] = active_at(row, at).into();
    item
}

// ---- tools -----------------------------------------------------------------------------------

const READ_FIELDS: &[Field] = &[
    ("space", Kind::Text, false),
    ("at", Kind::Text, false),
    ("from", Kind::Text, false),
    ("to", Kind::Text, false),
    ("type", Kind::Text, false),
    ("include_retired", Kind::Boolean, false),
    ("limit", Kind::Limit(200), false),
];
const SET_FIELDS: &[Field] = &[
    ("space", Kind::Text, false),
    ("id", Kind::Text, false),
    ("type", Kind::Text, false),
    ("debut", Kind::Text, false),
    ("fin", Kind::Text, false),
    ("retire", Kind::Boolean, false),
    ("modifie_le", Kind::Text, false),
];
const END_FIELDS: &[Field] = &[
    ("space", Kind::Text, false),
    ("id", Kind::Text, true),
    ("fin", Kind::Text, false),
    ("modifie_le", Kind::Text, false),
];
const DAY_FIELDS: &[Field] = &[("space", Kind::Text, false), ("date", Kind::Text, false)];

pub fn handles_tool(name: &str) -> bool {
    matches!(name, "health_statuses" | "health_status_set" | "health_status_end" | "health_day")
}

/// Offered to a health key (same grant as `health_symptoms`) and to the other keys.
pub fn read_tool() -> Value {
    json!({
        "name": "health_statuses",
        "description": "Lit les statuts de la personne (base \"Statuts\" ; type malade pour l'instant) : id, type, debut, fin (absente tant que le statut dure), source (app | agent | arcula), modifie_le (instant UTC de la dernière modification), retire (période annulée), actif. Sans argument : les statuts actifs maintenant. at : actifs à un instant (ISO 8601, ou une date AAAA-MM-JJ = début de ce jour à Paris). from et to : toutes les périodes qui touchent l'intervalle (une date seule vaut son début pour from et sa fin pour to) ; at exclut from et to. type filtre ; include_retired true ajoute les périodes annulées (utile pour synchroniser) ; limit 1 à 200 (50 par défaut). Plus récent d'abord. Lecture seule ; space est facultatif quand un seul espace convient.",
        "inputSchema": {
            "type": "object",
            "properties": {
                "space": { "type": "string" }, "at": { "type": "string" }, "from": { "type": "string" },
                "to": { "type": "string" }, "type": { "type": "string" }, "include_retired": { "type": "boolean" },
                "limit": { "type": "integer", "minimum": 1, "maximum": 200 }
            },
            "required": [],
            "additionalProperties": false
        }
    })
}

fn set_tool() -> Value {
    json!({
        "name": "health_status_set",
        "description": "Pose ou met à jour un statut : id (UUID ; généré si absent) désigne la période, type (malade par défaut), debut (instant ISO 8601, ou date AAAA-MM-JJ = début du jour à Paris ; maintenant par défaut), fin (instant ; absente = en cours), retire true annule la période sans la supprimer. Pour un id déjà connu, les champs omis gardent la valeur retenue. modifie_le (instant ISO 8601) date le changement chez celui qui le décide, maintenant par défaut. Le dernier modifie_le d'un id l'emporte : une écriture plus ancienne est ignorée (outcome ignored, applied false) et state donne l'état retenu ; à égalité, la valeur retenue reste. La source écrite est agent. Réponse : {space, id, outcome created|updated|unchanged|ignored, applied, state}.",
        "inputSchema": {
            "type": "object",
            "properties": {
                "space": { "type": "string" }, "id": { "type": "string" }, "type": { "type": "string" },
                "debut": { "type": "string" }, "fin": { "type": "string" }, "retire": { "type": "boolean" },
                "modifie_le": { "type": "string" }
            },
            "required": [],
            "additionalProperties": false
        }
    })
}

fn end_tool() -> Value {
    json!({
        "name": "health_status_end",
        "description": "Termine un statut en cours : id (obligatoire, doit exister), fin (instant ISO 8601, maintenant par défaut, pas avant debut), modifie_le (maintenant par défaut). Même règle de conflit que health_status_set. Réponse : {space, id, outcome, applied, state}.",
        "inputSchema": {
            "type": "object",
            "properties": {
                "space": { "type": "string" }, "id": { "type": "string" }, "fin": { "type": "string" },
                "modifie_le": { "type": "string" }
            },
            "required": ["id"],
            "additionalProperties": false
        }
    })
}

fn day_tool() -> Value {
    json!({
        "name": "health_day",
        "description": "La journée santé d'une date locale (aujourd'hui à Paris par défaut) en une lecture : statuts actifs ce jour-là, ligne de la vue santé quotidienne (priorité), signes du jour, vue_compacte (texte court) et composition (FHIR R4 Composition de la journée, construite à la lecture, avec les statuts en Condition). Lecture seule ; space est facultatif quand un seul espace convient.",
        "inputSchema": {
            "type": "object",
            "properties": { "space": { "type": "string" }, "date": { "type": "string" } },
            "required": [],
            "additionalProperties": false
        }
    })
}

/// The tools of the keys that are not health keys (a health key writes with `health_ingest`).
pub fn agent_tools() -> Vec<Value> {
    vec![read_tool(), set_tool(), end_tool(), day_tool()]
}

pub fn is_write(name: &str) -> bool {
    matches!(name, "health_status_set" | "health_status_end")
}

/// The space of a call: the one named, else the default health space when it fits, else the
/// only one that fits. `write` asks for a write grant, else read access is enough.
fn space_of(auth: &KeyAuth, state: &State, args: &Value, write: bool) -> Result<String, Fail> {
    let allowed = |space: &str| if write { writable(auth, state, space) } else { visible(auth, state, space) };
    if let Some(space) = args.get("space").and_then(Value::as_str) {
        allowed(space)?;
        return Ok(space.to_owned());
    }
    let mut spaces: Vec<&str> = state
        .spaces
        .keys()
        .filter(|(owner, _)| owner == &auth.account)
        .map(|(_, space)| space.as_str())
        .filter(|space| allowed(space).is_ok())
        .collect();
    spaces.sort_unstable();
    if spaces.contains(&DEFAULT_SPACE) {
        return Ok(DEFAULT_SPACE.to_owned());
    }
    match spaces.as_slice() {
        [only] => Ok((*only).to_owned()),
        _ => Err(invalid("space is required when several spaces fit")),
    }
}

fn refused(reason: Reject) -> Fail {
    invalid(&reason.message)
}

fn text_arg<'a>(args: &'a Value, key: &str) -> Option<&'a str> {
    args.get(key).and_then(Value::as_str)
}

pub fn call(app: &crate::App, auth: &KeyAuth, name: &str, args: &Value) -> Result<Value, Fail> {
    let fields = match name {
        "health_statuses" => READ_FIELDS,
        "health_status_set" => SET_FIELDS,
        "health_status_end" => END_FIELDS,
        _ => DAY_FIELDS,
    };
    check_object(fields, args, "").map_err(|detail| invalid(&detail))?;
    let mut store = app
        .memory(&auth.account)
        .ok_or(("store_unavailable", "magasin occupé".to_string()))?;
    let state = store.state().map_err(|_| ("internal_error", "Internal error".to_string()))?;
    let now = arcula_core::now();
    match name {
        // A health key reads with the grant it writes with, like `health_symptoms`.
        "health_statuses" => read(&state, auth, args, auth.scope == arcula_core::KeyScope::Health),
        "health_day" => day(&state, auth, args),
        _ => {
            let space = space_of(auth, &state, args, true)?;
            let entry = agent_entry(&state, auth, &space, args, name == "health_status_end", now)?;
            let mut ctx = Context {
                store: &mut store,
                state: &state,
                account: &auth.account,
                space: &space,
                source: "agent",
                author: &auth.name,
            };
            let mut done = write(&mut ctx, &[entry]).map_err(|error| match error {
                WriteError::Invalid(message) => ("invalid_argument", message),
                WriteError::Internal => ("internal_error", "Internal error".to_string()),
            })?;
            let (_, mut answer) = done.pop().ok_or(("internal_error", "Internal error".to_string()))?;
            answer["space"] = space.into();
            Ok(answer)
        }
    }
}

/// The whole state an agent call comes to: what it says, over what is stored for the id.
fn agent_entry(state: &State, auth: &KeyAuth, space: &str, args: &Value, ending: bool, now: i64) -> Result<Entry, Fail> {
    let id = match text_arg(args, "id") {
        Some(id) => id.to_owned(),
        None if ending => return Err(invalid("id is required")),
        None => uuid::Uuid::new_v4().to_string(),
    };
    check_id(&id).map_err(refused)?;
    let stored = status_rows(state, &auth.account, space).into_iter().find(is_id(&id));
    if ending && stored.is_none() {
        return Err(invalid("no status with this id: it cannot be ended"));
    }
    let kept = |key: &str| stored.as_ref().and_then(|row| row.get(key)).and_then(Value::as_str);
    let status_type = text_arg(args, "type").or(kept("type")).unwrap_or("malade").to_owned();
    check_type(&status_type).map_err(refused)?;
    let debut = match text_arg(args, "debut").or(kept("debut")) {
        Some(text) => parse_start(text, "debut").map_err(refused)?,
        None => clock(),
    };
    let fin = match text_arg(args, "fin") {
        Some(text) => Some(parse_instant(text, "fin").map_err(refused)?),
        None if ending => Some(clock()),
        None => kept("fin").map(|text| parse_instant(text, "fin")).transpose().map_err(refused)?,
    };
    check_period(&debut, &fin).map_err(refused)?;
    let retire = args
        .get("retire")
        .and_then(Value::as_bool)
        .or_else(|| stored.as_ref().and_then(|row| row.get("retire")).and_then(Value::as_bool))
        .unwrap_or(false);
    let at = match text_arg(args, "modifie_le") {
        Some(text) => parse_modified(text, now).map_err(refused)?,
        None => clock(),
    };
    Ok(Entry { id, status_type, debut, fin, retire, source: "agent".into(), at })
}

/// A bound of a reading: a date alone is the start of the day, or its end for an upper bound.
fn bound(text: &str, field: &str, upper: bool) -> Result<DateTime<Utc>, Fail> {
    match crate::civil::parse_date(text) {
        Some(days) => Ok(instant(crate::civil::paris_day_start(days + i64::from(upper)))),
        None => parse_instant(text, field).map_err(refused),
    }
}

fn read(state: &State, auth: &KeyAuth, args: &Value, health: bool) -> Result<Value, Fail> {
    let (at, from, to) = (text_arg(args, "at"), text_arg(args, "from"), text_arg(args, "to"));
    if at.is_some() && (from.is_some() || to.is_some()) {
        return Err(invalid("at excludes from and to"));
    }
    let space = space_of(auth, state, args, health)?;
    let limit = args.get("limit").and_then(Value::as_u64).unwrap_or(50) as usize;
    let all = args.get("include_retired").and_then(Value::as_bool).unwrap_or(false);
    let wanted = text_arg(args, "type");
    let period = from.is_some() || to.is_some();
    let from = from.map(|text| bound(text, "from", false)).transpose()?;
    let to = to.map(|text| bound(text, "to", true)).transpose()?;
    let at = match at {
        Some(text) => parse_start(text, "at").map_err(refused)?,
        None => clock(),
    };
    let mut rows: Vec<Map<String, Value>> = status_rows(state, &auth.account, &space)
        .into_iter()
        .filter(|row| wanted.is_none_or(|wanted| row.get("type").and_then(Value::as_str) == Some(wanted)))
        .filter(|row| all || !row.get("retire").and_then(Value::as_bool).unwrap_or(false))
        .filter(|row| if period { overlaps(row, from.as_ref(), to.as_ref()) } else { if all { covers(row, &at) } else { active_at(row, &at) } })
        .collect();
    sort_newest(&mut rows);
    let total = rows.len();
    rows.truncate(limit);
    let items: Vec<Value> = rows.iter().map(|row| item_of(row, &at)).collect();
    let mut out = json!({ "space": space, "total": total, "items": items });
    if period {
        out["from"] = from.map(|at| stamp(&at)).into();
        out["to"] = to.map(|at| stamp(&at)).into();
    } else {
        out["at"] = stamp(&at).into();
    }
    Ok(out)
}

/// The Composition of a day: what Arcula knows of it, in FHIR R4. Built on each read, never
/// stored (a Bundle document is immutable, a day is not). The statuses are contained Conditions.
fn composition(date: &str, statuses: &[Map<String, Value>]) -> Value {
    let mut out = json!({
        "resourceType": "Composition",
        "id": format!("sante-jour-{date}"),
        "status": "preliminary",
        "type": { "coding": [{ "system": "http://loinc.org", "code": "34133-9", "display": "Summary of Episode Note" }] },
        "date": date,
        "author": [{ "display": "Arcula" }],
        "title": format!("Journée santé {date}"),
    });
    if !statuses.is_empty() {
        out["contained"] = statuses.iter().map(contained_condition).collect();
        out["section"] = json!([{
            "title": "Statuts",
            "entry": statuses.iter().map(|row| json!({ "reference": format!("#{}", row.get("id").and_then(Value::as_str).unwrap_or("")) })).collect::<Vec<_>>()
        }]);
    }
    out
}

fn day(state: &State, auth: &KeyAuth, args: &Value) -> Result<Value, Fail> {
    let date = text_arg(args, "date").map(str::to_owned).unwrap_or_else(crate::daily::today);
    let days = crate::civil::parse_date(&date).ok_or_else(|| invalid("date must be a date YYYY-MM-DD"))?;
    let space = space_of(auth, state, args, false)?;
    let (start, end) = (instant(crate::civil::paris_day_start(days)), instant(crate::civil::paris_day_start(days + 1)));
    let mut statuses: Vec<Map<String, Value>> = status_rows(state, &auth.account, &space)
        .into_iter()
        .filter(|row| !row.get("retire").and_then(Value::as_bool).unwrap_or(false))
        .filter(|row| overlaps(row, Some(&start), Some(&end)))
        .collect();
    sort_newest(&mut statuses);
    let on_date = |row: &Map<String, Value>| row.get("date").and_then(Value::as_str) == Some(date.as_str());
    let daily = find_base(state, &auth.account, &space, DAILY_VIEW).and_then(|base| Table::from_base(base).rows().find(on_date));
    let signs: Vec<Value> = find_base(state, &auth.account, &space, SYMPTOMS)
        .map(|base| {
            Table::from_base(base)
                .rows()
                .filter(on_date)
                .map(|row| {
                    let pick = |key: &str| row.get(key).cloned().unwrap_or(Value::Null);
                    json!({ "id_entree": pick("id_entree"), "instant": pick("instant"), "categorie": pick("categorie"),
                            "intensite": pick("intensite"), "libelle": pick("libelle"), "note": pick("note") })
                })
                .collect()
        })
        .unwrap_or_default();
    let mut lines = vec![format!("{date} | santé")];
    for row in &statuses {
        let get = |key: &str| row.get(key).and_then(Value::as_str).unwrap_or("");
        let until = if get("fin").is_empty() { "en cours".to_owned() } else { format!("jusqu'au {}", get("fin")) };
        lines.push(format!("STATUT {} depuis {} ({until}, {})", get("type"), get("debut"), get("source")));
    }
    if !signs.is_empty() {
        let names: Vec<String> = signs.iter().map(|sign| format!("{} ({})", sign["categorie"].as_str().unwrap_or(""), sign["intensite"].as_str().unwrap_or(""))).collect();
        lines.push(format!("SIGNES {}", names.join(" ; ")));
    }
    let now = clock();
    Ok(json!({
        "space": space,
        "date": date,
        // Every status listed overlaps the day, so `actif` would say nothing here: the field is
        // `actif_maintenant`, whether the status holds at this very moment.
        "statuts": statuses.iter().map(|row| {
            let mut item = item_of(row, &now);
            if let Some(map) = item.as_object_mut() {
                if let Some(flag) = map.remove("actif") {
                    map.insert("actif_maintenant".into(), flag);
                }
            }
            item
        }).collect::<Vec<_>>(),
        "sante_quotidienne": daily,
        "signes": signs,
        "vue_compacte": lines.join("\n"),
        "composition": composition(&date, &statuses),
    }))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn at(text: &str) -> DateTime<Utc> {
        DateTime::parse_from_rfc3339(text).unwrap().with_timezone(&Utc)
    }

    fn record(id: &str, data: Value) -> Record {
        serde_json::from_value(json!({ "kind": "status_period", "id": id, "data": data })).unwrap()
    }

    fn good() -> Value {
        json!({ "type": "malade", "debut": "2026-01-05T08:00:00Z", "modifie_le": "2026-01-05T08:00:00Z" })
    }

    const NOW: i64 = 1_800_000_000;
    const ID: &str = "6f0c1d2e-3a4b-4c5d-8e9f-0a1b2c3d4e5f";

    fn row(entry: &Entry) -> Map<String, Value> {
        row_of(entry)
    }

    fn entry(fin: Option<&str>, retire: bool, modified: &str) -> Entry {
        Entry {
            id: ID.into(),
            status_type: "malade".into(),
            debut: at("2026-01-05T08:00:00Z"),
            fin: fin.map(at),
            retire,
            source: "agent".into(),
            at: at(modified),
        }
    }

    #[test]
    fn the_latest_dated_change_wins_and_a_tie_keeps_the_stored_row() {
        assert_eq!(decide(None, &at("2026-01-05T08:00:00Z")), Outcome::Created);
        let stored = row(&entry(None, false, "2026-01-05T08:00:00Z"));
        assert_eq!(decide(Some(&stored), &at("2026-01-05T08:00:01Z")), Outcome::Updated);
        assert_eq!(decide(Some(&stored), &at("2026-01-05T08:00:00Z")), Outcome::Unchanged);
        assert_eq!(decide(Some(&stored), &at("2026-01-05T07:59:59Z")), Outcome::Ignored);
        // The same instant written with another offset is the same instant.
        assert_eq!(decide(Some(&stored), &at("2026-01-05T09:00:00+01:00")), Outcome::Unchanged);
        let mut broken = stored.clone();
        broken.insert("modifie_le".into(), "n'importe quoi".into());
        assert_eq!(decide(Some(&broken), &at("2026-01-05T08:00:00Z")), Outcome::Updated);
    }

    #[test]
    fn an_instant_is_stored_in_utc_with_only_the_digits_it_needs() {
        assert_eq!(stamp(&at("2026-01-05T09:00:00+01:00")), "2026-01-05T08:00:00Z");
        assert_eq!(stamp(&at("2026-01-05T08:00:00.250Z")), "2026-01-05T08:00:00.250Z");
    }

    #[test]
    fn a_date_alone_starts_the_day_in_paris() {
        assert_eq!(stamp(&parse_start("2026-01-05", "debut").unwrap()), "2026-01-04T23:00:00Z");
        assert_eq!(stamp(&parse_start("2026-07-01", "debut").unwrap()), "2026-06-30T22:00:00Z");
        // The day of the change to summer time starts at +1 and ends at +2.
        assert_eq!(stamp(&parse_start("2026-03-29", "debut").unwrap()), "2026-03-28T23:00:00Z");
        assert_eq!(stamp(&parse_start("2026-03-30", "debut").unwrap()), "2026-03-29T22:00:00Z");
        // The day of the change back to winter time starts at +2 and ends at +1.
        assert_eq!(stamp(&parse_start("2026-10-25", "debut").unwrap()), "2026-10-24T22:00:00Z");
        assert_eq!(stamp(&parse_start("2026-10-26", "debut").unwrap()), "2026-10-25T23:00:00Z");
        assert_eq!(parse_start("2026-01-05T08:00:00", "debut").unwrap_err().reason, "bad_timestamp");
        assert_eq!(parse_start("hier", "debut").unwrap_err().reason, "bad_timestamp");
    }

    #[test]
    fn a_record_is_checked_field_by_field() {
        let parsed = entry_of(&record(ID, good()), "app", NOW).unwrap();
        assert_eq!((parsed.status_type.as_str(), parsed.source.as_str(), parsed.fin, parsed.retire), ("malade", "app", None, false));
        let day = entry_of(&record(ID, json!({ "type": "malade", "debut": "2026-01-05", "modifie_le": "2026-01-05T08:00:00Z" })), "agent", NOW).unwrap();
        assert_eq!(stamp(&day.debut), "2026-01-04T23:00:00Z");
        let with = |change: &dyn Fn(&mut Value), id: &str, source: &str| {
            let mut data = good();
            change(&mut data);
            entry_of(&record(id, data), source, NOW).unwrap_err().reason
        };
        assert_eq!(with(&|_| {}, "a b", "agent"), "bad_id");
        assert_eq!(with(&|_| {}, "", "agent"), "bad_id");
        assert_eq!(with(&|_| {}, ID, "apple-sante"), "bad_source");
        assert_eq!(with(&|d| d["type"] = "fievre".into(), ID, "agent"), "unknown_type");
        assert_eq!(with(&|d| { d.as_object_mut().unwrap().remove("type"); }, ID, "agent"), "missing_field");
        assert_eq!(with(&|d| { d.as_object_mut().unwrap().remove("debut"); }, ID, "agent"), "missing_field");
        assert_eq!(with(&|d| { d.as_object_mut().unwrap().remove("modifie_le"); }, ID, "agent"), "missing_field");
        assert_eq!(with(&|d| d["debut"] = 12.into(), ID, "agent"), "bad_field_type");
        assert_eq!(with(&|d| d["retire"] = "oui".into(), ID, "agent"), "bad_field_type");
        assert_eq!(with(&|d| d["fin"] = "2026-01-05".into(), ID, "agent"), "bad_timestamp");
        assert_eq!(with(&|d| d["fin"] = "2026-01-05T07:00:00Z".into(), ID, "agent"), "fin_before_debut");
        assert_eq!(with(&|d| d["modifie_le"] = "hier".into(), ID, "agent"), "bad_timestamp");
        assert_eq!(with(&|d| d["modifie_le"] = "2099-01-05T08:00:00Z".into(), ID, "agent"), "future_timestamp");
        assert_eq!(with(&|d| d["fin"] = Value::Null, ID, "agent"), "null_not_allowed");
        assert_eq!(with(&|d| d["x"] = 1.into(), ID, "agent"), "unknown_field");
    }

    #[test]
    fn a_status_is_active_between_its_start_and_its_end_unless_cancelled() {
        let open = row(&entry(None, false, "2026-01-05T08:00:00Z"));
        let closed = row(&entry(Some("2026-01-07T08:00:00Z"), false, "2026-01-07T08:00:00Z"));
        let cancelled = row(&entry(None, true, "2026-01-07T08:00:00Z"));
        assert!(!active_at(&open, &at("2026-01-05T07:59:59Z")));
        assert!(active_at(&open, &at("2026-01-05T08:00:00Z")));
        assert!(active_at(&open, &at("2030-01-01T00:00:00Z")));
        assert!(active_at(&closed, &at("2026-01-07T07:59:59Z")));
        assert!(!active_at(&closed, &at("2026-01-07T08:00:00Z")));
        assert!(!active_at(&cancelled, &at("2026-01-06T00:00:00Z")));
        let (from, to) = (at("2026-01-07T00:00:00Z"), at("2026-01-08T00:00:00Z"));
        assert!(overlaps(&closed, Some(&from), Some(&to)));
        assert!(!overlaps(&closed, Some(&at("2026-01-07T08:00:00Z")), Some(&to)));
        assert!(!overlaps(&open, None, Some(&at("2026-01-05T08:00:00Z"))));
        assert!(overlaps(&open, Some(&from), None));
    }

    #[test]
    fn the_condition_follows_the_r4_rules_on_status_and_abatement() {
        let running = condition(&row(&entry(None, false, "2026-01-05T08:00:00Z")));
        assert_eq!(running["resourceType"], "Condition");
        assert_eq!(running["id"], ID);
        assert_eq!(running["code"]["coding"][0]["system"], LOCAL_SYSTEM);
        assert_eq!(running["code"]["coding"][0]["code"], "statut-malade");
        assert_eq!(running["code"]["coding"][1]["system"], "http://snomed.info/sct");
        assert_eq!(running["code"]["coding"][1]["code"], "367391008");
        assert_eq!(running["onsetDateTime"], "2026-01-05T08:00:00Z");
        assert_eq!(running["clinicalStatus"]["coding"][0]["code"], "active");
        assert_eq!(running["verificationStatus"]["coding"][0]["code"], "confirmed");
        assert!(running.get("abatementDateTime").is_none());
        let ended = condition(&row(&entry(Some("2026-01-07T08:00:00Z"), false, "2026-01-07T08:00:00Z")));
        assert_eq!(ended["clinicalStatus"]["coding"][0]["code"], "resolved");
        assert_eq!(ended["abatementDateTime"], "2026-01-07T08:00:00Z");
        let cancelled = condition(&row(&entry(Some("2026-01-07T08:00:00Z"), true, "2026-01-07T08:00:00Z")));
        assert_eq!(cancelled["verificationStatus"]["coding"][0]["code"], "entered-in-error");
        assert!(cancelled.get("clinicalStatus").is_none());
        assert!(cancelled.get("abatementDateTime").is_none());
    }

    #[test]
    fn a_row_has_the_columns_of_the_model_and_its_json_comes_from_them() {
        let stored = row(&entry(None, false, "2026-01-05T08:00:00Z"));
        for (column, _, required) in STATUS_COLUMNS {
            assert!(!*required || stored.contains_key(*column), "{column}");
        }
        assert!(!stored.contains_key("fin"));
        let fhir: Value = serde_json::from_str(stored["fhir_json"].as_str().unwrap()).unwrap();
        assert_eq!(fhir["meta"]["lastUpdated"], stored["modifie_le"]);
        assert_eq!(fhir["meta"]["source"], "urn:arcula:source:agent");
    }

    #[test]
    fn a_composition_lists_the_statuses_of_the_day() {
        let stored = row(&entry(None, false, "2026-01-05T08:00:00Z"));
        let with = composition("2026-01-05", &[stored]);
        assert_eq!(with["resourceType"], "Composition");
        assert_eq!(with["type"]["coding"][0]["code"], "34133-9");
        assert_eq!(with["section"][0]["entry"][0]["reference"], format!("#{ID}"));
        assert_eq!(with["contained"][0]["id"], ID);
        assert!(composition("2026-01-05", &[]).get("section").is_none());
    }

    #[test]
    fn a_contained_condition_carries_no_last_updated_nor_version() {
        // FHIR R4 invariant dom-4: a contained resource has neither meta.versionId nor meta.lastUpdated.
        let stored = row(&entry(None, false, "2026-01-05T08:00:00Z"));
        let with = composition("2026-01-05", &[stored.clone()]);
        let meta = &with["contained"][0]["meta"];
        assert!(meta.get("lastUpdated").is_none() && meta.get("versionId").is_none());
        // The Condition kept in the row is not changed by it.
        assert!(condition(&stored)["meta"]["lastUpdated"].is_string());
    }

    #[test]
    fn a_cancelled_period_is_listed_at_its_start_like_an_active_one() {
        let at_start = at("2026-01-05T08:00:00Z");
        for retired in [false, true] {
            let stored = row(&entry(None, retired, "2026-01-05T08:00:00Z"));
            assert!(covers(&stored, &at_start), "{retired}");
            assert_eq!(active_at(&stored, &at_start), !retired);
        }
    }
}
