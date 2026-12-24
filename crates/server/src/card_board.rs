// SPDX-License-Identifier: AGPL-3.0-only
//! Le tableau « Tâches » d'un coffre : un kanban d'office dans les tableaux de bord, sans fichier.
//! En lecture seule : les cartes se changent par les outils `card_*`.

use std::collections::{BTreeMap, BTreeSet};

use arcula_core::{Card, CardState, State, Store};
use axum::http::HeaderMap;
use axum::response::{IntoResponse, Response};

use crate::i18n::{self, Language};
use crate::site::{escape, memory_page};
use crate::ui::{enc, icon};
use crate::words;

/// L'identifiant du tableau d'office dans l'adresse ; aucun fichier n'a un nom de ce genre.
pub(crate) const BOARD_ID: &str = "taches";

/// Les cartes faites montrées, les plus récentes d'abord.
const DONE_SHOWN: usize = 30;

fn name_of(state: &State, account: &str, space: &str) -> String {
    state
        .spaces
        .get(&(account.to_string(), space.to_string()))
        .and_then(|info| info.label.clone())
        .filter(|label| !label.trim().is_empty())
        .unwrap_or_else(|| words::label(space))
}

/// Les coffres : les espaces sans parent, non retirés.
fn vaults(state: &State, account: &str) -> BTreeSet<String> {
    state
        .spaces
        .values()
        .filter(|info| info.account == account && info.parent.is_none() && !state.is_retired(account, &info.space))
        .map(|info| info.space.clone())
        .collect()
}

/// Un espace et ses dossiers non retirés.
fn tree(state: &State, account: &str, root: &str) -> BTreeSet<String> {
    let mut found = BTreeSet::from([root.to_string()]);
    loop {
        let before = found.len();
        for info in state.spaces.values().filter(|info| info.account == account) {
            if info.parent.as_deref().is_some_and(|parent| found.contains(parent))
                && !state.is_retired(account, &info.space)
            {
                found.insert(info.space.clone());
            }
        }
        if found.len() == before {
            return found;
        }
    }
}

fn column_label(state: CardState) -> i18n::Label {
    match state {
        CardState::AFaire => i18n::TASKS_TO_DO,
        CardState::EnCours => i18n::TASKS_DOING,
        CardState::AControler => i18n::TASKS_TO_CHECK,
        CardState::Fait => i18n::TASKS_DONE,
    }
}

const COLUMNS: [CardState; 4] = [CardState::AFaire, CardState::EnCours, CardState::AControler, CardState::Fait];

/// Une tuile par coffre, pour la tête de la page des tableaux de bord.
pub(crate) fn tiles(store: &Store, state: &State, account: &str, language: Language) -> String {
    let Ok(cards) = store.cards(account, None, arcula_core::now()) else {
        return String::new();
    };
    let mut out = String::new();
    for vault in vaults(state, account) {
        let spaces = tree(state, account, &vault);
        let mut counts: BTreeMap<&str, usize> = BTreeMap::new();
        for card in cards.iter().filter(|card| spaces.contains(&card.space)) {
            *counts.entry(card.state.as_str()).or_default() += 1;
        }
        let summary = COLUMNS
            .iter()
            .filter_map(|column| {
                let count = counts.get(column.as_str())?;
                Some(format!("{} : {count}", language.text(column_label(*column))))
            })
            .collect::<Vec<_>>()
            .join(" · ");
        let summary = if summary.is_empty() { language.text(i18n::TASKS_NONE).to_string() } else { summary };
        out.push_str(&format!(
            "<a class=\"dtile tasks\" href=\"/app/dashboard/{}/{BOARD_ID}\"><span class=\"dtile-head\">{}<strong>{} · {}</strong></span><span class=\"when\">{}</span></a>",
            enc(&vault),
            icon("dash"),
            language.text(i18n::TASKS),
            escape(&name_of(state, account, &vault)),
            escape(&summary),
        ));
    }
    out
}

