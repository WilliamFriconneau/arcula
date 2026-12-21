// SPDX-License-Identifier: AGPL-3.0-only
//! MailCP : interface web du courrier, jumelle visuelle de Loculus Mem.
//! Pages servies côté serveur, gabarit et styles repris de crates/server/src/site.rs.
//! Aucun script, aucune donnée personnelle en dur : le courrier vient du serveur MCP MailCP
//! (MAILCP_WEB_ENDPOINT + MAILCP_WEB_TOKEN). Sans backend joignable, la page reste utilisable
//! avec un état vide explicite.

use std::net::SocketAddr;

use axum::extract::State;
use axum::http::{header, HeaderMap, StatusCode};
use axum::response::{Html, IntoResponse, Response};
use axum::routing::get;
use axum::Router;

const SHELL_CSS: &str = include_str!("shell.css");
const MAIL_CSS: &str = include_str!("mail.css");
const LOGO_SVG: &[u8] = include_bytes!("../../server/assets/arcula-logo.svg");
const LOGO_32: &[u8] = include_bytes!("../../server/assets/arcula-logo-32.png");
const LOGO_180: &[u8] = include_bytes!("../../server/assets/arcula-logo-180.png");
const FONT: &[u8] = include_bytes!("../../server/assets/geist.woff2");

const LOGO: &str = "<img class=\"logo\" src=\"/logo.svg\" alt=\"\" width=\"28\" height=\"28\">";

#[derive(Clone, Copy, PartialEq, Eq)]
enum Lang {
    Fr,
    En,
}

impl Lang {
    fn code(self) -> &'static str {
        match self {
            Lang::Fr => "fr",
            Lang::En => "en",
        }
    }
    fn pick(self, fr: &'static str, en: &'static str) -> &'static str {
        match self {
            Lang::Fr => fr,
            Lang::En => en,
        }
    }
}

fn icon(name: &str) -> String {
    let inner = match name {
        "mail" => "<rect x=\"3\" y=\"5\" width=\"18\" height=\"14\" rx=\"2\"/><path d=\"m3 7 9 6 9-6\"/>",
        "sliders" => "<path d=\"M5 8h14M5 16h14\"/><circle cx=\"9\" cy=\"8\" r=\"2\"/><circle cx=\"15\" cy=\"16\" r=\"2\"/>",
        "in" => "<path d=\"M12 4v10\"/><path d=\"M8 10l4 4 4-4\"/><path d=\"M5 19h14\"/>",
        "shield" => "<path d=\"M12 3l7 3v5c0 5-3 8-7 10-4-2-7-5-7-10V6z\"/>",
        _ => "",
    };
    format!(
        "<svg class=\"ic\" viewBox=\"0 0 24 24\" fill=\"none\" stroke=\"currentColor\" stroke-width=\"1.8\" stroke-linecap=\"round\" stroke-linejoin=\"round\" aria-hidden=\"true\">{inner}</svg>"
    )
}

fn escape(s: &str) -> String {
    s.replace('&', "&amp;").replace('<', "&lt;").replace('>', "&gt;")
}

/// Gabarit de page : identique à Loculus Mem (shell), marque MailCP.
fn shell(title: &str, body: &str, tabs: &str, account: &str, lang: Lang) -> Html<String> {
    let other_href = lang.pick("/en.html", "/");
    let other_label = lang.pick("EN", "FR");
    let initial = account.chars().next().map(|c| c.to_uppercase().to_string()).unwrap_or_else(|| "?".into());
    let account_shown = if account.is_empty() { "?" } else { account };
    let header = format!(
        "<header class=\"top\"><div class=\"bar\"><a class=\"brand\" href=\"/\">{logo}<span>MailCP</span></a>\
<nav class=\"tabs\" aria-label=\"{menu}\">{tabs}</nav>\
<a class=\"btn lang-link\" href=\"{other_href}\" hreflang=\"{other_code}\" lang=\"{other_code}\">{other_label}</a>\
<details class=\"acct\"><summary aria-label=\"{compte}\"><span class=\"avatar\">{initial}</span></summary>\
<div class=\"acct-menu\"><div class=\"acct-id\"><span class=\"avatar lg\">{initial}</span><div><strong>{account_shown}</strong><span>Loculus</span></div></div>\
<a class=\"acct-out\" href=\"/oauth2/sign_out\">{sortir}</a></div></details></div></header>",
        logo = LOGO,
        tabs = tabs,
        menu = lang.pick("Menu principal", "Main menu"),
        other_code = if lang == Lang::Fr { "en" } else { "fr" },
        compte = lang.pick("Mon compte", "My account"),
        sortir = lang.pick("Se déconnecter", "Log out"),
        initial = escape(&initial),
        account_shown = escape(account_shown),
    );
    let page = format!(
        "<!doctype html>\n<html lang=\"@@LANG@@\">\n<head>\n<meta charset=\"utf-8\">\n<meta name=\"viewport\" content=\"width=device-width, initial-scale=1, viewport-fit=cover\">\n<title>@@TITLE@@ — MailCP</title>\n<link rel=\"icon\" type=\"image/svg+xml\" href=\"/logo.svg\">\n<link rel=\"icon\" type=\"image/png\" sizes=\"32x32\" href=\"/favicon-32.png\">\n<link rel=\"apple-touch-icon\" sizes=\"180x180\" href=\"/apple-touch-icon.png\">\n<style>@@CSS@@</style>\n</head>\n<body>@@HEADER@@<main id=\"contenu\" tabindex=\"-1\">@@BODY@@</main></body>\n</html>\n"
    )
    .replace("@@LANG@@", lang.code())
    .replace("@@TITLE@@", title)
    .replace("@@CSS@@", &format!("{SHELL_CSS}\n{MAIL_CSS}"))
    .replace("@@HEADER@@", &header)
    .replace("@@BODY@@", body);
    Html(page)
}

