// SPDX-License-Identifier: AGPL-3.0-only
//! Connexion par un compte Loculus (OpenID Connect, PKCE).
//!
//! Le compte Loculus ne remplace pas l'acces local (mot de passe, passkey, cle) : il s'y ajoute.
//! Un compte Loculus n'ouvre une memoire que s'il y est lie : par une reprise (la memoire existante
//! d'un compte, autorisee par une invitation) ou par la creation d'une memoire neuve.

use std::collections::HashMap;
use std::sync::{Mutex, OnceLock};

use axum::{
    extract::{Query, State},
    http::{header, HeaderMap, HeaderValue},
    response::{IntoResponse, Redirect, Response},
};
use base64::Engine;
use serde_json::Value;
use sha2::{Digest, Sha256};

use crate::i18n::{self, Language};
use crate::site::{attach_session, localized_page, SESSION_TTL};
use crate::App;

struct Cfg {
    issuer: String,
    /// Adresse interne du moteur d'identite (boucle locale) : evite le DNS et le NAT.
    backend: String,
    client_id: String,
    client_secret: String,
    /// Public address list (`ARCULA_PUBLIC_URL`): one address or several, separated by commas.
    public: String,
    compte_url: String,
    compte_key: String,
}

/// Return address registered at the identity provider, for the host the visitor came through.
/// The same value is sent when the sign-in starts and when the code is exchanged.
fn callback_uri(list: &str, request_host: Option<&str>) -> Option<String> {
    let base = crate::site::pick_public_base(list, request_host)?;
    Some(format!("{base}/auth/loculus/callback"))
}

fn cfg() -> Option<&'static Cfg> {
    static CFG: OnceLock<Option<Cfg>> = OnceLock::new();
    CFG.get_or_init(|| {
        let issuer = std::env::var("ARCULA_LOCULUS_ISSUER").ok()?;
        let read = |var: &str| std::fs::read_to_string(std::env::var(var).ok()?).ok().map(|s| s.trim().to_string());
        let public = std::env::var("ARCULA_PUBLIC_URL").ok()?;
        callback_uri(&public, None)?;
        Some(Cfg {
            backend: std::env::var("ARCULA_LOCULUS_BACKEND").unwrap_or_else(|_| issuer.clone()),
            public,
            client_id: read("ARCULA_LOCULUS_CLIENT_ID_FILE")?,
            client_secret: read("ARCULA_LOCULUS_CLIENT_SECRET_FILE")?,
            compte_url: std::env::var("ARCULA_LOCULUS_COMPTE_URL").ok()?,
            compte_key: read("ARCULA_LOCULUS_COMPTE_KEY_FILE")?,
            issuer,
        })
    })
    .as_ref()
}

/// Adresse de gestion du compte Loculus (réglable, sinon déduite de l'adresse du moteur d'identité).
pub fn account_url() -> Option<String> {
    if let Ok(url) = std::env::var("ARCULA_LOCULUS_ACCOUNT_URL") {
        if url.starts_with("https://") {
            return Some(url);
        }
    }
    derive_account_url(&cfg()?.issuer)
}

/// Exemple : l adresse du moteur d identité https://id.exemple.test donne https://exemple.test/compte/.
pub(crate) fn derive_account_url(issuer: &str) -> Option<String> {
    let rest = issuer.strip_prefix("https://id.")?;
    let host = rest.split('/').next().filter(|h| !h.is_empty())?;
    Some(format!("https://{host}/compte/"))
}

pub fn enabled() -> bool {
    cfg().is_some()
}

/// Bouton de connexion, vide si Loculus n'est pas configure.
pub fn button_html(next: &str) -> String {
    button_html_in_language(next, crate::i18n::Language::French)
}

pub(crate) fn button_html_in_language(next: &str, language: crate::i18n::Language) -> String {
    use crate::i18n::{LOCULUS_ACCOUNT, LOCULUS_SIGN_IN};

    if !enabled() {
        return String::new();
    }
    format!(
        r#"<div class="card"><h2>{}</h2><a class="btn btn-block" href="/auth/loculus/start?next={}">{}</a></div>"#,
        language.text(LOCULUS_ACCOUNT),
        encode(next),
        language.text(LOCULUS_SIGN_IN),
    )
}

