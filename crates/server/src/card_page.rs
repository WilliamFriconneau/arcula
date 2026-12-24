// SPDX-License-Identifier: AGPL-3.0-only
//! La fiche d'une carte : son texte, son résultat et son fil de commentaires. La personne du compte
//! y écrit un résultat et des commentaires, par formulaire, sans JavaScript.

use arcula_core::{Card, State, Store, Writer};
use axum::extract::{Form, Path, Query, State as Ctx};
use axum::http::{HeaderMap, StatusCode};
use axum::response::{IntoResponse, Redirect, Response};
use serde::Deserialize;

use crate::card_board::{badges, column_label, meta, name_of, tree, BOARD_ID};
use crate::home::Zone;
use crate::i18n::{self, Language};
use crate::site::{csrf_ok, csrf_token, current_account, escape, memory_page};
use crate::ui::enc;
use crate::{civil, words, App};

/// En caractères : le stockage accepte 16 Kio, soit ce texte même avec des accents courants.
const TEXT_LENGTH: usize = 15_000;

/// Le texte écrit, échappé, avec ses liens cliquables. Les retours à la ligne sont gardés par le style.
fn rich(text: &str) -> String {
    text.split_inclusive(char::is_whitespace)
        .map(|piece| {
            let word = piece.trim_end();
            let space = &piece[word.len()..];
            let url = word.trim_end_matches(['.', ',', ';', ':', '!', '?', ')', '»']);
            if url.starts_with("https://") || url.starts_with("http://") {
                let rest = &word[url.len()..];
                format!(
                    "<a href=\"{url}\" rel=\"noreferrer noopener\" target=\"_blank\">{url}</a>{}{space}",
                    escape(rest),
                    url = escape(url)
                )
            } else {
                escape(piece)
            }
        })
        .collect()
}

/// La carte, si elle est bien de ce tableau : l'espace de l'adresse ou un de ses dossiers.
fn of_board(store: &Store, state: &State, account: &str, space: &str, board: &str, card: &str) -> Result<Card, StatusCode> {
    let known = board == BOARD_ID
        && state.spaces.contains_key(&(account.to_string(), space.to_string()))
        && !state.is_retired(account, space);
    match store.card(account, card, arcula_core::now()) {
        Ok(Some(card)) if known && tree(state, account, space).contains(&card.space) => Ok(card),
        Ok(_) => Err(StatusCode::NOT_FOUND),
        Err(_) => Err(StatusCode::SERVICE_UNAVAILABLE),
    }
}

fn address(space: &str, card: &str) -> String {
    format!("/app/dashboard/{}/{BOARD_ID}/carte/{}", enc(space), enc(card))
}

#[derive(Deserialize)]
pub struct Said {
    dit: Option<String>,
}

pub(crate) async fn show(
    Ctx(app): Ctx<App>,
    headers: HeaderMap,
    Path((space, board, id)): Path<(String, String, String)>,
    Query(said): Query<Said>,
) -> Response {
    let Some(account) = current_account(&app, &headers) else {
        return Redirect::to("/").into_response();
    };
    let Some(store) = app.memory(&account) else {
        return StatusCode::SERVICE_UNAVAILABLE.into_response();
    };
    let Ok(state) = store.state() else {
        return StatusCode::SERVICE_UNAVAILABLE.into_response();
    };
    let card = match of_board(&store, &state, &account, &space, &board, &id) {
        Ok(card) => card,
        Err(status) => return status.into_response(),
    };
    let language = Language::negotiate(&headers);
    let zone = Zone::from_headers(&headers);
    let Ok(comments) = store.card_comments(&account, &card.id) else {
        return StatusCode::SERVICE_UNAVAILABLE.into_response();
    };
    let csrf = escape(&csrf_token(&headers));
    let board_title = format!("{} · {}", language.text(i18n::TASKS), name_of(&state, &account, &space));
    let title = escape(&card.title);
    let at = address(&space, &card.id);
    let mut facts = vec![language.text(column_label(card.state)).to_string()];
    facts.extend(meta(&state, &account, &space, &card, language));
    let mut body = format!(
        "<div class=\"kfiche\"><p class=\"crumbs\"><a href=\"/app/dashboards\">{}</a> › <a href=\"/app/dashboard/{}/{BOARD_ID}?depuis=fiche#c-{}\">{}</a></p><h1>{title}</h1><p class=\"kmeta\">{}</p>{}",
        language.text(i18n::DASHBOARDS),
        enc(&space),
        enc(&card.id),
        escape(&board_title),
        facts.join(" · "),
        badges(&store, &account, &card, language),
    );
    let said = match said.dit.as_deref() {
        Some("commentaire") => Some(i18n::TASKS_COMMENTED),
        Some("resultat") => Some(i18n::TASKS_RESULT_SAVED),
        _ => None,
    };
    if let Some(said) = said {
        body.push_str(&format!("<p class=\"ksaid\" role=\"status\">{}</p>", language.text(said)));
    }
    if !card.body.trim().is_empty() {
        body.push_str(&format!("<p class=\"ktext kintro\">{}</p>", rich(&card.body)));
    }

    // Le résultat : lu d'abord ; le champ s'ouvre seul tant qu'il n'y en a pas.
    let result = card.result.as_deref().unwrap_or_default();
    let form = format!(
        "<form method=\"post\" action=\"{at}/resultat\"><input type=\"hidden\" name=\"csrf\" value=\"{csrf}\"><textarea name=\"text\" rows=\"4\" required maxlength=\"{TEXT_LENGTH}\" aria-label=\"{}\">{}</textarea><button>{}</button></form>",
        language.text(i18n::TASKS_RESULT),
        escape(result),
        language.text(i18n::TASKS_SAVE),
    );
    body.push_str(&format!("<section id=\"resultat\"><h2>{}</h2>", language.text(i18n::TASKS_RESULT)));
    if result.is_empty() {
        body.push_str(&form);
    } else {
        body.push_str(&format!(
            "<p class=\"ktext\">{}</p><details><summary>{}</summary>{form}</details>",
            rich(result),
            language.text(i18n::TASKS_EDIT)
        ));
    }
    for (label, value) in
        [(i18n::TASKS_VERSION, &card.delivered_version), (i18n::TASKS_PROOF, &card.delivered_proof)]
    {
        if let Some(value) = value {
            body.push_str(&format!("<p class=\"ktext\"><strong>{}</strong> {}</p>", language.text(label), rich(value)));
        }
    }
    body.push_str(&format!(
        "</section><section id=\"commentaires\"><h2>{} <span class=\"muted\">{}</span></h2>",
        language.text(i18n::TASKS_COMMENTS),
        comments.len()
    ));
    if !comments.is_empty() {
        body.push_str("<ol>");
        for comment in &comments {
            let day = words::localized_date(&civil::format_date(zone.day(comment.at)), language, false);
            body.push_str(&format!(
                "<li><p class=\"kmeta\"><strong>{}</strong> · {} {}</p><p class=\"ktext\">{}</p></li>",
                escape(&comment.author),
                escape(&day),
                zone.clock(comment.at),
                rich(&comment.body)
            ));
        }
        body.push_str("</ol>");
    }
    body.push_str(&format!(
        "<form method=\"post\" action=\"{at}/commenter\"><input type=\"hidden\" name=\"csrf\" value=\"{csrf}\"><textarea name=\"text\" rows=\"3\" required maxlength=\"{TEXT_LENGTH}\" aria-label=\"{label}\" placeholder=\"{label}\"></textarea><button>{}</button></form></section></div>",
        language.text(i18n::TASKS_SEND_COMMENT),
        label = language.text(i18n::TASKS_YOUR_COMMENT),
    ));
    memory_page(language, &format!("{} · {board_title}", card.title), &body).into_response()
}

