//! Small, conservative janitor: it reports first, then retracts only exact
//! duplicates when asked to apply. Nothing is ever deleted from the journal.

use std::collections::BTreeMap;

use arcula_core::{now, EventKind, KeyAuth, NotePayload, NoteStatus, State};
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

fn signature(title: &str, body: &str) -> String {
    let title = title
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
        .to_lowercase();
    let body = body
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
        .to_lowercase();
    format!("{title}\u{1f}{body}")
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
    Ok(json!({
        "scanned": report.scanned,
        "duplicate_groups": report.duplicate_groups,
        "duplicate_notes": report.duplicate_notes,
        "empty_notes": report.empty_notes,
        "candidates": report.candidates,
        "help_url": "/aide",
    }))
}

pub fn run(app: &App, auth: &KeyAuth, apply: bool) -> Result<Value, String> {
    let mut store = app
        .memory(&auth.account)
        .ok_or_else(|| "store busy".to_string())?;
    let state = store.state().map_err(|error| error.to_string())?;
    let report = review(&state, &auth.account);
    let mut applied = 0;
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
        let at = now().to_string();
        if let Ok(meta) = app.store.lock() {
            let _ = meta.set_setting("janitor_last_run", &at);
        }
    }
    Ok(json!({
        "applied": applied,
        "scanned": report.scanned,
        "duplicate_groups": report.duplicate_groups,
        "duplicate_notes": report.duplicate_notes,
        "empty_notes": report.empty_notes,
        "candidates": report.candidates.len(),
    }))
}
