// SPDX-License-Identifier: AGPL-3.0-only
//! Navigation du site selon le rôle, arbre des espaces et pages de synthèse
//! (Connexions, Administration). Le menu est inséré après coup par un
//! intergiciel : les pages posent un repère, il met le menu qui correspond à
//! la personne connectée.

use std::collections::{HashMap, HashSet};

use axum::body::Body;
use axum::extract::{Request, State};
use axum::http::{header, HeaderMap, StatusCode};
use axum::middleware::Next;
use axum::response::{IntoResponse, Redirect, Response};

use crate::site::{current_account, escape, external_base, page};
use crate::App;

pub const NAV_MARKER: &str = "<!--arcula-nav-->";

/// Pages d'administration : adresse, nom, ce qu'elles permettent.
pub const ADMIN_PAGES: [(&str, &str, &str); 6] = [
    ("/users", "Utilisateurs", "Inviter des proches et suivre les invitations."),
    ("/import", "Import", "Reprendre une mémoire depuis un export."),
    ("/storage", "Stockage", "Où la mémoire est conservée, chiffrement et sauvegardes."),
    ("/providers", "Fournisseurs", "Services d'IA que l'instance peut appeler (clé chiffrée)."),
    ("/janitor", "Ménage", "Relecture automatique des notes : liens, tags, doublons à valider."),
    ("/settings", "Paramètres", "Adresse du serveur, fenêtre d'installation, service."),
];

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

fn is_admin_path(path: &str) -> bool {
    path == "/admin"
        || ADMIN_PAGES
            .iter()
            .any(|(href, _, _)| path == *href || path.starts_with(&format!("{href}/")))
}

fn nav_html(account: &str, admin: bool, path: &str, query: &str) -> String {
    let links: Vec<(&str, &str)> = {
        let mut list = vec![
            ("/app", "Mémoire"),
            ("/app/dashboards", "Tableaux de bord"),
            ("/connexions", "Connexions"),
            ("/account", "Compte"),
        ];
        if admin {
            list.push(("/admin", "Administration"));
        }
        list
    };
    let current = if is_admin_path(path) {
        Some("/admin")
    } else if path == "/aide" {
        Some("/connexions")
    } else {
        links
            .iter()
            .filter(|(href, _)| path == *href || path.starts_with(&format!("{href}/")))
            .max_by_key(|(href, _)| href.len())
            .map(|(href, _)| *href)
    };
    let mut tabs = String::new();
    for (href, label) in &links {
        let mark = if Some(*href) == current { " aria-current=\"page\"" } else { "" };
        tabs.push_str(&format!("<a href=\"{href}\"{mark}>{label}</a>"));
    }
    let role = if admin { "<span class=\"badge\">Admin</span>" } else { "" };
    let mut html = format!(
        r##"<a class="skip" href="#contenu">Aller au contenu</a>
<header class="top">
  <div class="bar">
    <a class="brand" href="/app">Arcula</a>
    <form class="find" role="search" method="get" action="/app/search">
      <input type="search" name="q" value="{query}" placeholder="Rechercher dans ma mémoire" aria-label="Rechercher dans ma mémoire">
      <button type="submit" class="btn">Chercher</button>
    </form>
    <div class="who"><span class="muted">{account}</span> {role}
      <form method="post" action="/logout"><button type="submit" class="btn quiet">Se déconnecter</button></form>
    </div>
  </div>
  <nav class="tabs" aria-label="Menu principal">{tabs}</nav>"##,
        account = escape(account),
        query = escape(query),
    );
    if admin && is_admin_path(path) {
        html.push_str("<nav class=\"subtabs\" aria-label=\"Administration\">");
        let mark = if path == "/admin" { " aria-current=\"page\"" } else { "" };
        html.push_str(&format!("<a href=\"/admin\"{mark}>Vue d'ensemble</a>"));
        for (href, label, _) in ADMIN_PAGES {
            let mark = if path == href || path.starts_with(&format!("{href}/")) {
                " aria-current=\"page\""
            } else {
                ""
            };
            html.push_str(&format!("<a href=\"{href}\"{mark}>{label}</a>"));
        }
        html.push_str("</nav>");
    }
    html.push_str("</header>");
    html
}

/// Remplace le repère de menu par le menu de la personne connectée (ou par rien).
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
    if !is_html {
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
    let menu = match current_account(&app, &headers) {
        Some(account) => {
            let admin = app
                .store
                .lock()
                .ok()
                .and_then(|store| store.account_is_admin(&account).ok())
                .unwrap_or(false);
            nav_html(&account, admin, &path, &query)
        }
        None => String::new(),
    };
    parts.headers.remove(header::CONTENT_LENGTH);
    Response::from_parts(parts, Body::from(text.replace(NAV_MARKER, &menu)))
}

