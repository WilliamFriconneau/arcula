// SPDX-License-Identifier: AGPL-3.0-only
//! Typed table tools (`base_create`, `base_list`, `base_rows`, `base_add`, `base_update`,
//! `base_retire`, `base_drop`) with the names, parameters and answers of the usual
//! memory-server surface. A base and its rows live in the journal (events `base_created`,
//! `rows_added`, `row_superseded`, `row_retired`, `base_dropped`); a row is never erased.

use std::collections::HashMap;

use arcula_core::{
    AnomalyKind, Base, BaseColumn, BaseRow, EventKind, KeyAuth, NewEvent, RowStatus, State,
};
use base64::Engine;
use serde_json::{json, Map, Value};

use crate::App;

pub type Fail = (&'static str, String);

pub const NAMES: &[&str] = &[
    "base_create",
    "base_list",
    "base_rows",
    "base_add",
    "base_update",
    "base_retire",
    "base_drop",
];

const MAX_VALUES_BYTES: usize = 20_000;
const DEFAULT_LIMIT: usize = 50;
const RESPONSE_CAP: usize = 24_000;
const ENVELOPE: usize = 400;
const CANDIDATES: usize = 5;
const RESERVED_COLUMNS: [&str; 2] = ["id", "at"];

pub fn knows(name: &str) -> bool {
    NAMES.contains(&name)
}

pub fn is_write(name: &str) -> bool {
    matches!(name, "base_create" | "base_add" | "base_update" | "base_retire" | "base_drop")
}

pub(crate) fn fail<T>(code: &'static str, detail: impl Into<String>) -> Result<T, Fail> {
    Err((code, detail.into()))
}

pub(crate) fn invalid<T>(detail: impl Into<String>) -> Result<T, Fail> {
    fail("invalid_argument", detail)
}

pub(crate) fn not_found<T>(code: &'static str) -> Result<T, Fail> {
    fail(code, "not found")
}

pub(crate) fn conflict<T>() -> Result<T, Fail> {
    fail("conflict", "Conflict")
}

// ---------------------------------------------------------------------------
// Schemas
// ---------------------------------------------------------------------------

fn tool(name: &str, description: &str, properties: Value, required: &[&str]) -> Value {
    json!({
        "name": name,
        "description": description,
        "inputSchema": {
            "type": "object", "properties": properties, "required": required,
            "additionalProperties": false
        },
        "annotations": { "admin_only": false }
    })
}

pub(crate) const ID_DESCRIPTION: &str = "Id, or prefix of 8+ characters.";

fn id_schema() -> Value {
    json!({ "type": "string", "description": ID_DESCRIPTION })
}

pub fn tools() -> Vec<Value> {
    vec![
        tool(
            "base_create",
            "Create a named table in a space. Column kinds: text, number, integer, bool, date (YYYY-MM-DD). Columns cannot change after creation.",
            json!({
                "space": { "type": "string" },
                "name": { "type": "string" },
                "columns": {
                    "type": "array", "minItems": 1, "maxItems": 40,
                    "items": {
                        "type": "object",
                        "properties": {
                            "name": { "type": "string" },
                            "kind": { "type": "string", "enum": ["text", "number", "integer", "bool", "date"] },
                            "required": { "type": "boolean" }
                        },
                        "required": ["name", "kind"],
                        "additionalProperties": false
                    }
                }
            }),
            &["space", "name", "columns"],
        ),
        tool(
            "base_list",
            "List bases with their columns (written name:kind, no kind for text, * when required) and active row count. Each vault with cards also has a read-only Tâches base (derived), written with the card_* tools. Give space when you know it. full true details the columns.",
            json!({ "space": { "type": "string" }, "full": { "type": "boolean" } }),
            &[],
        ),
        tool(
            "base_rows",
            "List rows of a base, newest first by at. filters {column: exact value}; since and until bound at (unix seconds); next_cursor for more. status is shown when not active, created_at when it differs from at.",
            json!({
                "base": id_schema(),
                "cursor": { "type": "string" },
                "filters": { "type": "object" },
                "limit": { "type": "integer", "minimum": 1, "maximum": 200 },
                "oldest_first": { "type": "boolean" },
                "since": { "type": "integer" },
                "status": { "type": "string", "enum": ["active", "retired", "superseded"] },
                "until": { "type": "integer" }
            }),
            &["base"],
        ),
        tool(
            "base_add",
            "Add 1 to 500 rows, all or nothing; values is keyed by column name. Returns the id of each row; a repeated origin returns the existing row (replayed).",
            json!({
                "base": { "type": "string" },
                "rows": {
                    "type": "array", "minItems": 1, "maxItems": 500,
                    "items": {
                        "type": "object",
                        "properties": {
                            "at": { "type": "integer" },
                            "origin": { "type": "array", "items": { "type": "string" }, "minItems": 2, "maxItems": 2 },
                            "values": { "type": "object" }
                        },
                        "required": ["values"],
                        "additionalProperties": false
                    }
                }
            }),
            &["base", "rows"],
        ),
        tool(
            "base_update",
            "Replace a row: values must hold every value of the row, not only the changes. Returns the new id; the old version stays in history.",
            json!({ "reason": { "type": "string" }, "row": id_schema(), "values": { "type": "object" } }),
            &["row", "values", "reason"],
        ),
        tool(
            "base_retire",
            "Retire an active row, with the reason.",
            json!({ "reason": { "type": "string" }, "row": id_schema() }),
            &["row", "reason"],
        ),
        tool(
            "base_drop",
            "Retire (hide, not erase) a base that has no active row, with the reason. base_create with the same name and columns brings it back.",
            json!({ "base": { "type": "string" }, "reason": { "type": "string" } }),
            &["base", "reason"],
        ),
    ]
}

// ---------------------------------------------------------------------------
// Arguments
// ---------------------------------------------------------------------------

/// Says why `value` does not fit `schema`, naming the first faulty field.
pub(crate) fn check_schema(schema: &Value, value: &Value, path: &str) -> Result<(), String> {
    let here = if path.is_empty() { "arguments" } else { path };
    match schema.get("type").and_then(Value::as_str) {
        Some("object") => {
            let Some(object) = value.as_object() else {
                return Err(format!("{here} must be an object"));
            };
            let properties = schema.get("properties").and_then(Value::as_object);
            if schema.get("additionalProperties") == Some(&json!(false)) {
                if let Some(key) = object
                    .keys()
                    .find(|key| !properties.is_some_and(|known| known.contains_key(*key)))
                {
                    return Err(format!("unknown field `{}`", join(path, key)));
                }
            }
            for name in schema.get("required").and_then(Value::as_array).into_iter().flatten() {
                let name = name.as_str().unwrap_or("");
                if !object.contains_key(name) {
                    return Err(format!("missing field `{}`", join(path, name)));
                }
            }
            for (name, item) in object {
                if let Some(child) = properties.and_then(|known| known.get(name)) {
                    check_schema(child, item, &join(path, name))?;
                }
            }
        }
        Some("array") => {
            let Some(items) = value.as_array() else {
                return Err(format!("`{here}` must be an array"));
            };
            let min = schema.get("minItems").and_then(Value::as_u64).unwrap_or(0) as usize;
            let max = schema.get("maxItems").and_then(Value::as_u64).map_or(usize::MAX, |m| m as usize);
            if items.len() < min || items.len() > max {
                return Err(format!("`{here}` must hold {min} to {max} items"));
            }
            if let Some(child) = schema.get("items") {
                for (index, item) in items.iter().enumerate() {
                    check_schema(child, item, &format!("{path}[{index}]"))?;
                }
            }
        }
        Some("string") => {
            let Some(text) = value.as_str() else {
                return Err(format!("`{here}` must be a string"));
            };
            if let Some(allowed) = schema.get("enum").and_then(Value::as_array) {
                if !allowed.iter().any(|item| item.as_str() == Some(text)) {
                    let names: Vec<&str> = allowed.iter().filter_map(Value::as_str).collect();
                    return Err(format!("`{here}` must be one of {}", names.join(", ")));
                }
            }
        }
        Some("integer") => {
            let Some(number) = value.as_i64() else {
                return Err(format!("`{here}` must be an integer"));
            };
            let min = schema.get("minimum").and_then(Value::as_i64).unwrap_or(i64::MIN);
            let max = schema.get("maximum").and_then(Value::as_i64).unwrap_or(i64::MAX);
            if number < min || number > max {
                return Err(format!("`{here}` must be an integer from {min} to {max}"));
            }
        }
        Some("boolean") => {
            if !value.is_boolean() {
                return Err(format!("`{here}` must be a boolean"));
            }
        }
        _ => {}
    }
    Ok(())
}

fn join(path: &str, name: &str) -> String {
    if path.is_empty() {
        name.to_owned()
    } else {
        format!("{path}.{name}")
    }
}

/// Checks the arguments of a tool against its own schema.
pub(crate) fn validate_args(tools: &[Value], name: &str, args: &Value) -> Result<(), Fail> {
    let schema = tools
        .iter()
        .find(|tool| tool["name"] == name)
        .map(|tool| tool["inputSchema"].clone())
        .unwrap_or(Value::Null);
    check_schema(&schema, args, "").map_err(|detail| {
        let detail: String = detail.chars().take(300).collect();
        ("invalid_argument", format!("Invalid tool arguments: {detail}"))
    })
}

fn text<'a>(args: &'a Value, field: &str) -> &'a str {
    args.get(field).and_then(Value::as_str).unwrap_or("")
}

