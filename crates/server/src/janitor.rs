// SPDX-License-Identifier: AGPL-3.0-only
//! Small, conservative janitor: it reports first, then retracts only exact
//! duplicates when asked to apply. Nothing is ever deleted from the journal.

use std::collections::BTreeMap;
use std::sync::{Arc, Mutex};

use arcula_core::{now, EventKind, KeyAuth, NewEvent, NotePayload, NoteStatus, State, UpdateConflict};
use serde_json::{json, Value};

use crate::App;

#[derive(Default, serde::Serialize)]
pub struct Report {
    pub scanned: usize,
    /// Notes proposed for retraction, with a reason.
    pub candidates: Vec<Value>,
    pub duplicate_notes: usize,
    pub duplicate_groups: usize,
    pub empty_notes: usize,
    pub applied: usize,
}

/// Same text once lower-cased, without accents or punctuation, spaces folded (title and body joined,
/// so a different split between the two does not hide a duplicate).
pub(crate) fn signature(title: &str, body: &str) -> String {
    let joined = format!("{title} {body}");
    let mut out = String::with_capacity(joined.len());
    for c in crate::rules::norm(&joined).chars() {
        out.push(if c.is_alphanumeric() { c } else { ' ' });
    }
    out.split_whitespace().collect::<Vec<_>>().join(" ")
}

pub fn review(state: &State, account: &str) -> Report {
    let mut report = Report::default();
    let mut groups: BTreeMap<String, Vec<(&str, &str, String)>> = BTreeMap::new();
    for note in state.notes.values() {
        if note.account != account || note.status != NoteStatus::Active {
            continue;
        }
        report.scanned += 1;
        if note.body.trim().is_empty() && note.tags.is_empty() && note.title.trim().is_empty() {
            report.empty_notes += 1;
            report.candidates.push(json!({
                "note_id": note.id,
                "space": note.space,
                "title": note.title,
                "reason": "note vide",
            }));
            continue;
        }
        groups.entry(note.space.clone()).or_default().push((
            &note.id,
            &note.space,
            signature(&note.title, &note.body),
        ));
    }

    for notes in groups.values() {
        let mut by_signature: BTreeMap<&str, Vec<&(&str, &str, String)>> = BTreeMap::new();
        for note in notes {
            by_signature.entry(note.2.as_str()).or_default().push(note);
        }
        for duplicates in by_signature.values() {
            if duplicates.len() < 2 {
                continue;
            }
            report.duplicate_groups += 1;
            // Keep the first note by id so the choice stays stable.
            let mut ordered = duplicates.clone();
            ordered.sort_by(|a, b| a.0.cmp(b.0));
            for (id, space, _) in ordered.into_iter().skip(1) {
                report.duplicate_notes += 1;
                report.candidates.push(json!({
                    "note_id": id,
                    "space": space,
                    "reason": "doublon exact",
                }));
            }
        }
    }
    report
}

/// Form used to compare names: lowercase, no accents, `_` and spaces as `-`.
fn normalized(name: &str) -> String {
    name.to_lowercase()
        .chars()
        .map(|c| match c {
            'à' | 'â' | 'ä' => 'a',
            'é' | 'è' | 'ê' | 'ë' => 'e',
            'î' | 'ï' => 'i',
            'ô' | 'ö' => 'o',
            'ù' | 'û' | 'ü' => 'u',
            'ç' => 'c',
            '_' | ' ' => '-',
            other => other,
        })
        .collect()
}

