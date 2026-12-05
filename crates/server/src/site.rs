use std::net::{IpAddr, SocketAddr};

use axum::{
    extract::{connect_info::ConnectInfo, FromRequestParts, Form, State},
    http::{header, HeaderMap, StatusCode},
    response::{Html, IntoResponse, Redirect, Response},
    Json,
};
use serde::Deserialize;

use arcula_core::EventKind;

use crate::App;

/// Peer address when the server was started with connect info; None in tests or
/// behind a transport that does not provide it.
pub struct Peer(pub Option<SocketAddr>);

impl<S: Send + Sync> FromRequestParts<S> for Peer {
    type Rejection = std::convert::Infallible;

    async fn from_request_parts(
        parts: &mut axum::http::request::Parts,
        _state: &S,
    ) -> Result<Self, Self::Rejection> {
        Ok(Peer(
            parts
                .extensions
                .get::<ConnectInfo<SocketAddr>>()
                .map(|info| info.0),
        ))
    }
}

const SESSION_COOKIE: &str = "arcula_session";
const SESSION_TTL: i64 = 60 * 60 * 24 * 30;

#[derive(Deserialize)]
pub struct OnboardingForm {
    pub account: String,
    #[serde(default)]
    pub email: String,
    #[serde(default)]
    pub accept: Option<String>,
}

#[derive(Deserialize)]
pub struct LoginForm {
    pub key: String,
}

fn escape(value: &str) -> String {
    value
        .replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
        .replace('"', "&quot;")
}

fn session_token(headers: &HeaderMap) -> Option<String> {
    let cookies = headers.get(header::COOKIE)?.to_str().ok()?;
    for cookie in cookies.split(';') {
        let (name, value) = cookie.trim().split_once('=')?;
        if name == SESSION_COOKIE {
            return Some(value.to_string());
        }
    }
    None
}

fn current_account(app: &App, headers: &HeaderMap) -> Option<String> {
    let token = session_token(headers)?;
    let store = app.store.lock().ok()?;
    store.account_for_session(&token).ok().flatten()
}

/// The owner account may be created only from the machine itself, the local
/// network or the tailnet. Any proxy header, and any instance flagged public,
/// makes the request public even when it comes from 127.0.0.1.
fn onboarding_allowed(app: &App, peer: &Peer, headers: &HeaderMap) -> bool {
    let window_open = app
        .store
        .lock()
        .map(|store| store.onboarding_window_open().unwrap_or(false))
        .unwrap_or(false);
    if window_open {
        return true;
    }
    if app.public {
        return false;
    }
    if headers.contains_key("cf-connecting-ip") || headers.contains_key("x-real-ip") {
        return false;
    }
    let Some(peer) = peer.0 else {
        return false;
    };

    let Some(forwarded) = headers.get("x-forwarded-for") else {
        return is_private(peer.ip());
    };

    // A proxied request is public, with one exception: a Tailscale serve route
    // on this machine, which stamps the tailnet identity of the caller.
    // Anything that cannot be proven local stays refused.
    if !peer.ip().is_loopback() || !headers.contains_key("tailscale-user-login") {
        return false;
    }
    forwarded
        .to_str()
        .map(|value| {
            !value.trim().is_empty()
                && value
                    .split(',')
                    .all(|part| part.trim().parse::<IpAddr>().is_ok_and(is_private))
        })
        .unwrap_or(false)
}

fn is_private(address: IpAddr) -> bool {
    match address {
        IpAddr::V4(ip) => {
            ip.is_loopback()
                || ip.is_private()
                || ip.is_link_local()
                || (ip.octets()[0] == 100 && (64..=127).contains(&ip.octets()[1]))
        }
        IpAddr::V6(ip) => {
            if let Some(mapped) = ip.to_ipv4_mapped() {
                return is_private(IpAddr::V4(mapped));
            }
            ip.is_loopback()
                || (ip.segments()[0] & 0xfe00) == 0xfc00
                || (ip.segments()[0] & 0xffc0) == 0xfe80
        }
    }
}

fn base_url(headers: &HeaderMap) -> String {
    let host = headers
        .get(header::HOST)
        .and_then(|value| value.to_str().ok())
        .unwrap_or("127.0.0.1:8791");
    format!("http://{host}")
}

