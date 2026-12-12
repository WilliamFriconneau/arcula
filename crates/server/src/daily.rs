// SPDX-License-Identifier: AGPL-3.0-only
//! The page of the day: one text page per date, written freely, from which atomic notes are
//! derived and routed to the spaces. The page is the source; the derived notes are projections
//! recomputed at every save.
//!
//! - One block (a paragraph or a list item) is one note, kept word for word.
//! - `#word` naming a space or an alias routes the block there; any other `#word` is a plain
//!   label and the block goes to the inbox. Several routed spaces: the first is the main one,
//!   the others get a copy.
//! - Every block carries a stable marker ` ^id` at the end of its last line, added at the first
//!   save; the derived note has the origin `["daily", "<date>#<id>"]`, so a save never duplicates.
//! - The page lives in the private space `journal`: a key sees it only with a grant on that space.

use std::collections::{BTreeMap, BTreeSet};

use arcula_core::{EventKind, KeyAuth, NewEvent, Note, NotePayload, NoteStatus, State};
use serde_json::{json, Value};

use crate::App;

type Fail = (&'static str, String);

fn fail<T>(code: &'static str, detail: impl Into<String>) -> Result<T, Fail> {
    Err((code, detail.into()))
}

pub const JOURNAL: &str = "journal";
pub const INBOX: &str = "inbox";
const PAGE_LIMIT: usize = 100_000;
const BLOCK_LIMIT: usize = 500;
const LABEL_LIMIT: usize = 10;
const SPACE_LIMIT: usize = 5;
const ALIAS_LIMIT: usize = 200;

pub fn is_write(name: &str) -> bool {
    matches!(name, "daily_append" | "daily_alias_set")
}

fn tool(name: &str, description: &str, properties: Value, required: &[&str], admin_only: bool) -> Value {
    json!({
        "name": name,
        "description": description,
        "inputSchema": { "type": "object", "properties": properties, "required": required },
        "annotations": { "admin_only": admin_only }
    })
}

pub fn tools(auth: &KeyAuth) -> Vec<Value> {
    let date = json!({ "type": "string", "description": "Date AAAA-MM-JJ de la page ; par défaut aujourd'hui (Paris)." });
    let mut list = vec![
        tool(
            "daily_append",
            "Append text to the end of the daily page (journal space). Each paragraph or bullet becomes a note, routed by its #space or #alias; an unknown # is a tag and the note goes to the inbox. The text is kept word for word; sending the same text again creates no duplicate, so a retry is safe.",
            json!({
                "date": date, "text": { "type": "string", "description": "Texte à ajouter." },
                "row": { "type": "object", "description": "A base row to write with a new block, all or nothing: {base, values, origin}. Required for a block whose destination space has a write rule that matches its tags (see regles_lire); one row per such block." },
                "rows": { "type": "array", "items": { "type": "object" }, "description": "Several rows, same shape as row." }
            }),
            &["text"],
            false,
        ),
        tool(
            "daily_read",
            "Read the page of a date: text, blocks, destination of each block and derived notes. Read only. Only for keys that have the journal space.",
            json!({ "date": date }),
            &[],
            false,
        ),
    ];
    if auth.is_admin() {
        list.push(tool(
            "daily_alias_set",
            "Set (or remove, when space is absent) a routing alias of the daily page: #alias sends the block to the space. Returns the alias table. Admin only.",
            json!({
                "alias": { "type": "string", "description": "2 à 32 caractères : minuscules, chiffres, - et _." },
                "space": { "type": "string", "description": "Espace existant ; absent ou vide : l'alias est retiré." }
            }),
            &["alias"],
            true,
        ));
    }
    list
}

pub fn call(app: &App, auth: &KeyAuth, name: &str, args: &Value) -> Option<Result<Value, Fail>> {
    match name {
        "daily_append" | "daily_read" | "daily_alias_set" => Some(run(app, auth, name, args)),
        _ => None,
    }
}

fn run(app: &App, auth: &KeyAuth, name: &str, args: &Value) -> Result<Value, Fail> {
    if auth.scope == arcula_core::KeyScope::Health {
        return fail("unknown_tool", name);
    }
    match name {
        "daily_append" => {
            let text = match args.get("text").and_then(Value::as_str).filter(|t| !t.trim().is_empty()) {
                Some(text) => text,
                None => return fail("invalid_argument", "paramètre « text » manquant"),
            };
            let date = date_arg(args)?;
            save_with_rows(app, auth, &date, Edit::Append(text.to_string()), &crate::rules::specs_of(args))
        }
        "daily_read" => {
            let date = date_arg(args)?;
            read(app, auth, &date)
        }
        _ => {
            if !auth.is_admin() {
                return fail("unknown_tool", name);
            }
            let alias = args.get("alias").and_then(Value::as_str).unwrap_or("").trim().to_lowercase();
            let space = args.get("space").and_then(Value::as_str).map(str::trim).filter(|s| !s.is_empty());
            set_alias(app, auth, &alias, space)
        }
    }
}

fn date_arg(args: &Value) -> Result<String, Fail> {
    match args.get("date") {
        None | Some(Value::Null) => Ok(today()),
        Some(Value::String(text)) => {
            if crate::civil::parse_date(text).is_some() {
                Ok(text.clone())
            } else {
                fail("invalid_argument", "date : AAAA-MM-JJ, une vraie date")
            }
        }
        Some(_) => fail("invalid_argument", "date : AAAA-MM-JJ"),
    }
}

pub fn today() -> String {
    crate::civil::format_date(crate::civil::paris_today(arcula_core::now()))
}

// ---------------------------------------------------------------------------------------------
// Parsing of a page

#[derive(Clone, Debug)]
struct Block {
    /// The lines of the block, without the marker of the last one.
    lines: Vec<String>,
    id: Option<String>,
}

#[derive(Clone, Debug)]
enum Item {
    /// A blank line or a heading: kept in the page, no note.
    Gap(String),
    Block(Block),
}

impl Block {
    /// The block word for word, without the list bullet of its first line.
    fn content(&self) -> String {
        let mut lines = self.lines.clone();
        if let Some(first) = lines.first_mut() {
            for bullet in ["- ", "* ", "+ "] {
                if let Some(rest) = first.strip_prefix(bullet) {
                    *first = rest.to_string();
                    break;
                }
            }
        }
        lines.join("\n").trim().to_string()
    }
}

fn valid_marker(id: &str) -> bool {
    id.len() == 8 && id.chars().all(|c| matches!(c, '0'..='9' | 'a'..='f'))
}

/// The line without a trailing ` ^id` marker, and that marker.
fn split_marker(line: &str) -> (String, Option<String>) {
    let trimmed = line.trim_end();
    if let Some(pos) = trimmed.rfind(char::is_whitespace) {
        let (head, tail) = trimmed.split_at(pos);
        if let Some(id) = tail.trim_start().strip_prefix('^') {
            if valid_marker(id) {
                return (head.trim_end().to_string(), Some(id.to_string()));
            }
        }
    }
    (trimmed.to_string(), None)
}

fn is_bullet(line: &str) -> bool {
    if ["- ", "* ", "+ "].iter().any(|b| line.starts_with(b)) {
        return true;
    }
    let digits = line.chars().take_while(char::is_ascii_digit).count();
    digits > 0 && line[digits..].starts_with(". ")
}

fn is_heading(line: &str) -> bool {
    let hashes = line.chars().take_while(|c| *c == '#').count();
    (1..=6).contains(&hashes) && line[hashes..].starts_with(' ')
}

fn flush(items: &mut Vec<Item>, current: &mut Option<Vec<String>>) {
    let Some(mut lines) = current.take() else { return };
    let last = lines.len() - 1;
    let (head, id) = split_marker(&lines[last]);
    lines[last] = head;
    let block = Block { lines: lines.clone(), id };
    if block.content().is_empty() {
        items.extend(lines.into_iter().map(Item::Gap));
    } else {
        items.push(Item::Block(block));
    }
}

fn parse(text: &str) -> Vec<Item> {
    let mut items = Vec::new();
    let mut current: Option<Vec<String>> = None;
    for raw in text.lines() {
        let line = raw.trim_end();
        if line.trim().is_empty() {
            flush(&mut items, &mut current);
            items.push(Item::Gap(String::new()));
        } else if is_heading(line) {
            flush(&mut items, &mut current);
            items.push(Item::Gap(line.to_string()));
        } else if let Some(lines) = current.as_mut() {
            let indented = line.starts_with(' ') || line.starts_with('\t');
            let current_is_bullet = is_bullet(&lines[0]);
            if indented || (!is_bullet(line) && !current_is_bullet) {
                lines.push(line.to_string());
            } else {
                flush(&mut items, &mut current);
                current = Some(vec![line.to_string()]);
            }
        } else {
            current = Some(vec![line.to_string()]);
        }
    }
    flush(&mut items, &mut current);
    items
}

fn render(items: &[Item]) -> String {
    let mut lines: Vec<String> = Vec::new();
    for item in items {
        match item {
            Item::Gap(line) => lines.push(line.clone()),
            Item::Block(block) => {
                let last = block.lines.len() - 1;
                for (index, line) in block.lines.iter().enumerate() {
                    if index == last {
                        match &block.id {
                            Some(id) => lines.push(format!("{line} ^{id}")),
                            None => lines.push(line.clone()),
                        }
                    } else {
                        lines.push(line.clone());
                    }
                }
            }
        }
    }
    while lines.last().is_some_and(|l| l.is_empty()) {
        lines.pop();
    }
    while lines.first().is_some_and(|l| l.is_empty()) {
        lines.remove(0);
    }
    if lines.is_empty() {
        String::new()
    } else {
        format!("{}\n", lines.join("\n"))
    }
}

fn blocks_of(items: &[Item]) -> Vec<&Block> {
    items
        .iter()
        .filter_map(|item| match item {
            Item::Block(block) => Some(block),
            Item::Gap(_) => None,
        })
        .collect()
}

fn fresh_id(used: &BTreeSet<String>) -> String {
    loop {
        let id: String = uuid::Uuid::new_v4().simple().to_string().chars().take(8).collect();
        if !used.contains(&id) {
            return id;
        }
    }
}

/// Gives a stable id to every block: the marker it carries; else the id of an earlier block with
/// the same text (so that saving a text without markers twice stays idempotent); else a new one.
fn assign_ids(items: &mut [Item], previous: &[(String, String)]) {
    let mut used: BTreeSet<String> = BTreeSet::new();
    for item in items.iter_mut() {
        if let Item::Block(block) = item {
            if let Some(id) = block.id.clone() {
                if !used.insert(id) {
                    block.id = None;
                }
            }
        }
    }
    for item in items.iter_mut() {
        if let Item::Block(block) = item {
            if block.id.is_some() {
                continue;
            }
            let content = block.content();
            let reuse = previous
                .iter()
                .find(|(id, text)| *text == content && !used.contains(id))
                .map(|(id, _)| id.clone());
            let id = reuse.unwrap_or_else(|| fresh_id(&used));
            used.insert(id.clone());
            block.id = Some(id);
        }
    }
}

// ---------------------------------------------------------------------------------------------
// Routing

/// The `#words` of a text, lowercase, without the number-only ones (`#12`).
fn hashtags(text: &str) -> Vec<String> {
    let mut found: Vec<String> = Vec::new();
    let chars: Vec<char> = text.chars().collect();
    let mut index = 0;
    while index < chars.len() {
        if chars[index] == '#' && (index == 0 || chars[index - 1].is_whitespace() || chars[index - 1] == '(') {
            let mut end = index + 1;
            while end < chars.len() && (chars[end].is_alphanumeric() || chars[end] == '_' || chars[end] == '-' || chars[end] == '/') {
                end += 1;
            }
            let word: String = chars[index + 1..end].iter().collect::<String>().trim_end_matches(['-', '_', '/']).to_lowercase();
            if !word.is_empty() && !word.chars().all(|c| c.is_ascii_digit() || c == '/') && !found.contains(&word) {
                found.push(word);
            }
            index = end.max(index + 1);
        } else {
            index += 1;
        }
    }
    found
}

fn live_space(state: &State, account: &str, space: &str) -> bool {
    state.spaces.contains_key(&(account.to_string(), space.to_string())) && !state.is_retired(account, space)
}

struct Router<'a> {
    state: &'a State,
    account: &'a str,
    aliases: &'a BTreeMap<String, String>,
}

