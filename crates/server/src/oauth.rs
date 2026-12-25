// SPDX-License-Identifier: AGPL-3.0-only
//! OAuth 2.1 authorization server for remote MCP clients: protected-resource
//! and authorization-server metadata, dynamic client registration, the
//! authorization code flow with PKCE (S256), and refresh tokens. Bearer API
//! keys keep working beside it.

use std::collections::HashMap;

use axum::{
    extract::{rejection::JsonRejection, Form, Query, State},
    http::{header, HeaderMap, StatusCode},
    response::{IntoResponse, Response},
    Json,
};
use base64::Engine;
use serde_json::{json, Value};
use sha2::{Digest, Sha256};

use arcula_core::EventKind;
use crate::i18n::{self, Language};
use crate::site::{self, csrf_ok, csrf_token, current_account, escape, oauth_base};
use crate::App;

const ACCESS_TTL: i64 = 3600;
const REFRESH_TTL: i64 = 60 * 60 * 24 * 30;
const CODE_TTL: i64 = 300;

/// Rights the consent screen can grant.
pub const SCOPES: [&str; 3] = ["read", "write", "deposit"];

/// Scope of a health sender: deposits health records in one space and reads dates only. It is asked
/// alone and is never part of the default rights.
const HEALTH_SCOPE: &str = "health";

fn advertised_scopes() -> Vec<&'static str> {
    SCOPES.iter().copied().chain([HEALTH_SCOPE]).collect()
}

fn known_scope(name: &str) -> bool {
    SCOPES.contains(&name)
}

fn clean_scopes(raw: &str) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    for scope in raw.split_whitespace() {
        if known_scope(scope) && !out.iter().any(|known| known == scope) {
            out.push(scope.to_string());
        }
    }
    out
}

/// `WWW-Authenticate` value that points clients at the resource metadata.
pub fn challenge(app: &App, headers: &HeaderMap) -> String {
    let base = oauth_base(app, headers);
    format!(
        "Bearer realm=\"arcula\", resource_metadata=\"{base}/.well-known/oauth-protected-resource\""
    )
}

pub async fn protected_resource(State(app): State<App>, headers: HeaderMap) -> Json<Value> {
    let base = oauth_base(&app, &headers);
    Json(json!({
        "resource": format!("{base}/mcp"),
        "authorization_servers": [base],
        "scopes_supported": advertised_scopes(),
        "bearer_methods_supported": ["header"],
        "resource_name": "Scribe",
        "resource_documentation": format!("{base}/aide")
    }))
}

pub async fn authorization_server(State(app): State<App>, headers: HeaderMap) -> Json<Value> {
    let base = oauth_base(&app, &headers);
    Json(json!({
        "issuer": base,
        "authorization_endpoint": format!("{base}/authorize"),
        "token_endpoint": format!("{base}/token"),
        "registration_endpoint": format!("{base}/register"),
        "revocation_endpoint": format!("{base}/revoke"),
        "scopes_supported": advertised_scopes(),
        "response_types_supported": ["code"],
        "grant_types_supported": ["authorization_code", "refresh_token"],
        "token_endpoint_auth_methods_supported": ["none", "client_secret_post", "client_secret_basic"],
        "code_challenge_methods_supported": ["S256"],
        "service_documentation": format!("{base}/aide")
    }))
}

fn json_error(status: StatusCode, error: &str, description: &str) -> Response {
    eprintln!("oauth: refus {} {error} : {description}", status.as_u16());
    (
        status,
        Json(json!({ "error": error, "error_description": description })),
    )
        .into_response()
}

/// Les messages d'erreur des écrans d'autorisation existent en français et en
/// anglais ; un message inconnu reste tel quel.
fn translate(message: &str, language: Language) -> String {
    if matches!(language, Language::French) {
        return message.to_string();
    }
    let english = match message {
        "Paramètre client_id manquant." => language.text(i18n::OAUTH_ERR_CLIENT_ID),
        "response_type=code attendu." => language.text(i18n::OAUTH_ERR_RESPONSE_TYPE),
        "Paramètre redirect_uri manquant." => language.text(i18n::OAUTH_ERR_REDIRECT_URI),
        "code_challenge manquant : PKCE (S256) est obligatoire." => {
            language.text(i18n::OAUTH_ERR_CHALLENGE)
        }
        "Seule la méthode PKCE S256 est acceptée." => language.text(i18n::OAUTH_ERR_METHOD),
        "Base indisponible." => language.text(i18n::OAUTH_ERR_STORE),
        "Client inconnu : recommencez l'ajout du serveur." => {
            language.text(i18n::OAUTH_ERR_UNKNOWN_CLIENT)
        }
        "Adresse de retour non déclarée pour ce client." => {
            language.text(i18n::OAUTH_ERR_REDIRECT_MISMATCH)
        }
        "Session expirée. Recommencez l'ajout du serveur." => {
            language.text(i18n::OAUTH_ERR_SESSION)
        }
        "Session expirée. Reconnectez-vous." => language.text(i18n::OAUTH_ERR_SESSION_AGAIN),
        "Trop de tentatives. Réessayez dans une minute." => {
            language.text(i18n::OAUTH_ERR_ATTEMPTS)
        }
        "Identifiant ou mot de passe incorrect." => language.text(i18n::OAUTH_ERR_CREDENTIALS),
        "Choisissez un autre espace." => language.text(i18n::OAUTH_ERR_SPACE),
        "Choisissez au moins un droit, ou Refuser." => language.text(i18n::OAUTH_ERR_RIGHTS),
        _ => return message.to_string(),
    };
    english.to_string()
}

fn page_error(language: Language, message: &str) -> Response {
    site::localized_public_page(
        language,
        language.text(i18n::OAUTH_TITLE_AUTHORIZE),
        &format!(
            "<h1>{}</h1><p class=\"warn\">{}</p><p class=\"muted\"><a href=\"/account\">{}</a></p>",
            language.text(i18n::OAUTH_ERROR_HEADING),
            escape(&translate(message, language)),
            language.text(i18n::OAUTH_BACK_ACCOUNT),
        ),
    )
}

/// Autorite (hote[:port]) d'une adresse de retour, sans l'analyser davantage.
fn redirect_authority(uri: &str) -> Option<&str> {
    let rest = uri.strip_prefix("https://").or_else(|| uri.strip_prefix("http://"))?;
    let end = rest.find(['/', '?']).unwrap_or(rest.len());
    Some(&rest[..end])
}