/// Deterministic proposals about spaces and tags outside the tree. Nothing is changed or
/// deleted: each finding is a proposal for the review (attach to a node, or add an alias).
/// The vaults and the FR/EN synonyms (`tag_synonyms:{account}`, variant to name) live in the
/// database, not in the code.
pub fn tag_findings(app: &App, state: &State, account: &str) -> Vec<Value> {
    let aliases = crate::daily::aliases_of(app, account);
    let configured = crate::vaults::config(app, account);
    let synonyms: BTreeMap<String, String> = app
        .store
        .lock()
        .ok()
        .and_then(|meta| meta.setting(&format!("tag_synonyms:{account}")).ok().flatten())
        .and_then(|raw| serde_json::from_str(&raw).ok())
        .unwrap_or_default();
    let live: Vec<&String> = state
        .spaces
        .keys()
        .filter(|(owner, space)| owner == account && !state.is_retired(account, space))
        .map(|(_, space)| space)
        .collect();
    let mut findings: Vec<Value> = Vec::new();

    // Spaces that do not reach any vault.
    if !configured.is_empty() {
        let roots: Vec<&str> = configured.iter().map(|e| e.space.as_str()).collect();
        for space in &live {
            let mut node = space.as_str();
            let mut steps = 0;
            let attached = loop {
                if roots.contains(&node) {
                    break true;
                }
                match state.spaces.get(&(account.to_string(), node.to_string())).and_then(|s| s.parent.as_deref()) {
                    Some(parent) if steps < 64 => {
                        node = parent;
                        steps += 1;
                    }
                    _ => break false,
                }
            };
            if !attached && space.as_str() != "journal" && space.as_str() != "inbox" {
                findings.push(json!({ "kind": "space_outside_tree", "space": space, "proposal": "rattacher à un coffre (space_move)" }));
            }
        }
    }

    // Names that differ only by case, accents or separators, or by a known FR/EN synonym.
    let mut names: BTreeMap<String, Vec<String>> = BTreeMap::new();
    for space in &live {
        names.entry(normalized(space)).or_default().push((*space).clone());
    }
    for alias in aliases.keys() {
        names.entry(normalized(alias)).or_default().push(alias.clone());
    }
    for alias in aliases.keys() {
        if live.iter().any(|space| space.as_str() == alias) {
            findings.push(json!({ "kind": "alias_shadows_space", "name": alias, "proposal": "retirer l'alias ou renommer l'espace" }));
        }
    }
    for (form, group) in &names {
        let mut distinct = group.clone();
        distinct.sort();
        distinct.dedup();
        // Already settled: every alias of the group points at a member of the group.
        let settled = distinct.iter().all(|name| aliases.get(name).is_none_or(|target| distinct.contains(target)))
            && distinct.iter().any(|name| live.iter().any(|space| space.as_str() == name));
        if distinct.len() > 1 && !settled {
            findings.push(json!({ "kind": "name_variants", "form": form, "names": distinct, "proposal": "alias vers un seul nom" }));
        }
    }

    // Free tags: known (space, alias, path under a known name, synonym) or proposed to the review.
    let mut counts: BTreeMap<String, usize> = BTreeMap::new();
    for note in state.notes.values().filter(|n| n.account == account && n.status == NoteStatus::Active) {
        for tag in &note.tags {
            *counts.entry(tag.clone()).or_default() += 1;
        }
    }
    for (tag, count) in counts {
        if tag == "page-du-jour" {
            continue;
        }
        let form = normalized(&tag);
        let head = form.split('/').next().unwrap_or("").to_string();
        let known = |name: &str| aliases.contains_key(name) || live.iter().any(|space| space.as_str() == name);
        if known(&tag) || known(&head) {
            if form != tag {
                let proposal = if known(&form) { "utiliser la forme connue" } else { "créer un alias pour cette variante" };
                findings.push(json!({ "kind": "tag_variant", "tag": tag, "notes": count, "canonical": known(&form).then_some(form), "proposal": proposal }));
            }
        } else if let Some(canonical) = synonyms.get(&form) {
            findings.push(json!({ "kind": "tag_synonym", "tag": tag, "notes": count, "canonical": canonical, "proposal": "alias vers le nom canonique" }));
        } else {
            findings.push(json!({ "kind": "tag_outside_tree", "tag": tag, "notes": count, "proposal": "rattacher à un nœud ou laisser en étiquette libre" }));
        }
    }
    findings
}

