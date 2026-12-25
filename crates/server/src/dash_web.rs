// SPDX-License-Identifier: AGPL-3.0-only
//! Pages web des tableaux de bord : chaque bloc calculé par le serveur est dessiné en HTML
//! (jamais en JSON brut), et le bloc « entry » est un vrai formulaire de saisie.

use std::collections::HashMap;

use axum::extract::{Form, Path, Query, State};
use axum::http::{HeaderMap, StatusCode};
use axum::response::{IntoResponse, Redirect, Response};
use serde_json::{json, Value};

use crate::dashboards::WebDashboard;
use crate::i18n::{self, Language};
use crate::site::{csrf_ok, csrf_token, current_account, escape, memory_page, page};
use crate::ui::{enc, icon};
use crate::vendor;
use crate::words;
use crate::App;

#[derive(serde::Deserialize, Default)]
pub struct DashQuery {
    ok: Option<String>,
    reprendre: Option<usize>,
    /// Carte du tableau « Tâches » qui vient d’être déplacée.
    carte: Option<String>,
    ajoutee: Option<String>,
    dossier: Option<String>,
}

fn not_found(headers: &HeaderMap) -> Response {
    let language = Language::negotiate(headers);
    let title = language.text(i18n::DASHBOARD_NOT_FOUND_TITLE);
    let detail = language.text(i18n::DASHBOARD_NOT_FOUND_DETAIL);
    let backlink = language.text(i18n::BACK_TO_DASHBOARDS);
    let body = format!("<h1>{title}</h1><p>{detail}</p><p><a href=\"/app/dashboards\">{backlink}</a></p>");
    (StatusCode::NOT_FOUND, memory_page(language, title, &body)).into_response()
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
        Some(unit) if !unit.is_empty() && !label.ends_with(&format!("({unit})")) => format!("{label} ({unit})"),
        _ => label,
    }
}

/// The form text of a stored value: strings as they are, numbers and booleans as JSON.
fn choice_key(value: &Value) -> String {
    match value {
        Value::String(text) => text.clone(),
        other => other.to_string(),
    }
}

