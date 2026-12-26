// SPDX-License-Identifier: AGPL-3.0-only
//! Dashboard tools: `dashboards` lists the active `*.dashboard.json` manifests the key can
//! read and `dashboard_snapshot` computes the cards of one of them from the ACTIVE rows of
//! its bases. A manifest is either a stored file named `*.dashboard.json` or a dashboard
//! imported in the journal; both answer the same tools, and an id seen in both is listed once
//! (the file wins). Manifest versions 1 and 2 follow the usual memory-server surface: the
//! server computes every figure it reports; a figure that cannot be computed is `null`.

use std::cmp::Ordering;
use std::collections::HashSet;

use arcula_core::{AnomalyKind, Base, BaseColumn, BaseRow, Dashboard, FileRecord, FileStatus, KeyAuth, RowStatus, State};
use serde::{Deserialize, Serialize};
use serde_json::{json, Map, Value};

use crate::bases::{check_filters, fail, matching_rows, not_found, validate_args, Access, Fail, ID_DESCRIPTION};
use crate::civil::{format_date, paris_today, parse_date};
use crate::App;

type Result<T> = std::result::Result<T, Fail>;

pub const NAMES: &[&str] = &["dashboards", "dashboard_snapshot"];
/// Files whose name ends like this are dashboard manifests.
pub const MANIFEST_SUFFIX: &str = ".dashboard.json";
const MANIFEST_BYTES: u64 = 32_768;
/// Cartes montrées par colonne dans un bloc `kanban` ; au-delà, le bloc renvoie vers le tableau.
const KANBAN_SHOWN: usize = 12;
const SNAPSHOT_BYTES: usize = 1_000_000;
const MAX_CARDS: usize = 12;
const MAX_COLUMNS: usize = 16;
const MAX_ROWS: usize = 100;
const DEFAULT_LIMIT: usize = 100;
/// Rows examined per card before the period, the sort and the limit apply.
const SCAN_ROWS: usize = 5_000;
/// More rows than the scan could never be returned; the snapshot byte cap
/// still bounds a card that asks for many wide rows.
const MAX_LIMIT: usize = SCAN_ROWS;
const MAX_GROUPS: usize = 6;
const MAX_SERIES: usize = 3;
const MAX_DAYS: i64 = 3_650;

pub fn knows(name: &str) -> bool {
    NAMES.contains(&name)
}

fn internal() -> Fail {
    ("internal_error", "Internal error".into())
}

pub fn tools() -> Vec<Value> {
    vec![
        json!({
            "name": "dashboards",
            "description": "List the dashboards. Pass an id to dashboard_snapshot.",
            "inputSchema": { "type": "object", "properties": {}, "required": [], "additionalProperties": false },
            "annotations": { "admin_only": false }
        }),
        json!({
            "name": "dashboard_snapshot",
            "description": "Read the cards and projected active rows of a JSON dashboard manifest by file id. The manifest and its bases must be in the same readable space.",
            "inputSchema": {
                "type": "object",
                "properties": { "id": { "type": "string", "description": ID_DESCRIPTION } },
                "required": ["id"], "additionalProperties": false
            },
            "annotations": { "admin_only": false }
        }),
    ]
}

// ---------------------------------------------------------------------------
// Manifests: stored files and imported dashboards
// ---------------------------------------------------------------------------

enum Source<'a> {
    File(&'a FileRecord),
    Imported(&'a Dashboard),
}

struct Listed<'a> {
    id: &'a str,
    space: &'a str,
    name: String,
    updated_at: i64,
    source: Source<'a>,
}

/// The active manifests of the account, newest first. A dashboard imported under the id of
/// a stored file is the same manifest (the file wins, even a retired one: a retired
/// manifest is not brought back by its older import).
fn entries<'a>(state: &'a State, account: &str) -> Vec<Listed<'a>> {
    let mut found: Vec<Listed<'a>> = Vec::new();
    let mut file_ids: HashSet<&str> = HashSet::new();
    for file in state.files.values().filter(|file| file.account == account) {
        file_ids.insert(&file.id);
        if file.status == FileStatus::Active && file.name.ends_with(MANIFEST_SUFFIX) {
            found.push(Listed {
                id: &file.id,
                space: &file.space,
                name: file.name.clone(),
                updated_at: file.created_at,
                source: Source::File(file),
            });
        }
    }
    let mut seen: HashSet<&str> = HashSet::new();
    for dashboard in state.dashboards.values().filter(|dashboard| dashboard.account == account) {
        if file_ids.contains(dashboard.id.as_str()) || !seen.insert(&dashboard.id) {
            continue;
        }
        found.push(Listed {
            id: &dashboard.id,
            space: &dashboard.space,
            name: dashboard
                .name
                .clone()
                .unwrap_or_else(|| format!("{}{MANIFEST_SUFFIX}", dashboard.title)),
            updated_at: dashboard.updated_at,
            source: Source::Imported(dashboard),
        });
    }
    found.retain(|entry| !state.is_retired(account, entry.space));
    found.sort_by(|a, b| b.updated_at.cmp(&a.updated_at).then_with(|| a.id.cmp(b.id)));
    found
}

pub fn call(app: &App, auth: &KeyAuth, name: &str, args: &Value) -> Option<std::result::Result<Value, Fail>> {
    if !knows(name) {
        return None;
    }
    Some(run(app, auth, name, args, arcula_core::now()))
}

/// Like the `dashboard_snapshot` tool, with the clock set to `now` (Unix seconds).
pub fn snapshot_at(app: &App, auth: &KeyAuth, id: &str, now: i64) -> std::result::Result<Value, Fail> {
    run(app, auth, "dashboard_snapshot", &json!({ "id": id }), now)
}

fn run(app: &App, auth: &KeyAuth, name: &str, args: &Value, now: i64) -> Result<Value> {
    validate_args(&tools(), name, args)?;
    let store = app.memory(&auth.account).ok_or(("store_unavailable", "magasin occupé".to_string()))?;
    let mut state = store.state().map_err(|_| internal())?;
    crate::rules::inject_views(app, &auth.account, &mut state);
    let access = Access { app, auth, state: &state, tool: name };
    let all = entries(&state, &auth.account);
    if name == "dashboards" {
        return Ok(Value::Array(
            all.iter()
                .filter(|entry| access.can_read(entry.space))
                .map(|entry| json!({"id": entry.id, "space": entry.space, "name": entry.name, "updated_at": entry.updated_at}))
                .collect(),
        ));
    }
    let wanted = args.get("id").and_then(Value::as_str).unwrap_or("");
    let entry = pick_entry(&access, &all, wanted)?;
    let writable = auth.write_grant(entry.space);
    let bytes = load_bytes(app, auth, entry)?;
    let snap = Snap { access: &access, now, space: entry.space.to_owned() };
    snap.snapshot(&bytes, entry.space, writable)
}