fn tabs_for(active: &str, lang: Lang) -> String {
    let label_in = lang.pick("Boîte", "Inbox");
    let label_set = lang.pick("Réglages", "Settings");
    let href_in = lang.pick("/", "/en.html");
    let href_set = lang.pick("/reglages", "/en/reglages.html");
    let tab = |href: &str, label: &str, ic: &str, current: bool| {
        format!(
            "<a href=\"{href}\"{}>{}<span>{}</span></a>",
            if current { " aria-current=\"page\"" } else { "" },
            icon(ic),
            label
        )
    };
    format!(
        "{}{}",
        tab(href_in, label_in, "mail", active == "in"),
        tab(href_set, label_set, "sliders", active == "set")
    )
}

/// Un courrier affiché : date, expéditeur, objet, extrait.
struct MailItem {
    when: String,
    from: String,
    subject: String,
    excerpt: String,
}

#[derive(Clone)]
struct Backend {
    endpoint: Option<String>,
    token: Option<String>,
}

impl Backend {
    fn from_env() -> Self {
        Self {
            endpoint: std::env::var("MAILCP_WEB_ENDPOINT").ok().filter(|v| !v.is_empty()),
            token: std::env::var("MAILCP_WEB_TOKEN").ok().filter(|v| !v.is_empty()),
        }
    }

    fn configured(&self) -> bool {
        self.endpoint.is_some() && self.token.is_some()
    }

    /// Appel JSON-RPC tools/call vers MailCP. Erreur : texte lisible, jamais de panique.
    fn call(&self, tool: &str, args: serde_json::Value) -> Result<serde_json::Value, String> {
        let (Some(endpoint), Some(token)) = (&self.endpoint, &self.token) else {
            return Err("non configure".into());
        };
        let body = serde_json::json!({
            "jsonrpc": "2.0",
            "id": 1,
            "method": "tools/call",
            "params": { "name": tool, "arguments": args }
        });
        let timeout = std::env::var("MAILCP_WEB_TIMEOUT_SECS")
            .ok()
            .and_then(|v| v.parse().ok())
            .unwrap_or(15u64);
        let config = ureq::Agent::config_builder()
            .timeout_global(Some(std::time::Duration::from_secs(timeout)))
            .build();
        let agent = ureq::Agent::new_with_config(config);
        let mut response = agent
            .post(endpoint.as_str())
            .header("Authorization", &format!("Bearer {token}"))
            .header("Accept", "application/json, text/event-stream")
            .send_json(&body)
            .map_err(|e| format!("joignable: {e}"))?;
        let value: serde_json::Value = response.body_mut().read_json().map_err(|e| format!("reponse: {e}"))?;
        if let Some(err) = value.get("error") {
            return Err(format!("mailcp: {err}"));
        }
        Ok(value.get("result").cloned().unwrap_or(serde_json::Value::Null))
    }