impl Router<'_> {
    fn resolve(&self, label: &str) -> Option<String> {
        if let Some(space) = self.aliases.get(label) {
            if space != JOURNAL && live_space(self.state, self.account, space) {
                return Some(space.clone());
            }
        }
        (label != JOURNAL && live_space(self.state, self.account, label)).then(|| label.to_string())
    }

    /// The spaces a block goes to (the first is the main one) and its plain labels.
    fn route(&self, content: &str) -> (Vec<String>, Vec<String>) {
        let mut spaces: Vec<String> = Vec::new();
        let mut labels: Vec<String> = Vec::new();
        for word in hashtags(content) {
            let resolved = if word.contains('/') {
                // A path: the deepest space it reaches; an unknown end stays a label (same syntax).
                match crate::vaults::resolve_path(self.state, self.account, self.aliases, &word) {
                    Some((space, rest)) if space != JOURNAL => {
                        if !rest.is_empty() && labels.len() < LABEL_LIMIT {
                            labels.push(word.clone());
                        }
                        Some(space)
                    }
                    _ => None,
                }
            } else {
                self.resolve(&word)
            };
            match resolved {
                Some(space) => {
                    if !spaces.contains(&space) && spaces.len() < SPACE_LIMIT {
                        spaces.push(space);
                    }
                }
                None => {
                    if labels.len() < LABEL_LIMIT {
                        labels.push(word);
                    }
                }
            }
        }
        if spaces.is_empty() {
            spaces.push(INBOX.to_string());
        }
        (spaces, labels)
    }
}

