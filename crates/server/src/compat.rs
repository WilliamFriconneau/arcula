// SPDX-License-Identifier: AGPL-3.0-only
//! Tools with the names and parameters of the usual memory-server surface (access, spaces,
//! list, recall, read, remember, supersede, pin, ...), so that an assistant can be pointed at
//! this server by changing only its address. They run on the same journal as the other tools.

use std::collections::BTreeSet;

use arcula_core::{
    EventKind, KeyAuth, NewEvent, Note, NotePayload, NoteStatus, RestoreConflict, State, SupersedeConflict, UpdateConflict,
};
use serde_json::{json, Value};

use crate::App;

type Fail = (&'static str, String);

fn fail<T>(code: &'static str, detail: impl Into<String>) -> Result<T, Fail> {
    Err((code, detail.into()))
}

const WRITES: &[&str] = &[
    "remember",
    "remember_many",
    "supersede",
    "retire",
    "restore",
    "pin",
    "tags_set",
    "move",
    "confirm",
    "space_create",
    "space_move",
    "space_retire",
    "alias_set",
    "alias_remove",
];

pub fn is_write(name: &str) -> bool {
    WRITES.contains(&name)
}

/// True when another note that is not retired replaces `id`.
fn has_live_successor(state: &arcula_core::State, account: &str, id: &str) -> bool {
    state
        .notes
        .values()
        .any(|n| n.account == account && n.replaces.as_deref() == Some(id) && n.status != NoteStatus::Retracted)
}

fn tool(name: &str, description: &str, properties: Value, required: &[&str]) -> Value {
    json!({
        "name": name,
        "description": description,
        "inputSchema": { "type": "object", "properties": properties, "required": required },
        "annotations": { "admin_only": false }
    })
}

fn id_schema() -> Value {
    json!({ "type": "string", "description": "Identifiant complet, préfixe hexadécimal d'au moins 8 caractères, ou @alias." })
}

pub fn tools() -> Vec<Value> {
    let tags = json!({ "type": "array", "items": { "type": "string" } });
    vec![
        tool("access", "Show what this connection may do: account, scope, and the spaces it can see or write. Read only. Call it when a write fails with forbidden, to see which spaces are allowed.", json!({}), &[]),
        tool(
            "start",
            "Call once at the start of a conversation. Returns the rights of the connection, the todo list, standing instructions, the journal, notes addressed to the agent and state notes to verify. Read only.",
            json!({ "agent": { "type": "string" } }),
            &[],
        ),
        tool(
            "spaces",
            "List the spaces this key can see, with their counts of active notes, pinned notes, tables and todos. Read only. Call it to pick the right space before writing, instead of inventing a space name.",
            json!({
                "parent": { "type": "string" }, "writable": { "type": "boolean" },
                "short": { "type": "boolean" }, "cursor": { "type": "string" }
            }),
            &[],
        ),
        tool(
            "tags",
            "List the tags in use with the number of notes that carry each one, most used first. Call it before tagging a note, to reuse an existing tag instead of inventing a variant. space counts one space only; query keeps tags containing the text (case and accents ignored); limit caps the list (default 100, maximum 500): the response says total, returned and truncated, so a cut list is never silent. aliases maps each alias to the canonical tag that replaces it at write time. Read only.",
            json!({ "space": { "type": "string" }, "query": { "type": "string" }, "limit": { "type": "integer" } }),
            &[],
        ),
        tool(
            "list",
            "List notes of one space (with its sub-spaces) or of all readable spaces, newest first. Filter with pinned, tags (tags_mode all, the default, needs every tag; any needs at least one), since (unix seconds: created or updated at or after), until (unix seconds: created at or before) or status. Use since and until together for a period. Use limit and cursor to page; full true returns whole texts instead of excerpts. Read only. To find a note by its words, use recall.",
            json!({
                "space": { "type": "string" }, "pinned": { "type": "boolean" },
                "tags": tags, "since": { "type": "integer" }, "until": { "type": "integer" }, "tags_mode": { "type": "string", "enum": ["all", "any"] },
                "status": { "type": "string", "enum": ["active", "retired", "superseded"] },
                "limit": { "type": "integer" }, "cursor": { "type": "string" }, "full": { "type": "boolean" }
            }),
            &[],
        ),
        tool(
            "recall",
            "Search notes: every word of the query must appear in the note. Narrow with space, tags (tags_mode all or any), since, until (unix seconds, creation date at or before) or pinned. Read only. If nothing comes back, try fewer or shorter words, drop the filters, or call tags to see the vocabulary in use.",
            json!({
                "query": { "type": "string" }, "space": { "type": "string" }, "pinned": { "type": "boolean" },
                "tags": tags, "since": { "type": "integer" }, "until": { "type": "integer" }, "tags_mode": { "type": "string", "enum": ["all", "any"] }, "limit": { "type": "integer" },
                "cursor": { "type": "string" }, "full": { "type": "boolean" }
            }),
            &["query"],
        ),
        tool("read", "Read one note in full by id, hexadecimal prefix of at least 8 characters, or @alias. Read only. On not_found, find the id again with recall or list.", json!({ "id": id_schema() }), &["id"]),
        tool(
            "remember",
            "Write ONE fact per note, with a clear first line as title, in the right space (see spaces). Before writing, recall to check the fact is not already there; to correct or update a known note, use supersede, never a second note. Outcomes: created; duplicate (an identical note exists, nothing written, existing_id says which: read it, do not retry); similar (written, but matches lists close notes with scores: if it restates one, supersede that note and retire the new one); replayed (same origin already written). force true writes anyway. origin [app, id] makes the call safe to retry; also_in writes linked copies in other spaces. row {base, values, origin} writes a base row in the same call, all or nothing: some spaces carry write rules (start and regles_lire list them) that REFUSE a note of a given kind (for example tagged signe/*) unless its row is sent with it; the refusal names the base, the columns and an example call. Tags go through the account tag registry: aliases are replaced (tags_normalized) and look-alike new tags are reported in warnings (reuse the suggested tag). If a warning mentions personal data, rewrite without it or set allow_personal only when it is intended.",
            json!({
                "space": { "type": "string" }, "text": { "type": "string" }, "tags": tags,
                "also_in": { "type": "array", "items": { "type": "string" } },
                "origin": { "type": "array", "items": { "type": "string" } }, "at": { "type": "integer" },
                "allow_personal": { "type": "boolean" }, "force": { "type": "boolean" },
                "row": { "type": "object", "description": "A row to write in a base together with the note, all or nothing: {base (name or id), values {column: value}, origin [app, id] (optional, makes a retry safe), at (optional)}. Required when a write rule of the space matches the tags of the note (see start or regles_lire)." },
                "rows": { "type": "array", "items": { "type": "object" }, "description": "Several rows, same shape as row." }
            }),
            &["space", "text"],
        ),
        tool(
            "remember_many",
            "Write several notes in one space in one call, one fact per note. Each note gets its own outcome and messages (created, duplicate, similar or replayed), exactly as with remember, and a duplicate does not stop the others. force true writes them all anyway. Use remember for a single note.",
            json!({ "space": { "type": "string" }, "notes": { "type": "array", "items": { "type": "object" } }, "allow_personal": { "type": "boolean" }, "force": { "type": "boolean" } }),
            &["space", "notes"],
        ),
        tool(
            "supersede",
            "Correct or update a note: replaces it with a new version in the same space. Use it whenever a fact changes, instead of writing a second note. The old version stays in history (see history); pin and tags follow unless tags are given, and given tags go through the tag registry like in remember. reason says why it changed. expected_version (the version field of the note as you read it) makes the update safe against concurrent edits: if the note changed or was already replaced, nothing is written and outcome conflict returns the current version to merge with, then retry on it. On not_found, find the id again with recall; the note must still be active.",
            json!({ "id": id_schema(), "text": { "type": "string" }, "reason": { "type": "string" }, "tags": tags, "allow_personal": { "type": "boolean" }, "expected_version": { "type": "integer", "description": "Version of the note as last read; on mismatch nothing is written and the current version is returned." } }),
            &["id", "text", "reason"],
        ),
        tool("retire", "Retire a note that is wrong or no longer relevant, with the reason. The note disappears from list and recall but stays in history and can be brought back with restore. To correct a note rather than drop it, use supersede.", json!({ "id": id_schema(), "reason": { "type": "string" } }), &["id", "reason"]),
        tool("restore", "Bring back a retired note so it is active again. Safe to repeat.", json!({ "id": id_schema() }), &["id"]),
        tool(
            "pin",
            "Pin an active note so it comes first and is shown at the start of conversations; pinned false unpins it. Safe to repeat. Pin only what must always be known.",
            json!({ "id": id_schema(), "pinned": { "type": "boolean" } }),
            &["id"],
        ),
        tool("tags_set", "Replace the whole tag list of a note (send the complete final list, not just the new tag). Call tags first to reuse existing tags. A tag that is an alias in the account's tag registry is replaced by its canonical tag (reported in tags_normalized); a new tag close to an existing one is kept and reported in warnings.", json!({ "id": id_schema(), "tags": tags }), &["id", "tags"]),
        tool(
            "move",
            "Move notes to another space when they were written in the wrong one. Give the ids and to_space; the notes keep their history.",
            json!({ "ids": { "type": "array", "items": { "type": "string" } }, "to_space": { "type": "string" }, "allow_personal": { "type": "boolean" } }),
            &["ids", "to_space"],
        ),
        tool("history", "List the versions of a note, oldest first, with reasons. Read only. Use it to see what a supersede changed.", json!({ "id": id_schema() }), &["id"]),
        tool("confirm", "Confirm that a state note (tag etat) is still true, without rewriting it. Safe to repeat. If it is no longer true, use supersede instead.", json!({ "id": id_schema() }), &["id"]),
        tool(
            "review",
            "List state notes (tag etat) neither written nor confirmed for a number of days (30 by default), oldest first. Read only. For each one, confirm it if still true or supersede it.",
            json!({ "space": { "type": "string" }, "days": { "type": "integer" } }),
            &[],
        ),
        tool(
            "space_create",
            "Create a space with a short name, a human label and an optional parent space. Check spaces first: do not create a space that already exists.",
            json!({ "name": { "type": "string" }, "label": { "type": "string" }, "parent": { "type": "string" } }),
            &["name", "label"],
        ),
        tool(
            "space_move",
            "Change the label or the parent of a space. Notes stay where they are.",
            json!({ "name": { "type": "string" }, "label": { "type": "string" }, "parent": { "type": ["string", "null"] } }),
            &["name"],
        ),
        tool(
            "space_retire",
            "Retire a space that no longer holds active notes (except todos), tables or active sub-spaces; it is hidden, not erased. If it refuses, move or retire what it still holds first.",
            json!({ "space": { "type": "string" } }),
            &["space"],
        ),
        tool(
            "alias_set",
            "Give a note a stable name (@name) usable in place of its id. Safe to repeat with the same target.",
            json!({ "name": { "type": "string" }, "id": id_schema() }),
            &["name", "id"],
        ),
        tool("alias_remove", "Remove an alias; the note itself does not change.", json!({ "name": { "type": "string" } }), &["name"]),
    ]
}

pub fn knows(name: &str) -> bool {
    tools().iter().any(|tool| tool["name"] == name)
}

fn status_name(status: NoteStatus) -> &'static str {
    match status {
        NoteStatus::Active | NoteStatus::Confirmed => "active",
        NoteStatus::Replaced => "superseded",
        NoteStatus::Retracted => "retired",
    }
}

