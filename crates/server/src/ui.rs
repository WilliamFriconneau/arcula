// SPDX-License-Identifier: AGPL-3.0-only
//! Navigation du site selon le rôle, colonnes de réglages, arbre des espaces et pages de synthèse
//! (Connexions, Administration). Le menu est inséré après coup par un intergiciel : les pages posent
//! des repères, il met le menu qui correspond à la personne connectée.
//!
//! Les icônes sont des tracés SVG simples dessinés pour Arcula (aucune bibliothèque d'icônes).

use std::collections::{HashMap, HashSet};

use axum::body::Body;
use axum::extract::{Request, State};
use axum::http::{header, HeaderMap, StatusCode};
use axum::middleware::Next;
use axum::response::{IntoResponse, Redirect, Response};

use crate::i18n::{self, Language};
use crate::site::{current_account, escape, external_base, page, FLASH_COOKIE};
use crate::App;

pub const NAV_MARKER: &str = "<!--arcula-nav-->";
const SIDE_OPEN: &str = "<!--arcula-side-open-->";
const SIDE_CLOSE: &str = "<!--arcula-side-close-->";

/// Pages d'administration : adresse, nom, icône, ce qu'elles permettent.
pub const ADMIN_PAGES: [(&str, &str, &str, &str); 7] = [
    ("/users", "Utilisateurs", "users", "Inviter des proches et suivre les invitations."),
    ("/import", "Import", "download", "Reprendre une mémoire depuis un export."),
    ("/storage", "Stockage", "disk", "Où la mémoire est conservée, chiffrement et sauvegardes."),
    ("/providers", "Fournisseurs", "sparkle", "Services d'IA que l'instance peut appeler (clé chiffrée)."),
    ("/janitor", "Ménage", "wand", "Relecture automatique des notes : liens, tags, doublons à valider."),
    ("/regles", "Règles d'administration", "shield", "Règles générales et règles de chaque espace, historique des changements."),
    ("/settings", "Paramètres", "sliders", "Adresse du serveur, fenêtre d'installation, service."),
];