/// Loopback address split in (host, port, rest), for the port-free comparison of RFC 8252 section 7.3.
pub(crate) fn loopback_parts(uri: &str) -> Option<(&str, &str, &str)> {
    let rest = uri.strip_prefix("http://")?;
    let end = rest.find(['/', '?']).unwrap_or(rest.len());
    let (authority, tail) = rest.split_at(end);
    // Userinfo and backslashes change the real host: reject them, like `valid_redirect`
    // does at registration, so the classification cannot be fooled by a parsing differential.
    if authority.contains(['@', '\\']) {
        return None;
    }
    let host = if authority.starts_with('[') {
        &authority[..=authority.find(']')?]
    } else {
        authority.split(':').next().unwrap_or("")
    };
    matches!(host, "127.0.0.1" | "localhost" | "[::1]").then(|| (host, &authority[host.len()..], tail))
}

/// A requested return address is the registered one, or, for a loopback address, the registered
/// one with another port (an app that listens on a free port at each sign-in).
fn redirect_matches(registered: &[String], requested: &str) -> bool {
    if registered.iter().any(|known| known == requested) {
        return true;
    }
    let Some((host, _, tail)) = loopback_parts(requested) else { return false };
    registered
        .iter()
        .filter_map(|known| loopback_parts(known))
        .any(|(known_host, _, known_tail)| known_host == host && known_tail == tail)
}

/// Private-use scheme of a native application (RFC 8252 section 7.1): a reversed domain name,
/// so it holds a dot, which keeps `javascript:`, `data:` and the like out.
fn private_scheme(uri: &str) -> Option<&str> {
    let (scheme, rest) = uri.split_once(':')?;
    let ok = scheme.contains('.')
        && scheme.starts_with(|c: char| c.is_ascii_alphabetic())
        && scheme.chars().all(|c| c.is_ascii_alphanumeric() || c == '.' || c == '-')
        && rest.starts_with('/');
    ok.then_some(scheme)
}

/// Adresse de retour acceptee : https avec un nom d'hote, ou http uniquement vers la boucle locale
/// (127.0.0.1, localhost, [::1] exacts). Pas d'identifiants dans l'adresse, pas de fragment.
fn valid_redirect(uri: &str) -> bool {
    if uri.len() > 2000 || uri.contains('#') || uri.chars().any(|c| c.is_whitespace() || c.is_control() || c == '\\') {
        return false;
    }
    if private_scheme(uri).is_some() {
        return true;
    }
    let Some(authority) = redirect_authority(uri) else { return false };
    if authority.is_empty() || authority.contains('@') {
        return false;
    }
    let secure = uri.starts_with("https://");
    let host = if authority.starts_with('[') {
        match authority.find(']') {
            Some(i) => &authority[..=i],
            None => return false,
        }
    } else {
        authority.split(':').next().unwrap_or("")
    };
    let port = &authority[host.len()..];
    let port_ok = port.is_empty()
        || (port.len() > 1 && port.starts_with(':') && port[1..].chars().all(|c| c.is_ascii_digit()));
    if !port_ok || host.is_empty() {
        return false;
    }
    if secure {
        host.chars().all(|c| c.is_ascii_alphanumeric() || c == '.' || c == '-')
    } else {
        matches!(host, "127.0.0.1" | "localhost" | "[::1]")
    }
}

pub async fn register(
    State(app): State<App>,
    body: Result<Json<Value>, JsonRejection>,
) -> Response {
    let Ok(Json(body)) = body else {
        return json_error(
            StatusCode::BAD_REQUEST,
            "invalid_client_metadata",
            "Corps JSON attendu.",
        );
    };
    let redirect_uris: Vec<String> = body
        .get("redirect_uris")
        .and_then(Value::as_array)
        .map(|list| {
            list.iter()
                .filter_map(Value::as_str)
                .map(str::to_string)
                .collect()
        })
        .unwrap_or_default();
    if redirect_uris.is_empty() || redirect_uris.len() > 5 {
        return json_error(
            StatusCode::BAD_REQUEST,
            "invalid_redirect_uri",
            "Un à cinq redirect_uris absolus sont attendus.",
        );
    }
    if let Some(bad) = redirect_uris.iter().find(|uri| !valid_redirect(uri)) {
        return json_error(
            StatusCode::BAD_REQUEST,
            "invalid_redirect_uri",
            &format!("Adresse de retour refusée : {bad}"),
        );
    }
    let name = body
        .get("client_name")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|name| !name.is_empty())
        .unwrap_or("Client MCP")
        .chars()
        .take(80)
        .collect::<String>();
    {
        let store = match app.store.lock() {
            Ok(store) => store,
            Err(_) => return json_error(StatusCode::INTERNAL_SERVER_ERROR, "server_error", "Base indisponible."),
        };
        let _ = store.oauth_purge_unused_clients(arcula_core::now() - 7 * 86400);
        if store.oauth_client_count().unwrap_or(0) >= 300 {
            return json_error(StatusCode::TOO_MANY_REQUESTS, "temporarily_unavailable", "Trop de clients enregistres. Reessayez plus tard.");
        }
    }
    let method = body
        .get("token_endpoint_auth_method")
        .and_then(Value::as_str)
        .unwrap_or("none");
    let confidential = matches!(method, "client_secret_post" | "client_secret_basic");
    let issued = confidential.then(|| format!("ars_{}", uuid::Uuid::new_v4().simple()));
    let issued_hash = issued
        .as_deref()
        .map(arcula_core::store::hash_secret);
    let client_id = {
        let store = match app.store.lock() {
            Ok(store) => store,
            Err(_) => {
                return json_error(
                    StatusCode::INTERNAL_SERVER_ERROR,
                    "server_error",
                    "Base indisponible.",
                )
            }
        };
        match store.oauth_add_client(&name, &redirect_uris, issued_hash.as_deref()) {
            Ok(client_id) => client_id,
            Err(_) => {
                return json_error(
                    StatusCode::INTERNAL_SERVER_ERROR,
                    "server_error",
                    "Enregistrement impossible.",
                )
            }
        }
    };
    let mut response = json!({
        "client_id": client_id,
        "client_id_issued_at": arcula_core::now(),
        "client_name": name,
        "redirect_uris": redirect_uris,
        "grant_types": ["authorization_code", "refresh_token"],
        "response_types": ["code"],
        "token_endpoint_auth_method": if confidential { method } else { "none" }
    });
    if let Some(value) = issued {
        response["client_secret"] = json!(value);
        response["client_secret_expires_at"] = json!(0);
    }
    (StatusCode::CREATED, Json(response)).into_response()
}

