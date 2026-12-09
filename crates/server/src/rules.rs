// SPDX-License-Identifier: AGPL-3.0-only
//! Write rules imposed by the server, stored as DATA per space (setting `write_rules:{account}`), and
//! computed views (setting `base_views:{account}`).
//!
//! A rule says: a fact of this kind (trigger tags) must come with its row in this base, with these
//! columns. The server applies it to every client the same way (`remember`, `remember_many`,
//! `daily_append`): a note that matches a rule and has no row is refused (mode `refuse`) or written
//! with a warning (mode `warn`). The refusal says which base, which columns and gives an example call.
//! A note and its row are written in one call, all or nothing.
//!
//! A rule also names keywords: the debt check uses them to find today's notes that describe such a
//! fact without a linked row, even when the tag is missing.

use std::collections::{BTreeMap, HashSet};

use arcula_core::{Base, BaseColumn, BaseRow, KeyAuth, NewEvent, NoteStatus, RowStatus, State};
use serde::{Deserialize, Serialize};
use serde_json::{json, Map, Value};
use sha2::{Digest, Sha256};

use crate::bases::{check_values, validate_args};
use crate::civil::{format_date, paris_today};
use crate::App;

type Fail = (&'static str, String);

fn fail<T>(code: &'static str, detail: impl Into<String>) -> Result<T, Fail> {
    Err((code, detail.into()))
}

pub const NAMES: &[&str] = &["write_rules", "write_rules_set", "view_set"];
const MAX_RULES: usize = 20;
const MAX_TRIGGERS: usize = 30;
const DEBT_LISTED: usize = 10;

pub fn knows(name: &str) -> bool {
    NAMES.contains(&name)
}

pub fn is_write(name: &str) -> bool {
    matches!(name, "write_rules_set" | "view_set")
}

// ---------------------------------------------------------------------------------------------
// Data

#[derive(Clone, Debug, Default, Serialize, Deserialize, PartialEq)]
pub struct Rule {
    pub id: String,
    /// Plural noun for the debt message ("signs" gives "3 signs of the day without a row").
    #[serde(default)]
    pub label: String,
    /// Tags that trigger the rule; `prefix/*` matches every tag under the prefix.
    pub triggers: Vec<String>,
    /// Words that mark a note as this kind of fact even without a tag (debt check only).
    #[serde(default)]
    pub keywords: Vec<String>,
    /// Name (or id) of the target base.
    pub base: String,
    /// Columns that must carry a value in the row, on top of the required columns of the base.
    #[serde(default)]
    pub required: Vec<String>,
    /// Example values of a row, checked against the base when the rule is stored.
    #[serde(default)]
    pub example: Map<String, Value>,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
pub struct SpaceRules {
    /// `refuse` or `warn`.
    #[serde(default = "refuse")]
    pub mode: String,
    pub rules: Vec<Rule>,
}

fn refuse() -> String {
    "refuse".to_string()
}

impl SpaceRules {
    fn refuses(&self) -> bool {
        self.mode != "warn"
    }

    pub(crate) fn matched_by_tags(&self, tags: &[String]) -> Vec<&Rule> {
        self.rules.iter().filter(|rule| rule.matches_tags(tags)).collect()
    }
}

/// Lower case without the usual French accents, to compare tags and words.
pub(crate) fn norm(text: &str) -> String {
    text.chars()
        .flat_map(char::to_lowercase)
        .map(|c| match c {
            'à' | 'â' | 'ä' => 'a',
            'é' | 'è' | 'ê' | 'ë' => 'e',
            'î' | 'ï' => 'i',
            'ô' | 'ö' => 'o',
            'ù' | 'û' | 'ü' => 'u',
            'ç' => 'c',
            other => other,
        })
        .collect()
}

impl Rule {
    pub(crate) fn matches_tags(&self, tags: &[String]) -> bool {
        tags.iter().any(|tag| {
            let tag = norm(tag);
            self.triggers.iter().any(|trigger| {
                let trigger = norm(trigger);
                match trigger.strip_suffix("/*") {
                    Some(prefix) => tag == prefix || tag.starts_with(&format!("{prefix}/")),
                    None => tag == trigger,
                }
            })
        })
    }

    fn matches_text(&self, title: &str, body: &str) -> bool {
        if self.keywords.is_empty() {
            return false;
        }
        let haystack = norm(&format!("{title}\n{body}"));
        self.keywords.iter().any(|word| {
            let word = norm(word);
            !word.trim().is_empty() && haystack.contains(word.trim())
        })
    }

    fn example_tag(&self) -> String {
        match self.triggers.first() {
            Some(trigger) => match trigger.strip_suffix("/*") {
                Some(prefix) => format!("{prefix}/<name>"),
                None => trigger.clone(),
            },
            None => "<tag>".to_string(),
        }
    }

    fn label(&self) -> &str {
        if self.label.trim().is_empty() {
            &self.id
        } else {
            &self.label
        }
    }
}

pub(crate) fn load(app: &App, account: &str) -> BTreeMap<String, SpaceRules> {
    app.store
        .lock()
        .ok()
        .and_then(|meta| meta.setting(&format!("write_rules:{account}")).ok().flatten())
        .and_then(|raw| serde_json::from_str(&raw).ok())
        .unwrap_or_default()
}

fn store_rules(app: &App, account: &str, all: &BTreeMap<String, SpaceRules>) -> Result<(), Fail> {
    let raw = serde_json::to_string(all).map_err(|e| ("internal_error", e.to_string()))?;
    let meta = app.store.lock().map_err(|_| ("store_unavailable", "store busy".to_string()))?;
    meta.set_setting(&format!("write_rules:{account}"), &raw)
        .map_err(|e| ("internal_error", e.to_string()))
}

// ---------------------------------------------------------------------------------------------
// Messages

fn example_call(space: &str, rule: &Rule) -> Value {
    json!({
        "tool": "remember",
        "arguments": {
            "space": space,
            "text": "<one fact; the first line is the title>",
            "tags": [rule.example_tag()],
            "row": { "base": rule.base, "values": rule.example },
        }
    })
}

fn describe_rule(space: &str, rule: &Rule) -> Value {
    json!({
        "id": rule.id,
        "label": rule.label(),
        "triggers": rule.triggers,
        "keywords": rule.keywords,
        "base": rule.base,
        "required_columns": rule.required,
        "example_call": example_call(space, rule),
    })
}

/// The rules of the spaces `visible` accepts, as shown by `start`, `aide` and `write_rules`.
pub(crate) fn describe(all: &BTreeMap<String, SpaceRules>, visible: impl Fn(&str) -> bool) -> Value {
    let mut out = Map::new();
    for (space, sr) in all.iter().filter(|(space, _)| visible(space)) {
        out.insert(
            space.clone(),
            json!({
                "mode": sr.mode,
                "rules": sr.rules.iter().map(|rule| describe_rule(space, rule)).collect::<Vec<_>>(),
                "how": "A note whose tags match a rule needs its row in the same call: remember with row {base, values, origin?}. Values must include the required columns.",
            }),
        );
    }
    Value::Object(out)
}

fn missing_text(space: &str, sr: &SpaceRules, rule: &Rule) -> String {
    let columns = if rule.required.is_empty() { "see the base columns".to_string() } else { rule.required.join(", ") };
    let enforcement = if sr.refuses() {
        "The note was NOT written. Repeat the call with the row, as in the example."
    } else {
        "The note was written, but its row is missing: add it (base_add with origin [\"note\", <note id>])."
    };
    format!(
        "Write rule \"{}\" of space \"{space}\": a note tagged like {:?} needs its row in base \"{}\" in the same call. Required columns: {columns}. {enforcement} Example: {}. (An admin can change the mode of this space with write_rules_set.)",
        rule.id,
        rule.triggers,
        rule.base,
        example_call(space, rule),
    )
}

// ---------------------------------------------------------------------------------------------
// Rows written with a note

pub(crate) struct RowPlan {
    pub events: Vec<NewEvent>,
    pub rows: Vec<Value>,
    pub warnings: Vec<Value>,
}

/// A base of the account by name (case and accents ignored) in a space, else by id or hexadecimal prefix.
pub(crate) fn resolve_base<'a>(state: &'a State, account: &'a str, space: &str, wanted: &str) -> Option<&'a Base> {
    let key = norm(wanted.trim());
    if key.is_empty() {
        return None;
    }
    if let Some(base) = state.live_bases(account).find(|b| b.space == space && norm(&b.name) == key) {
        return Some(base);
    }
    if let Some(base) = state.live_bases(account).find(|b| b.id == wanted) {
        return Some(base);
    }
    if key.len() >= 8 && key.bytes().all(|b| b.is_ascii_hexdigit()) {
        let found: Vec<&Base> = state.live_bases(account).filter(|b| b.id.starts_with(&key)).collect();
        if found.len() == 1 {
            return Some(found[0]);
        }
    }
    None
}

fn origin_pair(spec: &Value) -> Option<(String, String)> {
    let pair = spec.get("origin")?.as_array()?;
    Some((pair.first()?.as_str()?.to_string(), pair.get(1)?.as_str()?.to_string()))
}

/// The origin pair of a note written with `origin: [app, id]` (stored as `mcp origin app:id`).
pub(crate) fn note_origin_of(source: Option<&str>) -> Option<(String, String)> {
    let (app, id) = source?.strip_prefix("mcp origin ")?.split_once(':')?;
    Some((app.to_string(), id.to_string()))
}

/// Rows to write with one note, and the rule check.
///
/// `specs` are the row objects the caller sent. With `consume_all` (the `remember` family) every spec
/// belongs to this note; otherwise (the daily page, where one call carries several blocks) a spec is
/// taken only when it feeds a rule this note triggers. A rule with no row is a refusal or a warning
/// by the mode of the space.
#[allow(clippy::too_many_arguments)]
pub(crate) fn plan(
    state: &State,
    auth: &KeyAuth,
    space: &str,
    space_rules: Option<&SpaceRules>,
    tags: &[String],
    specs: &[Value],
    consumed: &mut [bool],
    consume_all: bool,
    note_id: &str,
    note_origin: Option<(String, String)>,
    at: i64,
    now: i64,
) -> Result<RowPlan, Fail> {
    let account = auth.account.as_str();
    let matched: Vec<&Rule> = space_rules.map(|sr| sr.matched_by_tags(tags)).unwrap_or_default();
    let mut plan = RowPlan { events: Vec::new(), rows: Vec::new(), warnings: Vec::new() };
    let mut covered: Vec<String> = Vec::new();
    let mut made: HashSet<(String, String, String)> = HashSet::new();
    for (index, spec) in specs.iter().enumerate() {
        if consumed[index] {
            continue;
        }
        let wanted = spec.get("base").and_then(Value::as_str).unwrap_or("");
        let Some(base) = resolve_base(state, account, space, wanted) else {
            if consume_all {
                return fail("base_not_found", format!("row.base \"{wanted}\" is not a base of this account: base_list shows the names"));
            }
            continue;
        };
        let rules_here: Vec<&&Rule> = matched
            .iter()
            .filter(|rule| resolve_base(state, account, space, &rule.base).is_some_and(|b| b.id == base.id))
            .collect();
        if !consume_all && rules_here.is_empty() {
            continue;
        }
        consumed[index] = true;
        if !auth.writes_space(&base.space) {
            return fail("space_not_allowed", format!("espace « {} » (écriture)", base.space));
        }
        let values = spec.get("values").and_then(Value::as_object).cloned().unwrap_or_default();
        let values = check_values(&base.columns, &values).map_err(|m| ("invalid_argument", format!("row for base \"{}\": {m}", base.name)))?;
        for rule in &rules_here {
            if let Some(column) = rule.required.iter().find(|c| !values.contains_key(*c)) {
                return fail(
                    "invalid_argument",
                    format!("row for base \"{}\": column \"{column}\" is required by write rule \"{}\". Required: {}. Example: {}", base.name, rule.id, rule.required.join(", "), example_call(space, rule)),
                );
            }
        }
        let origin = origin_pair(spec).or_else(|| note_origin.clone()).unwrap_or(("note".to_string(), note_id.to_string()));
        covered.push(base.id.clone());
        if base.origin_row(&origin.0, &origin.1).is_some() || !made.insert((base.id.clone(), origin.0.clone(), origin.1.clone())) {
            plan.rows.push(json!({ "base": base.name, "outcome": "replayed" }));
            continue;
        }
        let row_at = spec.get("at").and_then(Value::as_i64).unwrap_or(at).min(now.saturating_add(300));
        let row = BaseRow {
            id: crate::compat::new_id(),
            base: base.id.clone(),
            values,
            at: row_at,
            author: auth.name.clone(),
            source: "mcp".into(),
            origin: Some(origin),
            created_at: now,
            replaces: None,
            status: RowStatus::Active,
            reason: None,
        };
        plan.rows.push(json!({ "base": base.name, "row_id": row.id, "outcome": "created", "values": row.values }));
        plan.events.push(crate::bases::rows_added_event(account, base, &row, now));
    }
    if let Some(sr) = space_rules {
        for rule in matched {
            let target = resolve_base(state, account, space, &rule.base);
            if target.is_some_and(|b| covered.contains(&b.id)) {
                continue;
            }
            if target.is_none() {
                plan.warnings.push(json!({
                    "code": "write_rule_base_missing",
                    "message": format!("Write rule \"{}\" names base \"{}\", which does not exist: nothing enforced. An admin must fix the rule with write_rules_set.", rule.id, rule.base),
                }));
                continue;
            }
            let message = missing_text(space, sr, rule);
            if sr.refuses() {
                return fail("row_required", message);
            }
            plan.warnings.push(json!({ "code": "row_missing", "rule": rule.id, "base": rule.base, "message": message }));
        }
    }
    Ok(plan)
}

/// Row objects of a call: `row` (one) and `rows` (several).
pub(crate) fn specs_of(args: &Value) -> Vec<Value> {
    let mut specs: Vec<Value> = Vec::new();
    if let Some(one) = args.get("row").filter(|v| v.is_object()) {
        specs.push(one.clone());
    }
    if let Some(list) = args.get("rows").and_then(Value::as_array) {
        specs.extend(list.iter().filter(|v| v.is_object()).cloned());
    }
    specs
}

// ---------------------------------------------------------------------------------------------
// Debt: notes of the day that describe a fact of a rule without a linked row

pub(crate) fn debt(state: &State, account: &str, all: &BTreeMap<String, SpaceRules>, visible: impl Fn(&str) -> bool, now: i64) -> Value {
    let today = paris_today(now);
    let mut items: Vec<Value> = Vec::new();
    let mut counts: BTreeMap<(String, String), usize> = BTreeMap::new();
    for (space, sr) in all.iter().filter(|(space, _)| visible(space)) {
        let linked: HashSet<(String, String)> = state
            .live_bases(account)
            .filter(|base| base.space == *space)
            .flat_map(|base| base.active_rows().filter_map(|row| row.origin.clone()).collect::<Vec<_>>())
            .collect();
        let mut notes = state.notes_in(account, space);
        notes.sort_by(|a, b| b.created_at.cmp(&a.created_at).then(a.id.cmp(&b.id)));
        for note in notes {
            if !matches!(note.status, NoteStatus::Active | NoteStatus::Confirmed) || paris_today(note.created_at) != today {
                continue;
            }
            // Notes the server itself imports (health ingestion) are structured already.
            if note.source.as_deref().is_some_and(|s| s.starts_with("health") || s.starts_with("import")) {
                continue;
            }
            let Some(rule) = sr
                .rules
                .iter()
                .find(|rule| rule.matches_tags(&note.tags) || rule.matches_text(&note.title, &note.body))
            else {
                continue;
            };
            let by_note = linked.contains(&("note".to_string(), note.id.clone()));
            let by_origin = note_origin_of(note.source.as_deref()).is_some_and(|pair| linked.contains(&pair));
            if by_note || by_origin {
                continue;
            }
            *counts.entry((space.clone(), rule.label().to_string())).or_default() += 1;
            if items.len() < DEBT_LISTED {
                items.push(json!({ "id": note.id, "space": space, "title": note.title, "rule": rule.id, "base": rule.base }));
            }
        }
    }
    let total: usize = counts.values().sum();
    if total == 0 {
        return Value::Null;
    }
    let message = counts
        .iter()
        .map(|((_, label), n)| format!("{n} {label} of the day without a row"))
        .collect::<Vec<_>>()
        .join("; ");
    json!({
        "count": total,
        "message": message,
        "items": items,
        "fix": "For each note, write its row with base_add using origin [\"note\", <note id>] (that links them), or retire the note if it was a mistake.",
    })
}

/// Adds `write_debt` to a response when there is a debt.
pub(crate) fn attach_debt(app: &App, state: &State, auth: &KeyAuth, space: Option<&str>, value: &mut Value) {
    let all = load(app, &auth.account);
    if all.is_empty() {
        return;
    }
    let found = debt(state, &auth.account, &all, |s| (space.is_none() || space == Some(s)) && auth.allows_space(s) && !state.is_retired(&auth.account, s), arcula_core::now());
    if !found.is_null() {
        value["write_debt"] = found;
    }
}

// ---------------------------------------------------------------------------------------------
// Computed views

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
pub struct View {
    pub name: String,
    pub space: String,
    /// Name of the source base.
    pub source: String,
    /// Column of the source base to group by.
    pub group_by: String,
    /// Any of `count`, `first`, `last`, `last_30d`, `per_week`.
    #[serde(default)]
    pub metrics: Vec<String>,
    /// Column names shown for the metrics (defaults below).
    #[serde(default)]
    pub labels: BTreeMap<String, String>,
}

const VIEW_PREFIX: &str = "ffffffff";
const METRICS: &[&str] = &["count", "first", "last", "last_30d", "per_week"];

fn hash_hex(parts: &[&str]) -> String {
    let mut hasher = Sha256::new();
    for part in parts {
        hasher.update(part.as_bytes());
        hasher.update(b"\x1f");
    }
    hasher.finalize()[..16].iter().map(|b| format!("{b:02x}")).collect::<String>()
}

pub(crate) fn view_id(account: &str, view: &View) -> String {
    format!("{VIEW_PREFIX}{}", &hash_hex(&["view", account, &view.space, &norm(&view.name)])[..24])
}

fn load_views(app: &App, account: &str) -> Vec<View> {
    app.store
        .lock()
        .ok()
        .and_then(|meta| meta.setting(&format!("base_views:{account}")).ok().flatten())
        .and_then(|raw| serde_json::from_str(&raw).ok())
        .unwrap_or_default()
}

fn store_views(app: &App, account: &str, views: &[View]) -> Result<(), Fail> {
    let raw = serde_json::to_string(views).map_err(|e| ("internal_error", e.to_string()))?;
    let meta = app.store.lock().map_err(|_| ("store_unavailable", "store busy".to_string()))?;
    meta.set_setting(&format!("base_views:{account}"), &raw)
        .map_err(|e| ("internal_error", e.to_string()))
}

fn metrics_of(view: &View) -> Vec<String> {
    if view.metrics.is_empty() {
        vec!["count".into(), "first".into(), "last".into()]
    } else {
        view.metrics.clone()
    }
}

fn label_of(view: &View, metric: &str) -> String {
    view.labels.get(metric).filter(|l| !l.trim().is_empty()).cloned().unwrap_or_else(|| {
        match metric {
            "count" => "Count",
            "first" => "First",
            "last" => "Last",
            "last_30d" => "Last 30 days",
            _ => "Per week",
        }
        .to_string()
    })
}

fn compute_view(account: &str, view: &View, source: &Base, now: i64) -> Option<Base> {
    let group = source.columns.iter().find(|c| c.name == view.group_by)?;
    let metrics = metrics_of(view);
    let mut columns = vec![BaseColumn { name: group.name.clone(), kind: group.kind.clone(), required: false }];
    for metric in &metrics {
        let kind = match metric.as_str() {
            "first" | "last" => "date",
            "per_week" => "number",
            _ => "integer",
        };
        columns.push(BaseColumn { name: label_of(view, metric), kind: kind.into(), required: false });
    }
    // Group the active rows, ignoring case and accents; keep the first spelling seen.
    struct Group {
        shown: Value,
        times: Vec<i64>,
    }
    let mut groups: BTreeMap<String, Group> = BTreeMap::new();
    for row in source.active_rows() {
        let Some(value) = row.values.get(&view.group_by) else { continue };
        let text = arcula_core::cell_text(value);
        if text.trim().is_empty() {
            continue;
        }
        let entry = groups.entry(norm(text.trim())).or_insert_with(|| Group { shown: value.clone(), times: Vec::new() });
        entry.times.push(row.at);
    }
    let id = view_id(account, view);
    let today = paris_today(now);
    let mut rows: Vec<(usize, i64, BaseRow)> = Vec::new();
    for (key, group) in groups {
        let (first, last) = (*group.times.iter().min()?, *group.times.iter().max()?);
        let (first_day, last_day) = (paris_today(first), paris_today(last));
        let mut values = Map::new();
        values.insert(view.group_by.clone(), group.shown.clone());
        for metric in &metrics {
            let value = match metric.as_str() {
                "count" => json!(group.times.len()),
                "first" => json!(format_date(first_day)),
                "last" => json!(format_date(last_day)),
                "last_30d" => json!(group.times.iter().filter(|t| today - paris_today(**t) < 30).count()),
                _ => {
                    let weeks = (((last_day - first_day + 1) as f64) / 7.0).max(1.0);
                    json!(((group.times.len() as f64 / weeks) * 10.0).round() / 10.0)
                }
            };
            values.insert(label_of(view, metric), value);
        }
        rows.push((
            group.times.len(),
            last,
            BaseRow {
                id: hash_hex(&["view-row", &id, &key]),
                base: id.clone(),
                values,
                at: last,
                author: "view".into(),
                source: "view".into(),
                origin: None,
                created_at: now,
                replaces: None,
                status: RowStatus::Active,
                reason: None,
            },
        ));
    }
    rows.sort_by(|a, b| b.0.cmp(&a.0).then(a.2.values.get(&view.group_by).map(|v| v.to_string()).cmp(&b.2.values.get(&view.group_by).map(|v| v.to_string()))));
    Some(Base::computed(id, account, &view.space, &view.name, columns, rows.into_iter().map(|(_, _, r)| r).collect(), now))
}

/// Adds the computed views to a state read for one call: they are bases that are never stored, so every
/// reader (base_list, base_rows, dashboards) sees figures computed from the journal at that moment.
pub(crate) fn inject_views(app: &App, account: &str, state: &mut State) {
    let views = load_views(app, account);
    if views.is_empty() {
        return;
    }
    let now = arcula_core::now();
    for view in views {
        let Some(source) = state.live_bases(account).find(|b| b.space == view.space && norm(&b.name) == norm(&view.source)) else { continue };
        if let Some(base) = compute_view(account, &view, source, now) {
            state.bases.insert((account.to_string(), view.space.clone(), base.id.clone()), base);
        }
    }
}

// ---------------------------------------------------------------------------------------------
// Tools

pub fn tools(auth: &KeyAuth) -> Vec<Value> {
    let mut list = vec![json!({
        "name": "write_rules",
        "description": "Show the write rules of the spaces this connection can read: for each space the enforcement mode (refuse or warn) and the rules (trigger tags, target base, required columns, an example remember call with its row). Read only. Call it before writing in a space that has rules; start and aide show them too.",
        "inputSchema": { "type": "object", "properties": { "space": { "type": "string", "description": "Only this space." } }, "required": [] },
        "annotations": { "admin_only": false }
    })];
    if auth.is_admin() {
        list.push(json!({
            "name": "write_rules_set",
            "description": "Admin only. Replace the write rules of one space. A rule maps a kind of fact (trigger tags such as signe/*, plus optional keywords for the debt check) to a target base, the columns a row must carry and an example row (checked against the base). mode refuse (default) rejects a matching note that has no row, with an explanation; mode warn writes it and warns, to soften the rule without a deployment. An empty rules list removes the rules of the space. Returns the stored rules.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "space": { "type": "string" },
                    "mode": { "type": "string", "description": "refuse (default) or warn." },
                    "rules": { "type": "array", "items": { "type": "object" }, "description": "Rule objects: id, label, triggers[], keywords[], base, required[], example{column: value}." }
                },
                "required": ["space", "rules"]
            },
            "annotations": { "admin_only": true }
        }));
        list.push(json!({
            "name": "view_set",
            "description": "Admin only. Define (or remove) a computed view: a read-only base computed from the active rows of a source base every time it is read (never stored, never stale). The rows are the groups of one column with metrics count, first, last, last_30d, per_week. The view appears in base_list (derived true) and works in base_rows and dashboard cards by its id.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "space": { "type": "string" },
                    "name": { "type": "string", "description": "Name of the view." },
                    "source": { "type": "string", "description": "Name of the source base, in the same space." },
                    "group_by": { "type": "string", "description": "Column of the source base to group by." },
                    "metrics": { "type": "array", "items": { "type": "string" }, "description": "count, first, last, last_30d, per_week (default count, first, last)." },
                    "labels": { "type": "object", "description": "Displayed column name per metric." },
                    "remove": { "type": "boolean", "description": "Remove the view of that name." }
                },
                "required": ["space", "name"]
            },
            "annotations": { "admin_only": true }
        }));
    }
    list
}