#[derive(Deserialize)]
pub struct TextForm {
    #[serde(default)]
    csrf: String,
    #[serde(default)]
    text: String,
}

#[derive(Clone, Copy)]
enum Writing {
    Comment,
    Result,
}

async fn write(app: App, headers: HeaderMap, (space, board, id): (String, String, String), form: TextForm, what: Writing) -> Response {
    if !csrf_ok(&headers, &form.csrf) {
        return (StatusCode::FORBIDDEN, "Session expirée : rechargez la page.").into_response();
    }
    let Some(account) = current_account(&app, &headers) else {
        return Redirect::to("/").into_response();
    };
    let Some(store) = app.memory(&account) else {
        return StatusCode::SERVICE_UNAVAILABLE.into_response();
    };
    let Ok(state) = store.state() else {
        return StatusCode::SERVICE_UNAVAILABLE.into_response();
    };
    let card = match of_board(&store, &state, &account, &space, &board, &id) {
        Ok(card) => card,
        Err(status) => return status.into_response(),
    };
    // Un formulaire envoie des fins de ligne CRLF.
    let text = form.text.replace("\r\n", "\n");
    let text = text.trim();
    let now = arcula_core::now();
    let (written, said, anchor) = match what {
        Writing::Comment => (store.card_comment(&account, &card.id, &account, text, now), "commentaire", "commentaires"),
        // Le même texte renvoyé n'ajoute pas de ligne à l'historique.
        Writing::Result if card.result.as_deref() == Some(text) => (Ok(()), "resultat", "resultat"),
        Writing::Result => (
            store
                .card_result(&account, &card.id, Some(text), None, None, Writer::Person(&account), now)
                .map(|_| ()),
            "resultat",
            "resultat",
        ),
    };
    match written {
        Ok(()) => Redirect::to(&format!("{}?dit={said}#{anchor}", address(&space, &card.id))).into_response(),
        Err(arcula_core::Error::Invalid(_)) => {
            (StatusCode::BAD_REQUEST, Language::negotiate(&headers).text(i18n::TASKS_BAD_TEXT)).into_response()
        }
        Err(_) => StatusCode::SERVICE_UNAVAILABLE.into_response(),
    }
}

pub(crate) async fn comment(
    Ctx(app): Ctx<App>,
    headers: HeaderMap,
    Path(path): Path<(String, String, String)>,
    Form(form): Form<TextForm>,
) -> Response {
    write(app, headers, path, form, Writing::Comment).await
}

pub(crate) async fn result(
    Ctx(app): Ctx<App>,
    headers: HeaderMap,
    Path(path): Path<(String, String, String)>,
    Form(form): Form<TextForm>,
) -> Response {
    write(app, headers, path, form, Writing::Result).await
}

#[cfg(test)]
mod tests {
    use super::rich;

    #[test]
    fn text_is_escaped_and_only_web_addresses_become_links() {
        assert_eq!(
            rich("voir <b> https://exemple.org/a?x=1&y=2.\njavascript:alert(1)"),
            "voir &lt;b&gt; <a href=\"https://exemple.org/a?x=1&amp;y=2\" rel=\"noreferrer noopener\" target=\"_blank\">https://exemple.org/a?x=1&amp;y=2</a>.\njavascript:alert(1)"
        );
        assert!(!rich("https://exemple.org/\"onmouseover=\"x").contains("\"onmouseover"));
    }
}