fn pick_entry<'a, 'b>(access: &Access<'_>, all: &'b [Listed<'a>], wanted: &str) -> Result<&'b Listed<'a>> {
    let entry = match all.iter().find(|entry| entry.id == wanted) {
        Some(entry) => {
            access.read(entry.space)?;
            entry
        }
        None => {
            let prefix = wanted.to_ascii_lowercase();
            if prefix.len() < 8 || !prefix.bytes().all(|b| b.is_ascii_hexdigit()) {
                return not_found("file_not_found");
            }
            let found: Vec<&Listed> = all
                .iter()
                .filter(|entry| entry.id.to_ascii_lowercase().starts_with(&prefix) && access.can_read(entry.space))
                .collect();
            match found.len() {
                0 => return not_found("file_not_found"),
                1 => found[0],
                _ => {
                    return fail(
                        "ambiguous_id",
                        format!(
                            "ambiguous: several objects match this prefix, give more characters. Candidates (up to 5): {}",
                            found.iter().take(5).map(|entry| entry.id).collect::<Vec<_>>().join(", ")
                        ),
                    )
                }
            }
        }
    };
    Ok(entry)
}

fn load_bytes(app: &App, auth: &KeyAuth, entry: &Listed<'_>) -> Result<Vec<u8>> {
    let too_big = || invalid("A dashboard manifest must be application/json and at most 32768 bytes");
    let bytes: Vec<u8> = match &entry.source {
        Source::File(file) => {
            if file.mime != "application/json" || file.size > MANIFEST_BYTES {
                return Err(too_big());
            }
            let bytes = crate::files::read_blob(app, &auth.account, &file.sha256)?;
            if bytes.len() as u64 != file.size {
                return Err(internal());
            }
            bytes
        }
        Source::Imported(dashboard) => {
            let bytes = dashboard.definition.to_string().into_bytes();
            if bytes.len() as u64 > MANIFEST_BYTES {
                return Err(too_big());
            }
            bytes
        }
    };
    Ok(bytes)
}

/// Types of block the server computes: version 1 (`kind`) and version 2 (`type`).
pub const KINDS_V1: [&str; 3] = ["table", "timeline", "metric"];
pub const KINDS_V2: [&str; 8] = ["kpi", "line", "bar", "table", "timeline", "entry", "vega", "kanban"];

/// The dashboards of the account as (id, space, title), for the web pages.
pub fn listing(app: &App, account: &str) -> Vec<(String, String)> {
    let Some(store) = app.memory(account) else { return Vec::new() };
    let Ok(state) = store.state() else { return Vec::new() };
    entries(&state, account)
        .into_iter()
        .map(|entry| (entry.id.to_owned(), entry.space.to_owned()))
        .collect()
}

/// (id, space, readable title, last write) of the active dashboards, without computing them.
pub(crate) fn titles(state: &State, account: &str) -> Vec<(String, String, String, i64)> {
    entries(state, account)
        .into_iter()
        .map(|entry| {
            let title = web_title(&Value::Null, &entry);
            (entry.id.to_owned(), entry.space.to_owned(), title, entry.updated_at)
        })
        .collect()
}

/// A dashboard computed for the web page.
pub struct WebDashboard {
    pub space: String,
    pub title: String,
    pub cards: Vec<Value>,
    /// Latest change of the manifest or of a row it reads, in Unix seconds.
    pub updated_at: i64,
}

/// The title written in the manifest, else the imported one, else the file name made readable.
fn web_title(manifest: &Value, entry: &Listed<'_>) -> String {
    if let Some(title) = manifest["title"].as_str().filter(|t| !t.trim().is_empty()) {
        return title.to_owned();
    }
    if let Source::Imported(dashboard) = &entry.source {
        if !dashboard.title.trim().is_empty() {
            return dashboard.title.clone();
        }
    }
    let stem = entry.name.strip_suffix(MANIFEST_SUFFIX).unwrap_or(&entry.name);
    let readable = crate::words::label(&stem.replace('-', " "));
    if readable.trim().is_empty() { "Tableau de bord".to_owned() } else { readable }
}

/// A dashboard for the web page: every block is computed on its own, so one block the
/// server does not know or cannot compute never hides the others. Each card of the result
/// is the usual snapshot card, or `{"unsupported": <type>}`, or `{"error": <detail>}`.
pub fn web_snapshot(app: &App, auth: &KeyAuth, id: &str, now: i64) -> Result<WebDashboard> {
    let store = app.memory(&auth.account).ok_or(("store_unavailable", "magasin occupé".to_string()))?;
    let mut state = store.state().map_err(|_| internal())?;
    crate::rules::inject_views(app, &auth.account, &mut state);
    let access = Access { app, auth, state: &state, tool: "dashboard_snapshot" };
    let all = entries(&state, &auth.account);
    let entry = pick_entry(&access, &all, id)?;
    let space = entry.space.to_owned();
    let writable = auth.write_grant(entry.space);
    let bytes = load_bytes(app, auth, entry)?;
    let manifest: Value = serde_json::from_slice(&bytes).map_err(|_| invalid("Invalid dashboard manifest"))?;
    // Version 2 has typed cards; every other manifest (version 1, or an import without a
    // version) is read as version 1, keeping only the fields version 1 knows.
    let version = if manifest["version"] == 2 { 2 } else { 1 };
    let title = web_title(&manifest, entry);
    let mut updated_at = entry.updated_at;
    let (key, known): (&str, &[&str]) = if version == 2 { ("type", &KINDS_V2) } else { ("kind", &KINDS_V1) };
    let snap = Snap { access: &access, now, space: space.clone() };
    let mut out = Vec::new();
    for card in manifest["cards"].as_array().cloned().unwrap_or_default() {
        let kind = card.get(key).and_then(Value::as_str).unwrap_or("");
        let card_title = card.get("title").and_then(Value::as_str).unwrap_or("").to_owned();
        if !known.contains(&kind) {
            let shown = if kind.is_empty() { "?" } else { kind };
            out.push(json!({"unsupported": shown, "title": card_title}));
            continue;
        }
        let card = if version == 1 {
            let mut clean = serde_json::Map::new();
            for field in ["title", "kind", "base", "columns", "filters", "limit"] {
                if let Some(value) = card.get(field) {
                    clean.insert(field.to_owned(), value.clone());
                }
            }
            if clean.get("title").is_none_or(|t| t.as_str().is_none_or(|t| t.trim().is_empty())) {
                clean.insert("title".to_owned(), json!("Bloc"));
            }
            let has_columns = clean.get("columns").and_then(Value::as_array).is_some_and(|c| !c.is_empty());
            if !has_columns {
                let wanted = clean.get("base").and_then(Value::as_str).unwrap_or("");
                let names: Vec<Value> = state
                    .live_bases(&auth.account)
                    .find(|base| base.id == wanted)
                    .map(|base| base.columns.iter().take(MAX_COLUMNS).map(|c| json!(c.name)).collect())
                    .unwrap_or_default();
                clean.insert("columns".to_owned(), Value::Array(names));
            }
            Value::Object(clean)
        } else {
            card
        };
        let wanted = card.get("base").and_then(Value::as_str).unwrap_or("");
        for base in state.live_bases(&auth.account).filter(|base| base.id == wanted && base.space == space) {
            updated_at = base.row_log.iter().map(|row| row.created_at).fold(updated_at, i64::max);
        }
        let single = json!({"version": version, "title": title, "cards": [card]});
        match snap.snapshot(single.to_string().as_bytes(), &space, writable) {
            Ok(mut snapshot) => match snapshot["cards"].as_array_mut().and_then(|cards| cards.pop()) {
                Some(mut done) => {
                    done["title"] = json!(card_title);
                    for field in ["choices", "fold", "width"] {
                        if let Some(value) = card.get(field) {
                            done[field] = value.clone();
                        }
                    }
                    out.push(done)
                }
                None => out.push(json!({"error": "bloc vide", "title": card_title})),
            },
            Err((_, detail)) => out.push(json!({"error": detail, "title": card_title})),
        }
    }
    Ok(WebDashboard { space, title, cards: out, updated_at })
}

fn invalid(message: impl Into<String>) -> Fail {
    ("invalid_argument", message.into())
}

fn validate_title(title: &str) -> Result<()> {
    // Titles carry whole instructions: no length limit beyond the manifest size.
    if title.trim().is_empty() {
        return Err(invalid("A dashboard title cannot be empty"));
    }
    Ok(())
}

struct Snap<'a> {
    access: &'a Access<'a>,
    now: i64,
    space: String,
}