/// Where the access goes once allowed, read from the return address the way a browser reads it.
/// The application chooses its own name; it cannot choose what this shows.
#[derive(Debug, PartialEq)]
enum Destination {
    /// An application on the device in use: loopback address or application link.
    Device(String),
    /// A web server: full host name (ASCII form) and the part of it that its owner registered.
    Web { host: String, domain: Option<String>, port: Option<u16> },
}

fn destination(uri: &str) -> Destination {
    if let Some(scheme) = private_scheme(uri) {
        return Destination::Device(format!("{scheme}:"));
    }
    if let Some((host, _, _)) = loopback_parts(uri) {
        return Destination::Device(host.to_string());
    }
    let parsed = url::Url::parse(uri).ok();
    let Some((url, host)) = parsed.as_ref().and_then(|url| Some((url, url.host_str()?))) else {
        return Destination::Web { host: uri.to_string(), domain: None, port: None };
    };
    let domain = matches!(url.host(), Some(url::Host::Domain(_)))
        .then(|| psl::domain_str(host))
        .flatten()
        .filter(|domain| host.ends_with(domain))
        .map(str::to_string);
    Destination::Web { host: host.to_string(), domain, port: url.port() }
}

/// Characters that reorder the text around them have no place in a name shown beside an address.
fn shown_name(name: &str) -> String {
    name.chars()
        .filter(|c| !matches!(c, '\u{061c}' | '\u{200e}' | '\u{200f}' | '\u{202a}'..='\u{202e}' | '\u{2066}'..='\u{2069}'))
        .collect()
}

/// The rights actually granted: only those the application asked for, and only those the person
/// kept ticked. A changed form never grants more than the request.
fn kept_scopes(asked: &[String], ticked: &[&str]) -> Vec<String> {
    let mut kept = Vec::new();
    for scope in SCOPES {
        if asked.iter().any(|wanted| wanted.as_str() == scope) && ticked.contains(&scope) {
            kept.push(scope.to_string());
        }
    }
    kept
}

/// A name that starts with a vowel elides the French "Ce que": "Ce qu'Alba pourra faire".
/// A name that starts with a consonant, a digit or an H keeps the full form: whether an H is
/// silent cannot be told from a name, and a wrong elision reads worse than none.
fn rights_heading(name: &str) -> i18n::Label {
    let vowel = name
        .chars()
        .next()
        .is_some_and(|c| "aàâäeéèêëiîïoôöuùûüœAÀÂÄEÉÈÊËIÎÏOÔÖUÙÛÜŒ".contains(c));
    if vowel {
        i18n::OAUTH_RIGHTS_HEADING_VOWEL
    } else {
        i18n::OAUTH_RIGHTS_HEADING
    }
}

fn destination_card(language: Language, uri: &str, client: &str) -> String {
    let (address, note) = match destination(uri) {
        Destination::Device(detail) => (
            format!("<strong>{}</strong>", language.text(i18n::OAUTH_DEST_DEVICE)),
            format!("<p class=\"muted dest-detail\"><span dir=\"ltr\">{}</span></p>", escape(&detail)),
        ),
        Destination::Web { host, domain, port } => {
            let port = port.map(|port| format!(":{port}")).unwrap_or_default();
            let shown = match domain {
                Some(domain) => format!(
                    "{}<strong>{}</strong>",
                    // Long names wrap at the dots, so the registered domain stays in one piece.
                    escape(&host[..host.len() - domain.len()]).replace('.', ".<wbr>"),
                    escape(&domain)
                ),
                None => format!("<strong>{}</strong>", escape(&host)),
            };
            let warning = if host.split('.').any(|label| label.starts_with("xn--")) {
                format!("<p class=\"warn\">{}</p>", language.text(i18n::OAUTH_DEST_LOOKALIKE))
            } else {
                String::new()
            };
            (format!("<span dir=\"ltr\">{shown}{port}</span>"), warning)
        }
    };
    format!(
        r#"<div class="card dest">
    <p class="muted">{label}</p>
    <p class="dest-address">{address}</p>
    {note}
    <p>{unverified}</p>
    <p>{check}</p>
  </div>"#,
        label = language.text(i18n::OAUTH_DEST_LABEL),
        unverified = language.format(i18n::OAUTH_DEST_UNVERIFIED, &[("client", client)]),
        check = language.text(i18n::OAUTH_DEST_CHECK),
    )
}

struct Request {
    client_id: String,
    client_name: String,
    redirect_uri: String,
    state: String,
    challenge: String,
    scopes: Vec<String>,
}

fn hidden(params: &[(&str, &str)]) -> String {
    params
        .iter()
        .map(|(name, value)| {
            format!(
                "<input type=\"hidden\" name=\"{}\" value=\"{}\">",
                escape(name),
                escape(value)
            )
        })
        .collect()
}

fn parse(params: &HashMap<String, String>) -> Result<Request, String> {
    let client_id = match params.get("client_id").filter(|value| !value.is_empty()) {
        Some(value) => value.clone(),
        None => return Err("Paramètre client_id manquant.".into()),
    };
    if params.get("response_type").map(String::as_str) != Some("code") {
        return Err("response_type=code attendu.".into());
    }
    let redirect_uri = match params.get("redirect_uri").filter(|value| !value.is_empty()) {
        Some(value) => value.clone(),
        None => return Err("Paramètre redirect_uri manquant.".into()),
    };
    let challenge = match params.get("code_challenge").filter(|value| !value.is_empty()) {
        Some(value) => value.clone(),
        None => {
            return Err("code_challenge manquant : PKCE (S256) est obligatoire.".into());
        }
    };
    match params.get("code_challenge_method").map(String::as_str) {
        Some("S256") | None => {}
        Some(_) => return Err("Seule la méthode PKCE S256 est acceptée.".into()),
    }
    // Unknown scopes an application may send (its own names) are ignored: the
    // grant falls back to the full set, and the consent screen lets the person
    // narrow it.
    let requested = params
        .get("scope")
        .map(|raw| clean_scopes(raw))
        .unwrap_or_default();
    // `health` is a grant of its own, given only when asked alone: many assistants ask for every
    // advertised scope, and must then get the usual rights, not the health sender ones.
    let health = requested.is_empty()
        && params
            .get("scope")
            .is_some_and(|raw| raw.split_whitespace().any(|scope| scope == HEALTH_SCOPE));
    let scopes = if health {
        vec![HEALTH_SCOPE.to_string()]
    } else if requested.is_empty() {
        SCOPES.iter().map(|scope| scope.to_string()).collect()
    } else {
        requested
    };
    Ok(Request {
        client_name: String::new(),
        state: params.get("state").cloned().unwrap_or_default(),
        client_id,
        redirect_uri,
        challenge,
        scopes,
    })
}