struct Want {
    id: String,
    space: String,
    text: String,
    tags: Vec<String>,
}

fn load_aliases(app: &App, account: &str) -> BTreeMap<String, String> {
    app.store
        .lock()
        .ok()
        .and_then(|store| store.setting(&format!("daily_aliases:{account}")).ok().flatten())
        .and_then(|raw| serde_json::from_str::<BTreeMap<String, String>>(&raw).ok())
        .unwrap_or_default()
}

/// The alias table, for the web page.
pub fn aliases_of(app: &App, account: &str) -> BTreeMap<String, String> {
    load_aliases(app, account)
}

fn set_alias(app: &App, auth: &KeyAuth, alias: &str, space: Option<&str>) -> Result<Value, Fail> {
    let valid = (2..=32).contains(&alias.len())
        && alias.chars().all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '-' || c == '_');
    if !valid {
        return fail("invalid_argument", "alias : 2 à 32 caractères, minuscules, chiffres, - et _");
    }
    if alias == JOURNAL || alias == INBOX {
        return fail("invalid_argument", format!("« {alias} » est réservé"));
    }
    let mut aliases = load_aliases(app, &auth.account);
    match space {
        Some(space) => {
            if space == JOURNAL {
                return fail("invalid_argument", "un alias ne peut pas viser l'espace journal");
            }
            let store = app.memory(&auth.account).ok_or(("store_unavailable", "magasin occupé".to_string()))?;
            let state = store.state().map_err(|e| ("internal_error", e.to_string()))?;
            if !live_space(&state, &auth.account, space) {
                return fail("space_not_found", format!("espace « {space} » inconnu ou retiré"));
            }
            if live_space(&state, &auth.account, alias) {
                return fail("invalid_argument", format!("« {alias} » est déjà le nom d'un espace : un alias ne peut pas le masquer"));
            }
            if !aliases.contains_key(alias) && aliases.len() >= ALIAS_LIMIT {
                return fail("invalid_argument", "trop d'alias");
            }
            aliases.insert(alias.to_string(), space.to_string());
        }
        None => {
            if aliases.remove(alias).is_none() {
                return fail("alias_not_found", alias);
            }
        }
    }
    let raw = serde_json::to_string(&aliases).map_err(|e| ("internal_error", e.to_string()))?;
    app.store
        .lock()
        .map_err(|_| ("store_unavailable", "magasin occupé".to_string()))?
        .set_setting(&format!("daily_aliases:{}", auth.account), &raw)
        .map_err(|e| ("internal_error", e.to_string()))?;
    Ok(json!({ "aliases": aliases }))
}

// ---------------------------------------------------------------------------------------------
// Page and derived notes in the state

fn page_source(date: &str) -> String {
    format!("mcp origin daily-page:{date}")
}

fn block_source(date: &str, id: &str) -> String {
    format!("mcp origin daily:{date}#{id}")
}

fn live(note: &Note) -> bool {
    matches!(note.status, NoteStatus::Active | NoteStatus::Confirmed)
}

fn find_page<'a>(state: &'a State, account: &str, date: &str) -> Option<&'a Note> {
    let source = page_source(date);
    state
        .notes
        .values()
        .filter(|n| n.account == account && n.space == JOURNAL && live(n) && n.source.as_deref() == Some(source.as_str()))
        .max_by_key(|n| (n.updated_at, n.last_seq))
}

/// The live derived notes of a date, with the block id each one comes from.
fn derived<'a>(state: &'a State, account: &str, date: &str) -> Vec<(String, &'a Note)> {
    let prefix = format!("mcp origin daily:{date}#");
    state
        .notes
        .values()
        .filter(|n| n.account == account && live(n))
        .filter_map(|n| {
            let id = n.source.as_deref()?.strip_prefix(prefix.as_str())?;
            Some((id.to_string(), n))
        })
        .collect()
}

fn previous_blocks(page: Option<&Note>) -> Vec<(String, String)> {
    let Some(page) = page else { return Vec::new() };
    blocks_of(&parse(&page.body))
        .into_iter()
        .filter_map(|b| Some((b.id.clone()?, b.content())))
        .collect()
}