struct Pending {
    nonce: String,
    verifier: String,
    /// Return address sent at the start: the code exchange must send the very same one.
    redirect_uri: String,
    next: String,
    expires: i64,
}

fn pending() -> &'static Mutex<HashMap<String, Pending>> {
    static P: OnceLock<Mutex<HashMap<String, Pending>>> = OnceLock::new();
    P.get_or_init(|| Mutex::new(HashMap::new()))
}

pub(crate) fn encode(value: &str) -> String {
    let mut out = String::new();
    for b in value.bytes() {
        if b.is_ascii_alphanumeric() || b"-._~".contains(&b) {
            out.push(b as char);
        } else {
            out.push_str(&format!("%{b:02X}"));
        }
    }
    out
}

fn random() -> String {
    format!("{}{}", uuid::Uuid::new_v4().simple(), uuid::Uuid::new_v4().simple())
}

/// Page de retour lue dans la requête (`next=`), limitée à un chemin local ; sinon `/app`.
pub(crate) fn next_from_query(raw: Option<&str>) -> String {
    let Some(raw) = raw else { return "/app".to_string() };
    for pair in raw.split('&') {
        if let Some(value) = pair.strip_prefix("next=") {
            return match decode(value) {
                Some(next) => safe_next(&next),
                None => "/app".to_string(),
            };
        }
    }
    "/app".to_string()
}

fn decode(value: &str) -> Option<String> {
    let bytes = value.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        match bytes[i] {
            b'%' => {
                let hex = std::str::from_utf8(bytes.get(i + 1..i + 3)?).ok()?;
                out.push(u8::from_str_radix(hex, 16).ok()?);
                i += 3;
            }
            b'+' => {
                out.push(b' ');
                i += 1;
            }
            b => {
                out.push(b);
                i += 1;
            }
        }
    }
    String::from_utf8(out).ok()
}

pub(crate) fn safe_next(next: &str) -> String {
    let mut chars = next.chars();
    let first_ok = chars.next() == Some('/');
    let second_ok = !matches!(chars.next(), Some('/') | Some('\\'));
    let clean = next.chars().all(|c| !c.is_control() && !c.is_whitespace() && c != '\\');
    if first_ok && second_ok && clean && next.len() < 2000 {
        next.to_string()
    } else {
        "/app".to_string()
    }
}

fn cookie_value(headers: &HeaderMap, name: &str) -> String {
    let prefix = format!("{name}=");
    headers
        .get(header::COOKIE)
        .and_then(|v| v.to_str().ok())
        .unwrap_or("")
        .split(';')
        .filter_map(|p| p.trim().strip_prefix(prefix.as_str()))
        .next()
        .unwrap_or("")
        .to_string()
}

fn cookie_state(headers: &HeaderMap) -> String {
    cookie_value(headers, "arcula_lstate")
}

/// Une personne connectee par Loculus qui n'a pas encore de memoire : la creation n'a lieu que si elle
/// la demande elle-meme (bouton), jamais en silence.
struct Ticket {
    sub: String,
    email: String,
    next: String,
    entitlement: Option<i64>,
    expires: i64,
}

fn tickets() -> &'static Mutex<HashMap<String, Ticket>> {
    static T: OnceLock<Mutex<HashMap<String, Ticket>>> = OnceLock::new();
    T.get_or_init(|| Mutex::new(HashMap::new()))
}

enum Resolved {
    Account(String),
    /// Aucune memoire liee : proposer d'en creer une.
    Offer(Option<i64>),
}

enum Done {
    Session { token: String, next: String },
    Offer { ticket: String },
}

fn problem(language: Language, message: &str) -> Response {
    (
        axum::http::StatusCode::BAD_REQUEST,
        localized_page(
            language,
            language.text(i18n::LOCULUS_SIGN_IN_TITLE),
            &format!(
                r#"<h1>{}</h1><p class="warn"><strong>{}</strong></p><p><a href="/">{}</a></p>"#,
                language.text(i18n::LOCULUS_SIGN_IN_FAILED),
                crate::site::escape(message),
                language.text(i18n::AUTH_BACK),
            ),
            false,
        ),
    )
        .into_response()
}