// ---------------------------------------------------------------------------
// Rights and ids
// ---------------------------------------------------------------------------

pub(crate) struct Access<'a> {
    pub app: &'a App,
    pub auth: &'a KeyAuth,
    pub state: &'a State,
    pub tool: &'a str,
}

impl<'a> Access<'a> {
    pub fn log(&self, kind: AnomalyKind, space: &str) {
        if let Ok(mut store) = self.app.store.lock() {
            let _ = store.record_anomaly(&self.auth.account, &self.auth.name, kind, Some(self.tool), Some(space));
        }
    }

    pub fn can_read(&self, space: &str) -> bool {
        self.auth.allows_space(space) && !self.state.is_retired(&self.auth.account, space)
    }

    /// A space the key cannot read, a deposit-only space and a retired space answer
    /// "not found", and the refusal is journaled.
    pub fn read(&self, space: &str) -> Result<(), Fail> {
        if self.can_read(space) {
            return Ok(());
        }
        self.log(AnomalyKind::ForbiddenSpace, space);
        fail("space_not_allowed", "not found")
    }

    pub fn write(&self, space: &str) -> Result<(), Fail> {
        self.read(space)?;
        if self.auth.write_grant(space) {
            return Ok(());
        }
        self.log(AnomalyKind::ForbiddenWrite, space);
        fail("space_not_allowed", "Write access required")
    }