struct Analysis {
    items: Vec<Item>,
    wants: Vec<Want>,
    /// For each block: its id, spaces and labels.
    routes: Vec<(String, Vec<String>, Vec<String>)>,
}

fn analyse(
    state: &State,
    account: &str,
    aliases: &BTreeMap<String, String>,
    text: &str,
    previous: &[(String, String)],
    page_id: &str,
) -> Result<Analysis, Fail> {
    let mut items = parse(text);
    if blocks_of(&items).len() > BLOCK_LIMIT {
        return fail("invalid_argument", format!("page trop longue : {BLOCK_LIMIT} blocs au plus"));
    }
    assign_ids(&mut items, previous);
    let router = Router { state, account, aliases };
    let mut wants = Vec::new();
    let mut routes = Vec::new();
    for block in blocks_of(&items) {
        let id = block.id.clone().unwrap_or_default();
        let content = block.content();
        let (spaces, labels) = router.route(&content);
        let mut tags = vec!["page-du-jour".to_string()];
        tags.extend(labels.iter().cloned());
        for space in &spaces {
            wants.push(Want { id: id.clone(), space: space.clone(), text: content.clone(), tags: tags.clone() });
        }
        routes.push((id, spaces, labels));
    }
    let _ = page_id;
    Ok(Analysis { items, wants, routes })
}

fn page_json(date: &str, page: Option<&Note>, analysis: &Analysis, derived: &[(String, &Note)]) -> Value {
    let blocks: Vec<Value> = blocks_of(&analysis.items)
        .iter()
        .zip(&analysis.routes)
        .map(|(block, (id, spaces, labels))| {
            let notes: Vec<Value> = derived
                .iter()
                .filter(|(block_id, _)| block_id == id)
                .map(|(_, note)| json!({ "space": note.space, "id": note.id }))
                .collect();
            json!({ "id": id, "text": block.content(), "spaces": spaces, "labels": labels, "notes": notes })
        })
        .collect();
    json!({
        "date": date,
        "exists": page.is_some(),
        "page_id": page.map(|p| p.id.clone()),
        "text": render(&analysis.items),
        "blocks": blocks,
        "version": page.map(|p| p.last_seq),
    })
}

/// A key sees the derived notes of the spaces it reads only.
fn hide_unreadable(result: &mut Value, auth: &KeyAuth) {
    if let Some(blocks) = result["blocks"].as_array_mut() {
        for block in blocks {
            if let Some(notes) = block["notes"].as_array_mut() {
                notes.retain(|n| n["space"].as_str().is_some_and(|s| auth.allows_space(s)));
            }
        }
    }
}

/// The page of a date: for the web page and `daily_read`. Needs the read grant on the journal.
pub fn read(app: &App, auth: &KeyAuth, date: &str) -> Result<Value, Fail> {
    if !auth.allows_space(JOURNAL) {
        return fail("space_not_allowed", format!("espace « {JOURNAL} »"));
    }
    let aliases = load_aliases(app, &auth.account);
    let store = app.memory(&auth.account).ok_or(("store_unavailable", "magasin occupé".to_string()))?;
    let state = store.state().map_err(|e| ("internal_error", e.to_string()))?;
    let page = find_page(&state, &auth.account, date);
    let previous = previous_blocks(page);
    let text = page.map(|p| p.body.as_str()).unwrap_or("");
    let analysis = analyse(&state, &auth.account, &aliases, text, &previous, "")?;
    let derived = derived(&state, &auth.account, date);
    let mut result = page_json(date, page, &analysis, &derived);
    hide_unreadable(&mut result, auth);
    Ok(result)
}

pub enum Edit {
    Replace(String),
    Append(String),
}

fn ensure_space(state: &State, account: &str, space: &str, now: i64, batch: &mut Vec<NewEvent>, done: &mut BTreeSet<String>) -> Result<(), Fail> {
    if live_space(state, account, space) || done.contains(space) {
        return Ok(());
    }
    if state.is_retired(account, space) {
        return fail("space_retired", format!("l'espace « {space} » est retiré : le recréer avec space_create"));
    }
    done.insert(space.to_string());
    batch.push(NewEvent {
        account: account.to_string(),
        space: space.to_string(),
        kind: EventKind::SpaceCreated,
        at: now,
        actor: "daily".to_string(),
        payload: json!({}),
    });
    Ok(())
}

fn note_event(account: &str, space: &str, kind: EventKind, at: i64, payload: &NotePayload) -> Result<NewEvent, Fail> {
    Ok(NewEvent {
        account: account.to_string(),
        space: space.to_string(),
        kind,
        at,
        actor: "daily".to_string(),
        payload: serde_json::to_value(payload).map_err(|e| ("internal_error", e.to_string()))?,
    })
}

/// Saves the page of a date and reconciles the derived notes: a new block creates a note, a
/// changed block supersedes its note, a removed block retires it, an unchanged block writes nothing.
pub fn save(app: &App, auth: &KeyAuth, date: &str, edit: Edit) -> Result<Value, Fail> {
    save_with_rows(app, auth, date, edit, &[])
}

