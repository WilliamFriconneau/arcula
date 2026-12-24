// SPDX-License-Identifier: AGPL-3.0-only
//! Le tableau « Tâches » d'un coffre : un kanban d'office dans les tableaux de bord, sans fichier.
//! La personne y déplace ses cartes (glisser, menu « Déplacer vers », pastille « fait ») ; les
//! agents passent par les outils `card_*`.

use std::collections::{BTreeMap, BTreeSet};

use arcula_core::{Card, CardState, State, Store, Writer};
use axum::extract::{Form, Path, State as Ctx};
use axum::http::{HeaderMap, StatusCode};
use axum::response::{IntoResponse, Redirect, Response};
use serde::Deserialize;

use crate::i18n::{self, Language};
use crate::site::{csrf_ok, csrf_token, current_account, escape, memory_page};
use crate::ui::{enc, icon};
use crate::{words, App};

/// L'identifiant du tableau d'office dans l'adresse ; aucun fichier n'a un nom de ce genre.
pub(crate) const BOARD_ID: &str = "taches";

/// Le glisser ; sans lui, le menu et la pastille marchent par formulaire.
const SCRIPT: &str = concat!("<script>", include_str!("card_board.js"), "</script>");

/// Les cartes faites montrées, les plus récentes d'abord.
const DONE_SHOWN: usize = 30;

pub(crate) fn name_of(state: &State, account: &str, space: &str) -> String {
    state
        .spaces
        .get(&(account.to_string(), space.to_string()))
        .and_then(|info| info.label.clone())
        .filter(|label| !label.trim().is_empty())
        .unwrap_or_else(|| words::label(space))
}

/// Les coffres : les espaces sans parent, non retirés.
pub(crate) fn vaults(state: &State, account: &str) -> BTreeSet<String> {
    state
        .spaces
        .values()
        .filter(|info| info.account == account && info.parent.is_none() && !state.is_retired(account, &info.space))
        .map(|info| info.space.clone())
        .collect()
}

/// Un espace et ses dossiers non retirés.
pub(crate) fn tree(state: &State, account: &str, root: &str) -> BTreeSet<String> {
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

pub(crate) fn column_label(state: CardState) -> i18n::Label {
    match state {
        CardState::AFaire => i18n::TASKS_TO_DO,
        CardState::EnCours => i18n::TASKS_DOING,
        CardState::AControler => i18n::TASKS_TO_CHECK,
        CardState::Fait => i18n::TASKS_DONE,
    }
}

pub(crate) const COLUMNS: [CardState; 4] = [CardState::AFaire, CardState::EnCours, CardState::AControler, CardState::Fait];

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
            icon("tasks"),
            language.text(i18n::TASKS),
            escape(&name_of(state, account, &vault)),
            escape(&summary),
        ));
    }
    out
}

/// Où la carte peut aller : les colonnes montrées, sauf la sienne.
fn controls(card: &Card, shown: &[CardState], language: Language) -> (String, String) {
    let title = escape(&card.title);
    let done = card.state == CardState::Fait;
    let next = if done { CardState::AFaire } else { CardState::Fait };
    let check = format!(
        "<button class=\"kcheck\" name=\"to\" value=\"{}\" aria-pressed=\"{done}\" aria-label=\"{} : {title}\"><i></i></button>",
        next.as_str(),
        language.text(i18n::TASKS_DONE),
    );
    let choices: String = shown
        .iter()
        .filter(|column| **column != card.state)
        .map(|column| {
            format!("<button name=\"to\" value=\"{}\">{}</button>", column.as_str(), language.text(column_label(*column)))
        })
        .collect();
    let menu = format!(
        "<details class=\"kmove\"><summary aria-label=\"{} : {title}\" title=\"{}\">{}</summary><div class=\"kmenu\"><p>{}</p>{choices}</div></details>",
        language.text(i18n::TASKS_MOVE),
        language.text(i18n::TASKS_MOVE),
        icon("grip"),
        language.text(i18n::TASKS_MOVE_TO),
    );
    (check, menu)
}

