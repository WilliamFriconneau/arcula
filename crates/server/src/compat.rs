// SPDX-License-Identifier: AGPL-3.0-only
//! Tools with the names and parameters of the usual memory-server surface (access, spaces,
//! list, recall, read, remember, supersede, pin, ...), so that an assistant can be pointed at
//! this server by changing only its address. They run on the same journal as the other tools.

use std::collections::BTreeSet;

use arcula_core::{
    EventKind, KeyAuth, NewEvent, Note, NotePayload, NoteStatus, State,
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
    "alias_set",
    "alias_remove",
];

pub fn is_write(name: &str) -> bool {
    WRITES.contains(&name)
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
        tool("access", "Droits de la connexion : compte, portée, espaces visibles.", json!({}), &[]),
        tool(
            "spaces",
            "Liste les espaces visibles avec nombre de notes actives, épinglées, tables et todo.",
            json!({ "parent": { "type": "string" }, "short": { "type": "boolean" } }),
            &[],
        ),
        tool(
            "list",
            "Liste les notes d'un espace ou de tous les espaces, les plus récentes d'abord.",
            json!({
                "space": { "type": "string" }, "pinned": { "type": "boolean" },
                "tags": tags, "since": { "type": "integer" },
                "status": { "type": "string", "enum": ["active", "retired", "superseded"] },
                "limit": { "type": "integer" }, "cursor": { "type": "string" }, "full": { "type": "boolean" }
            }),
            &[],
        ),
        tool(
            "recall",
            "Cherche des notes : tous les mots de la requête doivent s'y trouver.",
            json!({
                "query": { "type": "string" }, "space": { "type": "string" }, "pinned": { "type": "boolean" },
                "tags": tags, "since": { "type": "integer" }, "limit": { "type": "integer" },
                "cursor": { "type": "string" }, "full": { "type": "boolean" }
            }),
            &["query"],
        ),
        tool("read", "Lit une note par identifiant, préfixe ou @alias.", json!({ "id": id_schema() }), &["id"]),
        tool(
            "remember",
            "Écrit une note dans un espace ; origin [app, id] rend l'appel idempotent ; also_in écrit des copies liées.",
            json!({
                "space": { "type": "string" }, "text": { "type": "string" }, "tags": tags,
                "also_in": { "type": "array", "items": { "type": "string" } },
                "origin": { "type": "array", "items": { "type": "string" } }, "at": { "type": "integer" }
            }),
            &["space", "text"],
        ),
        tool(
            "remember_many",
            "Écrit plusieurs notes dans un espace en un appel.",
            json!({ "space": { "type": "string" }, "notes": { "type": "array", "items": { "type": "object" } } }),
            &["space", "notes"],
        ),
        tool(
            "supersede",
            "Remplace une note par une nouvelle version dans le même espace ; l'ancienne reste dans l'historique, l'épingle et les étiquettes suivent.",
            json!({ "id": id_schema(), "text": { "type": "string" }, "reason": { "type": "string" }, "tags": tags }),
            &["id", "text", "reason"],
        ),
        tool("retire", "Retire une note, avec la raison.", json!({ "id": id_schema(), "reason": { "type": "string" } }), &["id", "reason"]),
        tool("restore", "Rend active une note retirée.", json!({ "id": id_schema() }), &["id"]),
        tool(
            "pin",
            "Épingle une note active ; pinned false la désépingle.",
            json!({ "id": id_schema(), "pinned": { "type": "boolean" } }),
            &["id"],
        ),
        tool("tags_set", "Remplace les étiquettes d'une note.", json!({ "id": id_schema(), "tags": tags }), &["id", "tags"]),
        tool(
            "move",
            "Déplace des notes vers un autre espace.",
            json!({ "ids": { "type": "array", "items": { "type": "string" } }, "to_space": { "type": "string" } }),
            &["ids", "to_space"],
        ),
        tool("history", "Versions d'une note, de la plus ancienne à la plus récente.", json!({ "id": id_schema() }), &["id"]),
        tool("confirm", "Confirme qu'une note d'état (étiquette etat) est toujours vraie.", json!({ "id": id_schema() }), &["id"]),
        tool(
            "review",
            "Notes d'état non écrites ni confirmées depuis des jours (30 par défaut), les plus anciennes d'abord.",
            json!({ "space": { "type": "string" }, "days": { "type": "integer" } }),
            &[],
        ),
        tool(
            "space_create",
            "Crée un espace avec son libellé et son parent.",
            json!({ "name": { "type": "string" }, "label": { "type": "string" }, "parent": { "type": "string" } }),
            &["name", "label"],
        ),
        tool(
            "space_move",
            "Change le libellé ou le parent d'un espace.",
            json!({ "name": { "type": "string" }, "label": { "type": "string" }, "parent": { "type": ["string", "null"] } }),
            &["name"],
        ),
        tool(
            "alias_set",
            "Donne un nom stable (@nom) à une note.",
            json!({ "name": { "type": "string" }, "id": id_schema() }),
            &["name", "id"],
        ),
        tool("alias_remove", "Retire un alias ; la note ne change pas.", json!({ "name": { "type": "string" } }), &["name"]),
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

fn fact(note: &Note, full: bool) -> Value {
    let text: String = if full {
        note.body.clone()
    } else {
        note.body.chars().take(400).collect()
    };
    json!({
        "id": note.id,
        "space": note.space,
        "text": text,
        "truncated": !full && note.body.chars().count() > 400,
        "tags": note.tags,
        "author": null,
        "created_at": note.created_at,
        "updated_at": note.updated_at,
        "pinned": note.pinned,
        "replaces": note.replaces,
        "source": note.source,
        "status": status_name(note.status),
        "confirmed": note.status == NoteStatus::Confirmed,
    })
}

fn title_of(text: &str) -> String {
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

fn new_id() -> String {
    uuid::Uuid::new_v4().simple().to_string()
}

fn str_arg<'a>(args: &'a Value, name: &str) -> Result<&'a str, Fail> {
    match args.get(name).and_then(Value::as_str).filter(|value| !value.trim().is_empty()) {
        Some(value) => Ok(value),
        None => fail("invalid_argument", format!("paramètre « {name} » manquant")),
    }
}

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
        let note = state.notes.values().filter(visible).find(|note| note.id == target);
        return match note {
            Some(note) => Ok(latest(state, &auth.account, note)),
            None => fail("note_not_found", wanted),
        };
    }
    let exact: Vec<&Note> = state.notes.values().filter(visible).filter(|n| n.id == wanted).collect();
    if let Some(note) = exact.first() {
        return Ok(note);
    }
    if wanted.len() >= 8 {
        let found: Vec<&Note> = state
            .notes
            .values()
            .filter(visible)
            .filter(|n| n.id.starts_with(wanted))
            .collect();
        return match found.len() {
            0 => fail("note_not_found", wanted),
            1 => Ok(found[0]),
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
        "access" => Ok(json!({
            "account": account, "scope": auth.scope, "spaces": auth.spaces,
            "expires_at": auth.expires_at, "version": env!("CARGO_PKG_VERSION"),
            "visible_spaces": state.spaces.keys().filter(|(a, s)| a == &account && auth.allows_space(s)).count(),
        })),
        "spaces" => {
            let parent = args.get("parent").and_then(Value::as_str);
            let short = args.get("short").and_then(Value::as_bool).unwrap_or(false);
            let mut out = Vec::new();
            for ((owner, space), info) in &state.spaces {
                if owner != &account || !auth.allows_space(space) {
                    continue;
                }
                if parent.is_some() && info.parent.as_deref() != parent {
                    continue;
                }
                if short {
                    out.push(json!({ "name": space, "label": info.label, "parent": info.parent }));
                    continue;
                }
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
                let bases = state.bases.keys().filter(|(a, s, _)| a == &account && s == space).count();
                out.push(json!({
                    "name": space, "label": info.label, "parent": info.parent,
                    "notes": notes.len(), "pinned": pinned, "bases": bases, "todo": todo, "writable": true
                }));
            }
            Ok(json!(out))
        }
        "list" | "recall" => {
            let space = args.get("space").and_then(Value::as_str);
            if let Some(space) = space {
                require_space(auth, space)?;
            }
            let want_status = args.get("status").and_then(Value::as_str).unwrap_or("active");
            let pinned = args.get("pinned").and_then(Value::as_bool);
            let since = args.get("since").and_then(Value::as_i64);
            let tags = tags_arg(args, "tags").unwrap_or_default();
            let full = args.get("full").and_then(Value::as_bool).unwrap_or(false);
            let limit = args.get("limit").and_then(Value::as_u64).unwrap_or(50).clamp(1, 200) as usize;
            let offset = args.get("cursor").and_then(Value::as_str).and_then(|c| c.parse::<usize>().ok()).unwrap_or(0);
            let words: Vec<String> = args
                .get("query")
                .and_then(Value::as_str)
                .unwrap_or("")
                .to_lowercase()
                .split_whitespace()
                .map(str::to_string)
                .collect();
            let mut found: Vec<&Note> = state
                .notes
                .values()
                .filter(|n| n.account == account && auth.allows_space(&n.space))
                .filter(|n| space.is_none_or(|s| n.space == s))
                .filter(|n| status_name(n.status) == want_status)
                .filter(|n| pinned.is_none_or(|p| n.pinned == p))
                .filter(|n| since.is_none_or(|s| n.created_at >= s || n.updated_at >= s))
                .filter(|n| tags.iter().all(|t| n.tags.contains(t)))
                .filter(|n| {
                    words.is_empty() || {
                        let hay = format!("{} {} {} {}", n.title, n.body, n.tags.join(" "), n.space).to_lowercase();
                        words.iter().all(|w| hay.contains(w))
                    }
                })
                .collect();
            if name == "recall" {
                found.sort_by(|a, b| b.pinned.cmp(&a.pinned).then(b.updated_at.cmp(&a.updated_at)));
            } else if pinned == Some(true) {
                found.sort_by(|a, b| b.updated_at.cmp(&a.updated_at));
            } else {
                found.sort_by(|a, b| b.created_at.cmp(&a.created_at).then(a.id.cmp(&b.id)));
            }
            let total = found.len();
            let page: Vec<Value> = found.into_iter().skip(offset).take(limit).map(|n| fact(n, full)).collect();
            let next = (offset + limit < total).then(|| (offset + limit).to_string());
            if next.is_some() {
                Ok(json!({ "items": page, "next_cursor": next }))
            } else {
                Ok(json!(page))
            }
        }
        "read" => {
            let note = resolve(&state, auth, str_arg(args, "id")?)?;
            let aliases: Vec<&String> =
                state.aliases.iter().filter(|(_, id)| *id == &note.id).map(|(n, _)| n).collect();
            let mut value = fact(note, true);
            value["aliases"] = json!(aliases);
            Ok(value)
        }
        "remember" | "remember_many" => {
            let space = str_arg(args, "space")?.to_string();
            require_space(auth, &space)?;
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
            for item in &items {
                let text = str_arg(item, "text")?.to_string();
                let tags = tags_arg(item, "tags").unwrap_or_default();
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
                        results.push(json!({ "fact": fact(existing, false), "outcome": "replayed" }));
                        continue;
                    }
                }
                let mut spaces = vec![space.clone()];
                if let Some(extra) = item.get("also_in").and_then(Value::as_array) {
                    for other in extra.iter().filter_map(Value::as_str) {
                        require_space(auth, other)?;
                        spaces.push(other.to_string());
                    }
                }
                let id = new_id();
                let mut linked = Vec::new();
                for target in &spaces {
                    let note_id = if target == &space { id.clone() } else { new_id() };
                    if target != &space {
                        linked.push(note_id.clone());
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
                results.push(json!({ "fact": { "id": id, "space": space }, "linked": linked, "outcome": "created" }));
            }
            store.append_batch(batch).map_err(internal)?;
            let fresh = store.state().map_err(internal)?;
            for result in results.iter_mut() {
                let id = result["fact"]["id"].as_str().unwrap_or_default().to_string();
                if let Some(note) = fresh.note(&account, &space, &id) {
                    result["fact"] = fact(note, false);
                }
            }
            if name == "remember" {
                Ok(results.remove(0))
            } else {
                Ok(json!({ "results": results }))
            }
        }
        "supersede" => {
            let old = resolve(&state, auth, str_arg(args, "id")?)?;
            if old.status != NoteStatus::Active && old.status != NoteStatus::Confirmed {
                return fail("note_not_active", old.id.clone());
            }
            let text = str_arg(args, "text")?.to_string();
            let payload = NotePayload {
                note_id: Some(new_id()),
                title: title_of(&text),
                body: text,
                tags: tags_arg(args, "tags").unwrap_or_else(|| old.tags.clone()),
                links: old.links.clone(),
                source: Some("mcp".to_string()),
                pinned: old.pinned,
                replaces: Some(old.id.clone()),
            };
            let (space, old_id, new_note_id) =
                (old.space.clone(), old.id.clone(), payload.note_id.clone().unwrap_or_default());
            store
                .append_batch(vec![event_for(&account, &space, EventKind::NoteCreated, now, &payload)?])
                .map_err(internal)?;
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
            Ok(json!({ "fact": fact(note, false), "replaces": old_id, "outcome": "superseded" }))
        }
        "retire" | "restore" | "pin" | "tags_set" | "confirm" => {
            let note = resolve(&state, auth, str_arg(args, "id")?)?;
            let (space, id) = (note.space.clone(), note.id.clone());
            let mut payload = payload_of(note);
            let kind = match name {
                "retire" => {
                    if note.status == NoteStatus::Retracted {
                        return Ok(json!({ "fact": fact(note, false), "outcome": "unchanged" }));
                    }
                    payload = NotePayload { note_id: Some(id.clone()), ..Default::default() };
                    EventKind::NoteRetracted
                }
                "restore" => {
                    if note.status != NoteStatus::Retracted {
                        return fail("note_not_retired", id);
                    }
                    EventKind::NoteUpdated
                }
                "pin" => {
                    if note.status != NoteStatus::Active && note.status != NoteStatus::Confirmed {
                        return fail("note_not_active", id);
                    }
                    payload.pinned = args.get("pinned").and_then(Value::as_bool).unwrap_or(true);
                    EventKind::NoteUpdated
                }
                "tags_set" => {
                    payload.tags = tags_arg(args, "tags").ok_or(("invalid_argument", "tags manquant".to_string()))?;
                    EventKind::NoteUpdated
                }
                _ => {
                    if !note.tags.iter().any(|t| t == "etat") {
                        return fail("not_a_state_note", id);
                    }
                    payload = NotePayload { note_id: Some(id.clone()), ..Default::default() };
                    EventKind::NoteConfirmed
                }
            };
            store.append_batch(vec![event_for(&account, &space, kind, now, &payload)?]).map_err(internal)?;
            let fresh = store.state().map_err(internal)?;
            let note = fresh.note(&account, &space, &id).ok_or(("internal_error", "note absente".to_string()))?;
            Ok(json!({ "fact": fact(note, false), "outcome": "ok" }))
        }
        "move" => {
            let target = str_arg(args, "to_space")?.to_string();
            require_space(auth, &target)?;
            let ids: Vec<String> = tags_arg(args, "ids").unwrap_or_default();
            if ids.is_empty() {
                return fail("invalid_argument", "ids manquant");
            }
            let mut batch = Vec::new();
            let mut moved = Vec::new();
            for wanted in &ids {
                let note = resolve(&state, auth, wanted)?;
                if note.space == target {
                    continue;
                }
                require_space(auth, &note.space)?;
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
            }
            store.append_batch(batch).map_err(internal)?;
            Ok(json!({ "moved": moved, "to_space": target }))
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
                versions.push(fact(older, true));
            }
            for version in &note.history {
                versions.push(json!({
                    "id": note.id, "space": note.space, "text": version.body, "tags": version.tags,
                    "version": version.version, "at": version.at, "in_place": true,
                }));
            }
            versions.push(fact(note, true));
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
            Ok(json!({ "count": stale.len(), "days": days, "items": stale.iter().map(|n| fact(n, false)).collect::<Vec<_>>() }))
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