/// Key block: the file is downloaded as soon as the page opens, and the
/// visitor can download it again or copy it while the page stays open.
fn key_block(account: &str, key: &str, address: &str, kind: &str) -> String {
    let now = chrono::Local::now().format("%d/%m/%Y %H:%M").to_string();
    let file_name = format!(
        "arcula-cle-{}-{}.txt",
        account,
        chrono::Local::now().format("%Y-%m-%d")
    );
    let file_body = format!(
        "Arcula — {kind}\n\
         Compte : {account}\n\
         Instance : {address}\n\
         Créée le : {now}\n\n\
         Cette clé donne accès à votre mémoire. Elle ne s'affiche qu'une fois.\n\
         Gardez-la dans un gestionnaire de mots de passe.\n\
         Pour la remplacer, ouvrez la page « Mon compte » et choisissez « Renouveler ma clé ».\n"
    );
    let key_js = serde_json::to_string(key).unwrap_or_else(|_| "\"\"".into());
    let file_js = serde_json::to_string(&file_body).unwrap_or_else(|_| "\"\"".into());
    let name_js = serde_json::to_string(&file_name).unwrap_or_else(|_| "\"cle.txt\"".into());
    format!(
        r#"<div class="card">
  <h2>Votre clé d'accès</h2>
  <p>Le fichier a été téléchargé automatiquement. Elle ne sera plus jamais affichée : gardez ce fichier dans votre gestionnaire de mots de passe.</p>
  <pre>{key}</pre>
  <p><button type="button" id="download-again">Télécharger à nouveau</button>
     <button type="button" id="copy-key">Copier</button></p>
  <p><a href="/account">Gérer mes clés</a></p>
</div>
<script>
(function () {{
  var key = {key_js};
  var file = {file_js};
  var name = {name_js};
  function save() {{
    var blob = new Blob([file], {{ type: "text/plain" }});
    var a = document.createElement("a");
    a.href = URL.createObjectURL(blob);
    a.download = name;
    document.body.appendChild(a);
    a.click();
    setTimeout(function () {{ URL.revokeObjectURL(a.href); a.remove(); }}, 1000);
  }}
  window.addEventListener("load", save);
  document.getElementById("download-again").addEventListener("click", save);
  document.getElementById("copy-key").addEventListener("click", function () {{
    if (navigator.clipboard) {{ navigator.clipboard.writeText(key); }}
  }});
}})();
</script>"#
    )
}

