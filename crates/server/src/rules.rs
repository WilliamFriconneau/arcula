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

pub const NAMES: &[&str] = &["regles_lire", "regles_modifier", "regles_annuler", "view_set"];
const MAX_RULES: usize = 20;
const MAX_TRIGGERS: usize = 30;
const DEBT_LISTED: usize = 10;

pub fn knows(name: &str) -> bool {
    NAMES.contains(&name)
}

pub fn is_write(name: &str) -> bool {
    matches!(name, "regles_modifier" | "regles_annuler" | "view_set")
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
    /// Who chose the rule: `user` (chosen by the user) or `template` (proposed by a template; a
    /// template never rewrites a rule that already exists).
    #[serde(default = "user_origin")]
    pub origin: String,
}

fn user_origin() -> String {
    "user".to_string()
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
pub struct SpaceRules {
    /// `refuse` or `warn`.
    #[serde(default = "refuse")]
    pub mode: String,
    /// A space can harden the general similarity rule (`refuse`), never weaken it silently.
    #[serde(default)]
    pub similar: Option<String>,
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

/// The one rule the engine itself imposes on every space: a request noted for the person must be
/// tracked as a task. Unlike the rules a user writes, it is not stored anywhere: it applies to
/// every space, unless that space stores its own rule with the same id.
pub fn builtin() -> Rule {
    Rule {
        id: "demandes".to_string(),
        label: "demandes".to_string(),
        triggers: vec!["demande".to_string()],
        keywords: vec![
            "peux-tu".to_string(),
            "peux tu".to_string(),
            "pourrais-tu".to_string(),
            "pourrais tu".to_string(),
            "pourrait-on".to_string(),
            "il faudrait".to_string(),
            "pense a".to_string(),
            "rappelle-moi".to_string(),
            "rappelle moi".to_string(),
            "a faire".to_string(),
            "n'oublie pas".to_string(),
            "on devrait".to_string(),
            "je voudrais que".to_string(),
            "j'aimerais que".to_string(),
            "je veux que".to_string(),
            "can you".to_string(),
            "could you".to_string(),
            "would you".to_string(),
            "please add".to_string(),
            "please create".to_string(),
            "please make".to_string(),
            "please set".to_string(),
            "remember to".to_string(),
            "make sure to".to_string(),
            "don't forget to".to_string(),
            "we should".to_string(),
            "i want you to".to_string(),
            "i'd like you to".to_string(),
        ],
        base: "taches".to_string(),
        required: vec!["projet".to_string(), "responsable".to_string(), "etat".to_string()],
        example: {
            let mut example = Map::new();
            example.insert("projet".to_string(), json!("site"));
            example.insert("responsable".to_string(), json!("assistant"));
            example.insert("etat".to_string(), json!("a faire"));
            example
        },
        origin: "builtin".to_string(),
    }
}

/// The rules in force in one space: the stored ones, plus the built-in rule, unless the space
/// stores its own rule with the same id (that rule then replaces the built-in).
pub fn effective(all: &BTreeMap<String, SpaceRules>, space: &str) -> SpaceRules {
    let mut rules = match all.get(space) {
        Some(stored) => stored.clone(),
        None => SpaceRules { mode: refuse(), similar: None, rules: Vec::new() },
    };
    if !rules.rules.iter().any(|rule| rule.id == builtin().id) {
        rules.rules.push(builtin());
    }
    rules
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
        "origin": rule.origin,
        "required_columns": rule.required,
        "example_call": example_call(space, rule),
    })
}

/// The rules of the spaces `visible` accepts, as shown by `start`, `aide` and `regles_lire`.
pub(crate) fn describe(all: &BTreeMap<String, SpaceRules>, visible: impl Fn(&str) -> bool) -> Value {
    let mut out = Map::new();
    for (space, sr) in all.iter().filter(|(space, _)| visible(space)) {
        out.insert(
            space.clone(),
            json!({
                "mode": sr.mode,
                "similar": sr.similar,
                "rules": sr.rules.iter().map(|rule| describe_rule(space, rule)).collect::<Vec<_>>(),
                "how": "A note whose tags match a rule needs its row in the same call: remember with row {base, values, origin?}. Values must include the required columns.",
            }),
        );
    }
    Value::Object(out)
}

