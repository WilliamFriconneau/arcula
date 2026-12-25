// SPDX-License-Identifier: AGPL-3.0-only
//! Le tableau « Tâches » d'un coffre : un kanban d'office dans les tableaux de bord, sans fichier.
//! La personne y ajoute des cartes (« + Tâche ») et les déplace (glisser, menu « Déplacer vers »,
//! pastille « fait ») ; les agents passent par les outils `card_*`. Au téléphone, une colonne à la
//! fois, choisie par onglet ; sans JavaScript elles restent l'une sous l'autre.

use std::collections::{BTreeMap, BTreeSet};

use arcula_core::{Card, CardState, NewCard, State, Store, Writer};
use axum::extract::{Form, Path, Query, State as Ctx};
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

/// Longueur du champ titre : même en lettres accentuées, elle tient dans la limite du stockage.
const TITLE_LENGTH: usize = 150;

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

/// Le dossier choisi sur le tableau, repris d'une adresse à la suivante.
#[derive(Deserialize)]
pub(crate) struct Folder {
    #[serde(default)]
    dossier: Option<String>,
}

/// Ce qu'un dossier choisi montre : lui et ses sous-dossiers ; l'espace du tableau, ses cartes sans dossier.
fn covered(state: &State, account: &str, root: &str, folder: &str) -> BTreeSet<String> {
    if folder == root {
        BTreeSet::from([root.to_string()])
    } else {
        tree(state, account, folder)
    }
}

/// Les pastilles « Tout », « Sans dossier » et un par dossier qui a des cartes ; rien sans dossier rempli.
fn folder_chips(state: &State, account: &str, root: &str, spaces: &BTreeSet<String>, cards: &[Card], folder: Option<&str>, language: Language) -> String {
    let count = |held: &BTreeSet<String>| cards.iter().filter(|card| held.contains(&card.space)).count();
    let mut folders: Vec<(String, &str, usize)> = spaces
        .iter()
        .filter(|space| *space != root)
        .map(|space| (name_of(state, account, space), space.as_str(), count(&covered(state, account, root, space))))
        .filter(|(_, space, held)| *held > 0 || folder == Some(*space))
        .collect();
    if folders.is_empty() {
        return String::new();
    }
    folders.sort();
    let base = format!("/app/dashboard/{}/{BOARD_ID}", enc(root));
    let chip = |name: &str, space: Option<&str>, held: usize| {
        let query = space.map_or_else(String::new, |space| format!("?dossier={}", enc(space)));
        let current = if folder == space { " aria-current=\"true\"" } else { "" };
        format!("<a class=\"chip\" href=\"{base}{query}\"{current}>{}<span class=\"chip-count\">{held}</span></a>", escape(name))
    };
    let mut out = format!("<nav class=\"chips kfolders\" aria-label=\"{}\">", language.text(i18n::TASKS_COL_FOLDER));
    out.push_str(&chip(language.text(i18n::TASKS_ALL), None, cards.len()));
    let alone = count(&covered(state, account, root, root));
    if alone > 0 || folder == Some(root) {
        out.push_str(&chip(language.text(i18n::TASKS_NO_FOLDER), Some(root), alone));
    }
    for (name, space, held) in folders {
        out.push_str(&chip(&name, Some(space), held));
    }
    out.push_str("</nav>");
    out
}

