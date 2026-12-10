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

use crate::site::{self, csrf_ok, csrf_token, current_account, escape, external_base};
use crate::App;

const ACCESS_TTL: i64 = 3600;
const REFRESH_TTL: i64 = 60 * 60 * 24 * 30;
const CODE_TTL: i64 = 300;

/// Rights the consent screen can grant.
pub const SCOPES: [&str; 3] = ["read", "write", "deposit"];

/// Scopes announced in the metadata: the three memory rights, and `health`, which grants nothing
/// but the deposit of wellbeing records in ONE space chosen on the consent screen (the token then
/// carries `health:<space>`).
const ADVERTISED: [&str; 4] = ["read", "write", "deposit", "health"];

fn known_scope(name: &str) -> bool {
    SCOPES.contains(&name)
        || name == "health"
        || name
            .strip_prefix("health:")
            .is_some_and(|space| !space.is_empty() && space.len() <= 80 && !space.chars().any(char::is_control))
}

fn is_health(scope: &str) -> bool {
    scope == "health" || scope.starts_with("health:")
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
    let base = external_base(app, headers);
    format!(
        "Bearer realm=\"arcula\", resource_metadata=\"{base}/.well-known/oauth-protected-resource\""
    )
}

pub async fn protected_resource(State(app): State<App>, headers: HeaderMap) -> Json<Value> {
    let base = external_base(&app, &headers);
    Json(json!({
        "resource": format!("{base}/mcp"),
        "authorization_servers": [base],
        "scopes_supported": ADVERTISED,
        "bearer_methods_supported": ["header"],
        "resource_name": "Arcula",
        "resource_documentation": format!("{base}/aide")
    }))
}