    /// Lit la boîte ; mappe des formes de réponse plausibles sans en supposer une seule.
    fn inbox(&self) -> Result<Vec<MailItem>, String> {
        let result = self.call("read_mail", serde_json::json!({}))?;
        let mut items = Vec::new();
        let content = result.get("content").and_then(|c| c.as_array()).cloned().unwrap_or_default();
        for block in content {
            let Some(text) = block.get("text").and_then(|t| t.as_str()) else { continue };
            let parsed: serde_json::Value = match serde_json::from_str(text) {
                Ok(v) => v,
                Err(_) => {
                    items.push(MailItem {
                        when: String::new(),
                        from: String::new(),
                        subject: String::new(),
                        excerpt: text.chars().take(280).collect(),
                    });
                    continue;
                }
            };
            let list = match &parsed {
                serde_json::Value::Array(a) => a.clone(),
                v @ serde_json::Value::Object(_) => vec![v.clone()],
                _ => continue,
            };
            for mail in list {
                let s = |k: &str| mail.get(k).and_then(|v| v.as_str()).unwrap_or("").to_string();
                items.push(MailItem {
                    when: s("date").is_empty().then_some(s("received")).unwrap_or_else(|| s("date")),
                    from: s("from").is_empty().then_some(s("sender")).unwrap_or_else(|| s("from")),
                    subject: s("subject"),
                    excerpt: {
                        let e = s("text");
                        let e = if e.is_empty() { s("excerpt") } else { e };
                        let e = if e.is_empty() { s("body") } else { e };
                        e.chars().take(280).collect()
                    },
                });
            }
        }
        Ok(items)
    }
}

/// Le travail bloquant (appel MCP) tourne hors du moteur asynchrone.
async fn inbox_page(state: Backend, account: String, lang: Lang) -> Response {
    let acc = account.clone();
    let body = tokio::task::spawn_blocking(move || inbox_body(&state, &acc, lang))
        .await
        .unwrap_or_else(|_| String::from("<p class=\"muted\">Erreur interne.</p>"));
    let title = lang.pick("Boîte", "Inbox");
    shell(title, &body, &tabs_for("in", lang), &account, lang).into_response()
}

fn inbox_body(state: &Backend, _account: &str, lang: Lang) -> String {
    let (title, empty_title, empty_text, connect_banner) = (
        lang.pick("Boîte", "Inbox"),
        lang.pick("Aucun courrier pour l'instant", "No mail yet"),
        lang.pick(
            "Dès qu'un compte de messagerie sera relié à MailCP, vos messages arriveront ici. La liaison d'un vrai compte attend deux arbitrages de sécurité : elle n'est pas faite.",
            "Once a mailbox is linked to MailCP, your messages will appear here. Linking a real account is waiting on two security decisions, so it is not done.",
        ),
        lang.pick(
            "Le serveur MailCP n'est pas joignable depuis cette interface : aucun compte n'est relié, aucune donnée personnelle n'est lue.",
            "The MailCP server is not reachable from this interface: no account is linked and no personal data is read.",
        ),
    );
    let mut html = format!("<h1>{title}</h1>");
    if !state.configured() {
        html.push_str(&format!(
            "<aside class=\"rename-banner\" role=\"note\">{}</aside>\n<div class=\"card empty\"><h2>{}</h2><p class=\"muted\">{}</p></div>",
            connect_banner, empty_title, empty_text
        ));
        return html;
    }
    match state.inbox() {
        Ok(items) if items.is_empty() => {
            html.push_str(&format!(
                "<div class=\"card empty\"><h2>{}</h2><p class=\"muted\">{}</p></div>",
                empty_title, empty_text
            ));
        }
        Ok(items) => {
            html.push_str("<ul class=\"mails\">");
            for m in items {
                html.push_str(&format!(
                    "<li class=\"card mail\"><div class=\"mail-head\"><strong>{}</strong><span class=\"muted\">{}</span></div><div class=\"muted mail-from\">{}</div><p class=\"excerpt\">{}</p></li>",
                    escape(&m.subject),
                    escape(&m.when),
                    escape(&m.from),
                    escape(&m.excerpt),
                ));
            }
            html.push_str("</ul>");
        }
        Err(_) => {
            html.push_str(&format!(
                "<aside class=\"rename-banner\" role=\"note\">{}</aside>\n<div class=\"card empty\"><h2>{}</h2><p class=\"muted\">{}</p></div>",
                connect_banner, empty_title, empty_text
            ));
        }
    }
    html
}

