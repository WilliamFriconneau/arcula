// SPDX-License-Identifier: AGPL-3.0-only
use std::collections::BTreeMap;

use arcula_core::{Note, NoteStatus, State};
use serde::Serialize;

#[derive(Clone, Default, Serialize)]
pub struct SpaceStats {
    pub space: String,
    pub total: usize,
    pub text_bytes: usize,
    pub todo: usize,
    pub instructions: usize,
    pub etat: usize,
    pub reve: usize,
    pub sante: usize,
    pub notes: usize,
    pub active: usize,
    pub replaced: usize,
    pub retracted: usize,
    pub bases: usize,
    pub base_rows: usize,
    pub dashboards: usize,
}

#[derive(Clone, Default, Serialize)]
pub struct Stats {
    pub scope: String,
    pub total: usize,
    pub notes: usize,
    pub todo: usize,
    pub instructions: usize,
    pub etat: usize,
    pub reve: usize,
    pub sante: usize,
    pub plain: usize,
    pub active: usize,
    pub replaced: usize,
    pub retracted: usize,
    pub bases: usize,
    pub base_rows: usize,
    pub dashboards: usize,
    pub aliases: usize,
    pub text_bytes: usize,
    pub per_space: Vec<SpaceStats>,
}

pub fn kind_of(note: &Note) -> &'static str {
    let has = |tag: &str| note.tags.iter().any(|item| item == tag);
    if note.pinned || has("todo") {
        "todo"
    } else if has("instructions") {
        "instructions"
    } else if has("etat") || note.status == NoteStatus::Confirmed {
        "etat"
    } else if has("reve") {
        "reve"
    } else if has("sante") || has("symptome") || has("signe") {
        "sante"
    } else {
        "note"
    }
}

/// Live notes of one space (active or confirmed, without replaced versions or retracted
/// notes), in all and by type: the counts the space page shows in its header and its tabs.
#[derive(Clone, Copy, Default, Debug, PartialEq, Eq)]
pub struct LiveCounts {
    pub all: usize,
    pub notes: usize,
    pub todo: usize,
    pub instructions: usize,
    pub etat: usize,
    pub reve: usize,
    pub sante: usize,
}

pub fn live_counts(state: &State, account: &str, space: &str) -> LiveCounts {
    let mut counts = LiveCounts::default();
    for note in state.notes_in(account, space) {
        if !matches!(note.status, NoteStatus::Active | NoteStatus::Confirmed) {
            continue;
        }
        counts.all += 1;
        match kind_of(note) {
            "todo" => counts.todo += 1,
            "instructions" => counts.instructions += 1,
            "etat" => counts.etat += 1,
            "reve" => counts.reve += 1,
            "sante" => counts.sante += 1,
            _ => counts.notes += 1,
        }
    }
    counts
}

pub fn compute(state: &State, account: &str, space: Option<&str>) -> Stats {
    compute_filtered(state, account, space, &|_| true)
}

/// The counts of the spaces `allow` accepts only (a key limited to some spaces sees nothing of the others).
pub fn compute_filtered(state: &State, account: &str, space: Option<&str>, allow: &dyn Fn(&str) -> bool) -> Stats {
    let mut stats = Stats {
        scope: space.unwrap_or("tous les espaces").to_string(),
        ..Default::default()
    };
    let mut spaces: BTreeMap<String, SpaceStats> = BTreeMap::new();

    for note in state.notes.values() {
        if note.account != account {
            continue;
        }
        if space.is_some_and(|wanted| note.space != wanted) || !allow(&note.space) {
            continue;
        }
        let entry = spaces.entry(note.space.clone()).or_insert_with(|| SpaceStats {
            space: note.space.clone(),
            ..Default::default()
        });
        let bytes = note.title.len() + note.body.len();
        stats.notes += 1;
        stats.text_bytes += bytes;
        entry.total += 1;
        entry.text_bytes += bytes;
        match kind_of(note) {
            "todo" => {
                stats.todo += 1;
                entry.todo += 1;
            }
            "instructions" => {
                stats.instructions += 1;
                entry.instructions += 1;
            }
            "etat" => {
                stats.etat += 1;
                entry.etat += 1;
            }
            "reve" => {
                stats.reve += 1;
                entry.reve += 1;
            }
            "sante" => {
                stats.sante += 1;
                entry.sante += 1;
            }
            _ => {
                stats.plain += 1;
                entry.notes += 1;
            }
        }
        match note.status {
            NoteStatus::Active => {
                stats.active += 1;
                entry.active += 1;
            }
            NoteStatus::Replaced => {
                stats.replaced += 1;
                entry.replaced += 1;
            }
            NoteStatus::Retracted => {
                stats.retracted += 1;
                entry.retracted += 1;
            }
            NoteStatus::Confirmed => {
                stats.active += 1;
                entry.active += 1;
            }
        }
    }

    for base in state.bases.values() {
        if base.account != account || base.is_dropped() {
            continue;
        }
        if space.is_some_and(|wanted| base.space != wanted) || !allow(&base.space) {
            continue;
        }
        stats.bases += 1;
        stats.base_rows += base.rows.len();
        let entry = spaces.entry(base.space.clone()).or_insert_with(|| SpaceStats {
            space: base.space.clone(),
            ..Default::default()
        });
        entry.bases += 1;
        entry.base_rows += base.rows.len();
    }

    for dashboard in state.dashboards.values() {
        if dashboard.account != account {
            continue;
        }
        if space.is_some_and(|wanted| dashboard.space != wanted) || !allow(&dashboard.space) {
            continue;
        }
        stats.dashboards += 1;
        let entry = spaces
            .entry(dashboard.space.clone())
            .or_insert_with(|| SpaceStats {
                space: dashboard.space.clone(),
                ..Default::default()
            });
        entry.dashboards += 1;
    }

    if space.is_none() {
        stats.aliases = state.aliases.len();
    }

    stats.total = stats.notes + stats.bases + stats.dashboards;
    stats.per_space = spaces.into_values().collect();
    stats
}