impl<'a> Snap<'a> {
    /// A base of a card: it must exist and be in the space of the manifest. A base of
    /// another space is refused like an unknown base, but the refusal is journaled.
    fn base_of_card(&self, id: &str, space: &str) -> Result<&'a Base> {
        let state: &'a State = self.access.state;
        let base = state
            .live_bases(&self.access.auth.account)
            .find(|base| base.id == id)
            .ok_or(("base_not_found", "not found".to_string()))?;
        if base.space != space {
            self.access.log(AnomalyKind::ForbiddenSpace, &base.space);
            return not_found("base_not_found");
        }
        Ok(base)
    }

    fn snapshot(&self, bytes: &[u8], space: &str, writable: bool) -> Result<Value> {
        // Version 2 has its own manifest; any other manifest is read exactly as version 1.
        let probe: Value = serde_json::from_slice(bytes).map_err(|_| invalid("Invalid dashboard manifest"))?;
        if probe["version"] == 2 {
            let manifest: ManifestV2 =
                serde_json::from_value(probe).map_err(|_| invalid("Invalid dashboard manifest"))?;
            return self.dashboard_snapshot_v2(manifest, space, writable);
        }
        let manifest: Manifest = serde_json::from_slice(bytes).map_err(|_| invalid("Invalid dashboard manifest"))?;
        if manifest.version != 1 {
            return Err(invalid("Unsupported dashboard version"));
        }
        validate_title(&manifest.title)?;
        if !(1..=MAX_CARDS).contains(&manifest.cards.len()) {
            return Err(invalid(format!("A dashboard needs 1 to {MAX_CARDS} cards")));
        }
        let mut snapshot = json!({"version": 1, "title": manifest.title, "cards": []});
        let mut size = snapshot.to_string().len();
        let cards = snapshot["cards"].as_array_mut().ok_or_else(internal)?;
        for card in manifest.cards {
            let card = self.card_v1(card, space)?;
            size += card.to_string().len() + usize::from(!cards.is_empty());
            if size > SNAPSHOT_BYTES {
                return Err(invalid(
                    "Dashboard snapshot is too large; lower the card row limits or select fewer columns",
                ));
            }
            cards.push(card);
        }
        Ok(snapshot)
    }

    fn card_v1(&self, card: Card, space: &str) -> Result<Value> {
        validate_title(&card.title)?;
        let limit = card.limit.unwrap_or(50);
        if !(1..=MAX_ROWS).contains(&limit) {
            return Err(invalid(format!("A dashboard card needs a row limit from 1 to {MAX_ROWS}")));
        }
        if !(1..=MAX_COLUMNS).contains(&card.columns.len()) {
            return Err(invalid(format!("A dashboard card needs 1 to {MAX_COLUMNS} columns")));
        }
        let base = self.base_of_card(&card.base, space)?;
        let mut names = HashSet::new();
        for column in &card.columns {
            if !names.insert(column) {
                return Err(invalid("Dashboard card columns must be unique"));
            }
            if !base.columns.iter().any(|known| known.name == *column) {
                return Err(invalid(format!("Unknown dashboard card column {column:?}")));
            }
        }
        check_filters(base, &card.filters).map_err(invalid)?;
        let rows = matching_rows(base, &card.filters, None, None, RowStatus::Active, false);
        let truncated = rows.len() > limit;
        let rows: Vec<Value> = rows
            .into_iter()
            .take(limit)
            .map(|row| {
                let mut values = row.values.clone();
                values.retain(|name, _| names.contains(name));
                json!({"id": row.id, "values": values})
            })
            .collect();
        Ok(json!({
            "title": card.title,
            "kind": card.kind,
            "columns": card.columns,
            "rows": rows,
            "truncated": truncated,
        }))
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Manifest {
    version: u8,
    title: String,
    cards: Vec<Card>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Card {
    title: String,
    kind: CardKind,
    base: String,
    columns: Vec<String>,
    #[serde(default)]
    filters: Map<String, Value>,
    limit: Option<usize>,
}

#[derive(Deserialize, Serialize)]
#[serde(rename_all = "snake_case")]
enum CardKind {
    Table,
    Timeline,
    Metric,
}

#[derive(Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
enum ColumnKind {
    Text,
    Number,
    Integer,
    Bool,
    Date,
}

struct Column {
    name: String,
    kind: ColumnKind,
    required: bool,
}

fn columns_of(base: &Base) -> Vec<Column> {
    base.columns
        .iter()
        .map(|BaseColumn { name, kind, required }| Column {
            name: name.clone(),
            kind: match kind.as_str() {
                "number" => ColumnKind::Number,
                "integer" => ColumnKind::Integer,
                "bool" => ColumnKind::Bool,
                "date" => ColumnKind::Date,
                _ => ColumnKind::Text,
            },
            required: *required,
        })
        .collect()
}

// ---------------------------------------------------------------------------
// Version 2: typed cards (kpi, line, bar, table, timeline, entry)
// ---------------------------------------------------------------------------

#[derive(Deserialize)]
pub(crate) struct ManifestV2 {
    pub title: String,
    pub cards: Vec<CardV2>,
}

#[derive(Deserialize, Clone, Copy, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
enum Kind {
    Kpi,
    Line,
    Bar,
    Table,
    Timeline,
    Entry,
    Vega,
    Kanban,
}

impl Kind {
    fn name(self) -> &'static str {
        match self {
            Self::Kpi => "kpi",
            Self::Line => "line",
            Self::Bar => "bar",
            Self::Table => "table",
            Self::Timeline => "timeline",
            Self::Entry => "entry",
            Self::Vega => "vega",
            Self::Kanban => "kanban",
        }
    }
}

#[derive(Deserialize, Clone, Copy, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
enum Aggregate {
    Last,
    Sum,
    Avg,
    Min,
    Max,
    Count,
    SumProduct,
}

#[derive(Deserialize)]
struct Entry {
    columns: Vec<String>,
    #[serde(default)]
    defaults: Map<String, Value>,
    #[serde(default)]
    repeat_last: bool,
    /// Values written with every row of the form, never shown (e.g. the source).
    #[serde(default)]
    fixed: Map<String, Value>,
    /// Values computed when the row is saved: "uuid" (a new identifier) or
    /// "date" (a copy of the form's date column).
    #[serde(default)]
    generated: Map<String, Value>,
}

#[derive(Deserialize)]
pub(crate) struct CardV2 {
    #[serde(rename = "type")]
    kind: Kind,
    title: String,
    /// La base que lit le bloc ; vide pour un bloc `kanban`, qui lit les cartes de son espace.
    #[serde(default)]
    base: String,
    #[serde(default)]
    columns: Vec<String>,
    #[serde(default)]
    labels: Map<String, Value>,
    #[serde(default)]
    units: Map<String, Value>,
    aggregate: Option<Aggregate>,
    compare_days: Option<i64>,
    x: Option<String>,
    #[serde(default)]
    y: Vec<String>,
    group: Option<String>,
    period_days: Option<i64>,
    #[serde(default)]
    filter: Map<String, Value>,
    /// Rows whose column holds one of the listed values are left out of the card.
    #[serde(default)]
    exclude: Map<String, Value>,
    sort: Option<String>,
    limit: Option<usize>,
    entry: Option<Entry>,
    /// Vega-Lite spec (data.values is filled by the server with the rows).
    #[serde(default)]
    spec: Option<Value>,
    /// Optional reshape of the wide rows into long format for the spec.
    #[serde(default)]
    long: Option<LongSpec>,
    /// Optional manual legend (round swatches) rendered above the chart.
    #[serde(default)]
    legend: Option<Value>,
    /// Vega card over a date column: the spec also receives one marked row (`_vide: true`,
    /// date only) in each of the last N weeks, so that a week without data can be drawn and
    /// labelled. These rows are for the chart only: `rows` never holds them.
    #[serde(default)]
    fill_weeks: Option<u32>,
    /// Closed lists of values per column: `[{"value": .., "label": ..}]`. A form shows
    /// a select, the web page shows the label in place of the stored value.
    #[serde(default)]
    choices: Map<String, Value>,
    /// "open" or "closed": the card can be folded on the web page.
    #[serde(default)]
    fold: Option<String>,
    /// Web width of the card: "w3", "w6", "w8" or "w12".
    #[serde(default)]
    width: Option<String>,
}

/// Reshape wide rows (one row per date with several metric columns) into
/// long rows (one row per date per metric), for Vega-Lite specs that use a
/// single value field with a series (color) encoding.
#[derive(Deserialize)]
struct LongSpec {
    /// Column kept as the row identifier (e.g. the date).
    id: String,
    /// Name of the new series column in the long rows.
    series: String,
    /// Name of the new value column in the long rows.
    value: String,
    /// Wide column -> series label, in display order.
    fields: Map<String, Value>,
}




fn short_text(value: &Value, what: &str) -> Result<String> {
    match value.as_str() {
        Some(text)
            if !text.is_empty()
                && text.chars().count() <= 200
                && !text.chars().any(char::is_control) =>
        {
            Ok(text.to_owned())
        }
        _ => Err(invalid(format!(
            "A dashboard {what} needs 1 to 200 characters without control characters"
        ))),
    }
}

/// A number as JSON: whole values as integers, others rounded to six decimals.
fn number(value: f64) -> Value {
    if !value.is_finite() {
        return Value::Null;
    }
    let rounded = (value * 1e6).round() / 1e6;
    if rounded.fract() == 0.0 && rounded.abs() < 1e15 {
        json!(rounded as i64)
    } else {
        json!(rounded)
    }
}

/// Reshape wide rows into long rows (one row per date per metric).
fn reshape_long(rows: &[BaseRow], long: &LongSpec) -> Vec<Value> {
    let mut out = Vec::new();
    for row in rows {
        let id = row.values.get(&long.id).cloned().unwrap_or(Value::Null);
        for (field, label) in &long.fields {
            let value = row.values.get(field).cloned().unwrap_or(Value::Null);
            let mut obj = Map::new();
            obj.insert(long.id.clone(), id.clone());
            obj.insert(long.series.clone(), Value::String(label.as_str().unwrap_or(field).to_string()));
            obj.insert(long.value.clone(), value);
            out.push(Value::Object(obj));
        }
    }
    out
}

fn compare(left: Option<&Value>, right: Option<&Value>) -> Ordering {
    match (left, right) {
        (Some(Value::Number(a)), Some(Value::Number(b))) => a
            .as_f64()
            .partial_cmp(&b.as_f64())
            .unwrap_or(Ordering::Equal),
        (Some(Value::String(a)), Some(Value::String(b))) => a.cmp(b),
        (Some(Value::Bool(a)), Some(Value::Bool(b))) => a.cmp(b),
        // A missing value sorts last, in either direction.
        (None | Some(Value::Null), None | Some(Value::Null)) => Ordering::Equal,
        (None | Some(Value::Null), _) => Ordering::Greater,
        (_, None | Some(Value::Null)) => Ordering::Less,
        _ => Ordering::Equal,
    }
}

fn is_numeric(kind: ColumnKind) -> bool {
    matches!(kind, ColumnKind::Number | ColumnKind::Integer)
}

fn unique(names: &[String], what: &str) -> Result<()> {
    let mut seen = HashSet::new();
    if names.iter().all(|name| seen.insert(name)) {
        Ok(())
    } else {
        Err(invalid(format!("Dashboard card {what} must be unique")))
    }
}

struct Plan<'a> {
    card: &'a CardV2,
    columns: &'a [Column],
}