/// The full rendering of a note as returned by write tools (read uses `annotated`).
fn fact(note: &Note) -> Value {
    let mut value = fact_output(note);
    value["updated_at"] = json!(note.updated_at);
    value["confirmed"] = json!(note.status == NoteStatus::Confirmed);
    value
}

pub(crate) fn title_of(text: &str) -> String {
    text.lines()
        .map(str::trim)
        .find(|line| !line.is_empty())
        .unwrap_or("Sans titre")
        .trim_start_matches('#')
        .trim()
        .chars()
        .take(80)
        .collect()
}

pub(crate) fn new_id() -> String {
    uuid::Uuid::new_v4().simple().to_string()
}

fn str_arg<'a>(args: &'a Value, name: &str) -> Result<&'a str, Fail> {
    match args.get(name).and_then(Value::as_str).filter(|value| !value.trim().is_empty()) {
        Some(value) => Ok(value),
        None => fail("invalid_argument", format!("paramètre « {name} » manquant")),
    }
}

const TAGS_DEFAULT_LIMIT: u64 = 100;
const TAGS_MAX_LIMIT: u64 = 500;

fn tags_arg(args: &Value, name: &str) -> Option<Vec<String>> {
    args.get(name).and_then(Value::as_array).map(|items| {
        items.iter().filter_map(Value::as_str).map(str::to_string).collect()
    })
}

fn require_space(auth: &KeyAuth, space: &str) -> Result<(), Fail> {
    if auth.allows_space(space) {
        Ok(())
    } else {
        fail("space_not_allowed", format!("espace « {space} »"))
    }
}

fn require_write_space(auth: &KeyAuth, space: &str) -> Result<(), Fail> {
    if auth.writes_space(space) {
        Ok(())
    } else {
        fail("space_not_allowed", format!("espace « {space} » (écriture)"))
    }
}

/// The reference server refuses to write into a space that does not exist: a mistyped name must not create
/// a stray space. Spaces are created with space_create.
fn require_known_space(state: &State, account: &str, space: &str) -> Result<(), Fail> {
    if state.spaces.contains_key(&(account.to_string(), space.to_string())) && !state.is_retired(account, space) {
        Ok(())
    } else {
        fail("space_not_found", format!("espace « {space} » inconnu ou retiré : le créer avec space_create"))
    }
}

/// The chain of a space: the space and its ancestors, for the content guard.
fn space_chain(state: &State, account: &str, space: &str) -> Vec<String> {
    let mut chain = vec![space.to_string()];
    let mut cursor = space.to_string();
    for _ in 0..100 {
        let parent = state
            .spaces
            .get(&(account.to_string(), cursor.clone()))
            .and_then(|info| info.parent.clone());
        match parent {
            Some(parent) if !chain.iter().any(|name| name == &parent) => {
                chain.push(parent.clone());
                cursor = parent;
            }
            _ => break,
        }
    }
    chain
}

/// The content guard on a text written to the spaces: refuses it when a space refuses,
/// otherwise returns the warnings (kinds found, without the values). An admin key may
/// pass `allow_personal` to write anyway.
pub(crate) fn guard_text(
    app: &App,
    state: &State,
    auth: &KeyAuth,
    spaces: &[&str],
    text: &str,
    allow: bool,
) -> Result<Vec<Value>, Fail> {
    if !app.guard.is_active() || (allow && auth.is_admin()) {
        return Ok(Vec::new());
    }
    let mut kinds: Vec<&'static str> = Vec::new();
    let mut refuse = false;
    for space in spaces {
        let chain = space_chain(state, &auth.account, space);
        if let Some(mode) = app.guard.mode_for(&chain) {
            let found = crate::guard::scan(text);
            if !found.is_empty() {
                refuse |= mode == crate::guard::GuardMode::Refuse;
                for kind in found {
                    if !kinds.contains(&kind) {
                        kinds.push(kind);
                    }
                }
            }
        }
    }
    if kinds.is_empty() {
        return Ok(Vec::new());
    }
    let detail = crate::guard::describe(&kinds);
    if refuse {
        return fail(
            "personal_data",
            format!(
                "données personnelles détectées ({detail}) dans un espace gardé ; anonymisez le texte et réessayez"
            ),
        );
    }
    Ok(vec![json!({
        "code": "personal_data",
        "kinds": kinds,
        "message": "Le texte ressemble à des données personnelles dans un espace qui n'en doit pas contenir ; remplacez-le par une version anonymisée (supersede)",
    })])
}

/// Cuts a text at `chars`, with a flag when something was cut.
fn excerpt(text: &str, chars: usize) -> (&str, bool) {
    match text.char_indices().nth(chars) {
        Some((end, _)) => (&text[..end], true),
        None => (text, false),
    }
}

/// More than this many hits are shown compact unless `full` is asked.
const COMPACT_ABOVE: usize = 10;
const EXCERPT_CHARS: usize = 200;
/// Maximum characters of a rendered MCP response.
const RESPONSE_CAP: usize = 24_000;
const ENVELOPE: usize = 400;

fn age_days(created_at: i64, now: i64) -> i64 {
    ((now - created_at) / 86_400).max(0)
}

/// The origin `[app, id]` carried in the source field, when present.
fn origin_of(note: &Note) -> Value {
    match note.source.as_deref() {
        Some(s) if s.starts_with("mcp origin ") => {
            let rest = &s["mcp origin ".len()..];
            match rest.find(':') {
                Some(i) => json!([&rest[..i], &rest[i + 1..]]),
                None => Value::Null,
            }
        }
        _ => Value::Null,
    }
}

/// The full rendering of a note, as the reference renderer renders a fact.
fn fact_output(note: &Note) -> Value {
    json!({
        "id": note.id,
        "space": note.space,
        "text": note.body,
        "tags": note.tags,
        "author": null,
        "source": note.source.as_deref().filter(|s| !s.starts_with("mcp origin ")),
        "origin": origin_of(note),
        "created_at": note.created_at,
        "replaces": note.replaces,
        "status": status_name(note.status),
        "reason": null,
        "pinned": note.pinned,
        "version": note.version,
    })
}

/// The compact rendering: an excerpt instead of the full text.
fn fact_compact(note: &Note, now: i64) -> Value {
    let (text, truncated) = excerpt(&note.body, EXCERPT_CHARS);
    json!({
        "id": note.id,
        "created_at": note.created_at,
        "author": null,
        "space": note.space,
        "tags": note.tags,
        "pinned": note.pinned,
        "status": status_name(note.status),
        "excerpt": text,
        "truncated": truncated,
        "age_days": age_days(note.created_at, now),
    })
}

/// A note annotated with its age and, when a newer version exists, its id.
fn annotated(note: &Note, compact: bool, now: i64, newer: Option<&str>) -> Value {
    let mut value = if compact {
        fact_compact(note, now)
    } else {
        let mut value = fact_output(note);
        value["age_days"] = json!(age_days(note.created_at, now));
        value
    };
    if let Some(newer) = newer {
        value["newer"] = json!(newer);
    }
    value
}

