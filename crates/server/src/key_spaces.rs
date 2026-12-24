//! `key spaces`: change the space grants of an existing key, from the command line.
//! The token, the scope and the expiry stay as they are.

use arcula_core::{EventKind, Store};
use std::path::Path;

/// One change at a time. A space is written like at creation: `name`, `name:read`, `name:deposit`.
pub enum Change<'a> {
    Show,
    Add(&'a str),
    Remove(&'a str),
}

/// Returns the grants of the key after the change, comma separated; `None` for every space.
/// `key` is the label of an active key, or its identifier when several share the label.
pub fn change(
    store: &mut Store,
    db_path: &Path,
    account: &str,
    key: &str,
    change: Change<'_>,
) -> Result<Option<String>, String> {
    let now = arcula_core::now();
    let found: Vec<_> = store
        .list_keys(account)
        .map_err(|e| e.to_string())?
        .into_iter()
        .filter(|info| info.revoked_at.is_none() && info.expires_at.map_or(true, |end| end > now))
        .filter(|info| info.name == key || info.key_id == key)
        .collect();
    let info = match found.as_slice() {
        [info] => info,
        [] => return Err(format!("aucune clé active « {key} »")),
        several => {
            let ids: Vec<&str> = several.iter().map(|info| info.key_id.as_str()).collect();
            return Err(format!("plusieurs clés « {key} », donner l'identifiant : {}", ids.join(", ")));
        }
    };
    let grants: Vec<String> = info
        .spaces
        .as_deref()
        .unwrap_or("")
        .split(',')
        .map(str::trim)
        .filter(|entry| !entry.is_empty())
        .map(str::to_string)
        .collect();
    let name_of = |entry: &str| entry.split(':').next().unwrap_or("").trim().to_string();
    let current = (!grants.is_empty()).then(|| grants.join(","));

    let (mut next, field, asked) = match change {
        Change::Show => return Ok(current),
        Change::Add(asked) => {
            let asked = one_grant(asked)?;
            if grants.is_empty() {
                return Err("cette clé atteint déjà tous les espaces".into());
            }
            let name = name_of(&asked);
            if !known_spaces(store, db_path, account)?.contains(&name) {
                return Err(format!("espace « {name} » inconnu de ce compte"));
            }
            let mut next: Vec<String> = grants.iter().filter(|g| name_of(g) != name).cloned().collect();
            next.push(asked.clone());
            (next, "added", asked)
        }
        Change::Remove(asked) => {
            let name = name_of(&one_grant(asked)?);
            let next: Vec<String> = grants.iter().filter(|g| name_of(g) != name).cloned().collect();
            if next.len() == grants.len() {
                return Err(format!("la clé n'a pas l'espace « {name} »"));
            }
            if next.is_empty() {
                return Err("dernier espace de la clé : sans liste elle atteindrait tout. Révoquez la clé à la place".into());
            }
            (next, "removed", name)
        }
    };
    let mut seen = std::collections::HashSet::new();
    next.retain(|grant| seen.insert(grant.clone()));
    let next = next.join(",");
    if current.as_deref() == Some(next.as_str()) {
        return Ok(current);
    }
    if !store.set_key_spaces(account, &info.key_id, &next).map_err(|e| e.to_string())? {
        return Err(format!("clé « {key} » non modifiée"));
    }
    // An existing event kind: an older server must still read the journal after a rollback.
    let mut payload = serde_json::json!({ "key_id": info.key_id, "change": "spaces", "spaces": next });
    payload[field] = serde_json::Value::String(asked);
    store
        .append(account, "account", EventKind::KeyRotated, "cli", payload)
        .map_err(|e| format!("droits modifiés mais non journalisés : {e}"))?;
    Ok(Some(next))
}

fn one_grant(asked: &str) -> Result<String, String> {
    match arcula_core::normalize_space_grants(asked)? {
        Some(grant) if !grant.contains(',') => Ok(grant),
        _ => Err("donner un seul espace".into()),
    }
}

/// The spaces the account has: its own memory when it has one, else the instance journal.
fn known_spaces(instance: &Store, db_path: &Path, account: &str) -> Result<Vec<String>, String> {
    let dir = db_path.parent().map(|parent| parent.join("accounts").join(account));
    let own = dir.as_ref().map(|dir| dir.join("arcula.db"));
    let state = match (&dir, &own) {
        (Some(dir), _) if crate::keyring::Keyring::path(dir).exists() => {
            return Err("mémoire chiffrée et verrouillée : espace invérifiable depuis la ligne de commande".into())
        }
        (_, Some(own)) if own.exists() => Store::open(own).and_then(|store| store.state()),
        _ => instance.state(),
    }
    .map_err(|e| e.to_string())?;
    Ok(crate::ui::TreeData::build(&state, account).all())
}