fn authorize_request(app: &App, params: &HashMap<String, String>) -> Result<Request, String> {
    let mut request = parse(params)?;
    let client = {
        let store = app
            .store
            .lock()
            .map_err(|_| "Base indisponible.".to_string())?;
        store
            .oauth_client(&request.client_id)
            .map_err(|_| "Base indisponible.".to_string())?
    };
    let Some(client) = client else {
        return Err("Client inconnu : recommencez l'ajout du serveur.".into());
    };
    if !redirect_matches(&client.redirect_uris, &request.redirect_uri) {
        return Err("Adresse de retour non déclarée pour ce client.".into());
    }
    request.client_name = shown_name(&client.name);
    Ok(request)
}

fn hidden_request(request: &Request) -> String {
    hidden(&[
        ("response_type", "code"),
        ("client_id", &request.client_id),
        ("redirect_uri", &request.redirect_uri),
        ("code_challenge", &request.challenge),
        ("code_challenge_method", "S256"),
        ("state", &request.state),
        ("scope", &request.scopes.join(" ")),
    ])
}

/// Adresse a rouvrir apres la connexion Loculus : la meme demande d'autorisation.
fn authorize_next(request: &Request) -> String {
    let enc = |v: &str| -> String {
        v.bytes()
            .map(|b| if b.is_ascii_alphanumeric() || b"-._~".contains(&b) { (b as char).to_string() } else { format!("%{b:02X}") })
            .collect()
    };
    format!(
        "/authorize?response_type=code&client_id={}&redirect_uri={}&code_challenge={}&code_challenge_method=S256&state={}&scope={}",
        enc(&request.client_id),
        enc(&request.redirect_uri),
        enc(&request.challenge),
        enc(&request.state),
        enc(&request.scopes.join(" "))
    )
}

fn login_page(language: Language, request: &Request, message: &str, csrf: &str) -> Response {
    let error = if message.is_empty() {
        String::new()
    } else {
        format!("<p class=\"warn\"><strong>{}</strong></p>", escape(&translate(message, language)))
    };
    let body = format!(
        r#"<h1>{heading}</h1>
<p class="muted">{asks}</p>
{error}
{loculus}
<form method="post" action="/authorize">
  {hidden}
  <input type="hidden" name="_csrf" value="{csrf}">
  <div class="card">
    <label for="account">{account}</label>
    <input type="text" id="account" name="account" required autocomplete="username" autocapitalize="none" spellcheck="false">
    <label for="password">{password}</label>
    <input type="password" id="password" name="password" required autocomplete="current-password">
    <label for="code">{code}</label>
    <input type="text" id="code" name="code" inputmode="numeric" autocomplete="one-time-code">
    <button type="submit">{submit}</button>
  </div>
</form>"#,
        heading = language.text(i18n::OAUTH_LOGIN_HEADING),
        asks = language.format(i18n::OAUTH_LOGIN_ASKS, &[("client", &escape(&request.client_name))]),
        hidden = hidden_request(request),
        error = error,
        csrf = csrf,
        loculus = crate::loculus::button_html_in_language(&authorize_next(request), language),
        account = language.text(i18n::OAUTH_LOGIN_ACCOUNT),
        password = language.text(i18n::OAUTH_LOGIN_PASSWORD),
        code = language.text(i18n::OAUTH_LOGIN_2FA),
        submit = language.text(i18n::OAUTH_LOGIN_SUBMIT),
    );
    site::localized_public_page(language, language.text(i18n::OAUTH_TITLE_LOGIN), &body)
}

/// Live spaces of an account, for the choice of a health destination.
fn live_spaces(app: &App, account: &str) -> Vec<String> {
    let Some(store) = app.memory(account) else { return Vec::new() };
    let Ok(state) = store.state() else { return Vec::new() };
    let mut names: Vec<String> = state
        .spaces
        .keys()
        .filter(|(owner, space)| owner == account && !state.is_retired(account, space))
        .map(|(_, space)| space.clone())
        .collect();
    names.sort_unstable();
    names
}

/// Checks the chosen destination and creates the default one when it does not exist yet.
fn health_space(app: &App, account: &str, space: &str) -> bool {
    let Some(mut store) = app.memory(account) else { return false };
    let Ok(state) = store.state() else { return false };
    let key = (account.to_string(), space.to_string());
    if state.is_retired(account, space) {
        return false;
    }
    if state.spaces.contains_key(&key) {
        return !space.contains([',', ':', ' ']);
    }
    space == HEALTH_SCOPE
        && store
            .append(account, space, EventKind::SpaceCreated, "oauth", json!({}))
            .is_ok()
}