pub fn status(app: &App, auth: &KeyAuth) -> Result<Value, String> {
    let store = app
        .memory(&auth.account)
        .ok_or_else(|| "store busy".to_string())?;
    let state = store.state().map_err(|error| error.to_string())?;
    let report = review(&state, &auth.account);
    let last_run_at = app
        .store
        .lock()
        .ok()
        .and_then(|meta| meta.setting("janitor_last_run").ok().flatten())
        .and_then(|value| value.parse::<i64>().ok());
    Ok(json!({
        "last_run_at": last_run_at,
        "duplicate_groups": report.duplicate_groups,
        "duplicate_notes": report.duplicate_notes,
        "empty_notes": report.empty_notes,
        "pending_notes": report.candidates.len(),
    }))
}

pub fn reverify(app: &App, auth: &KeyAuth) -> Result<Value, String> {
    let store = app
        .memory(&auth.account)
        .ok_or_else(|| "store busy".to_string())?;
    let state = store.state().map_err(|error| error.to_string())?;
    let report = review(&state, &auth.account);
    let tag_proposals = tag_findings(app, &state, &auth.account);
    Ok(json!({
        "scanned": report.scanned,
        "duplicate_groups": report.duplicate_groups,
        "duplicate_notes": report.duplicate_notes,
        "empty_notes": report.empty_notes,
        "candidates": report.candidates,
        "tag_proposals": tag_proposals,
        "help_url": "/aide",
    }))
}

/// Proposals written per critical section (one transaction, then the store lock is released).
pub const PROPOSAL_CHUNK: usize = 200;

// A refresh releases the store lock between batches. Serialize rebuilds of
// the same account so one cannot clear the proposals another is rebuilding.
fn proposal_refresh_lock(app: &App, account: &str) -> Arc<Mutex<()>> {
    lock_recovering(&app.proposal_refresh_locks)
        .entry(account.to_owned())
        .or_default()
        .clone()
}

/// Take the refresh lock even after a panic poisoned it: a single failed refresh
/// must not disable every later one for the life of the server.
fn lock_recovering<T>(mutex: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    match mutex.lock() {
        Ok(guard) => guard,
        Err(poisoned) => poisoned.into_inner(),
    }
}