fn page(title: &str, body: &str) -> Html<String> {
    Html(format!(
        r#"<!doctype html>
<html lang="fr">
<head>
<meta charset="utf-8">
<meta name="viewport" content="width=device-width, initial-scale=1">
<title>{title} — Arcula</title>
<style>
  :root {{ color-scheme: light dark; }}
  body {{ margin: 0; font: 16px/1.6 system-ui, -apple-system, Segoe UI, sans-serif; background: #faf9f7; color: #1d1d1f; }}
  main {{ max-width: 44rem; margin: 0 auto; padding: 2.5rem 1.25rem 4rem; }}
  h1 {{ font-size: 1.6rem; margin: 0 0 .5rem; }}
  h2 {{ font-size: 1.1rem; margin: 2rem 0 .5rem; }}
  p {{ margin: .6rem 0; }}
  .muted {{ color: #6b6b70; }}
  .card {{ background: #fff; border: 1px solid #e5e3df; border-radius: 12px; padding: 1.25rem; margin: 1rem 0; }}
  label {{ display: block; font-weight: 600; margin: .9rem 0 .3rem; }}
  input[type=text], input[type=email], input[type=password] {{ width: 100%; box-sizing: border-box; padding: .6rem .7rem; font: inherit; border: 1px solid #cfccc6; border-radius: 8px; }}
  button {{ margin-top: 1.1rem; padding: .65rem 1.1rem; font: inherit; font-weight: 600; color: #fff; background: #1d1d1f; border: 0; border-radius: 8px; cursor: pointer; }}
  code, pre {{ font-family: ui-monospace, SFMono-Regular, Menlo, monospace; font-size: .9em; }}
  pre {{ background: #f2f0ec; padding: .8rem; border-radius: 8px; overflow-x: auto; }}
  .warn {{ border-left: 4px solid #b45309; padding: .2rem 0 .2rem .9rem; }}
  ul {{ padding-left: 1.2rem; }}
  a {{ color: #0b5cad; }}
</style>
</head>
<body><main>{body}</main></body>
</html>"#
    ))
}

pub async fn index(State(app): State<App>, peer: Peer, headers: HeaderMap) -> Response {
    if current_account(&app, &headers).is_some() {
        return Redirect::to("/app").into_response();
    }
    let count = {
        let store = match app.store.lock() {
            Ok(store) => store,
            Err(_) => return unavailable(),
        };
        store.account_count().unwrap_or(0)
    };
    if count == 0 {
        if !onboarding_allowed(&app, &peer, &headers) {
            return page(
                "Installation",
                r#"<h1>Arcula</h1>
<p>Cette instance est joignable depuis l'extérieur.</p>
<p class="warn"><strong>Terminez l'installation depuis votre réseau local.</strong> Le premier compte ne peut être créé que depuis la machine elle-même, votre réseau local ou votre tailnet.</p>"#,
            )
            .into_response();
        }
        return page(
            "Installation",
            r#"<h1>Arcula</h1>
<p class="muted">Mémoire personnelle, sur cet ordinateur.</p>

<div class="card">
  <h2>Avant de commencer</h2>
  <p>Arcula installe un <strong>serveur</strong> : cet ordinateur doit rester allumé pour que votre mémoire et votre assistant soient disponibles.</p>
  <p>La base reste sur cette machine. Rien n'est envoyé ailleurs.</p>
  <p class="warn"><strong>Stockage :</strong> SQLite, en clair sur le disque. Le stockage chiffré SQLCipher arrive au jalon suivant ; il demandera de déverrouiller la mémoire après chaque redémarrage.</p>
</div>

<form method="post" action="/onboarding">
  <div class="card">
    <h2>Votre mémoire</h2>
    <label for="account">Nom du compte (sans espaces)</label>
    <input type="text" id="account" name="account" required pattern="[a-z0-9][a-z0-9._-]{1,40}" placeholder="alice">
    <label for="email">Adresse e-mail (facultatif)</label>
    <input type="email" id="email" name="email" placeholder="alice@example.com">
    <p><label><input type="checkbox" name="accept" value="yes" required> Je comprends que c'est un serveur et que cet ordinateur doit rester allumé.</label></p>
    <button type="submit">Créer ma mémoire</button>
  </div>
</form>"#,
        )
        .into_response();
    }
    page(
        "Connexion",
        r#"<h1>Arcula</h1>
<p class="muted">Cette instance est déjà configurée.</p>
<form method="post" action="/login">
  <div class="card">
    <label for="key">Clé d'accès</label>
    <input type="password" id="key" name="key" required placeholder="ark_...">
    <button type="submit">Se connecter</button>
  </div>
</form>
<p class="muted">La clé a été affichée à la création du compte. Une clé perdue se remplace en ligne de commande.</p>"#,
    )
    .into_response()
}

pub async fn onboarding(
    State(app): State<App>,
    peer: Peer,
    headers: HeaderMap,
    Form(form): Form<OnboardingForm>,
) -> Response {
    if !onboarding_allowed(&app, &peer, &headers) {
        return (
            StatusCode::FORBIDDEN,
            page(
                "Installation",
                r#"<h1>Installation protégée</h1>
<p class="warn"><strong>Terminez l'installation depuis votre réseau local.</strong> Le premier compte ne peut être créé que depuis la machine elle-même, votre réseau local ou votre tailnet.</p>"#,
            ),
        )
            .into_response();
    }
    let account = form.account.trim().to_lowercase();
    if !valid_account(&account) {
        return bad_request("Nom de compte invalide : lettres minuscules, chiffres, point, tiret, 2 à 41 caractères.");
    }
    if form.accept.as_deref() != Some("yes") {
        return bad_request("Il faut confirmer que cet ordinateur doit rester allumé.");
    }

    let (key, token) = {
        let store = match app.store.lock() {
            Ok(store) => store,
            Err(_) => return unavailable(),
        };
        match store.account_count() {
            Ok(0) => {}
            Ok(_) => return bad_request("Cette instance a déjà un propriétaire."),
            Err(_) => return unavailable(),
        }
        let email = form.email.trim();
        let email = (!email.is_empty()).then_some(email);
        if store
            .create_account(&account, email)
            .map_err(|_| ())
            .is_err()
        {
            return bad_request("Ce nom de compte est déjà pris.");
        }
        let key = match store.create_key(&account, Some("premier assistant")) {
            Ok(key) => key,
            Err(_) => return unavailable(),
        };
        let token = match store.create_session(&account, SESSION_TTL) {
            Ok(token) => token,
            Err(_) => return unavailable(),
        };
        let _ = store.close_onboarding_window("first account created");
        (key, token)
    };

    let address = base_url(&headers);
    let key_html = key_block(&account, &key, &address, "clé d'accès");
    let body = format!(
        r#"<h1>C'est prêt.</h1>
<p>Votre compte <strong>{account}</strong> est le propriétaire de cette instance.</p>

{key_html}

<div class="card">
  <h2>Brancher un assistant</h2>
  <p>En HTTP, depuis cette machine ou votre réseau :</p>
  <pre>Adresse : http://127.0.0.1:8791/mcp
En-tête : Authorization: Bearer {key}</pre>
  <p>En STDIO, si l'assistant tourne sur cette machine :</p>
  <pre>arcula mcp --account {account}</pre>
</div>

<p><a href="/app">Ouvrir ma mémoire</a></p>"#,
        account = escape(&account),
        key = escape(&key)
    );

    let mut response = page("Bienvenue", &body).into_response();
    let cookie = format!("{SESSION_COOKIE}={token}; HttpOnly; SameSite=Lax; Path=/; Max-Age={SESSION_TTL}");
    if let Ok(value) = header::HeaderValue::from_str(&cookie) {
        response.headers_mut().insert(header::SET_COOKIE, value);
    }
    response
}

pub async fn login(State(app): State<App>, Form(form): Form<LoginForm>) -> Response {
    let key = form.key.trim();
    let token = {
        let store = match app.store.lock() {
            Ok(store) => store,
            Err(_) => return unavailable(),
        };
        let account = match store.account_for_key(key) {
            Ok(Some(account)) => account,
            _ => return bad_request("Clé inconnue ou révoquée."),
        };
        match store.create_session(&account, SESSION_TTL) {
            Ok(token) => token,
            Err(_) => return unavailable(),
        }
    };
    let mut response = Redirect::to("/app").into_response();
    let cookie = format!("{SESSION_COOKIE}={token}; HttpOnly; SameSite=Lax; Path=/; Max-Age={SESSION_TTL}");
    if let Ok(value) = header::HeaderValue::from_str(&cookie) {
        response.headers_mut().insert(header::SET_COOKIE, value);
    }
    response
}

pub async fn logout(State(app): State<App>, headers: HeaderMap) -> Response {
    if let Some(token) = session_token(&headers) {
        if let Ok(store) = app.store.lock() {
            let _ = store.delete_session(&token);
        }
    }
    let mut response = Redirect::to("/").into_response();
    response.headers_mut().insert(
        header::SET_COOKIE,
        header::HeaderValue::from_static("arcula_session=; HttpOnly; SameSite=Lax; Path=/; Max-Age=0"),
    );
    response
}

pub async fn app_home(State(app): State<App>, headers: HeaderMap) -> Response {
    let Some(account) = current_account(&app, &headers) else {
        return Redirect::to("/").into_response();
    };

    let (spaces, recent) = {
        let store = match app.store.lock() {
            Ok(store) => store,
            Err(_) => return unavailable(),
        };
        let state = match store.state() {
            Ok(state) => state,
            Err(_) => return unavailable(),
        };
        let mut spaces: Vec<(String, usize)> = state
            .spaces
            .keys()
            .filter(|(owner, _)| owner == &account)
            .map(|(_, space)| (space.clone(), state.note_count(&account, space)))
            .collect();
        spaces.sort();
        let mut notes: Vec<_> = state
            .notes
            .values()
            .filter(|note| note.account == account && note.status != arcula_core::NoteStatus::Retracted)
            .collect();
        notes.sort_by(|a, b| b.updated_at.cmp(&a.updated_at));
        let recent: Vec<(String, String, String)> = notes
            .iter()
            .take(20)
            .map(|note| (note.space.clone(), note.title.clone(), note.id.clone()))
            .collect();
        (spaces, recent)
    };

    let mut body = format!("<h1>{}</h1>", escape(&account));
    body.push_str(r#"<p class="muted">Cette page est une première version : lecture seule. Le site complet arrive au jalon suivant.</p>"#);

    body.push_str("<h2>Espaces</h2>");
    if spaces.is_empty() {
        body.push_str("<p class=\"muted\">Aucun espace pour l'instant. Écrivez une première note depuis votre assistant.</p>");
    } else {
        body.push_str("<ul>");
        for (space, count) in &spaces {
            body.push_str(&format!(
                "<li><strong>{}</strong> — {} note(s)</li>",
                escape(space),
                count
            ));
        }
        body.push_str("</ul>");
    }

    body.push_str("<h2>Notes récentes</h2>");
    if recent.is_empty() {
        body.push_str("<p class=\"muted\">Rien encore.</p>");
    } else {
        body.push_str("<ul>");
        for (space, title, id) in &recent {
            body.push_str(&format!(
                "<li><strong>{}</strong> <span class=\"muted\">({})</span></li>",
                escape(title),
                escape(space)
            ));
            let _ = id;
        }
        body.push_str("</ul>");
    }

    body.push_str(r#"<p style="margin-top:2.5rem"><form method="post" action="/logout"><button type="submit">Se déconnecter</button></form></p>"#);
    page("Ma mémoire", &body).into_response()
}

pub async fn account_page(State(app): State<App>, headers: HeaderMap) -> Response {
    let Some(account) = current_account(&app, &headers) else {
        return Redirect::to("/").into_response();
    };
    let address = base_url(&headers);
    let body = format!(
        r#"<h1>Mon compte</h1>
<p class="muted">{account}</p>

<div class="card">
  <h2>Brancher un assistant</h2>
  <p>Adresse MCP : <code>{address}/mcp</code></p>
  <p>En HTTP : en-tête <code>Authorization: Bearer &lt;votre clé&gt;</code></p>
  <p>En STDIO : <code>arcula mcp --account {account}</code></p>
</div>

<div class="card">
  <h2>Renouveler ma clé</h2>
  <p>Une nouvelle clé est créée et téléchargée. <strong>L'ancienne clé cesse de fonctionner immédiatement.</strong></p>
  <form method="post" action="/account/renew">
    <p><label><input type="checkbox" name="confirm" value="yes" required> Je comprends que l'ancienne clé sera révoquée tout de suite.</label></p>
    <button type="submit">Renouveler ma clé</button>
  </form>
</div>

<p style="margin-top:2rem"><a href="/app">Retour à ma mémoire</a></p>"#,
        account = escape(&account),
        address = escape(&address)
    );
    page("Mon compte", &body).into_response()
}

#[derive(Deserialize)]
pub struct RenewForm {
    #[serde(default)]
    pub confirm: Option<String>,
}

pub async fn renew_key(
    State(app): State<App>,
    headers: HeaderMap,
    Form(form): Form<RenewForm>,
) -> Response {
    let Some(account) = current_account(&app, &headers) else {
        return Redirect::to("/").into_response();
    };
    if form.confirm.as_deref() != Some("yes") {
        return bad_request("La confirmation est nécessaire pour renouveler la clé.");
    }
    let address = base_url(&headers);
    let key = {
        let mut store = match app.store.lock() {
            Ok(store) => store,
            Err(_) => return unavailable(),
        };
        if store.revoke_all_keys(&account).is_err() {
            return unavailable();
        }
        let key = match store.create_key(&account, Some("clé renouvelée")) {
            Ok(key) => key,
            Err(_) => return unavailable(),
        };
        let payload = serde_json::json!({ "event": "key_rotated" });
        let _ = store.append(&account, "account", EventKind::KeyRotated, "site", payload);
        key
    };
    let key_html = key_block(&account, &key, &address, "nouvelle clé d'accès");
    let body = format!(
        r#"<h1>Nouvelle clé</h1>
<p>L'ancienne clé est révoquée.</p>
{key_html}
<p><a href="/account">Mon compte</a> · <a href="/app">Ma mémoire</a></p>"#
    );
    page("Nouvelle clé", &body).into_response()
}

fn valid_account(account: &str) -> bool {
    let len = account.chars().count();
    (2..=41).contains(&len)
        && account
            .chars()
            .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '.' || c == '-' || c == '_')
}

fn bad_request(message: &str) -> Response {
    (
        StatusCode::BAD_REQUEST,
        page(
            "Erreur",
            &format!(
                "<h1>Impossible de continuer</h1><p>{}</p><p><a href=\"/\">Retour</a></p>",
                escape(message)
            ),
        ),
    )
        .into_response()
}

fn unavailable() -> Response {
    (
        StatusCode::SERVICE_UNAVAILABLE,
        Json(serde_json::json!({ "error": "store unavailable" })),
    )
        .into_response()
}