/// The closed list of a column, as (stored value, label), when the card has one.
fn choices_of(card: &Value, column: &str) -> Option<Vec<(Value, String)>> {
    let list = card["choices"][column].as_array()?;
    Some(
        list.iter()
            .map(|item| (item["value"].clone(), item["label"].as_str().map(str::to_string).unwrap_or_else(|| choice_key(&item["value"]))))
            .collect(),
    )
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
        let clock = matches!(column.as_str(), "heure" | "time") && (value.is_empty() || (value.len() == 5 && value.as_bytes()[2] == b':'));
        let input = match (choices_of(card, column), kind) {
            (Some(list), _) => {
                let mut select = format!("<select id=\"{f}\" name=\"{f}\"{req}><option value=\"\">—</option>", f = escape(&field));
                for (stored, label) in &list {
                    let key = choice_key(stored);
                    let selected = if key == value { " selected" } else { "" };
                    select.push_str(&format!("<option value=\"{}\"{selected}>{}</option>", escape(&key), escape(label)));
                }
                select.push_str("</select>");
                select
            }
            (None, kind) => match kind {
            "text" if clock => format!("<input type=\"time\" id=\"{f}\" name=\"{f}\" value=\"{v}\"{req}>", f = escape(&field), v = escape(&value)),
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
            },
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
    let chosen = choices_of(card, column).and_then(|list| list.into_iter().find(|(stored, _)| stored == value).map(|(_, label)| label));
    let shown = match (chosen, kind, value.as_str()) {
        (Some(label), _, _) => label,
        (None, "date", Some(text)) => words::date(text),
        _ => show(value),
    };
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

/// The unit and the label shown with a key figure. A count, a sum of products or a date
/// has no column name worth showing: the card title says what the figure is.
fn kpi_meta(card: &Value) -> (String, String) {
    let column = card["columns"][0].as_str().unwrap_or("");
    let found = card["schema"].as_array().and_then(|list| list.iter().find(|c| c["name"] == column));
    let aggregate = card["aggregate"].as_str().unwrap_or("last");
    let is_date = found.is_some_and(|c| c["kind"] == "date");
    if matches!(aggregate, "count" | "sum_product") || is_date {
        return (String::new(), String::new());
    }
    let text = |key: &str| found.and_then(|c| c[key].as_str()).unwrap_or("").to_string();
    (text("unit"), text("label"))
}

fn kpi_value(card: &Value) -> String {
    match card["value"].as_str() {
        Some(text) => words::date(text),
        None => show(&card["value"]),
    }
}

fn kpi_html(card: &Value) -> String {
    let (unit, label) = kpi_meta(card);
    let value = &card["value"];
    let mut out = format!("<p class=\"kpi\"><strong>{}</strong>", escape(&kpi_value(card)));
    if !unit.is_empty() && !value.is_null() {
        out.push_str(&format!(" <span class=\"kpi-u\">{}</span>", escape(&unit)));
    }
    out.push_str("</p>");
    if !label.is_empty() {
        out.push_str(&format!("<p class=\"muted\">{}</p>", escape(&label)));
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
        // Sous le point ; calé au bord seulement quand les points sont trop serrés.
        let anchor = if step >= 60.0 { "middle" } else if i == 0 { "start" } else if i == cats.len() - 1 { "end" } else { "middle" };
        let px = fx(i);
        svg.push_str(&format!("<text class=\"axis\" x=\"{px:.1}\" y=\"{}\" text-anchor=\"{anchor}\">{}</text>", h - 8.0, escape(&words::short_date(&cats[i]))));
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

/// A long title keeps every word: what follows the first « · » becomes the subtitle.
fn heading(title: &str) -> (String, String) {
    match title.split_once(" · ") {
        Some((head, rest)) => (head.to_string(), rest.to_string()),
        None => (title.to_string(), String::new()),
    }
}

fn width_of(card: &Value) -> &'static str {
    match card["width"].as_str() {
        Some("w3") => return "w3",
        Some("w6") => return "w6",
        Some("w8") => return "w8",
        Some("w12") => return "w12",
        _ => {}
    }
    match card["type"].as_str().or_else(|| card["kind"].as_str()).unwrap_or("") {
        "kpi" => "w3",
        "metric" | "timeline" | "entry" => "w6",
        "bar" => "w6",
        "line" => "w8",
        _ => "w12",
    }
}

/// Small script that renders each `.vchart` div from its `.vspec` JSON block.
/// `ast: true` makes Vega use its expression interpreter: no `eval`, so the
/// strict nonce-only CSP holds.
const VEGA_RENDER: &str = r#"<script>(function () {
  function render() {
    document.querySelectorAll('.vchart').forEach(function (div) {
      if (div.dataset.rendered) return;
      // A folded card has no width yet: it is drawn when it opens.
      if (div.closest('details:not([open])')) return;
      var specEl = div.parentElement && div.parentElement.querySelector('.vspec');
      if (!specEl) return;
      try {
        var spec = JSON.parse(specEl.textContent);
        vegaEmbed(div, spec, { actions: false, ast: true, renderer: 'svg' });
        div.dataset.rendered = '1';
      } catch (e) { console.error('vega', e); }
    });
  }
  document.addEventListener('toggle', render, true);
  if (document.readyState === 'loading') {
    document.addEventListener('DOMContentLoaded', render);
  } else { render(); }
})();</script>"#;

/// Renders a vega card: an optional manual legend (round swatches), the chart
/// container, and the filled Vega-Lite spec as a JSON block.
fn vega_html(card: &Value) -> String {
    let spec = &card["spec"];
    if spec.is_null() {
        return "<p class=\"muted\">Aucune spec pour ce graphique.</p>".to_string();
    }
    let mut out = String::new();
    if let Some(legend) = card["legend"].as_array() {
        out.push_str("<ul class=\"vlegend\">");
        for item in legend {
            let label = item["label"].as_str().unwrap_or("");
            let color = item["color"].as_str().unwrap_or("#888");
            out.push_str(&format!(
                "<li><span class=\"vsw\" style=\"background:{color}\"></span>{}</li>",
                escape(label)
            ));
        }
        out.push_str("</ul>");
    }
    let mut spec_json = spec.to_string();
    // Escape `</` so the JSON cannot break out of the script block.
    spec_json = spec_json.replace("</", "<\\/");
    out.push_str(&format!(
        "<div class=\"vchart\"></div><script type=\"application/json\" class=\"vspec\">{spec_json}</script>"
    ));
    out
}

/// Le bloc `kanban` : une colonne par état, avec le compte des cartes et le titre des
/// premières, chacune ouvrant sa fiche. Lecture seule : la page du tableau « Tâches » reste
/// l'endroit où l'on écrit et où l'on déplace.
fn kanban_html(card: &Value, space: &str, language: Language) -> String {
    let mut out = String::from("<div class=\"dgrid kanban blk\">");
    let rows = card["rows"].as_array().map(Vec::as_slice).unwrap_or(&[]);
    for state in crate::card_board::COLUMNS {
        let key = state.as_str();
        let label = language.text(crate::card_board::column_label(state));
        let count = card["counts"][key].as_u64().unwrap_or(0);
        out.push_str(&format!(
            "<div class=\"kcol\"><h3>{label} <span class=\"muted\">{count}</span></h3>",
        ));
        if count == 0 {
            out.push_str(&format!("<p class=\"muted\">{}</p></div>", language.text(i18n::TASKS_NONE)));
            continue;
        }
        out.push_str("<ul class=\"klist\">");
        for row in rows.iter().filter(|row| row["state"].as_str() == Some(key)) {
            let id = row["id"].as_str().unwrap_or("");
            let title = escape(row["title"].as_str().unwrap_or(""));
            let href = format!("/app/dashboard/{}/{}/carte/{}", escape(space), crate::card_board::BOARD_ID, escape(id));
            out.push_str(&format!("<li><a href=\"{href}\">{title}</a>"));
            if row["blocked"].is_string() {
                out.push_str(&format!(" <span class=\"chip warn\">{}</span>", language.text(i18n::TASKS_BLOCKED)));
            }
            out.push_str("</li>");
        }
        out.push_str("</ul></div>");
    }
    out.push_str("</div>");
    let board = format!("/app/dashboard/{}/{}", escape(space), crate::card_board::BOARD_ID);
    if card["truncated"].as_bool() == Some(true) {
        out.push_str(&format!(
            "<p class=\"muted\">{}</p>",
            language.text(i18n::TASKS_MORE)
        ));
    }
    out.push_str(&format!(
        "<p class=\"kmore\"><a href=\"{board}\">{}</a></p>",
        language.text(i18n::TASKS_BOARD_LINK)
    ));
    out
}

#[allow(clippy::too_many_arguments)]
fn render_card(
    card: &Value,
    index: usize,
    space: &str,
    id: &str,
    csrf: &str,
    values: &HashMap<String, String>,
    banner: &str,
    fold: Option<bool>,
    language: Language,
) -> String {
    let (head, rest) = heading(card["title"].as_str().filter(|t| !t.trim().is_empty()).unwrap_or("Bloc"));
    let mut title = format!("<h2>{}</h2>", escape(&head));
    if !rest.is_empty() {
        title.push_str(&format!("<p class=\"sub\">{}</p>", escape(&rest)));
    }
    let kind = card["type"].as_str().or_else(|| card["kind"].as_str()).unwrap_or("");
    let mut broken = false;
    let body = if card["unsupported"].is_string() {
        broken = true;
        "<p class=\"muted\">Bloc non pris en charge : ce type de bloc n'existe pas encore.</p>".to_string()
    } else if card["error"].is_string() {
        broken = true;
        "<p class=\"banner err\">Ce bloc ne peut pas être affiché. Demandez à votre assistant de le corriger.</p>".to_string()
    } else {
        match kind {
            "entry" => entry_form(card, index, space, id, csrf, values, banner),
            "kpi" => kpi_html(card),
            "line" => chart_html(card, false),
            "bar" => chart_html(card, true),
            "table" | "metric" => table_html(card),
            "timeline" => timeline_html(card),
            "vega" => vega_html(card),
            "kanban" => kanban_html(card, space, language),
            _ => {
                broken = true;
                "<p class=\"muted\">Bloc non pris en charge.</p>".to_string()
            }
        }
    };
    let width = if broken { "w6" } else { width_of(card) };
    let mut out = format!("<section class=\"dcard {width}\" id=\"carte-{index}\" data-type=\"{}\">", escape(if broken { "error" } else { kind }));
    if let (Some(open), false) = (fold, broken) {
        let open = if open { " open" } else { "" };
        out.push_str(&format!("<details{open}><summary>{title}</summary><div class=\"body\">{body}</div></details>"));
    } else {
        out.push_str(&format!("{title}<div class=\"body\">{body}</div>"));
    }
    out.push_str("</section>");
    out
}

fn icon_for(text: &str) -> &'static str {
    let text = text.to_lowercase();
    let has = |words: &[&str]| words.iter().any(|w| text.contains(w));
    if has(&["santé", "health", "séance", "seance"]) {
        "heart"
    } else if has(&["entra", "sport", "récup", "objectif"]) {
        "pulse"
    } else if has(&["maison", "home"]) {
        "home"
    } else if has(&["financ", "budget"]) {
        "coin"
    } else if has(&["projet"]) {
        "folder"
    } else {
        "dash"
    }
}

