// SPDX-License-Identifier: AGPL-3.0-only
//! Les outils `card_*` : les tâches, pour les agents. Le stockage et la prise unique sont dans
//! `arcula_core::cards` ; ici, les droits sur les espaces.
//!
//! Une carte d'un espace que la clé ne lit pas n'existe pas pour elle. Créer demande de pouvoir
//! déposer dans l'espace ; tout le reste demande le droit d'écriture.

use arcula_core::{Card, CardState, Claim, Dependency, KeyAuth, Moved, NewCard, Store, Writer};
use serde_json::{json, Value};

use crate::App;

type Fail = (&'static str, String);

const WRITES: &[&str] = &[
    "card_add",
    "card_claim",
    "card_renew",
    "card_release",
    "card_move",
    "card_block",
    "card_unblock",
    "card_assign",
    "card_comment",
    "card_retire",
];

const BATCH_MAX: usize = 50;

pub fn knows(name: &str) -> bool {
    WRITES.contains(&name) || matches!(name, "card_list" | "card_read" | "card_next")
}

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

pub fn tools() -> Vec<Value> {
    let text = json!({ "type": "string" });
    let agent = json!({ "type": "string", "description": "Your name, when several agents share a key." });
    let token = json!({ "type": "string", "description": "Token given by card_claim." });
    let deps = json!({ "type": "array", "items": { "type": "string" }, "description": "Ids of cards to finish first." });
    let held = json!({ "id": text, "token": token, "agent": agent });
    let with = |extra: Value| {
        let mut properties = held.clone();
        if let (Some(all), Some(more)) = (properties.as_object_mut(), extra.as_object()) {
            all.extend(more.clone());
        }
        properties
    };
    vec![
        tool(
            "card_add",
            "Create a task (a card) in a space: title, or cards for several at once (all or none). In cards, after lists the positions (from 0) of earlier cards of the same call to finish first; depends_on lists existing card ids. repeat (day, week, month) creates the next card when this one is done, with its due date moved on.",
            json!({
                "space": text, "title": text, "body": text, "priority": { "type": "integer" },
                "repeat": text,
                "due": { "type": "string", "description": "YYYY-MM-DD" }, "depends_on": deps,
                "cards": { "type": "array", "items": { "type": "object" }, "description": "{title, body?, priority?, due?, depends_on?, after?}" },
                "agent": agent
            }),
            &["space"],
        ),
        tool(
            "card_list",
            "List tasks, of one space or of every space you can read. state filters (a_faire, en_cours, a_controler, fait).",
            json!({ "space": text, "state": text }),
            &[],
        ),
        tool("card_read", "One task in full: text, comments, history.", json!({ "id": text }), &["id"]),
        tool(
            "card_next",
            "The next task ready to be worked on (not blocked, dependencies done, held by nobody), or null. Then card_claim it.",
            json!({ "space": text, "agent": agent }),
            &[],
        ),
        tool(
            "card_claim",
            "Take a task before working on it: one holder at a time, for 30 minutes, extended by your card_* calls. Keep the token and send it with every change. If a change answers prise_perdue, stop working on that task.",
            json!({ "id": text, "agent": agent }),
            &["id"],
        ),
        tool("card_renew", "Keep a task you hold for 30 more minutes.", with(json!({})), &["id", "token"]),
        tool("card_release", "Give back a task without finishing it.", with(json!({})), &["id", "token"]),
        tool(
            "card_move",
            "Change the state of a task: a_faire (reopen), en_cours, a_controler, fait. fait needs result, a short note of what was done; version and proof record a delivery.",
            with(json!({ "to": text, "result": text, "version": text, "proof": text })),
            &["id", "to"],
        ),
        tool("card_block", "Mark a task as blocked, with the reason.", with(json!({ "reason": text })), &["id", "reason"]),
        tool("card_unblock", "Unblock a blocked task so that it can be taken again.", with(json!({})), &["id"]),
        tool("card_assign", "Say who a task is for; no assignee removes it.", with(json!({ "assignee": text })), &["id"]),
        tool("card_comment", "Add a comment or a link to a task.", json!({ "id": text, "text": text, "agent": agent }), &["id", "text"]),
        tool("card_retire", "Remove a task that should not exist, with the reason; its history stays. A done task is moved to fait instead.", with(json!({ "reason": text })), &["id", "reason"]),
    ]
}

pub fn call(app: &App, auth: &KeyAuth, name: &str, args: &Value) -> Option<Result<Value, Fail>> {
    if !knows(name) {
        return None;
    }
    Some(run(app, auth, name, args, arcula_core::now()))
}

fn invalid(detail: impl Into<String>) -> Fail {
    ("invalid_argument", detail.into())
}

fn internal(error: arcula_core::Error) -> Fail {
    match error {
        arcula_core::Error::Invalid(detail) => ("invalid_argument", detail),
        arcula_core::Error::NotFound(detail) => ("card_not_found", detail),
        other => ("internal_error", other.to_string()),
    }
}

fn opt<'a>(args: &'a Value, field: &str) -> Option<&'a str> {
    args.get(field).and_then(Value::as_str).filter(|value| !value.trim().is_empty())
}