/// Icône SVG en ligne (24 × 24, trait). Inconnue : chaîne vide.
pub fn icon(name: &str) -> String {
    let inner = match name {
        "arch" => "<path d=\"M5 20v-8a7 7 0 0 1 14 0v8\"/><path d=\"M9 20v-7a3 3 0 0 1 6 0v7\"/>",
        "home" => "<path d=\"M4 11l8-7 8 7\"/><path d=\"M6 10v9h12v-9\"/>",
        "grid" => "<rect x=\"4\" y=\"4\" width=\"7\" height=\"7\" rx=\"1.5\"/><rect x=\"13\" y=\"4\" width=\"7\" height=\"7\" rx=\"1.5\"/><rect x=\"4\" y=\"13\" width=\"7\" height=\"7\" rx=\"1.5\"/><rect x=\"13\" y=\"13\" width=\"7\" height=\"7\" rx=\"1.5\"/>",
        "plug" => "<path d=\"M9 3v5M15 3v5\"/><path d=\"M6 8h12v3a6 6 0 0 1-12 0z\"/><path d=\"M12 17v4\"/>",
        "user" => "<circle cx=\"12\" cy=\"8\" r=\"4\"/><path d=\"M4 20c1-4 4-6 8-6s7 2 8 6\"/>",
        "shield" => "<path d=\"M12 3l7 3v5c0 5-3 8-7 10-4-2-7-5-7-10V6z\"/>",
        "users" => "<circle cx=\"9\" cy=\"8\" r=\"3.5\"/><path d=\"M2.5 20c.7-3.5 3.2-5.5 6.5-5.5s5.8 2 6.5 5.5\"/><path d=\"M16.5 5a3 3 0 0 1 0 6\"/><path d=\"M18 14.7c1.7.7 2.9 2.3 3.3 4.8\"/>",
        "download" => "<path d=\"M12 4v10\"/><path d=\"M8 10l4 4 4-4\"/><path d=\"M5 19h14\"/>",
        "disk" => "<ellipse cx=\"12\" cy=\"6\" rx=\"7\" ry=\"3\"/><path d=\"M5 6v12c0 1.7 3.1 3 7 3s7-1.3 7-3V6\"/><path d=\"M5 12c0 1.7 3.1 3 7 3s7-1.3 7-3\"/>",
        "sparkle" => "<path d=\"M12 3l2 5 5 2-5 2-2 5-2-5-5-2 5-2z\"/>",
        "wand" => "<path d=\"M5 19L17 7\"/><path d=\"M15 5l4 4\"/><path d=\"M6 4v3M4.5 5.5h3\"/>",
        "sliders" => "<path d=\"M5 8h14M5 16h14\"/><circle cx=\"9\" cy=\"8\" r=\"2\"/><circle cx=\"15\" cy=\"16\" r=\"2\"/>",
        "key" => "<circle cx=\"8\" cy=\"14\" r=\"4\"/><path d=\"M11 11l8-8\"/><path d=\"M16 6l3 3\"/>",
        "pen" => "<path d=\"M4 20l4-1 11-11-3-3L5 16z\"/><path d=\"M14 6l3 3\"/>",
        "plus" => "<path d=\"M12 5v14M5 12h14\"/>",
        "code" => "<path d=\"M8 8l-4 4 4 4M16 8l4 4-4 4\"/>",
        "lifebuoy" => "<circle cx=\"12\" cy=\"12\" r=\"8\"/><circle cx=\"12\" cy=\"12\" r=\"3\"/><path d=\"M6.3 6.3l3.4 3.4M14.3 14.3l3.4 3.4M17.7 6.3l-3.4 3.4M9.7 14.3l-3.4 3.4\"/>",
        "heart" => "<path d=\"M12 20s-8-5-8-11a4.5 4.5 0 0 1 8-3 4.5 4.5 0 0 1 8 3c0 6-8 11-8 11z\"/>",
        "pulse" => "<path d=\"M3 12h4l3-7 4 14 3-7h4\"/>",
        "coin" => "<circle cx=\"12\" cy=\"12\" r=\"8\"/><path d=\"M15 9a4 4 0 1 0 0 6M7 11h6M7 14h5\"/>",
        "dash" => "<path d=\"M4 20V10M10 20V4M16 20v-7M22 20H2\"/>",
        "table" => "<path d=\"M4 5h16v14H4zM4 10h16M10 10v9\"/>",
        "unpin" => "<path d=\"M9 4h6l-1 6 3 3v2H7v-2l3-3z\"/><path d=\"M12 15v5\"/><path d=\"M4 4l16 16\"/>",
        "folder" => "<path d=\"M3 7a2 2 0 0 1 2-2h4l2 2h8a2 2 0 0 1 2 2v8a2 2 0 0 1-2 2H5a2 2 0 0 1-2-2z\"/>",
        _ => return String::new(),
    };
    format!("<svg class=\"ic\" viewBox=\"0 0 24 24\" aria-hidden=\"true\" focusable=\"false\">{inner}</svg>")
}

/// Encode un morceau d'adresse (nom d'espace, identifiant de note).
pub fn enc(value: &str) -> String {
    value
        .bytes()
        .map(|byte| match byte {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' => (byte as char).to_string(),
            _ => format!("%{byte:02X}"),
        })
        .collect()
}

/// Lit un corps de formulaire (champs répétés compris).
pub fn form_pairs(body: &str) -> Vec<(String, String)> {
    fn decode(value: &str) -> String {
        let bytes = value.as_bytes();
        let mut out: Vec<u8> = Vec::new();
        let mut index = 0;
        while index < bytes.len() {
            if bytes[index] == b'%' && index + 2 < bytes.len() {
                if let Some(byte) = std::str::from_utf8(&bytes[index + 1..index + 3])
                    .ok()
                    .and_then(|hex| u8::from_str_radix(hex, 16).ok())
                {
                    out.push(byte);
                    index += 3;
                    continue;
                }
            }
            out.push(if bytes[index] == b'+' { b' ' } else { bytes[index] });
            index += 1;
        }
        String::from_utf8_lossy(&out).to_string()
    }
    body.split('&')
        .filter(|part| !part.is_empty())
        .map(|part| {
            let (name, value) = part.split_once('=').unwrap_or((part, ""));
            (decode(name), decode(value))
        })
        .collect()
}