/// Name of the requesting application, shown on the Loculus sign-in screen. It is chosen freely by the
/// application when it registers: keep plain text only (no control characters, no angle brackets, 60 characters)
/// and nothing at all when it looks like an address or a link.
fn clean_app_name(raw: &str) -> String {
    let cleaned: String = raw.chars().filter(|c| !c.is_control() && !matches!(c, '<' | '>')).collect();
    let cleaned = cleaned.trim();
    if cleaned.contains('/') || cleaned.contains('@') || cleaned.chars().count() > 60 {
        return String::new();
    }
    cleaned.to_string()
}

#[cfg(test)]
mod callback_tests {
    use super::callback_uri;

    #[test]
    fn callback_follows_the_host_among_several_addresses() {
        let list = "https://one.example.test,https://two.example.test";
        assert_eq!(
            callback_uri(list, Some("two.example.test")).as_deref(),
            Some("https://two.example.test/auth/loculus/callback")
        );
        assert_eq!(
            callback_uri(list, Some("one.example.test")).as_deref(),
            Some("https://one.example.test/auth/loculus/callback")
        );
        // Unknown host or no host: the first address, never the whole list.
        assert_eq!(
            callback_uri(list, Some("elsewhere.example.test")).as_deref(),
            Some("https://one.example.test/auth/loculus/callback")
        );
        assert_eq!(
            callback_uri(list, None).as_deref(),
            Some("https://one.example.test/auth/loculus/callback")
        );
        assert!(!callback_uri(list, None).unwrap().contains(','));
        assert_eq!(
            callback_uri("https://solo.example.test/", None).as_deref(),
            Some("https://solo.example.test/auth/loculus/callback")
        );
        assert_eq!(callback_uri("", None), None);
    }
}

#[cfg(test)]
mod app_name_tests {
    use super::clean_app_name;

    #[test]
    fn name_is_plain_and_short() {
        assert_eq!(clean_app_name("  Application d'essai "), "Application d'essai");
        assert_eq!(clean_app_name("<b>\"A&B\"</b>\n"), "");
        assert_eq!(clean_app_name("<b>\"A&B\"<b>\n"), "b\"A&B\"b");
        assert_eq!(clean_app_name(&"x".repeat(61)), "");
        assert_eq!(clean_app_name("pirate@exemple.test"), "");
        assert_eq!(clean_app_name("https://x.test"), "");
        assert_eq!(clean_app_name(""), "");
    }
}

pub async fn start(
    State(app): State<App>,
    headers: HeaderMap,
    Query(q): Query<HashMap<String, String>>,
) -> Response {
    let language = Language::negotiate(&headers);
    let Some(c) = cfg() else {
        return problem(language, language.text(i18n::LOCULUS_DISABLED));
    };
    let request_host = headers.get(header::HOST).and_then(|value| value.to_str().ok());
    let Some(redirect_uri) = callback_uri(&c.public, request_host) else {
        return problem(language, language.text(i18n::LOCULUS_DISABLED));
    };
    let state = random();
    let nonce = random();
    let verifier = random();
    let challenge = base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(Sha256::digest(verifier.as_bytes()));
    {
        let mut p = pending().lock().unwrap();
        let t = arcula_core::now();
        p.retain(|_, v| v.expires > t);
        if p.len() > 500 {
            return problem(language, language.text(i18n::LOCULUS_BUSY));
        }
        p.insert(
            state.clone(),
            Pending { nonce: nonce.clone(), verifier, redirect_uri: redirect_uri.clone(), next: safe_next(q.get("next").map(String::as_str).unwrap_or("/app")), expires: t + 600 },
        );
    }
    let app_name = clean_app_name(q.get("app").map(String::as_str).unwrap_or(""));
    let url = format!(
        "{}/oauth/v2/authorize?client_id={}&redirect_uri={}&response_type=code&scope={}&state={}&nonce={}&code_challenge={}&code_challenge_method=S256{}",
        c.issuer,
        encode(&c.client_id),
        encode(&redirect_uri),
        encode("openid profile email"),
        state,
        nonce,
        challenge,
        if app_name.is_empty() { String::new() } else { format!("&login_hint={}", encode(&format!("app:{app_name}"))) }
    );
    let secure = if app.public { "; Secure" } else { "" };
    let mut response = Redirect::to(&url).into_response();
    response.headers_mut().append(
        header::SET_COOKIE,
        HeaderValue::from_str(&format!("arcula_lstate={state}; HttpOnly; SameSite=Lax; Path=/auth/loculus; Max-Age=600{secure}")).unwrap(),
    );
    response
}