    fn ambiguous<T>(&self, found: &[String]) -> Result<T, Fail> {
        fail(
            "ambiguous_id",
            format!(
                "ambiguous: several objects match this prefix, give more characters. Candidates (up to {CANDIDATES}): {}",
                found.iter().take(CANDIDATES).cloned().collect::<Vec<_>>().join(", ")
            ),
        )
    }

    /// A base of the account by full id or by hexadecimal prefix of 8 characters or more
    /// that designates one readable base. A dropped base is not found.
    pub fn base(&self, wanted: &str) -> Result<&'a Base, Fail> {
        let account = self.auth.account.as_str();
        let state: &'a State = self.state;
        if let Some(base) = state.live_bases(account).find(|base| base.id == wanted) {
            self.read(&base.space)?;
            return Ok(base);
        }
        let prefix = wanted.to_ascii_lowercase();
        let by_name = || -> Option<&'a Base> {
            let key = crate::rules::norm(wanted.trim());
            let named: Vec<&Base> = state
                .live_bases(account)
                .filter(|base| crate::rules::norm(&base.name) == key && self.can_read(&base.space))
                .collect();
            (named.len() == 1).then(|| named[0])
        };
        if prefix.len() < 8 || !prefix.bytes().all(|b| b.is_ascii_hexdigit()) {
            return by_name().map_or_else(|| not_found("base_not_found"), Ok);
        }
        let found: Vec<&Base> = state
            .live_bases(account)
            .filter(|base| base.id.to_ascii_lowercase().starts_with(&prefix) && self.can_read(&base.space))
            .collect();
        match found.len() {
            0 => by_name().map_or_else(|| not_found("base_not_found"), Ok),
            1 => Ok(found[0]),
            _ => self.ambiguous(&found.iter().map(|base| base.id.clone()).collect::<Vec<_>>()),
        }
    }

    /// A row of a readable base of the account, by full id or by prefix.
    pub fn row(&self, wanted: &str) -> Result<(&'a Base, &'a BaseRow), Fail> {
        let account = self.auth.account.as_str();
        let state: &'a State = self.state;
        let all = || state.bases.values().filter(|base| base.account == account);
        let prefix = wanted.to_ascii_lowercase();
        if let Some((base, row)) = all()
            .find_map(|base| base.row_by_id(wanted).map(|row| (base, row)))
        {
            self.read(&base.space)?;
            return Ok((base, row));
        }
        if prefix.len() < 8 || !prefix.bytes().all(|b| b.is_ascii_hexdigit()) {
            return not_found("row_not_found");
        }
        let mut found: Vec<(&Base, &BaseRow)> = Vec::new();
        for base in all().filter(|base| self.can_read(&base.space)) {
            found.extend(
                base.row_log
                    .iter()
                    .filter(|row| row.id.starts_with(&prefix))
                    .map(|row| (base, row)),
            );
        }
        match found.len() {
            0 => not_found("row_not_found"),
            1 => Ok(found[0]),
            _ => self.ambiguous(&found.iter().map(|(_, row)| row.id.clone()).collect::<Vec<_>>()),
        }
    }
}