fn health_choice(app: &App, account: &str, language: Language) -> String {
    let mut names = live_spaces(app, account);
    if !names.iter().any(|name| name == HEALTH_SCOPE) {
        names.insert(0, HEALTH_SCOPE.to_string());
    }
    let options: String = names
        .iter()
        .filter(|name| !name.contains([',', ':', ' ']))
        .map(|name| {
            let selected = if name == HEALTH_SCOPE { "selected" } else { "" };
            format!(r#"<option value="{0}" {selected}>{0}</option>"#, escape(name))
        })
        .collect();
    format!(
        r#"<h2>{}</h2>
<p>{}</p>
<p><label for="space">{}</label> <select id="space" name="space">{options}</select></p>"#,
        language.text(i18n::OAUTH_HEALTH_HEADING),
        language.text(i18n::OAUTH_HEALTH_TEXT),
        language.text(i18n::OAUTH_HEALTH_SPACE),
    )
}

fn consent_page(
    app: &App,
    account: &str,
    request: &Request,
    message: &str,
    kept: &[String],
    csrf: &str,
    language: Language,
) -> Response {
    let health = request.scopes == [HEALTH_SCOPE];
    let client = escape(&request.client_name);
    let mut boxes = String::new();
    for (scope, label) in [
        ("read", i18n::OAUTH_SCOPE_READ),
        ("write", i18n::OAUTH_SCOPE_WRITE),
        ("deposit", i18n::OAUTH_SCOPE_DEPOSIT),
    ] {
        // Only the rights the application asked for are shown: a card that listed the others
        // would promise what the access does not give. The person unticks what they refuse.
        if !request.scopes.iter().any(|asked| asked == scope) {
            continue;
        }
        let checked = if kept.iter().any(|kept| kept == scope) { "checked" } else { "" };
        boxes.push_str(&format!(
            r#"<p><label style="font-weight:400"><input type="checkbox" name="scope_{scope}" value="yes" {checked}> {}</label></p>"#,
            language.text(label)
        ));
    }
    let rights = if health {
        health_choice(app, account, language)
    } else {
        // Read and write have no space limit: say so where the boxes are ticked.
        let whole = if request.scopes.iter().any(|scope| scope == "read" || scope == "write") {
            format!("<p>{}</p>\n    ", language.text(i18n::OAUTH_RIGHTS_WHOLE))
        } else {
            String::new()
        };
        format!(
            "<h2>{}</h2>\n    {whole}{boxes}",
            language.format(rights_heading(&request.client_name), &[("client", &client)])
        )
    };
    let error = if message.is_empty() {
        String::new()
    } else {
        format!("<p class=\"warn\"><strong>{}</strong></p>", escape(&translate(message, language)))
    };
    // The person is named by their address when known, never by an internal identifier.
    let who = app
        .store
        .lock()
        .ok()
        .and_then(|store| store.account_email(account).ok().flatten())
        .filter(|email| !email.trim().is_empty())
        // A no-break space keeps the address on the line of the words it belongs to.
        .map(|email| format!("\u{a0}(<strong>{}</strong>)", escape(&email)))
        .unwrap_or_default();
    // The single sign-on sentence is true only where the Loculus connection is
    // really configured; a personal install says only what it offers.
    let pitch = if crate::loculus::enabled() {
        format!(
            "<p class=\"muted\">{} {}</p>",
            language.text(i18n::OAUTH_LOCULUS_PITCH),
            language.text(i18n::OAUTH_SCRIBE_PITCH),
        )
    } else {
        format!("<p class=\"muted\">{}</p>", language.text(i18n::OAUTH_SCRIBE_PITCH))
    };
    let body = format!(
        r#"<h1>{heading}</h1>
<p>{asks}</p>
  {destination}
{pitch}
{error}
<form method="post" action="/authorize/consent">
  {hidden}
  <input type="hidden" name="_csrf" value="{csrf}">
  <div class="card">
    {rights}
  </div>
  <p><button type="submit" name="decision" value="allow">{allow}</button>
  <button type="submit" class="secondary" name="decision" value="deny" formnovalidate>{deny}</button></p>
</form>
<p class="muted">{revoke}</p>"#,
        heading = language.text(i18n::OAUTH_CONSENT_HEADING),
        asks = language.format(i18n::OAUTH_CONSENT_ASKS, &[
            ("client", &client),
            ("who", &who),
        ]),
        destination = destination_card(language, &request.redirect_uri, &client),
        pitch = pitch,
        hidden = hidden_request(request),
        rights = rights,
        error = error,
        csrf = escape(csrf),
        allow = language.text(i18n::OAUTH_ALLOW),
        deny = language.text(i18n::OAUTH_DENY),
        revoke = language.text(i18n::OAUTH_REVOKE_HINT),
    );
    site::localized_public_page(language, language.text(i18n::OAUTH_TITLE_AUTHORIZE), &body)
}

pub async fn authorize(
    State(app): State<App>,
    headers: HeaderMap,
    Query(params): Query<HashMap<String, String>>,
) -> Response {
    let language = Language::negotiate(&headers);
    let request = match authorize_request(&app, &params) {
        Ok(request) => request,
        Err(message) => return page_error(language, &message),
    };
    match current_account(&app, &headers) {
        Some(account) => consent_page(&app, &account, &request, "", &request.scopes, &csrf_token(&headers), language),
        // Single sign-on: without a session the request goes straight to Loculus and comes back to this
        // same request (`next`). The local password form stays reachable only on purpose (`idp=password`)
        // or when Loculus is not configured on this instance.
        None if crate::loculus::enabled() && params.get("idp").map(String::as_str) != Some("password") => {
            axum::response::Redirect::to(&format!(
                "/auth/loculus/start?next={}&app={}",
                url_encode(&authorize_next(&request)),
                url_encode(&request.client_name)
            ))
            .into_response()
        }
        None => {
            let known = csrf_token(&headers);
            if !known.is_empty() {
                return login_page(language, &request, "", &known);
            }
            let csrf = uuid::Uuid::new_v4().simple().to_string();
            site::attach_csrf(&app, login_page(language, &request, "", &csrf), &csrf)
        }
    }
}

/// Sign-in form of the consent screen: the web session is opened only after
/// the password (and the second factor when enabled) has been checked.
pub async fn authorize_submit(
    State(app): State<App>,
    headers: HeaderMap,
    Form(form): Form<HashMap<String, String>>,
) -> Response {
    let language = Language::negotiate(&headers);
    let request = match authorize_request(&app, &form) {
        Ok(request) => request,
        Err(message) => return page_error(language, &message),
    };
    if let Some(account) = current_account(&app, &headers) {
        return consent_page(&app, &account, &request, "", &request.scopes, &csrf_token(&headers), language);
    }
    if !csrf_ok(&headers, form.get("_csrf").map(String::as_str).unwrap_or("")) {
        return (StatusCode::FORBIDDEN, page_error(language, "Session expirée. Recommencez l'ajout du serveur."))
            .into_response();
    }
    let account = form
        .get("account")
        .map(|value| value.trim().to_lowercase())
        .unwrap_or_default();
    let password = form.get("password").cloned().unwrap_or_default();
    let code = form.get("code").cloned().unwrap_or_default();
    if site::too_many_attempts(&app, &account) {
        return login_page(language, &request, "Trop de tentatives. Réessayez dans une minute.", &csrf_token(&headers));
    }
    // Reading the credentials and the slow password check happen outside the write lock.
    let verified: bool = {
        let (hash, totp) = {
            let store = app.store.read();
            (store.password_hash(&account).ok().flatten(), store.totp_state(&account).unwrap_or((None, false)))
        };
        match hash {
            Some(hash) if site::verify_password(&password, &hash) => {
                let (totp_secret, confirmed) = totp;
                !(confirmed
                    && !totp_secret
                        .as_deref()
                        .map(|value| site::verify_totp(value, &code))
                        .unwrap_or(false))
            }
            _ => false,
        }
    };
    let result: Option<(String, String)> = if verified {
        let store = match app.store.lock() {
            Ok(store) => store,
            Err(_) => return site::unavailable(),
        };
        store.create_session(&account, 60 * 60 * 24 * 30).ok().map(|token| (account.clone(), token))
    } else {
        None
    };
    let Some((account, token)) = result else {
        site::record_failure(&app, &account);
        return login_page(language, &request, "Identifiant ou mot de passe incorrect.", &csrf_token(&headers));
    };
    site::clear_failures(&app, &account);
    let csrf = uuid::Uuid::new_v4().simple().to_string();
    let response = consent_page(&app, &account, &request, "", &request.scopes, &csrf, language);
    site::attach_session_with_csrf(&app, response, &token, &csrf)
}

pub async fn consent(
    State(app): State<App>,
    headers: HeaderMap,
    Form(form): Form<HashMap<String, String>>,
) -> Response {
    let language = Language::negotiate(&headers);
    let request = match authorize_request(&app, &form) {
        Ok(request) => request,
        Err(message) => return page_error(language, &message),
    };
    if !csrf_ok(&headers, form.get("_csrf").map(String::as_str).unwrap_or("")) {
        return (StatusCode::FORBIDDEN, page_error(language, "Session expirée. Recommencez l'ajout du serveur."))
            .into_response();
    }
    let Some(account) = current_account(&app, &headers) else {
        return login_page(language, &request, "Session expirée. Reconnectez-vous.", &csrf_token(&headers));
    };
    let mut redirect = request.redirect_uri.clone();
    let separator = if redirect.contains('?') { '&' } else { '?' };
    if form.get("decision").map(String::as_str) == Some("deny") {
        redirect.push_str(&format!("{separator}error=access_denied"));
        if !request.state.is_empty() {
            redirect.push_str(&format!(
                "&state={}",
                url_encode(&request.state)
            ));
        }
        return back_to_client(&redirect, &request.client_name, false, language);
    }
    let ticked: Vec<&str> = SCOPES
        .iter()
        .copied()
        .filter(|scope| form.get(&format!("scope_{scope}")).is_some())
        .collect();
    let scopes = kept_scopes(&request.scopes, &ticked);
    let scopes = if request.scopes == [HEALTH_SCOPE] {
        let space = form.get("space").map(String::as_str).unwrap_or(HEALTH_SCOPE);
        if !health_space(&app, &account, space) {
            return consent_page(&app, &account, &request, "Choisissez un autre espace.", &scopes, &csrf_token(&headers), language);
        }
        format!("{HEALTH_SCOPE}:{space}")
    } else if scopes.is_empty() {
        return consent_page(&app, &account, &request, "Choisissez au moins un droit, ou Refuser.", &scopes, &csrf_token(&headers), language);
    } else {
        scopes.join(" ")
    };
    let code = {
        let store = match app.store.lock() {
            Ok(store) => store,
            Err(_) => return site::unavailable(),
        };
        match store.oauth_create_code(
            &request.client_id,
            &account,
            &request.redirect_uri,
            &scopes,
            &request.challenge,
            CODE_TTL,
        ) {
            Ok(code) => code,
            Err(_) => return site::unavailable(),
        }
    };
    redirect.push_str(&format!("{separator}code={}", url_encode(&code)));
    if !request.state.is_empty() {
        redirect.push_str(&format!("&state={}", url_encode(&request.state)));
    }
    back_to_client(&redirect, &request.client_name, true, language)
}

/// Sends the browser back to the client after the consent form. A plain HTTP
/// redirect would follow the form submission and be blocked by the
/// `form-action 'self'` policy when the client listens on another origin
/// (loopback callback of a desktop or server MCP client), so the return goes
/// through a page that navigates on its own.
fn back_to_client(target: &str, client: &str, accepted: bool, language: Language) -> Response {
    let url = escape(target);
    let name = escape(client);
    let (title, message) = if accepted {
        (
            language.format(i18n::OAUTH_BACK_DONE, &[("name", &name)]),
            language.format(i18n::OAUTH_BACK_ALLOWED, &[("name", &name)]),
        )
    } else {
        (
            language.text(i18n::OAUTH_BACK_REFUSED_TITLE).to_string(),
            language.format(i18n::OAUTH_BACK_REFUSED, &[("name", &name)]),
        )
    };
    let body = format!(
        "<meta http-equiv=\"refresh\" content=\"0;url={url}\">\n<h1>{title}</h1>\n<p>{message}</p>\n\
         <p>{} <a class=\"button\" href=\"{url}\">{}</a>.</p>",
        language.text(i18n::OAUTH_BACK_MANUAL_IF),
        language.format(i18n::OAUTH_BACK_MANUAL, &[("name", &name)]),
    );
    let mut response = (
        [(axum::http::header::CACHE_CONTROL, "no-store")],
        crate::site::localized_public_page(
            language,
            language.text(i18n::OAUTH_TITLE_BACK),
            &body,
        ),
    )
        .into_response();
    // Kept for non-browser clients and tests; browsers ignore it on a 200.
    if let Ok(value) = axum::http::HeaderValue::from_str(target) {
        response.headers_mut().insert(axum::http::header::LOCATION, value);
    }
    response
}

fn url_encode(value: &str) -> String {
    let mut out = String::new();
    for byte in value.bytes() {
        match byte {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' => {
                out.push(byte as char)
            }
            _ => out.push_str(&format!("%{byte:02X}")),
        }
    }
    out
}