fn is_admin_path(path: &str) -> bool {
    path == "/admin"
        || ADMIN_PAGES
            .iter()
            .any(|(href, _, _, _)| path == *href || path.starts_with(&format!("{href}/")))
}

fn nav_html(
    account: &str,
    admin: bool,
    linked: bool,
    path: &str,
    query: &str,
    language: Language,
) -> String {
    // Onglets du quotidien. Compte, Connexions et Administration vivent dans la bulle du compte.
    let tabs_list: [(&str, &str, &str); 5] = [
        ("/app", language.text(i18n::MEMORY), "home"),
        ("/journal", language.text(i18n::JOURNAL), "pen"),
        ("/app/dashboards", language.text(i18n::DASHBOARDS), "dash"),
        ("/app/bases", language.text(i18n::TABLES), "table"),
        ("/app/files", language.text(i18n::FILES), "folder"),
    ];
    let mut menu_list: Vec<(&str, &str, &str)> = vec![
        ("/account", language.text(i18n::ACCOUNT), "user"),
        ("/connexions", language.text(i18n::CONNECTIONS), "plug"),
    ];
    if admin {
        menu_list.push(("/admin", language.text(i18n::ADMIN), "shield"));
    }
    let current = if is_admin_path(path) {
        Some("/admin")
    } else if path.starts_with("/app/files/") {
        Some("/app/files")
    } else if path.starts_with("/app/base/") {
        Some("/app/bases")
    } else if path.starts_with("/app/dashboard/") {
        Some("/app/dashboards")
    } else if path == "/aide" || path == "/brancher" {
        Some("/connexions")
    } else {
        tabs_list
            .iter()
            .chain(menu_list.iter())
            .filter(|(href, _, _)| path == *href || path.starts_with(&format!("{href}/")))
            .max_by_key(|(href, _, _)| href.len())
            .map(|(href, _, _)| *href)
    };
    let mut tabs = String::new();
    for (href, label, ic) in &tabs_list {
        let mark = if Some(*href) == current { " aria-current=\"page\"" } else { "" };
        tabs.push_str(&format!("<a href=\"{href}\"{mark}>{}<span>{label}</span></a>", icon(ic)));
    }
    let mut items = String::new();
    for (href, label, ic) in &menu_list {
        let mark = if Some(*href) == current { " aria-current=\"page\"" } else { "" };
        items.push_str(&format!("<a href=\"{href}\"{mark}>{}<span>{label}</span></a>", icon(ic)));
    }
    let initial = account
        .chars()
        .find(|c| c.is_alphanumeric())
        .map(|c| c.to_uppercase().collect::<String>())
        .unwrap_or_else(|| "?".to_string());
    let identity = if linked {
        "Loculus ID"
    } else {
        language.text(i18n::NAV_LOCAL_ACCOUNT)
    };
    let role = if admin {
        language.text(i18n::NAV_ADMIN_ROLE)
    } else {
        ""
    };
    let acct_current = if current.is_some_and(|c| menu_list.iter().any(|(h, _, _)| *h == c)) {
        " data-current"
    } else {
        ""
    };
    format!(
        r##"<a class="skip" href="#contenu">{skip}</a>
<header class="top">
  <div class="bar">
    <a class="brand" href="/app">{logo}<span>Arcula</span></a>
    <nav class="tabs" aria-label="{menu_label}">{tabs}</nav>
    <form class="find" role="search" method="get" action="/app/search">
      <input type="search" name="q" value="{query}" placeholder="{search_placeholder}" aria-label="{search_label}" enterkeyhint="search">
    </form>
    <details class="acct"{acct_current}>
      <summary aria-label="{my_account} ({account})"><span class="avatar">{initial}</span></summary>
      <div class="acct-menu">
        <div class="acct-id"><span class="avatar lg">{initial}</span><div><strong>{account}</strong><span>{identity}{role}</span></div></div>
        {items}
        <form method="post" action="/logout"><button type="submit" class="acct-out">{logout}</button></form>
      </div>
    </details>
  </div>
</header>"##,
        skip = language.text(i18n::SKIP),
        search_placeholder = language.text(i18n::SEARCH_PLACEHOLDER),
        search_label = language.text(i18n::SEARCH_LABEL),
        my_account = language.text(i18n::NAV_MY_ACCOUNT),
        logout = language.text(i18n::LOG_OUT),
        menu_label = language.text(i18n::MAIN_MENU),
        logo = LOGO,
        account = escape(account),
        query = escape(query),
    )
}