/// "Règles d'administration" as shown by `start`, `aide`, `access` and `regles_lire`: two levels,
/// the general rules (every space) and the rules of each space the connection can read.
pub(crate) fn overview(app: &App, account: &str, visible: impl Fn(&str) -> bool) -> Value {
    let all = load(app, account);
    json!({
        "name": "Règles d'administration",
        "general": describe_general(&load_general(app, account)),
        "built_in": describe_rule("*", &builtin()),
        "spaces": describe(&all, visible),
        "how": "Two levels: the general rules apply to every space; a space can harden them, never weaken them silently. Any agent with write access to a space can change its rules with regles_modifier (a reason is required, the change is dated, attributed and can be undone with regles_annuler); no write may bypass a rule in force. On top of them all, the engine itself imposes one rule everywhere (built_in): a note tagged demande needs its row in the base taches (columns projet, responsable, etat) in the same call. A space replaces it by storing its own rule with the same id demandes (regles_modifier).",
    })
}

// ---------------------------------------------------------------------------------------------
// General rules (all spaces)

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
pub struct General {
    /// A close (not identical) note: `warn` (written, with the matches) or `refuse` (not written, supersede proposed).
    #[serde(default = "warn_mode")]
    pub similar: String,
    /// `traced` (force true bypasses the duplicate and similarity checks, every use is logged) or `forbidden`.
    #[serde(default = "traced_mode")]
    pub force: String,
}

fn warn_mode() -> String {
    "warn".to_string()
}

fn traced_mode() -> String {
    "traced".to_string()
}

impl Default for General {
    fn default() -> Self {
        General { similar: warn_mode(), force: traced_mode() }
    }
}

pub(crate) fn load_general(app: &App, account: &str) -> General {
    app.store
        .lock()
        .ok()
        .and_then(|meta| meta.setting(&format!("general_rules:{account}")).ok().flatten())
        .and_then(|raw| serde_json::from_str(&raw).ok())
        .unwrap_or_default()
}

fn store_general(app: &App, account: &str, general: &General) -> Result<(), Fail> {
    let raw = serde_json::to_string(general).map_err(|e| ("internal_error", e.to_string()))?;
    let meta = app.store.lock().map_err(|_| ("store_unavailable", "store busy".to_string()))?;
    meta.set_setting(&format!("general_rules:{account}"), &raw).map_err(|e| ("internal_error", e.to_string()))
}

fn describe_general(general: &General) -> Value {
    json!({
        "duplicate": "refuse (a text identical once case, accents, punctuation and spacing are ignored is never written twice, unless force is allowed)",
        "similar": general.similar,
        "force": general.force,
        "tags": "normalized through the tag registry (aliases replaced, look-alike tags reported)",
    })
}

fn strength(mode: &str) -> u8 {
    match mode {
        "refuse" => 2,
        "warn" => 1,
        _ => 0,
    }
}

/// The similarity mode in force in a space: the stricter of the general rule and the space rule.
pub(crate) fn effective_similar<'a>(general: &'a General, space: Option<&'a SpaceRules>) -> &'a str {
    let own = space.and_then(|sr| sr.similar.as_deref()).unwrap_or("");
    if strength(own) > strength(&general.similar) {
        own
    } else {
        &general.similar
    }
}

// ---------------------------------------------------------------------------------------------
// History of the rules (dated, attributed, reasoned, reversible)

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct LogEntry {
    pub id: String,
    pub at: i64,
    pub who: String,
    /// `*` for the general rules, else the space.
    pub level: String,
    /// `modify`, `revert` or `force`.
    pub kind: String,
    pub reason: String,
    #[serde(default)]
    pub before: Value,
    #[serde(default)]
    pub after: Value,
    #[serde(default)]
    pub reverts: Option<String>,
    /// For `force`: the note written despite a check.
    #[serde(default)]
    pub note: Option<String>,
}

const LOG_MAX: usize = 2000;

fn load_log(app: &App, account: &str) -> Vec<LogEntry> {
    app.store
        .lock()
        .ok()
        .and_then(|meta| meta.setting(&format!("rules_log:{account}")).ok().flatten())
        .and_then(|raw| serde_json::from_str(&raw).ok())
        .unwrap_or_default()
}