fn base64url(bytes: &[u8]) -> String {
    base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(bytes)
}

fn pkce_matches(verifier: &str, challenge: &str) -> bool {
    if verifier.len() < 43 || verifier.len() > 128 {
        return false;
    }
    let digest = Sha256::digest(verifier.as_bytes());
    base64url(&digest) == challenge
}

fn issue_pair(
    app: &App,
    client_id: &str,
    account: &str,
    scopes: &str,
) -> Result<Value, Response> {
    let store = app
        .store
        .lock()
        .map_err(|_| json_error(StatusCode::INTERNAL_SERVER_ERROR, "server_error", "Base indisponible."))?;
    let access = store
        .oauth_issue_token(client_id, account, scopes, "access", ACCESS_TTL)
        .map_err(|_| json_error(StatusCode::INTERNAL_SERVER_ERROR, "server_error", "Jeton impossible."))?;
    let refresh = store
        .oauth_issue_token(client_id, account, scopes, "refresh", REFRESH_TTL)
        .map_err(|_| json_error(StatusCode::INTERNAL_SERVER_ERROR, "server_error", "Jeton impossible."))?;
    Ok(pair_reply(&access, &refresh, scopes))
}

fn pair_reply(access: &str, refresh: &str, scopes: &str) -> Value {
    let mut reply = json!({
        "access_token": access,
        "token_type": "Bearer",
        "expires_in": ACCESS_TTL,
        "refresh_token": refresh,
        "scope": scopes
    });
    if let Some(space) = scopes.strip_prefix("health:") {
        reply["space"] = json!(space);
    }
    reply
}

fn token_unavailable() -> Response {
    json_error(StatusCode::SERVICE_UNAVAILABLE, "temporarily_unavailable", "Base indisponible, réessayer.")
}