impl Plan<'_> {
    fn column(&self, name: &str) -> Result<&Column> {
        self.columns
            .iter()
            .find(|column| column.name == name)
            .ok_or_else(|| invalid(format!("Unknown dashboard card column {name:?}")))
    }

    /// The date column that periods, `last` and the previous period refer to.
    fn date_column(&self) -> Option<&str> {
        let x = self.card.x.as_deref().and_then(|x| self.column(x).ok());
        x.filter(|column| column.kind == ColumnKind::Date)
            .or_else(|| self.columns.iter().find(|c| c.kind == ColumnKind::Date))
            .map(|column| column.name.as_str())
    }
}

/// Day number of a row on the date column, when it has a valid one.
fn day_of(row: &BaseRow, column: &str) -> Option<i64> {
    row.values.get(column)?.as_str().and_then(parse_date)
}

impl<'a> Snap<'a> {
    pub(crate) fn dashboard_snapshot_v2(
        &self,
        manifest: ManifestV2,
        space: &str,
        writable: bool,
    ) -> Result<Value> {
        validate_title(&manifest.title)?;
        if !(1..=MAX_CARDS).contains(&manifest.cards.len()) {
            return Err(invalid(format!("A dashboard needs 1 to {MAX_CARDS} cards")));
        }
        let today = paris_today(self.now);
        let mut snapshot = json!({"version": 2, "title": manifest.title, "cards": []});
        let mut bytes = snapshot.to_string().len();
        let cards = snapshot["cards"]
            .as_array_mut()
            .ok_or(internal())?;
        for card in manifest.cards {
            let card = self.card_v2(&card, space, writable, today)?;
            bytes += card.to_string().len() + usize::from(!cards.is_empty());
            if bytes > SNAPSHOT_BYTES {
                return Err(invalid(
                    "Dashboard snapshot is too large; lower the card row limits or select fewer columns",
                ));
            }
            cards.push(card);
        }
        Ok(snapshot)
    }

