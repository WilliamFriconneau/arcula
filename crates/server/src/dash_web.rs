// SPDX-License-Identifier: AGPL-3.0-only
//! Pages web des tableaux de bord : chaque bloc calculé par le serveur est dessiné en HTML
//! (jamais en JSON brut), et le bloc « entry » est un vrai formulaire de saisie.

use std::collections::HashMap;

use axum::extract::{Form, Path, Query, State};
use axum::http::{HeaderMap, StatusCode};
use axum::response::{IntoResponse, Redirect, Response};
use serde_json::{json, Value};

use crate::site::{csrf_ok, csrf_token, current_account, escape, page};
use crate::ui::enc;
use crate::App;

#[derive(serde::Deserialize, Default)]
pub struct DashQuery {
    ok: Option<String>,
    reprendre: Option<usize>,
}

fn not_found() -> Response {
    (
        StatusCode::NOT_FOUND,
        page(
            "Tableau de bord introuvable",
            "<h1>Tableau de bord introuvable</h1><p>Ce tableau de bord n'existe pas ou a été retiré.</p><p><a href=\"/app/dashboards\">Retour aux tableaux de bord</a></p>",
        ),
    )
        .into_response()
}

fn unavailable() -> Response {
    (
        StatusCode::SERVICE_UNAVAILABLE,
        page("Indisponible", "<h1>Mémoire indisponible</h1><p>Réessayez dans un instant.</p>"),
    )
        .into_response()
}

/// Une valeur lisible : nombres sans zéros inutiles, virgule française, oui/non.
pub fn show(value: &Value) -> String {
    match value {
        Value::Null => "—".to_string(),
        Value::Bool(true) => "Oui".to_string(),
        Value::Bool(false) => "Non".to_string(),
        Value::Number(n) => match n.as_f64() {
            Some(f) if n.is_i64() || n.is_u64() => format!("{}", f as i64),
            Some(f) => {
                let text = format!("{f:.2}");
                text.trim_end_matches('0').trim_end_matches('.').replace('.', ",")
            }
            None => n.to_string(),
        },
        Value::String(text) => text.clone(),
        other => other.to_string(),
    }
}

fn label_of(card: &Value, column: &str) -> String {
    let schema = card["schema"].as_array().cloned().unwrap_or_default();
    let found = schema.iter().find(|c| c["name"] == column);
    let label = found.and_then(|c| c["label"].as_str()).unwrap_or(column).to_string();
    match found.and_then(|c| c["unit"].as_str()) {
        Some(unit) if !unit.is_empty() => format!("{label} ({unit})"),
        _ => label,
    }
}

fn entry_form(card: &Value, index: usize, space: &str, id: &str, csrf: &str, values: &HashMap<String, String>, banner: &str) -> String {
    let columns: Vec<String> = card["entry"]["columns"]
        .as_array()
        .map(|list| list.iter().filter_map(|c| c.as_str().map(str::to_string)).collect())
        .unwrap_or_default();
    let schema = card["schema"].as_array().cloned().unwrap_or_default();
    let defaults = card["entry"]["defaults"].as_object().cloned().unwrap_or_default();
    let mut out = String::new();
    out.push_str(banner);
    if card["writable"] != json!(true) {
        out.push_str("<p class=\"muted\">Ce compte peut lire ce tableau de bord, pas y ajouter de lignes.</p>");
        return out;
    }
    if card["entry"]["repeat_last"] == json!(true) && !card["entry"]["last"].is_null() {
        out.push_str(&format!(
            "<p><a class=\"btn secondary\" href=\"/app/dashboard/{}/{}?reprendre={index}#carte-{index}\">Reprendre la dernière série</a></p>",
            enc(space),
            enc(id)
        ));
    }
    out.push_str(&format!(
        "<form class=\"entry-form\" method=\"post\" action=\"/app/dashboard/{}/{}/saisie\"><input type=\"hidden\" name=\"csrf\" value=\"{}\"><input type=\"hidden\" name=\"card\" value=\"{index}\">",
        enc(space),
        enc(id),
        escape(csrf)
    ));
    for column in &columns {
        let meta = schema.iter().find(|c| c["name"] == column.as_str());
        let kind = meta.and_then(|c| c["kind"].as_str()).unwrap_or("text");
        let required = meta.map(|c| c["required"] == json!(true)).unwrap_or(false);
        let value = values
            .get(column)
            .cloned()
            .or_else(|| defaults.get(column).map(show).filter(|v| v != "—"))
            .unwrap_or_default();
        let field = format!("f_{column}");
        let req = if required { " required" } else { "" };
        let input = match kind {
            "date" => format!("<input type=\"date\" id=\"{f}\" name=\"{f}\" value=\"{v}\"{req}>", f = escape(&field), v = escape(&value)),
            "number" => format!("<input type=\"number\" step=\"any\" inputmode=\"decimal\" id=\"{f}\" name=\"{f}\" value=\"{v}\"{req}>", f = escape(&field), v = escape(&value)),
            "integer" => format!("<input type=\"number\" step=\"1\" inputmode=\"numeric\" id=\"{f}\" name=\"{f}\" value=\"{v}\"{req}>", f = escape(&field), v = escape(&value)),
            "bool" => {
                let sel = |want: &str| if value == want || (want == "1" && value == "Oui") || (want == "0" && value == "Non") { " selected" } else { "" };
                format!(
                    "<select id=\"{f}\" name=\"{f}\"{req}><option value=\"\">—</option><option value=\"1\"{a}>Oui</option><option value=\"0\"{b}>Non</option></select>",
                    f = escape(&field), a = sel("1"), b = sel("0")
                )
            }
            _ => format!("<input type=\"text\" id=\"{f}\" name=\"{f}\" value=\"{v}\" maxlength=\"500\"{req}>", f = escape(&field), v = escape(&value)),
        };
        out.push_str(&format!(
            "<div class=\"field\"><label for=\"{}\">{}{}</label>{input}</div>",
            escape(&field),
            escape(&label_of(card, column)),
            if required { " *" } else { "" }
        ));
    }
    out.push_str("<button type=\"submit\" class=\"btn\">Enregistrer</button></form>");
    out
}

