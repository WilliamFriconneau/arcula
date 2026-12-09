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


fn cell(card: &Value, column: &str, value: &Value) -> String {
    let kind = card["schema"]
        .as_array()
        .and_then(|list| list.iter().find(|c| c["name"] == column))
        .and_then(|c| c["kind"].as_str())
        .unwrap_or("");
    let shown = show(value);
    let _ = kind;
    escape(&shown)
}

fn truncated_note(card: &Value) -> String {
    if card["truncated"] == json!(true) {
        "<p class=\"muted\">Seules les premières lignes sont affichées.</p>".to_string()
    } else {
        String::new()
    }
}

fn columns_of(card: &Value) -> Vec<String> {
    card["columns"].as_array().map(|l| l.iter().filter_map(|c| c.as_str().map(str::to_string)).collect()).unwrap_or_default()
}

fn rows_of(card: &Value) -> Vec<Value> {
    card["rows"].as_array().cloned().unwrap_or_default()
}

fn table_html(card: &Value) -> String {
    let columns = columns_of(card);
    let rows = rows_of(card);
    if rows.is_empty() {
        return "<p class=\"muted\">Aucune ligne pour l'instant.</p>".to_string();
    }
    let mut out = String::from("<div class=\"table-wrap\" tabindex=\"0\" role=\"region\" aria-label=\"Tableau\"><table><thead><tr>");
    for column in &columns {
        out.push_str(&format!("<th>{}</th>", escape(&label_of(card, column))));
    }
    out.push_str("</tr></thead><tbody>");
    for row in &rows {
        out.push_str("<tr>");
        for column in &columns {
            out.push_str(&format!("<td>{}</td>", cell(card, column, &row["values"][column.as_str()])));
        }
        out.push_str("</tr>");
    }
    out.push_str("</tbody></table></div>");
    out.push_str(&truncated_note(card));
    out
}

fn timeline_html(card: &Value) -> String {
    let columns = columns_of(card);
    let rows = rows_of(card);
    if rows.is_empty() {
        return "<p class=\"muted\">Aucune ligne pour l'instant.</p>".to_string();
    }
    let date_column = card["schema"]
        .as_array()
        .and_then(|list| list.iter().find(|c| c["kind"] == "date"))
        .and_then(|c| c["name"].as_str())
        .map(str::to_string)
        .or_else(|| columns.first().cloned())
        .unwrap_or_default();
    let mut out = String::from("<ol class=\"timeline\">");
    for row in &rows {
        let when = cell(card, &date_column, &row["values"][date_column.as_str()]);
        let details: Vec<String> = columns
            .iter()
            .filter(|c| **c != date_column)
            .filter(|c| !row["values"][c.as_str()].is_null())
            .map(|c| format!("<span class=\"tl-k\">{}</span> {}", escape(&label_of(card, c)), cell(card, c, &row["values"][c.as_str()])))
            .collect();
        out.push_str(&format!("<li><strong>{when}</strong><div class=\"tl-d\">{}</div></li>", details.join(" · ")));
    }
    out.push_str("</ol>");
    out.push_str(&truncated_note(card));
    out
}

fn kpi_html(card: &Value) -> String {
    let unit = card["schema"][0]["unit"].as_str().unwrap_or("");
    let value = &card["value"];
    let mut out = format!("<p class=\"kpi\"><strong>{}</strong>", escape(&show(value)));
    if !unit.is_empty() && !value.is_null() {
        out.push_str(&format!(" <span class=\"kpi-u\">{}</span>", escape(unit)));
    }
    out.push_str("</p>");
    let label = card["schema"][0]["label"].as_str().unwrap_or("");
    if !label.is_empty() {
        out.push_str(&format!("<p class=\"muted\">{}</p>", escape(label)));
    }
    if let (Some(now), Some(before), Some(days)) = (value.as_f64(), card["previous"].as_f64(), card["compare_days"].as_i64()) {
        let delta = now - before;
        let sign = if delta > 0.0 { "+" } else { "" };
        out.push_str(&format!("<p class=\"muted\">{sign}{} par rapport aux {days} jours précédents</p>", escape(&show(&json!((delta * 100.0).round() / 100.0)))));
    }
    if value.is_null() {
        out.push_str("<p class=\"muted\">Pas encore de valeur.</p>");
    }
    out
}

