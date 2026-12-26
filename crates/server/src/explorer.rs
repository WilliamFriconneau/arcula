// SPDX-License-Identifier: AGPL-3.0-only
//! The explorer: everything a folder holds (folders, notes, tables, dashboards, tasks,
//! files), as in a desktop file manager. Read only; no script, the address holds the view.

use std::collections::{HashMap, HashSet};

use arcula_core::{Card, FileStatus, Note, NoteStatus, State};
use axum::extract::{Path, Query, State as AxumState};
use axum::http::{HeaderMap, StatusCode};
use axum::response::{IntoResponse, Redirect, Response};
use serde::Deserialize;

use crate::i18n::{self, Language};
use crate::site::{current_account, escape, memory_page, page_date, unavailable};
use crate::ui::{enc, icon, TreeData};
use crate::App;

/// Items drawn on one screen.
const PAGE: usize = 60;

#[derive(Deserialize, Default)]
pub(crate) struct View {
    #[serde(default)]
    v: String,
    #[serde(default)]
    tri: String,
    #[serde(default)]
    q: String,
    #[serde(default)]
    page: Option<usize>,
    #[serde(default)]
    sel: String,
}

impl View {
    /// A plain opening of the folder, with no list, sort, search, page or selection asked for.
    fn landing(&self) -> bool {
        self.v.is_empty() && self.tri.is_empty() && self.q.is_empty() && self.page.is_none() && self.sel.is_empty()
    }

    fn list(&self) -> bool {
        self.v == "liste"
    }

    fn sort(&self) -> &str {
        match self.tri.as_str() {
            "date" => "date",
            "type" => "type",
            "taille" => "taille",
            _ => "nom",
        }
    }
}

/// The address of a folder that keeps the way of looking at it.
fn address(space: &str, list: bool, sort: &str, extra: &[(&str, &str)]) -> String {
    let mut pairs = Vec::new();
    if list {
        pairs.push("v=liste".to_string());
    }
    if sort != "nom" {
        pairs.push(format!("tri={sort}"));
    }
    for (key, value) in extra {
        if !value.is_empty() {
            pairs.push(format!("{key}={}", enc(value)));
        }
    }
    let query = if pairs.is_empty() { String::new() } else { format!("?{}", pairs.join("&")) };
    format!("/app/explorer/{}{query}", enc(space))
}

struct Item {
    key: String,
    name: String,
    class: &'static str,
    kind: String,
    href: String,
    at: Option<i64>,
    weight: u64,
    size: String,
    visual: String,
}