/// « + Tâche » : un formulaire replié ; le dossier ne se choisit que s'il y en a.
fn add_form(state: &State, account: &str, root: &str, spaces: &BTreeSet<String>, folder_shown: Option<&str>, csrf: &str, language: Language) -> String {
    let folder = if spaces.len() < 2 {
        String::new()
    } else {
        let mut folders: Vec<(String, &String)> =
            spaces.iter().filter(|space| *space != root).map(|space| (name_of(state, account, space), space)).collect();
        folders.sort();
        let options: String = std::iter::once((name_of(state, account, root), root))
            .chain(folders.iter().map(|(name, space)| (name.clone(), space.as_str())))
            .map(|(name, space)| {
                let selected = if folder_shown == Some(space) { " selected" } else { "" };
                format!("<option value=\"{}\"{selected}>{}</option>", escape(space), escape(&name))
            })
            .collect();
        format!("<label>{}<select name=\"folder\">{options}</select></label>", language.text(i18n::TASKS_COL_FOLDER))
    };
    format!(
        "<details class=\"kadd\"><summary class=\"btn\">+ {}</summary><form method=\"post\" action=\"/app/dashboard/{}/{BOARD_ID}/ajouter{query}\"><input type=\"hidden\" name=\"csrf\" value=\"{}\"><label>{}<input type=\"text\" name=\"title\" required maxlength=\"{TITLE_LENGTH}\" autocomplete=\"off\"></label>{folder}<button>{}</button></form></details>",
        language.text(i18n::TASKS_ONE),
        enc(root),
        escape(csrf),
        language.text(i18n::TASKS_COL_TITLE),
        language.text(i18n::TASKS_ADD),
        query = folder_shown.map_or_else(String::new, |space| format!("?dossier={}", enc(space))),
    )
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

/// Dossier, personne qui la tient, échéance : déjà échappés.
pub(crate) fn meta(state: &State, account: &str, root: &str, card: &Card, language: Language) -> Vec<String> {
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
    meta
}

/// Le libellé d'un rythme, ou rien si la valeur est inconnue (vieille donnée, faute de frappe).
fn every(repeat: &str) -> Option<i18n::Label> {
    match repeat {
        "day" => Some(i18n::TASKS_EVERY_DAY),
        "week" => Some(i18n::TASKS_EVERY_WEEK),
        "month" => Some(i18n::TASKS_EVERY_MONTH),
        _ => None,
    }
}

pub(crate) fn badges(store: &Store, account: &str, card: &Card, language: Language) -> String {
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
    // Une tâche qui revient le dit, sinon personne ne comprend pourquoi elle réapparaît.
    if let Some(label) = card.repeats.as_deref().and_then(every) {
        badges.push_str(&format!("<span class=\"kbadge\">{}</span>", language.text(label)));
    }
    if card.state != CardState::Fait && store.card_waiting_on(account, &card.id).is_ok_and(|ids| !ids.is_empty()) {
        badges.push_str(&format!("<span class=\"kbadge\">{}</span>", language.text(i18n::TASKS_WAITING)));
    }
    badges
}

#[allow(clippy::too_many_arguments)]
fn card_html(store: &Store, state: &State, account: &str, root: &str, card: &Card, shown: &[CardState], query: &str, csrf: &str, language: Language) -> String {
    let mut meta = meta(state, account, root, card, language);
    // Ce que la fiche contient, dit sur la carte.
    if card.result.is_some() {
        meta.push(language.text(i18n::TASKS_RESULT).to_string());
    }
    let comments = store.card_comments(account, &card.id).map_or(0, |comments| comments.len());
    if comments > 0 {
        let word = if comments > 1 { i18n::TASKS_COMMENTS } else { i18n::TASKS_ONE_COMMENT };
        meta.push(format!("{comments} {}", language.text(word).to_lowercase()));
    }
    let badges = badges(store, account, card, language);
    let title = escape(&card.title);
    let head = format!(
        "<a class=\"ktitle\" draggable=\"false\" href=\"/app/dashboard/{}/{BOARD_ID}/carte/{}\">{title}</a>",
        enc(root),
        enc(&card.id)
    );
    let (check, menu) = controls(card, shown, language);
    format!(
        "<li class=\"kcard\" id=\"c-{id}\" data-state=\"{}\"><form method=\"post\" action=\"/app/dashboard/{}/{BOARD_ID}/deplacer{query}\"><input type=\"hidden\" name=\"csrf\" value=\"{}\"><input type=\"hidden\" name=\"card\" value=\"{id}\">{check}<div class=\"kbody\">{head}<p class=\"kmeta\">{}</p>{badges}</div>{menu}</form></li>",
        card.state.as_str(),
        enc(root),
        escape(csrf),
        meta.join(" · "),
        id = escape(&card.id),
    )
}

/// La page du tableau d'un coffre ou d'un dossier. `None` : cet espace n'existe pas.
pub(crate) fn page(store: &Store, account: &str, space: &str, headers: &HeaderMap, moved: Option<&str>, added: bool, folder: Option<&str>) -> Option<Response> {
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
    // « À contrôler » ne sert qu'aux apps : la colonne n'apparaît que si elle a une carte.
    let shown: Vec<CardState> = COLUMNS
        .into_iter()
        .filter(|column| *column != CardState::AControler || cards.iter().any(|card| card.state == *column))
        .collect();
    // Un dossier inconnu, retiré ou d'un autre coffre : on montre tout.
    let folder = folder.filter(|space| spaces.contains(*space));
    let chips = folder_chips(&state, account, space, &spaces, &cards, folder, language);
    let query = folder.map_or_else(String::new, |space| format!("?dossier={}", enc(space)));
    let cards: Vec<Card> = match folder {
        Some(folder) => {
            let held = covered(&state, account, space, folder);
            cards.into_iter().filter(|card| held.contains(&card.space)).collect()
        }
        None => cards,
    };
    let csrf = csrf_token(headers);
    let moved = moved.and_then(|id| cards.iter().find(|card| card.id == id));
    // L'onglet ouvert au téléphone : la colonne de la carte qu'on vient de toucher, sinon la première.
    let current = moved.map_or(CardState::AFaire, |card| card.state);
    let mut body = format!(
        "<p class=\"crumbs\"><a href=\"/app/dashboards\">{}</a> › {title}</p><div class=\"khead\"><h1>{title}</h1>{}</div>{chips}<div class=\"dgrid kanban\"><div class=\"kpick\" role=\"group\" aria-label=\"{}\">",
        language.text(i18n::DASHBOARDS),
        add_form(&state, account, space, &spaces, folder, &csrf, language),
        language.text(i18n::TASKS_COLUMN),
        title = escape(&title)
    );
    for &column in &shown {
        body.push_str(&format!(
            "<button type=\"button\" data-state=\"{}\" aria-pressed=\"{}\">{} <span>{}</span></button>",
            column.as_str(),
            column == current,
            language.text(column_label(column)),
            cards.iter().filter(|card| card.state == column).count(),
        ));
    }
    body.push_str("</div>");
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
            "<section class=\"kcol{}\" data-state=\"{}\"><h2>{} <span class=\"muted\">{total}</span></h2><ul>",
            if column == current { " on" } else { "" },
            column.as_str(),
            language.text(column_label(column))
        ));
        for card in held {
            body.push_str(&card_html(store, &state, account, space, card, &shown, &query, &csrf, language));
        }
        if total == 0 {
            body.push_str(&format!("<li class=\"muted\">{}</li>", language.text(i18n::TASKS_NONE)));
        }
        body.push_str("</ul></section>");
    }
    body.push_str("</div>");
    if let Some(card) = moved {
        body.push_str(&format!(
            "<p class=\"ksaid\" role=\"status\">{} : {} → {}</p>",
            language.text(if added { i18n::TASKS_ADDED } else { i18n::TASKS_MOVED }),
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
    Query(filter): Query<Folder>,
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
    // La tâche revient : la suivante apparaît, avec la même consigne et une échéance avancée.
    if to == CardState::Fait {
        crate::card_repeat::after_done(&store, &account, &card.id, now);
    }
    let card_id = enc(&card.id);
    let kept = filter.dossier.map_or_else(String::new, |folder| format!("&dossier={}", enc(&folder)));
    Redirect::to(&format!("/app/dashboard/{}/{BOARD_ID}?carte={card_id}{kept}#c-{card_id}", enc(&space))).into_response()
}

#[derive(Deserialize)]
pub struct AddForm {
    #[serde(default)]
    csrf: String,
    title: String,
    #[serde(default)]
    folder: String,
}

/// Une carte ajoutée à la main depuis le tableau, dans son espace ou un de ses dossiers.
pub(crate) async fn add_card(
    Ctx(app): Ctx<App>,
    headers: HeaderMap,
    Path((space, id)): Path<(String, String)>,
    Query(filter): Query<Folder>,
    Form(form): Form<AddForm>,
) -> Response {
    if !csrf_ok(&headers, &form.csrf) {
        return (StatusCode::FORBIDDEN, "Session expirée : rechargez la page.").into_response();
    }
    let Some(account) = current_account(&app, &headers) else {
        return Redirect::to("/").into_response();
    };
    if id != BOARD_ID {
        return StatusCode::NOT_FOUND.into_response();
    }
    let Some(store) = app.memory(&account) else {
        return StatusCode::SERVICE_UNAVAILABLE.into_response();
    };
    let Ok(state) = store.state() else {
        return StatusCode::SERVICE_UNAVAILABLE.into_response();
    };
    let known = state.spaces.contains_key(&(account.clone(), space.clone())) && !state.is_retired(&account, &space);
    let folder = if form.folder.is_empty() { &space } else { &form.folder };
    if !known || !tree(&state, &account, &space).contains(folder) {
        return StatusCode::NOT_FOUND.into_response();
    }
    let new = NewCard { space: folder, title: &form.title, ..NewCard::default() };
    match store.card_add(&account, &new, &account, arcula_core::now()) {
        Ok(card) => {
            let card = enc(&card);
            // La carte ajoutée reste visible : le filtre suit son dossier.
            let kept = filter.dossier.map_or_else(String::new, |_| format!("&dossier={}", enc(folder)));
            Redirect::to(&format!("/app/dashboard/{}/{BOARD_ID}?carte={card}&ajoutee=1{kept}#c-{card}", enc(&space))).into_response()
        }
        Err(arcula_core::Error::Invalid(_)) => {
            (StatusCode::BAD_REQUEST, Language::negotiate(&headers).text(i18n::TASKS_BAD_TITLE)).into_response()
        }
        Err(_) => StatusCode::SERVICE_UNAVAILABLE.into_response(),
    }
}