fn render_card(
    card: &Value,
    index: usize,
    space: &str,
    id: &str,
    csrf: &str,
    values: &HashMap<String, String>,
    banner: &str,
) -> String {
    let title = card["title"].as_str().unwrap_or("Bloc");
    let mut out = format!("<section class=\"dcard\" id=\"carte-{index}\"><h2>{}</h2>", escape(title));
    if let Some(kind) = card["unsupported"].as_str() {
        out.push_str(&format!("<p class=\"muted\">Bloc non pris en charge : {}</p>", escape(kind)));
    } else if let Some(detail) = card["error"].as_str() {
        out.push_str(&format!("<p class=\"banner err\">Ce bloc ne peut pas être affiché : {}</p>", escape(detail)));
    } else {
        match card["type"].as_str().or_else(|| card["kind"].as_str()).unwrap_or("") {
            "entry" => out.push_str(&entry_form(card, index, space, id, csrf, values, banner)),
            other => out.push_str(&format!("<p class=\"muted\">Bloc non pris en charge : {}</p>", escape(other))),
        }
    }
    out.push_str("</section>");
    out
}

#[allow(clippy::too_many_arguments)]
fn render_page(
    app: &App,
    account: &str,
    headers: &HeaderMap,
    space: &str,
    id: &str,
    notice: Option<(usize, bool, String)>,
    submitted: Option<(usize, HashMap<String, String>)>,
    reprendre: Option<usize>,
    status: StatusCode,
) -> Response {
    let auth = arcula_core::KeyAuth::local(account);
    let (found_space, title, cards) = match crate::dashboards::web_snapshot(app, &auth, id, arcula_core::now()) {
        Ok(done) => done,
        Err(("store_unavailable", _)) => return unavailable(),
        Err(_) => return not_found(),
    };
    if found_space != space {
        return not_found();
    }
    let csrf = csrf_token(headers);
    let mut body = format!("<h1>{}</h1>", escape(&title));
    for (index, card) in cards.iter().enumerate() {
        let mut values: HashMap<String, String> = HashMap::new();
        let mut banner = String::new();
        if let Some((card_index, ok, text)) = &notice {
            if *card_index == index {
                banner = format!("<p class=\"banner {}\" role=\"status\">{}</p>", if *ok { "ok" } else { "err" }, escape(text));
            }
        }
        if let Some((card_index, sent)) = &submitted {
            if *card_index == index {
                values = sent.clone();
            }
        }
        if reprendre == Some(index) {
            if let Some(last) = card["entry"]["last"]["values"].as_object() {
                let schema = card["schema"].as_array().cloned().unwrap_or_default();
                for (name, value) in last {
                    let is_date = schema.iter().any(|c| c["name"] == name.as_str() && c["kind"] == "date");
                    if !is_date && !value.is_null() {
                        values.insert(name.clone(), if let Value::Bool(b) = value { (if *b { "1" } else { "0" }).to_string() } else { show(value) }.replace(',', "."));
                    }
                }
            }
        }
        body.push_str(&render_card(card, index, space, id, &csrf, &values, &banner));
    }
    body.push_str("<p><a href=\"/app/dashboards\">Retour</a></p>");
    let mut response = page(&title, &body).into_response();
    *response.status_mut() = status;
    response
}