/// Colonne de navigation à gauche des pages de réglages (ouverture, fermeture), ou rien.
fn side_nav(path: &str, admin: bool, linked: bool, language: Language) -> Option<(String, String)> {
    let mut html = String::from("<div class=\"settings\"><nav class=\"side\" aria-label=\"Sections\">");
    if is_admin_path(path) && admin {
        html.push_str(&format!(
            "<p class=\"group\">{}</p>",
            language.text(i18n::ADMIN)
        ));
        let mark = if path == "/admin" {
            " aria-current=\"page\""
        } else {
            ""
        };
        html.push_str(&format!(
            "<a href=\"/admin\"{mark}>{}<span>{}</span></a>",
            icon("shield"),
            language.text(i18n::NAV_OVERVIEW)
        ));
        for (href, label, ic, _) in ADMIN_PAGES {
            let label = match href {
                "/users" => language.text(i18n::SETTINGS_USERS),
                "/storage" => language.text(i18n::SETTINGS_STORAGE),
                "/providers" => language.text(i18n::SETTINGS_PROVIDERS),
                "/janitor" => language.text(i18n::SETTINGS_JANITOR),
                "/regles" => language.text(i18n::NAV_ADMIN_RULES),
                "/settings" => language.text(i18n::SETTINGS_TITLE),
                _ => label,
            };
            let mark = if path == href || path.starts_with(&format!("{href}/")) { " aria-current=\"page\"" } else { "" };
            html.push_str(&format!("<a href=\"{href}\"{mark}>{}<span>{label}</span></a>", icon(ic)));
        }
    } else if path == "/account" {
        html.push_str(&format!(
            "<p class=\"group\">{}</p>",
            language.text(i18n::NAV_MY_ACCOUNT)
        ));
        let mut items: Vec<(&str, &str, &str)> =
            vec![("#identite", language.text(i18n::NAV_CREDENTIALS), "user")];
        if !linked {
            items.push(("#passkey", language.text(i18n::NAV_PASSKEY), "key"));
        }
        if !linked {
            items.push((
                "#recuperation",
                language.text(i18n::ACCOUNT_RECOVERY),
                "lifebuoy",
            ));
        }
        for (href, label, ic) in items {
            html.push_str(&format!("<a href=\"{href}\">{}<span>{label}</span></a>", icon(ic)));
        }
    } else {
        return None;
    }
    html.push_str("</nav><div class=\"side-main\">");
    Some((html, "</div></div>".to_string()))
}