fn push_log(app: &App, account: &str, mut entry: LogEntry) -> Result<String, Fail> {
    let meta = app.store.lock().map_err(|_| ("store_unavailable", "store busy".to_string()))?;
    let mut log: Vec<LogEntry> = meta
        .setting(&format!("rules_log:{account}"))
        .ok()
        .flatten()
        .and_then(|raw| serde_json::from_str(&raw).ok())
        .unwrap_or_default();
    entry.id = hash_hex(&[account, &entry.at.to_string(), &entry.who, &entry.level, &entry.kind, &log.len().to_string()])[..12].to_string();
    let id = entry.id.clone();
    log.push(entry);
    if log.len() > LOG_MAX {
        let drop = log.len() - LOG_MAX;
        log.drain(..drop);
    }
    let raw = serde_json::to_string(&log).map_err(|e| ("internal_error", e.to_string()))?;
    meta.set_setting(&format!("rules_log:{account}"), &raw).map_err(|e| ("internal_error", e.to_string()))?;
    Ok(id)
}

fn who_of(auth: &KeyAuth) -> String {
    if auth.name.is_empty() { auth.key_id.clone() } else { auth.name.clone() }
}

/// Trace of a `force true` that bypassed a check: who, when, which note.
pub(crate) fn record_force(app: &App, auth: &KeyAuth, space: &str, note_id: &str, what: &str) {
    let _ = push_log(
        app,
        &auth.account,
        LogEntry {
            id: String::new(),
            at: arcula_core::now(),
            who: who_of(auth),
            level: space.to_string(),
            kind: "force".to_string(),
            reason: format!("force true bypassed the {what} check"),
            before: Value::Null,
            after: Value::Null,
            reverts: None,
            note: Some(note_id.to_string()),
        },
    );
}

fn snapshot(app: &App, account: &str, level: &str) -> Value {
    if level == "*" {
        serde_json::to_value(load_general(app, account)).unwrap_or(Value::Null)
    } else {
        load(app, account).get(level).and_then(|sr| serde_json::to_value(sr).ok()).unwrap_or(Value::Null)
    }
}

fn apply_snapshot(app: &App, account: &str, level: &str, value: &Value) -> Result<(), Fail> {
    if level == "*" {
        let general: General = serde_json::from_value(value.clone()).map_err(|e| ("internal_error", e.to_string()))?;
        return store_general(app, account, &general);
    }
    let mut all = load(app, account);
    if value.is_null() {
        all.remove(level);
    } else {
        let sr: SpaceRules = serde_json::from_value(value.clone()).map_err(|e| ("internal_error", e.to_string()))?;
        all.insert(level.to_string(), sr);
    }
    store_rules(app, account, &all)
}

fn entry_json(entry: &LogEntry) -> Value {
    json!({
        "id": entry.id, "at": entry.at, "who": entry.who, "space": if entry.level == "*" { Value::Null } else { json!(entry.level) },
        "level": if entry.level == "*" { "general" } else { "space" }, "kind": entry.kind, "reason": entry.reason,
        "before": entry.before, "after": entry.after, "reverts": entry.reverts, "note": entry.note,
    })
}

/// Read only page of the administration: the rules in force and their history.
pub(crate) fn admin_html(app: &App, account: &str) -> String {
    use crate::site::escape;
    let general = load_general(app, account);
    let mut html = String::from("<h1>Règles d'administration</h1><p class=\"muted\">Deux niveaux : les règles générales valent pour tous les espaces ; chaque espace peut les durcir. Un agent qui écrit dans un espace peut modifier ses règles, avec une raison obligatoire ; chaque changement est daté, attribué et réversible (outil <code>regles_annuler</code>).</p>");
    html.push_str(&format!(
        "<div class=\"card\"><h2>Règles générales (tous les espaces)</h2><ul><li>Doublon identique (casse, accents, ponctuation, espaces ignorés) : refusé.</li><li>Note proche : {}.</li><li>force true : {}.</li><li>Tags normalisés par le registre.</li></ul></div>",
        if general.similar == "refuse" { "refusée, avec proposition de supersede" } else { "écrite avec avertissement" },
        if general.force == "forbidden" { "interdit" } else { "permis, chaque usage est tracé" },
    ));
    for (space, sr) in load(app, account) {
        html.push_str(&format!("<div class=\"card\"><h2>Espace {}</h2><p>Mode : {} · similarité : {}</p><ul>", escape(&space), if sr.refuses() { "refus" } else { "avertissement" }, escape(sr.similar.as_deref().unwrap_or("général"))));
        for rule in &sr.rules {
            html.push_str(&format!(
                "<li><strong>{}</strong> : déclencheurs {} → base « {} », colonnes obligatoires : {} <span class=\"muted\">(origine : {})</span></li>",
                escape(&rule.id), escape(&rule.triggers.join(", ")), escape(&rule.base), escape(&rule.required.join(", ")), escape(&rule.origin)
            ));
        }
        html.push_str("</ul></div>");
    }
    html.push_str("<div class=\"card\"><h2>Historique</h2><table><tr><th>Quand</th><th>Qui</th><th>Où</th><th>Quoi</th><th>Raison</th><th>Id</th></tr>");
    for entry in load_log(app, account).iter().rev().take(200) {
        html.push_str(&format!(
            "<tr><td>{}</td><td>{}</td><td>{}</td><td>{}</td><td>{}</td><td><code>{}</code></td></tr>",
            escape(&format_date(entry.at)), escape(&entry.who), escape(if entry.level == "*" { "général" } else { &entry.level }), escape(&entry.kind), escape(&entry.reason), escape(&entry.id)
        ));
    }
    html.push_str("</table></div>");
    html
}