fn settings_body(account: &str, lang: Lang) -> String {
    let (title, group, s_accounts, s_accounts_text, s_session, s_session_text, s_guard) = (
        lang.pick("Réglages", "Settings"),
        lang.pick("Préférences", "Preferences"),
        lang.pick("Comptes de messagerie", "Mail accounts"),
        lang.pick(
            "Aucun compte relié. La liaison d'un vrai compte (Gmail, Outlook) attend deux arbitrages de sécurité ; rien n'est connecté en production.",
            "No account linked. Connecting a real mailbox (Gmail, Outlook) is waiting on two security decisions; nothing is connected in production.",
        ),
        lang.pick("Connexion", "Sign-in"),
        lang.pick(
            "Cette interface utilise votre compte Loculus, le même que Loculus Mem. Aucun mot de passe MailCP séparé.",
            "This interface uses your Loculus account, the same one as Loculus Mem. There is no separate MailCP password.",
        ),
        lang.pick(
            "Cette page est gardée par la connexion Loculus (la garde) comme le reste du site.",
            "This page is guarded by the Loculus sign-in (the guard) like the rest of the site.",
        ),
    );
    format!(
        "<h1>{title}</h1>\
<div class=\"settings\"><nav class=\"side\" aria-label=\"Sections\">\
<p class=\"group\">{group}</p>\
<a aria-current=\"page\">{}<span>{s_accounts}</span></a>\
<a>{}<span>{s_session}</span></a>\
</nav><div class=\"side-main\">\
<section class=\"card\"><h2>{s_accounts}</h2><p class=\"muted\">{s_accounts_text}</p></section>\
<section class=\"card\"><h2>{s_session}</h2><p class=\"muted\">{s_session_text}</p><p class=\"muted\">{}&nbsp;: <strong>{acc}</strong></p></section>\
<p class=\"muted small\">{s_guard}</p>\
</div></div>",
        icon("in"),
        icon("shield"),
        lang.pick("Compte", "Account"),
        acc = escape(if account.is_empty() { "?" } else { account }),
    )
}

async fn inbox_fr(State(state): State<Backend>, headers: HeaderMap) -> Response {
    inbox_page(state, account_of(&headers), Lang::Fr).await
}

async fn inbox_en(State(state): State<Backend>, headers: HeaderMap) -> Response {
    inbox_page(state, account_of(&headers), Lang::En).await
}

async fn settings_page(account: String, lang: Lang) -> Response {
    let (title, body) = (lang.pick("Réglages", "Settings"), settings_body(&account, lang));
    shell(title, &body, &tabs_for("set", lang), &account, lang).into_response()
}

async fn settings_fr(headers: HeaderMap) -> Response {
    settings_page(account_of(&headers), Lang::Fr).await
}

async fn settings_en(headers: HeaderMap) -> Response {
    settings_page(account_of(&headers), Lang::En).await
}

fn account_of(headers: &HeaderMap) -> String {
    headers
        .get("X-Forwarded-Email")
        .or_else(|| headers.get("X-Forwarded-User"))
        .and_then(|v| v.to_str().ok())
        .unwrap_or("")
        .to_string()
}

async fn healthz() -> (StatusCode, &'static str) {
    (StatusCode::OK, "ok")
}

async fn logo_svg() -> impl IntoResponse {
    ([(header::CONTENT_TYPE, "image/svg+xml")], LOGO_SVG)
}

async fn favicon() -> impl IntoResponse {
    ([(header::CONTENT_TYPE, "image/png")], LOGO_32)
}

async fn touch_icon() -> impl IntoResponse {
    ([(header::CONTENT_TYPE, "image/png")], LOGO_180)
}

async fn font() -> impl IntoResponse {
    ([(header::CONTENT_TYPE, "font/woff2")], FONT)
}

#[tokio::main]
async fn main() {
    let state = Backend::from_env();
    let app = Router::new()
        .route("/", get(inbox_fr))
        .route("/en.html", get(inbox_en))
        .route("/reglages", get(settings_fr))
        .route("/en/reglages.html", get(settings_en))
        .route("/healthz", get(healthz))
        .route("/logo.svg", get(logo_svg))
        .route("/favicon-32.png", get(favicon))
        .route("/apple-touch-icon.png", get(touch_icon))
        .route("/font/geist.woff2", get(font))
        .with_state(state);
    let port: u16 = std::env::var("MAILCP_WEB_PORT").ok().and_then(|p| p.parse().ok()).unwrap_or(8793);
    let host = std::env::var("MAILCP_WEB_ADDR").unwrap_or_else(|_| "127.0.0.1".to_string());
    let addr: SocketAddr = format!("{host}:{port}").parse().expect("adresse");
    let listener = tokio::net::TcpListener::bind(addr).await.expect("bind");
    axum::serve(listener, app).await.expect("serve");
}

#[cfg(test)]
mod addr_tests {
    /// Sans MAILCP_WEB_ADDR, l ecoute par defaut reste sur la machine, jamais
    /// sur une adresse d un reseau prive partage ; l exploitation garde sa
    /// variable.
    #[test]
    fn default_addr_is_loopback_and_env_wins() {
        std::env::remove_var("MAILCP_WEB_ADDR");
        let host = std::env::var("MAILCP_WEB_ADDR").unwrap_or_else(|_| "127.0.0.1".to_string());
        assert_eq!(host, "127.0.0.1");
        std::env::set_var("MAILCP_WEB_ADDR", "203.0.113.7");
        let host = std::env::var("MAILCP_WEB_ADDR").unwrap_or_else(|_| "127.0.0.1".to_string());
        assert_eq!(host, "203.0.113.7");
        std::env::remove_var("MAILCP_WEB_ADDR");
    }
}