/// Every call to the account service or the identity provider has a global time limit.
fn agent() -> ureq::Agent {
    ureq::Agent::config_builder()
        .timeout_global(Some(std::time::Duration::from_secs(10)))
        .build()
        .into()
}

struct Identity {
    sub: String,
    email: String,
}

fn exchange(c: &Cfg, code: &str, verifier: &str, nonce: &str, redirect_uri: &str) -> Result<Identity, String> {
    let basic = base64::engine::general_purpose::STANDARD.encode(format!("{}:{}", encode(&c.client_id), encode(&c.client_secret)));
    let host = c.issuer.trim_start_matches("https://").trim_start_matches("http://").to_string();
    let mut response = agent().post(&format!("{}/oauth/v2/token", c.backend))
        .header("Host", &host)
        .header("Authorization", &format!("Basic {basic}"))
        .send_form([
            ("grant_type", "authorization_code"),
            ("code", code),
            ("redirect_uri", redirect_uri),
            ("code_verifier", verifier),
        ])
        .map_err(|e| format!("jeton refusé ({e})"))?;
    let body: Value = response.body_mut().read_json().map_err(|e| format!("réponse illisible ({e})"))?;
    let id_token = body["id_token"].as_str().ok_or("jeton d'identité absent")?;
    let payload = id_token.split('.').nth(1).ok_or("jeton d'identité invalide")?;
    let raw = base64::engine::general_purpose::URL_SAFE_NO_PAD.decode(payload.trim_end_matches('=')).map_err(|_| "jeton d'identité invalide")?;
    let claims: Value = serde_json::from_slice(&raw).map_err(|_| "jeton d'identité invalide")?;
    // Le jeton vient directement du point d'echange, en TLS ou en boucle locale : on controle son contenu.
    if claims["iss"].as_str() != Some(c.issuer.as_str()) {
        return Err("émetteur inattendu".into());
    }
    let aud_ok = match &claims["aud"] {
        Value::String(a) => a == &c.client_id,
        Value::Array(list) => list.iter().any(|a| a.as_str() == Some(c.client_id.as_str())),
        _ => false,
    };
    if !aud_ok {
        return Err("destinataire inattendu".into());
    }
    if claims["exp"].as_i64().unwrap_or(0) < arcula_core::now() {
        return Err("jeton expiré".into());
    }
    if claims["nonce"].as_str() != Some(nonce) {
        return Err("réponse hors séquence".into());
    }
    let sub = claims["sub"].as_str().filter(|s| !s.is_empty()).ok_or("identifiant absent")?.to_string();
    let email = verified_email(&claims);
    Ok(Identity { sub, email })
}

/// The e-mail address of the identity, only when the provider says it is verified: an unverified
/// address is never stored in the memory.
fn verified_email(claims: &Value) -> String {
    match (claims["email"].as_str(), claims["email_verified"].as_bool()) {
        (Some(email), Some(true)) => email.to_string(),
        _ => String::new(),
    }
}

fn entitlements(c: &Cfg, sub: &str) -> Vec<(i64, String, String)> {
    let url = format!("{}/internal/entitlements/{}", c.compte_url, encode(sub));
    let Ok(mut r) = agent().get(&url).header("X-Internal-Key", &c.compte_key).call() else { return Vec::new() };
    let Ok(v) = r.body_mut().read_json::<Value>() else { return Vec::new() };
    v["entitlements"]
        .as_array()
        .map(|list| {
            list.iter()
                .filter(|e| e["service"] == "arcula" && e["consumed"] == false)
                .filter_map(|e| Some((e["id"].as_i64()?, e["kind"].as_str()?.to_string(), e["target"].as_str()?.to_string())))
                .collect()
        })
        .unwrap_or_default()
}