/// Build proposals from the current memory, without changing any note.
pub fn propose(app: &App, auth: &KeyAuth) -> Result<Value, String> {
    let store = app
        .memory(&auth.account)
        .ok_or_else(|| "memory unavailable".to_string())?;
    let state = store.state().map_err(|error| error.to_string())?;
    drop(store);
    let report = review(&state, &auth.account);

    // 1. Everything is computed first, without touching the shared store lock.
    let mut rows: Vec<(&'static str, String, String, Value)> = Vec::new();
    for candidate in &report.candidates {
        rows.push((
            "retract",
            candidate["space"].as_str().unwrap_or("inbox").to_string(),
            candidate["note_id"].as_str().unwrap_or("").to_string(),
            candidate.clone(),
        ));
    }

    // Same tag on two notes: propose a link between them, once per pair.
    let mut by_tag: std::collections::BTreeMap<String, Vec<(String, String, String)>> =
        std::collections::BTreeMap::new();
    for note in state.notes.values() {
        if note.account != auth.account || note.status != arcula_core::NoteStatus::Active {
            continue;
        }
        for tag in &note.tags {
            by_tag.entry(tag.clone()).or_default().push((
                note.space.clone(),
                note.id.clone(),
                note.title.clone(),
            ));
        }
    }
    let mut links = 0usize;
    for (tag, notes) in by_tag {
        if notes.len() < 2 {
            continue;
        }
        let (space, source, source_title) = &notes[0];
        for (other_space, other, other_title) in notes.iter().skip(1).take(20) {
            if other_space != space {
                continue;
            }
            rows.push((
                "link",
                space.clone(),
                source.clone(),
                json!({
                    "tag": tag,
                    "target": other,
                    "target_title": other_title,
                    "source_title": source_title,
                }),
            ));
            links += 1;
        }
    }

    // A note with no tag: propose the tag of its space.
    let mut tags = 0usize;
    for note in state.notes.values() {
        if note.account != auth.account
            || note.status != arcula_core::NoteStatus::Active
            || !note.tags.is_empty()
        {
            continue;
        }
        rows.push(("tag", note.space.clone(), note.id.clone(), json!({ "tag": note.space.clone() })));
        tags += 1;
    }

    // A note with no title but a body: propose a title from its first line.
    let mut titles = 0usize;
    for note in state.notes.values() {
        if note.account != auth.account
            || note.status != arcula_core::NoteStatus::Active
            || !note.title.trim().is_empty()
            || note.body.trim().is_empty()
        {
            continue;
        }
        let proposed = crate::compat::title_of(&note.body);
        if proposed == "Sans titre" {
            continue;
        }
        rows.push(("title", note.space.clone(), note.id.clone(), json!({ "title": proposed })));
        titles += 1;
    }

    // 2. Writes: short critical sections. The lock is released between chunks, and each
    // chunk is a single transaction (one disk sync instead of one per proposal).
    let refresh_lock = proposal_refresh_lock(app, &auth.account);
    let _refresh = lock_recovering(&refresh_lock);
    loop {
        let meta = app.store.lock().map_err(|_| "store busy".to_string())?;
        let removed = meta.clear_proposals_batch(&auth.account, PROPOSAL_CHUNK as u32)
            .map_err(|error| error.to_string())?;
        drop(meta);
        if removed < PROPOSAL_CHUNK {
            break;
        }
        std::thread::yield_now();
    }
    for chunk in rows.chunks(PROPOSAL_CHUNK) {
        let meta = app.store.lock().map_err(|_| "store busy".to_string())?;
        meta.add_proposals(&auth.account, chunk)
            .map_err(|error| error.to_string())?;
        drop(meta);
        std::thread::yield_now();
    }
    // The list was rebuilt from scratch: every proposal written is pending (no second lock).
    let pending = rows.len();
    Ok(json!({
        "links": links,
        "tags": tags,
        "titles": titles,
        "retractions": report.candidates.len(),
        "pending": pending,
    }))
}

/// Accept or refuse one proposal. Accepting writes an event; refusing writes nothing.
pub fn decide(app: &App, auth: &KeyAuth, id: &str, accept: bool) -> Result<Value, String> {
    let meta = app.store.lock().map_err(|_| "store busy".to_string())?;
    let Some((kind, space, note_id, payload, status)) = meta
        .proposal(&auth.account, id)
        .map_err(|error| error.to_string())?
    else {
        return Ok(json!({ "error": "proposition introuvable" }));
    };
    if status != "propose" {
        return Ok(json!({ "error": "proposition déjà traitée" }));
    }
    if !accept {
        let _ = meta.set_proposal_status(&auth.account, id, "refuse");
        return Ok(json!({ "status": "refuse" }));
    }
    let mut store = app
        .memory(&auth.account)
        .ok_or_else(|| "memory unavailable".to_string())?;
    let state = store.state().map_err(|error| error.to_string())?;
    let Some(note) = state.note(&auth.account, &space, &note_id) else {
        return Ok(json!({ "error": "note introuvable" }));
    };
    let mut tags = note.tags.clone();
    let mut links = note.links.clone();
    let mut title = note.title.clone();
    let mut kind_event = EventKind::NoteUpdated;
    match kind.as_str() {
        "link" => {
            if let Some(target) = payload.get("target").and_then(|value| value.as_str()) {
                if !links.iter().any(|link| link == target) {
                    links.push(target.to_string());
                }
            }
        }
        "tag" => {
            if let Some(tag) = payload.get("tag").and_then(|value| value.as_str()) {
                if !tags.iter().any(|existing| existing == tag) {
                    tags.push(tag.to_string());
                }
            }
        }
        "title" => {
            if let Some(new_title) = payload.get("title").and_then(|value| value.as_str()) {
                if title.trim().is_empty() && !new_title.trim().is_empty() {
                    title = new_title.to_string();
                }
            }
        }
        "retract" => kind_event = EventKind::NoteRetracted,
        _ => {}
    }
    let payload = NotePayload {
        note_id: Some(note_id.clone()),
        title,
        body: note.body.clone(),
        tags,
        links,
        source: note.source.clone(),
        pinned: note.pinned,
        replaces: note.replaces.clone(),
    };
    if kind_event == EventKind::NoteRetracted {
        let body = serde_json::to_value(payload).map_err(|error| error.to_string())?;
        store
            .append(&auth.account, &space, EventKind::NoteRetracted, "janitor", body)
            .map_err(|error| error.to_string())?;
    } else {
        // An edit re-checks under the write lock: a concurrent retract must
        // not turn the edit into a reanimation of a retracted note (a fork in
        // the chain).
        store
            .update_note_checked(
                &auth.account,
                &space,
                &note_id,
                "janitor",
                now(),
                EventKind::NoteUpdated,
                &payload,
                false,
            )
            .map_err(|e| match e {
                arcula_core::Error::Update(UpdateConflict::NotFound) => "note introuvable".to_string(),
                arcula_core::Error::Update(UpdateConflict::NotLive) => {
                    "note retirée ou remplacée".to_string()
                }
                arcula_core::Error::Update(UpdateConflict::Replaced) => {
                    "la note a déjà une version vivante".to_string()
                }
                other => other.to_string(),
            })?;
    }
    let _ = meta.set_proposal_status(&auth.account, id, "accepte");
    Ok(json!({ "status": "accepte" }))
}

/// Actor of the events written by the tag-synonym pass: `janitor:tag-synonym:<batch>`. The
/// journal alone is enough to find, list and revert a batch; nothing is ever erased.
const SYNONYM_ACTOR: &str = "janitor:tag-synonym:";

fn is_live(note: &arcula_core::Note) -> bool {
    matches!(note.status, NoteStatus::Active | NoteStatus::Confirmed)
}

fn payload_with_tags(note: &arcula_core::Note, tags: Vec<String>) -> NotePayload {
    NotePayload {
        note_id: Some(note.id.clone()),
        title: note.title.clone(),
        body: note.body.clone(),
        tags,
        links: note.links.clone(),
        source: note.source.clone(),
        pinned: note.pinned,
        replaces: note.replaces.clone(),
    }
}

fn tag_event(note: &arcula_core::Note, batch: &str, tags: Vec<String>) -> Result<NewEvent, String> {
    Ok(NewEvent {
        account: note.account.clone(),
        space: note.space.clone(),
        kind: EventKind::NoteUpdated,
        at: now(),
        actor: format!("{SYNONYM_ACTOR}{batch}"),
        payload: serde_json::to_value(payload_with_tags(note, tags)).map_err(|e| e.to_string())?,
    })
}

/// Tags to rewrite: those the review classifies as a known synonym (variant to name).
fn synonym_plan(app: &App, state: &State, account: &str) -> BTreeMap<String, String> {
    tag_findings(app, state, account)
        .into_iter()
        .filter(|f| f["kind"] == "tag_synonym")
        .filter_map(|f| Some((f["tag"].as_str()?.to_string(), f["canonical"].as_str()?.to_string())))
        .collect()
}

/// New tag list with `from` replaced by `to`, in place, without duplicates.
fn swapped(tags: &[String], plan: &BTreeMap<String, String>) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    for tag in tags {
        let tag = plan.get(tag).unwrap_or(tag);
        if !out.contains(tag) {
            out.push(tag.clone());
        }
    }
    out
}