fn chart_html(card: &Value, bars: bool) -> String {
    let x = card["x"].as_str().unwrap_or("");
    let ys: Vec<String> = card["y"].as_array().map(|l| l.iter().filter_map(|c| c.as_str().map(str::to_string)).collect()).unwrap_or_default();
    let group = card["group"].as_str();
    let rows = rows_of(card);
    if rows.is_empty() || ys.is_empty() {
        return "<p class=\"muted\">Aucune donnée à tracer pour l'instant.</p>".to_string();
    }
    let mut cats: Vec<String> = Vec::new();
    for row in &rows {
        let label = show(&row["values"][x]);
        if !cats.contains(&label) {
            cats.push(label);
        }
    }
    let mut series: Vec<(String, Vec<Option<f64>>)> = Vec::new();
    let names: Vec<Option<String>> = match group {
        Some(g) => {
            let mut seen: Vec<Option<String>> = Vec::new();
            for row in &rows {
                let name = Some(show(&row["values"][g]));
                if !seen.contains(&name) {
                    seen.push(name);
                }
            }
            seen
        }
        None => vec![None],
    };
    for name in &names {
        for y in &ys {
            let title = match (name, ys.len()) {
                (Some(n), 1) => n.clone(),
                (Some(n), _) => format!("{} · {n}", label_of(card, y)),
                (None, _) => label_of(card, y),
            };
            let mut points = vec![None; cats.len()];
            for row in &rows {
                if let (Some(g), Some(n)) = (group, name) {
                    if &show(&row["values"][g]) != n {
                        continue;
                    }
                }
                let at = cats.iter().position(|c| *c == show(&row["values"][x])).unwrap_or(0);
                if let Some(v) = row["values"][y.as_str()].as_f64() {
                    points[at] = Some(v);
                }
            }
            series.push((title, points));
        }
    }
    let all: Vec<f64> = series.iter().flat_map(|(_, p)| p.iter().flatten().copied()).collect();
    if all.is_empty() {
        return "<p class=\"muted\">Aucune donnée à tracer pour l'instant.</p>".to_string();
    }
    let low = all.iter().copied().fold(f64::MAX, f64::min).min(if bars { 0.0 } else { f64::MAX });
    let high = all.iter().copied().fold(f64::MIN, f64::max);
    let (low, high) = if (high - low).abs() < 1e-9 { (low - 1.0, high + 1.0) } else { (low, high) };
    let (w, h, left, bottom, top, right) = (640.0_f64, 260.0_f64, 52.0_f64, 30.0_f64, 12.0_f64, 12.0_f64);
    let inner_w = w - left - right;
    let inner_h = h - top - bottom;
    let fy = |v: f64| top + inner_h * (1.0 - (v - low) / (high - low));
    let step = inner_w / cats.len() as f64;
    let fx = |i: usize| left + step * (i as f64 + 0.5);
    let mut svg = format!("<svg class=\"chart\" viewBox=\"0 0 {w} {h}\" role=\"img\" aria-label=\"Graphique : {}\">", escape(card["title"].as_str().unwrap_or("")));
    for tick in 0..=3 {
        let v = low + (high - low) * f64::from(tick) / 3.0;
        let y = fy(v);
        svg.push_str(&format!("<line class=\"grid\" x1=\"{left}\" x2=\"{}\" y1=\"{y:.1}\" y2=\"{y:.1}\"/><text class=\"axis\" x=\"{}\" y=\"{:.1}\" text-anchor=\"end\">{}</text>", w - right, left - 6.0, y + 4.0, escape(&show(&json!((v * 10.0).round() / 10.0)))));
    }
    let mut shown_labels: Vec<usize> = vec![0, cats.len() / 2, cats.len() - 1];
    shown_labels.dedup();
    for i in shown_labels {
        let anchor = if i == 0 { "start" } else if i == cats.len() - 1 { "end" } else { "middle" };
        let px = if i == 0 { left } else if i == cats.len() - 1 { w - right } else { fx(i) };
        svg.push_str(&format!("<text class=\"axis\" x=\"{px:.1}\" y=\"{}\" text-anchor=\"{anchor}\">{}</text>", h - 8.0, escape(&cats[i])));
    }
    let count = series.len().max(1);
    for (n, (_, points)) in series.iter().enumerate() {
        let class = format!("s{}", n % 8);
        if bars {
            let slot = step * 0.8 / count as f64;
            let base = fy(0.0_f64.max(low));
            for (i, value) in points.iter().enumerate() {
                if let Some(v) = value {
                    let bx = fx(i) - step * 0.4 + slot * n as f64;
                    let by = fy(*v);
                    let (y0, hh) = if by < base { (by, base - by) } else { (base, by - base) };
                    svg.push_str(&format!("<rect class=\"bar {class}\" x=\"{bx:.1}\" y=\"{y0:.1}\" width=\"{:.1}\" height=\"{:.1}\"/>", (slot - 1.0).max(1.0), hh.max(1.0)));
                }
            }
        } else {
            let path: Vec<String> = points.iter().enumerate().filter_map(|(i, v)| v.map(|v| format!("{:.1},{:.1}", fx(i), fy(v)))).collect();
            svg.push_str(&format!("<polyline class=\"ln {class}\" fill=\"none\" points=\"{}\"/>", path.join(" ")));
            for point in &path {
                let (px, py) = point.split_once(',').unwrap_or(("0", "0"));
                svg.push_str(&format!("<circle class=\"{class}\" cx=\"{px}\" cy=\"{py}\" r=\"3\"/>"));
            }
        }
    }
    svg.push_str("</svg>");
    let mut out = svg;
    if series.len() > 1 {
        out.push_str("<ul class=\"legend\">");
        for (n, (name, _)) in series.iter().enumerate() {
            out.push_str(&format!("<li><span class=\"sw s{}\"></span>{}</li>", n % 8, escape(name)));
        }
        out.push_str("</ul>");
    }
    if card["groups_truncated"] == json!(true) {
        out.push_str("<p class=\"muted\">Seuls les premiers groupes sont tracés.</p>");
    }
    out.push_str(&truncated_note(card));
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
            "kpi" => out.push_str(&kpi_html(card)),
            "line" => out.push_str(&chart_html(card, false)),
            "bar" => out.push_str(&chart_html(card, true)),
            "table" | "metric" => out.push_str(&table_html(card)),
            "timeline" => out.push_str(&timeline_html(card)),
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