    /// Le bloc `kanban` : les cartes de l'espace et de ses dossiers, colonne par colonne, en
    /// lecture seule. Il ne déclare aucune base et n'écrit rien : il montre ce que la page du
    /// tableau « Tâches » et les outils `card_*` ont déjà.
    fn kanban_card(&self, card: &CardV2) -> Result<Value> {
        if card.fold.as_deref().is_some_and(|fold| !matches!(fold, "open" | "closed")) {
            return Err(invalid("fold must be \"open\" or \"closed\""));
        }
        if card.width.as_deref().is_some_and(|width| !matches!(width, "w3" | "w6" | "w8" | "w12")) {
            return Err(invalid("width must be \"w3\", \"w6\", \"w8\" or \"w12\""));
        }
        let account = self.access.auth.account.clone();
        let Some(store) = self.access.app.memory(&account) else {
            return Err(internal());
        };
        let spaces = crate::card_board::tree(self.access.state, &account, &self.space);
        let all = store.cards(&account, None, self.now).map_err(|_| internal())?;
        let all: Vec<_> = all.into_iter().filter(|one| spaces.contains(&one.space)).collect();
        let mut counts = Map::new();
        let mut rows = Vec::new();
        let mut truncated = false;
        for state in crate::card_board::COLUMNS {
            let column: Vec<_> = all.iter().filter(|one| one.state == state).collect();
            counts.insert(state.as_str().to_string(), json!(column.len()));
            if column.len() > KANBAN_SHOWN {
                truncated = true;
            }
            for one in column.into_iter().take(KANBAN_SHOWN) {
                rows.push(json!({
                    "id": one.id,
                    "title": one.title,
                    "space": one.space,
                    "state": one.state.as_str(),
                    "blocked": one.blocked_reason,
                    "assignee": one.assignee,
                    "due": one.due,
                }));
            }
        }
        Ok(json!({
            "base": "",
            "type": "kanban",
            "kind": "kanban",
            "title": card.title,
            "columns": [],
            "schema": [],
            "writable": false,
            "space": self.space,
            "states": crate::card_board::COLUMNS.iter().map(|state| state.as_str()).collect::<Vec<_>>(),
            "counts": counts,
            "rows": rows,
            "truncated": truncated,
        }))
    }

    /// The active rows of a base, newest first, at most `SCAN_ROWS` of them.
    fn scan(&self, base: &str, filters: &Map<String, Value>, exclude: &Map<String, Value>) -> Result<(Vec<BaseRow>, bool)> {
        let base = self.base_of_card(base, &self.space)?;
        check_filters(base, filters).map_err(invalid)?;
        let mut rows: Vec<BaseRow> = matching_rows(base, filters, None, None, RowStatus::Active, false)
            .into_iter()
            .filter(|row| !excluded(row, exclude))
            .cloned()
            .collect();
        let truncated = rows.len() > SCAN_ROWS;
        rows.truncate(SCAN_ROWS);
        Ok((rows, truncated))
    }