/// A small line of the first series of a chart card.
fn spark(card: &Value) -> Option<String> {
    let y = card["y"][0].as_str()?;
    let points: Vec<f64> = rows_of(card).iter().filter_map(|row| row["values"][y].as_f64()).collect();
    if points.len() < 2 {
        return None;
    }
    let low = points.iter().copied().fold(f64::MAX, f64::min);
    let span = (points.iter().copied().fold(f64::MIN, f64::max) - low).max(1e-9);
    let step = 200.0 / (points.len() - 1) as f64;
    let line: Vec<String> = points.iter().enumerate().map(|(i, v)| format!("{:.1},{:.1}", step * i as f64, 52.0 - 48.0 * (v - low) / span)).collect();
    Some(format!("<svg class=\"spark\" viewBox=\"0 0 200 56\" preserveAspectRatio=\"none\" aria-hidden=\"true\"><polyline points=\"{}\"/></svg>", line.join(" ")))
}

/// What a home tile shows: a key figure, else a small chart, else a count of lines.
fn preview(cards: &[Value]) -> (String, bool) {
    let usable = |card: &&Value| card["error"].is_null() && card["unsupported"].is_null();
    let named = |card: &Value| escape(&heading(card["title"].as_str().unwrap_or("")).0);
    let of = |card: &Value| card["type"].as_str().or_else(|| card["kind"].as_str()).unwrap_or("").to_string();
    if let Some(card) = cards.iter().filter(usable).find(|c| of(c) == "kpi" && !c["value"].is_null()) {
        let unit = kpi_meta(card).0;
        return (format!("<span class=\"figure\">{} <span class=\"kpi-u\">{}</span></span><span class=\"what\">{}</span>", escape(&kpi_value(card)), escape(&unit), named(card)), false);
    }
    if let Some((card, line)) = cards.iter().filter(usable).filter(|c| matches!(of(c).as_str(), "line" | "bar")).find_map(|c| spark(c).map(|line| (c, line))) {
        return (format!("{line}<span class=\"what\">{}</span>", named(card)), true);
    }
    if let Some(card) = cards.iter().filter(usable).find(|c| of(c) != "entry" && !rows_of(c).is_empty()) {
        let count = rows_of(card).len();
        let plural = if count > 1 { "s" } else { "" };
        return (format!("<span class=\"figure\">{count} <span class=\"kpi-u\">ligne{plural}</span></span><span class=\"what\">{}</span>", named(card)), false);
    }
    let count = cards.len();
    let plural = if count > 1 { "s" } else { "" };
    (format!("<span class=\"figure\">{count} <span class=\"kpi-u\">bloc{plural}</span></span>"), false)
}