// ---------------------------------------------------------------------------
// Values
// ---------------------------------------------------------------------------

fn expected(kind: &str) -> &'static str {
    match kind {
        "number" => "a finite number",
        "integer" => "an integer",
        "bool" => "a bool (true or false)",
        "date" => "a date (YYYY-MM-DD)",
        _ => "text",
    }
}

fn is_date(text: &str) -> bool {
    let bytes = text.as_bytes();
    if bytes.len() != 10
        || !bytes.iter().enumerate().all(|(index, byte)| match index {
            4 | 7 => *byte == b'-',
            _ => byte.is_ascii_digit(),
        })
    {
        return false;
    }
    let number = |digits: &[u8]| digits.iter().fold(0, |total, digit| total * 10 + u32::from(digit - b'0'));
    let (year, month, day) = (number(&bytes[..4]), number(&bytes[5..7]), number(&bytes[8..]));
    let leap = year % 4 == 0 && (year % 100 != 0 || year % 400 == 0);
    let days = match month {
        1 | 3 | 5 | 7 | 8 | 10 | 12 => 31,
        4 | 6 | 9 | 11 => 30,
        2 if leap => 29,
        2 => 28,
        _ => return false,
    };
    (1..=days).contains(&day)
}

fn column<'a>(columns: &'a [BaseColumn], name: &str) -> Result<&'a BaseColumn, String> {
    columns
        .iter()
        .find(|column| column.name == name)
        .ok_or_else(|| format!("Unknown column \"{name}\""))
}

fn check_value(column: &BaseColumn, value: &Value) -> Result<(), String> {
    let valid = match column.kind.as_str() {
        "number" => value.as_f64().is_some_and(f64::is_finite),
        "integer" => value.as_i64().is_some(),
        "bool" => value.is_boolean(),
        "date" => value.as_str().is_some_and(is_date),
        _ => value.is_string(),
    };
    if valid {
        Ok(())
    } else {
        Err(format!("Column \"{}\" expects {}", column.name, expected(&column.kind)))
    }
}

/// The values of a row without its nulls, checked against the columns.
pub(crate) fn check_values(columns: &[BaseColumn], values: &Map<String, Value>) -> Result<Map<String, Value>, String> {
    let mut kept = Map::new();
    for (name, value) in values {
        let column = column(columns, name)?;
        if !value.is_null() {
            check_value(column, value)?;
            kept.insert(name.clone(), value.clone());
        }
    }
    if let Some(missing) = columns.iter().find(|column| column.required && !kept.contains_key(&column.name)) {
        return Err(format!(
            "Column \"{}\" is required and expects {}",
            missing.name,
            expected(&missing.kind)
        ));
    }
    if kept.is_empty() {
        return Err("A row needs at least one value".into());
    }
    if serde_json::to_string(&kept).map_or(0, |json| json.len()) > MAX_VALUES_BYTES {
        return Err("The values of a row cannot exceed 20,000 bytes".into());
    }
    Ok(kept)
}

fn check_time(at: Option<i64>, now: i64) -> Result<i64, String> {
    let at = at.unwrap_or(now);
    if at > now.saturating_add(300) {
        return Err("Capture time cannot be more than five minutes in the future".into());
    }
    Ok(at)
}