    fn card_v2(&self, card: &CardV2, space: &str, writable: bool, today: i64) -> Result<Value> {
        validate_title(&card.title)?;
        if card.kind == Kind::Kanban {
            return self.kanban_card(card);
        }
        let limit = card.limit.unwrap_or(DEFAULT_LIMIT);
        if !(1..=MAX_LIMIT).contains(&limit) {
            return Err(invalid(format!(
                "A dashboard card needs a row limit from 1 to {MAX_LIMIT}"
            )));
        }
        for days in [card.period_days, card.compare_days].into_iter().flatten() {
            if !(1..=MAX_DAYS).contains(&days) {
                return Err(invalid(format!(
                    "period_days and compare_days need 1 to {MAX_DAYS} days"
                )));
            }
        }
        let base = self.base_of_card(&card.base, space)?;
        let base_columns = columns_of(base);
        let plan = Plan {
            card,
            columns: &base_columns,
        };
        let columns = self.effective_columns(&plan)?;
        let mut shown = columns.clone();
        for name in &columns {
            plan.column(name)?;
        }
        if let Some(entry) = &card.entry {
            if !(1..=MAX_COLUMNS).contains(&entry.columns.len()) {
                return Err(invalid(format!(
                    "A dashboard entry needs 1 to {MAX_COLUMNS} columns"
                )));
            }
            unique(&entry.columns, "entry columns")?;
            for name in entry.columns.iter().chain(entry.defaults.keys()).chain(entry.fixed.keys()).chain(entry.generated.keys()) {
                plan.column(name)?;
            }
            for (name, how) in &entry.generated {
                if !matches!(how.as_str(), Some("uuid" | "date")) {
                    return Err(invalid(format!("entry.generated.{name} must be \"uuid\" or \"date\"")));
                }
            }
            shown.extend(entry.columns.iter().cloned());
        }
        for name in card.labels.keys().chain(card.units.keys()) {
            plan.column(name)?;
        }
        for (name, list) in &card.choices {
            plan.column(name)?;
            check_choices(name, list)?;
        }
        if card.fold.as_deref().is_some_and(|fold| !matches!(fold, "open" | "closed")) {
            return Err(invalid("fold must be \"open\" or \"closed\""));
        }
        if card.width.as_deref().is_some_and(|width| !matches!(width, "w3" | "w6" | "w8" | "w12")) {
            return Err(invalid("width must be \"w3\", \"w6\", \"w8\" or \"w12\""));
        }
        for (name, values) in &card.exclude {
            plan.column(name)?;
            if !values.as_array().is_some_and(|list| list.len() <= MAX_EXCLUDED) {
                return Err(invalid(format!("exclude.{name} must be a list of at most {MAX_EXCLUDED} values")));
            }
        }
        let mut labels = Map::new();
        for (name, value) in &card.labels {
            labels.insert(name.clone(), json!(short_text(value, "label")?));
        }
        let mut units = Map::new();
        for (name, value) in &card.units {
            units.insert(name.clone(), json!(short_text(value, "unit")?));
        }
        // Every column the card shows, plus the ones a form or a chart needs.
        for name in [card.x.as_ref(), card.group.as_ref()].into_iter().flatten() {
            shown.push(name.clone());
        }
        shown.extend(card.y.iter().cloned());
        let schema: Vec<Value> = base_columns
            .iter()
            .filter(|column| shown.contains(&column.name))
            .map(|column| {
                json!({
                    "name": column.name,
                    "label": labels.get(&column.name).cloned()
                        .unwrap_or_else(|| json!(crate::words::label(&column.name))),
                    "kind": column.kind,
                    "unit": units.get(&column.name).cloned().unwrap_or(Value::Null),
                    "required": column.required,
                })
            })
            .collect();

        let mut result = json!({
            "base": card.base,
            "type": card.kind.name(),
            "kind": card.kind.name(),
            "title": card.title,
            "columns": columns,
            "schema": schema,
            "writable": writable,
        });
        let date = plan.date_column().map(str::to_owned);
        if card.kind == Kind::Entry {
            result["rows"] = json!([]);
            result["row_ids"] = json!([]);
            result["truncated"] = json!(false);
        } else {
            let (mut rows, mut truncated) = self.scan(&card.base, &card.filter, &card.exclude)?;
            self.shape(
                card,
                &plan,
                date.as_deref(),
                today,
                &mut rows,
                &mut truncated,
                &mut result,
                limit,
            )?;
            if card.kind == Kind::Vega {
                let spec = card.spec.clone().expect("checked in effective_columns");
                let data: Vec<Value> = match &card.long {
                    Some(long) => reshape_long(&rows, long),
                    None => rows
                        .iter()
                        .map(|row| {
                            let kept: Map<String, Value> = row
                                .values
                                .iter()
                                .filter(|(name, _)| columns.contains(name))
                                .map(|(name, value)| (name.clone(), value.clone()))
                                .collect();
                            Value::Object(kept)
                        })
                        .collect(),
                };
                // The server always supplies the data: a spec never loads a URL.
                let mut filled = spec;
                let mut chart_data = data.clone();
                if let (Some(weeks), Some(column)) = (card.fill_weeks, date.as_deref()) {
                    for week in 0..i64::from(weeks) {
                        chart_data.push(json!({
                            column: crate::civil::format_date(today - 7 * week),
                            "_vide": true
                        }));
                    }
                }
                if let Some(object) = filled.as_object_mut() {
                    object.insert("data".to_string(), json!({ "values": chart_data }));
                }
                result["spec"] = filled;
                if let Some(legend) = &card.legend {
                    result["legend"] = legend.clone();
                }
                result["rows"] = Value::Array(data);
                result["row_ids"] = json!([]);
            } else if card.kind != Kind::Kpi {
                result["row_ids"] =
                    json!(rows.iter().map(|row| row.id.clone()).collect::<Vec<_>>());
                let kept: HashSet<&String> = columns.iter().collect();
                result["rows"] = Value::Array(
                    rows.into_iter()
                        .map(|mut row| {
                            row.values.retain(|name, _| kept.contains(name));
                            json!({"id": row.id, "values": row.values})
                        })
                        .collect(),
                );
            } else {
                result["rows"] = json!([]);
                result["row_ids"] = json!([]);
            }
            result["truncated"] = json!(truncated);
        }
        if let Some(entry) = &card.entry {
            result["entry"] = self.entry_v2(card, entry, &plan, date.as_deref(), today)?;
        }
        for (key, value) in [
            ("x", card.x.as_ref().map(|x| json!(x))),
            ("group", card.group.as_ref().map(|g| json!(g))),
            (
                "aggregate",
                card.aggregate.map(|a| json!(aggregate_name(a))),
            ),
            ("compare_days", card.compare_days.map(|d| json!(d))),
            ("period_days", card.period_days.map(|d| json!(d))),
        ] {
            if let Some(value) = value {
                result[key] = value;
            }
        }
        if !card.y.is_empty() {
            result["y"] = json!(card.y);
        }
        Ok(result)
    }