/// `save` with base rows sent along (write rules of the destination spaces).
pub fn save_with_rows(app: &App, auth: &KeyAuth, date: &str, edit: Edit, specs: &[Value]) -> Result<Value, Fail> {
    if crate::civil::parse_date(date).is_none() {
        return fail("invalid_argument", "date : AAAA-MM-JJ, une vraie date");
    }
    if !auth.writes_space(JOURNAL) {
        return fail("space_not_allowed", format!("espace « {JOURNAL} » (écriture)"));
    }
    let account = auth.account.clone();
    let aliases = load_aliases(app, &account);
    let mut store = app.memory(&account).ok_or(("store_unavailable", "magasin occupé".to_string()))?;
    let internal = |e: arcula_core::Error| ("internal_error", e.to_string());
    let state = store.state().map_err(internal)?;
    let now = arcula_core::now();
    let page = find_page(&state, &account, date);
    let old_body = page.map(|p| p.body.clone()).unwrap_or_default();
    let text = match edit {
        Edit::Replace(text) => text,
        Edit::Append(extra) => {
            // A block already on the page is not added again: a retried append writes nothing new.
            let present: Vec<String> = previous_blocks(page).into_iter().map(|(_, text)| text).collect();
            let kept: Vec<Item> = parse(&extra)
                .into_iter()
                .filter(|item| match item {
                    Item::Block(block) => !present.contains(&block.content()),
                    Item::Gap(_) => true,
                })
                .collect();
            let extra = render(&kept);
            let base = old_body.trim_end();
            if extra.trim().is_empty() {
                old_body.clone()
            } else
            if base.is_empty() {
                extra
            } else {
                let last_is_bullet = base.lines().last().is_some_and(is_bullet);
                let first_is_bullet = extra.lines().next().is_some_and(|l| is_bullet(l.trim_end()));
                let glue = if last_is_bullet && first_is_bullet { "\n" } else { "\n\n" };
                format!("{base}{glue}{}", extra.trim_start_matches('\n'))
            }
        }
    };
    if text.len() > PAGE_LIMIT {
        return fail("invalid_argument", format!("page trop longue : {PAGE_LIMIT} octets au plus"));
    }
    let page_id = page.map(|p| p.id.clone()).unwrap_or_else(crate::compat::new_id);
    let previous = previous_blocks(page);
    let analysis = analyse(&state, &account, &aliases, &text, &previous, &page_id)?;
    let rendered = render(&analysis.items);

    let mut batch: Vec<NewEvent> = Vec::new();
    let mut created_spaces: BTreeSet<String> = BTreeSet::new();
    let mut warnings: Vec<Value> = Vec::new();
    ensure_space(&state, &account, JOURNAL, now, &mut batch, &mut created_spaces)?;

    let existing = derived(&state, &account, date);
    let rules_cfg = crate::rules::load(app, &account);
    let mut consumed = vec![false; specs.len()];
    let mut written_rows: Vec<Value> = Vec::new();
    let (mut created, mut superseded, mut retired, mut unchanged) = (0, 0, 0, 0);
    let mut wanted_keys: BTreeSet<(String, String)> = BTreeSet::new();
    for want in &analysis.wants {
        wanted_keys.insert((want.id.clone(), want.space.clone()));
        let current = existing.iter().find(|(id, n)| *id == want.id && n.space == want.space).map(|(_, n)| *n);
        let links = vec![page_id.clone()];
        if let Some(note) = current {
            if note.body == want.text && note.tags == want.tags && note.links == links {
                unchanged += 1;
                continue;
            }
        }
        if !auth.writes_space(&want.space) {
            return fail("space_not_allowed", format!("espace « {} » (écriture)", want.space));
        }
        ensure_space(&state, &account, &want.space, now, &mut batch, &mut created_spaces)?;
        warnings.extend(crate::compat::guard_text(app, &state, auth, &[want.space.as_str()], &want.text, false)?);
        let note_id = crate::compat::new_id();
        // A new block in a space with write rules needs its row; an edited block already had its note.
        if current.is_none() && auth.allows_space(&want.space) {
            let row_plan = crate::rules::plan(
                &state, auth, &want.space, rules_cfg.get(&want.space), &want.tags, specs, &mut consumed, false,
                &note_id, None, now, now,
            )?;
            batch.extend(row_plan.events);
            warnings.extend(row_plan.warnings);
            written_rows.extend(row_plan.rows);
        }
        let payload = NotePayload {
            note_id: Some(note_id),
            title: crate::compat::title_of(&want.text),
            body: want.text.clone(),
            tags: want.tags.clone(),
            links,
            source: Some(block_source(date, &want.id)),
            pinned: false,
            replaces: current.map(|n| n.id.clone()),
        };
        batch.push(note_event(&account, &want.space, EventKind::NoteCreated, now, &payload)?);
        if current.is_some() {
            superseded += 1;
        } else {
            created += 1;
        }
    }
    for (id, note) in &existing {
        if !wanted_keys.contains(&(id.clone(), note.space.clone())) {
            if !auth.writes_space(&note.space) {
                return fail("space_not_allowed", format!("espace « {} » (écriture)", note.space));
            }
            let payload = NotePayload { note_id: Some(note.id.clone()), ..Default::default() };
            batch.push(note_event(&account, &note.space, EventKind::NoteRetracted, now, &payload)?);
            retired += 1;
        }
    }

    let page_changed = page.is_none() || old_body != rendered;
    if page_changed {
        warnings.extend(crate::compat::guard_text(app, &state, auth, &[JOURNAL], &rendered, false)?);
        let payload = NotePayload {
            note_id: Some(page_id.clone()),
            title: date.to_string(),
            body: rendered.clone(),
            tags: vec!["page-du-jour".to_string()],
            links: Vec::new(),
            source: Some(page_source(date)),
            pinned: false,
            replaces: None,
        };
        let kind = if page.is_none() { EventKind::NoteCreated } else { EventKind::NoteUpdated };
        batch.push(note_event(&account, JOURNAL, kind, now, &payload)?);
    }

    if consumed.iter().any(|used| !used) {
        warnings.push(json!({ "code": "row_unused", "message": "A row sent with the call matched no new block that a write rule covers: it was not written." }));
    }
    let written = !batch.is_empty();
    if written {
        store.append_batch(batch).map_err(internal)?;
    }
    let fresh = store.state().map_err(internal)?;
    let page = find_page(&fresh, &account, date);
    let derived_now = derived(&fresh, &account, date);
    let mut result = page_json(date, page, &analysis, &derived_now);
    hide_unreadable(&mut result, auth);
    result["written"] = json!(written);
    result["created"] = json!(created);
    result["superseded"] = json!(superseded);
    result["retired"] = json!(retired);
    result["unchanged"] = json!(unchanged);
    if !written_rows.is_empty() {
        result["rows"] = json!(written_rows);
    }
    if !warnings.is_empty() {
        result["warnings"] = json!(warnings);
    }
    if !auth.allows_space(JOURNAL) {
        // A deposit shows nothing of the page: the counts only.
        result = json!({
            "date": date, "written": result["written"], "created": result["created"],
            "superseded": result["superseded"], "retired": result["retired"], "unchanged": result["unchanged"],
        });
        if !warnings.is_empty() {
            result["warnings"] = json!(warnings);
        }
    }
    Ok(result)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn blocks_are_paragraphs_and_bullets() {
        let items = parse("# Titre\n\n- un\n  suite\n- deux ^abcd1234\n\nUn paragraphe\nsur deux lignes\n\n1. trois\n");
        let blocks = blocks_of(&items);
        assert_eq!(blocks.len(), 4);
        assert_eq!(blocks[0].content(), "un\n  suite");
        assert_eq!(blocks[1].id.as_deref(), Some("abcd1234"));
        assert_eq!(blocks[2].content(), "Un paragraphe\nsur deux lignes");
        assert_eq!(blocks[3].content(), "1. trois");
    }

    #[test]
    fn render_round_trips_with_markers() {
        let mut items = parse("- a #x\n- b\n");
        assign_ids(&mut items, &[]);
        let text = render(&items);
        let again = parse(&text);
        let ids: Vec<_> = blocks_of(&again).iter().map(|b| b.id.clone()).collect();
        assert!(ids.iter().all(Option::is_some));
        assert_eq!(render(&again), text);
    }

    #[test]
    fn hashtags_skip_headings_numbers_and_inner_hashes() {
        assert_eq!(hashtags("# titre #Sante #12 a#b (#work) #sante."), vec!["sante", "work"]);
    }

    #[test]
    fn duplicated_markers_get_a_new_id() {
        let mut items = parse("- a ^abcd1234\n- b ^abcd1234\n");
        assign_ids(&mut items, &[]);
        let ids: Vec<_> = blocks_of(&items).iter().map(|b| b.id.clone().unwrap()).collect();
        assert_ne!(ids[0], ids[1]);
    }

    #[test]
    fn unmarked_text_reuses_the_id_of_the_same_earlier_text() {
        let mut items = parse("- a\n- b\n");
        assign_ids(&mut items, &[("id1".into(), "a".into()), ("id2".into(), "b".into())]);
        let ids: Vec<_> = blocks_of(&items).iter().map(|b| b.id.clone().unwrap()).collect();
        assert_eq!(ids, vec!["id1", "id2"]);
    }
}