/// Rewrites the synonym tags of live notes, as one atomic batch of ordinary update events.
fn apply_synonyms(store: &mut arcula_core::Store, state: &State, plan: &BTreeMap<String, String>, account: &str) -> Result<Value, String> {
    if plan.is_empty() {
        return Ok(json!({ "batch": null, "notes": 0, "tags": [] }));
    }
    let batch = now().to_string();
    let mut events = Vec::new();
    for note in state.notes.values().filter(|n| n.account == account && is_live(n)) {
        let tags = swapped(&note.tags, plan);
        if tags != note.tags {
            events.push(tag_event(note, &batch, tags)?);
        }
    }
    let notes = events.len();
    if notes > 0 {
        store.append_batch(events).map_err(|e| e.to_string())?;
    }
    let tags: Vec<Value> = plan.iter().map(|(from, to)| json!({ "from": from, "to": to })).collect();
    Ok(json!({ "batch": (notes > 0).then_some(batch), "notes": notes, "tags": tags }))
}

/// Reverts tag-synonym batches from the journal. `which` is a batch id or an old tag name
/// (every batch that rewrote it). A note edited since keeps its other changes: only the
/// swapped tag goes back. Notes that are not live are left alone.
fn undo_synonyms(store: &mut arcula_core::Store, account: &str, which: &str) -> Result<Value, String> {
    let events = store.events().map_err(|e| e.to_string())?;
    let state = store.state().map_err(|e| e.to_string())?;
    let mut last: BTreeMap<String, Vec<String>> = BTreeMap::new();
    // note id -> (batch, tags before, tags after) of its latest matching rewrite
    let mut rewrites: BTreeMap<String, (String, Vec<String>, Vec<String>)> = BTreeMap::new();
    for event in events.iter().filter(|e| e.account == account) {
        if !matches!(event.kind, EventKind::NoteCreated | EventKind::NoteUpdated) {
            continue;
        }
        let Ok(payload) = serde_json::from_value::<NotePayload>(event.payload.clone()) else { continue };
        let Some(id) = payload.note_id.clone() else { continue };
        if let Some(batch) = event.actor.strip_prefix(SYNONYM_ACTOR) {
            let before = last.get(&id).cloned().unwrap_or_default();
            let swapped_out = before.iter().any(|t| !payload.tags.contains(t));
            let removed: Vec<&String> = before.iter().filter(|t| !payload.tags.contains(t)).collect();
            if swapped_out && (batch == which || removed.iter().any(|t| t.as_str() == which)) {
                rewrites.insert(id.clone(), (batch.to_string(), before, payload.tags.clone()));
            }
        }
        last.insert(id, payload.tags);
    }
    let mut out = Vec::new();
    let (mut reverted, mut skipped) = (0, 0);
    let batch = format!("undo-{}", now());
    for (id, (_, before, after)) in &rewrites {
        let Some(note) = state.notes.values().find(|n| n.account == account && n.id == *id) else { continue };
        if !is_live(note) {
            skipped += 1;
            continue;
        }
        let restored: Vec<String> = if note.tags == *after {
            before.clone()
        } else {
            // Edited since: put back the old tags that the pass removed, drop the ones it added.
            let mut tags: Vec<String> = note.tags.iter().filter(|t| !after.contains(t) || before.contains(t)).cloned().collect();
            for old in before {
                if !tags.contains(old) {
                    tags.push(old.clone());
                }
            }
            tags
        };
        if restored != note.tags {
            out.push(tag_event(note, &batch, restored)?);
            reverted += 1;
        }
    }
    if !out.is_empty() {
        store.append_batch(out).map_err(|e| e.to_string())?;
    }
    Ok(json!({ "undone": reverted, "skipped_not_live": skipped, "matched": rewrites.len() }))
}