    /// The columns a card reads and returns, checked against its type.
    fn effective_columns(&self, plan: &Plan<'_>) -> Result<Vec<String>> {
        let card = plan.card;
        let mut columns = card.columns.clone();
        match card.kind {
            Kind::Kpi => {
                if columns.is_empty() {
                    return Err(invalid("A kpi card needs a column"));
                }
                let aggregate = card.aggregate.unwrap_or(Aggregate::Last);
                let used: &[String] = if aggregate == Aggregate::SumProduct {
                    if columns.len() < 2 {
                        return Err(invalid("sum_product needs at least two columns"));
                    }
                    &columns
                } else {
                    &columns[..1]
                };
                if matches!(
                    aggregate,
                    Aggregate::Sum
                        | Aggregate::Avg
                        | Aggregate::Min
                        | Aggregate::Max
                        | Aggregate::SumProduct
                ) {
                    for name in used {
                        if !is_numeric(plan.column(name)?.kind) {
                            return Err(invalid(format!(
                                "The aggregate needs the numeric column {name:?}"
                            )));
                        }
                    }
                }
                if card.compare_days.is_some() || card.period_days.is_some() {
                    self.need_date(plan)?;
                }
            }
            Kind::Line | Kind::Bar => {
                let x = card
                    .x
                    .as_ref()
                    .ok_or_else(|| invalid("A line or bar card needs x"))?;
                if !matches!(
                    plan.column(x)?.kind,
                    ColumnKind::Date | ColumnKind::Number | ColumnKind::Integer
                ) {
                    return Err(invalid("x must be a date or a number column"));
                }
                if !(1..=MAX_SERIES).contains(&card.y.len()) {
                    return Err(invalid(format!(
                        "A chart needs 1 to {MAX_SERIES} y columns"
                    )));
                }
                unique(&card.y, "y columns")?;
                for name in &card.y {
                    if !is_numeric(plan.column(name)?.kind) {
                        return Err(invalid(format!("y column {name:?} must be numeric")));
                    }
                }
                if let Some(group) = &card.group {
                    plan.column(group)?;
                    if card.y.contains(group) || group == x {
                        return Err(invalid("group must differ from x and y"));
                    }
                }
                let mut wanted = vec![x.clone()];
                wanted.extend(card.y.iter().cloned());
                wanted.extend(card.group.iter().cloned());
                for name in wanted {
                    if !columns.contains(&name) {
                        columns.push(name);
                    }
                }
                if card.period_days.is_some() {
                    self.need_date(plan)?;
                }
            }
            Kind::Table | Kind::Timeline => {
                if card.period_days.is_some() {
                    self.need_date(plan)?;
                }
            }
            Kind::Vega => {
                if card.spec.is_none() {
                    return Err(invalid("A vega card needs a spec"));
                }
                if let Some(long) = &card.long {
                    plan.column(&long.id)?;
                    for field in long.fields.keys() {
                        plan.column(field)?;
                    }
                }
                if card.period_days.is_some() || card.fill_weeks.is_some() {
                    self.need_date(plan)?;
                }
                if card.fill_weeks.is_some_and(|weeks| !(1..=104).contains(&weeks)) {
                    return Err(invalid("fill_weeks needs 1 to 104 weeks"));
                }
            }
            Kind::Entry => {
                if card.entry.is_none() {
                    return Err(invalid("An entry card needs entry"));
                }
                columns = card.entry.iter().flat_map(|e| e.columns.clone()).collect();
            }
            // Un bloc kanban ne lit aucune base : ses colonnes de cartes sont calculées à part,
            // avant ce contrôle.
            Kind::Kanban => return Ok(Vec::new()),
        }
        if card.kind != Kind::Entry && !(1..=MAX_COLUMNS).contains(&columns.len()) {
            return Err(invalid(format!(
                "A dashboard card needs 1 to {MAX_COLUMNS} columns"
            )));
        }
        unique(&columns, "columns")?;
        Ok(columns)
    }

    fn need_date(&self, plan: &Plan<'_>) -> Result<()> {
        plan.date_column()
            .map(|_| ())
            .ok_or_else(|| invalid("period_days and compare_days need a date column in the base"))
    }

    /// Applies the period, the sort, the groups and the limit to `rows`, and for a kpi
    /// writes `value`, `previous` and `skipped` into `result`.
    #[allow(clippy::too_many_arguments)]
    fn shape(
        &self,
        card: &CardV2,
        plan: &Plan<'_>,
        date: Option<&str>,
        today: i64,
        rows: &mut Vec<BaseRow>,
        truncated: &mut bool,
        result: &mut Value,
        limit: usize,
    ) -> Result<()> {
        let sort = match card.sort.as_deref() {
            Some(text) => {
                let (descending, name) = match text.strip_prefix('-') {
                    Some(name) => (true, name),
                    None => (false, text),
                };
                plan.column(name)?;
                Some((descending, name.to_owned()))
            }
            None => None,
        };
        let sorter = |rows: &mut Vec<BaseRow>, (descending, name): &(bool, String)| {
            rows.sort_by(|a, b| {
                let order = compare(a.values.get(name), b.values.get(name));
                let missing = a.values.get(name).is_none_or(Value::is_null)
                    || b.values.get(name).is_none_or(Value::is_null);
                if *descending && !missing {
                    order.reverse()
                } else {
                    order
                }
            });
        };

        if card.kind == Kind::Kpi {
            let aggregate = card.aggregate.unwrap_or(Aggregate::Last);
            let window = card.period_days.or(card.compare_days);
            let (current, previous): (Vec<&BaseRow>, Vec<&BaseRow>) = match (window, date) {
                (Some(days), Some(date)) => {
                    let start = today - days;
                    let current = rows
                        .iter()
                        .filter(|row| day_of(row, date).is_some_and(|d| d > start))
                        .collect();
                    let previous = card.compare_days.map_or_else(Vec::new, |compare| {
                        rows.iter()
                            .filter(|row| {
                                day_of(row, date).is_some_and(|d| d > start - compare && d <= start)
                            })
                            .collect()
                    });
                    (current, previous)
                }
                _ => (rows.iter().collect(), Vec::new()),
            };
            let (value, skipped) = self.aggregate(aggregate, &card.columns, date, &current);
            result["value"] = value;
            result["previous"] = if card.compare_days.is_some() {
                self.aggregate(aggregate, &card.columns, date, &previous).0
            } else {
                Value::Null
            };
            if aggregate == Aggregate::SumProduct {
                result["skipped"] = json!(skipped);
            }
            return Ok(());
        }

        if let (Some(days), Some(date)) = (card.period_days, date) {
            let start = today - days;
            rows.retain(|row| day_of(row, date).is_some_and(|d| d > start));
        }
        let chart = matches!(card.kind, Kind::Line | Kind::Bar);
        match (&sort, chart, card.x.as_ref()) {
            (Some(sort), _, _) => sorter(rows, sort),
            // A chart keeps the latest points and shows them in order of x.
            (None, true, Some(x)) => sorter(rows, &(true, x.clone())),
            _ => {}
        }
        if let (true, Some(group)) = (chart, card.group.as_ref()) {
            let mut groups: Vec<String> = Vec::new();
            for row in rows.iter() {
                let name = group_name(row, group);
                if !groups.contains(&name) {
                    groups.push(name);
                }
            }
            if groups.len() > MAX_GROUPS {
                groups.truncate(MAX_GROUPS);
                rows.retain(|row| groups.contains(&group_name(row, group)));
                result["groups_truncated"] = json!(true);
            }
            result["groups"] = json!(groups);
        }
        if rows.len() > limit {
            rows.truncate(limit);
            *truncated = true;
        }
        if let (true, None, Some(x)) = (chart, &sort, card.x.as_ref()) {
            sorter(rows, &(false, x.clone()));
        }
        Ok(())
    }