/// Token revocation (RFC 7009): the client gives one of its tokens and its whole grant ends.
/// The answer is the same whether the token was known or not.
pub async fn revoke(
    State(app): State<App>,
    headers: HeaderMap,
    Form(form): Form<HashMap<String, String>>,
) -> Response {
    let (client_id, _) = client_credentials(&headers, &form);
    let token = form.get("token").map(String::as_str).unwrap_or("");
    let Ok(store) = app.store.lock() else { return site::unavailable() };
    match store.oauth_revoke_token(&client_id, token) {
        Ok(_) => StatusCode::OK.into_response(),
        Err(_) => site::unavailable(),
    }
}

/// Client credentials from the form or from HTTP Basic.
fn client_credentials(headers: &HeaderMap, form: &HashMap<String, String>) -> (String, String) {
    let mut client_id = form.get("client_id").cloned().unwrap_or_default();
    let mut client_password = form.get("client_secret").cloned().unwrap_or_default();
    if let Some(value) = headers
        .get(header::AUTHORIZATION)
        .and_then(|value| value.to_str().ok())
    {
        if let Some(encoded) = value.strip_prefix("Basic ") {
            if let Ok(decoded) = base64::engine::general_purpose::STANDARD.decode(encoded.trim()) {
                if let Ok(text) = String::from_utf8(decoded) {
                    if let Some((id, pass)) = text.split_once(':') {
                        if client_id.is_empty() {
                            client_id = percent_decode(id);
                        }
                        if client_password.is_empty() {
                            client_password = percent_decode(pass);
                        }
                    }
                }
            }
        }
    }
    (client_id, client_password)
}

fn percent_decode(value: &str) -> String {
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
        if bytes[index] == b'+' {
            out.push(b' ');
        } else {
            out.push(bytes[index]);
        }
        index += 1;
    }
    String::from_utf8_lossy(&out).to_string()
}

/// Point d'echange des jetons, avec un journal (jamais de code, verifier, secret ni jeton).
pub async fn token(
    State(app): State<App>,
    headers: HeaderMap,
    Form(form): Form<HashMap<String, String>>,
) -> Response {
    let grant = form.get("grant_type").cloned().unwrap_or_default();
    let (client, _) = client_credentials(&headers, &form);
    let response = token_inner(State(app), headers, Form(form)).await;
    eprintln!("oauth: /token grant={grant} client={client} -> {}", response.status().as_u16());
    response
}

