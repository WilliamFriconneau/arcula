// SPDX-License-Identifier: AGPL-3.0-only
//! Write-time checks: an identical note is not written twice, a very close one is reported,
//! and a tag that drifts from an existing one is noticed. The checks only read the state of
//! the account while its write lock is held, so two writers cannot both pass them.

use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};

use arcula_core::{NoteStatus, State};
use serde_json::{json, Value};

use crate::App;

/// Share of words two bodies must have in common to be called very close.
const SIMILAR_RATIO: f64 = 0.8;
/// Bodies shorter than this many words are only compared by their title.
const SIMILAR_MIN_WORDS: usize = 6;
/// Most ids named in a "similar" answer.
const SIMILAR_LIMIT: usize = 5;

struct Candidate {
    id: String,
    title: String,
    words: HashSet<String>,
    tags: BTreeSet<String>,
}

/// The live notes of one space, ready to be compared with a note about to be written.
pub(crate) struct SpaceIndex {
    by_signature: HashMap<String, String>,
    items: Vec<Candidate>,
}

fn words_of(text: &str) -> HashSet<String> {
    text.to_lowercase()
        .split(|c: char| !c.is_alphanumeric())
        .filter(|word| word.chars().count() >= 2)
        .map(str::to_string)
        .collect()
}

fn tag_set(tags: &[String]) -> BTreeSet<String> {
    tags.iter().map(|tag| tag.trim().to_lowercase()).filter(|tag| !tag.is_empty()).collect()
}

fn same_title(a: &str, b: &str) -> bool {
    let (a, b) = (a.trim().to_lowercase(), b.trim().to_lowercase());
    !a.is_empty() && a != "sans titre" && a == b
}

impl SpaceIndex {
    pub(crate) fn build(state: &State, account: &str, space: &str) -> Self {
        let mut index = SpaceIndex { by_signature: HashMap::new(), items: Vec::new() };
        for note in state.notes.values() {
            if note.account != account
                || note.space != space
                || !matches!(note.status, NoteStatus::Active | NoteStatus::Confirmed)
            {
                continue;
            }
            index.add(&note.id, &note.title, &note.body, &note.tags);
        }
        index
    }

    pub(crate) fn add(&mut self, id: &str, title: &str, body: &str, tags: &[String]) {
        let signature = crate::janitor::signature(title, body);
        // Same choice as the janitor: the first note by id stays.
        match self.by_signature.get(&signature) {
            Some(kept) if kept.as_str() <= id => {}
            _ => {
                self.by_signature.insert(signature, id.to_string());
            }
        }
        self.items.push(Candidate {
            id: id.to_string(),
            title: title.to_string(),
            words: words_of(&body.chars().take(4000).collect::<String>()),
            tags: tag_set(tags),
        });
    }

    /// The note with the same signature as the janitor computes (title and text, case and spacing ignored).
    pub(crate) fn duplicate(&self, title: &str, body: &str) -> Option<&str> {
        self.by_signature.get(&crate::janitor::signature(title, body)).map(String::as_str)
    }

    /// Notes with the same tags and the same title, or nearly the same words.
    pub(crate) fn similar(&self, title: &str, body: &str, tags: &[String]) -> Vec<String> {
        let wanted = tag_set(tags);
        let words = words_of(&body.chars().take(4000).collect::<String>());
        let mut found: Vec<&Candidate> = self
            .items
            .iter()
            .filter(|item| item.tags == wanted)
            .filter(|item| {
                if same_title(&item.title, title) {
                    return true;
                }
                if words.len() < SIMILAR_MIN_WORDS || item.words.len() < SIMILAR_MIN_WORDS {
                    return false;
                }
                let shared = words.intersection(&item.words).count() as f64;
                let union = (words.len() + item.words.len()) as f64 - shared;
                shared / union >= SIMILAR_RATIO
            })
            .collect();
        found.sort_by(|a, b| a.id.cmp(&b.id));
        found.into_iter().take(SIMILAR_LIMIT).map(|item| item.id.clone()).collect()
    }
}
