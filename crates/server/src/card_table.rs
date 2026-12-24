// SPDX-License-Identifier: AGPL-3.0-only
//! La table « Tâches » d'un coffre : les cartes du coffre et de ses dossiers, lues comme une table.
//! Calculée à chaque lecture, jamais enregistrée ni écrite : on écrit par les outils `card_*`.
//! Un coffre sans carte n'a pas de table.

use arcula_core::{Base, BaseColumn, BaseRow, Card, CardState, RowStatus, State, Store};
use serde_json::{json, Map, Value};
use sha2::{Digest, Sha256};

use crate::card_board::{column_label, name_of, tree, vaults, COLUMNS};
use crate::i18n::{self, Language};

/// Identifiant stable de la table d'un coffre.
fn table_id(account: &str, vault: &str) -> String {
    let mut hasher = Sha256::new();
    for part in ["taches", account, vault] {
        hasher.update(part.as_bytes());
        hasher.update([0]);
    }
    hasher.finalize()[..16].iter().map(|byte| format!("{byte:02x}")).collect()
}

fn day(at: i64) -> String {
    let (year, month, day) = crate::civil::civil_from_days(crate::civil::paris_today(at));
    format!("{year:04}-{month:02}-{day:02}")
}

/// Les tables « Tâches » des coffres que `allowed` laisse lire, avec les seules cartes des
/// espaces qu'il laisse lire. Noms de colonnes et d'états dans la langue demandée.
pub(crate) fn tables(
    store: &Store,
    state: &State,
    account: &str,
    allowed: impl Fn(&str) -> bool,
    language: Language,
) -> arcula_core::Result<Vec<Base>> {
    let now = arcula_core::now();
    let mut cards = store.cards(account, None, now)?;
    cards.retain(|card| allowed(&card.space));
    // L'ordre du tableau : par colonne, les prioritaires puis les plus anciennes d'abord.
    let place = |state: CardState| COLUMNS.iter().position(|column| *column == state);
    cards.sort_by_key(|card| (place(card.state), std::cmp::Reverse(card.priority), card.created_at, card.rank));

    let text = |label| language.text(label);
    let columns: Vec<BaseColumn> = [
        (i18n::TASKS_COL_TITLE, "text"),
        (i18n::TASKS_COL_STATE, "text"),
        (i18n::TASKS_COL_FOLDER, "text"),
        (i18n::TASKS_COL_WHO, "text"),
        (i18n::TASKS_COL_PRIORITY, "bool"),
        (i18n::TASKS_COL_DUE, "date"),
        (i18n::TASKS_BLOCKED, "text"),
        (i18n::TASKS_COL_UPDATED, "date"),
    ]
    .into_iter()
    .map(|(label, kind)| BaseColumn { name: text(label).to_string(), kind: kind.to_string(), required: false })
    .collect();

    let mut out = Vec::new();
    for vault in vaults(state, account) {
        if !allowed(&vault) {
            continue;
        }
        let spaces = tree(state, account, &vault);
        let held: Vec<&Card> = cards.iter().filter(|card| spaces.contains(&card.space)).collect();
        let Some(created) = held.iter().map(|card| card.created_at).min() else {
            continue;
        };
        let id = table_id(account, &vault);
        let rows = held
            .into_iter()
            .map(|card| {
                let done = card.state == CardState::Fait;
                let cells = [
                    json!(card.title),
                    json!(text(column_label(card.state))),
                    json!((card.space != vault).then(|| name_of(state, account, &card.space))),
                    json!(card.holder.as_ref().map(|holder| &holder.agent).or(card.assignee.as_ref())),
                    json!(card.priority > 0),
                    json!(card.due),
                    // A done card is not blocked, as on the board.
                    json!(card.blocked_reason.as_ref().filter(|_| !done)),
                    json!(day(card.updated_at)),
                ];
                let values: Map<String, Value> = columns
                    .iter()
                    .zip(cells)
                    .filter(|(_, value)| !value.is_null())
                    .map(|(column, value)| (column.name.clone(), value))
                    .collect();
                BaseRow {
                    id: card.id.clone(),
                    base: id.clone(),
                    values,
                    at: card.updated_at,
                    author: "scribe".to_string(),
                    source: "cards".to_string(),
                    origin: None,
                    created_at: card.created_at,
                    replaces: None,
                    status: RowStatus::Active,
                    reason: None,
                }
            })
            .collect();
        out.push(Base::computed(id, account, &vault, text(i18n::TASKS), columns.clone(), rows, created));
    }
    Ok(out)
}

/// La table désignée par son identifiant (ou son début, 8 caractères au moins), ou par son nom
/// quand une seule table « Tâches » est lisible.
pub(crate) fn find<'a>(tables: &'a [Base], wanted: &str) -> Option<&'a Base> {
    let wanted = wanted.trim();
    let prefix = wanted.to_ascii_lowercase();
    if prefix.len() >= 8 && prefix.bytes().all(|b| b.is_ascii_hexdigit()) {
        let mut found = tables.iter().filter(|table| table.id.starts_with(&prefix));
        if let Some(table) = found.next() {
            return found.next().is_none().then_some(table);
        }
    }
    let named = crate::rules::norm(wanted);
    let mut found = tables.iter().filter(|table| crate::rules::norm(&table.name) == named);
    let table = found.next()?;
    found.next().is_none().then_some(table)
}