fn missing_text(space: &str, sr: &SpaceRules, rule: &Rule) -> String {
    let columns = if rule.required.is_empty() { "see the base columns".to_string() } else { rule.required.join(", ") };
    let enforcement = if sr.refuses() {
        "The note was NOT written. Repeat the call with the row, as in the example."
    } else {
        "The note was written, but its row is missing: add it (base_add with origin [\"note\", <note id>])."
    };
    format!(
        "Write rule \"{}\" of space \"{space}\": a note tagged like {:?} needs its row in base \"{}\" in the same call. Required columns: {columns}. {enforcement} Example: {}. (An agent with write access to this space can change this rule, visibly and with a reason: regles_modifier.)",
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
                    "message": format!("Write rule \"{}\" names base \"{}\", which does not exist: nothing enforced. Fix the rule with regles_modifier (a reason is required).", rule.id, rule.base),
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
    let mut merged: BTreeMap<String, SpaceRules> = BTreeMap::new();
    for (owner, name) in state.spaces.keys() {
        if owner != &auth.account
            || (space.is_some() && space != Some(name))
            || !auth.allows_space(name)
            || state.is_retired(&auth.account, name)
        {
            continue;
        }
        merged.insert(name.clone(), effective(&all, name));
    }
    let found = debt(state, &auth.account, &merged, |s| merged.contains_key(s), arcula_core::now());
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
pub(crate) fn inject_views(app: &App, account: &str, state: &mut std::sync::Arc<State>) {
    let views = load_views(app, account);
    if views.is_empty() {
        return;
    }
    let now = arcula_core::now();
    // The state is shared with the cache: it is copied here, and only here, when a view must be added.
    let state = std::sync::Arc::make_mut(state);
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
        "name": "regles_lire",
        "description": "Show the write rules in force: the general ones, then those of each space (mode, trigger tags, base, required columns, example call). history true adds the dated changes. Call it before writing in a space that has rules.",
        "inputSchema": { "type": "object", "properties": { "space": { "type": "string", "description": "Only this space." }, "history": { "type": "boolean", "description": "Add the history of changes (newest first)." } }, "required": [] },
        "annotations": { "admin_only": false }
    })];
    if auth.has_write_right() {
        list.push(json!({
            "name": "regles_modifier",
            "description": "Change the write rules of a space (give space), or the general rules (omit space; needs write access everywhere). reason is required; the change is dated, kept in history and undone with regles_annuler. Space: mode refuse (default) rejects a matching note without its row, warn writes it and warns; rules replaces the whole list (empty removes it) of {id, label, triggers[], keywords[], base, required[], example{column: value}}; similar refuse hardens the general rule, never weakens it. General: similar warn|refuse, force traced|forbidden. origin template may only add new rule ids.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "space": { "type": "string", "description": "Omit for the general rules." },
                    "reason": { "type": "string", "description": "Why: 5 to 500 characters, required." },
                    "mode": { "type": "string", "description": "Space level: refuse or warn." },
                    "similar": { "type": "string", "description": "warn or refuse." },
                    "force": { "type": "string", "description": "General level: traced or forbidden." },
                    "rules": { "type": "array", "items": { "type": "object" } },
                    "origin": { "type": "string", "description": "user (default) or template." }
                },
                "required": []
            },
            "annotations": { "admin_only": false }
        }));
        list.push(json!({
            "name": "regles_annuler",
            "description": "Règles d'administration: undo one change of the history (id from regles_lire history true). A reason is required; the undo is itself dated, attributed and in the history. Refused when the rules were changed again since: undo the newer change first.",
            "inputSchema": { "type": "object", "properties": { "entry": { "type": "string" }, "reason": { "type": "string" } }, "required": ["entry"] },
            "annotations": { "admin_only": false }
        }));
    }
    if auth.is_admin() {
        list.push(json!({
            "name": "view_set",
            "description": "Admin only. Define (or remove) a computed view: a read-only base that groups the active rows of a source base by one column. It appears in base_list (derived true) and works in base_rows and dashboards.",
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

fn check_reason(args: &Value) -> Result<String, Fail> {
    let reason = args.get("reason").and_then(Value::as_str).unwrap_or("").trim().to_string();
    let n = reason.chars().count();
    if !(5..=500).contains(&n) {
        return fail("reason_required", "A reason of 5 to 500 characters is required to change the rules: say why. The change is dated, attributed and kept in the history.");
    }
    Ok(reason)
}

fn may_change(auth: &KeyAuth, level: &str) -> Result<(), Fail> {
    let ok = if level == "*" { auth.spaces.is_none() && auth.write_grant("*") } else { auth.write_grant(level) && auth.allows_space(level) };
    if ok {
        Ok(())
    } else if level == "*" {
        fail("space_not_allowed", "The general rules concern every space: only a key with write access to all spaces can change them")
    } else {
        fail("space_not_allowed", "not found")
    }
}

fn validate_rules(state: &State, account: &str, space: &str, rules: &[Rule]) -> Result<(), Fail> {
    if rules.len() > MAX_RULES {
        return fail("invalid_argument", format!("At most {MAX_RULES} rules per space"));
    }
    let mut seen = HashSet::new();
    for rule in rules {
        let ok_id = !rule.id.is_empty() && rule.id.len() <= 40 && rule.id.chars().all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_'));
        if !ok_id || !seen.insert(rule.id.clone()) {
            return fail("invalid_argument", format!("Rule id \"{}\": unique, 1 to 40 characters, letters, digits, - and _", rule.id));
        }
        if rule.triggers.is_empty() || rule.triggers.len() > MAX_TRIGGERS || rule.triggers.iter().any(|t| t.trim().is_empty()) {
            return fail("invalid_argument", format!("Rule \"{}\": 1 to {MAX_TRIGGERS} non-empty trigger tags", rule.id));
        }
        let Some(base) = resolve_base(state, account, space, &rule.base) else {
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
    Ok(())
}

fn run(app: &App, auth: &KeyAuth, name: &str, args: &Value) -> Result<Value, Fail> {
    validate_args(&tools(auth), name, args)?;
    if (name != "regles_lire" && name != "view_set" && !auth.has_write_right()) || (name == "view_set" && !auth.is_admin()) {
        return fail("unknown_tool", name);
    }
    let account = auth.account.as_str();
    let store = app.memory(account).ok_or(("store_unavailable", "store busy".to_string()))?;
    let state = store.state().map_err(|e| ("internal_error", e.to_string()))?;
    let readable = |space: &str| auth.allows_space(space) && !state.is_retired(account, space);
    match name {
        "regles_lire" => {
            let wanted = args.get("space").and_then(Value::as_str);
            let mut out = overview(app, account, |s| readable(s) && wanted.is_none_or(|w| w == s));
            if args.get("history").and_then(Value::as_bool).unwrap_or(false) {
                let log: Vec<Value> = load_log(app, account)
                    .iter()
                    .rev()
                    .filter(|e| e.level == "*" || readable(&e.level))
                    .filter(|e| wanted.is_none_or(|w| e.level == w || e.level == "*"))
                    .take(50)
                    .map(entry_json)
                    .collect();
                out["history"] = json!(log);
            }
            Ok(out)
        }
        "regles_modifier" | "regles_annuler" => {
            let reason = check_reason(args)?;
            let (level, new_value, reverts): (String, Value, Option<String>) = if name == "regles_annuler" {
                let id = args["entry"].as_str().unwrap_or("");
                let log = load_log(app, account);
                let Some(entry) = log.iter().find(|e| e.id == id && matches!(e.kind.as_str(), "modify" | "revert")) else {
                    return fail("not_found", format!("No change \"{id}\" in the history (regles_lire with history true lists them)"));
                };
                may_change(auth, &entry.level)?;
                if snapshot(app, account, &entry.level) != entry.after {
                    return fail("conflict", "The rules were changed again after this entry: undo the newer change first (regles_lire history true)");
                }
                (entry.level.clone(), entry.before.clone(), Some(entry.id.clone()))
            } else {
                let template = match args.get("origin").and_then(Value::as_str).unwrap_or("user") {
                    "user" => false,
                    "template" => true,
                    other => return fail("invalid_argument", format!("origin \"{other}\": user or template")),
                };
                match args.get("space").and_then(Value::as_str) {
                    None => {
                        may_change(auth, "*")?;
                        let mut general = load_general(app, account);
                        if template {
                            return fail("template_cannot_rewrite", "A template cannot change the general rules");
                        }
                        if let Some(v) = args.get("similar").and_then(Value::as_str) {
                            if !matches!(v, "warn" | "refuse") {
                                return fail("invalid_argument", "similar: warn or refuse");
                            }
                            general.similar = v.to_string();
                        }
                        if let Some(v) = args.get("force").and_then(Value::as_str) {
                            if !matches!(v, "traced" | "forbidden") {
                                return fail("invalid_argument", "force: traced or forbidden");
                            }
                            general.force = v.to_string();
                        }
                        ("*".to_string(), serde_json::to_value(general).unwrap_or(Value::Null), None)
                    }
                    Some(space) => {
                        if !readable(space) || !state.spaces.contains_key(&(account.to_string(), space.to_string())) {
                            return fail("space_not_allowed", "not found");
                        }
                        may_change(auth, space)?;
                        let existing = load(app, account).get(space).cloned();
                        let mode = args.get("mode").and_then(Value::as_str).map(str::to_string).or_else(|| existing.as_ref().map(|e| e.mode.clone())).unwrap_or_else(refuse);
                        if !matches!(mode.as_str(), "refuse" | "warn") {
                            return fail("invalid_argument", "mode: refuse or warn");
                        }
                        let similar = match args.get("similar").and_then(Value::as_str) {
                            Some(v) if !matches!(v, "warn" | "refuse") => return fail("invalid_argument", "similar: warn or refuse"),
                            Some(v) => Some(v.to_string()),
                            None => existing.as_ref().and_then(|e| e.similar.clone()),
                        };
                        let general = load_general(app, account);
                        if similar.as_deref().is_some_and(|v| strength(v) < strength(&general.similar)) {
                            return fail("weaker_than_general", format!("The general rule is similar={}: a space can harden it, not weaken it. To soften it, change the general rule first (regles_modifier without space, with a reason), then this space.", general.similar));
                        }
                        let mut rules: Vec<Rule> = match args.get("rules") {
                            Some(v) => serde_json::from_value(v.clone()).map_err(|e| ("invalid_argument", format!("Invalid rules: {e}")))?,
                            None => existing.as_ref().map(|e| e.rules.clone()).unwrap_or_default(),
                        };
                        let origin = if template { "template" } else { "user" };
                        for rule in rules.iter_mut() {
                            let old = existing.as_ref().and_then(|e| e.rules.iter().find(|r| r.id == rule.id));
                            match old {
                                Some(old) => {
                                    let mut same = rule.clone();
                                    same.origin = old.origin.clone();
                                    if same == *old {
                                        rule.origin = old.origin.clone();
                                    } else if template {
                                        return fail("template_cannot_rewrite", format!("Rule \"{}\" already exists: a template never rewrites an existing rule", rule.id));
                                    } else {
                                        rule.origin = origin.to_string();
                                    }
                                }
                                None => rule.origin = origin.to_string(),
                            }
                        }
                        if template {
                            if let Some(old) = &existing {
                                if old.mode != mode || old.similar != similar || old.rules.iter().any(|r| !rules.iter().any(|n| n.id == r.id)) {
                                    return fail("template_cannot_rewrite", "A template cannot change or remove what already exists in this space");
                                }
                            }
                        }
                        validate_rules(&state, account, space, &rules)?;
                        let value = if rules.is_empty() { Value::Null } else { serde_json::to_value(SpaceRules { mode, similar, rules }).unwrap_or(Value::Null) };
                        (space.to_string(), value, None)
                    }
                }
            };
            let before = snapshot(app, account, &level);
            if before == new_value {
                return Ok(json!({ "unchanged": true, "regles_administration": overview(app, account, |s| level == "*" || s == level) }));
            }
            apply_snapshot(app, account, &level, &new_value)?;
            let kind = if reverts.is_some() { "revert" } else { "modify" };
            let id = push_log(
                app,
                account,
                LogEntry { id: String::new(), at: arcula_core::now(), who: who_of(auth), level: level.clone(), kind: kind.to_string(), reason, before, after: new_value, reverts, note: None },
            )?;
            Ok(json!({ "entry": id, "regles_administration": overview(app, account, |s| level == "*" || s == level), "undo": format!("regles_annuler entry {id} with a reason") }))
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
