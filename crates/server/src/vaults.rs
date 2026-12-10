// SPDX-License-Identifier: AGPL-3.0-only
//! Vaults (coffres) and paths. A space is a node of a tree (`parent`); a vault is a root of
//! that tree. Short names are permanent aliases (the journal alias table) that resolve to the
//! internal space id at one single entry point, so notes, keys and links keep working.
//! The set of vaults shown to a human lives in the database (setting `vaults:{account}`), not
//! in the code: without it, the vaults are the live spaces that have no parent.

use std::collections::BTreeMap;

use arcula_core::State;
use serde_json::Value;

use crate::App;

/// One vault shown to a human: `space` is the internal id, `name` the short name.
#[derive(Clone, Debug, serde::Deserialize, serde::Serialize)]
pub struct VaultEntry {
    pub space: String,
    #[serde(default)]
    pub name: Option<String>,
    #[serde(default)]
    pub folded: bool,
}

/// A vault with its direct children, ready to display.
pub struct Vault {
    pub space: String,
    pub name: String,
    pub folded: bool,
    pub children: Vec<(String, String)>,
}

fn live(state: &State, account: &str, space: &str) -> bool {
    state.spaces.contains_key(&(account.to_string(), space.to_string())) && !state.is_retired(account, space)
}

/// The short name or the id: the name an alias gives to the space, if any.
fn display_name(aliases: &BTreeMap<String, String>, entry_name: Option<&str>, space: &str) -> String {
    if let Some(name) = entry_name {
        return name.to_string();
    }
    aliases
        .iter()
        .filter(|(_, target)| target.as_str() == space)
        .map(|(alias, _)| alias.clone())
        .min_by_key(|alias| alias.len())
        .unwrap_or_else(|| space.to_string())
}

pub fn config(app: &App, account: &str) -> Vec<VaultEntry> {
    app.store
        .lock()
        .ok()
        .and_then(|store| store.setting(&format!("vaults:{account}")).ok().flatten())
        .and_then(|raw| serde_json::from_str::<Vec<VaultEntry>>(&raw).ok())
        .unwrap_or_default()
}

/// The vaults to show: the configured ones, else the live spaces without a parent.
pub fn vaults(state: &State, account: &str, aliases: &BTreeMap<String, String>, configured: &[VaultEntry], hidden: &[&str]) -> Vec<Vault> {
    let entries: Vec<VaultEntry> = if configured.is_empty() {
        state
            .spaces
            .iter()
            .filter(|((owner, space), info)| {
                owner == account && info.parent.is_none() && live(state, account, space) && !hidden.contains(&space.as_str())
            })
            .map(|((_, space), _)| VaultEntry { space: space.clone(), name: None, folded: false })
            .collect()
    } else {
        configured.iter().filter(|e| live(state, account, &e.space)).cloned().collect()
    };
    entries
        .into_iter()
        .map(|entry| {
            let children = state
                .spaces
                .iter()
                .filter(|((owner, space), info)| {
                    owner == account && info.parent.as_deref() == Some(entry.space.as_str()) && live(state, account, space)
                })
                .map(|((_, space), _)| (space.clone(), display_name(aliases, None, space)))
                .collect();
            Vault { name: display_name(aliases, entry.name.as_deref(), &entry.space), space: entry.space, folded: entry.folded, children }
        })
        .collect()
}

/// A name through the alias table: the internal space id (or the name itself).
pub fn canonical(aliases: &BTreeMap<String, String>, name: &str) -> String {
    aliases.get(name).cloned().unwrap_or_else(|| name.to_string())
}

/// `sante/sommeil`: the deepest space the path reaches and the segments that did not resolve.
/// `None` when the first segment is neither an alias nor a live space.
pub fn resolve_path(state: &State, account: &str, aliases: &BTreeMap<String, String>, path: &str) -> Option<(String, Vec<String>)> {
    let mut segments = path.split('/').filter(|s| !s.is_empty());
    let first = canonical(aliases, segments.next()?);
    if !live(state, account, &first) {
        return None;
    }
    let mut node = first;
    let mut rest: Vec<String> = Vec::new();
    for segment in segments {
        if rest.is_empty() {
            let wanted = canonical(aliases, segment);
            let child = state.spaces.iter().find(|((owner, space), info)| {
                owner == account && info.parent.as_deref() == Some(node.as_str()) && **space == wanted && live(state, account, space)
            });
            if let Some(((_, space), _)) = child {
                node = space.clone();
                continue;
            }
        }
        rest.push(segment.to_string());
    }
    Some((node, rest))
}

/// The same request with every space name resolved through the alias table, and the key
/// grants resolved the same way: one entry point for tools, keys and links.
pub fn canonical_request(aliases: &BTreeMap<String, String>, auth: &arcula_core::KeyAuth, params: &Value) -> (arcula_core::KeyAuth, Value) {
    if aliases.is_empty() {
        return (auth.clone(), params.clone());
    }
    let mut auth = auth.clone();
    if let Some(grants) = auth.spaces.as_mut() {
        for grant in grants.iter_mut() {
            grant.name = canonical(aliases, &grant.name);
        }
    }
    let mut params = params.clone();
    let params_name = params.get("name").and_then(Value::as_str).map(str::to_string);
    let params_name = params_name.as_deref();
    if let Some(args) = params.get_mut("arguments").and_then(Value::as_object_mut) {
        // `space_move` names the space to move in `name`; elsewhere `name` is a new name.
        let moving = params_name == Some("space_move");
        for field in ["space", "from_space", "to_space", "parent"].into_iter().chain(moving.then_some("name")) {
            if let Some(Value::String(name)) = args.get_mut(field) {
                *name = canonical(aliases, name);
            }
        }
        if let Some(Value::Array(items)) = args.get_mut("spaces") {
            for item in items.iter_mut() {
                if let Value::String(name) = item {
                    *name = canonical(aliases, name);
                }
            }
        }
    }
    (auth, params)
}