/// Remplace les repères de menu par ceux de la personne connectée (ou par rien).
pub async fn nav_middleware(State(app): State<App>, request: Request, next: Next) -> Response {
    let path = request.uri().path().to_string();
    let headers: HeaderMap = request.headers().clone();
    let query = if path == "/app/search" {
        axum::extract::Query::<HashMap<String, String>>::try_from_uri(request.uri())
            .ok()
            .and_then(|q| q.0.get("q").cloned())
            .unwrap_or_default()
    } else {
        String::new()
    };
    let response = next.run(request).await;
    let is_html = response
        .headers()
        .get(header::CONTENT_TYPE)
        .and_then(|value| value.to_str().ok())
        .is_some_and(|value| value.starts_with("text/html"));
    if !is_html || response.extensions().get::<crate::apps::Isolated>().is_some() {
        return response;
    }
    let (mut parts, body) = response.into_parts();
    let Ok(raw) = axum::body::to_bytes(body, 16 * 1024 * 1024).await else {
        return (StatusCode::INTERNAL_SERVER_ERROR, "Page trop volumineuse.").into_response();
    };
    let text = String::from_utf8_lossy(&raw).to_string();
    if !text.contains(NAV_MARKER) {
        return Response::from_parts(parts, Body::from(raw));
    }
    let language = Language::from_response(&parts.headers);
    let (menu, side) = match current_account(&app, &headers) {
        Some(account) => {
            let (admin, linked) = app
                .store
                .lock()
                .ok()
                .map(|store| {
                    (
                        store.account_is_admin(&account).unwrap_or(false),
                        store.account_identity(&account).ok().flatten().is_some(),
                    )
                })
                .unwrap_or((false, false));
            (
                nav_html(&account, admin, linked, &path, &query, language),
                side_nav(&path, admin, linked, language),
            )
        }
        None => (String::new(), None),
    };
    let (open, close) = side.unwrap_or_default();
    parts.headers.remove(header::CONTENT_LENGTH);
    Response::from_parts(
        parts,
        Body::from(text.replace(NAV_MARKER, &menu).replace(SIDE_OPEN, &open).replace(SIDE_CLOSE, &close)),
    )
}

/// Page d'accès refusé qui dit quoi faire (pas d'impasse).
pub fn forbidden(title: &str) -> Response {
    localized_forbidden(Language::French, title)
}

pub(crate) fn localized_forbidden(language: Language, title: &str) -> Response {
    let body = format!(
        "<h1>{}</h1><p>{}</p><p><a class=\"btn\" href=\"/app\">{}</a></p>",
        language.text(i18n::ADMIN_REQUIRED),
        language.text(i18n::ADMIN_REQUIRED_HELP),
        language.text(i18n::BACK_MEMORY),
    );
    (
        StatusCode::FORBIDDEN,
        crate::site::memory_page(language, title, &body),
    )
        .into_response()
}

fn admin_of(app: &App, account: &str) -> bool {
    app.store
        .lock()
        .ok()
        .and_then(|store| store.account_is_admin(account).ok())
        .unwrap_or(false)
}

pub async fn admin_page(State(app): State<App>, headers: HeaderMap) -> Response {
    let Some(account) = current_account(&app, &headers) else {
        return Redirect::to("/").into_response();
    };
    if !admin_of(&app, &account) {
        return forbidden("Administration");
    }
    let mut cards = String::new();
    for (href, label, ic, text) in ADMIN_PAGES {
        cards.push_str(&format!(
            "<a class=\"bento-card tile\" href=\"{href}\"><strong>{}{label}</strong><p class=\"muted\">{text}</p></a>",
            icon(ic)
        ));
    }
    let body = format!(
        "<h1>Administration</h1>\
<p class=\"muted\">Réglages de toute l'instance. Les autres comptes ne voient pas cette section.</p>\
<div class=\"bento\">{cards}</div>"
    );
    page("Administration", &body).into_response()
}