// ---------------------------------------------------------------------------------------------
// Web page

pub mod web {
    use axum::extract::{Query, State};
    use axum::http::{HeaderMap, StatusCode};
    use axum::response::{IntoResponse, Redirect, Response};
    use axum::Form;
    use serde::Deserialize;
    use serde_json::Value;

    use super::{aliases_of, read, save, today, Edit, INBOX, JOURNAL};
    use crate::i18n::{self, Language};
    use crate::site::{csrf_ok, current_account, escape, page};
    use crate::App;

    #[derive(Deserialize)]
    pub struct DayQuery {
        #[serde(default)]
        pub date: Option<String>,
        #[serde(default)]
        pub saved: Option<String>,
    }

    #[derive(Deserialize)]
    pub struct SaveForm {
        #[serde(default)]
        pub csrf: String,
        #[serde(default)]
        pub date: String,
        #[serde(default)]
        pub text: String,
        /// The version of the page the editor was opened on.
        #[serde(default)]
        pub base: Option<String>,
    }

    #[derive(Deserialize)]
    pub struct AliasForm {
        #[serde(default)]
        pub csrf: String,
        #[serde(default)]
        pub alias: String,
        #[serde(default)]
        pub space: String,
    }

    const EXPIRED: &str = "<h1>Session expirée</h1><p>Votre session est ancienne. <a href=\"/\">Reconnectez-vous</a>, puis réessayez.</p>";

    fn shift(date: &str, days: i64) -> Option<String> {
        crate::civil::parse_date(date).map(|d| crate::civil::format_date(d + days))
    }

    fn known_words(app: &App, account: &str) -> (Vec<String>, std::collections::BTreeMap<String, String>) {
        let aliases = aliases_of(app, account);
        let spaces = app
            .memory(account)
            .and_then(|store| store.state().ok())
            .map(|state| {
                state
                    .spaces
                    .keys()
                    .filter(|(a, s)| a == account && !state.is_retired(a, s) && s != JOURNAL && s != INBOX)
                    .map(|(_, s)| s.clone())
                    .collect::<Vec<_>>()
            })
            .unwrap_or_default();
        (spaces, aliases)
    }