pub async fn authorization_server(State(app): State<App>, headers: HeaderMap) -> Json<Value> {
    let base = external_base(&app, &headers);
    Json(json!({
        "issuer": base,
        "authorization_endpoint": format!("{base}/authorize"),
        "token_endpoint": format!("{base}/token"),
        "registration_endpoint": format!("{base}/register"),
        "scopes_supported": ADVERTISED,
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

fn page_error(message: &str) -> Response {
    site::page_public(
        "Autorisation",
        &format!(
            "<h1>Autorisation impossible</h1><p class=\"warn\">{}</p><p class=\"muted\"><a href=\"/account\">Retour au compte</a></p>",
            escape(message)
        ),
    )
    .into_response()
}

/// Autorite (hote[:port]) d'une adresse de retour, sans l'analyser davantage.
fn redirect_authority(uri: &str) -> Option<&str> {
    let rest = uri.strip_prefix("https://").or_else(|| uri.strip_prefix("http://"))?;
    let end = rest.find(['/', '?']).unwrap_or(rest.len());
    Some(&rest[..end])
}

/// Adresse de retour d'une application native (RFC 8252 §7.1) : un schema propre, ecrit comme un
/// nom de domaine inverse (au moins un point : `com.exemple.app:/oauth`), suivi d'un chemin.
/// Jamais un schema du navigateur ni un schema sans point (`javascript:`, `data:`, `file:`).
fn private_use_scheme(uri: &str) -> bool {
    if uri.len() > 2000 || uri.chars().any(|c| c.is_whitespace() || c.is_control() || c == '\\' || c == '#') {
        return false;
    }
    let Some((scheme, rest)) = uri.split_once(':') else { return false };
    let well_formed = scheme.len() >= 3
        && scheme.contains('.')
        && !scheme.starts_with('.')
        && !scheme.ends_with('.')
        && scheme.starts_with(|c: char| c.is_ascii_lowercase())
        && scheme.chars().all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || matches!(c, '.' | '-' | '+'));
    if !well_formed {
        return false;
    }
    // One slash (`:/oauth`) or the usual two (`://callback`), with something after.
    let path = rest.strip_prefix("//").or_else(|| rest.strip_prefix('/'));
    path.is_some_and(|path| !path.is_empty() && !path.starts_with('/') && !path.contains('@'))
}

/// Loopback address split in (host, port, rest), for the port-free comparison of RFC 8252 §7.3.
fn loopback_parts(uri: &str) -> Option<(&str, &str, &str)> {
    let rest = uri.strip_prefix("http://")?;
    let end = rest.find(['/', '?']).unwrap_or(rest.len());
    let (authority, tail) = rest.split_at(end);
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

/// What the consent screen shows as destination: the host, or the scheme of a native app.
fn redirect_label(uri: &str) -> &str {
    redirect_authority(uri).unwrap_or_else(|| uri.split(':').next().unwrap_or("?"))
}

/// Adresse de retour acceptee : https avec un nom d'hote, ou http uniquement vers la boucle locale
/// (127.0.0.1, localhost, [::1] exacts). Pas d'identifiants dans l'adresse, pas de fragment.
fn valid_redirect(uri: &str) -> bool {
    if private_use_scheme(uri) {
        return true;
    }
    if uri.len() > 2000 || uri.contains('#') || uri.chars().any(|c| c.is_whitespace() || c.is_control() || c == '\\') {
        return false;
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
    let scopes = if let Some(health) = requested.iter().find(|scope| is_health(scope)) {
        // A health grant is never mixed with memory rights.
        vec![health.clone()]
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
    request.client_name = client.name;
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

fn login_page(request: &Request, message: &str, csrf: &str) -> Response {
    let error = if message.is_empty() {
        String::new()
    } else {
        format!("<p class=\"warn\"><strong>{}</strong></p>", escape(message))
    };
    let body = format!(
        r#"<h1>Connexion à Arcula</h1>
<p class="muted"><strong>{client}</strong> demande l'accès à votre mémoire.</p>
{error}
{loculus}
<form method="post" action="/authorize">
  {hidden}
  <input type="hidden" name="_csrf" value="{csrf}">
  <div class="card">
    <label for="account">Identifiant</label>
    <input type="text" id="account" name="account" required autocomplete="username" autocapitalize="none" spellcheck="false">
    <label for="password">Mot de passe</label>
    <input type="password" id="password" name="password" required autocomplete="current-password">
    <label for="code">Code à deux facteurs (si activé)</label>
    <input type="text" id="code" name="code" inputmode="numeric" autocomplete="one-time-code">
    <button type="submit">Se connecter</button>
  </div>
</form>"#,
        client = escape(&request.client_name),
        hidden = hidden_request(request),
        error = error,
        csrf = csrf,
        loculus = crate::loculus::button_html(&authorize_next(request))
    );
    site::page_public("Connexion", &body).into_response()
}

/// Spaces of an account a health token could be limited to (existing, not retired), sorted.
fn account_spaces(app: &App, account: &str) -> Vec<String> {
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

fn consent_page(app: &App, account: &str, request: &Request, message: &str, csrf: &str) -> Response {
    if let Some(health) = request.scopes.iter().find(|scope| is_health(scope)) {
        return health_consent_page(account, request, health, &account_spaces(app, account), message, csrf);
    }
    let mut boxes = String::new();
    for (scope, label) in [
        ("read", "Lire les notes et les bases"),
        ("write", "Écrire, modifier et organiser"),
        ("deposit", "Déposer des notes sans les relire"),
    ] {
        let checked = if request.scopes.iter().any(|granted| granted == scope) {
            "checked"
        } else {
            ""
        };
        boxes.push_str(&format!(
            r#"<p><label style="font-weight:400"><input type="checkbox" name="scope_{scope}" value="yes" {checked}> {label} <span class="muted">({scope})</span></label></p>"#
        ));
    }
    let error = if message.is_empty() {
        String::new()
    } else {
        format!("<p class=\"warn\"><strong>{}</strong></p>", escape(message))
    };
    let body = format!(
        r#"<h1>Autoriser l'accès</h1>
<p><strong>{client}</strong> demande l'accès à la mémoire de <strong>{account}</strong>.</p>
<p class="muted">Après votre choix, vous serez renvoyé vers <strong>{host}</strong>.</p>
{error}
<form method="post" action="/authorize/consent">
  {hidden}
  <input type="hidden" name="_csrf" value="{csrf}">
  <div class="card">
    <h2>Droits accordés</h2>
    {boxes}
  </div>
  <p><button type="submit" name="decision" value="allow">Autoriser</button>
  <button type="submit" name="decision" value="deny" formnovalidate>Refuser</button></p>
</form>
<p class="muted">Vous pouvez retirer cet accès à tout moment depuis la page Compte.</p>"#,
        client = escape(&request.client_name),
        host = escape(redirect_label(&request.redirect_uri)),
        account = escape(account),
        hidden = hidden_request(request),
        boxes = boxes,
        error = error,
        csrf = escape(csrf)
    );
    site::page_public("Autorisation", &body).into_response()
}

/// Consent for a health grant: ONE space, chosen here, deposit of wellbeing records only.
fn health_consent_page(
    account: &str,
    request: &Request,
    health: &str,
    spaces: &[String],
    message: &str,
    csrf: &str,
) -> Response {
    let preselected = health.strip_prefix("health:").unwrap_or("");
    let mut radios = String::new();
    for (index, space) in spaces.iter().enumerate() {
        let checked = if space == preselected || (preselected.is_empty() && index == 0) { "checked" } else { "" };
        radios.push_str(&format!(
            r#"<p><label style="font-weight:400"><input type="radio" name="health_space" value="{value}" {checked}> {value}</label></p>"#,
            value = escape(space)
        ));
    }
    if radios.is_empty() {
        radios.push_str("<p class=\"warn\">Aucun espace n'existe encore sur cette mémoire : créez-en un depuis la page Compte, puis recommencez.</p>");
    }
    let error = if message.is_empty() {
        String::new()
    } else {
        format!("<p class=\"warn\"><strong>{}</strong></p>", escape(message))
    };
    let body = format!(
        r#"<h1>Autoriser le dépôt de relevés</h1>
<p><strong>{client}</strong> demande à déposer des relevés de bien-être dans la mémoire de <strong>{account}</strong>.</p>
<p class="muted">Rien d'autre : aucune lecture des notes, aucune autre écriture. Après votre choix, vous serez renvoyé vers <strong>{host}</strong>.</p>
{error}
<form method="post" action="/authorize/consent">
  {hidden}
  <input type="hidden" name="_csrf" value="{csrf}">
  <div class="card">
    <h2>Espace de dépôt (un seul)</h2>
    {radios}
  </div>
  <p><button type="submit" name="decision" value="allow">Autoriser</button>
  <button type="submit" name="decision" value="deny" formnovalidate>Refuser</button></p>
</form>
<p class="muted">Vous pouvez retirer cet accès à tout moment depuis la page Compte.</p>"#,
        client = escape(&request.client_name),
        host = escape(redirect_label(&request.redirect_uri)),
        account = escape(account),
        hidden = hidden_request(request),
        radios = radios,
        error = error,
        csrf = escape(csrf)
    );
    site::page_public("Autorisation", &body).into_response()
}

pub async fn authorize(
    State(app): State<App>,
    headers: HeaderMap,
    Query(params): Query<HashMap<String, String>>,
) -> Response {
    let request = match authorize_request(&app, &params) {
        Ok(request) => request,
        Err(message) => return page_error(&message),
    };
    match current_account(&app, &headers) {
        Some(account) => consent_page(&app, &account, &request, "", &csrf_token(&headers)),
        None => login_page(&request, "", &csrf_token(&headers)),
    }
}

/// Sign-in form of the consent screen: the web session is opened only after
/// the password (and the second factor when enabled) has been checked.
pub async fn authorize_submit(
    State(app): State<App>,
    headers: HeaderMap,
    Form(form): Form<HashMap<String, String>>,
) -> Response {
    let request = match authorize_request(&app, &form) {
        Ok(request) => request,
        Err(message) => return page_error(&message),
    };
    if let Some(account) = current_account(&app, &headers) {
        return consent_page(&app, &account, &request, "", &csrf_token(&headers));
    }
    let csrf = csrf_token(&headers);
    if !csrf_ok(&headers, form.get("_csrf").map(String::as_str).unwrap_or("")) {
        return (StatusCode::FORBIDDEN, page_error("Session expirée. Recommencez l'ajout du serveur."))
            .into_response();
    }
    let account = form
        .get("account")
        .map(|value| value.trim().to_lowercase())
        .unwrap_or_default();
    let password = form.get("password").cloned().unwrap_or_default();
    let code = form.get("code").cloned().unwrap_or_default();
    if site::too_many_attempts(&app, &account) {
        return login_page(&request, "Trop de tentatives. Réessayez dans une minute.", &csrf_token(&headers));
    }
    let result: Option<(String, String)> = {
        let store = match app.store.lock() {
            Ok(store) => store,
            Err(_) => return site::unavailable(),
        };
        match store.password_hash(&account).ok().flatten() {
            Some(hash) if site::verify_password(&password, &hash) => {
                let (totp_secret, confirmed) = store.totp_state(&account).unwrap_or((None, false));
                if confirmed
                    && !totp_secret
                        .as_deref()
                        .map(|value| site::verify_totp(value, &code))
                        .unwrap_or(false)
                {
                    None
                } else {
                    store
                        .create_session(&account, 60 * 60 * 24 * 30)
                        .ok()
                        .map(|token| (account.clone(), token))
                }
            }
            _ => None,
        }
    };
    let Some((account, token)) = result else {
        site::record_failure(&app, &account);
        return login_page(&request, "Identifiant ou mot de passe incorrect.", &csrf_token(&headers));
    };
    site::clear_failures(&app, &account);
    let response = consent_page(&app, &account, &request, "", &csrf);
    site::attach_session(&app, response, &token)
}

pub async fn consent(
    State(app): State<App>,
    headers: HeaderMap,
    Form(form): Form<HashMap<String, String>>,
) -> Response {
    let request = match authorize_request(&app, &form) {
        Ok(request) => request,
        Err(message) => return page_error(&message),
    };
    if !csrf_ok(&headers, form.get("_csrf").map(String::as_str).unwrap_or("")) {
        return (StatusCode::FORBIDDEN, page_error("Session expirée. Recommencez l'ajout du serveur."))
            .into_response();
    }
    let Some(account) = current_account(&app, &headers) else {
        return login_page(&request, "Session expirée. Reconnectez-vous.", &csrf_token(&headers));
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
        return back_to_client(&redirect);
    }
    let mut scopes: Vec<String> = Vec::new();
    if request.scopes.iter().any(|scope| is_health(scope)) {
        let space = form.get("health_space").map(|value| value.trim().to_string()).unwrap_or_default();
        if space.is_empty() || !account_spaces(&app, &account).contains(&space) {
            return consent_page(&app, &account, &request, "Choisissez l'espace de dépôt.", &csrf_token(&headers));
        }
        scopes.push(format!("health:{space}"));
    } else {
        for scope in SCOPES {
            if form.get(&format!("scope_{scope}")).is_some() {
                scopes.push(scope.to_string());
            }
        }
    }
    if scopes.is_empty() {
        return consent_page(&app, &account, &request, "Choisissez au moins un droit.", &csrf_token(&headers));
    }
    let scopes = scopes.join(" ");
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
    back_to_client(&redirect)
}

/// Sends the browser back to the client after the consent form. A plain HTTP
/// redirect would follow the form submission and be blocked by the
/// `form-action 'self'` policy when the client listens on another origin
/// (loopback callback of a desktop or server MCP client), so the return goes
/// through a page that navigates on its own.
fn back_to_client(target: &str) -> Response {
    let url = escape(target);
    let body = format!(
        "<!doctype html><html lang=\"fr\"><head><meta charset=\"utf-8\">\
         <meta http-equiv=\"refresh\" content=\"0;url={url}\">\
         <meta name=\"viewport\" content=\"width=device-width, initial-scale=1\">\
         <title>Retour à l’application</title></head><body>\
         <p>Autorisation enregistrée. Retour à l’application…</p>\
         <p><a href=\"{url}\">Continuer</a></p></body></html>"
    );
    let mut response = (
        [(axum::http::header::CACHE_CONTROL, "no-store")],
        axum::response::Html(body),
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
    Ok(json!({
        "access_token": access,
        "token_type": "Bearer",
        "expires_in": ACCESS_TTL,
        "refresh_token": refresh,
        "scope": scopes
    }))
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
        match store.oauth_client(&client_id) {
            Ok(Some(client)) => {
                let ok = store
                    .oauth_client_secret_ok(&client_id, &client_password)
                    .unwrap_or(false);
                (Some(client), ok)
            }
            _ => (None, false),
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
                store.oauth_take_refresh(token, &client_id).ok().flatten()
            };
            let Some((token_client, account, scopes)) = taken else {
                return json_error(
                    StatusCode::BAD_REQUEST,
                    "invalid_grant",
                    "Jeton de rafraîchissement inconnu ou expiré.",
                );
            };
            if token_client != client_id {
                return json_error(
                    StatusCode::BAD_REQUEST,
                    "invalid_grant",
                    "Ce jeton appartient à un autre client.",
                );
            }
            match issue_pair(&app, &client_id, &account, &scopes) {
                Ok(value) => Json(value).into_response(),
                Err(response) => response,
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

    #[test]
    fn redirect_uris_are_parsed_not_prefix_matched() {
        for good in [
            "https://claude.ai/api/mcp/auth_callback",
            "https://app.example.com/cb?x=1",
            "http://127.0.0.1:28417/mcp-auth",
            "http://localhost/cb",
            "http://localhost:8080/cb",
            "http://[::1]:9/cb",
            "fr.exemple.appli:/oauth",
            "fr.exemple.appli://callback",
            "com.exemple.appli-test:/oauth?x=1",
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
            "exemple:/oauth",
            "javascript:/x.y",
            "data.evil:/",
            "fr.exemple.appli:",
            "fr.exemple.appli:oauth",
            "fr.exemple.appli:///x",
            "fr.exemple.appli:/a b",
            "fr.exemple.appli:/a#b",
            "Fr.Exemple.Appli:/oauth",
            ".fr.exemple:/oauth",
            "fr.exemple.appli:/x@evil",
        ] {
            assert!(!valid_redirect(bad), "{bad}");
        }
    }

    #[test]
    fn loopback_port_is_free_but_path_and_host_are_not() {
        let registered = vec!["http://127.0.0.1:5000/callback".to_string(), "https://app.example.com/cb".to_string()];
        assert!(redirect_matches(&registered, "http://127.0.0.1:5000/callback"));
        assert!(redirect_matches(&registered, "http://127.0.0.1:61234/callback"));
        assert!(redirect_matches(&registered, "http://127.0.0.1/callback"));
        assert!(!redirect_matches(&registered, "http://127.0.0.1:61234/autre"));
        assert!(!redirect_matches(&registered, "http://localhost:61234/callback"));
        assert!(!redirect_matches(&registered, "https://app.example.com:444/cb"));
        assert!(!redirect_matches(&registered, "http://evil.com:5000/callback"));
        let native = vec!["fr.exemple.appli:/oauth".to_string()];
        assert!(redirect_matches(&native, "fr.exemple.appli:/oauth"));
        assert!(!redirect_matches(&native, "fr.exemple.appli:/autre"));
    }

    #[test]
    fn health_scope_is_exclusive_and_named() {
        assert!(known_scope("health") && known_scope("health:owner-kalios"));
        assert!(!known_scope("health:") && !known_scope("healthy"));
        assert!(is_health("health:x") && !is_health("read"));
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