pub async fn connections_page(State(app): State<App>, headers: HeaderMap) -> Response {
    let Some(account) = current_account(&app, &headers) else {
        return Redirect::to("/").into_response();
    };
    let flashed = headers
        .get(header::COOKIE)
        .and_then(|value| value.to_str().ok())
        .is_some_and(|cookies| cookies.split(';').any(|part| part.trim() == format!("{FLASH_COOKIE}=oauth")));
    let saved_line = if flashed {
        "<p><strong>Accès retiré.</strong> L'application ne peut plus lire ni écrire votre mémoire.</p>"
    } else {
        ""
    };
    let cards = crate::site::assistant_cards(&app, &account);
    let address = external_base(&app, &headers);
    let body = format!(
        r#"<h1>Connexions</h1>
{saved_line}
<p class="muted">Branchez vos assistants (Claude, ChatGPT ou tout autre outil compatible MCP) à votre mémoire. Ils pourront lire et écrire des notes, dans la limite des droits que vous leur donnez.</p>
<div class="card connect">
  <h2>Ajouter un assistant</h2>
  <p>À la première connexion, l'assistant ouvre une page Arcula : vous y choisissez ce qu'il peut faire (lire, écrire, déposer). Vous pouvez lui retirer l'accès plus bas, à tout moment.</p>
  <details open>
    <summary>Claude</summary>
    <p><a class="btn" href="{claude}" target="_blank" rel="noopener">Ajouter à Claude</a></p>
    <p class="muted">Le formulaire de Claude s'ouvre déjà rempli : validez, puis choisissez «&nbsp;Connect&nbsp;».</p>
  </details>
  <details>
    <summary>ChatGPT</summary>
    <p>1. Copiez l'adresse :</p>
    <pre data-copy>{address}/mcp</pre>
    <p>2. Ouvrez <a href="https://chatgpt.com/plugins" target="_blank" rel="noopener">les extensions de ChatGPT</a>, choisissez <strong>+</strong>, puis <strong>Add custom MCP server</strong>, et collez-la dans <strong>Server URL</strong>.</p>
  </details>
  <details>
    <summary>Claude Code</summary>
    <pre data-copy>claude mcp add --transport http arcula {address}/mcp &amp;&amp; claude mcp login arcula</pre>
  </details>
  <details>
    <summary>Codex</summary>
    <pre data-copy>codex mcp add arcula --url {address}/mcp</pre>
  </details>
  <details>
    <summary>VS Code</summary>
    <p><a class="btn" href="{vscode}">Ajouter à VS Code</a></p>
    <p class="muted">VS Code doit être installé sur cet appareil.</p>
  </details>
  <details>
    <summary>Autre assistant</summary>
    <p>Ajoutez un serveur MCP (ou « connecteur personnalisé ») avec cette adresse :</p>
    <pre data-copy>{address}/mcp</pre>
    <p>L'outil ne sait pas ouvrir la page d'autorisation ? Créez une clé dans « Clés pour vos assistants », plus bas, et donnez-la avec la même adresse.</p>
  </details>
  <p><a href="/brancher">Guides pas à pas</a> pour Gemini, Mistral et les autres. Pour aller plus loin : <a href="/aide">l'aide</a>.</p>
</div>
{cards}"#,
        address = escape(&address),
        claude = escape(&crate::tutorial::claude_link(&format!("{address}/mcp"))),
        vscode = escape(&crate::tutorial::vscode_link(&format!("{address}/mcp"))),
        saved_line = saved_line,
        cards = cards
    );
    let mut response = page("Connexions", &body).into_response();
    if flashed {
        if let Ok(value) = header::HeaderValue::from_str(&format!(
            "{}=; HttpOnly; SameSite=Strict; Path=/connexions; Max-Age=0",
            FLASH_COOKIE
        )) {
            response.headers_mut().append(header::SET_COOKIE, value);
        }
    }
    response
}

// ---------------------------------------------------------------------------
// Arbre des espaces
// ---------------------------------------------------------------------------

pub struct TreeData {
    labels: HashMap<String, String>,
    parents: HashMap<String, Option<String>>,
    counts: HashMap<String, usize>,
    children: HashMap<String, Vec<String>>,
    roots: Vec<String>,
}