/// A short window of the text around the first matched word.
fn snippet_of(text: &str, words: &[String]) -> String {
    const LIMIT: usize = 200;
    let lower = text.to_lowercase();
    let mut best: Option<usize> = None;
    for word in words {
        if word.is_empty() {
            continue;
        }
        if let Some(pos) = lower.find(word.as_str()) {
            best = Some(match best {
                Some(b) => b.min(pos),
                None => pos,
            });
        }
    }
    let offset = best.unwrap_or(0);
    let start = text[..offset]
        .char_indices()
        .rev()
        .nth(LIMIT / 2 - 1)
        .map_or(0, |(start, _)| start);
    text[start..].chars().take(LIMIT).collect()
}

/// Cuts every long string of a value, so that one oversized item still fits a response.
/// Every object that had a string cut, and the value itself, carries `truncated: true`.
fn shrink(value: &Value) -> Value {
    fn walk(value: &Value, cut: &mut bool) -> Value {
        match value {
            Value::String(text) => {
                let (head, truncated) = excerpt(text, EXCERPT_CHARS);
                *cut |= truncated;
                Value::String(head.to_owned())
            }
            Value::Array(items) => Value::Array(items.iter().map(|v| walk(v, cut)).collect()),
            Value::Object(map) => {
                let mut own = false;
                let mut shrunk: serde_json::Map<String, Value> = map
                    .iter()
                    .map(|(key, value)| {
                        let mut inner = false;
                        let value = walk(value, &mut inner);
                        // A string cut directly in this object marks it; deeper cuts
                        // are marked by the object that holds them.
                        own |= inner && (value.is_string() || value.is_array());
                        *cut |= inner;
                        (key.clone(), value)
                    })
                    .collect();
                if own {
                    shrunk.insert("truncated".into(), Value::Bool(true));
                }
                Value::Object(shrunk)
            }
            other => other.clone(),
        }
    }
    let mut cut = false;
    let mut shrunk = walk(value, &mut cut);
    if cut {
        if let Some(map) = shrunk.as_object_mut() {
            map.insert("truncated".into(), Value::Bool(true));
        }
    }
    shrunk
}

/// A cursor only continues the same search: it carries the scope and the offset.
fn cursor_make(scope: &Value, offset: usize) -> String {
    use base64::Engine;
    base64::engine::general_purpose::STANDARD
        .encode(serde_json::to_string(&json!({ "scope": scope, "offset": offset })).unwrap_or_default())
}

fn cursor_read(cursor: &str, scope: &Value) -> Option<usize> {
    use base64::Engine;
    let raw = base64::engine::general_purpose::STANDARD.decode(cursor).ok()?;
    let value: Value = serde_json::from_slice(&raw).ok()?;
    if value.get("scope") != Some(scope) {
        return None;
    }
    value.get("offset")?.as_u64().map(|v| v as usize)
}

/// Keeps the longest prefix of entries whose response stays within the cap and
/// builds the response with `assemble(items, next_cursor)`. At least one entry is
/// always returned; an entry alone too large falls back to its shrunk form.
fn paginate_entries(
    entries: Vec<(Value, Value)>,
    cursor_after: &dyn Fn(usize) -> Option<String>,
    assemble: &dyn Fn(Vec<Value>, Option<String>) -> Value,
) -> Value {
    let mut used = ENVELOPE;
    let mut keep = 0;
    for (shown, _) in &entries {
        let size = shown.to_string().len() + 1;
        if keep > 0 && used + size > RESPONSE_CAP {
            break;
        }
        used += size;
        keep += 1;
    }
    loop {
        let items: Vec<Value> = entries[..keep].iter().map(|e| e.0.clone()).collect();
        let result = assemble(items, cursor_after(keep));
        if keep <= 1 || result.to_string().len() <= RESPONSE_CAP {
            if keep == 1 && result.to_string().len() > RESPONSE_CAP {
                return assemble(vec![entries[0].1.clone()], cursor_after(1));
            }
            return result;
        }
        keep -= 1;
    }
}

/// Reads an agent card: one `agent: space` (or `agent = space`) per line, bullets and
/// `#` comment lines allowed. The key `default` (or `*`) names the space used when
/// no agent is given or the agent is not listed.
fn parse_card(text: &str) -> std::collections::HashMap<String, String> {
    let mut map = std::collections::HashMap::new();
    for line in text.lines() {
        let line = line.trim().trim_start_matches(['-', '*']).trim();
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        if let Some((key, value)) = line.split_once([':', '=']) {
            let key = key.trim().trim_matches('`').to_lowercase();
            let value = value.trim().trim_matches('`').trim().to_lowercase();
            if !key.is_empty() && !value.is_empty() {
                map.entry(key).or_insert(value);
            }
        }
    }
    map
}

/// The newest version of a note: follows `replaces` links forward.
fn latest<'a>(state: &'a State, account: &str, note: &'a Note) -> &'a Note {
    let mut current = note;
    for _ in 0..1000 {
        let next = state.notes.values().find(|candidate| {
            candidate.account == account
                && candidate.space == current.space
                && candidate.replaces.as_deref() == Some(current.id.as_str())
                && candidate.id != current.id
        });
        match next {
            Some(next) => current = next,
            None => break,
        }
    }
    current
}

/// A moved note has the same id in two spaces (the old copy is retracted). Take the live copy,
/// else the most recently changed one, so the answer does not depend on iteration order.
fn best_copy<'a>(copies: impl Iterator<Item = &'a Note>) -> Option<&'a Note> {
    copies.max_by_key(|n| (n.status != NoteStatus::Retracted, n.updated_at, n.last_seq))
}

fn resolve<'a>(state: &'a State, auth: &KeyAuth, wanted: &str) -> Result<&'a Note, Fail> {
    let visible = |note: &&Note| note.account == auth.account && auth.allows_space(&note.space);
    if let Some(alias) = wanted.strip_prefix('@') {
        let target = state
            .aliases
            .iter()
            .find(|(name, _)| name.eq_ignore_ascii_case(alias))
            .map(|(_, id)| id.clone());
        let Some(target) = target else {
            return fail("alias_not_found", wanted);
        };
        let note = best_copy(state.notes.values().filter(visible).filter(|note| note.id == target));
        return match note {
            Some(note) => Ok(latest(state, &auth.account, note)),
            None => fail("note_not_found", wanted),
        };
    }
    if let Some(note) = best_copy(state.notes.values().filter(visible).filter(|n| n.id == wanted)) {
        return Ok(note);
    }
    if wanted.len() >= 8 {
        let found: Vec<&Note> = state
            .notes
            .values()
            .filter(visible)
            .filter(|n| n.id.starts_with(wanted))
            .collect();
        let mut ids: Vec<&str> = found.iter().map(|n| n.id.as_str()).collect();
        ids.sort_unstable();
        ids.dedup();
        return match ids.len() {
            0 => fail("note_not_found", wanted),
            1 => Ok(best_copy(found.iter().copied()).unwrap_or(found[0])),
            _ => fail(
                "ambiguous_id",
                found.iter().take(5).map(|n| n.id.clone()).collect::<Vec<_>>().join(", "),
            ),
        };
    }
    fail("note_not_found", wanted)
}

fn payload_of(note: &Note) -> NotePayload {
    NotePayload {
        note_id: Some(note.id.clone()),
        title: note.title.clone(),
        body: note.body.clone(),
        tags: note.tags.clone(),
        links: note.links.clone(),
        source: note.source.clone(),
        pinned: note.pinned,
        replaces: note.replaces.clone(),
    }
}

fn event_for(account: &str, space: &str, kind: EventKind, at: i64, payload: &NotePayload) -> Result<NewEvent, Fail> {
    Ok(NewEvent {
        account: account.to_string(),
        space: space.to_string(),
        kind,
        at,
        actor: "mcp".to_string(),
        payload: serde_json::to_value(payload).map_err(|e| ("internal_error", e.to_string()))?,
    })
}

pub fn call(app: &App, auth: &KeyAuth, name: &str, args: &Value) -> Option<Result<Value, (&'static str, String)>> {
    if !knows(name) {
        return None;
    }
    Some(run(app, auth, name, args))
}