fn drawing(name: &str) -> String {
    format!(r#"<span class="xp-visual xp-icon" aria-hidden="true">{}</span>"#, icon(name))
}

fn count_label(count: usize, language: Language) -> String {
    match count {
        0 => language.text(i18n::XP_NOTHING).to_string(),
        1 => language.format(i18n::XP_ITEM, &[("count", "1")]),
        n => language.format(i18n::XP_ITEMS, &[("count", &n.to_string())]),
    }
}

pub(crate) fn bytes_label(bytes: u64, language: Language) -> String {
    let (o, ko, mo, comma) = match language {
        Language::French => ("o", "ko", "Mo", ","),
        Language::English => ("B", "kB", "MB", "."),
    };
    if bytes < 1_000 {
        format!("{bytes} {o}")
    } else if bytes < 999_500 {
        format!("{} {ko}", (bytes + 500) / 1_000)
    } else {
        format!("{} {mo}", format!("{:.1}", bytes as f64 / 1e6).replace('.', comma))
    }
}

fn live_note(note: &Note) -> bool {
    matches!(note.status, NoteStatus::Active | NoteStatus::Confirmed)
}

/// Number of things directly inside each folder.
fn counts(state: &State, account: &str, tree: &TreeData, cards: &[Card]) -> HashMap<String, usize> {
    let mut found: HashMap<String, usize> = HashMap::new();
    let mut add = |space: &str| *found.entry(space.to_string()).or_default() += 1;
    for space in tree.all() {
        tree.children_of(&space).iter().for_each(|_| add(&space));
    }
    state.notes.values().filter(|n| n.account == account && live_note(n)).for_each(|n| add(&n.space));
    let dashboards = crate::dashboards::titles(state, account);
    dashboards.iter().for_each(|(_, space, ..)| add(space));
    let manifests: HashSet<&str> = dashboards.iter().map(|(id, ..)| id.as_str()).collect();
    state
        .files
        .values()
        .filter(|f| f.account == account && f.status == FileStatus::Active && !manifests.contains(f.id.as_str()))
        .for_each(|f| add(&f.space));
    state.live_bases(account).for_each(|b| add(&b.space));
    cards.iter().for_each(|c| add(&c.space));
    found
}

/// Everything directly inside one folder.
fn items(
    state: &State,
    account: &str,
    tree: &TreeData,
    cards: &[Card],
    space: &str,
    view: &View,
    language: Language,
) -> Vec<Item> {
    let mut found = Vec::new();
    let inside = counts(state, account, tree, cards);
    for child in tree.children_of(space) {
        let count = inside.get(child).copied().unwrap_or(0);
        found.push(Item {
            key: format!("d:{child}"),
            name: tree.label(child).to_string(),
            class: "folder",
            kind: language.text(i18n::XP_FOLDER).to_string(),
            href: address(child, view.list(), view.sort(), &[]),
            at: None,
            weight: count as u64,
            size: count_label(count, language),
            visual: drawing("folder"),
        });
    }
    for note in state.notes_in(account, space).into_iter().filter(|n| live_note(n)) {
        let task = crate::stats::kind_of(note) == "todo";
        let excerpt = crate::site::note_excerpt(note);
        found.push(Item {
            key: format!("n:{}", note.id),
            name: crate::site::note_title(note),
            class: if task { "task" } else { "note" },
            kind: language.text(if task { i18n::XP_TASK } else { i18n::XP_NOTE }).to_string(),
            href: format!("/app/note/{}/{}", enc(space), enc(&note.id)),
            at: Some(note.updated_at),
            weight: note.body.len() as u64,
            size: bytes_label(note.body.len() as u64, language),
            visual: if excerpt.is_empty() {
                drawing("pen")
            } else {
                format!(r#"<span class="xp-visual xp-text" aria-hidden="true">{}<span>{}</span></span>"#, icon("pen"), escape(&excerpt))
            },
        });
    }
    let root = tree.ancestors(space).first().cloned().unwrap_or_else(|| space.to_string());
    for card in cards.iter().filter(|c| c.space == space) {
        found.push(Item {
            key: format!("c:{}", card.id),
            name: card.title.clone(),
            class: "task",
            kind: language.text(i18n::XP_TASK).to_string(),
            href: format!("/app/dashboard/{}/{}/carte/{}", enc(&root), crate::card_board::BOARD_ID, enc(&card.id)),
            at: Some(card.updated_at),
            weight: 0,
            size: language.text(crate::card_board::column_label(card.state)).to_string(),
            visual: drawing("tasks"),
        });
    }
    for base in state.live_bases(account).filter(|b| b.space == space) {
        let count = base.active_count();
        let rows = if count > 1 { i18n::TABLES_ROW_MANY } else { i18n::TABLES_ROW_ONE };
        found.push(Item {
            key: format!("t:{}", base.id),
            name: crate::words::label(&base.name),
            class: "table",
            kind: language.text(i18n::KIND_TABLE).to_string(),
            href: format!("/app/base/{}/{}", enc(space), enc(&base.id)),
            at: Some(base.row_log.iter().map(|row| row.created_at).max().unwrap_or(base.created_at)),
            weight: count as u64,
            size: language.format(rows, &[("count", &count.to_string())]),
            // The icon takes the place of the rows where the thumbnail is too small to read.
            visual: crate::home::table_visual(base)
                .replace("obj-visual", "xp-visual")
                .replacen(r#"aria-hidden="true">"#, &format!(r#"aria-hidden="true">{}"#, icon("table")), 1),
        });
    }
    let dashboards = crate::dashboards::titles(state, account);
    for (id, _, title, at) in dashboards.iter().filter(|(_, s, ..)| s == space) {
        found.push(Item {
            key: format!("b:{id}"),
            name: title.clone(),
            class: "dash",
            kind: language.text(i18n::XP_DASHBOARD).to_string(),
            href: format!("/app/dashboard/{}/{}", enc(space), enc(id)),
            at: Some(*at),
            weight: 0,
            size: "—".to_string(),
            visual: drawing("dash"),
        });
    }
    let files = state.files.values().filter(|f| {
        f.account == account
            && f.space == space
            && f.status == FileStatus::Active
            // A dashboard manifest already appears as its dashboard.
            && !dashboards.iter().any(|(id, ..)| *id == f.id)
    });
    for file in files {
        let extension = file.name.rsplit_once('.').map(|(_, e)| e.to_ascii_uppercase()).unwrap_or_default();
        let app_page = file.name.ends_with(".app.html");
        let report = !app_page && matches!(extension.as_str(), "HTML" | "HTM");
        let (class, kind) = match extension.as_str() {
            _ if app_page => ("page", language.text(i18n::XP_PAGE).to_string()),
            _ if report => ("report", language.text(i18n::XP_REPORT).to_string()),
            "STL" | "3MF" | "GLB" | "GLTF" | "OBJ" | "STEP" | "STP" => ("solid", "3D".to_string()),
            "PNG" | "JPG" | "JPEG" | "WEBP" | "GIF" | "HEIC" => ("image", language.text(i18n::KIND_IMAGE).to_string()),
            "" => ("file", language.text(i18n::KIND_FILE).to_string()),
            other => ("file", other.chars().take(5).collect()),
        };
        let visual = crate::derive::picture(file, &extension)
            .map(|img| img.replace("obj-visual", "xp-visual"))
            .unwrap_or_else(|| {
                // Une page et un rapport n'ont pas de vignette : leur document vaut mieux
                // que le mot « HTML » dans une case vide.
                if matches!(class, "page" | "report") {
                    return drawing("page");
                }
                let short: String = extension.chars().take(5).collect();
                format!(r#"<span class="xp-visual xp-icon xp-ext" aria-hidden="true">{}</span>"#, escape(&short))
            });
        let href = if app_page {
            format!("/app/page/{}/{}", enc(space), enc(&file.id))
        } else {
            format!("/app/files/{}?fichier={}", enc(space), enc(&file.id))
        };
        found.push(Item {
            key: format!("f:{}", file.id),
            name: file.name.clone(),
            class,
            kind,
            href,
            at: Some(file.created_at),
            weight: file.size,
            size: bytes_label(file.size, language),
            visual,
        });
    }
    found
}

/// Folders first, as in a file manager, then the order asked for.
fn order(items: &mut [Item], sort: &str) {
    items.sort_by_cached_key(|item| {
        let (rank, text) = match sort {
            "date" => (-item.at.unwrap_or(0), String::new()),
            "taille" => (-(item.weight.min(i64::MAX as u64) as i64), String::new()),
            "type" => (0, crate::dedup::fold(&item.kind)),
            _ => (0, String::new()),
        };
        (item.class != "folder", rank, text, crate::dedup::fold(&item.name), item.key.clone())
    });
}

/// The first vault, or an empty memory.
pub(crate) async fn root(AxumState(app): AxumState<App>, headers: HeaderMap) -> Response {
    let Some(account) = current_account(&app, &headers) else {
        return Redirect::to("/").into_response();
    };
    let first = {
        let Some(store) = app.memory(&account) else { return unavailable() };
        let Ok(state) = store.state() else { return unavailable() };
        TreeData::build(&state, &account).roots().first().cloned()
    };
    let language = Language::negotiate(&headers);
    match first {
        Some(space) => Redirect::to(&format!("/app/explorer/{}", enc(&space))).into_response(),
        None => {
            let title = language.text(i18n::EXPLORER);
            let body = format!("<h1>{title}</h1><div class=\"empty\">{}</div>", language.text(i18n::XP_EMPTY));
            memory_page(language, title, &body)
        }
    }
}

/// Opening a folder: its progress first when it follows a repository, else its files.
pub(crate) async fn folder(
    AxumState(app): AxumState<App>,
    headers: HeaderMap,
    Path(space): Path<String>,
    Query(view): Query<View>,
) -> Response {
    if view.landing() {
        if let Some(account) = current_account(&app, &headers) {
            if crate::progress::linked(&app, &account, &space) {
                return Redirect::to(&format!("/app/explorer/{}/suivi", enc(&space))).into_response();
            }
        }
    }
    listing(app, headers, space, view).await
}

/// The files of a folder, at the address that reaches them whatever the progress shows.
pub(crate) async fn files(
    AxumState(app): AxumState<App>,
    headers: HeaderMap,
    Path(space): Path<String>,
    Query(view): Query<View>,
) -> Response {
    listing(app, headers, space, view).await
}

async fn listing(app: App, headers: HeaderMap, space: String, view: View) -> Response {
    let Some(account) = current_account(&app, &headers) else {
        return Redirect::to("/").into_response();
    };
    let language = Language::negotiate(&headers);
    let Some(store) = app.memory(&account) else { return unavailable() };
    let Ok(state) = store.state() else { return unavailable() };
    let tree = TreeData::build(&state, &account);
    if !tree.all().contains(&space) {
        let title = language.text(i18n::SPACE_NOT_FOUND);
        let body = format!(
            "<h1>{title}</h1><p><a class=\"btn\" href=\"/app/explorer\">{}</a></p>",
            language.text(i18n::EXPLORER)
        );
        let mut response = memory_page(language, title, &body);
        *response.status_mut() = StatusCode::NOT_FOUND;
        return response;
    }
    let Ok(cards) = store.cards(&account, None, arcula_core::now()) else { return unavailable() };
    let mut all = items(&state, &account, &tree, &cards, &space, &view, language);
    // The title written inside a manifest is read once the memory is released: reading it
    // takes the same lock.
    drop(store);
    let auth = arcula_core::KeyAuth::local(&account);
    let now = arcula_core::now();
    for item in all.iter_mut().filter(|item| item.class == "dash") {
        if let Some(id) = item.key.strip_prefix("b:") {
            if let Ok(found) = crate::dashboards::web_snapshot(&app, &auth, id, now) {
                item.name = found.title;
            }
        }
    }
    order(&mut all, view.sort());
    let (map, progress) = (crate::codemap::offered(&app, &account), crate::progress::offered(&app));
    let switch = (map || progress).then(|| {
        let folder = format!("/app/explorer/{}", enc(&space));
        crate::codemap::switch(language, &folder, crate::codemap::Tab::Files, map, progress)
    });
    let body = render(&tree, &space, &view, all, switch.as_deref().unwrap_or(""), language);
    memory_page(language, tree.label(&space), &body)
}

fn render(tree: &TreeData, space: &str, view: &View, mut all: Vec<Item>, switch: &str, language: Language) -> String {
    let (list, sort) = (view.list(), view.sort());
    let needle = crate::dedup::fold(view.q.trim());
    if !needle.is_empty() {
        all.retain(|item| crate::dedup::fold(&item.name).contains(&needle));
    }
    let pages = all.len().div_ceil(PAGE).max(1);
    let page = view.page.unwrap_or(1).clamp(1, pages);
    let page_text = if page > 1 { page.to_string() } else { String::new() };
    let here = |sel: &str| address(space, list, sort, &[("q", &view.q), ("page", &page_text), ("sel", sel)]);
    let chosen = all.iter().find(|item| item.key == view.sel);
    let chain = tree.ancestors(space);
    let vault = chain.first().map(String::as_str).unwrap_or(space);

    let vaults: String = tree
        .roots()
        .iter()
        .map(|root| {
            let mark = if root == vault { " aria-current=\"true\"" } else { "" };
            format!(
                "<a href=\"{}\"{mark}>{}<span>{}</span></a>",
                escape(&address(root, list, sort, &[])),
                icon("disk"),
                escape(tree.label(root))
            )
        })
        .collect();
    let mut out = format!("<style>{CSS}</style><div class=\"xp{}\">", if chosen.is_some() { " xp-selected" } else { "" });
    let vaults_label = language.text(i18n::XP_VAULTS);
    out.push_str(&format!(
        "<nav class=\"xp-side\" aria-label=\"{vaults_label}\"><p>{vaults_label}</p>{vaults}</nav>\
         <section class=\"xp-main\"><details class=\"xp-vaults\"><summary>{}<span>{}</span> ▾</summary><nav aria-label=\"{vaults_label}\">{vaults}</nav></details>",
        icon("disk"),
        escape(tree.label(vault)),
    ));

    // A la racine d'un coffre, le titre repete le choix du coffre sur petit ecran.
    let root = chain.is_empty() && space == vault;
    out.push_str(if root { "<div class=\"xp-bar xp-root\">" } else { "<div class=\"xp-bar\">" });
    if let Some(parent) = chain.last() {
        out.push_str(&format!(
            "<a class=\"xp-up\" href=\"{}\" aria-label=\"{}\">‹</a>",
            escape(&address(parent, list, sort, &[])),
            language.text(i18n::XP_UP)
        ));
    }
    out.push_str("<ol class=\"xp-path\">");
    for step in &chain {
        out.push_str(&format!(
            "<li><a href=\"{}\">{}</a></li>",
            escape(&address(step, list, sort, &[])),
            escape(tree.label(step))
        ));
    }
    out.push_str(&format!("<li><h1>{}</h1></li></ol></div>", escape(tree.label(space))));
    out.push_str(switch);

    let search = language.text(i18n::XP_SEARCH);
    out.push_str(&format!(
        "<div class=\"xp-tools\"><form method=\"get\" action=\"/app/explorer/{}\" role=\"search\">{}{}<input type=\"search\" name=\"q\" value=\"{}\" placeholder=\"{}\" aria-label=\"{search}\"></form><span class=\"xp-seg\">",
        enc(space),
        if list { "<input type=\"hidden\" name=\"v\" value=\"liste\">" } else { "" },
        if sort != "nom" { format!("<input type=\"hidden\" name=\"tri\" value=\"{sort}\">") } else { String::new() },
        escape(view.q.trim()),
        language.text(i18n::XP_SEARCH_HINT),
    ));
    for (as_list, drawn, label) in [(false, "grid", i18n::XP_GRID), (true, "table", i18n::XP_LIST)] {
        out.push_str(&format!(
            "<a href=\"{}\" aria-label=\"{label}\" title=\"{label}\"{}>{}</a>",
            escape(&address(space, as_list, sort, &[("q", &view.q)])),
            if as_list == list { " aria-current=\"true\"" } else { "" },
            icon(drawn),
            label = language.text(label),
        ));
    }
    out.push_str(&format!(
        "</span><a class=\"xp-add\" href=\"/app/files/{}\" aria-label=\"{label}\">{}<span>{label}</span></a></div>",
        enc(space),
        icon("plus"),
        label = language.text(i18n::XP_ADD_FILE)
    ));
    out.push_str(&format!("<p class=\"xp-sort\"><span>{}</span>", language.text(i18n::XP_SORT)));
    for (key, label) in [("nom", i18n::XP_NAME), ("date", i18n::XP_CHANGED), ("taille", i18n::XP_SIZE), ("type", i18n::XP_TYPE)] {
        out.push_str(&format!(
            "<a href=\"{}\"{}>{}{}</a>",
            escape(&address(space, list, key, &[("q", &view.q)])),
            if key == sort { " aria-current=\"true\"" } else { "" },
            language.text(label),
            // The way of the chosen order: names go up, dates and sizes start with the largest.
            match (key == sort, key) {
                (false, _) => "",
                (true, "date" | "taille") => "<span aria-hidden=\"true\">↓</span>",
                (true, _) => "<span aria-hidden=\"true\">↑</span>",
            }
        ));
    }
    if !all.is_empty() {
        out.push_str(&format!("<span class=\"xp-total\">{}</span>", count_label(all.len(), language)));
    }
    out.push_str("</p>");

    if all.is_empty() {
        let label = if needle.is_empty() { i18n::XP_EMPTY } else { i18n::XP_NO_MATCH };
        out.push_str(&format!("<div class=\"xp-empty\">{}<p>{}</p></div>", icon("folder"), language.text(label)));
    } else {
        out.push_str(&format!("<ul class=\"{}\">", if list { "xp-rows" } else { "xp-grid" }));
        for item in all.iter().skip((page - 1) * PAGE).take(PAGE) {
            // A folder opens at once; anything else is first shown, then opened.
            let href = if item.class == "folder" { item.href.clone() } else { here(&item.key) };
            let date = item.at.map(|at| page_date(at, language)).unwrap_or_else(|| "—".to_string());
            let detail = if item.class == "folder" { item.size.clone() } else { date.clone() };
            out.push_str(&format!(
                "<li><a class=\"k-{}\" href=\"{}\"{}>{}<span class=\"xp-name\" title=\"{name}\">{name}</span><span class=\"xp-kind\">{}</span><span class=\"xp-when\">{}</span><span class=\"xp-size\">{}</span><span class=\"xp-detail\">{}</span></a></li>",
                item.class,
                escape(&href),
                if item.key == view.sel { " aria-current=\"true\"" } else { "" },
                item.visual,
                escape(&item.kind),
                escape(&date),
                escape(&item.size),
                escape(&detail),
                name = escape(&item.name),
            ));
        }
        out.push_str("</ul>");
    }
    if pages > 1 {
        out.push_str("<p class=\"xp-pages\">");
        for (target, label) in [(page - 1, i18n::XP_PREVIOUS), (page + 1, i18n::XP_NEXT)] {
            if (1..=pages).contains(&target) {
                let href = address(space, list, sort, &[("q", &view.q), ("page", &target.to_string())]);
                out.push_str(&format!("<a class=\"chip\" href=\"{}\">{}</a>", escape(&href), language.text(label)));
            }
        }
        out.push_str(&format!("<span>{page} / {pages}</span></p>"));
    }
    out.push_str("</section>");

    if let Some(item) = chosen {
        let mut path: Vec<&str> = chain.iter().map(|s| tree.label(s)).collect();
        path.push(tree.label(space));
        let date = item.at.map(|at| page_date(at, language)).unwrap_or_else(|| "—".to_string());
        out.push_str(&format!(
            "<aside class=\"xp-panel\" aria-label=\"{}\"><a class=\"xp-close\" href=\"{}\">‹ {}</a><div class=\"xp-big\">{}</div><h2>{}</h2><p class=\"xp-kind\">{}</p><dl><dt>{}</dt><dd>{}</dd><dt>{}</dt><dd>{}</dd><dt>{}</dt><dd>{}</dd></dl><p><a class=\"btn\" href=\"{}\">{}</a></p></aside>",
            language.text(i18n::XP_PREVIEW),
            escape(&here("")),
            language.text(i18n::XP_CLOSE),
            item.visual,
            escape(&item.name),
            escape(&item.kind),
            language.text(i18n::XP_PLACE),
            escape(&path.join(" / ")),
            language.text(i18n::XP_CHANGED),
            escape(&date),
            language.text(i18n::XP_SIZE),
            escape(&item.size),
            escape(&item.href),
            language.text(i18n::XP_OPEN),
        ));
    }
    out.push_str("</div>");
    out
}

const CSS: &str = r#"
  body:has(.xp) main { max-width: 82rem; padding-top: 1.25rem; }
  .xp { display: grid; grid-template-columns: 12rem minmax(0, 1fr); gap: 1.25rem; align-items: start; }
  .xp.xp-selected { grid-template-columns: 12rem minmax(0, 1fr) 17rem; }
  .xp .ic { width: 1.1rem; height: 1.1rem; flex: none; }
  .xp a { color: var(--ink); text-decoration: none; }
  .xp ul, .xp ol { list-style: none; margin: 0; padding: 0; }
  .xp-side { display: flex; flex-direction: column; gap: .15rem; min-width: 0; }
  .xp-side p { margin: 0 0 .3rem .8rem; font-size: .75rem; font-weight: 700; color: var(--muted); }
  .xp-side a, .xp-vaults nav a { display: flex; align-items: center; gap: .6rem; min-height: 42px; padding: 0 .8rem; border-radius: 999px; overflow: hidden; }
  .xp-side a span, .xp-vaults nav a span { overflow: hidden; text-overflow: ellipsis; white-space: nowrap; }
  .xp a[aria-current="true"] { background: var(--md-secondary-container); color: var(--md-on-primary-container); font-weight: 650; }
  .xp-vaults { display: none; }
  .xp-main { min-width: 0; }
  .xp-bar { display: flex; align-items: center; gap: .5rem; }
  .xp-up { display: grid; place-items: center; min-width: 44px; min-height: 44px; border-radius: 999px; font-size: 1.5rem; }
  .xp ol.xp-path { display: flex; flex-wrap: wrap; align-items: center; gap: .25rem; flex: 1; min-width: 0; min-height: 44px; padding: 0 .2rem; }
  .xp-path li + li::before { content: "›"; margin-right: .25rem; color: var(--muted); }
  .xp-path li { display: flex; align-items: center; min-width: 0; overflow-wrap: anywhere; }
  .xp-path h1 { font-size: 1rem; margin: 0; }
  .cm-switch { display: inline-flex; flex-wrap: wrap; max-width: 100%; margin-top: .6rem; border: 1px solid var(--line); border-radius: 999px; overflow: hidden; }
  .xp .cm-switch a { display: inline-flex; align-items: center; min-height: 42px; padding: 0 .8rem; font-size: .95rem; }
  .xp .cm-switch a[aria-current] { background: var(--md-secondary-container); color: var(--md-on-primary-container); }
  .xp-tools { display: flex; flex-wrap: wrap; align-items: center; gap: .5rem; margin-top: .6rem; }
  .xp-tools form { flex: 1 1 8rem; margin: 0; min-width: 0; }
  .xp-tools input[type=search] { width: 100%; box-sizing: border-box; min-height: 44px; margin: 0; }
  .xp-seg { display: flex; border: 1px solid var(--line); border-radius: 999px; overflow: hidden; }
  .xp-seg a { display: grid; place-items: center; min-width: 44px; min-height: 42px; }
  .xp-add { display: flex; align-items: center; justify-content: center; gap: .4rem; min-width: 44px; min-height: 44px; padding: 0 .9rem; border: 1px solid var(--line); border-radius: 999px; white-space: nowrap; font-weight: 600; }
  .xp-sort { display: flex; flex-wrap: wrap; align-items: center; gap: .2rem; margin: .5rem 0; font-size: .85rem; color: var(--muted); }
  .xp-sort > span:first-child { margin-right: .3rem; }
  .xp-sort a { display: inline-flex; gap: .25rem; align-items: center; min-height: 36px; padding: 0 .6rem; border-radius: 999px; }
  .xp-total { flex-basis: 100%; }
  .xp ul.xp-grid { display: grid; grid-template-columns: repeat(auto-fill, minmax(min(100%, 12rem), 1fr)); gap: .7rem; }
  .xp-grid li { min-width: 0; }
  .xp-grid a { display: flex; flex-direction: column; align-items: stretch; text-align: left; gap: .3rem; height: 100%; box-sizing: border-box; padding: .4rem; border: 1px solid var(--line); border-radius: 14px; background: var(--surface); }
  .xp-grid a[aria-current="true"] { border-color: var(--accent); box-shadow: 0 0 0 1px var(--accent); }
  .xp a:hover .xp-name { text-decoration: underline; text-underline-offset: .15em; }
  .xp .xp-visual { display: block; width: 100%; height: auto; aspect-ratio: 16 / 11; box-sizing: border-box; border-radius: 10px; overflow: hidden; background: var(--soft); }
  .xp img.xp-visual { object-fit: cover; }
  .xp img.xp-visual.obj-top { object-position: top; }
  .xp .xp-icon { display: flex; align-items: center; justify-content: center; color: var(--accent); }
  .xp .xp-icon .ic { width: 45%; height: 60%; stroke-width: 1.3; }
  .xp .xp-ext { font-weight: 700; color: var(--muted); }
  .xp .xp-text { padding: .45rem .55rem; font-size: .75rem; line-height: 1.35; color: var(--muted); overflow-wrap: anywhere; }
  .xp .obj-table { padding: .35rem .5rem; font-size: .6875rem; }
  .xp .xp-text > .ic, .xp .obj-table > .ic { display: none; }
  .xp .obj-row { display: grid; grid-auto-flow: column; grid-auto-columns: minmax(0, 1fr); gap: .4rem; padding: .12rem 0; border-bottom: 1px solid var(--line); }
  .xp .obj-row > span { white-space: nowrap; overflow: hidden; text-overflow: ellipsis; }
  .xp .obj-row.head { font-weight: 700; }
  .xp-name { font-size: .875rem; font-weight: 650; overflow: hidden; text-overflow: ellipsis; white-space: nowrap; }
  /* Dans une tuile, le nom occupe deux lignes entieres plutot qu'une ligne coupee. */
  .xp-grid .xp-name { display: -webkit-box; -webkit-line-clamp: 2; -webkit-box-orient: vertical; white-space: normal; overflow-wrap: anywhere; }
  .xp-kind { align-self: flex-start; padding: .05rem .45rem; border-radius: 6px; background: var(--soft); color: var(--muted); font-size: .6875rem; font-weight: 700; }
  .xp-grid .xp-when, .xp-grid .xp-size { display: none; }
  .xp-detail { font-size: .75rem; color: var(--muted); }
  .xp ul.xp-rows li + li { border-top: 1px solid var(--line); }
  .xp-rows a { display: grid; grid-template-columns: 2.6rem minmax(0, 1fr) 8rem 7rem 6rem; gap: .7rem; align-items: center; min-height: 52px; padding: .25rem .5rem; }
  .xp .xp-rows .xp-visual { aspect-ratio: 1; border-radius: 8px; }
  .xp .xp-rows .xp-text, .xp .xp-rows .obj-table { display: flex; align-items: center; justify-content: center; padding: 0; color: var(--accent); }
  .xp .xp-rows .xp-text > *, .xp .xp-rows .obj-table > * { display: none; }
  .xp .xp-rows .xp-text > .ic, .xp .xp-rows .obj-table > .ic { display: block; }
  .xp .xp-rows .xp-ext { font-size: .625rem; }
  .xp-rows .xp-kind { justify-self: start; align-self: center; }
  .xp-rows .xp-when, .xp-rows .xp-size { font-size: .8rem; color: var(--muted); }
  .xp-rows .xp-detail { display: none; }
  .xp-empty { display: flex; flex-direction: column; align-items: center; padding: 3.5rem 1rem; border: 1px dashed var(--line); border-radius: 16px; color: var(--muted); text-align: center; }
  .xp .xp-empty .ic { width: 3rem; height: 3rem; }
  .xp-pages { display: flex; align-items: center; gap: .6rem; }
  .xp-panel { position: sticky; top: 5rem; min-width: 0; padding: .8rem; border: 1px solid var(--line); border-radius: 16px; background: var(--surface); overflow-wrap: anywhere; }
  .xp .xp-panel .xp-visual { aspect-ratio: 4 / 3; }
  .xp .xp-panel img.xp-visual { object-fit: contain; }
  .xp-panel h2 { font-size: 1.05rem; margin: .7rem 0 .4rem; }
  .xp-panel .xp-kind { display: inline-block; margin: 0; }
  .xp-panel dl { display: grid; grid-template-columns: auto 1fr; gap: .3rem .8rem; font-size: .85rem; }
  .xp-panel dt { color: var(--muted); }
  .xp-panel dd { margin: 0; }
  .xp .xp-panel a.btn { color: var(--btn-ink); }
  .xp-close { display: inline-flex; align-items: center; min-height: 44px; margin-bottom: .4rem; }
  @media (width <= 68rem) {
    .xp.xp-selected { grid-template-columns: 12rem minmax(0, 1fr) 14rem; }
    .xp-rows a { grid-template-columns: 2.6rem minmax(0, 1fr) 7rem; }
    .xp-rows .xp-when, .xp-rows .xp-size { display: none; }
  }
  @media (width <= 52rem) {
    .xp, .xp.xp-selected { grid-template-columns: minmax(0, 1fr); }
    .xp-side { display: none; }
    .xp-vaults { display: block; margin-bottom: .6rem; }
    .xp .xp-root { position: absolute; width: 1px; height: 1px; overflow: hidden; clip-path: inset(50%); white-space: nowrap; }
    .xp-vaults summary { display: inline-flex; align-items: center; gap: .4rem; min-height: 44px; padding: 0 .9rem; border-radius: 999px; background: var(--md-secondary-container); color: var(--md-on-primary-container); font-weight: 650; list-style: none; cursor: pointer; }
    .xp-vaults nav { margin-top: .4rem; padding: .3rem; border: 1px solid var(--line); border-radius: 16px; background: var(--surface); }
    .xp ul.xp-grid { grid-template-columns: repeat(2, minmax(0, 1fr)); }
    .xp-add span { display: none; }
    .xp-add { padding: 0; }
    .xp-rows a { grid-template-columns: 2.6rem minmax(0, 1fr); row-gap: 0; }
    .xp .xp-rows .xp-visual { grid-row: 1 / 3; }
    .xp-rows .xp-kind { display: none; }
    .xp-rows .xp-detail { display: block; grid-column: 2; }
    .xp-panel { position: fixed; inset: 0; z-index: 40; overflow-y: auto; border: 0; border-radius: 0; background: var(--bg); padding: .8rem 1rem 2rem; }
  }
"#;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_empty_folder_does_not_count_like_a_sort() {
        // The count sits on the sort line: with nothing in the folder, it would read as one more order.
        assert_eq!(count_label(0, Language::French), "vide");
        assert!(!count_label(3, Language::French).is_empty());
    }

    #[test]
    fn a_plain_opening_of_a_folder_is_a_landing() {
        assert!(View::default().landing());
        for asked in [r#"{"tri":"nom"}"#, r#"{"q":"a"}"#, r#"{"page":2}"#, r#"{"sel":"b:1"}"#, r#"{"v":"big"}"#] {
            let view: View = serde_json::from_str(asked).unwrap();
            assert!(!view.landing(), "{asked}");
        }
    }
}