impl TreeData {
    pub fn build(state: &arcula_core::State, account: &str) -> Self {
        let mut counts: HashMap<String, usize> = HashMap::new();
        for note in state.notes.values() {
            if note.account == account
                && matches!(note.status, arcula_core::NoteStatus::Active | arcula_core::NoteStatus::Confirmed)
            {
                *counts.entry(note.space.clone()).or_default() += 1;
            }
        }
        let mut labels = HashMap::new();
        let mut parents = HashMap::new();
        for ((owner, name), space) in &state.spaces {
            if owner != account || state.is_retired(account, name) {
                continue;
            }
            labels.insert(
                name.clone(),
                space.label.clone().filter(|l| !l.trim().is_empty()).unwrap_or_else(|| name.clone()),
            );
            parents.insert(name.clone(), space.parent.clone());
        }
        // Espaces qui n'ont que des notes (sans déclaration d'espace).
        for name in counts.keys() {
            labels.entry(name.clone()).or_insert_with(|| name.clone());
            parents.entry(name.clone()).or_insert(None);
        }
        let mut children: HashMap<String, Vec<String>> = HashMap::new();
        let mut roots = Vec::new();
        for (name, parent) in &parents {
            match parent {
                Some(parent) if parents.contains_key(parent) && parent != name => {
                    children.entry(parent.clone()).or_default().push(name.clone());
                }
                _ => roots.push(name.clone()),
            }
        }
        let key = |name: &String| labels.get(name).map(|l| l.to_lowercase()).unwrap_or_default();
        roots.sort_by_key(key);
        for list in children.values_mut() {
            list.sort_by_key(key);
        }
        // Un cycle de parents (A sous B, B sous A) ne mène à aucune racine : on
        // fait de chaque espace non atteint une racine, pour que tous apparaissent.
        let mut seen: HashSet<String> = HashSet::new();
        let mut stack: Vec<String> = roots.clone();
        while let Some(next) = stack.pop() {
            if seen.insert(next.clone()) {
                stack.extend(children.get(&next).cloned().unwrap_or_default());
            }
        }
        let mut lost: Vec<String> = parents.keys().filter(|n| !seen.contains(*n)).cloned().collect();
        lost.sort_by_key(key);
        for name in lost {
            if seen.contains(&name) {
                continue;
            }
            if let Some(Some(parent)) = parents.get(&name) {
                if let Some(list) = children.get_mut(parent) {
                    list.retain(|kid| kid != &name);
                }
            }
            roots.push(name.clone());
            let mut stack = vec![name];
            while let Some(next) = stack.pop() {
                if seen.insert(next.clone()) {
                    stack.extend(children.get(&next).cloned().unwrap_or_default());
                }
            }
        }
        roots.sort_by_key(key);
        TreeData { labels, parents, counts, children, roots }
    }

    pub fn label<'a>(&'a self, space: &'a str) -> &'a str {
        self.labels.get(space).map(String::as_str).unwrap_or(space)
    }

    pub fn total(&self) -> usize {
        self.labels.len()
    }

    /// Chaîne des parents, du plus lointain au plus proche (sans cycle).
    pub fn ancestors(&self, space: &str) -> Vec<String> {
        let mut chain = Vec::new();
        let mut seen: HashSet<String> = HashSet::new();
        seen.insert(space.to_string());
        let mut cursor = self.parents.get(space).cloned().flatten();
        while let Some(parent) = cursor {
            if !seen.insert(parent.clone()) || chain.len() > 32 {
                break;
            }
            chain.push(parent.clone());
            cursor = self.parents.get(&parent).cloned().flatten();
        }
        chain.reverse();
        chain
    }

    /// Tous les espaces situés sous celui-ci (sans lui-même), sans cycle.
    pub fn descendants(&self, space: &str) -> Vec<String> {
        let mut out = Vec::new();
        let mut seen: HashSet<String> = HashSet::new();
        seen.insert(space.to_string());
        let mut stack: Vec<String> = self.children_of(space).to_vec();
        while let Some(next) = stack.pop() {
            if !seen.insert(next.clone()) {
                continue;
            }
            stack.extend(self.children_of(&next).iter().cloned());
            out.push(next);
        }
        out
    }

    /// Tous les espaces connus.
    pub fn all(&self) -> Vec<String> {
        let mut names: Vec<String> = self.labels.keys().cloned().collect();
        names.sort();
        names
    }