#[allow(clippy::too_many_arguments)]
fn card_html(store: &Store, state: &State, account: &str, root: &str, card: &Card, shown: &[CardState], csrf: &str, language: Language) -> String {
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
    // A done card is not blocked; the reason stays in its history and shows again if it reopens.
    if let Some(reason) = card.blocked_reason.as_ref().filter(|_| card.state != CardState::Fait) {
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
    let (check, menu) = controls(card, shown, language);
    format!(
        "<li class=\"kcard\" id=\"c-{id}\" data-state=\"{}\"><form method=\"post\" action=\"/app/dashboard/{}/{BOARD_ID}/deplacer\"><input type=\"hidden\" name=\"csrf\" value=\"{}\"><input type=\"hidden\" name=\"card\" value=\"{id}\">{check}<div class=\"kbody\">{head}<p class=\"kmeta\">{}</p>{badges}</div>{menu}</form></li>",
        card.state.as_str(),
        enc(root),
        escape(csrf),
        meta.join(" · "),
        id = escape(&card.id),
    )
}

/// La page du tableau d'un coffre ou d'un dossier. `None` : cet espace n'existe pas.
pub(crate) fn page(store: &Store, account: &str, space: &str, headers: &HeaderMap, moved: Option<&str>) -> Option<Response> {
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
    // « À contrôler » ne sert qu'aux apps : la colonne n'apparaît que si elle a une carte.
    let shown: Vec<CardState> = COLUMNS
        .into_iter()
        .filter(|column| *column != CardState::AControler || cards.iter().any(|card| card.state == *column))
        .collect();
    let csrf = csrf_token(headers);
    for &column in &shown {
        let mut held: Vec<&Card> = cards.iter().filter(|card| card.state == column).collect();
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
            "<section class=\"kcol\" data-state=\"{}\"><h2>{} <span class=\"muted\">{total}</span></h2><ul>",
            column.as_str(),
            language.text(column_label(column))
        ));
        for card in held {
            body.push_str(&card_html(store, &state, account, space, card, &shown, &csrf, language));
        }
        if total == 0 {
            body.push_str(&format!("<li class=\"muted\">{}</li>", language.text(i18n::TASKS_NONE)));
        }
        body.push_str("</ul></section>");
    }
    body.push_str("</div>");
    if let Some(card) = moved.and_then(|id| cards.iter().find(|card| card.id == id)) {
        body.push_str(&format!(
            "<p class=\"ksaid\" role=\"status\">{} : {} → {}</p>",
            language.text(i18n::TASKS_MOVED),
            escape(&card.title),
            language.text(column_label(card.state))
        ));
    }
    body.push_str(SCRIPT);
    Some(memory_page(language, &title, &body).into_response())
}

#[derive(Deserialize)]
pub struct MoveForm {
    #[serde(default)]
    csrf: String,
    card: String,
    to: String,
}

/// Déplacement à la main d'une carte du tableau, par la personne du compte : elle passe même si un
/// agent tient la carte, qui perd alors sa prise.
pub(crate) async fn move_card(
    Ctx(app): Ctx<App>,
    headers: HeaderMap,
    Path((space, id)): Path<(String, String)>,
    Form(form): Form<MoveForm>,
) -> Response {
    if !csrf_ok(&headers, &form.csrf) {
        return (StatusCode::FORBIDDEN, "Session expirée : rechargez la page.").into_response();
    }
    let Some(account) = current_account(&app, &headers) else {
        return Redirect::to("/").into_response();
    };
    let Some(to) = CardState::parse(&form.to).filter(|_| id == BOARD_ID) else {
        return StatusCode::NOT_FOUND.into_response();
    };
    let Some(store) = app.memory(&account) else {
        return StatusCode::SERVICE_UNAVAILABLE.into_response();
    };
    let now = arcula_core::now();
    let Ok(state) = store.state() else {
        return StatusCode::SERVICE_UNAVAILABLE.into_response();
    };
    // La carte doit être de ce tableau : l'espace de l'adresse ou un de ses dossiers.
    let known = state.spaces.contains_key(&(account.clone(), space.clone())) && !state.is_retired(&account, &space);
    let card = match store.card(&account, &form.card, now) {
        Ok(Some(card)) if known && tree(&state, &account, &space).contains(&card.space) => card,
        Ok(_) => return StatusCode::NOT_FOUND.into_response(),
        Err(_) => return StatusCode::SERVICE_UNAVAILABLE.into_response(),
    };
    if store.card_move(&account, &card.id, to, Writer::Person(&account), now).is_err() {
        return StatusCode::SERVICE_UNAVAILABLE.into_response();
    }
    let card_id = enc(&card.id);
    Redirect::to(&format!("/app/dashboard/{}/{BOARD_ID}?carte={card_id}#c-{card_id}", enc(&space))).into_response()
}