    /// The aggregate of a set of rows and the number of rows `sum_product` left out.
    /// `null` when it cannot be computed.
    fn aggregate(
        &self,
        aggregate: Aggregate,
        columns: &[String],
        date: Option<&str>,
        rows: &[&BaseRow],
    ) -> (Value, usize) {
        let first = &columns[0];
        let numbers = || {
            rows.iter()
                .filter_map(|row| row.values.get(first).and_then(Value::as_f64))
                .collect::<Vec<_>>()
        };
        let value = match aggregate {
            Aggregate::Last => {
                let latest = date
                    .and_then(|date| {
                        rows.iter()
                            .filter_map(|row| Some((day_of(row, date)?, *row)))
                            .fold(
                                None,
                                |best: Option<(i64, &BaseRow)>, (day, row)| match best {
                                    Some((best_day, _)) if best_day >= day => best,
                                    _ => Some((day, row)),
                                },
                            )
                            .map(|(_, row)| row)
                    })
                    .or_else(|| rows.first().copied());
                latest
                    .and_then(|row| row.values.get(first))
                    .cloned()
                    .unwrap_or(Value::Null)
            }
            Aggregate::Count => json!(rows
                .iter()
                .filter(|row| row.values.get(first).is_some_and(|v| !v.is_null()))
                .count()),
            Aggregate::Sum => {
                let all = numbers();
                if all.is_empty() {
                    Value::Null
                } else {
                    number(all.iter().sum())
                }
            }
            Aggregate::Avg => {
                let all = numbers();
                if all.is_empty() {
                    Value::Null
                } else {
                    number(all.iter().sum::<f64>() / all.len() as f64)
                }
            }
            Aggregate::Min => numbers()
                .into_iter()
                .reduce(f64::min)
                .map_or(Value::Null, number),
            Aggregate::Max => numbers()
                .into_iter()
                .reduce(f64::max)
                .map_or(Value::Null, number),
            Aggregate::SumProduct => {
                let mut total = 0.0;
                let mut used = 0;
                let mut skipped = 0;
                for row in rows {
                    let factors: Option<Vec<f64>> = columns
                        .iter()
                        .map(|name| row.values.get(name).and_then(Value::as_f64))
                        .collect();
                    match factors {
                        Some(factors) => {
                            total += factors.iter().product::<f64>();
                            used += 1;
                        }
                        None => skipped += 1,
                    }
                }
                return (
                    if used == 0 {
                        Value::Null
                    } else {
                        number(total)
                    },
                    skipped,
                );
            }
        };
        (value, 0)
    }

    fn entry_v2(
        &self,
        card: &CardV2,
        entry: &Entry,
        plan: &Plan<'_>,
        date: Option<&str>,
        today: i64,
    ) -> Result<Value> {
        let mut defaults = Map::new();
        for (name, value) in &entry.defaults {
            let column = plan.column(name)?;
            let resolved = match value.as_str() {
                Some("today") if column.kind == ColumnKind::Date => json!(format_date(today)),
                _ => value.clone(),
            };
            defaults.insert(name.clone(), resolved);
        }
        let mut last = Value::Null;
        if entry.repeat_last {
            let (rows, _) = self.scan(&card.base, &card.filter, &card.exclude)?;
            let latest = date
                .and_then(|date| {
                    rows.iter()
                        .filter_map(|row| Some((day_of(row, date)?, row)))
                        .fold(
                            None,
                            |best: Option<(i64, &BaseRow)>, (day, row)| match best {
                                Some((best_day, _)) if best_day >= day => best,
                                _ => Some((day, row)),
                            },
                        )
                        .map(|(_, row)| row)
                })
                .or_else(|| rows.first());
            if let Some(row) = latest {
                let mut values = row.values.clone();
                values.retain(|name, _| entry.columns.contains(name));
                last = json!({"id": row.id, "values": values});
            }
        }
        Ok(json!({
            "columns": entry.columns,
            "defaults": defaults,
            "repeat_last": entry.repeat_last,
            "last": last,
            "fixed": entry.fixed,
            "generated": entry.generated,
        }))
    }
}

/// Most values an `exclude` list may hold for one column.
const MAX_EXCLUDED: usize = 200;

/// Most entries a `choices` list may hold for one column.
const MAX_CHOICES: usize = 100;

/// A choices list: 1 to MAX_CHOICES objects with a non-empty `value` and a short `label`.
fn check_choices(name: &str, list: &Value) -> Result<()> {
    let bad = || invalid(format!("choices.{name} must be a list of 1 to {MAX_CHOICES} {{\"value\", \"label\"}} objects"));
    let items = list.as_array().filter(|items| (1..=MAX_CHOICES).contains(&items.len())).ok_or_else(bad)?;
    for item in items {
        let value_ok = match &item["value"] {
            Value::String(text) => !text.trim().is_empty() && text.chars().count() <= 200,
            Value::Number(_) | Value::Bool(_) => true,
            _ => false,
        };
        if !value_ok {
            return Err(bad());
        }
        short_text(&item["label"], "label")?;
    }
    Ok(())
}

/// True when one of the row's values is listed in `exclude` for its column.
fn excluded(row: &BaseRow, exclude: &Map<String, Value>) -> bool {
    exclude.iter().any(|(name, values)| {
        let Some(value) = row.values.get(name) else { return false };
        values.as_array().is_some_and(|list| list.contains(value))
    })
}

fn group_name(row: &BaseRow, group: &str) -> String {
    match row.values.get(group) {
        Some(Value::String(text)) => text.clone(),
        Some(Value::Null) | None => String::new(),
        Some(other) => other.to_string(),
    }
}

fn aggregate_name(aggregate: Aggregate) -> &'static str {
    match aggregate {
        Aggregate::Last => "last",
        Aggregate::Sum => "sum",
        Aggregate::Avg => "avg",
        Aggregate::Min => "min",
        Aggregate::Max => "max",
        Aggregate::Count => "count",
        Aggregate::SumProduct => "sum_product",
    }
}


#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn numbers_are_rounded_and_whole_values_are_integers() {
        assert_eq!(number(12.0), json!(12));
        assert_eq!(number(0.1 + 0.2), json!(0.3));
        assert_eq!(number(f64::NAN), Value::Null);
    }
}