pub fn run(app: &App, auth: &KeyAuth, apply: bool) -> Result<Value, String> {
    run_with(app, auth, apply, None)
}

/// `undo`: a batch id or an old tag name; reverts the tag-synonym pass instead of running it.
pub fn run_with(app: &App, auth: &KeyAuth, apply: bool, undo: Option<&str>) -> Result<Value, String> {
    let mut store = app
        .memory(&auth.account)
        .ok_or_else(|| "store busy".to_string())?;
    if let Some(which) = undo.map(str::trim).filter(|w| !w.is_empty()) {
        return undo_synonyms(&mut store, &auth.account, which);
    }
    let state = store.state().map_err(|error| error.to_string())?;
    let report = review(&state, &auth.account);
    let mut applied = 0;
    let mut synonyms = json!(null);
    if apply {
        for candidate in &report.candidates {
            let note_id = candidate["note_id"].as_str().unwrap_or_default();
            let space = candidate["space"].as_str().unwrap_or_default();
            let payload = serde_json::to_value(NotePayload {
                note_id: Some(note_id.to_string()),
                ..Default::default()
            })
            .map_err(|error| error.to_string())?;
            store
                .append(
                    &auth.account,
                    space,
                    EventKind::NoteRetracted,
                    "janitor",
                    payload,
                )
                .map_err(|error| error.to_string())?;
            applied += 1;
        }
        // Tags after the duplicates, on the fresh state: a retracted duplicate is not rewritten.
        let fresh = store.state().map_err(|error| error.to_string())?;
        let plan = synonym_plan(app, &fresh, &auth.account);
        synonyms = apply_synonyms(&mut store, &fresh, &plan, &auth.account)?;
        let at = now().to_string();
        if let Ok(meta) = app.store.lock() {
            let _ = meta.set_setting("janitor_last_run", &at);
        }
    } else {
        let plan = synonym_plan(app, &state, &auth.account);
        let notes = state.notes.values().filter(|n| n.account == auth.account && is_live(n) && swapped(&n.tags, &plan) != n.tags).count();
        synonyms = json!({ "batch": null, "notes": notes, "dry_run": true });
    }
    Ok(json!({
        "applied": applied,
        "scanned": report.scanned,
        "duplicate_groups": report.duplicate_groups,
        "duplicate_notes": report.duplicate_notes,
        "empty_notes": report.empty_notes,
        "candidates": report.candidates.len(),
        "tag_synonyms": synonyms,
    }))
}