fn consume(c: &Cfg, id: i64) {
    let _ = agent().post(&format!("{}/internal/entitlements/{}/consume", c.compte_url, id)).header("X-Internal-Key", &c.compte_key).send_empty();
}

/// Nom neutre pour une memoire neuve : jamais tire de l'adresse e-mail (non verifiee par ce service).
fn fresh_account_name(store: &arcula_core::Store) -> String {
    loop {
        let name = format!("membre-{}", &uuid::Uuid::new_v4().simple().to_string()[..8]);
        if !store.account_exists(&name).unwrap_or(true) {
            return name;
        }
    }
}

/// Une reprise est permise sauf si elle vise le compte proprietaire sans confirmation locale
/// (`arcula account allow-claim <compte>`, valable une fois).
///
/// Pour un compte qui n'est pas le proprietaire, aucun second facteur n'est demande ici : le droit `claim`
/// n'est cree que par l'administration du service de comptes (invitation en ligne de commande), il est
/// lie a l'identite Loculus (dont l'authentification, passkey ou mot de passe, se fait chez Loculus),
/// a usage unique, limite dans le temps, et une memoire ne peut etre liee qu'a un seul compte Loculus.
pub(crate) fn claim_allowed(store: &arcula_core::Store, target: &str) -> bool {
    let is_owner = store.owner().ok().flatten().as_deref() == Some(target);
    if !is_owner {
        return true;
    }
    store.setting(&format!("loculus_claim_ok:{target}")).ok().flatten().as_deref() == Some("ok")
}

/// Trouve la memoire liee a ce compte Loculus. Une reprise (`claim`) est une autorisation donnee d'avance
/// par invitation ; une memoire neuve, elle, n'est jamais creee ici : elle est proposee (voir `create`).
fn resolve_account(app: &App, c: &Cfg, who: &Identity) -> Result<Resolved, String> {
    {
        let store = app.store.lock().map_err(|_| "base indisponible")?;
        if let Some(account) = store.identity_account(&who.sub).map_err(|e| e.to_string())? {
            return Ok(Resolved::Account(account));
        }
    }
    let mut new_right: Option<i64> = None;
    for (id, kind, target) in entitlements(c, &who.sub) {
        let store = app.store.lock().map_err(|_| "base indisponible")?;
        let email = (!who.email.is_empty()).then_some(who.email.as_str());
        match kind.as_str() {
            "claim" if crate::site::valid_account(&target) => {
                // Reprise : la memoire existante ne peut etre liee qu'a un seul compte Loculus.
                if store.account_identity(&target).map_err(|e| e.to_string())?.is_some() {
                    continue;
                }
                if !claim_allowed(&store, &target) {
                    eprintln!("loculus: reprise REFUSEE du compte proprietaire {target} (confirmation locale absente), sub={}", who.sub);
                    continue;
                }
                if !store.account_exists(&target).unwrap_or(false) {
                    store.create_account(&target, email).map_err(|e| e.to_string())?;
                }
                store.bind_identity(&who.sub, &target, email).map_err(|e| e.to_string())?;
                let _ = store.set_setting(&format!("loculus_claim_ok:{target}"), "used");
                eprintln!("loculus: liaison sub={} compte={target} droit=claim", who.sub);
                consume(c, id);
                return Ok(Resolved::Account(target));
            }
            "new" if new_right.is_none() => new_right = Some(id),
            _ => {}
        }
    }
    Ok(Resolved::Offer(new_right))
}