pub fn call(app: &App, auth: &KeyAuth, name: &str, args: &Value) -> Option<Result<Value, Fail>> {
    knows(name).then(|| run(app, auth, name, args))
}

fn run(app: &App, auth: &KeyAuth, name: &str, args: &Value) -> Result<Value, Fail> {
    validate_args(&tools(auth), name, args)?;
    if name != "write_rules" && !auth.is_admin() {
        return fail("unknown_tool", name);
    }
    let account = auth.account.as_str();
    let store = app.memory(account).ok_or(("store_unavailable", "store busy".to_string()))?;
    let state = store.state().map_err(|e| ("internal_error", e.to_string()))?;
    let readable = |space: &str| auth.allows_space(space) && !state.is_retired(account, space);
    match name {
        "write_rules" => {
            let wanted = args.get("space").and_then(Value::as_str);
            let all = load(app, account);
            let mut out = describe(&all, |s| readable(s) && wanted.is_none_or(|w| w == s));
            if out.as_object().is_some_and(Map::is_empty) {
                out = json!({});
            }
            Ok(json!({ "spaces": out }))
        }
        "write_rules_set" => {
            let space = args["space"].as_str().unwrap_or("");
            if !readable(space) || !auth.writes_space(space) || !state.spaces.contains_key(&(account.to_string(), space.to_string())) {
                return fail("space_not_allowed", "not found");
            }
            let mode = args.get("mode").and_then(Value::as_str).unwrap_or("refuse");
            if !matches!(mode, "refuse" | "warn") {
                return fail("invalid_argument", "mode: refuse or warn");
            }
            let rules: Vec<Rule> = serde_json::from_value(args["rules"].clone())
                .map_err(|e| ("invalid_argument", format!("Invalid rules: {e}")))?;
            if rules.len() > MAX_RULES {
                return fail("invalid_argument", format!("At most {MAX_RULES} rules per space"));
            }
            let mut seen = HashSet::new();
            for rule in &rules {
                let ok_id = !rule.id.is_empty() && rule.id.len() <= 40 && rule.id.chars().all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_'));
                if !ok_id || !seen.insert(rule.id.clone()) {
                    return fail("invalid_argument", format!("Rule id \"{}\": unique, 1 to 40 characters, letters, digits, - and _", rule.id));
                }
                if rule.triggers.is_empty() || rule.triggers.len() > MAX_TRIGGERS || rule.triggers.iter().any(|t| t.trim().is_empty()) {
                    return fail("invalid_argument", format!("Rule \"{}\": 1 to {MAX_TRIGGERS} non-empty trigger tags", rule.id));
                }
                let Some(base) = resolve_base(&state, account, space, &rule.base) else {
                    let names: Vec<String> = state.live_bases(account).filter(|b| b.space == space).map(|b| b.name.clone()).collect();
                    return fail("base_not_found", format!("Rule \"{}\": base \"{}\" does not exist in space \"{space}\". Bases there: {}", rule.id, rule.base, names.join(", ")));
                };
                if let Some(column) = rule.required.iter().find(|c| !base.columns.iter().any(|b| &b.name == *c)) {
                    return fail("invalid_argument", format!("Rule \"{}\": required column \"{column}\" is not a column of base \"{}\"", rule.id, base.name));
                }
                check_values(&base.columns, &rule.example).map_err(|m| ("invalid_argument", format!("Rule \"{}\": example row invalid for base \"{}\": {m}", rule.id, base.name)))?;
                if let Some(column) = rule.required.iter().find(|c| !rule.example.contains_key(*c)) {
                    return fail("invalid_argument", format!("Rule \"{}\": the example row must fill the required column \"{column}\"", rule.id));
                }
            }
            let mut all = load(app, account);
            if rules.is_empty() {
                all.remove(space);
            } else {
                all.insert(space.to_string(), SpaceRules { mode: mode.to_string(), rules });
            }
            store_rules(app, account, &all)?;
            Ok(json!({ "space": space, "spaces": describe(&all, |s| s == space) }))
        }
        _ => {
            let space = args["space"].as_str().unwrap_or("");
            let view_name = args["name"].as_str().unwrap_or("").trim();
            if !readable(space) || !auth.writes_space(space) {
                return fail("space_not_allowed", "not found");
            }
            if view_name.is_empty() || view_name.chars().count() > 80 {
                return fail("invalid_argument", "name: 1 to 80 characters");
            }
            let mut views = load_views(app, account);
            let same = |v: &View| v.space == space && norm(&v.name) == norm(view_name);
            if args.get("remove").and_then(Value::as_bool).unwrap_or(false) {
                let before = views.len();
                views.retain(|v| !same(v));
                store_views(app, account, &views)?;
                return Ok(json!({ "removed": before - views.len() }));
            }
            let source_name = args.get("source").and_then(Value::as_str).unwrap_or("");
            let group_by = args.get("group_by").and_then(Value::as_str).unwrap_or("");
            let Some(source) = resolve_base(&state, account, space, source_name).filter(|b| !b.is_view) else {
                return fail("base_not_found", format!("source base \"{source_name}\" does not exist in space \"{space}\""));
            };
            if !source.columns.iter().any(|c| c.name == group_by) {
                return fail("invalid_argument", format!("group_by \"{group_by}\" is not a column of base \"{}\"", source.name));
            }
            let metrics: Vec<String> = args.get("metrics").and_then(Value::as_array).map(|a| a.iter().filter_map(Value::as_str).map(str::to_string).collect()).unwrap_or_default();
            if let Some(bad) = metrics.iter().find(|m| !METRICS.contains(&m.as_str())) {
                return fail("invalid_argument", format!("metric \"{bad}\": one of {}", METRICS.join(", ")));
            }
            let labels: BTreeMap<String, String> = args.get("labels").and_then(Value::as_object).map(|o| o.iter().filter_map(|(k, v)| Some((k.clone(), v.as_str()?.to_string()))).collect()).unwrap_or_default();
            let view = View { name: view_name.to_string(), space: space.to_string(), source: source.name.clone(), group_by: group_by.to_string(), metrics, labels };
            views.retain(|v| !same(v));
            views.push(view.clone());
            store_views(app, account, &views)?;
            let mut shown = state.clone();
            inject_views(app, account, &mut shown);
            let id = view_id(account, &view);
            Ok(json!({ "id": id, "view": view, "rows": shown.bases.values().find(|b| b.id == id).map(|b| b.active_count()) }))
        }
    }
}

/// A computed view is read only.
pub(crate) fn refuse_view(base: &Base) -> Result<(), Fail> {
    if base.is_view {
        return fail("invalid_argument", format!("\"{}\" is a computed view: it is read only, write to its source base", base.name));
    }
    Ok(())
}
