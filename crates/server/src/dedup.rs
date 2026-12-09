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
    /// Close notes with the same tag set, best first: (id, score between 0 and 1, reason).
    pub(crate) fn similar(
        &self,
        title: &str,
        body: &str,
        tags: &[String],
    ) -> Vec<(String, f64, &'static str)> {
        let wanted = tag_set(tags);
        let words = words_of(&body.chars().take(4000).collect::<String>());
        let mut found: Vec<(String, f64, &'static str)> = Vec::new();
        for item in self.items.iter().filter(|item| item.tags == wanted) {
            let shared = words.intersection(&item.words).count() as f64;
            let union = (words.len() + item.words.len()) as f64 - shared;
            let jaccard = if union > 0.0 { shared / union } else { 0.0 };
            let enough = words.len() >= SIMILAR_MIN_WORDS && item.words.len() >= SIMILAR_MIN_WORDS;
            if same_title(&item.title, title) {
                found.push((item.id.clone(), 1.0, "same_title"));
            } else if enough && jaccard >= SIMILAR_RATIO {
                found.push((item.id.clone(), (jaccard * 100.0).round() / 100.0, "similar_text"));
            }
        }
        found.sort_by(|a, b| b.1.total_cmp(&a.1).then_with(|| a.0.cmp(&b.0)));
        found.truncate(SIMILAR_LIMIT);
        found
    }
}

/// Alias to canonical tag of an account: `tag_synonyms:{account}` (variant to canonical name), the same
/// registry the janitor applies in bulk. Keys are lower case.
#[derive(Default)]
pub(crate) struct Registry {
    alias: BTreeMap<String, String>,
    canonical: BTreeMap<String, String>,
}

impl Registry {
    pub(crate) fn load(app: &App, account: &str) -> Self {
        let raw: BTreeMap<String, String> = app
            .store
            .lock()
            .ok()
            .and_then(|meta| meta.setting(&format!("tag_synonyms:{account}")).ok().flatten())
            .and_then(|raw| serde_json::from_str(&raw).ok())
            .unwrap_or_default();
        let mut registry = Registry::default();
        for (variant, name) in raw {
            let (variant, name) = (variant.trim().to_lowercase(), name.trim().to_string());
            if variant.is_empty() || name.is_empty() {
                continue;
            }
            registry.canonical.insert(name.to_lowercase(), name.clone());
            registry.alias.insert(variant, name);
        }
        registry
    }

    pub(crate) fn aliases(&self) -> &BTreeMap<String, String> {
        &self.alias
    }

    pub(crate) fn canonical_names(&self) -> impl Iterator<Item = &String> {
        self.canonical.values()
    }

    /// The tags with every alias replaced by its canonical name, and what was replaced.
    pub(crate) fn normalize(&self, tags: &[String]) -> (Vec<String>, Vec<Value>) {
        let mut out: Vec<String> = Vec::new();
        let mut changes: Vec<Value> = Vec::new();
        for tag in tags {
            let tag = tag.trim();
            if tag.is_empty() {
                continue;
            }
            let key = tag.to_lowercase();
            let replacement = self.alias.get(&key).or_else(|| self.canonical.get(&key)).filter(|name| name.as_str() != tag);
            let kept = match replacement {
                Some(name) => {
                    changes.push(json!({ "from": tag, "to": name }));
                    name.clone()
                }
                None => tag.to_string(),
            };
            if !out.contains(&kept) {
                out.push(kept);
            }
        }
        (out, changes)
    }
}

/// Form used to compare tags: lower case, no accents, no separators, no plural mark.
pub(crate) fn fold(tag: &str) -> String {
    let mut out: String = tag
        .to_lowercase()
        .chars()
        .filter(|c| !matches!(c, '-' | '_' | ' ' | '.'))
        .map(|c| match c {
            'à' | 'â' | 'ä' | 'á' => 'a',
            'é' | 'è' | 'ê' | 'ë' => 'e',
            'î' | 'ï' | 'í' => 'i',
            'ô' | 'ö' | 'ó' => 'o',
            'ù' | 'û' | 'ü' | 'ú' => 'u',
            'ç' => 'c',
            other => other,
        })
        .collect();
    if out.chars().count() > 3 && (out.ends_with('s') || out.ends_with('x')) {
        out.pop();
    }
    out
}

fn distance(a: &str, b: &str) -> usize {
    let (a, b): (Vec<char>, Vec<char>) = (a.chars().collect(), b.chars().collect());
    let mut previous: Vec<usize> = (0..=b.len()).collect();
    for (i, ca) in a.iter().enumerate() {
        let mut row = vec![i + 1];
        for (j, cb) in b.iter().enumerate() {
            let cost = usize::from(ca != cb);
            row.push((previous[j] + cost).min(previous[j + 1] + 1).min(row[j] + 1));
        }
        previous = row;
    }
    previous[b.len()]
}

/// The tags in use in an account, to tell a new tag from a variant of one that exists.
pub(crate) struct TagBook {
    counts: HashMap<String, usize>,
}

impl TagBook {
    pub(crate) fn build(state: &State, account: &str, registry: &Registry) -> Self {
        let mut counts: HashMap<String, usize> = HashMap::new();
        for note in state.notes.values() {
            if note.account == account && matches!(note.status, NoteStatus::Active | NoteStatus::Confirmed) {
                for tag in &note.tags {
                    *counts.entry(tag.clone()).or_default() += 1;
                }
            }
        }
        for name in registry.canonical_names() {
            counts.entry(name.clone()).or_default();
        }
        TagBook { counts }
    }

    /// A warning for each tag that does not exist yet but looks like one that does (case, accents,
    /// plural, separators, one letter apart). The tag is kept: the answer only proposes the existing one.
    /// Every tag given is then known, so a new tag warns once.
    pub(crate) fn check(&mut self, tags: &[String]) -> Vec<Value> {
        let mut warnings = Vec::new();
        for tag in tags {
            if self.counts.contains_key(tag) {
                continue;
            }
            let wanted = fold(tag);
            let mut best: Option<(&String, usize)> = None;
            for (known, count) in &self.counts {
                let other = fold(known);
                let close = other == wanted
                    || (wanted.chars().count() >= 5 && other.chars().count() >= 5 && distance(&wanted, &other) <= 1);
                if close && best.is_none_or(|(b, n)| *count > n || (*count == n && known < b)) {
                    best = Some((known, *count));
                }
            }
            if let Some((suggestion, _)) = best {
                warnings.push(json!({
                    "code": "tag_similar",
                    "tag": tag,
                    "suggestion": suggestion,
                    "detail": format!("tag \"{tag}\" is new but looks like the existing tag \"{suggestion}\"; the note is written with \"{tag}\". Use tags_set to switch to \"{suggestion}\"."),
                }));
            }
            self.counts.insert(tag.clone(), 0);
        }
        warnings
    }
}