/// Page de passage apres une connexion : le cookie de session est SameSite=Strict, donc non envoye tant que
/// la navigation vient d'un autre site (le retour de Loculus). Le rafraichissement lance depuis cette page
/// est interne au site et emporte la session : la demande d'origine reprend.
fn passage(
    app: &App,
    token: &str,
    next: &str,
    language: Language,
    heading: &str,
    text: &str,
) -> Response {
    let shown = crate::site::escape(next);
    let response = localized_page(
        language,
        language.text(i18n::SIGN_IN),
        &format!(
            r#"<meta http-equiv="refresh" content="0;url={shown}">
<h1>{heading}</h1>
<p>{text}</p>
<p>{}</p>"#,
            language.format(i18n::LOCULUS_CONTINUE_LINK, &[("url", &shown)]),
        ),
        false,
    );
    attach_session(app, response, token)
}

fn clear_cookie(response: &mut Response, name: &str) {
    if let Ok(v) = HeaderValue::from_str(&format!("{name}=; HttpOnly; SameSite=Lax; Path=/auth/loculus; Max-Age=0")) {
        response.headers_mut().append(header::SET_COOKIE, v);
    }
}

pub async fn callback(State(app): State<App>, headers: HeaderMap, Query(q): Query<HashMap<String, String>>) -> Response {
    let language = Language::negotiate(&headers);
    let Some(c) = cfg() else {
        return problem(language, language.text(i18n::LOCULUS_DISABLED));
    };
    if q.contains_key("error") {
        eprintln!("loculus: retour avec erreur : {}", q.get("error").map(String::as_str).unwrap_or(""));
        return problem(language, language.text(i18n::LOCULUS_CANCELLED));
    }
    let (Some(state), Some(code)) = (q.get("state"), q.get("code")) else {
        return problem(language, language.text(i18n::LOCULUS_INCOMPLETE));
    };
    if state.is_empty() || cookie_state(&headers) != *state {
        return problem(language, language.text(i18n::LOCULUS_SESSION_MISSING));
    }
    let Some(p) = pending().lock().unwrap().remove(state) else {
        return problem(language, language.text(i18n::LOCULUS_SESSION_EXPIRED));
    };
    if p.expires < arcula_core::now() {
        return problem(language, language.text(i18n::LOCULUS_SESSION_EXPIRED));
    }
    let code = code.clone();
    let app2 = app.clone();
    let result = tokio::task::spawn_blocking(move || -> Result<Done, String> {
        let who = exchange(c, &code, &p.verifier, &p.nonce, &p.redirect_uri)?;
        match resolve_account(&app2, c, &who)? {
            Resolved::Account(account) => {
                let token = {
                    let store = app2.store.lock().map_err(|_| "base indisponible".to_string())?;
                    store.create_session(&account, SESSION_TTL).map_err(|e| e.to_string())?
                };
                Ok(Done::Session { token, next: p.next })
            }
            Resolved::Offer(entitlement) => {
                let mut t = tickets().lock().unwrap();
                let now = arcula_core::now();
                t.retain(|_, v| v.expires > now);
                if t.len() > 500 {
                    return Err("trop de demandes en cours, réessayez dans un instant".into());
                }
                let ticket = random();
                t.insert(ticket.clone(), Ticket { sub: who.sub, email: who.email, next: p.next, entitlement, expires: now + 600 });
                Ok(Done::Offer { ticket })
            }
        }
    })
    .await;
    let done = match result {
        Ok(Ok(v)) => v,
        Ok(Err(e)) => {
            eprintln!("loculus: connexion refusee : {e}");
            let message = match language {
                Language::French => format!("Connexion impossible : {e}."),
                Language::English => language.text(i18n::LOCULUS_SIGN_IN_FAILED).to_owned(),
            };
            return problem(language, &message);
        }
        Err(_) => {
            eprintln!("loculus: connexion en erreur interne");
            return problem(language, language.text(i18n::LOCULUS_SIGN_IN_FAILED));
        }
    };
    let mut response = match done {
        Done::Session { token, next } => {
            eprintln!("loculus: connexion acceptee");
            passage(
                &app,
                &token,
                &next,
                language,
                language.text(i18n::LOCULUS_SUCCESS),
                language.text(i18n::LOCULUS_SIGNED_IN),
            )
        }
        Done::Offer { ticket } => {
            eprintln!("loculus: compte sans memoire, creation proposee");
            let mut r = localized_page(
                language,
                language.text(i18n::SIGN_IN),
                &format!(
                    r#"<h1>{create}</h1>
<p>{no_memory}</p>
<p>{description}</p>
<form method="post" action="/auth/loculus/create">
<input type="hidden" name="ticket" value="{ticket}">
<p><button type="submit" name="decision" value="create">{create}</button>
<button type="submit" name="decision" value="cancel" class="secondary">{cancel}</button></p>
</form>"#,
                    create = language.text(i18n::LOCULUS_CREATE),
                    no_memory = language.text(i18n::LOCULUS_NO_MEMORY),
                    description = language.text(i18n::LOCULUS_MEMORY_DESCRIPTION),
                    cancel = language.text(i18n::LOCULUS_NOT_NOW),
                ),
                false,
            );
            if let Ok(v) = HeaderValue::from_str(&format!("arcula_lcreate={ticket}; HttpOnly; SameSite=Strict; Path=/auth/loculus; Max-Age=600{}", if app.public { "; Secure" } else { "" })) {
                r.headers_mut().append(header::SET_COOKIE, v);
            }
            r
        }
    };
    clear_cookie(&mut response, "arcula_lstate");
    response
}