async fn token_inner(
    State(app): State<App>,
    headers: HeaderMap,
    Form(form): Form<HashMap<String, String>>,
) -> Response {
    let grant = form.get("grant_type").cloned().unwrap_or_default();
    let (client_id, client_password) = client_credentials(&headers, &form);
    if client_id.is_empty() {
        return json_error(
            StatusCode::UNAUTHORIZED,
            "invalid_client",
            "client_id manquant.",
        );
    }
    let (known, secret_ok) = {
        let store = match app.store.lock() {
            Ok(store) => store,
            Err(_) => {
                return json_error(
                    StatusCode::INTERNAL_SERVER_ERROR,
                    "server_error",
                    "Base indisponible.",
                )
            }
        };
        // A database error says nothing about the client: it must not read as a refusal.
        match store.oauth_client(&client_id) {
            Ok(Some(client)) => match store.oauth_client_secret_ok(&client_id, &client_password) {
                Ok(ok) => (Some(client), ok),
                Err(_) => return token_unavailable(),
            },
            Ok(None) => (None, false),
            Err(_) => return token_unavailable(),
        }
    };
    if known.is_none() {
        return json_error(
            StatusCode::UNAUTHORIZED,
            "invalid_client",
            "Client inconnu.",
        );
    }
    if !secret_ok {
        return json_error(
            StatusCode::UNAUTHORIZED,
            "invalid_client",
            "Secret de client incorrect.",
        );
    }

    match grant.as_str() {
        "authorization_code" => {
            let Some(code) = form.get("code").filter(|value| !value.is_empty()) else {
                return json_error(
                    StatusCode::BAD_REQUEST,
                    "invalid_request",
                    "code manquant.",
                );
            };
            let taken = {
                let store = match app.store.lock() {
                    Ok(store) => store,
                    Err(_) => {
                        return json_error(
                            StatusCode::INTERNAL_SERVER_ERROR,
                            "server_error",
                            "Base indisponible.",
                        )
                    }
                };
                store.oauth_take_code(code).ok().flatten()
            };
            let Some(code) = taken else {
                return json_error(
                    StatusCode::BAD_REQUEST,
                    "invalid_grant",
                    "Code inconnu, déjà utilisé ou expiré.",
                );
            };
            if code.client_id != client_id {
                return json_error(
                    StatusCode::BAD_REQUEST,
                    "invalid_grant",
                    "Ce code appartient à un autre client.",
                );
            }
            let redirect_uri = form.get("redirect_uri").cloned().unwrap_or_default();
            if redirect_uri != code.redirect_uri {
                return json_error(
                    StatusCode::BAD_REQUEST,
                    "invalid_grant",
                    "redirect_uri différent de celui de la demande.",
                );
            }
            let Some(verifier) = form.get("code_verifier").filter(|value| !value.is_empty()) else {
                return json_error(
                    StatusCode::BAD_REQUEST,
                    "invalid_request",
                    "code_verifier manquant (PKCE).",
                );
            };
            if !pkce_matches(verifier, &code.challenge) {
                return json_error(
                    StatusCode::BAD_REQUEST,
                    "invalid_grant",
                    "Vérification PKCE échouée.",
                );
            }
            match issue_pair(&app, &client_id, &code.account, &code.scopes) {
                Ok(value) => Json(value).into_response(),
                Err(response) => response,
            }
        }
        "refresh_token" => {
            let Some(token) = form.get("refresh_token").filter(|value| !value.is_empty()) else {
                return json_error(
                    StatusCode::BAD_REQUEST,
                    "invalid_request",
                    "refresh_token manquant.",
                );
            };
            let Ok(store) = app.store.lock() else { return token_unavailable() };
            match store.oauth_rotate_refresh(token, &client_id, ACCESS_TTL, REFRESH_TTL) {
                Ok(Some(pair)) => Json(pair_reply(&pair.access, &pair.refresh, &pair.scopes)).into_response(),
                Ok(None) => json_error(
                    StatusCode::BAD_REQUEST,
                    "invalid_grant",
                    "Jeton de rafraîchissement inconnu ou expiré.",
                ),
                // Nothing was consumed: the client may send the same token again. An `invalid_grant`
                // here would make it drop a valid connection.
                Err(_) => token_unavailable(),
            }
        }
        other => json_error(
            StatusCode::BAD_REQUEST,
            "unsupported_grant_type",
            &format!("grant_type non pris en charge : {other}"),
        ),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn web(host: &str, domain: &str) -> Destination {
        Destination::Web { host: host.into(), domain: Some(domain.into()), port: None }
    }

    #[test]
    fn the_destination_is_the_host_a_browser_would_reach() {
        for (uri, host, domain) in [
            ("https://claude.ai/api/mcp/auth_callback", "claude.ai", "claude.ai"),
            ("https://chatgpt.com/connector/oauth/x", "chatgpt.com", "chatgpt.com"),
            ("https://callback.mistral.ai/v1/oauth", "callback.mistral.ai", "mistral.ai"),
            ("https://claude.ai.login.account.example.co.uk/cb", "claude.ai.login.account.example.co.uk", "example.co.uk"),
            ("https://cl\u{0430}ude.ai/cb", "xn--clude-5ve.ai", "xn--clude-5ve.ai"),
            ("https://CLAUDE.AI:443/cb", "claude.ai", "claude.ai"),
            ("https://other.example/claude.ai?next=https://claude.ai", "other.example", "other.example"),
        ] {
            assert_eq!(destination(uri), web(host, domain), "{uri}");
        }
        // A name placed before "@" is not the host.
        assert_eq!(
            destination("https://claude.ai@[2001:db8::1]/cb"),
            Destination::Web { host: "[2001:db8::1]".into(), domain: None, port: None }
        );
        for (uri, detail) in [
            ("http://127.0.0.1:28417/mcp-auth", "127.0.0.1"),
            ("http://localhost:3000/cb", "localhost"),
            ("http://[::1]/cb", "[::1]"),
            ("org.example.health:/oauth", "org.example.health:"),
        ] {
            assert_eq!(destination(uri), Destination::Device(detail.into()), "{uri}");
        }
    }

    #[test]
    fn a_form_cannot_grant_more_than_the_application_asked_for() {
        let asked = vec!["deposit".to_string()];
        assert_eq!(
            kept_scopes(&asked, &["read", "write", "deposit"]),
            vec!["deposit".to_string()]
        );
        assert!(kept_scopes(&asked, &["read", "write"]).is_empty());
        let asked = vec!["read".to_string(), "write".to_string()];
        assert_eq!(kept_scopes(&asked, &["read"]), vec!["read".to_string()]);
        assert_eq!(kept_scopes(&asked, &[]), Vec::<String>::new());
    }

    #[test]
    fn the_rights_heading_elides_before_a_vowel() {
        let heading = |name: &str| {
            Language::French.format(rights_heading(name), &[("client", name)])
        };
        assert_eq!(heading("Alba"), "Ce qu'Alba pourra faire");
        assert_eq!(heading("App Santé"), "Ce qu'App Santé pourra faire");
        assert_eq!(heading("Écho"), "Ce qu'Écho pourra faire");
        assert_eq!(heading("Claude"), "Ce que Claude pourra faire");
        assert_eq!(heading("2FActeurs"), "Ce que 2FActeurs pourra faire");
        assert_eq!(heading("Horizon"), "Ce que Horizon pourra faire");
        assert_eq!(
            Language::English.format(rights_heading("Alba"), &[("client", "Alba")]),
            "What Alba will be able to do"
        );
    }

    #[test]
    fn the_destination_card_names_the_address_and_keeps_markup_and_direction_out() {
        let card = destination_card(Language::French, "https://claude.ai.example.com:8443/cb", "Claude");
        assert!(card.contains("claude.<wbr>ai.<wbr><strong>example.com</strong>:8443"), "{card}");
        assert!(!card.contains("class=\"warn\""), "{card}");
        let card = destination_card(Language::French, "https://xn--clude-5ve.ai/cb", "Claude");
        assert!(card.contains("class=\"warn\""), "{card}");
        assert_eq!(shown_name("a\u{202e}b\u{2066}c"), "abc");
    }

    #[test]
    fn loopback_parts_rejects_userinfo_and_lookalike_hosts() {
        for bad in [
            "http://127.0.0.1:80@evil/cb",
            "http://[::1]@evil/cb",
            "http://127.0.0.1.evil/cb",
            "http://localhost\\@evil/cb",
            "http://localhost:80\\evil/cb",
            "http://127.0.0.1:80\\evil/cb",
            "http://[::1]:80\\evil/cb",
        ] {
            assert!(loopback_parts(bad).is_none(), "{bad}");
        }
        for good in [
            "http://127.0.0.1:8080/cb",
            "http://localhost/cb",
            "http://[::1]:9/cb",
        ] {
            assert!(loopback_parts(good).is_some(), "{good}");
        }
    }

    #[test]
    fn redirect_matches_rejects_userinfo_and_backslash() {
        let registered = vec![
            "http://127.0.0.1:8080/cb".to_string(),
            "http://[::1]:8080/cb".to_string(),
        ];
        for bad in [
            "http://127.0.0.1:80@evil/cb",
            "http://127.0.0.1:80\\evil/cb",
            "http://[::1]:80@evil/cb",
            "http://[::1]:80\\evil/cb",
        ] {
            assert!(!redirect_matches(&registered, bad), "{bad}");
        }
        assert!(redirect_matches(&registered, "http://127.0.0.1:9090/cb"));
        assert!(redirect_matches(&registered, "http://[::1]:9090/cb"));
    }

    #[test]
    fn redirect_uris_are_parsed_not_prefix_matched() {
        for good in [
            "https://claude.ai/api/mcp/auth_callback",
            "https://app.example.com/cb?x=1",
            "http://127.0.0.1:28417/mcp-auth",
            "http://localhost/cb",
            "http://localhost:8080/cb",
            "http://[::1]:9/cb",
        ] {
            assert!(valid_redirect(good), "{good}");
        }
        for bad in [
            "http://localhostevil.com/cb",
            "http://127.0.0.1.evil.com/cb",
            "http://127.0.0.1%40evil.example/cb",
            "http://127.0.0.1:80@evil/cb",
            "http://evil.com/cb",
            "https://name:pw@evil/cb",
            "https:///cb",
            "https://evil.com/cb#frag",
            "https://evil.com/c b",
            "https://evil.com\\@x/cb",
            "javascript:alert(1)",
            "http://localhost:abc/cb",
            "ftp://localhost/cb",
            "",
        ] {
            assert!(!valid_redirect(bad), "{bad}");
        }
    }

    #[test]
    fn percent_decode_never_panics_on_multibyte_input() {
        assert_eq!(percent_decode("a%41+b"), "aA b");
        let _ = percent_decode("%é");
        let _ = percent_decode("%é9");
        let _ = percent_decode("é%");
        let _ = percent_decode("%a");
    }
}