fn check_name(what: &str, name: &str, max: usize) -> Result<(), String> {
    if !(1..=max).contains(&name.chars().count()) || name.chars().any(char::is_control) {
        return Err(format!("A {what} name must be 1 to {max} characters without control characters"));
    }
    Ok(())
}

fn fold(name: &str) -> String {
    name.chars().flat_map(char::to_lowercase).collect()
}

fn check_columns(columns: &[BaseColumn]) -> Result<(), String> {
    if !(1..=40).contains(&columns.len()) {
        return Err("A base needs 1 to 40 columns".into());
    }
    let mut taken: std::collections::HashSet<String> = RESERVED_COLUMNS.iter().map(|name| fold(name)).collect();
    for column in columns {
        check_name("column", &column.name, 40)?;
        if !taken.insert(fold(&column.name)) {
            return Err(format!("Column name \"{}\" is already used or reserved", column.name));
        }
    }
    Ok(())
}

/// Same value for a filter: numbers compare by value, the rest exactly.
pub(crate) fn same_value(held: &Value, wanted: &Value) -> bool {
    match (held.as_f64(), wanted.as_f64()) {
        (Some(left), Some(right)) if held.is_number() && wanted.is_number() => left == right,
        _ => held == wanted,
    }
}

pub(crate) fn check_filters(base: &Base, filters: &Map<String, Value>) -> Result<(), String> {
    for (name, value) in filters {
        check_value(column(&base.columns, name)?, value)?;
    }
    Ok(())
}

/// Rows of a base in the requested status and window, matching every filter, ordered by
/// `at` (newest first unless `oldest_first`), then by position in the journal.
pub(crate) fn matching_rows<'a>(
    base: &'a Base,
    filters: &Map<String, Value>,
    since: Option<i64>,
    until: Option<i64>,
    status: RowStatus,
    oldest_first: bool,
) -> Vec<&'a BaseRow> {
    let mut rows: Vec<(usize, &BaseRow)> = base
        .row_log
        .iter()
        .enumerate()
        .filter(|(_, row)| row.status == status)
        .filter(|(_, row)| since.is_none_or(|since| row.at >= since) && until.is_none_or(|until| row.at <= until))
        .filter(|(_, row)| {
            filters
                .iter()
                .all(|(name, wanted)| row.values.get(name).is_some_and(|held| same_value(held, wanted)))
        })
        .collect();
    rows.sort_by_key(|(position, row)| (row.at, *position));
    if !oldest_first {
        rows.reverse();
    }
    rows.into_iter().map(|(_, row)| row).collect()
}

// ---------------------------------------------------------------------------
// Output
// ---------------------------------------------------------------------------

fn columns_json(columns: &[BaseColumn]) -> Value {
    json!(columns
        .iter()
        .map(|column| json!({"name": column.name, "kind": column.kind, "required": column.required}))
        .collect::<Vec<_>>())
}

fn base_json(base: &Base) -> Value {
    json!({
        "id": base.id, "space": base.space, "name": base.name,
        "columns": columns_json(&base.columns), "created_at": base.created_at,
    })
}

fn row_json(row: &BaseRow) -> Value {
    serde_json::to_value(row).unwrap_or(Value::Null)
}

fn cursor_make(scope: &Value, row: &BaseRow, position: usize) -> String {
    base64::engine::general_purpose::URL_SAFE_NO_PAD
        .encode(json!({"scope": scope, "at": row.at, "pos": position}).to_string())
}

fn cursor_read(cursor: &str, scope: &Value) -> Option<(i64, usize)> {
    let raw = base64::engine::general_purpose::URL_SAFE_NO_PAD.decode(cursor).ok()?;
    let value: Value = serde_json::from_slice(&raw).ok()?;
    if value.get("scope") != Some(scope) {
        return None;
    }
    Some((value.get("at")?.as_i64()?, value.get("pos")?.as_u64()? as usize))
}

fn new_id() -> String {
    uuid::Uuid::new_v4().simple().to_string()
}

fn event(account: &str, space: &str, kind: EventKind, payload: Value) -> NewEvent {
    NewEvent {
        account: account.to_owned(),
        space: space.to_owned(),
        kind,
        at: arcula_core::now(),
        actor: "mcp".to_owned(),
        payload,
    }
}