fn need<'a>(args: &'a Value, field: &str) -> Result<&'a str, Fail> {
    opt(args, field).ok_or_else(|| invalid(format!("paramètre « {field} » manquant")))
}

fn forbidden(space: &str, write: bool) -> Fail {
    let suffix = if write { " (écriture)" } else { "" };
    ("space_not_allowed", format!("espace « {space} »{suffix}"))
}

fn visible(store: &Store, auth: &KeyAuth, id: &str, now: i64) -> Result<Card, Fail> {
    store
        .card(&auth.account, id, now)
        .map_err(internal)?
        .filter(|card| auth.allows_space(&card.space))
        .ok_or_else(|| ("card_not_found", format!("carte {id}")))
}

fn due(value: Option<&str>) -> Result<Option<&str>, Fail> {
    let well_formed = |text: &str| {
        text.len() == 10
            && text.bytes().enumerate().all(|(i, b)| if i == 4 || i == 7 { b == b'-' } else { b.is_ascii_digit() })
    };
    match value {
        Some(text) if !well_formed(text) => Err(invalid("due : attendu AAAA-MM-JJ")),
        other => Ok(other),
    }
}

/// La carte telle que rendue : sans son texte dans les listes.
fn view(store: &Store, account: &str, card: &Card, full: bool) -> Result<Value, Fail> {
    let mut value = serde_json::to_value(card).map_err(|e| ("internal_error", e.to_string()))?;
    if let Some(object) = value.as_object_mut() {
        if !full {
            object.remove("body");
        }
        object.retain(|_, field| !field.is_null());
        let waiting = store.card_waiting_on(account, &card.id).map_err(internal)?;
        if !waiting.is_empty() {
            object.insert("waiting_on".into(), json!(waiting));
        }
    }
    Ok(value)
}

/// Les taches encore ouvertes d'un espace, dans la forme que lisent deja les autres
/// assistants (`todo`, `start`). Meme identifiant que la carte : cocher d'un cote se voit
/// de l'autre, et une carte finie disparait des deux listes.
pub fn open_tasks(store: &Store, auth: &KeyAuth, space: &str, now: i64) -> Vec<Value> {
    let cards = store.cards(&auth.account, Some(space), now).unwrap_or_default();
    cards
        .into_iter()
        .filter(|card| card.state != CardState::Fait && auth.allows_space(&card.space))
        .map(|card| {
            let mut value = json!({
                "id": card.id,
                "space": card.space,
                "title": card.title,
                "state": card.state,
                "kind": "tache",
            });
            if let Some(due) = card.due {
                value["due"] = json!(due);
            }
            if let Some(repeat) = card.repeats {
                value["repeat"] = json!(repeat);
            }
            if card.priority != 0 {
                value["priority"] = json!(card.priority);
            }
            value
        })
        .collect()
}