/// Pure decision used by the inactivity trigger and by its tests.
pub fn should_run(
    enabled: bool,
    minutes: i64,
    last_activity: i64,
    last_run: i64,
    now: i64,
) -> bool {
    enabled
        && minutes > 0
        && now.saturating_sub(last_activity) >= minutes * 60
        && last_run < last_activity
}

/// Quiet time after the last ingestion batch, and minimum gap between two runs, in seconds.
pub const INGEST_QUIET: i64 = 120;
pub const INGEST_MIN_GAP: i64 = 600;

/// Pure decision of the end-of-batch trigger: enabled, a batch since the last run, the batch
/// series over (quiet), and the per-account rate limit respected.
pub fn should_run_after_ingest(enabled: bool, last_ingest: i64, last_run: i64, now: i64) -> bool {
    enabled
        && last_ingest > last_run
        && now.saturating_sub(last_ingest) >= INGEST_QUIET
        && now.saturating_sub(last_run.min(now)) >= INGEST_MIN_GAP
}

impl App {
    /// Runs the janitor proposals (never an automatic retraction) shortly after a health
    /// ingestion series ended, at most once per `INGEST_MIN_GAP` per account. The key that
    /// deposited has no janitor right: the server decides, on its own ticker.
    pub fn janitor_ingest_tick(&self) {
        let (enabled, accounts) = {
            let Ok(meta) = self.store.lock() else {
                return;
            };
            let enabled = meta.setting("janitor_enabled").ok().flatten().as_deref() == Some("1");
            (enabled, meta.accounts().unwrap_or_default())
        };
        // Same scope as the inactivity trigger: the owner account only; the janitor setting is global.
        let owner = self.store.lock().ok().and_then(|meta| meta.owner().ok().flatten());
        for account in accounts.into_iter().filter(|account| Some(account) == owner.as_ref()) {
            let (last_ingest, last_run) = {
                let Ok(meta) = self.store.lock() else {
                    return;
                };
                let read = |key: String| {
                    meta.setting(&key).ok().flatten().and_then(|value| value.parse::<i64>().ok()).unwrap_or(0)
                };
                (read(format!("janitor_ingest_at:{account}")), read(format!("janitor_ingest_run:{account}")))
            };
            if !should_run_after_ingest(enabled, last_ingest, last_run, now()) {
                continue;
            }
            // Stamp the start BEFORE the work: a run killed midway must not restart at once
            // on the next boot (restart loop). A batch that lands during the run stays pending.
            let started = now();
            if let Ok(meta) = self.store.lock() {
                let _ = meta.set_setting(&format!("janitor_ingest_run:{account}"), &started.to_string());
                // The inactivity trigger must not redo the same work right after.
                let _ = meta.set_setting("janitor_last_run", &started.to_string());
            }
            let _ = propose(self, &KeyAuth::local(&account));
        }
    }