/// Creation d'une memoire neuve, uniquement sur demande expresse de la personne (bouton) et seulement
/// pour une identite Loculus verifiee par ce serveur (billet a usage unique, lie a un cookie).
pub async fn create(State(app): State<App>, headers: HeaderMap, axum::extract::Form(form): axum::extract::Form<HashMap<String, String>>) -> Response {
    let language = Language::negotiate(&headers);
    let Some(c) = cfg() else {
        return problem(language, language.text(i18n::LOCULUS_DISABLED));
    };
    let ticket = form.get("ticket").cloned().unwrap_or_default();
    if ticket.is_empty() || cookie_value(&headers, "arcula_lcreate") != ticket {
        return problem(language, language.text(i18n::LOCULUS_SESSION_MISSING));
    }
    let Some(t) = tickets().lock().unwrap().remove(&ticket) else {
        return problem(language, language.text(i18n::LOCULUS_SESSION_EXPIRED));
    };
    if t.expires < arcula_core::now() {
        return problem(language, language.text(i18n::LOCULUS_SESSION_EXPIRED));
    }
    if form.get("decision").map(String::as_str) != Some("create") {
        eprintln!("loculus: creation de memoire declinee");
        let mut r = localized_page(
            language,
            language.text(i18n::SIGN_IN),
            &format!(
                "<h1>{}</h1><p>{}</p>",
                language.text(i18n::LOCULUS_NOT_CREATED),
                language.text(i18n::LOCULUS_RETURN_LATER),
            ),
            false,
        );
        clear_cookie(&mut r, "arcula_lcreate");
        return r;
    }
    let app2 = app.clone();
    let next = t.next.clone();
    let result = tokio::task::spawn_blocking(move || -> Result<String, String> {
        let account = {
            let store = app2.store.lock().map_err(|_| "base indisponible".to_string())?;
            match store.identity_account(&t.sub).map_err(|e| e.to_string())? {
                Some(existing) => existing,
                None => {
                    let email = (!t.email.is_empty()).then_some(t.email.as_str());
                    let name = fresh_account_name(&store);
                    store.create_account(&name, email).map_err(|e| e.to_string())?;
                    store.bind_identity(&t.sub, &name, email).map_err(|e| e.to_string())?;
                    eprintln!("loculus: liaison sub={} compte={name} creation=demandee", t.sub);
                    if let Some(id) = t.entitlement {
                        consume(c, id);
                    }
                    name
                }
            }
        };
        let store = app2.store.lock().map_err(|_| "base indisponible".to_string())?;
        store.create_session(&account, SESSION_TTL).map_err(|e| e.to_string())
    })
    .await;
    let token = match result {
        Ok(Ok(token)) => token,
        _ => return problem(language, language.text(i18n::LOCULUS_CREATE_FAILED)),
    };
    let mut response = passage(
        &app,
        &token,
        &next,
        language,
        language.text(i18n::LOCULUS_MEMORY_READY),
        language.text(i18n::LOCULUS_MEMORY_CREATED),
    );
    clear_cookie(&mut response, "arcula_lcreate");
    response
}