pub async fn dashboard_page(
    State(app): State<App>,
    headers: HeaderMap,
    Path((space, id)): Path<(String, String)>,
    Query(query): Query<DashQuery>,
) -> Response {
    let Some(account) = current_account(&app, &headers) else {
        return Redirect::to("/").into_response();
    };
    let broken = app
        .memory(&account)
        .and_then(|store| store.state().ok())
        .is_some_and(|state| state.broken_dashboards.contains_key(&(account.clone(), space.clone(), id.clone())));
    if broken {
        return crate::site::broken_dashboard(&id);
    }
    let notice = query.ok.as_deref().and_then(|n| n.parse::<usize>().ok()).map(|i| (i, true, "Ligne enregistrée.".to_string()));
    render_page(&app, &account, &headers, &space, &id, notice, None, query.reprendre, StatusCode::OK)
}

pub async fn dashboard_entry(
    State(app): State<App>,
    headers: HeaderMap,
    Path((space, id)): Path<(String, String)>,
    Form(form): Form<Vec<(String, String)>>,
) -> Response {
    let field = |name: &str| form.iter().find(|(k, _)| k == name).map(|(_, v)| v.clone()).unwrap_or_default();
    if !csrf_ok(&headers, &field("csrf")) {
        return (StatusCode::FORBIDDEN, page("Sécurité", "<h1>Session expirée</h1><p>Votre session est ancienne. <a href=\"/\">Reconnectez-vous</a>, puis réessayez.</p>")).into_response();
    }
    let Some(account) = current_account(&app, &headers) else {
        return Redirect::to("/").into_response();
    };
    let index: usize = field("card").parse().unwrap_or(usize::MAX);
    let auth = arcula_core::KeyAuth::local(&account);
    let (found_space, _, cards) = match crate::dashboards::web_snapshot(&app, &auth, &id, arcula_core::now()) {
        Ok(done) => done,
        Err(_) => return not_found(),
    };
    let card = match cards.get(index) {
        Some(card) if found_space == space && card["type"] == "entry" && card["error"].is_null() => card,
        _ => return not_found(),
    };
    let sent: HashMap<String, String> = form
        .iter()
        .filter_map(|(k, v)| k.strip_prefix("f_").map(|name| (name.to_string(), v.clone())))
        .collect();
    let columns: Vec<String> = card["entry"]["columns"].as_array().map(|l| l.iter().filter_map(|c| c.as_str().map(str::to_string)).collect()).unwrap_or_default();
    let schema = card["schema"].as_array().cloned().unwrap_or_default();
    let mut values = serde_json::Map::new();
    let fail = |text: String, sent: HashMap<String, String>| {
        render_page(&app, &account, &headers, &space, &id, Some((index, false, text)), Some((index, sent)), None, StatusCode::BAD_REQUEST)
    };
    for column in &columns {
        let raw = sent.get(column).map(|v| v.trim().to_string()).unwrap_or_default();
        let meta = schema.iter().find(|c| c["name"] == column.as_str());
        let kind = meta.and_then(|c| c["kind"].as_str()).unwrap_or("text");
        let label = label_of(card, column);
        if raw.is_empty() {
            if meta.map(|c| c["required"] == json!(true)).unwrap_or(false) {
                return fail(format!("Le champ « {label} » est obligatoire."), sent);
            }
            continue;
        }
        let parsed = match kind {
            "number" => raw.replace(',', ".").parse::<f64>().ok().filter(|f| f.is_finite()).map(|f| json!(f)),
            "integer" => raw.parse::<i64>().ok().map(|n| json!(n)),
            "bool" => match raw.as_str() {
                "1" | "true" | "oui" => Some(json!(true)),
                "0" | "false" | "non" => Some(json!(false)),
                _ => None,
            },
            "date" => (raw.len() == 10 && raw.as_bytes()[4] == b'-' && raw.as_bytes()[7] == b'-').then(|| json!(raw)),
            _ => Some(json!(raw)),
        };
        match parsed {
            Some(value) => {
                values.insert(column.clone(), value);
            }
            None => return fail(format!("La valeur du champ « {label} » n'est pas valide."), sent),
        }
    }
    if values.is_empty() {
        return fail("Remplissez au moins un champ.".to_string(), sent);
    }
    let base = card["base"].as_str().unwrap_or("").to_string();
    let result = crate::mcp::run_tool(&app, &auth, "base_add", json!({"base": base, "rows": [{"values": values}]}));
    match result {
        Ok(_) => Redirect::to(&format!("/app/dashboard/{}/{}?ok={index}#carte-{index}", enc(&space), enc(&id))).into_response(),
        Err(detail) => fail(format!("La ligne n'a pas été enregistrée : {detail}"), sent),
    }
}