    /// One tick of the inactivity trigger: runs the janitor at most once per
    /// inactivity period, for the owner account.
    pub fn janitor_tick(&self) {
        self.janitor_ingest_tick();
        let (enabled, minutes, last_activity, last_run, account) = {
            let Ok(meta) = self.store.lock() else {
                return;
            };
            let enabled = meta.setting("janitor_enabled").ok().flatten().as_deref() == Some("1");
            let minutes = meta
                .setting("janitor_inactivity_minutes")
                .ok()
                .flatten()
                .and_then(|value| value.parse::<i64>().ok())
                .unwrap_or(30);
            let last_activity = meta
                .setting("janitor_last_activity")
                .ok()
                .flatten()
                .and_then(|value| value.parse::<i64>().ok())
                .unwrap_or(0);
            let last_run = meta
                .setting("janitor_last_run")
                .ok()
                .flatten()
                .and_then(|value| value.parse::<i64>().ok())
                .unwrap_or(0);
            let account = meta.owner().ok().flatten();
            (enabled, minutes, last_activity, last_run, account)
        };
        let Some(account) = account else {
            return;
        };
        if !should_run(enabled, minutes, last_activity, last_run, now()) {
            return;
        }
        let auth = KeyAuth::local(&account);
        // Start stamped before the work (see `janitor_ingest_tick`).
        if let Ok(meta) = self.store.lock() {
            let _ = meta.set_setting("janitor_last_run", &now().to_string());
        }
        let _ = propose(self, &auth);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn refreshes_only_block_others_for_the_same_account() {
        let dir = tempfile::tempdir().unwrap();
        let store = arcula_core::Store::open(&dir.path().join("test.db")).unwrap();
        let app = App::with_public(store, false);

        let first = proposal_refresh_lock(&app, "account-a");
        let _held = lock_recovering(&first);
        let same = proposal_refresh_lock(&app.clone(), "account-a");
        assert!(matches!(
            same.try_lock(),
            Err(std::sync::TryLockError::WouldBlock)
        ));
        let other = proposal_refresh_lock(&app, "account-b");
        assert!(
            other.try_lock().is_ok(),
            "an independent account must be able to refresh"
        );
    }

    #[test]
    fn a_panicked_refresh_does_not_disable_the_next_one() {
        let once = Mutex::new(0);
        let panicked = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            let _held = lock_recovering(&once);
            panic!("refresh failed");
        }));
        assert!(panicked.is_err());
        let guard = lock_recovering(&once);
        assert_eq!(*guard, 0);
    }
}