/// The home of the dashboards: one tile each.
pub(crate) fn home(
    app: &App,
    account: &str,
    broken: &[(String, String)],
    language: crate::i18n::Language,
) -> String {
    let auth = arcula_core::KeyAuth::local(account);
    let now = arcula_core::now();
    let mut tiles = String::new();
    for found in crate::apps::listing(app, account) {
        tiles.push_str(&format!(
            "<a class=\"dtile\" href=\"/app/page/{}/{}\"><span class=\"dtile-head\">{}<strong>{}</strong></span><span class=\"when\">{} · {}</span></a>",
            enc(&found.space),
            enc(&found.id),
            icon(icon_for(&format!("{} {}", found.title, found.space))),
            escape(&found.title),
            escape(&words::label(&found.space)),
            language.text(crate::i18n::DASH_APPLICATION),
        ));
    }
    for (id, space) in crate::dashboards::listing(app, account) {
        let href = format!("/app/dashboard/{}/{}", enc(&space), enc(&id));
        match crate::dashboards::web_snapshot(app, &auth, &id, now) {
            Ok(WebDashboard { title, cards, updated_at, .. }) => {
                let (shown, wide) = preview(&cards);
                let when = words::localized_date(
                    &crate::civil::format_date(crate::civil::paris_today(updated_at)),
                    language,
                    false,
                );
                tiles.push_str(&format!(
                    "<a class=\"dtile{}\" href=\"{href}\"><span class=\"dtile-head\">{}<strong>{}</strong></span>{shown}<span class=\"when\">{} · {}</span></a>",
                    if wide { " wide" } else { "" },
                    icon(icon_for(&format!("{title} {space}"))),
                    escape(&title),
                    escape(&words::label(&space)),
                    language.format(crate::i18n::DASH_UPDATED, &[("date", &when)]),
                ));
            }
            Err(_) => tiles.push_str(&format!(
                "<a class=\"dtile\" href=\"{href}\"><strong>{}</strong></a>",
                language.text(crate::i18n::DASH_UNREADABLE)
            )),
        }
    }
    for (space, id) in broken {
        tiles.push_str(&format!(
            "<a class=\"dtile\" href=\"/app/dashboard/{}/{}\"><strong>{}</strong></a>",
            enc(space),
            enc(id),
            language.text(crate::i18n::DASH_UNREADABLE)
        ));
    }
    let title = language.text(crate::i18n::DASHBOARDS);
    // Les tableaux « Tâches » des coffres, d'office, en tête.
    let tasks = app
        .memory(account)
        .and_then(|store| {
            let state = store.state().ok()?;
            Some(crate::card_board::tiles(&store, &state, account, language))
        })
        .unwrap_or_default();
    // Un tableau « Tâches » est un tableau de bord : pas de « aucun tableau » à côté de lui.
    let empty = if tiles.is_empty() && tasks.is_empty() {
        format!("<p class=\"empty\">{}</p>", language.text(crate::i18n::DASH_EMPTY))
    } else {
        String::new()
    };
    if !empty.is_empty() {
        return format!("<h1>{title}</h1>{empty}");
    }
    format!("<h1>{title}</h1><div class=\"dhome\">{tasks}{tiles}</div>{empty}")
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
    let WebDashboard { space: found_space, title, cards, .. } = match crate::dashboards::web_snapshot(app, &auth, id, arcula_core::now()) {
        Ok(done) => done,
        Err(("store_unavailable", _)) => return unavailable(),
        Err(_) => return not_found(headers),
    };
    if found_space != space {
        return not_found(headers);
    }
    let csrf = csrf_token(headers);
    let language = Language::negotiate(headers);
    let mut body = format!(
        "<p class=\"crumbs\"><a href=\"/app/dashboards\">Tableaux de bord</a> › {title}</p><h1>{title}</h1><div class=\"dgrid\">",
        title = escape(&title)
    );
    let forms = cards.iter().filter(|card| card["type"] == "entry").count();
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
        // A card the user is working in (a message, values sent back) is always open.
        let busy = !banner.is_empty() || !values.is_empty();
        let fold = match card["fold"].as_str() {
            Some("open") => Some(true),
            Some("closed") => Some(busy),
            _ if card["type"] == "entry" => Some(forms <= 3 || busy),
            _ => None,
        };
        body.push_str(&render_card(card, index, space, id, &csrf, &values, &banner, fold, language));
    }
    body.push_str("</div>");
    if cards.iter().any(|c| c["type"] == "vega" || c["kind"] == "vega") {
        // Libraries vendored in the binary, no CDN: local cached files, with the page nonce.
        body.push_str(&vendor::script_tags());
        body.push_str(VEGA_RENDER);
    }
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
    if id == crate::card_board::BOARD_ID {
        let Some(store) = app.memory(&account) else { return unavailable() };
        return crate::card_board::page(&store, &account, &space, &headers, query.carte.as_deref(), query.ajoutee.is_some(), query.dossier.as_deref()).unwrap_or_else(|| not_found(&headers));
    }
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