fn run(app: &App, auth: &KeyAuth, name: &str, args: &Value) -> Result<Value, Fail> {
    let mut store = app
        .memory(&auth.account)
        .ok_or(("store_unavailable", "magasin occupé".to_string()))?;
    let internal = |e: arcula_core::Error| ("internal_error", e.to_string());
    let state = store.state().map_err(internal)?;
    let account = auth.account.clone();
    let now = arcula_core::now();

    match name {
        "access" => {
            let grants: Vec<Value> = match &auth.spaces {
                Some(grants) => grants
                    .iter()
                    .map(|g| {
                        json!({
                            "space": g.name,
                            "write": g.write,
                            "mode": if g.write { "write" } else if g.deposit { "deposit" } else { "read" },
                        })
                    })
                    .collect(),
                None => vec![json!({ "space": "*", "write": true, "mode": "write" })],
            };
            let deposit_spaces: Vec<String> = auth
                .spaces
                .as_ref()
                .map(|grants| {
                    grants
                        .iter()
                        .filter(|g| g.deposit && !g.write)
                        .map(|g| g.name.clone())
                        .collect()
                })
                .unwrap_or_default();
            let read_only = match &auth.spaces {
                None => false,
                Some(grants) => !grants.iter().any(|g| g.write || g.deposit),
            };
            let mut access_result = json!({
                "account": account,
                "alias": account,
                "connection": auth.name,
                "read_only": read_only,
                "grants": grants,
                "deposit_spaces": deposit_spaces,
                "import": false,
                "visible_spaces": state.spaces.keys().filter(|(a, s)| a == &account && auth.allows_space(s)).count(),
                "file_storage": false,
                "scope": auth.scope,
                "spaces": auth.spaces,
                "expires_at": auth.expires_at,
                "version": env!("CARGO_PKG_VERSION"),
            });
            let rules_all = crate::rules::load(app, &account);
            access_result["regles_administration"] = crate::rules::overview(app, &account, |s| auth.allows_space(s) && !state.is_retired(&account, s));
            if !rules_all.is_empty() {
                crate::rules::attach_debt(app, &state, auth, None, &mut access_result);
            }
            Ok(access_result)
        },
        "start" => {
            const JOURNAL_NOTES: usize = 5;
            const MESSAGE_NOTES: usize = 20;
            const STANDING_NOTES: usize = 20;
            /// Characters of the todo and of each instruction kept when the answer is too large.
            const SHORT_TEXT: usize = 1_500;
            const RESPONSE_CAP: usize = 24_000;
            const STATE_DAYS: i64 = 30;

            let agent = match args.get("agent").and_then(Value::as_str) {
                Some(raw) => {
                    let name = raw.trim();
                    if name.is_empty() {
                        None
                    } else if name.contains('/') || name.len() > 64 {
                        return fail("invalid_argument", "agent : nom simple, sans barre oblique");
                    } else {
                        Some(name.to_lowercase())
                    }
                }
                None => None,
            };
            let visible: Vec<String> = state
                .spaces
                .keys()
                .filter(|(owner, space)| {
                    owner == &account && auth.allows_space(space) && !state.is_retired(&account, space)
                })
                .map(|(_, space)| space.clone())
                .collect();
            // The newest pinned card wins for an agent it lists.
            let mut cards: Vec<&Note> = state
                .notes
                .values()
                .filter(|n| n.account == account && visible.iter().any(|s| s == &n.space))
                .filter(|n| n.pinned && matches!(n.status, NoteStatus::Active | NoteStatus::Confirmed))
                .filter(|n| n.tags.iter().any(|t| t == "agents"))
                .collect();
            cards.sort_by(|a, b| b.created_at.cmp(&a.created_at).then(a.id.cmp(&b.id)));
            let cards = cards.into_iter().take(10).collect::<Vec<_>>();
            let mut card = std::collections::HashMap::new();
            for note in cards.iter().rev() {
                card.extend(parse_card(&note.body));
            }
            let usable = |name: &String| visible.contains(name);
            let space = agent
                .as_ref()
                .and_then(|agent| card.get(agent))
                .filter(|name| usable(name))
                .or_else(|| card.get("default").or_else(|| card.get("*")).filter(|name| usable(name)))
                .cloned()
                .or_else(|| {
                    visible
                        .iter()
                        .find(|name| auth.write_grant(name))
                        .or_else(|| visible.first())
                        .cloned()
                });
            let grants: Vec<Value> = match &auth.spaces {
                Some(grants) => grants
                    .iter()
                    .map(|grant| {
                        json!({
                            "space": grant.name,
                            "write": grant.write,
                            "mode": if grant.write { "write" } else if grant.deposit { "deposit" } else { "read" },
                        })
                    })
                    .collect(),
                None => vec![json!({ "space": "*", "write": true, "mode": "write" })],
            };
            let read_only = match &auth.spaces {
                None => false,
                Some(grants) => !grants.iter().any(|grant| grant.write || grant.deposit),
            };
            let rights = json!({
                "alias": account,
                "connection": auth.name,
                "read_only": read_only,
                "grants": grants,
                "visible_spaces": visible.len(),
            });
            let mut todo = Value::Null;
            let mut instructions = Vec::new();
            let mut journal = Vec::new();
            if let Some(space) = &space {
                if let Some(note) = state
                    .notes_in(&account, space)
                    .into_iter()
                    .filter(|n| n.pinned && n.tags.iter().any(|t| t == "todo"))
                    .filter(|n| matches!(n.status, NoteStatus::Active | NoteStatus::Confirmed))
                    .max_by_key(|n| n.created_at)
                {
                    todo = json!({ "id": note.id, "text": note.body });
                }
                let mut standing: Vec<&Note> = state
                    .notes_in(&account, space)
                    .into_iter()
                    .filter(|n| n.pinned && n.tags.iter().any(|t| t == "instructions"))
                    .filter(|n| matches!(n.status, NoteStatus::Active | NoteStatus::Confirmed))
                    .collect();
                standing.sort_by(|a, b| b.created_at.cmp(&a.created_at).then(a.id.cmp(&b.id)));
                for note in standing.into_iter().take(STANDING_NOTES) {
                    instructions.push(json!({
                        "id": note.id, "text": note.body, "author": null, "created_at": note.created_at,
                    }));
                }
                let mut entries: Vec<&Note> = state
                    .notes_in(&account, space)
                    .into_iter()
                    .filter(|n| n.tags.iter().any(|t| t == "journal"))
                    .filter(|n| matches!(n.status, NoteStatus::Active | NoteStatus::Confirmed))
                    .collect();
                entries.sort_by(|a, b| b.created_at.cmp(&a.created_at).then(a.id.cmp(&b.id)));
                for note in entries.into_iter().take(JOURNAL_NOTES) {
                    journal.push(fact(note));
                }
            }
            // Active state notes (tag etat) of the agent's space not written or confirmed for a
            // while: the agent should check them against reality (review, confirm, supersede).
            let state_review = match &space {
                Some(space) => {
                    let before = now - STATE_DAYS * 86_400;
                    let count = state
                        .notes_in(&account, space)
                        .into_iter()
                        .filter(|n| matches!(n.status, NoteStatus::Active | NoteStatus::Confirmed))
                        .filter(|n| n.tags.iter().any(|t| t == "etat") && n.updated_at < before)
                        .count();
                    json!({ "count": count, "days": STATE_DAYS })
                }
                None => Value::Null,
            };
            let mut for_agent = Vec::new();
            if let Some(agent) = &agent {
                let tag = format!("pour/{agent}");
                let mut found: Vec<&Note> = state
                    .notes
                    .values()
                    .filter(|n| n.account == account && visible.iter().any(|s| s == &n.space))
                    .filter(|n| n.tags.iter().any(|t| t == &tag))
                    .filter(|n| matches!(n.status, NoteStatus::Active | NoteStatus::Confirmed))
                    .collect();
                found.sort_by(|a, b| b.created_at.cmp(&a.created_at).then(a.id.cmp(&b.id)));
                for note in found.into_iter().take(MESSAGE_NOTES) {
                    for_agent.push(fact(note));
                }
            }
            let build =
                |todo: &Value, instructions: &[Value], journal: &[Value], for_agent: &[Value]| {
                    json!({
                        "agent": agent,
                        "space": space,
                        "rights": rights,
                        "todo": todo,
                        "instructions": instructions,
                        "journal": journal,
                        "for_agent": for_agent,
                        "state_review": state_review,
                    })
                };
            let mut result = build(&todo, &instructions, &journal, &for_agent);
            if result.to_string().len() > RESPONSE_CAP {
                // Keep every item but cut the long texts of the standing notes.
                let cut = |note: &Value| {
                    let (head, truncated) = excerpt(note["text"].as_str().unwrap_or(""), SHORT_TEXT);
                    let mut short = json!({ "id": note["id"], "excerpt": head, "truncated": truncated });
                    for field in ["author", "created_at"] {
                        if !note[field].is_null() {
                            short[field] = note[field].clone();
                        }
                    }
                    short
                };
                let short_todo = if todo.is_null() {
                    Value::Null
                } else {
                    cut(&todo)
                };
                let short: Vec<Value> = instructions.iter().map(cut).collect();
                result = build(&short_todo, &short, &journal, &for_agent);
                let mut journal = journal;
                let mut for_agent = for_agent;
                while result.to_string().len() > RESPONSE_CAP
                    && !(journal.is_empty() && for_agent.is_empty())
                {
                    if for_agent.len() >= journal.len() {
                        for_agent.pop();
                    } else {
                        journal.pop();
                    }
                    result = build(&short_todo, &short, &journal, &for_agent);
                }
            }
            let rules_all = crate::rules::load(app, &account);
            result["regles_administration"] = crate::rules::overview(app, &account, |s| auth.allows_space(s) && !state.is_retired(&account, s));
            if !rules_all.is_empty() {
                crate::rules::attach_debt(app, &state, auth, None, &mut result);
            }
            Ok(result)
        },
        "spaces" => {
            let parent = args.get("parent").and_then(Value::as_str);
            let short = args.get("short").and_then(Value::as_bool).unwrap_or(false);
            let only_writable = args.get("writable").and_then(Value::as_bool).unwrap_or(false);
            let scope = json!([parent, only_writable, short]);
            let offset = match args.get("cursor").and_then(Value::as_str) {
                Some(cursor) => cursor_read(cursor, &scope)
                    .ok_or_else(|| ("invalid_argument", "curseur invalide ou d'une autre recherche".to_string()))?,
                None => 0,
            };
            let paged = args.get("cursor").and_then(Value::as_str).is_some();
            let mut entries: Vec<(Value, Value)> = Vec::new();
            for ((owner, space), info) in &state.spaces {
                if owner != &account || !auth.allows_space(space) {
                    continue;
                }
                if state.is_retired(&account, space) {
                    continue;
                }
                if parent.is_some() && info.parent.as_deref() != parent {
                    continue;
                }
                let writable = auth.write_grant(space);
                if only_writable && !writable {
                    continue;
                }
                let value = if short {
                    json!({ "name": space, "label": info.label, "parent": info.parent })
                } else {
                    let notes: Vec<&Note> = state
                        .notes_in(&account, space)
                        .into_iter()
                        .filter(|n| matches!(n.status, NoteStatus::Active | NoteStatus::Confirmed))
                        .collect();
                    let pinned = notes.iter().filter(|n| n.pinned).count();
                    let todo = notes
                        .iter()
                        .filter(|n| n.pinned && n.tags.iter().any(|t| t == "todo"))
                        .map(|n| n.id.clone())
                        .next();
                    let bases = state.live_bases(&account).filter(|b| b.space == *space).count();
                    json!({
                        "name": space, "label": info.label, "parent": info.parent,
                        "notes": notes.len(), "files": 0, "bases": bases, "pinned": pinned, "todo": todo, "writable": writable
                    })
                };
                entries.push((value.clone(), shrink(&value)));
            }
            let total = entries.len();
            let assemble = |items: Vec<Value>, next: Option<String>| -> Value {
                if paged || next.is_some() {
                    json!({ "items": items, "next_cursor": next })
                } else {
                    Value::Array(items)
                }
            };
            Ok(paginate_entries(entries, &|kept| {
                (offset + kept < total).then(|| cursor_make(&scope, offset + kept))
            }, &assemble))
        }
        "tags" => {
            let wanted = args.get("space").and_then(Value::as_str).filter(|s| !s.trim().is_empty());
            if let Some(space) = wanted {
                require_space(auth, space)?;
                require_known_space(&state, &account, space)?;
            }
            let mut counts: std::collections::BTreeMap<&str, usize> = std::collections::BTreeMap::new();
            for note in state.notes.values() {
                if note.account != account
                    || !matches!(note.status, NoteStatus::Active | NoteStatus::Confirmed)
                    || !auth.allows_space(&note.space)
                    || wanted.is_some_and(|space| note.space != space)
                {
                    continue;
                }
                for tag in &note.tags {
                    *counts.entry(tag.as_str()).or_default() += 1;
                }
            }
            let query = args.get("query").and_then(Value::as_str).map(crate::dedup::fold).unwrap_or_default();
            let limit = args.get("limit").and_then(Value::as_u64).unwrap_or(TAGS_DEFAULT_LIMIT).clamp(1, TAGS_MAX_LIMIT) as usize;
            let mut ordered: Vec<(&str, usize)> = counts
                .into_iter()
                .filter(|(tag, _)| query.is_empty() || crate::dedup::fold(tag).contains(&query))
                .collect();
            ordered.sort_by(|a, b| b.1.cmp(&a.1).then_with(|| a.0.cmp(b.0)));
            let total = ordered.len();
            ordered.truncate(limit);
            let registry = crate::dedup::Registry::load(app, &account);
            Ok(json!({
                "space": wanted,
                "query": if query.is_empty() { Value::Null } else { json!(query) },
                "total": total,
                "returned": ordered.len(),
                "limit": limit,
                "max_limit": TAGS_MAX_LIMIT,
                "truncated": total > ordered.len(),
                "tags": ordered.iter().map(|(tag, count)| json!({ "tag": tag, "count": count })).collect::<Vec<_>>(),
                "aliases": registry.aliases(),
            }))
        }
        "list" | "recall" => {
            let space = args.get("space").and_then(Value::as_str);
            if let Some(space) = space {
                require_space(auth, space)?;
            }
            let subtree = space.map(|space| state.subtree(&account, space));
            let want_status = args.get("status").and_then(Value::as_str).unwrap_or("active");
            let pinned = args.get("pinned").and_then(Value::as_bool);
            let since = args.get("since").and_then(Value::as_i64);
            let until = args.get("until").and_then(Value::as_i64);
            let tags_any = match args.get("tags_mode").and_then(Value::as_str) {
                None | Some("all") => false,
                Some("any") => true,
                Some(_) => return fail("invalid_argument", "tags_mode must be \"all\" or \"any\"".to_string()),
            };
            let tags = tags_arg(args, "tags").unwrap_or_default();
            let full = args.get("full").and_then(Value::as_bool).unwrap_or(false);
            let limit = args.get("limit").and_then(Value::as_u64).unwrap_or(if name == "list" { 200 } else { 50 }).clamp(1, 200) as usize;
            let query = args
                .get("query")
                .and_then(Value::as_str)
                .unwrap_or("")
                .to_string();
            let words: Vec<String> = query
                .to_lowercase()
                .split_whitespace()
                .map(str::to_string)
                .collect();
            let scope = json!([query, space, tags, since, pinned, limit, until, tags_any]);
            let offset = match args.get("cursor").and_then(Value::as_str) {
                Some(cursor) => cursor_read(cursor, &scope)
                    .ok_or_else(|| ("invalid_argument", "curseur invalide ou d'une autre recherche".to_string()))?,
                None => 0,
            };
            let paged = args.get("cursor").and_then(Value::as_str).is_some();
            let mut found: Vec<&Note> = state
                .notes
                .values()
                .filter(|n| n.account == account && auth.allows_space(&n.space))
                .filter(|n| match &subtree {
                    Some(spaces) => spaces.contains(&n.space) && (Some(n.space.as_str()) == space || !state.is_retired(&account, &n.space)),
                    None => !state.is_retired(&account, &n.space),
                })
                .filter(|n| status_name(n.status) == want_status)
                .filter(|n| pinned.is_none_or(|p| n.pinned == p))
                .filter(|n| since.is_none_or(|s| n.created_at >= s || n.updated_at >= s))
                .filter(|n| until.is_none_or(|u| n.created_at <= u))
                .filter(|n| {
                    tags.is_empty()
                        || if tags_any { tags.iter().any(|t| n.tags.contains(t)) } else { tags.iter().all(|t| n.tags.contains(t)) }
                })
                .filter(|n| {
                    words.is_empty() || {
                        let hay = format!("{} {} {} {}", n.title, n.body, n.tags.join(" "), n.space).to_lowercase();
                        words.iter().all(|w| hay.contains(w))
                    }
                })
                .collect();
            if name == "recall" {
                // An exact title can be the intended note even when a long journal repeats
                // the search terms. For all other matches, keep the existing relevance order.
                let relevance = |note: &&Note| {
                    if words.is_empty() {
                        return (false, 0);
                    }
                    let exact_title = note.title
                        .to_lowercase()
                        .split_whitespace()
                        .eq(words.iter().map(String::as_str));
                    let hay =
                        format!("{} {} {} {}", note.title, note.body, note.tags.join(" "), note.space)
                            .to_lowercase();
                    let occurrences: usize = words.iter().map(|w| hay.matches(w).count()).sum();
                    (exact_title, occurrences)
                };
                let mut scored: Vec<_> = found.iter().map(|n| (relevance(n), *n)).collect();
                scored.sort_by(|a, b| {
                    b.0.cmp(&a.0)
                        .then(b.1.pinned.cmp(&a.1.pinned))
                        .then(b.1.updated_at.cmp(&a.1.updated_at))
                });
                found = scored.into_iter().map(|(_, n)| n).collect();
            } else if pinned == Some(true) {
                found.sort_by(|a, b| b.updated_at.cmp(&a.updated_at));
            } else {
                found.sort_by(|a, b| b.created_at.cmp(&a.created_at).then(a.id.cmp(&b.id)));
            }
            // A note is "newer" when an active version replaces it (anywhere in the account).
            let mut newer: std::collections::HashMap<&str, &str> = std::collections::HashMap::new();
            for n in state.notes.values() {
                if n.account == account
                    && (n.status == NoteStatus::Active || n.status == NoteStatus::Confirmed)
                    && n.replaces.is_some()
                {
                    newer.insert(n.replaces.as_deref().unwrap(), n.id.as_str());
                }
            }
            let total = found.len();
            let page: Vec<&Note> = found.iter().skip(offset).take(limit).copied().collect();
            let compact = !full && page.len() > COMPACT_ABOVE;
            let entries: Vec<(Value, Value)> = page
                .iter()
                .map(|n| {
                    let newer_id = newer.get(n.id.as_str()).copied();
                    if name == "recall" {
                        let shown = json!({
                            "fact": annotated(n, compact, now, newer_id),
                            "snippet": snippet_of(&n.body, &words),
                        });
                        let fallback = json!({
                            "fact": fact_compact(n, now),
                            "snippet": snippet_of(&n.body, &words),
                        });
                        (shown, fallback)
                    } else {
                        let fallback = fact_compact(n, now);
                        let shown = if compact { fallback.clone() } else { annotated(n, false, now, newer_id) };
                        (shown, fallback)
                    }
                })
                .collect();
            let assemble = |items: Vec<Value>, next: Option<String>| -> Value {
                if name == "recall" {
                    if paged || next.is_some() {
                        json!({ "items": items, "next_cursor": next })
                    } else {
                        Value::Array(items)
                    }
                } else {
                    json!({ "items": items, "next_cursor": next })
                }
            };
            let mut out = paginate_entries(entries, &|kept| {
                (offset + kept < total).then(|| cursor_make(&scope, offset + kept))
            }, &assemble);
            if name == "recall" {
                let mut probe = json!({});
                crate::rules::attach_debt(app, &state, auth, args.get("space").and_then(Value::as_str), &mut probe);
                if probe.get("write_debt").is_some() {
                    // A debt turns the bare list into the paged form, which has room for it.
                    if out.is_array() {
                        out = json!({ "items": out, "next_cursor": null });
                    }
                    out["write_debt"] = probe["write_debt"].clone();
                }
            }
            Ok(out)
        }
        "read" => {
            let note = resolve(&state, auth, str_arg(args, "id")?)?;
            let aliases: Vec<&String> =
                state.aliases.iter().filter(|(_, id)| *id == &note.id).map(|(n, _)| n).collect();
            let newer_id = state
                .notes
                .values()
                .find(|n| {
                    n.account == account
                        && n.space == note.space
                        && (n.status == NoteStatus::Active || n.status == NoteStatus::Confirmed)
                        && n.replaces.as_deref() == Some(note.id.as_str())
                })
                .map(|n| n.id.as_str());
            let mut value = annotated(note, false, now, newer_id);
            if note.status == NoteStatus::Replaced {
                if let Some(current) = newer_id {
                    value["current_id"] = json!(current);
                }
            }
            if !aliases.is_empty() {
                value["aliases"] = json!(aliases);
            }
            Ok(value)
        }
        "remember" | "remember_many" => {
            let space = str_arg(args, "space")?.to_string();
            require_write_space(auth, &space)?;
            require_known_space(&state, &account, &space)?;
            let allow = args.get("allow_personal").and_then(Value::as_bool).unwrap_or(false);
            let items: Vec<Value> = if name == "remember" {
                vec![args.clone()]
            } else {
                args.get("notes").and_then(Value::as_array).cloned().unwrap_or_default()
            };
            if items.is_empty() {
                return fail("invalid_argument", "aucune note");
            }
            let mut batch = Vec::new();
            let mut results = Vec::new();
            let registry = crate::dedup::Registry::load(app, &account);
            let rules_cfg = crate::rules::load(app, &account);
            let mut tag_book = crate::dedup::TagBook::build(&state, &account, &registry);
            let general_rules = crate::rules::load_general(app, &account);
            let mut forced_log: Vec<(String, &str)> = Vec::new();
            let call_force = args.get("force").and_then(Value::as_bool).unwrap_or(false);
            // A key that only deposits cannot read the space: it gets no hint about what is in it.
            let mut index = auth.allows_space(&space).then(|| crate::dedup::SpaceIndex::build(&state, &account, &space));
            for item in &items {
                let text = str_arg(item, "text")?.to_string();
                let (tags, tags_normalized) = registry.normalize(&tags_arg(item, "tags").unwrap_or_default());
                let at = item.get("at").and_then(Value::as_i64).unwrap_or(now);
                let origin = item.get("origin").and_then(Value::as_array).and_then(|o| {
                    Some(format!("mcp origin {}:{}", o.first()?.as_str()?, o.get(1)?.as_str()?))
                });
                if let Some(origin) = &origin {
                    let replayed = state
                        .notes
                        .values()
                        .find(|n| n.account == account && n.space == space && n.source.as_deref() == Some(origin));
                    if let Some(existing) = replayed {
                        let fact = if auth.allows_space(&space) {
                            fact(existing)
                        } else {
                            json!({ "id": existing.id })
                        };
                        results.push(json!({ "fact": fact, "outcome": "replayed" }));
                        continue;
                    }
                }
                let force = item.get("force").and_then(Value::as_bool).unwrap_or(call_force);
                let mut similar: Vec<(String, f64, &str)> = Vec::new();
                let mut forced_what: Option<&str> = None;
                if let Some(index) = index.as_ref() {
                    let dup = index.duplicate(&title_of(&text), &text).map(str::to_string);
                    let close = index.similar(&title_of(&text), &text, &tags);
                    if force && (dup.is_some() || !close.is_empty()) {
                        // force true is allowed only by the general rule, and every use is traced in the rules history.
                        if general_rules.force == "forbidden" {
                            results.push(json!({
                                "fact": { "id": dup.clone().or_else(|| close.first().map(|c| c.0.clone())).unwrap_or_default(), "space": space },
                                "outcome": "refused",
                                "code": "force_not_allowed",
                                "message": "Not written: the general rules (Règles d'administration) forbid force true. To write anyway, change the rule first, visibly, with a reason: regles_modifier (without space, force traced), then write. Otherwise supersede the existing note.",
                            }));
                            continue;
                        }
                        forced_what = Some(if dup.is_some() { "duplicate" } else { "similar" });
                    } else if let Some(existing) = dup {
                        results.push(json!({
                            "fact": { "id": existing, "space": space },
                            "outcome": "duplicate",
                            "existing_id": existing,
                            "skipped": [{ "id": existing, "reason": "identical" }],
                            "message": "Not written: an identical note already exists in this space (existing_id). Read it, or supersede it. force true bypasses this only if the general rules allow it, and the use is traced.",
                        }));
                        continue;
                    } else if !close.is_empty() && crate::rules::effective_similar(&general_rules, rules_cfg.get(&space)) == "refuse" {
                        results.push(json!({
                            "fact": { "id": close[0].0, "space": space },
                            "outcome": "refused",
                            "code": "similar_refused",
                            "matches": close.iter().map(|(id, score, reason)| json!({ "id": id, "score": score, "reason": reason })).collect::<Vec<_>>(),
                            "advice": "supersede the closest note with the new text, or change the rule visibly (regles_modifier, with a reason) before writing",
                            "message": "Not written: a close note exists and the rules in force refuse similar notes (matches, with scores). If this restates one of them, call supersede on that id.",
                        }));
                        continue;
                    } else {
                        similar = close;
                    }
                }
                let mut spaces = vec![space.clone()];
                if let Some(extra) = item.get("also_in").and_then(Value::as_array) {
                    for other in extra.iter().filter_map(Value::as_str) {
                        require_write_space(auth, other)?;
                        require_known_space(&state, &account, other)?;
                        spaces.push(other.to_string());
                    }
                }
                let allow = item.get("allow_personal").and_then(Value::as_bool).unwrap_or(allow);
                let mut warnings = guard_text(
                    app,
                    &state,
                    auth,
                    &spaces.iter().map(String::as_str).collect::<Vec<_>>(),
                    &text,
                    allow,
                )?;
                if auth.allows_space(&space) {
                    warnings.extend(tag_book.check(&tags));
                }
                let id = new_id();
                if let Some(what) = forced_what {
                    forced_log.push((id.clone(), what));
                }
                // Write rules of the space: the row of the note is written in the same batch, or the call fails.
                let specs = crate::rules::specs_of(item);
                let mut consumed = vec![false; specs.len()];
                let space_rules = if auth.allows_space(&space) { rules_cfg.get(&space) } else { None };
                let row_plan = crate::rules::plan(
                    &state,
                    auth,
                    &space,
                    space_rules,
                    &tags,
                    &specs,
                    &mut consumed,
                    true,
                    &id,
                    crate::rules::note_origin_of(origin.as_deref()),
                    at,
                    now,
                )?;
                warnings.extend(row_plan.warnings.clone());
                let mut links: Vec<Value> = vec![json!({ "space": space, "id": id })];
                for target in &spaces {
                    let note_id = if target == &space { id.clone() } else { new_id() };
                    if target != &space {
                        links.push(json!({ "space": target, "id": note_id }));
                    }
                    let payload = NotePayload {
                        note_id: Some(note_id),
                        title: title_of(&text),
                        body: text.clone(),
                        tags: tags.clone(),
                        links: Vec::new(),
                        source: Some(origin.clone().unwrap_or_else(|| "mcp".to_string())),
                        pinned: false,
                        replaces: None,
                    };
                    batch.push(event_for(&account, target, EventKind::NoteCreated, at, &payload)?);
                }
                batch.extend(row_plan.events);
                if let Some(index) = index.as_mut() {
                    index.add(&id, &title_of(&text), &text, &tags);
                }
                let mut result = json!({ "fact": { "id": id, "space": space }, "outcome": "created" });
                if let Some(what) = forced_what {
                    result["forced"] = json!(what);
                }
                if !tags_normalized.is_empty() {
                    result["tags_normalized"] = json!(tags_normalized);
                }
                if !similar.is_empty() {
                    result["outcome"] = json!("similar");
                    result["similar"] = json!(similar.iter().map(|(id, _, _)| id).collect::<Vec<_>>());
                    result["matches"] = json!(similar
                        .iter()
                        .map(|(id, score, reason)| json!({ "id": id, "score": score, "reason": reason }))
                        .collect::<Vec<_>>());
                    result["advice"] = json!("use supersede to update the existing note instead of keeping both");
                    result["message"] = json!("The note was written, but close notes exist (matches, with scores). If it restates one of them, call supersede on that id and retire the new note; otherwise ignore this.");
                }
                if links.len() > 1 {
                    result["links"] = json!(links);
                }
                if !row_plan.rows.is_empty() {
                    result["rows"] = json!(row_plan.rows);
                }
                if !warnings.is_empty() {
                    result["warnings"] = json!(warnings);
                }
                results.push(result);
            }
            store.append_batch(batch).map_err(internal)?;
            for (note_id, what) in &forced_log {
                crate::rules::record_force(app, auth, &space, note_id, what);
            }
            let fresh = store.state().map_err(internal)?;
            let readable = auth.allows_space(&space);
            for result in results.iter_mut() {
                let id = result["fact"]["id"].as_str().unwrap_or_default().to_string();
                if readable {
                    if let Some(note) = fresh.note(&account, &space, &id) {
                        result["fact"] = fact(note);
                    }
                } else {
                    // A deposit shows nothing of the space: the id and the outcome only.
                    result["fact"] = json!({ "id": id });
                }
            }
            if name == "remember" {
                Ok(results.remove(0))
            } else {
                Ok(Value::Array(results))
            }
        }
        "supersede" => {
            let old = resolve(&state, auth, str_arg(args, "id")?)?;
            require_write_space(auth, &old.space)?;
            if let Some(expected) = args.get("expected_version").and_then(Value::as_u64) {
                // Optimistic lock: the caller names the version it read. A newer version is an answer, not an error.
                let mut head = old;
                let mut seen = BTreeSet::new();
                while seen.insert(head.id.clone()) {
                    match state.notes.values().find(|n| {
                        n.account == account && n.replaces.as_deref() == Some(head.id.as_str()) && n.status != NoteStatus::Retracted
                    }) {
                        Some(next) => head = next,
                        None => break,
                    }
                }
                let replaced = head.id != old.id;
                if replaced || old.version as u64 != expected {
                    return Ok(json!({
                        "outcome": "conflict",
                        "reason": if replaced { "replaced" } else { "modified" },
                        "expected_version": expected,
                        "current": fact(head),
                        "message": "Nothing was written: the note changed since you read it. Read current (its text and version), merge your change into it, then call supersede again on current.fact id with expected_version set to current.version.",
                    }));
                }
            }
            if old.status != NoteStatus::Active && old.status != NoteStatus::Confirmed {
                return fail("note_not_active", old.id.clone());
            }
            if has_live_successor(&state, &account, &old.id) {
                return fail("note_replaced", old.id.clone());
            }
            let text = str_arg(args, "text")?.to_string();
            let allow = args.get("allow_personal").and_then(Value::as_bool).unwrap_or(false);
            let mut warnings = guard_text(app, &state, auth, &[old.space.as_str()], &text, allow)?;
            let registry = crate::dedup::Registry::load(app, &account);
            let (new_tags, tags_normalized) = match tags_arg(args, "tags") {
                Some(given) => registry.normalize(&given),
                None => (old.tags.clone(), Vec::new()),
            };
            if tags_arg(args, "tags").is_some() {
                warnings.extend(crate::dedup::TagBook::build(&state, &account, &registry).check(&new_tags));
            }
            let payload = NotePayload {
                note_id: Some(new_id()),
                title: title_of(&text),
                body: text,
                tags: new_tags,
                links: old.links.clone(),
                source: Some("mcp".to_string()),
                pinned: old.pinned,
                replaces: Some(old.id.clone()),
            };
            let (space, old_id, new_note_id) =
                (old.space.clone(), old.id.clone(), payload.note_id.clone().unwrap_or_default());
            // The pre-checks above ran on a snapshot; the write re-checks under
            // the write lock, so a concurrent supersede cannot fork the chain.
            store
                .supersede_note(&account, &space, &old_id, "mcp", now, &payload)
                .map_err(|e| match e {
                    arcula_core::Error::Supersede(SupersedeConflict::NotActive) => {
                        ("note_not_active", old_id.clone())
                    }
                    arcula_core::Error::Supersede(SupersedeConflict::Replaced) => {
                        ("note_replaced", old_id.clone())
                    }
                    other => internal(other),
                })?;
            let fresh = store.state().map_err(internal)?;
            // The pin follows the new version.
            if let Some(previous) = fresh.note(&account, &space, &old_id) {
                if previous.pinned {
                    let mut unpinned = payload_of(previous);
                    unpinned.pinned = false;
                    store
                        .append_batch(vec![event_for(&account, &space, EventKind::NoteUpdated, now, &unpinned)?])
                        .map_err(internal)?;
                }
            }
            let fresh = store.state().map_err(internal)?;
            let note = fresh.note(&account, &space, &new_note_id).ok_or(("internal_error", "note absente".to_string()))?;
            let mut result = json!({ "fact": fact(note), "replaces": old_id, "outcome": "superseded" });
            if !tags_normalized.is_empty() {
                result["tags_normalized"] = json!(tags_normalized);
            }
            if !warnings.is_empty() {
                result["warnings"] = json!(warnings);
            }
            Ok(result)
        }
        "retire" | "restore" | "pin" | "tags_set" | "confirm" => {
            let note = resolve(&state, auth, str_arg(args, "id")?)?;
            require_write_space(auth, &note.space)?;
            let (space, id) = (note.space.clone(), note.id.clone());
            let mut payload = payload_of(note);
            let mut tags_normalized: Vec<Value> = Vec::new();
            let mut tag_warnings: Vec<Value> = Vec::new();
            // The pre-checks below run on a snapshot; the write re-checks under
            // the write lock, so a concurrent retract cannot turn the edit into
            // a reanimation of a retracted note (a fork in the chain).
            let map_update = |e: arcula_core::Error| match e {
                arcula_core::Error::Update(UpdateConflict::NotFound) => ("note_not_found", id.clone()),
                arcula_core::Error::Update(UpdateConflict::NotLive) => ("note_not_active", id.clone()),
                arcula_core::Error::Update(UpdateConflict::Replaced) => ("note_replaced", id.clone()),
                other => internal(other),
            };
            match name {
                "retire" => {
                    if note.status == NoteStatus::Retracted {
                        return Ok(json!({ "fact": fact(note), "outcome": "unchanged" }));
                    }
                    payload = NotePayload { note_id: Some(id.clone()), ..Default::default() };
                    store.append_batch(vec![event_for(&account, &space, EventKind::NoteRetracted, now, &payload)?]).map_err(internal)?;
                }
                "restore" => {
                    if note.status != NoteStatus::Retracted {
                        return fail("note_not_retired", id);
                    }
                    // A note that already has a live successor stays in its history: bringing it
                    // back would let a second version replace it (a fork in the chain).
                    if has_live_successor(&state, &account, &id) {
                        return fail("note_replaced", id);
                    }
                    // Same for a version whose predecessor already has another live version.
                    if let Some(previous) = note.replaces.as_deref() {
                        if state.notes.values().any(|n| {
                            n.account == account && n.id != id && n.replaces.as_deref() == Some(previous) && n.status != NoteStatus::Retracted
                        }) {
                            return fail("note_replaced", id);
                        }
                    }
                    store
                        .restore_note(&account, &space, &id, "mcp", now, &payload)
                        .map_err(|e| match e {
                            arcula_core::Error::Restore(RestoreConflict::NotRetracted) => {
                                ("note_not_retired", id.clone())
                            }
                            arcula_core::Error::Restore(RestoreConflict::Replaced) => {
                                ("note_replaced", id.clone())
                            }
                            other => internal(other),
                        })?;
                }
                "pin" => {
                    if note.status != NoteStatus::Active && note.status != NoteStatus::Confirmed {
                        return fail("note_not_active", id);
                    }
                    payload.pinned = args.get("pinned").and_then(Value::as_bool).unwrap_or(true);
                    store
                        .update_note_checked(&account, &space, &id, "mcp", now, EventKind::NoteUpdated, &payload, true)
                        .map_err(map_update)?;
                }
                "tags_set" => {
                    // Rewriting a replaced note would bring it back as the current version.
                    if has_live_successor(&state, &account, &id) {
                        return fail("note_replaced", id);
                    }
                    // A retracted note is out of circulation: editing it would reanimate it.
                    if note.status == NoteStatus::Retracted {
                        return fail("note_not_active", id);
                    }
                    let given = tags_arg(args, "tags").ok_or(("invalid_argument", "tags manquant".to_string()))?;
                    let registry = crate::dedup::Registry::load(app, &account);
                    let (normalized, changes) = registry.normalize(&given);
                    tag_warnings = crate::dedup::TagBook::build(&state, &account, &registry).check(&normalized);
                    tags_normalized = changes;
                    payload.tags = normalized;
                    store
                        .update_note_checked(&account, &space, &id, "mcp", now, EventKind::NoteUpdated, &payload, false)
                        .map_err(map_update)?;
                }
                _ => {
                    if !note.tags.iter().any(|t| t == "etat") {
                        return fail("not_a_state_note", id);
                    }
                    if note.status != NoteStatus::Active && note.status != NoteStatus::Confirmed {
                        return fail("note_not_active", id);
                    }
                    payload = NotePayload { note_id: Some(id.clone()), ..Default::default() };
                    store
                        .update_note_checked(&account, &space, &id, "mcp", now, EventKind::NoteConfirmed, &payload, true)
                        .map_err(map_update)?;
                }
            }
            let fresh = store.state().map_err(internal)?;
            let note = fresh.note(&account, &space, &id).ok_or(("internal_error", "note absente".to_string()))?;
            let mut result = json!({ "fact": fact(note), "outcome": "ok" });
            if !tags_normalized.is_empty() {
                result["tags_normalized"] = json!(tags_normalized);
            }
            if !tag_warnings.is_empty() {
                result["warnings"] = json!(tag_warnings);
            }
            Ok(result)
        }
        "move" => {
            let target = str_arg(args, "to_space")?.to_string();
            require_write_space(auth, &target)?;
            require_known_space(&state, &account, &target)?;
            if state.is_retired(&account, &target) {
                return fail("space_retired", format!("l'espace « {target} » est retiré"));
            }
            let ids: Vec<String> = tags_arg(args, "ids").unwrap_or_default();
            if ids.is_empty() {
                return fail("invalid_argument", "ids manquant");
            }
            let allow = args.get("allow_personal").and_then(Value::as_bool).unwrap_or(false);
            // The guard protects the place the text lands in. Moving a note out of a guarded
            // space is the cleanup itself, so only the target is checked.
            let mut to_move: Vec<(&Note, Vec<Value>)> = Vec::new();
            for wanted in &ids {
                let note = resolve(&state, auth, wanted)?;
                if note.space == target {
                    continue;
                }
                require_write_space(auth, &note.space)?;
                let warnings = guard_text(app, &state, auth, &[target.as_str()], &note.body, allow)?;
                to_move.push((note, warnings));
            }
            let mut batch = Vec::new();
            let mut moved = Vec::new();
            let mut warned = Vec::new();
            for (note, warnings) in &to_move {
                // The same identifier is created in the target space with its versions, then
                // retracted where it was.
                for version in &note.history {
                    let mut payload = payload_of(note);
                    payload.title = version.title.clone();
                    payload.body = version.body.clone();
                    payload.tags = version.tags.clone();
                    batch.push(event_for(&account, &target, EventKind::NoteUpdated, version.at, &payload)?);
                }
                let mut payload = payload_of(note);
                payload.pinned = note.pinned;
                let kind = if note.history.is_empty() { EventKind::NoteCreated } else { EventKind::NoteUpdated };
                batch.push(event_for(&account, &target, kind, note.updated_at, &payload)?);
                batch.push(event_for(
                    &account,
                    &note.space,
                    EventKind::NoteRetracted,
                    now,
                    &NotePayload { note_id: Some(note.id.clone()), ..Default::default() },
                )?);
                moved.push(note.id.clone());
                if !warnings.is_empty() {
                    warned.push(json!({ "id": note.id, "warnings": warnings }));
                }
            }
            store.append_batch(batch).map_err(internal)?;
            if warned.is_empty() {
                Ok(json!({ "moved": moved, "to_space": target }))
            } else {
                Ok(json!({ "moved": moved, "to_space": target, "warnings": warned }))
            }
        }
        "history" => {
            let note = resolve(&state, auth, str_arg(args, "id")?)?;
            let mut versions: Vec<Value> = Vec::new();
            // Earlier notes replaced by this one, oldest first.
            let mut chain = Vec::new();
            let mut cursor = note.replaces.clone();
            let mut seen = BTreeSet::new();
            while let Some(previous) = cursor {
                if !seen.insert(previous.clone()) {
                    break;
                }
                match state.note(&account, &note.space, &previous) {
                    Some(older) => {
                        chain.push(older);
                        cursor = older.replaces.clone();
                    }
                    None => break,
                }
            }
            chain.reverse();
            for older in chain {
                versions.push(fact(older));
            }
            for version in &note.history {
                versions.push(json!({
                    "id": note.id, "space": note.space, "text": version.body, "tags": version.tags,
                    "version": version.version, "at": version.at, "in_place": true,
                }));
            }
            versions.push(fact(note));
            Ok(json!({ "id": note.id, "versions": versions }))
        }
        "review" => {
            let days = args.get("days").and_then(Value::as_i64).unwrap_or(30).clamp(1, 3650);
            let space = args.get("space").and_then(Value::as_str);
            if let Some(space) = space {
                require_space(auth, space)?;
            }
            let limit = now - days * 86_400;
            let mut stale: Vec<&Note> = state
                .notes
                .values()
                .filter(|n| n.account == account && auth.allows_space(&n.space))
                .filter(|n| space.is_none_or(|s| n.space == s))
                .filter(|n| matches!(n.status, NoteStatus::Active | NoteStatus::Confirmed))
                .filter(|n| n.tags.iter().any(|t| t == "etat") && n.updated_at < limit)
                .collect();
            stale.sort_by_key(|n| n.updated_at);
            Ok(json!({ "count": stale.len(), "days": days, "items": stale.iter().map(|n| fact(n)).collect::<Vec<_>>() }))
        }
        "space_create" | "space_move" => {
            let space = str_arg(args, "name")?.to_string();
            require_space(auth, &space)?;
            if !space.chars().all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '-') {
                return fail("invalid_argument", "nom : minuscules, chiffres et tirets");
            }
            let existing = state.spaces.get(&(account.clone(), space.clone()));
            if name == "space_move" && existing.is_none() {
                return fail("space_not_found", space);
            }
            let label = match args.get("label").and_then(Value::as_str) {
                Some(label) => Some(label.to_string()),
                None => existing.and_then(|s| s.label.clone()),
            };
            let parent = if args.get("parent").is_some() {
                args.get("parent").and_then(Value::as_str).map(str::to_string)
            } else {
                existing.and_then(|s| s.parent.clone())
            };
            if let Some(parent) = &parent {
                if !state.spaces.contains_key(&(account.clone(), parent.clone())) {
                    return fail("space_not_found", parent.clone());
                }
            }
            let event = NewEvent {
                account: account.clone(),
                space: space.clone(),
                kind: EventKind::SpaceLabeled,
                at: now,
                actor: "mcp".to_string(),
                payload: json!({ "label": label, "parent": parent }),
            };
            store.append_batch(vec![event]).map_err(internal)?;
            Ok(json!({ "name": space, "label": label, "parent": parent }))
        }
        "space_retire" => {
            let space = str_arg(args, "space")?.to_string();
            require_write_space(auth, &space)?;
            if !state.spaces.contains_key(&(account.clone(), space.clone())) {
                return fail("space_not_found", space.clone());
            }
            let notes = state
                .notes_in(&account, &space)
                .into_iter()
                .filter(|n| matches!(n.status, NoteStatus::Active | NoteStatus::Confirmed))
                .filter(|n| !n.tags.iter().any(|t| t == "todo"))
                .count();
            let bases = state
                .live_bases(&account)
                .filter(|base| base.space == space)
                .count();
            let children = state
                .spaces
                .values()
                .filter(|info| info.account == account && info.parent.as_deref() == Some(space.as_str()))
                .filter(|info| !state.is_retired(&account, &info.space))
                .count();
            if notes + bases + children > 0 {
                return fail(
                    "space_not_empty",
                    format!(
                        "l'espace n'est pas vide : {notes} notes actives (hors todo), {bases} bases, {children} sous-espaces actifs"
                    ),
                );
            }
            let event = NewEvent {
                account: account.clone(),
                space: space.clone(),
                kind: EventKind::SpaceRetired,
                at: now,
                actor: "mcp".to_string(),
                payload: json!({}),
            };
            store.append_batch(vec![event]).map_err(internal)?;
            Ok(json!({ "retired": space }))
        }
        "alias_set" => {
            let alias = str_arg(args, "name")?;
            let valid = (3..=64).contains(&alias.len())
                && alias.chars().all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.'));
            if !valid {
                return fail("invalid_argument", "alias : 3 à 64 caractères, lettres, chiffres, - _ .");
            }
            let note = resolve(&state, auth, str_arg(args, "id")?)?;
            let replaced = state.aliases.iter().find(|(n, _)| n.eq_ignore_ascii_case(alias)).map(|(_, id)| id.clone());
            let event = NewEvent {
                account: account.clone(),
                space: "_instance".to_string(),
                kind: EventKind::AliasDefined,
                at: now,
                actor: "mcp".to_string(),
                payload: json!({ "name": alias.to_lowercase(), "id": note.id }),
            };
            store.append_batch(vec![event]).map_err(internal)?;
            Ok(json!({ "name": alias.to_lowercase(), "id": note.id, "replaced": replaced }))
        }
        "alias_remove" => {
            let alias = str_arg(args, "name")?.to_lowercase();
            if !state.aliases.contains_key(&alias) {
                return fail("alias_not_found", alias);
            }
            let event = NewEvent {
                account: account.clone(),
                space: "_instance".to_string(),
                kind: EventKind::AliasDefined,
                at: now,
                actor: "mcp".to_string(),
                payload: json!({ "name": alias, "id": "" }),
            };
            store.append_batch(vec![event]).map_err(internal)?;
            Ok(json!({ "removed": alias }))
        }
        _ => fail("unknown_tool", name),
    }
}