/// Page d'accès refusé qui dit quoi faire (pas d'impasse).
pub fn forbidden(title: &str) -> Response {
    (
        StatusCode::FORBIDDEN,
        page(
            title,
            "<h1>Cette page est réservée aux administrateurs</h1>\
<p>Votre compte n'a pas accès à cette partie du site. Si vous en avez besoin, demandez à la personne qui administre cette instance de vous donner les droits d'administration.</p>\
<p><a class=\"btn\" href=\"/app\">Retour à ma mémoire</a></p>",
        ),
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
    for (href, label, text) in ADMIN_PAGES {
        cards.push_str(&format!(
            "<a class=\"bento-card tile\" href=\"{href}\"><strong>{label}</strong><p class=\"muted\">{text}</p></a>"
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
    if current_account(&app, &headers).is_none() {
        return Redirect::to("/").into_response();
    }
    let address = external_base(&app, &headers);
    let body = format!(
        r#"<h1>Connexions</h1>
<p class="muted">Branchez vos assistants (Claude, ChatGPT ou tout autre outil compatible MCP) à votre mémoire. Ils pourront lire et écrire des notes, dans la limite des droits que vous leur donnez.</p>
<div class="card">
  <h2>1. Connexion par autorisation (recommandée)</h2>
  <p>Adresse à donner à l'assistant :</p>
  <pre>{address}/mcp</pre>
  <ol>
    <li>Dans l'assistant, ajoutez un serveur MCP (ou « connecteur personnalisé ») avec cette adresse.</li>
    <li>L'assistant ouvre une page Arcula : connectez-vous, puis choisissez ce qu'il peut faire (lire, écrire, déposer).</li>
    <li>Il apparaît ensuite dans <a href="/account">Compte</a>, section « Applications connectées », où vous pouvez lui retirer l'accès à tout moment.</li>
  </ol>
</div>
<div class="card">
  <h2>2. Connexion par clé</h2>
  <p>Pour un outil qui ne sait pas passer par la page d'autorisation, créez une clé dans <a href="/account">Compte</a>, section « Clés API ». Donnez-la à l'outil avec la même adresse. Vous pouvez limiter une clé à certains espaces, lui donner une date de fin, et la révoquer.</p>
  <p class="muted">Une clé est affichée une seule fois à sa création : gardez-la dans un endroit sûr.</p>
</div>
<div class="card">
  <h2>Guides pas à pas</h2>
  <p>Des guides plus détaillés (stockage, application sur ordinateur, etc.) sont dans <a href="/aide">l'aide</a>.</p>
</div>"#,
        address = escape(&address)
    );
    page("Connexions", &body).into_response()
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

    pub fn children_of(&self, space: &str) -> &[String] {
        self.children.get(space).map(Vec::as_slice).unwrap_or(&[])
    }

    pub fn count(&self, space: &str) -> usize {
        self.counts.get(space).copied().unwrap_or(0)
    }

    fn render_node(&self, name: &str, open: &HashSet<String>, current: Option<&str>, depth: usize, out: &mut String) {
        let label = escape(self.label(name));
        let count = self.count(name);
        let badge = if count > 0 { format!("<span class=\"count\">{count}</span>") } else { String::new() };
        let here = if current == Some(name) { " aria-current=\"page\"" } else { "" };
        let link = format!("<a href=\"/app/space/{}\"{here}>{label}</a>{badge}", enc(name));
        let kids = self.children_of(name);
        if kids.is_empty() || depth > 16 {
            out.push_str(&format!("<li>{link}</li>"));
            return;
        }
        let state = if open.contains(name) { " open" } else { "" };
        out.push_str(&format!("<li><details{state}><summary>{link}</summary><ul>"));
        for kid in kids {
            self.render_node(kid, open, current, depth + 1, out);
        }
        out.push_str("</ul></details></li>");
    }

    pub fn render(&self, current: Option<&str>) -> String {
        let mut open: HashSet<String> = HashSet::new();
        if let Some(current) = current {
            open.insert(current.to_string());
            open.extend(self.ancestors(current));
        }
        let mut out = String::from("<ul>");
        for root in &self.roots {
            self.render_node(root, &open, current, 0, &mut out);
        }
        out.push_str("</ul>");
        out
    }
}

/// Entoure le contenu d'une page de la mémoire avec l'arbre des espaces.
pub fn memory_layout(tree: &TreeData, current: Option<&str>, content: &str) -> String {
    let body = if tree.total() == 0 {
        "<p class=\"muted\">Aucun espace pour l'instant.</p>".to_string()
    } else {
        tree.render(current)
    };
    format!(
        "<div class=\"mem\"><aside class=\"tree-wrap\"><details class=\"tree-box\" id=\"tree-box\"><summary>Espaces <span class=\"count\">{total}</span></summary><nav class=\"tree\" aria-label=\"Espaces\">{body}</nav></details></aside><section class=\"mem-main\">{content}</section></div>\
<script>\
(function(){{var b=document.getElementById('tree-box');if(b&&window.matchMedia('(min-width: 60rem)').matches){{b.open=true;}}\
var c=document.querySelector('.tree a[aria-current]'),n=document.querySelector('.tree');if(c&&n){{n.scrollTop=Math.max(0,c.offsetTop-n.clientHeight/2);}}}})();\
</script>",
        total = tree.total()
    )
}