/// Values the form does not show: `fixed` ones as written in the card, `generated`
/// ones computed now ("uuid": a new identifier, "date": the date column of the form).
fn add_hidden_values(card: &Value, columns: &[String], values: &mut serde_json::Map<String, Value>) {
    if let Some(fixed) = card["entry"]["fixed"].as_object() {
        for (name, value) in fixed {
            values.entry(name.clone()).or_insert_with(|| value.clone());
        }
    }
    let date_column = card["schema"]
        .as_array()
        .and_then(|list| list.iter().find(|c| c["kind"] == "date" && columns.iter().any(|name| c["name"] == name.as_str())))
        .and_then(|c| c["name"].as_str())
        .map(str::to_string);
    if let Some(generated) = card["entry"]["generated"].as_object() {
        for (name, how) in generated {
            let value = match how.as_str() {
                Some("uuid") => Some(json!(uuid::Uuid::new_v4().simple().to_string())),
                Some("date") => date_column.as_ref().and_then(|date| values.get(date).cloned()),
                _ => None,
            };
            if let Some(value) = value {
                values.entry(name.clone()).or_insert(value);
            }
        }
    }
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
    let WebDashboard { space: found_space, cards, .. } = match crate::dashboards::web_snapshot(&app, &auth, &id, arcula_core::now()) {
        Ok(done) => done,
        Err(_) => return not_found(&headers),
    };
    let card = match cards.get(index) {
        Some(card) if found_space == space && card["type"] == "entry" && card["error"].is_null() => card,
        _ => return not_found(&headers),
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
        if let Some(list) = choices_of(card, column) {
            match list.into_iter().find(|(stored, _)| choice_key(stored) == raw) {
                Some((stored, _)) => {
                    values.insert(column.clone(), stored);
                    continue;
                }
                None => return fail(format!("Choisissez une valeur de la liste pour « {label} »."), sent),
            }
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
    add_hidden_values(card, &columns, &mut values);
    let base = card["base"].as_str().unwrap_or("").to_string();
    let result = crate::mcp::run_tool(&app, &auth, "base_add", json!({"base": base, "rows": [{"values": values}]}));
    match result {
        Ok(_) => Redirect::to(&format!("/app/dashboard/{}/{}?ok={index}#carte-{index}", enc(&space), enc(&id))).into_response(),
        Err(detail) => {
            eprintln!("arcula: saisie refusée : {detail}");
            fail("La ligne n'a pas été enregistrée. Vérifiez les valeurs, puis réessayez.".to_string(), sent)
        }
    }
}