pub(crate) fn rows_added_event(account: &str, base: &Base, row: &BaseRow, now: i64) -> NewEvent {
    let mut batch = event(account, &base.space, EventKind::RowsAdded, json!({"base": base.id, "rows": [row_payload(row)]}));
    batch.at = now;
    batch
}

fn row_payload(row: &BaseRow) -> Value {
    json!({
        "id": row.id, "values": row.values, "at": row.at, "author": row.author,
        "source": row.source, "origin": row.origin,
    })
}

// ---------------------------------------------------------------------------
// Tools
// ---------------------------------------------------------------------------

pub fn call(app: &App, auth: &KeyAuth, name: &str, args: &Value) -> Option<Result<Value, Fail>> {
    if !knows(name) {
        return None;
    }
    Some(run(app, auth, name, args))
}

fn run(app: &App, auth: &KeyAuth, name: &str, args: &Value) -> Result<Value, Fail> {
    validate_args(&tools(), name, args)?;
    let mut store = app.memory(&auth.account).ok_or(("store_unavailable", "magasin occupé".to_string()))?;
    let internal = |_: arcula_core::Error| ("internal_error", "Internal error".to_string());
    let mut state = store.state().map_err(internal)?;
    crate::rules::inject_views(app, &auth.account, &mut state);
    let access = Access { app, auth, state: &state, tool: name };
    let account = auth.account.as_str();
    // The « Tâches » tables come from the cards, not from the journal: read here, written by card_*.
    let tasks = match name {
        "base_list" | "base_rows" | "base_add" | "base_drop" => {
            let allowed = |space: &str| access.can_read(space);
            crate::card_table::tables(&store, &state, account, allowed, crate::i18n::Language::French)
                .map_err(internal)?
        }
        _ => Vec::new(),
    };
    if matches!(name, "base_add" | "base_drop") {
        let wanted = text(args, "base");
        if access.base(wanted).is_err() && crate::card_table::find(&tasks, wanted).is_some() {
            return invalid("The Tâches table is read only: use the card_* tools");
        }
    }

    match name {
        "base_create" => {
            let space = text(args, "space");
            let name = text(args, "name");
            access.write(space)?;
            if !state.spaces.contains_key(&(account.to_owned(), space.to_owned())) {
                return fail("space_not_allowed", "not found");
            }
            let columns: Vec<BaseColumn> = serde_json::from_value(args["columns"].clone())
                .map_err(|error| ("invalid_argument", format!("Invalid tool arguments: {error}")))?;
            check_name("base", name, 80).or_else(invalid)?;
            check_columns(&columns).or_else(invalid)?;
            let existing = state
                .bases
                .values()
                .find(|base| base.account == account && base.space == space && fold(&base.name) == fold(name));
            if let Some(base) = existing {
                if !base.is_dropped() {
                    return conflict();
                }
                if base.columns != columns {
                    return invalid("A dropped base of that name exists with other columns");
                }
                let payload = json!({"id": base.id, "name": base.name, "columns": columns_json(&base.columns), "created_at": base.created_at});
                store
                    .append_batch(vec![event(account, space, EventKind::BaseCreated, payload)])
                    .map_err(internal)?;
                return Ok(base_json(base));
            }
            let (id, created_at) = (new_id(), arcula_core::now());
            let payload = json!({"id": id, "name": name, "columns": columns_json(&columns), "created_at": created_at});
            store
                .append_batch(vec![event(account, space, EventKind::BaseCreated, payload)])
                .map_err(internal)?;
            Ok(json!({
                "id": id, "space": space, "name": name,
                "columns": columns_json(&columns), "created_at": created_at,
            }))
        }
        "base_list" => {
            let wanted = args.get("space").and_then(Value::as_str);
            if let Some(space) = wanted {
                access.read(space)?;
            }
            let mut bases: Vec<&Base> = state
                .live_bases(account)
                .chain(&tasks)
                .filter(|base| access.can_read(&base.space) && wanted.is_none_or(|space| space == base.space))
                .collect();
            bases.sort_by_key(|base| (base.space.clone(), fold(&base.name)));
            Ok(Value::Array(
                bases
                    .into_iter()
                    .map(|base| {
                        let mut item = base_json(base);
                        item["rows"] = json!(base.active_count());
                        if base.is_view {
                            item["derived"] = json!(true);
                        }
                        item
                    })
                    .collect(),
            ))
        }
        "base_rows" => {
            let wanted = text(args, "base");
            // A stored base wins over a task table of the same name.
            let base = match access.base(wanted) {
                Ok(base) => base,
                Err(error) => crate::card_table::find(&tasks, wanted).ok_or(error)?,
            };
            let filters = args.get("filters").and_then(Value::as_object).cloned().unwrap_or_default();
            check_filters(base, &filters).or_else(invalid)?;
            let limit = args.get("limit").and_then(Value::as_u64).map_or(DEFAULT_LIMIT, |limit| limit as usize);
            let oldest_first = args.get("oldest_first").and_then(Value::as_bool).unwrap_or(false);
            let status = match args.get("status").and_then(Value::as_str) {
                Some("retired") => RowStatus::Retired,
                Some("superseded") => RowStatus::Superseded,
                _ => RowStatus::Active,
            };
            let since = args.get("since").and_then(Value::as_i64);
            let until = args.get("until").and_then(Value::as_i64);
            let scope = json!({
                "base": base.id, "filters": filters, "since": since, "until": until,
                "oldest_first": oldest_first, "status": status.as_str(),
            });
            let after = match args.get("cursor").and_then(Value::as_str) {
                Some(cursor) => Some(cursor_read(cursor, &scope).ok_or(("invalid_argument", "Invalid list cursor".to_string()))?),
                None => None,
            };
            let rows = matching_rows(base, &filters, since, until, status, oldest_first);
            let keyed: Vec<(usize, &BaseRow)> = rows
                .into_iter()
                .map(|row| (base.row_position(&row.id).unwrap_or(0), row))
                .filter(|(position, row)| match after {
                    None => true,
                    Some(key) if oldest_first => (row.at, *position) > key,
                    Some(key) => (row.at, *position) < key,
                })
                .collect();
            let mut items = Vec::new();
            let mut used = ENVELOPE;
            let mut last = None;
            for (position, row) in keyed.iter().take(limit) {
                let item = row_json(row);
                let size = item.to_string().len() + 1;
                if !items.is_empty() && used + size > RESPONSE_CAP {
                    break;
                }
                used += size;
                items.push(item);
                last = Some((*position, *row));
            }
            let next = match last {
                Some((position, row)) if items.len() < keyed.len() => Some(cursor_make(&scope, row, position)),
                _ => None,
            };
            Ok(json!({"items": items, "next_cursor": next}))
        }
        "base_add" => {
            let base = access.base(text(args, "base"))?;
            access.write(&base.space)?;
            crate::rules::refuse_view(base)?;
            let mut rows = args["rows"].as_array().cloned().unwrap_or_default();
            // A retired base still receives writes from old clients: they go to its successor.
            let mut base = base;
            let mut warning = None;
            match crate::health::legacy::route_add(&state, account, &auth.name, base, &rows)? {
                crate::health::legacy::Route::Pass => {}
                crate::health::legacy::Route::Done { events, space, rows: lookups, warning } => {
                    if !events.is_empty() {
                        store.append_batch(events).map_err(internal)?;
                    }
                    // The usual answer of base_add (the stored row, with its id and status), plus the warning.
                    let fresh = store.state().map_err(internal)?;
                    let target = fresh
                        .live_bases(account)
                        .find(|other| other.space == space && crate::health::legacy::same_name(&other.name, crate::health::legacy::symptoms_name()))
                        .ok_or(("internal_error", "Internal error".to_string()))?;
                    let mut answer = Vec::new();
                    for (key, source, outcome) in lookups {
                        let row = target
                            .active_rows()
                            .find(|row| {
                                row.values.get("id_entree").and_then(Value::as_str) == Some(key.as_str())
                                    && row.values.get("source").and_then(Value::as_str) == Some(source.as_str())
                            })
                            .ok_or(("internal_error", "Internal error".to_string()))?;
                        answer.push(json!({"row": row_json(row), "outcome": outcome, "warning": warning}));
                    }
                    return Ok(Value::Array(answer));
                }
                crate::health::legacy::Route::Retarget { base: target, rows: moved, warning: said } => {
                    base = state.bases.values().find(|candidate| candidate.id == target).ok_or(("internal_error", "Internal error".to_string()))?;
                    rows = moved;
                    warning = Some(said);
                }
            }
            let now = arcula_core::now();
            let mut results: Vec<(BaseRow, bool)> = Vec::new();
            let mut new_origins: HashMap<(String, String), usize> = HashMap::new();
            for (index, item) in rows.iter().enumerate() {
                let wrap = |message: String| ("invalid_argument", format!("Row {}: {message}", index + 1));
                let origin = item.get("origin").and_then(Value::as_array).map(|pair| {
                    (
                        pair[0].as_str().unwrap_or("").to_owned(),
                        pair[1].as_str().unwrap_or("").to_owned(),
                    )
                });
                if let Some(origin) = &origin {
                    if let Some(known) = new_origins.get(origin) {
                        results.push((results[*known].0.clone(), false));
                        continue;
                    }
                    if let Some(row) = base.origin_row(&origin.0, &origin.1) {
                        results.push((row.clone(), false));
                        continue;
                    }
                }
                let at = check_time(item.get("at").and_then(Value::as_i64), now).map_err(wrap)?;
                let values = item.get("values").and_then(Value::as_object).cloned().unwrap_or_default();
                let values = check_values(&base.columns, &values).map_err(wrap)?;
                if let Some(origin) = &origin {
                    new_origins.insert(origin.clone(), results.len());
                }
                results.push((
                    BaseRow {
                        id: new_id(),
                        base: base.id.clone(),
                        values,
                        at,
                        author: auth.name.clone(),
                        source: "mcp".into(),
                        origin,
                        created_at: now,
                        replaces: None,
                        status: RowStatus::Active,
                        reason: None,
                    },
                    true,
                ));
            }
            let created: Vec<Value> = results.iter().filter(|(_, new)| *new).map(|(row, _)| row_payload(row)).collect();
            if !created.is_empty() {
                let mut batch = event(account, &base.space, EventKind::RowsAdded, json!({"base": base.id, "rows": created}));
                batch.at = now;
                store.append_batch(vec![batch]).map_err(internal)?;
            }
            Ok(Value::Array(
                results
                    .iter()
                    .map(|(row, new)| {
                        let mut item = json!({"row": row_json(row), "outcome": if *new { "created" } else { "replayed" }});
                        if let Some(said) = &warning {
                            item["warning"] = json!(said);
                        }
                        item
                    })
                    .collect(),
            ))
        }
        "base_update" => {
            let (base, previous) = access.row(text(args, "row"))?;
            access.write(&base.space)?;
            crate::rules::refuse_view(base)?;
            if previous.status != RowStatus::Active || base.is_dropped() {
                return conflict();
            }
            let values = args["values"].as_object().cloned().unwrap_or_default();
            let values = check_values(&base.columns, &values).or_else(invalid)?;
            let row = BaseRow {
                id: new_id(),
                base: base.id.clone(),
                values,
                at: previous.at,
                author: auth.name.clone(),
                source: "mcp".into(),
                origin: None,
                created_at: arcula_core::now(),
                replaces: Some(previous.id.clone()),
                status: RowStatus::Active,
                reason: None,
            };
            let payload = json!({
                "base": base.id, "row": previous.id, "reason": text(args, "reason"),
                "new": row_payload(&row),
            });
            store
                .append_batch(vec![event(account, &base.space, EventKind::RowSuperseded, payload)])
                .map_err(internal)?;
            Ok(row_json(&row))
        }
        "base_retire" => {
            let (base, row) = access.row(text(args, "row"))?;
            access.write(&base.space)?;
            crate::rules::refuse_view(base)?;
            if row.status != RowStatus::Active {
                return conflict();
            }
            let payload = json!({"base": base.id, "row": row.id, "reason": text(args, "reason")});
            store
                .append_batch(vec![event(account, &base.space, EventKind::RowRetired, payload)])
                .map_err(internal)?;
            Ok(json!({}))
        }
        "base_drop" => {
            let base = access.base(text(args, "base"))?;
            access.write(&base.space)?;
            crate::rules::refuse_view(base)?;
            let active = base.active_count();
            if active > 0 {
                return invalid(format!("The base still has {active} active rows: retire them first"));
            }
            let payload = json!({"base": base.id, "reason": text(args, "reason")});
            store
                .append_batch(vec![event(account, &base.space, EventKind::BaseDropped, payload)])
                .map_err(internal)?;
            Ok(json!({}))
        }
        _ => fail("unknown_tool", name),
    }
}