fn card_html(store: &Store, state: &State, account: &str, root: &str, card: &Card, language: Language) -> String {
    let mut meta = Vec::new();
    if card.space != root {
        meta.push(escape(&name_of(state, account, &card.space)));
    }
    if let Some(who) = card.holder.as_ref().map(|holder| &holder.agent).or(card.assignee.as_ref()) {
        meta.push(escape(who));
    }
    if let Some(due) = &card.due {
        meta.push(escape(&words::localized_date(due, language, false)));
    }
    let mut badges = String::new();
    if card.priority > 0 {
        badges.push_str(&format!("<span class=\"kbadge\">{}</span>", language.text(i18n::TASKS_PRIORITY)));
    }
    if let Some(reason) = &card.blocked_reason {
        badges.push_str(&format!(
            "<span class=\"kbadge stop\">{} : {}</span>",
            language.text(i18n::TASKS_BLOCKED),
            escape(reason)
        ));
    }
    if card.state != CardState::Fait && store.card_waiting_on(account, &card.id).is_ok_and(|ids| !ids.is_empty()) {
        badges.push_str(&format!("<span class=\"kbadge\">{}</span>", language.text(i18n::TASKS_WAITING)));
    }
    let mut detail = String::new();
    for text in [Some(&card.body), card.result.as_ref(), card.delivered_version.as_ref(), card.delivered_proof.as_ref()]
        .into_iter()
        .flatten()
        .filter(|text| !text.trim().is_empty())
    {
        detail.push_str(&format!("<p>{}</p>", escape(text)));
    }
    for comment in store.card_comments(account, &card.id).unwrap_or_default() {
        detail.push_str(&format!("<p><strong>{}</strong> {}</p>", escape(&comment.author), escape(&comment.body)));
    }
    let title = escape(&card.title);
    let head = if detail.is_empty() {
        format!("<p class=\"ktitle\">{title}</p>")
    } else {
        format!("<details><summary class=\"ktitle\">{title}</summary>{detail}</details>")
    };
    format!("<li class=\"kcard\">{head}<p class=\"kmeta\">{}</p>{badges}</li>", meta.join(" · "))
}

/// La page du tableau d'un coffre ou d'un dossier. `None` : cet espace n'existe pas.
pub(crate) fn page(store: &Store, account: &str, space: &str, headers: &HeaderMap) -> Option<Response> {
    let state = store.state().ok()?;
    if !state.spaces.contains_key(&(account.to_string(), space.to_string())) || state.is_retired(account, space) {
        return None;
    }
    let language = Language::negotiate(headers);
    let spaces = tree(&state, account, space);
    let cards: Vec<Card> = store
        .cards(account, None, arcula_core::now())
        .ok()?
        .into_iter()
        .filter(|card| spaces.contains(&card.space))
        .collect();
    let title = format!("{} · {}", language.text(i18n::TASKS), name_of(&state, account, space));
    let mut body = format!(
        "<p class=\"crumbs\"><a href=\"/app/dashboards\">{}</a> › {title}</p><h1>{title}</h1><div class=\"dgrid kanban\">",
        language.text(i18n::DASHBOARDS),
        title = escape(&title)
    );
    for column in COLUMNS {
        let mut held: Vec<&Card> = cards.iter().filter(|card| card.state == column).collect();
        // « À contrôler » ne sert qu'aux apps : la colonne n'apparaît que si elle a une carte.
        if column == CardState::AControler && held.is_empty() {
            continue;
        }
        if column == CardState::Fait {
            held.sort_by_key(|card| std::cmp::Reverse(card.updated_at));
        } else {
            held.sort_by_key(|card| (std::cmp::Reverse(card.priority), card.created_at, card.rank));
        }
        let total = held.len();
        if column == CardState::Fait {
            held.truncate(DONE_SHOWN);
        }
        body.push_str(&format!(
            "<section class=\"kcol\"><h2>{} <span class=\"muted\">{total}</span></h2><ul>",
            language.text(column_label(column))
        ));
        for card in held {
            body.push_str(&card_html(store, &state, account, space, card, language));
        }
        if total == 0 {
            body.push_str(&format!("<li class=\"muted\">{}</li>", language.text(i18n::TASKS_NONE)));
        }
        body.push_str("</ul></section>");
    }
    body.push_str("</div>");
    Some(memory_page(language, &title, &body).into_response())
}