    fn checklist_node(&self, name: &str, depth: usize, out: &mut String) {
        out.push_str(&format!(
            "<li><label><input type=\"checkbox\" name=\"space\" value=\"{}\"> {}</label>",
            escape(name),
            escape(self.label(name))
        ));
        let kids = self.children_of(name);
        if !kids.is_empty() {
            out.push_str("<ul>");
            for kid in kids {
                self.checklist_node(kid, depth + 1, out);
            }
            out.push_str("</ul>");
        }
        out.push_str("</li>");
    }

    /// Liste de cases à cocher, imbriquée comme l'arbre (pour choisir des espaces).
    pub fn checklist(&self) -> String {
        if self.roots.is_empty() {
            return "<p class=\"muted\">Aucun espace pour l'instant.</p>".to_string();
        }
        let mut out = String::from("<ul>");
        for root in &self.roots {
            self.checklist_node(root, 0, &mut out);
        }
        out.push_str("</ul>");
        out
    }

    pub fn children_of(&self, space: &str) -> &[String] {
        self.children.get(space).map(Vec::as_slice).unwrap_or(&[])
    }

    pub fn count(&self, space: &str) -> usize {
        self.counts.get(space).copied().unwrap_or(0)
    }

    fn render_node(&self, name: &str, current: Option<&str>, out: &mut String) {
        let label = escape(self.label(name));
        let count = self.count(name);
        let badge = if count > 0 { format!("<span class=\"count\">{count}</span>") } else { String::new() };
        let here = if current == Some(name) { " aria-current=\"page\"" } else { "" };
        out.push_str(&format!("<li><a href=\"/app/space/{}\"{here}><span class=\"t\">{label}</span></a>{badge}", enc(name)));
        let kids = self.children_of(name);
        if !kids.is_empty() {
            out.push_str("<ul>");
            for kid in kids {
                self.render_node(kid, current, out);
            }
            out.push_str("</ul>");
        }
        out.push_str("</li>");
    }

    /// Arbre toujours déplié : rien ne se plie, les sous-espaces sont décalés à droite.
    pub fn render(&self, current: Option<&str>) -> String {
        let mut out = String::from("<ul>");
        for root in &self.roots {
            self.render_node(root, current, &mut out);
        }
        out.push_str("</ul>");
        out
    }
}

/// Entoure le contenu d'une page de la mémoire avec l'arbre des espaces.
pub fn memory_layout(tree: &TreeData, current: Option<&str>, content: &str) -> String {
    memory_layout_in_language(tree, current, content, Language::French)
}

pub(crate) fn memory_layout_in_language(
    tree: &TreeData,
    current: Option<&str>,
    content: &str,
    language: Language,
) -> String {
    let body = if tree.total() == 0 {
        format!("<p class=\"muted\">{}</p>", language.text(i18n::NO_SPACES))
    } else {
        tree.render(current)
    };
    format!(
        "<div class=\"mem\"><aside class=\"tree-wrap\"><details class=\"tree-box tree-drawer\" open><summary class=\"tree-title\">{folder}{spaces} <span class=\"count\">{total}</span></summary><nav class=\"tree\" aria-label=\"{spaces}\">{body}</nav></details></aside><section class=\"mem-main\">{content}</section></div>\
<script>\
(function(){{\
var c=document.querySelector('.tree a[aria-current]'),n=document.querySelector('.tree');if(c&&n){{n.scrollTop=Math.max(0,c.offsetTop-n.clientHeight/2);}}\
var d=document.querySelector('.tree-drawer');if(d&&matchMedia('(max-width: 60rem)').matches){{d.removeAttribute('open');}}\
}})();\
</script>",
        spaces = language.text(i18n::SPACES),
        total = tree.total(),
        folder = icon("folder")
    )
}

/// The logo in the page header (decorative: the name follows it).
pub const LOGO: &str = "<img class=\"logo\" src=\"/logo.svg\" alt=\"\" width=\"28\" height=\"28\">";