/// Demande a l'ecran de compte un lien d'invitation pour une nouvelle personne (nouvelle memoire, isolee).
pub fn create_invitation(email: Option<&str>, by: &str) -> Result<String, String> {
    let c = cfg().ok_or("Loculus n'est pas activé sur cette instance")?;
    let mut r = agent().post(&format!("{}/internal/invitations", c.compte_url))
        .header("X-Internal-Key", &c.compte_key)
        .send_json(serde_json::json!({"email": email, "days": 7, "note": format!("invité depuis Loculus Scribe par {by}")}))
        .map_err(|e| format!("service de comptes injoignable ({e})"))?;
    let v: Value = r.body_mut().read_json().map_err(|_| "réponse illisible".to_string())?;
    v["url"].as_str().map(String::from).ok_or_else(|| "réponse inattendue".into())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn email_is_kept_only_when_verified() {
        let v = |c: Value| verified_email(&c);
        assert_eq!(v(serde_json::json!({"email": "a@example.org", "email_verified": true})), "a@example.org");
        assert_eq!(v(serde_json::json!({"email": "a@example.org", "email_verified": false})), "");
        assert_eq!(v(serde_json::json!({"email": "a@example.org"})), "");
        assert_eq!(v(serde_json::json!({"email_verified": true})), "");
    }

    #[test]
    fn next_target_must_stay_on_this_site() {
        assert_eq!(safe_next("/app"), "/app");
        assert_eq!(safe_next("/app?x=1"), "/app?x=1");
        assert_eq!(next_from_query(Some("next=%2Fapps%2Fseance%2F%3Fa%3D1")), "/apps/seance/?a=1");
        assert_eq!(next_from_query(Some("x=1&next=/apps/seance/")), "/apps/seance/");
        for bad in [None, Some(""), Some("next="), Some("next=%2F%2Fexemple.test"), Some("next=https%3A%2F%2Fexemple.test"), Some("next=%2F%5Cexemple.test"), Some("next=%ZZ"), Some("next=%FF")] {
            assert_eq!(next_from_query(bad), "/app", "{bad:?}");
        }
        for bad in ["//evil.example", "/\\evil.example", "/\t/evil.example", "/ /evil", "/a b", "https://evil.example", "", "evil", "/a\nb"] {
            assert_eq!(safe_next(bad), "/app", "{bad:?}");
        }
    }

    #[test]
    fn owner_account_needs_local_confirmation_and_it_is_single_use() {
        let dir = tempfile::tempdir().unwrap();
        let store = arcula_core::Store::open(&dir.path().join("a.db")).unwrap();
        store.create_account("alice", None).unwrap();
        store.create_account("bob", None).unwrap();
        assert!(!claim_allowed(&store, "alice"));
        assert!(claim_allowed(&store, "bob"));
        assert!(claim_allowed(&store, "inconnu"));
        store.set_setting("loculus_claim_ok:alice", "ok").unwrap();
        assert!(claim_allowed(&store, "alice"));
        store.set_setting("loculus_claim_ok:alice", "used").unwrap();
        assert!(!claim_allowed(&store, "alice"));
    }

    #[test]
    fn account_management_link_is_derived_from_the_issuer() {
        assert_eq!(derive_account_url("https://id.exemple.test").as_deref(), Some("https://exemple.test/compte/"));
        assert_eq!(derive_account_url("https://id.exemple.test/").as_deref(), Some("https://exemple.test/compte/"));
        assert_eq!(derive_account_url("https://auth.exemple.test"), None);
        assert_eq!(derive_account_url("http://id.exemple.test"), None);
        assert_eq!(derive_account_url("https://id."), None);
    }

    #[test]
    fn new_accounts_get_a_neutral_name() {
        let dir = tempfile::tempdir().unwrap();
        let store = arcula_core::Store::open(&dir.path().join("a.db")).unwrap();
        let name = fresh_account_name(&store);
        assert!(name.starts_with("membre-") && crate::site::valid_account(&name), "{name}");
    }
}