    fn render_page(app: &App, account: &str, date: &str, text: &str, message: &str, language: Language) -> Response {
        let auth = arcula_core::KeyAuth::local(account);
        let preview = match read(app, &auth, date) {
            Ok(value) => value,
            Err((code, detail)) => {
                let code_e = escape(code);
                let detail_e = escape(&detail);
                let message = language.format(
                    i18n::JOURNAL_READ_ERROR,
                    &[("code", code_e.as_str()), ("detail", detail_e.as_str())],
                );
                return page(
                    "Journal",
                    &format!("<h1>Journal du {}</h1><p class=\"card\">{}</p>", escape(date), message),
                )
                .into_response();
            }
        };
        let version = preview["version"].to_string();
        let (spaces, aliases) = known_words(app, account);
        let mut known: Vec<String> = spaces.clone();
        known.extend(aliases.keys().cloned());
        let vault_list = app
            .memory(account)
            .and_then(|store| store.state().ok())
            .map(|state| crate::vaults::vaults(&state, account, &aliases, &crate::vaults::config(app, account), &[JOURNAL]))
            .unwrap_or_default();
        // Only names the server resolves: an alias or a live space.
        let resolves = |name: &str| aliases.contains_key(name) || spaces.iter().any(|s| s == name);
        for vault in &vault_list {
            if resolves(&vault.name) {
                known.push(vault.name.clone());
                for (_, child) in &vault.children {
                    known.push(format!("{}/{}", vault.name, child));
                }
            }
        }
        known.sort();
        known.dedup();
        let chip = |tag: &str, label: &str| {
            format!("<button type=\"button\" class=\"btn quiet chip\" data-tag=\"{t}\">#{l}</button> ", t = escape(tag), l = escape(label))
        };
        let chips: String = vault_list
            .iter()
            .map(|vault| {
                let children: String = vault.children.iter().map(|(_, child)| chip(&format!("{}/{}", vault.name, child), child)).collect();
                format!("{}{}", chip(&vault.name, &vault.name), children)
            })
            .collect();
        let alias_rows: String = aliases
            .iter()
            .map(|(a, s)| {
                format!(
                    "<li>#{a} → {s} <form method=\"post\" action=\"/journal/alias\" style=\"display:inline\"><input type=\"hidden\" name=\"alias\" value=\"{a}\"><input type=\"hidden\" name=\"space\" value=\"\"><button type=\"submit\" class=\"btn quiet\">{remove}</button></form></li>",
                    a = escape(a),
                    s = escape(s),
                    remove = language.text(i18n::JOURNAL_REMOVE)
                )
            })
            .collect();
        let routing = {
            let mut rows = String::new();
            if let Some(blocks) = preview["blocks"].as_array() {
                for block in blocks {
                    let spaces: Vec<&str> =
                        block["spaces"].as_array().map(|a| a.iter().filter_map(Value::as_str).collect()).unwrap_or_default();
                    let labels: Vec<&str> =
                        block["labels"].as_array().map(|a| a.iter().filter_map(Value::as_str).collect()).unwrap_or_default();
                    let to = spaces.join(", ");
                    let note = if labels.is_empty() {
                        String::new()
                    } else {
                        language.format(i18n::JOURNAL_LABELS, &[("labels", &labels.join(" #"))])
                    };
                    let hint = if spaces == [INBOX] && !labels.is_empty() {
                        language.text(i18n::JOURNAL_INBOX_HINT).to_string()
                    } else {
                        String::new()
                    };
                    rows.push_str(&format!(
                        "<li><span class=\"muted\">→ {}</span>{}{} — {}</li>",
                        escape(&to),
                        escape(&note),
                        escape(hint),
                        escape(block["text"].as_str().unwrap_or(""))
                    ));
                }
            }
            if rows.is_empty() {
                format!("<li class=\"muted\">{}</li>", language.text(i18n::JOURNAL_NO_BLOCKS))
            } else {
                rows
            }
        };
        let prev = shift(date, -1).unwrap_or_default();
        let next = shift(date, 1).unwrap_or_default();
        let known_json = serde_json::to_string(&known).unwrap_or_else(|_| "[]".to_string());
        let message_html = if message.is_empty() { String::new() } else { format!("<p class=\"card\"><strong>{}</strong></p>", escape(message)) };
        let body = format!(
            r##"<h1>{title}</h1>
<p><a href="/journal?date={prev}">← {prev}</a> · <a href="/journal?date={today}">{today_label}</a> · <a href="/journal?date={next}">{next} →</a></p>
{message_html}
<form method="post" action="/journal">
  <input type="hidden" name="date" value="{date_e}">
  <input type="hidden" name="base" value="{version_e}">
  <textarea name="text" id="journal-text" rows="16" style="width:100%" aria-label="{page_aria}" data-known='{known_attr}'>{text_e}</textarea>
  <p class="muted">{help}</p>
  <div id="journal-chips">{chips}</div>
  <ul id="journal-suggest" role="listbox" aria-label="Suggestions" style="list-style:none;margin:0;padding:0"></ul>
  <p id="journal-unknown" class="muted" aria-live="polite"></p>
  <button type="submit" class="btn">{save_label}</button>
</form>
<div class="card"><h2>{routing_label}</h2><ul>{routing}</ul></div>
<div class="card"><h2>{alias_label}</h2><ul>{alias_rows}</ul>
<form method="post" action="/journal/alias"><label for="alias">{alias_input_label}</label> <input id="alias" name="alias" maxlength="32"> <label for="alias-space">{space_label}</label> <input id="alias-space" name="space" list="journal-spaces"> <datalist id="journal-spaces">{options}</datalist> <button type="submit" class="btn">{define_label}</button></form></div>
<script>
(function () {{
  var area = document.getElementById("journal-text");
  var known = JSON.parse(area.getAttribute("data-known") || "[]");
  var out = document.getElementById("journal-unknown");
  function check() {{
    var found = (area.value.match(/(^|\s|\()#([\p{{L}}\p{{N}}_\/-]+)/gu) || [])
      .map(function (m) {{ return m.replace(/^[\s(]*#/, "").toLowerCase(); }})
      .filter(function (w) {{ return !/^[\d\/]+$/.test(w) && known.indexOf(w) < 0 && known.indexOf(w.split("/")[0]) < 0; }});
    var uniq = found.filter(function (w, i) {{ return found.indexOf(w) === i; }});
    out.textContent = uniq.length ? "{inbox_js}" + uniq.join(" #") : "";
  }}
  var box = document.getElementById("journal-suggest");
  function suggest() {{
    box.innerHTML = "";
    var before = area.value.slice(0, area.selectionStart);
    var m = before.match(/(^|\s|\()#([\p{{L}}\p{{N}}_\/-]*)$/u);
    if (!m) return;
    var typed = m[2].toLowerCase();
    var starts = known.filter(function (w) {{ return w.indexOf(typed) === 0 && w !== typed; }});
    var inside = known.filter(function (w) {{ return w.indexOf(typed) > 0; }});
    starts.concat(inside).slice(0, 8).forEach(function (w) {{
      var li = document.createElement("li");
      var b = document.createElement("button");
      b.type = "button"; b.className = "btn quiet"; b.textContent = "#" + w;
      b.addEventListener("click", function () {{
        var at = area.selectionStart;
        var start = at - typed.length;
        area.value = area.value.slice(0, start) + w + " " + area.value.slice(at);
        area.focus(); area.selectionStart = area.selectionEnd = start + w.length + 1;
        box.innerHTML = ""; check();
      }});
      li.appendChild(b); box.appendChild(li);
    }});
  }}
  area.addEventListener("input", function () {{ check(); suggest(); }});
  document.querySelectorAll("#journal-chips .chip").forEach(function (b) {{
    b.addEventListener("click", function () {{
      var at = area.selectionStart;
      var tag = "#" + b.getAttribute("data-tag") + " ";
      area.value = area.value.slice(0, at) + tag + area.value.slice(area.selectionEnd);
      area.focus(); area.selectionStart = area.selectionEnd = at + tag.length; check();
    }});
  }});
  check();
}})();
</script>"##,
            date_e = escape(date),
            title = language.format(i18n::JOURNAL_TITLE, &[("date", &escape(date))]),
            prev = escape(&prev),
            next = escape(&next),
            today = escape(&today()),
            today_label = language.text(i18n::JOURNAL_TODAY),
            page_aria = language.format(i18n::JOURNAL_PAGE_ARIA, &[("date", &escape(date))]),
            help = language.text(i18n::JOURNAL_HELP),
            save_label = language.text(i18n::JOURNAL_SAVE),
            routing_label = language.text(i18n::JOURNAL_ROUTING),
            alias_label = language.text(i18n::JOURNAL_ALIAS),
            alias_input_label = language.text(i18n::JOURNAL_ALIAS_LABEL),
            space_label = language.text(i18n::JOURNAL_SPACE_LABEL),
            define_label = language.text(i18n::JOURNAL_DEFINE),
            inbox_js = language.text(i18n::JOURNAL_INBOX_JS),
            message_html = message_html,
            known_attr = escape(&known_json).replace('\'', "&#39;"),
            version_e = escape(&version),
            text_e = escape(text),
            chips = chips,
            routing = routing,
            alias_rows = if alias_rows.is_empty() { format!("<li class=\"muted\">{}</li>", language.text(i18n::JOURNAL_NO_ALIAS)) } else { alias_rows },
            options = spaces.iter().map(|s| format!("<option value=\"{}\">", escape(s))).collect::<String>(),
        );
        page("Journal", &body).into_response()
    }

    pub async fn journal_page(State(app): State<App>, headers: HeaderMap, Query(query): Query<DayQuery>) -> Response {
        let Some(account) = current_account(&app, &headers) else {
            return Redirect::to("/").into_response();
        };
        let date = query.date.filter(|d| crate::civil::parse_date(d).is_some()).unwrap_or_else(today);
        let language = Language::negotiate(&headers);
        let auth = arcula_core::KeyAuth::local(&account);
        let text = read(&app, &auth, &date).ok().and_then(|v| v["text"].as_str().map(str::to_string)).unwrap_or_default();
        let message = query.saved.unwrap_or_default();
        let message = match message.as_str() {
            "" => String::new(),
            "ok" => language.text(i18n::JOURNAL_SAVED).to_string(),
            other => other.chars().take(120).collect(),
        };
        render_page(&app, &account, &date, &text, &message, language)
    }

    pub async fn journal_save(State(app): State<App>, headers: HeaderMap, Form(form): Form<SaveForm>) -> Response {
        if !csrf_ok(&headers, &form.csrf) {
            return (StatusCode::FORBIDDEN, page("Sécurité", EXPIRED)).into_response();
        }
        let Some(account) = current_account(&app, &headers) else {
            return Redirect::to("/").into_response();
        };
        let language = Language::negotiate(&headers);
        let auth = arcula_core::KeyAuth::local(&account);
        if let Some(base) = &form.base {
            let current = read(&app, &auth, &form.date).ok().map(|v| v["version"].to_string());
            if current.as_deref().is_some_and(|c| c != base) {
                let date = if crate::civil::parse_date(&form.date).is_some() { form.date.clone() } else { today() };
                return render_page(
                    &app,
                    &account,
                    &date,
                    &form.text,
                    language.text(i18n::JOURNAL_CONFLICT),
                    language,
                );
            }
        }
        let outcome = save(&app, &auth, &form.date, Edit::Replace(form.text.clone()));
        match outcome {
            Ok(result) => {
                let summary = language.format(
                    i18n::JOURNAL_SAVE_SUMMARY,
                    &[
                        ("created", &result["created"].to_string()),
                        ("superseded", &result["superseded"].to_string()),
                        ("retired", &result["retired"].to_string()),
                        ("unchanged", &result["unchanged"].to_string()),
                    ],
                );
                let encoded: String = summary.bytes().map(|b| format!("%{b:02X}")).collect();
                Redirect::to(&format!("/journal?date={}&saved={}", form.date, encoded)).into_response()
            }
            // The text is shown again, not lost.
            Err((code, detail)) => {
                let date = if crate::civil::parse_date(&form.date).is_some() { form.date.clone() } else { today() };
                render_page(
                    &app,
                    &account,
                    &date,
                    &form.text,
                    &language.format(i18n::JOURNAL_SAVE_ERROR, &[("code", code), ("detail", detail.as_str())]),
                    language,
                )
            }
        }
    }

    pub async fn journal_alias(State(app): State<App>, headers: HeaderMap, Form(form): Form<AliasForm>) -> Response {
        if !csrf_ok(&headers, &form.csrf) {
            return (StatusCode::FORBIDDEN, page("Sécurité", EXPIRED)).into_response();
        }
        let Some(account) = current_account(&app, &headers) else {
            return Redirect::to("/").into_response();
        };
        let language = Language::negotiate(&headers);
        if !crate::site::is_owner(&app, &account) {
            return StatusCode::FORBIDDEN.into_response();
        }
        let auth = arcula_core::KeyAuth::local(&account);
        let space = form.space.trim();
        let outcome = super::set_alias(&app, &auth, &form.alias.trim().to_lowercase(), (!space.is_empty()).then_some(space));
        match outcome {
            Ok(_) => Redirect::to("/journal").into_response(),
            Err((code, detail)) => {
                let text = read(&app, &auth, &today()).ok().and_then(|v| v["text"].as_str().map(str::to_string)).unwrap_or_default();
                render_page(
                    &app,
                    &account,
                    &today(),
                    &text,
                    &language.format(i18n::JOURNAL_ALIAS_ERROR, &[("code", code), ("detail", detail.as_str())]),
                    language,
                )
            }
        }
    }
}