fn moved(outcome: Moved) -> Result<(), Fail> {
    match outcome {
        Moved::Done => Ok(()),
        Moved::Held(holder) => Err(("card_held", format!("carte tenue par « {} »", holder.agent))),
        Moved::Lost => Err((
            "prise_perdue",
            "votre prise n'est plus valable : arrêtez le travail sur cette carte".to_string(),
        )),
    }
}

fn run(app: &App, auth: &KeyAuth, name: &str, args: &Value, now: i64) -> Result<Value, Fail> {
    let mut store = app.memory(&auth.account).ok_or(("store_unavailable", "magasin occupé".to_string()))?;
    let account = auth.account.as_str();
    let agent = opt(args, "agent").unwrap_or(&auth.name);
    store.card_touch(account, agent, now).map_err(internal)?;

    match name {
        "card_add" => {
            let space = need(args, "space")?;
            if !auth.writes_space(space) {
                return Err(forbidden(space, true));
            }
            let state = store.state().map_err(internal)?;
            if !state.spaces.contains_key(&(account.to_string(), space.to_string()))
                || state.is_retired(account, space)
            {
                return Err(("space_not_found", format!("espace « {space} » inconnu ou retiré")));
            }
            let items: Vec<&Value> = match args.get("cards").and_then(Value::as_array) {
                Some(list) => list.iter().collect(),
                None => vec![args],
            };
            if items.is_empty() || items.len() > BATCH_MAX {
                return Err(invalid(format!("cards : de 1 à {BATCH_MAX} cartes")));
            }
            let mut batch = Vec::with_capacity(items.len());
            for item in items {
                let mut deps = Vec::new();
                for wanted in item.get("depends_on").and_then(Value::as_array).into_iter().flatten() {
                    let id = wanted.as_str().ok_or_else(|| invalid("depends_on : des identifiants"))?;
                    visible(&store, auth, id, now)?;
                    deps.push(Dependency::Card(id.to_string()));
                }
                for wanted in item.get("after").and_then(Value::as_array).into_iter().flatten() {
                    let index = wanted.as_u64().ok_or_else(|| invalid("after : des positions"))?;
                    deps.push(Dependency::Earlier(index as usize));
                }
                let repeats = match opt(item, "repeat") {
                    Some(repeat) if crate::card_repeat::valid(repeat) => Some(repeat),
                    Some(_) => return Err(invalid("repeat : day, week ou month")),
                    None => None,
                };
                let new = NewCard {
                    space,
                    title: need(item, "title")?,
                    body: opt(item, "body").unwrap_or(""),
                    priority: item.get("priority").and_then(Value::as_i64).unwrap_or(0),
                    due: due(opt(item, "due"))?,
                    repeats,
                };
                batch.push((new, deps));
            }
            let ids = store.card_add_many(account, &batch, agent, now).map_err(internal)?;
            Ok(json!({ "ids": ids }))
        }
        "card_list" => {
            let space = opt(args, "space");
            if let Some(space) = space.filter(|space| !auth.allows_space(space)) {
                return Err(forbidden(space, false));
            }
            let wanted = opt(args, "state")
                .map(|text| CardState::parse(text).ok_or_else(|| invalid("state inconnu")))
                .transpose()?;
            let mut out = Vec::new();
            for card in store.cards(account, space, now).map_err(internal)? {
                if auth.allows_space(&card.space) && wanted.is_none_or(|state| state == card.state) {
                    out.push(view(&store, account, &card, false)?);
                }
            }
            Ok(json!({ "cards": out }))
        }
        "card_read" => {
            let card = visible(&store, auth, need(args, "id")?, now)?;
            let mut value = view(&store, account, &card, true)?;
            value["comments"] = json!(store.card_comments(account, &card.id).map_err(internal)?);
            value["history"] = json!(store.card_history(account, &card.id).map_err(internal)?);
            Ok(value)
        }
        "card_next" => {
            let space = opt(args, "space");
            let next = store
                .card_ready(account, agent, now)
                .map_err(internal)?
                .into_iter()
                .find(|card| auth.write_grant(&card.space) && space.is_none_or(|space| card.space == space));
            match next {
                Some(card) => Ok(json!({ "card": view(&store, account, &card, true)? })),
                None => Ok(json!({ "card": null })),
            }
        }
        _ => {
            let card = visible(&store, auth, need(args, "id")?, now)?;
            if !auth.write_grant(&card.space) {
                return Err(forbidden(&card.space, true));
            }
            let id = card.id.as_str();
            let writer = Writer::Agent { name: agent, token: opt(args, "token") };
            match name {
                "card_claim" => match store.card_claim(account, id, agent, now).map_err(internal)? {
                    Claim::Won { token, expires_at, after } => {
                        Ok(json!({ "token": token, "expires_at": expires_at, "after": after }))
                    }
                    Claim::Held(holder) => Err(("card_held", format!("carte tenue par « {} »", holder.agent))),
                    Claim::Done => Err(("card_done", "carte déjà faite ; card_move vers a_faire la rouvre".into())),
                    Claim::Blocked(reason) => Err(("card_blocked", reason)),
                    Claim::Waiting(ids) => Err(("card_waiting", format!("à finir d'abord : {}", ids.join(", ")))),
                },
                "card_renew" => match store.card_renew(account, id, need(args, "token")?, now).map_err(internal)? {
                    Some(expires_at) => Ok(json!({ "expires_at": expires_at })),
                    None => moved(Moved::Lost).map(|()| Value::Null),
                },
                "card_release" => {
                    if !store.card_release(account, id, need(args, "token")?, now).map_err(internal)? {
                        moved(Moved::Lost)?;
                    }
                    Ok(json!({ "released": true }))
                }
                "card_move" => {
                    let to = CardState::parse(need(args, "to")?)
                        .ok_or_else(|| invalid("to : a_faire, en_cours, a_controler ou fait"))?;
                    let result = opt(args, "result");
                    let (version, proof) = (opt(args, "version"), opt(args, "proof"));
                    if to == CardState::Fait && result.is_none() && card.result.is_none() {
                        return Err(invalid("result : dire ce qui a été fait"));
                    }
                    if result.is_some() || version.is_some() || proof.is_some() {
                        moved(store.card_result(account, id, result, version, proof, writer, now).map_err(internal)?)?;
                    }
                    moved(store.card_move(account, id, to, writer, now).map_err(internal)?)?;
                    let mut done = json!({ "id": id, "state": to });
                    if to == CardState::Fait {
                        if let Some((next, due)) = crate::card_repeat::after_done(&store, account, id, now) {
                            done["repeats"] = json!({ "id": next, "due": due });
                        }
                    }
                    Ok(done)
                }
                "card_block" | "card_unblock" => {
                    let reason = if name == "card_block" { Some(need(args, "reason")?) } else { None };
                    moved(store.card_block(account, id, reason, writer, now).map_err(internal)?)?;
                    Ok(json!({ "id": id, "blocked": reason.is_some() }))
                }
                "card_assign" => {
                    let assignee = opt(args, "assignee");
                    moved(store.card_assign(account, id, assignee, writer, now).map_err(internal)?)?;
                    Ok(json!({ "id": id, "assignee": assignee }))
                }
                "card_comment" => {
                    store.card_comment(account, id, agent, need(args, "text")?, now).map_err(internal)?;
                    Ok(json!({ "id": id }))
                }
                "card_retire" => {
                    moved(store.card_retire(account, id, need(args, "reason")?, writer, now).map_err(internal)?)?;
                    Ok(json!({ "id": id, "retired": true }))
                }
                _ => Err(("unknown_tool", name.to_string())),
            }
        }
    }
}
