// SPDX-License-Identifier: AGPL-3.0-only
use std::net::{IpAddr, SocketAddr};

use axum::{
    extract::{connect_info::ConnectInfo, FromRequestParts, Form, State},
    http::{header, HeaderMap, StatusCode},
    response::{Html, IntoResponse, Redirect, Response},
    Json,
};
use argon2::password_hash::{PasswordHash, PasswordHasher, SaltString};
use base32::Alphabet;
use hmac::{Hmac, Mac};
use sha1::Sha1;
use argon2::{Argon2, PasswordVerifier};
use serde::Deserialize;
use serde_json::json;

use arcula_core::{EventKind, StorageKind, Store};

use crate::i18n::{self, Language};
use crate::tpm;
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
const CSRF_COOKIE: &str = "arcula_csrf";
/// One-shot message shown once on the account page after a real change, so a
/// crafted `?saved=` link cannot fake a confirmation.
pub(crate) const FLASH_COOKIE: &str = "arcula_flash";
pub(crate) const SESSION_TTL: i64 = 60 * 60 * 24 * 30;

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

pub(crate) fn escape(value: &str) -> String {
    value
        .replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
        .replace('"', "&quot;")
}

/// A count with its noun, singular for zero and one as French usage wants
/// ("1 élément", "0 note").
fn plural(n: usize, one: &str, many: &str) -> String {
    format!("{} {}", n, if n <= 1 { one } else { many })
}

pub(crate) fn session_token(headers: &HeaderMap) -> Option<String> {
    let cookies = headers.get(header::COOKIE)?.to_str().ok()?;
    for cookie in cookies.split(';') {
        let (name, value) = cookie.trim().split_once('=')?;
        if name == SESSION_COOKIE {
            return Some(value.to_string());
        }
    }
    None
}

pub(crate) fn current_account(app: &App, headers: &HeaderMap) -> Option<String> {
    let token = session_token(headers)?;
    let account = {
        let store = app.store.read();
        store.account_for_session(&token).ok().flatten()?
    };
    // Une visite dit que cette session sert encore, et quel appareil l'a ouverte.
    // Si l'écrivain est occupé, la visite suivante suffira : jamais d'attente ici.
    if let Ok(store) = app.store.try_lock() {
        let agent = headers.get(header::USER_AGENT).and_then(|value| value.to_str().ok());
        let _ = store.touch_session(&token, arcula_core::now(), agent);
    }
    Some(account)
}

/// A page opened without a session answers with a plain redirect to the sign-in
/// page. Add the address that was asked for, so the person lands on it once
/// signed in, and not on the memory. One place for every page, present and
/// future: `/?next=` is checked again by `loculus::safe_next` when it is read.
pub(crate) async fn keep_asked_page(
    State(app): State<App>,
    request: axum::extract::Request,
    next: axum::middleware::Next,
) -> Response {
    let asked = (request.method() == axum::http::Method::GET)
        .then(|| request.uri().path_and_query().map(|p| p.as_str().to_string()))
        .flatten()
        .filter(|p| !matches!(p.split('?').next(), Some("/")) && !p.starts_with("/auth/"));
    let headers = asked.is_some().then(|| request.headers().clone());
    let mut response = next.run(request).await;
    let (Some(asked), Some(headers)) = (asked, headers) else { return response };
    let to_sign_in = response.status() == StatusCode::SEE_OTHER
        && response.headers().get(header::LOCATION).is_some_and(|to| to == "/");
    if to_sign_in && current_account(&app, &headers).is_none() {
        let target = format!("/?next={}", crate::loculus::encode(&asked));
        if let Ok(target) = target.parse() {
            response.headers_mut().insert(header::LOCATION, target);
        }
    }
    response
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

pub(crate) fn is_private(address: IpAddr) -> bool {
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

/// Absolute address the visitor reached this instance through. Behind the
/// reverse proxy the scheme comes from `X-Forwarded-Proto`, so the account and
/// settings pages show the https:// address that actually works. A public
/// instance defaults to https; `ARCULA_PUBLIC_URL` overrides everything.
///
/// Any request that went through a proxy (`X-Forwarded-Proto` or
/// `CF-Visitor` present) counts as reachable beyond this machine, so the
/// generated address is https even when the proxy hop itself is plain http;
/// only a direct connection without proxy headers stays plain http, for local
/// and private-network visitors.
/// Base address advertised by the OAuth discovery metadata. The instance is
/// reachable under several public hosts (`ARCULA_PUBLIC_URL`, comma separated):
/// the request host wins when it is one of them, any other host falls back to
/// the first address. Access tokens are opaque and carry no issuer, so a token
/// issued through one host stays valid on the other.
pub(crate) fn oauth_base(app: &App, headers: &HeaderMap) -> String {
    external_base(app, headers)
}

/// Host part of an address or of a `Host` header: scheme, path and port removed, lower case.
fn host_of(raw: &str) -> String {
    let raw = raw.trim();
    let raw = raw.split_once("://").map(|(_, rest)| rest).unwrap_or(raw);
    let raw = raw.split('/').next().unwrap_or(raw);
    let raw = raw.rsplit_once(':').map(|(host, _)| host).unwrap_or(raw);
    raw.to_ascii_lowercase()
}

/// Public address to use for a request. `list` is the value of `ARCULA_PUBLIC_URL`: one address
/// or several separated by commas. The address whose host is the request host wins; any other
/// host falls back to the first address. `None` when the list holds no address.
pub(crate) fn pick_public_base(list: &str, request_host: Option<&str>) -> Option<String> {
    let bases: Vec<String> = list
        .split(',')
        .map(|part| part.trim().trim_end_matches('/').to_string())
        .filter(|part| !part.is_empty())
        .collect();
    if let Some(host) = request_host.map(host_of) {
        if let Some(found) = bases.iter().find(|base| host_of(base) == host) {
            return Some(found.clone());
        }
    }
    bases.into_iter().next()
}

pub(crate) fn external_base(app: &App, headers: &HeaderMap) -> String {
    if let Ok(list) = std::env::var("ARCULA_PUBLIC_URL") {
        let request_host = headers.get(header::HOST).and_then(|value| value.to_str().ok());
        if let Some(base) = pick_public_base(&list, request_host) {
            return base;
        }
    }
    let host = headers
        .get(header::HOST)
        .and_then(|value| value.to_str().ok())
        .unwrap_or("127.0.0.1:8791");
    // Cloudflare terminates TLS and tells the origin the original scheme in
    // `CF-Visitor`; the proxy in front of this instance may only stamp its own
    // http hop in `X-Forwarded-Proto`, so both are read, https first.
    let cf_https = headers
        .get("cf-visitor")
        .and_then(|value| value.to_str().ok())
        .is_some_and(|value| value.contains("\"https\""));
    let forwarded = headers
        .get("x-forwarded-proto")
        .and_then(|value| value.to_str().ok())
        .and_then(|value| value.split(',').next())
        .map(|value| value.trim().to_string())
        .filter(|value| value == "http" || value == "https");
    let proxied = forwarded.is_some()
        || headers
            .get("cf-visitor")
            .and_then(|value| value.to_str().ok())
            .is_some();
    let scheme = if cf_https || forwarded.as_deref() == Some("https") {
        "https".to_string()
    } else if app.public || proxied {
        "https".to_string()
    } else {
        "http".to_string()
    };
    format!("{scheme}://{host}")
}

/// Key block: the file is downloaded as soon as the page opens, and the
/// visitor can download it again or copy it while the page stays open.
fn key_block(account: &str, key: &str, address: &str, kind: &str, language: Language) -> String {
    let now = chrono::Local::now().format("%d/%m/%Y %H:%M").to_string();
    let file_name = format!(
        "scribe-cle-{}-{}.txt",
        account,
        chrono::Local::now().format("%Y-%m-%d")
    );
    let file_body = match language {
        Language::French => format!(
        "Scribe — {kind}\n\
         Compte : {account}\n\
         Instance : {address}\n\
         Créée le : {now}\n\n\
         Cette clé donne accès à votre mémoire. Elle ne s'affiche qu'une fois.\n\
         Gardez-la dans un gestionnaire de mots de passe.\n\
         Pour la remplacer, ouvrez la page « Mon compte » et choisissez « Renouveler ma clé ».\n"
        ),
        Language::English => format!(
            "Scribe: {kind}\nAccount: {account}\nInstance: {address}\nCreated: {now}\n\nThis key grants access to your memory. Scribe displays it once. Keep it in a password manager.\n"
        ),
    };
    let file_js = serde_json::to_string(&file_body).unwrap_or_else(|_| "\"\"".into());
    let name_js = serde_json::to_string(&file_name).unwrap_or_else(|_| "\"cle.txt\"".into());
    format!(
        r#"<div class="card">
  <h2>{onboarding_key_heading}</h2>
  <p>{onboarding_key_download}</p>
  <pre data-copy class="wrap">{key}</pre>
  <p><button type="button" class="secondary" id="download-again">{download_again}</button></p>
  <p><a href="/account">{my_account}</a></p>
</div>
<script>
(function () {{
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
}})();
</script>"#,
        onboarding_key_heading = language.text(i18n::ONBOARDING_KEY_HEADING),
        onboarding_key_download = language.text(i18n::ONBOARDING_KEY_DOWNLOAD),
        download_again = language.text(i18n::RECOVERY_DOWNLOAD_AGAIN),
        my_account = language.text(i18n::NAV_MY_ACCOUNT),
    )
}

pub(crate) fn page(title: &str, body: &str) -> Html<String> {
    shell(title, body, true, Language::French)
}

/// Page « Session expirée » d'une action refusée, dans la langue du navigateur.
fn expired_session_page(language: Language) -> Response {
    let body = format!(
        "<h1>{}</h1><p>{}</p>",
        language.text(i18n::SESSION_PAGE_HEADING),
        language.text(i18n::SESSION_PAGE_HELP),
    );
    localized_page(language, language.text(i18n::SESSION_PAGE_TITLE), &body, true)
}

/// Pages shown before a session exists: the application navigation would
/// only bounce back to the sign-in form, so it stays hidden.
pub(crate) fn page_public(title: &str, body: &str) -> Html<String> {
    shell(title, body, false, Language::French)
}

pub(crate) fn memory_page(language: Language, title: &str, body: &str) -> Response {
    localized_page(language, title, body, true)
}

/// Écrans sans session (connexion, autorisation) : la barre de navigation
/// resterait bloquée sur le formulaire, mais la langue suit le navigateur.
pub(crate) fn localized_public_page(language: Language, title: &str, body: &str) -> Response {
    localized_page(language, title, body, false)
}

pub(crate) fn localized_page(language: Language, title: &str, body: &str, nav: bool) -> Response {
    let mut response = shell(title, body, nav, language).into_response();
    language.set_headers(response.headers_mut());
    response
}

const SHELL_CSS: &str = r#"
  /* Geist (SIL OFL 1.1, licence dans crates/server/assets/geist-OFL.txt), hébergée localement. */
  @font-face { font-family: "Geist"; src: url("/font/geist.woff2") format("woff2"); font-weight: 100 900; font-style: normal; font-display: swap; }
  :root { color-scheme: light dark; --md-primary:#50418a; --md-on-primary:#ffffff; --md-primary-container:#e8ddff; --md-on-primary-container:#22144b; --md-secondary-container:#ebe4f4; --md-surface:#fdf8ff; --md-surface-low:#f7f3fa; --md-surface-container:#efebf4; --md-on-surface:#211e28; --md-on-variant:#504b5a; --md-outline:#7a7383; --md-outline-variant:#cdc3d5; --bg:var(--md-surface); --surface:var(--md-surface-low); --ink:var(--md-on-surface); --muted:var(--md-on-variant); --line:var(--md-outline-variant); --line-strong:var(--md-outline); --soft:var(--md-surface-container); --accent:var(--md-primary); --hl:rgba(80,65,138,.08); --hl-ink:var(--md-primary); --btn-ink:var(--md-on-primary); --ok:#1a7f37; --ok-soft:rgba(26,127,55,.12); --bad:#ba1a1a; --bad-soft:rgba(186,26,26,.10); --warn:#b54708; --coral:#7d5260; --coral-soft:#ffd8e4; --blue:#3e6a9f; --blue-soft:rgba(62,106,159,.12); --green:#2e7d4f; --green-soft:rgba(46,125,79,.12); --purple:#50418a; --purple-soft:#e8ddff; --grad-a:#50418a; --grad-b:#7d5260; --halo-1:transparent; --halo-2:transparent; --radius:16px; --shadow:0 1px 2px rgba(33,30,40,.10), 0 1px 3px 1px rgba(33,30,40,.06); --glass:rgba(253,248,255,.9); }
  @media (prefers-color-scheme: dark) { :root { --md-primary:#d3bfff; --md-on-primary:#38265f; --md-primary-container:#44346f; --md-on-primary-container:#eee3ff; --md-secondary-container:#383042; --md-surface:#15121b; --md-surface-low:#211e28; --md-surface-container:#2b2634; --md-on-surface:#eee8f5; --md-on-variant:#cdc3d5; --md-outline:#968ea0; --md-outline-variant:#4a4452; --ok:#7fd99a; --ok-soft:rgba(127,217,154,.14); --bad:#ffb4ab; --bad-soft:rgba(255,180,171,.12); --warn:#f1cd7c; --coral:#efb8c8; --coral-soft:rgba(239,184,200,.16); --blue:#a4c8f5; --blue-soft:rgba(164,200,245,.14); --green:#7fd99a; --green-soft:rgba(127,217,154,.14); --purple:#d3bfff; --purple-soft:rgba(211,191,255,.16); --grad-a:#d3bfff; --grad-b:#efb8c8; --hl:rgba(211,191,255,.14); --shadow:none; --glass:rgba(21,18,27,.9); } }
  * { box-sizing: border-box; }
  body:has(.page-app) header { display: none; }
  main:has(.page-app) { max-width: 76rem; padding: .4rem .5rem .5rem; }
  .page-bar { display: flex; gap: .75rem; justify-content: space-between; margin: 0 0 .4rem; min-height: 2rem; align-items: center; }
  .page-app { display: block; width: 100%; height: calc(100dvh - 3.4rem); min-height: 28rem; border: 1px solid var(--line); border-radius: var(--radius); background: var(--surface); }
  .secret-row { display: flex; gap: .5rem; align-items: center; }
  .secret-row input { flex: 1; min-width: 0; }
  .secret-row button { margin-top: 0; }
  .secret-field { -webkit-text-security: disc; text-security: disc; }
  .secret-field.shown { -webkit-text-security: none; text-security: none; }
  html { background: var(--bg); }
  body { margin: 0; font: 100%/1.6 "Geist", system-ui, -apple-system, "Segoe UI", sans-serif; color: var(--ink); -webkit-font-smoothing: antialiased; }
  body::before { content: ""; position: fixed; inset: 0; z-index: -1; pointer-events: none; background: radial-gradient(56rem 34rem at 12% -8%, var(--halo-1), transparent 62%), radial-gradient(48rem 30rem at 88% -10%, var(--halo-2), transparent 62%); }
  main { max-width: 46rem; margin: 0 auto; padding: 2.5rem 1.25rem 5rem; }
  main:has(.mem), main:has(.settings) { max-width: 76rem; }
  h1 { font-size: 2rem; line-height: 1.15; letter-spacing: -.02em; font-weight: 650; margin: 0 0 .6rem; }
  h2 { font-size: 1.15rem; letter-spacing: -.01em; font-weight: 650; margin: 2.25rem 0 .6rem; }
  h3 { font-size: 1rem; font-weight: 650; margin: 1.5rem 0 .4rem; }
  p { margin: .65rem 0; }
  a { color: var(--accent); text-underline-offset: .2em; text-decoration-thickness: 1px; text-decoration-color: color-mix(in srgb, currentColor 40%, transparent); }
  a:hover { text-decoration-color: currentColor; }
  hr { border: 0; border-top: 1px solid var(--line); margin: 1.5rem 0; }
  .muted { color: var(--muted); }
  .dest-address { font-size: 1.35rem; line-height: 1.35; margin: .1rem 0 .5rem; color: var(--muted); overflow-wrap: anywhere; }
  .dest-address strong { color: var(--ink); display: inline-block; max-width: 100%; }
  .dest-detail { margin-top: -.4rem; overflow-wrap: anywhere; }
  .lead { font-size: 1.05rem; color: var(--muted); max-width: 40rem; }
  .card { background: var(--surface); border: 1px solid var(--line); border-radius: var(--radius); padding: 1.5rem; margin: 1rem 0; box-shadow: var(--shadow); }
  .card > :first-child { margin-top: 0; }
  .card > :last-child { margin-bottom: 0; }
  label { display: block; font-weight: 600; font-size: .95rem; margin: 1rem 0 .3rem; }
  input[type=text], input[type=email], input[type=password], input[type=search], input[type=number], select, textarea { width: 100%; padding: .65rem .8rem; min-height: 46px; font: inherit; color: var(--ink); background: var(--bg); border: 1px solid var(--line); border-radius: 12px; }
  input:focus, select:focus, textarea:focus { border-color: var(--accent); box-shadow: 0 0 0 3px var(--hl); outline: none; }
  input[type=checkbox], input[type=radio] { width: 1.15rem; height: 1.15rem; margin: .32rem .6rem 0 0; accent-color: var(--accent); flex: none; }
  label:has(> input[type=checkbox]), label:has(> input[type=radio]) { display: flex; align-items: flex-start; font-weight: 400; margin: .45rem 0; }
  button, .btn { display: inline-flex; align-items: center; justify-content: center; gap: .5rem; margin-top: 1.1rem; padding: .65rem 1.5rem; min-height: 46px; font: inherit; font-weight: 600; letter-spacing: .01em; color: var(--md-on-primary); background: var(--md-primary); border: 0; border-radius: 999px; cursor: pointer; text-decoration: none; box-shadow: none; }
  .btn-block { display: flex; width: 100%; padding: .85rem 1.35rem; min-height: 52px; font-size: 1.05rem; }
  button:hover, .btn:hover { opacity: 1; filter: brightness(1.06); }
  button.secondary, .btn.quiet, .who .quiet { background: transparent; color: var(--md-primary); border: 1px solid var(--md-outline); font-weight: 500; box-shadow: none; }
  button.secondary:hover, .btn.quiet:hover { background: var(--soft); filter: none; }
  button.danger, .btn.danger { background: var(--bad); color: #fff; box-shadow: none; }
  @media (prefers-color-scheme: dark) { button.danger, .btn.danger { color: #2b0f0c; } }
  td button, td .btn, .btn.small, button.small { margin-top: 0; min-height: 36px; padding: .3rem .9rem; font-size: .9em; }
  code, pre { font-family: ui-monospace, SFMono-Regular, Menlo, monospace; font-size: .9em; }
  code { background: var(--soft); border-radius: 6px; padding: .1em .35em; overflow-wrap: anywhere; }
  pre { background: var(--soft); padding: .9rem 1rem; border-radius: 12px; overflow-x: auto; }
  pre code { background: none; padding: 0; }
  pre.wrap { white-space: pre-wrap; overflow-wrap: anywhere; }
  .sr { position: absolute; width: 1px; height: 1px; overflow: hidden; clip-path: inset(50%); white-space: nowrap; }
  .logo-ai { width: 1.5rem; height: 1.5rem; flex: none; fill: currentColor; }
  .logo-ai.claude { fill: #d97757; }
  .logo-ai.mistral { fill: #fa520f; }
  .logo-ai.gemini { fill: #8e75b2; }
  .assistants { list-style: none; padding: 0; margin: 1.5rem 0; background: var(--surface); border: 1px solid var(--line); border-radius: var(--radius); box-shadow: var(--shadow); }
  .assistants li { display: flex; align-items: center; gap: 1rem; padding: 1rem 1.25rem; border-bottom: 1px solid var(--line); }
  .assistants li:last-child { border-bottom: 0; }
  .assistants .mark { display: inline-flex; width: 1.6rem; justify-content: center; flex: none; }
  .assistants .mark .ic { width: 1.5rem; height: 1.5rem; }
  .assistants .who-ai { flex: 1; min-width: 0; display: grid; gap: .1rem; line-height: 1.4; overflow-wrap: break-word; }
  .assistants .who-ai .line { display: flex; flex-wrap: wrap; align-items: center; gap: .15rem .6rem; }
  .assistants .who-ai .muted { font-size: .9rem; display: -webkit-box; -webkit-box-orient: vertical; -webkit-line-clamp: 2; overflow: hidden; }
  .assistants button { flex: none; min-width: 7rem; min-height: 44px; }
  .badge.on { background: var(--ok-soft); color: var(--ok); white-space: nowrap; }
  @media (max-width: 359px) { .assistants li { gap: .6rem; padding: .9rem .8rem; } .assistants button { min-width: 0; padding: .3rem .7rem; } }
  .phone-only { display: none; font-weight: 600; }
  @media (max-width: 700px) and (pointer: coarse) { .phone-only { display: block; } }
  body:has(dialog.sheet[open]) { overflow: hidden; }
  dialog.sheet { width: min(34rem, calc(100vw - 2rem)); max-width: none; max-height: calc(100dvh - 2rem); padding: 0; border: 1px solid var(--line); border-radius: 18px; background: var(--surface); color: var(--ink); box-shadow: 0 24px 60px -12px rgba(0,0,0,.4); overflow-y: auto; overscroll-behavior: contain; }
  dialog.sheet::backdrop { background: rgba(0,0,0,.5); }
  .sheet-in { padding: 1.5rem; }
  .sheet-head { display: flex; align-items: center; justify-content: space-between; gap: 1rem; margin-bottom: .5rem; }
  .sheet-head h2:focus { outline: none; }
  .sheet-head h2 { display: flex; align-items: center; gap: .7rem; margin: 0; }
  .sheet-head .close { margin: -.5rem -.6rem -.5rem 0; width: 44px; min-height: 44px; padding: 0; flex: none; background: none; border: 0; box-shadow: none; color: var(--muted); }
  .sheet-head .close:hover { background: var(--soft); color: var(--ink); }
  .steps { list-style: none; counter-reset: step; padding: 0; margin: 1.25rem 0; display: grid; grid-template-columns: minmax(0, 1fr); gap: .9rem; }
  .steps pre { white-space: pre-wrap; overflow-wrap: anywhere; }
  .steps li { counter-increment: step; display: flex; gap: .8rem; }
  .steps li::before { content: counter(step); flex: none; width: 1.6rem; height: 1.6rem; border-radius: 50%; background: var(--soft); color: var(--muted); font-size: .82rem; font-weight: 600; display: grid; place-items: center; }
  .steps li > div { flex: 1; min-width: 0; }
  .sheet .go { display: flex; flex-wrap: wrap; align-items: center; gap: .6rem 1.2rem; margin: 1.25rem 0 0; }
  .sheet .go .btn, .sheet .go button { margin: 0; }
  .sheet .go .logo-ai { width: 1.2rem; height: 1.2rem; fill: currentColor; }
  .sheet .small:not(button) { font-size: .88rem; }
  .accesses { list-style: none; padding: 0; margin: 1rem 0; }
  .accesses li { display: flex; flex-wrap: wrap; align-items: center; gap: .6rem 1rem; padding: .9rem 0; border-top: 1px solid var(--line); }
  .accesses li > div { flex: 1 1 14rem; min-width: 0; display: grid; overflow-wrap: anywhere; }
  .accesses span { color: var(--muted); font-size: .9rem; }
  .accesses form { margin: 0; }
  .accesses button.small { min-height: 44px; }
  .accesses button.danger { min-height: 44px; background: transparent; color: var(--bad); border: 1px solid var(--bad); }
  details.again { border-top: 1px solid var(--line); }
  details.again > summary { cursor: pointer; font-weight: 600; min-height: 48px; display: flex; align-items: center; justify-content: space-between; }
  details.again > summary::-webkit-details-marker { display: none; }
  details.again > summary::after { content: "+"; color: var(--muted); font-size: 1.3rem; font-weight: 400; }
  details.again[open] > summary::after { content: "−"; }
  .keys { margin-top: 2.5rem; }
  .keys-head { display: flex; flex-wrap: wrap; align-items: flex-start; justify-content: space-between; gap: .6rem 1.5rem; }
  .keys-head > div { flex: 1 1 18rem; }
  .keys-head h2 { margin: 0; font-size: 1.05rem; }
  .keys-head p { margin: .2rem 0 .6rem; font-size: .92rem; }
  .keys-head button { min-height: 44px; }
  .key-list { margin: .8rem 0 1.2rem; box-shadow: none; }
  .key-list li { padding: .7rem 1.25rem; }
  .key-list strong { font-weight: 500; }
  .key-list .who-ai .muted { display: block; }
  .key-end, .key-actions { display: flex; flex-wrap: wrap; gap: .6rem; align-items: stretch; }
  .key-end input { flex: 1 1 9rem; min-width: 0; margin: 0; }
  .key-end button, .key-actions button { margin: 0; min-height: 44px; }
  .key-actions { margin-top: 1.5rem; padding-top: 1.25rem; border-top: 1px solid var(--line); }
  .key-actions form { margin: 0; }
  .key-actions button.danger { background: transparent; color: var(--bad); border: 1px solid var(--bad); }
  .copy-row { display: flex; gap: .6rem; align-items: stretch; margin: .8rem 0; }
  .copy-row pre { flex: 1; min-width: 0; margin: 0; }
  .copy-row button { margin: 0; flex: none; min-height: 44px; min-width: 6.5rem; padding: .4rem 1rem; align-self: center; }
  @media (max-width: 560px) { .copy-row { flex-direction: column; } .copy-row button { align-self: stretch; } }
  .warn { border-left: 4px solid var(--warn); padding: .2rem 0 .2rem .9rem; }
  ul { padding-left: 1.2rem; }
  :focus-visible { outline: 3px solid var(--accent); outline-offset: 2px; border-radius: 6px; }
  .skip { position: absolute; left: -999px; top: 0; }
  .skip:focus { left: 1rem; top: 1rem; z-index: 30; background: var(--surface); color: var(--ink); padding: .5rem .75rem; border-radius: 12px; box-shadow: 0 2px 8px rgba(0,0,0,.2); }
  .chips { display: flex; flex-wrap: wrap; gap: .4rem; margin: .6rem 0; }
  .chip { display: inline-flex; align-items: center; min-height: 34px; padding: .1rem .8rem; border: 1px solid var(--line); border-radius: 999px; text-decoration: none; background: var(--surface); color: inherit; }
  a.chip:hover { background: var(--soft); }
  .feed-views { margin: .3rem 0 1rem; }
  .chip-count { margin-left: .4rem; opacity: .65; font-size: .85em; font-variant-numeric: tabular-nums; }
  a.chip[aria-current="true"] { background: var(--hl); color: var(--hl-ink); border-color: transparent; font-weight: 600; }
  ul.notes { list-style: none; padding: 0; margin: .5rem 0; background: var(--surface); border: 1px solid var(--line); border-radius: var(--radius); box-shadow: var(--shadow); overflow: hidden; }
  ul.notes li { padding: .85rem 1.1rem; border-bottom: 1px solid var(--line); }
  ul.notes li:last-child { border-bottom: 0; }
  ul.notes a { font-weight: 600; text-decoration: none; color: var(--ink); }
  ul.notes a:hover { color: var(--accent); }
  ul.notes .excerpt { display: block; color: var(--muted); font-size: .92em; }
  details.pinned { border: 1px solid var(--line); border-radius: 14px; padding: .25rem 1rem; margin: 1rem 0; background: var(--surface); }
  details.pinned > summary { cursor: pointer; font-weight: 600; min-height: 44px; display: flex; align-items: center; gap: .5rem; }
  ul.pins li { display: flex; gap: .75rem; align-items: flex-start; justify-content: space-between; }
  ul.pins li > div { min-width: 0; }
  form.pin { margin: 0; }
  form.pin button { min-height: 44px; }
  a.touch { display: inline-flex; align-items: center; min-height: 44px; }
  .bento { display: grid; grid-template-columns: repeat(auto-fit, minmax(16rem, 1fr)); gap: 1rem; }
  .bento-card { display: block; border: 1px solid var(--line); border-radius: var(--radius); padding: 1.25rem; background: var(--surface); box-shadow: var(--shadow); }
  a.tile { text-decoration: none; color: inherit; }
  a.tile:hover { border-color: var(--accent); }
  a.tile strong { display: flex; align-items: center; gap: .6rem; }
  .bento-card.disabled { background: var(--soft); border-style: dashed; box-shadow: none; }
  .bento-card.disabled strong, .bento-card.disabled p, .bento-card.disabled li, .bento-card.disabled .soon { color: var(--muted); }
  .bento-card.chosen { outline: 2px solid var(--ink); }
  .bento-wide { grid-column: 1 / -1; }
  .setup-storage .bento { grid-template-columns: repeat(auto-fit, minmax(min(100%, 16rem), 1fr)); }
  .setup-storage label.bento-wide:has(> input[type=radio]) { display: block; }
  .badge { font-size: .72rem; font-weight: 600; background: var(--hl); color: var(--hl-ink); border-radius: 999px; padding: .1rem .6rem; }
  .soon { font-size: .8rem; color: var(--muted); font-style: italic; }
  .pros li::marker { content: "✓ "; color: var(--ok); }
  .cons li::marker { content: "✗ "; color: var(--bad); }
  .table-wrap { max-width: 100%; overflow-x: auto; }
  table { width: 100%; border-collapse: collapse; font-size: .92em; }
  table[border] { border: 0; }
  th, td { text-align: left; vertical-align: top; padding: .65rem .6rem; border: 0; border-bottom: 1px solid var(--line); }
  th { font-size: .8rem; font-weight: 600; color: var(--muted); text-transform: none; border-bottom: 2px solid var(--line); }
  td form { margin: 0; }
  td input[type=text] { min-height: 36px; width: 9rem; max-width: 100%; }
  .keys-table td .actions { display: flex; flex-direction: column; align-items: flex-start; gap: .3rem; }
  .keys-table td .dates { display: grid; gap: .15rem; white-space: nowrap; }
  .keys-table td .dates span, .keys-table td .dates b { font-size: .85rem; }
  .keys-table td .dates b { font-weight: 600; color: var(--muted); }
  @media (max-width: 40rem) {
    .cards-table, .cards-table tbody, .cards-table tr, .cards-table td { display: block; width: 100%; }
    .cards-table thead { position: absolute; left: -9999px; width: 1px; height: 1px; overflow: hidden; }
    .cards-table tr { border: 1px solid var(--line); border-radius: var(--radius); background: var(--surface); padding: .35rem .2rem; margin: .7rem 0; }
    .cards-table td { border: 0; padding: .3rem .6rem; }
    .cards-table td[data-label]::before { content: attr(data-label); display: block; font-size: .75rem; font-weight: 600; color: var(--muted); }
    .keys-table td .dates { white-space: normal; }
  }
  img, input, select, textarea, button { max-width: 100%; }
  div.note.md { overflow-wrap: anywhere; word-break: break-word; background: var(--surface); border: 1px solid var(--line); padding: 1.25rem 1.5rem; font-size: 1.02rem; line-height: 1.7; border-radius: var(--radius); }
  .empty { background: var(--surface); border: 1px dashed var(--line); border-radius: var(--radius); padding: 1.5rem; color: var(--muted); }
  .empty strong { color: var(--ink); }
  .alert { border: 1px solid var(--line); border-left-width: 4px; border-radius: 12px; padding: .7rem 1rem; background: var(--surface); margin: 1rem 0; }
  .alert.ok { border-left-color: var(--ok); }
  .alert.warn { border-left-color: var(--warn); }
  .alert.bad { border-left-color: var(--bad); }
  ::placeholder { color: var(--muted); opacity: .8; }
  .ic { width: 1.15rem; height: 1.15rem; flex: none; fill: none; stroke: currentColor; stroke-width: 1.8; stroke-linecap: round; stroke-linejoin: round; }
  /* En-tête : marque, onglets, recherche, bulle du compte (Loculus ID). */
  .top { position: sticky; top: 0; z-index: 20; background: var(--glass); -webkit-backdrop-filter: saturate(180%) blur(16px); backdrop-filter: saturate(180%) blur(16px); border-bottom: 1px solid var(--line); }
  .top .bar { display: flex; align-items: center; gap: 1.25rem; max-width: 76rem; margin: 0 auto; padding: 0 1.25rem; height: 3.5rem; }
  .brand { display: inline-flex; align-items: center; gap: .5rem; font-weight: 650; font-size: 1.05rem; letter-spacing: -.01em; text-decoration: none; color: var(--ink); flex: none; }
  .brand .logo { width: 1.8rem; height: 1.8rem; image-rendering: pixelated; }
  /* Le choix entre les vues d un projet : des pastilles entieres qui passent a la ligne
     plutot que des mots coupes, sur toutes les pages qui l affichent. */
  .cm-switch { display: inline-flex; flex-wrap: wrap; max-width: 100%; border: 1px solid var(--line); border-radius: 999px; overflow: hidden; }
  .cm-switch a { display: inline-flex; align-items: center; min-height: 42px; padding: 0 .8rem; font-size: .95rem; color: var(--ink); text-decoration: none; white-space: nowrap; flex: none; }
  .cm-switch a[aria-current] { background: var(--md-secondary-container); color: var(--md-on-primary-container); box-shadow: inset 0 0 0 1px var(--line-strong); }
  /* Au bord du selecteur, l'onglet reprend l'arrondi du cadre : sinon son contour,
     reste rectangulaire, disparait dans la courbe. */
  .cm-switch a:first-child { border-top-left-radius: 999px; border-bottom-left-radius: 999px; }
  .cm-switch a:last-child { border-top-right-radius: 999px; border-bottom-right-radius: 999px; }
  @media (max-width: 420px) { .cm-switch a { padding: 0 .5rem; font-size: .9rem; } }
  nav.tabs { display: flex; align-items: stretch; gap: .25rem; height: 100%; flex: 1 0 auto; min-width: 0; }
  nav.tabs a { position: relative; display: inline-flex; align-items: center; gap: .45rem; padding: 0 .7rem; text-decoration: none; font-weight: 550; font-size: .94rem; color: var(--muted); white-space: nowrap; }
  nav.tabs a .ic { width: 1.05rem; height: 1.05rem; }
  nav.tabs a:hover { color: var(--ink); }
  nav.tabs a[aria-current="page"] { color: var(--ink); }
  nav.tabs a[aria-current="page"]::after { content: ""; position: absolute; left: .7rem; right: .7rem; bottom: -1px; height: 2px; border-radius: 2px; background: var(--accent); }
  .find { flex: 0 1 17rem; min-width: 0; margin: 0; }
  .find input { height: 2.25rem; min-height: 0; border-radius: 10px; border-color: transparent; background-color: var(--soft); padding: .3rem .8rem .3rem 2.1rem; font-size: .94rem; background-image: url("data:image/svg+xml,%3Csvg xmlns='http://www.w3.org/2000/svg' viewBox='0 0 24 24' fill='none' stroke='%238e8e93' stroke-width='2.2' stroke-linecap='round'%3E%3Ccircle cx='11' cy='11' r='6.5'/%3E%3Cpath d='m20 20-4.2-4.2'/%3E%3C/svg%3E"); background-repeat: no-repeat; background-position: .7rem center; background-size: 1rem; }
  .find input:focus { background-color: var(--surface); border-color: var(--accent); outline: none; box-shadow: 0 0 0 3px var(--hl); }
  .acct { position: relative; flex: none; }
  .acct > summary { list-style: none; cursor: pointer; display: flex; align-items: center; justify-content: center; width: 2.75rem; height: 2.75rem; border-radius: 999px; }
  .acct > summary::-webkit-details-marker { display: none; }
  .avatar { display: inline-flex; align-items: center; justify-content: center; width: 2rem; height: 2rem; border-radius: 999px; background: var(--md-primary-container); color: var(--md-on-primary-container); font-weight: 700; font-size: .9rem; letter-spacing: 0; flex: none; }
  .avatar.lg { width: 2.6rem; height: 2.6rem; font-size: 1.1rem; }
  .acct > summary:hover .avatar, .acct[open] > summary .avatar, .acct[data-current] > summary .avatar { box-shadow: 0 0 0 3px var(--hl); }
  .acct-menu { position: absolute; right: 0; top: calc(100% + .4rem); width: 16.5rem; background: var(--surface); border: 1px solid var(--line); border-radius: 14px; box-shadow: 0 12px 32px -8px rgba(0,0,0,.25); padding: .4rem; z-index: 30; }
  .acct-id { display: flex; align-items: center; gap: .7rem; padding: .6rem .6rem .7rem; border-bottom: 1px solid var(--line); margin-bottom: .3rem; }
  .acct-id div { display: grid; min-width: 0; line-height: 1.3; }
  .acct-id strong { font-weight: 650; overflow: hidden; text-overflow: ellipsis; white-space: nowrap; }
  .acct-id div span { font-size: .8rem; color: var(--muted); }
  .acct-menu a, .acct-out { display: flex; align-items: center; gap: .65rem; width: 100%; min-height: 2.6rem; margin: 0; padding: 0 .6rem; border-radius: 9px; text-decoration: none; color: var(--ink); font: inherit; font-size: .94rem; font-weight: 500; background: none; border: 0; justify-content: flex-start; cursor: pointer; }
  .acct-menu a:hover, .acct-out:hover { background: var(--soft); opacity: 1; }
  .acct-menu a[aria-current="page"] { color: var(--accent); }
  .acct-menu form { margin: .3rem 0 0; padding-top: .3rem; border-top: 1px solid var(--line); }
  .acct-out { color: var(--bad); }
  /* Écran moyen : les onglets passent sur une deuxième bande. */
  @media (max-width: 64rem) and (min-width: 40.01rem) {
    .top .bar { flex-wrap: wrap; height: auto; padding-top: .45rem; row-gap: 0; }
    .find { margin-left: auto; }
    nav.tabs { order: 3; flex: 1 1 100%; height: 2.6rem; margin: 0 -.7rem; overflow-x: auto; scrollbar-width: none; }
  }
  @media (64rem < width <= 76rem) { nav.tabs a .ic { display: none; } }
  /* Téléphone : une seule bande en haut (marque, recherche, bulle), barre d'onglets fixe en bas, comme une app iOS. */
  @media (max-width: 40rem) {
    /* Sans flou ici : un backdrop-filter ferait de l en-tête le repère de la barre fixe du bas. */
    .top { -webkit-backdrop-filter: none; backdrop-filter: none; background: var(--surface); }
    .top .bar { gap: .6rem; padding: 0 .75rem; height: 3.25rem; }
    .brand span { display: none; }
    .find { flex: 1 1 auto; }
    .find input, .acct-menu a, .acct-out { min-height: 2.75rem; }
    nav.tabs { position: fixed; left: 0; right: 0; bottom: 0; height: auto; z-index: 20; justify-content: space-around; gap: 0; padding: .3rem .45rem calc(.3rem + env(safe-area-inset-bottom)); background: var(--glass); -webkit-backdrop-filter: saturate(180%) blur(16px); backdrop-filter: saturate(180%) blur(16px); border-top: 1px solid var(--line); }
    nav.tabs { flex-wrap: wrap; }
    nav.tabs a { flex: 1 1 auto; flex-direction: column; gap: .15rem; padding: .25rem .35rem; min-height: 3rem; font-size: .68rem; font-weight: 550; justify-content: center; text-align: center; line-height: 1.15; white-space: nowrap; overflow-wrap: normal; }
    nav.tabs a .ic { width: 1.45rem; height: 1.45rem; stroke-width: 1.9; }
    nav.tabs a[aria-current="page"] { color: var(--accent); }
    nav.tabs a[aria-current="page"]::after { display: none; }
    main { padding-bottom: calc(6rem + env(safe-area-inset-bottom)); }
    .acct-menu { position: fixed; left: .75rem; right: .75rem; top: 3.6rem; width: auto; }
  }
  /* Liste de lignes cliquables (Tables…) : une carte, des lignes séparées, comme une liste iOS. */
  ul.rowlist { list-style: none; padding: 0; margin: 1rem 0; background: var(--surface); border: 1px solid var(--line); border-radius: var(--radius); overflow: hidden; box-shadow: var(--shadow); }
  ul.rowlist li + li { border-top: 1px solid var(--line); }
  ul.rowlist li > a { display: flex; align-items: center; gap: .85rem; padding: .8rem 1rem; min-height: 44px; color: var(--ink); text-decoration: none; }
  ul.rowlist li > a:hover { background: var(--soft); }
  ul.rowlist li > a::after { content: "›"; margin-left: auto; color: var(--muted); font-size: 1.3rem; line-height: 1; }
  .rl-icon { display: inline-flex; align-items: center; justify-content: center; width: 2.1rem; height: 2.1rem; border-radius: 9px; background: var(--hl); color: var(--accent); flex: none; }
  .rl-icon .ic { width: 1.1rem; height: 1.1rem; }
  .rl-text { display: grid; min-width: 0; line-height: 1.35; }
  .rl-text strong { font-weight: 600; }
  .rl-text span { font-size: .85rem; color: var(--muted); overflow: hidden; text-overflow: ellipsis; white-space: nowrap; }
  ul.rowlist li.muted { padding: 1rem; }
  /* Liens de liste et de tableau : cible d'au moins 24 px (44 px sur téléphone). Sans priorité, les styles de classe gardent la main. */
  :where(main li > a:first-child, main td > a:first-child) { display: inline-block; padding: .2rem 0; }
  /* Jour précédent, aujourd'hui, jour suivant : une rangée de commandes, pas un lien dans une phrase. */
  .daynav { display: flex; flex-wrap: wrap; align-items: center; gap: .5rem; }
  .daynav a { display: inline-flex; align-items: center; min-height: 2.25rem; padding: 0 .9rem; border-radius: 999px; background: var(--soft); color: var(--ink); font-weight: 550; font-size: .92rem; text-decoration: none; white-space: nowrap; }
  .daynav a:hover { background: var(--hl); color: var(--hl-ink); }
  /* Mémoire : arbre + contenu */
  .mem { display: grid; grid-template-columns: 19rem minmax(0, 1fr); gap: 2.5rem; align-items: start; }
  .tree-wrap { position: sticky; top: 1rem; }
  .tree-box { background: var(--surface); border: 1px solid var(--line); border-radius: var(--radius); padding: .6rem .8rem; box-shadow: var(--shadow); }
  .tree-title { font-weight: 650; min-height: 40px; display: flex; align-items: center; gap: .55rem; margin: 0; }
  .tree { position: relative; max-height: 70vh; overflow-y: auto; padding-bottom: .5rem; }
  .tree ul { list-style: none; padding-left: 0; margin: 0; }
  .tree ul ul { padding-left: .9rem; border-left: 1px solid var(--line); margin-left: .45rem; }
  .tree li { margin: 0; }
  .tree a { text-decoration: none; color: var(--ink); display: inline-flex; align-items: center; min-height: 32px; overflow-wrap: anywhere; border-radius: 8px; padding: 0 .3rem; }
  .tree a:hover { background: var(--soft); }
  .tree a[aria-current="page"] { font-weight: 650; background: var(--hl); color: var(--hl-ink); }
  .count { font-size: .72rem; color: var(--muted); background: var(--soft); border-radius: 999px; padding: 0 .5rem; margin-left: .35rem; flex: none; }
  /* Arbre : ligne = étiquette (une ligne, pointillés si trop longue) + compteur à droite. */
  .tree li { display: flex; align-items: center; flex-wrap: wrap; }
  /* Base nulle : la largeur du libellé ne pousse jamais le compteur à la ligne, quelle que soit la taille d'écran. */
  .tree li > a { flex: 1 1 0%; min-width: 0; }
  .tree li > .count { margin-left: .35rem; }
  .tree li > a .t { display: block; min-width: 0; overflow: hidden; text-overflow: ellipsis; white-space: nowrap; }
  .tree li > ul { flex-basis: 100%; min-width: 0; }
  /* Tiroir des espaces : titre cliquable sur mobile, simple titre sur bureau. */
  .tree-drawer summary { list-style: none; cursor: default; }
  .tree-drawer summary::-webkit-details-marker { display: none; }
  @media (min-width: 60.01rem) { .tree-drawer summary { pointer-events: none; } }
  /* Bureau : en-tête « Espaces » opaque, liste qui s'arrête toujours sur une ligne entière.
     Hauteur de la liste = nombre entier de lignes de 32 px (+ la marge du bas), de sorte que
     même la fin de la liste ne laisse aucune ligne coupée sous l'en-tête. */
  @media (min-width: 60.01rem) {
    .tree-title { position: sticky; top: 0; z-index: 1; background: var(--surface); }
    .tree { max-height: calc(round(down, 70vh - .5rem, 32px) + .5rem); scroll-snap-type: y mandatory; }
    .tree li > a { scroll-snap-align: start; }
  }
  .crumbs { font-size: .9rem; color: var(--muted); margin: 0 0 .5rem; }
  .crumbs a { color: var(--muted); }
  .note-home-head { display: flex; flex-wrap: wrap; align-items: center; justify-content: space-between; gap: .4rem .8rem; }
  .note-home-head h1 { font-size: clamp(1.45rem, 1.1rem + 1.5vw, 2.75rem); line-height: 1.15; letter-spacing: -.025em; margin: 0; }
  .grad { background: linear-gradient(94deg, var(--grad-a), var(--grad-b)); -webkit-background-clip: text; background-clip: text; color: transparent; }
  .note-fab, .note-feed {
    --journal-primary: #50418a; --journal-primary-container: #e8ddff; --journal-on-primary-container: #22144b;
    --journal-container-low: #f7f3fa; --journal-container: #efebf4; --journal-on-surface: #211e28;
    --journal-on-variant: #504b5a; --journal-chip: #ebe4f4;
  }
  @media (prefers-color-scheme: dark) {
    .note-fab, .note-feed {
      --journal-primary: #d3bfff; --journal-primary-container: #44346f; --journal-on-primary-container: #eee3ff;
      --journal-container-low: #211e28; --journal-container: #2b2634; --journal-on-surface: #eee8f5;
      --journal-on-variant: #cdc3d5; --journal-chip: #383042;
    }
  }
  .top .note-fab {
    margin: 0; padding: 0 .7rem; min-width: 44px; min-height: 44px; flex: none; border: 0; border-radius: 14px;
    background: var(--journal-primary-container); color: var(--journal-on-primary-container);
    box-shadow: 0 2px 6px #0003; font-size: .875rem; line-height: 1.2;
  }
  .stats { display: grid; grid-template-columns: repeat(auto-fit, minmax(9.5rem, 1fr)); gap: .75rem; margin: 1.5rem 0; }
  .stat { display: flex; flex-direction: column; background: var(--surface); border: 1px solid var(--line); border-radius: var(--radius); padding: 1rem 1.15rem; box-shadow: var(--shadow); color: var(--muted); }
  .stat strong { font-size: 1.9rem; line-height: 1.15; color: var(--ink); letter-spacing: -.02em; margin-top: .5rem; }
  .stat-ico { display: inline-flex; align-items: center; justify-content: center; width: 2.3rem; height: 2.3rem; border-radius: .85rem; flex: none; }
  .stat-ico .ic { width: 1.25rem; height: 1.25rem; }
  .c-coral { background: var(--coral-soft); color: var(--coral); }
  .c-blue { background: var(--blue-soft); color: var(--blue); }
  .c-green { background: var(--green-soft); color: var(--green); }
  .c-purple { background: var(--purple-soft); color: var(--purple); }
  /* Listes de notes : titre sur une ligne, points de suspension s'il est trop long ; aperçu sur deux lignes au plus. */
  ul.notes li > a, ul.notes li > div > a { display: flex; align-items: center; min-width: 0; max-width: 100%; }
  ul.notes .nt { display: block; flex: 1 1 auto; min-width: 0; overflow: hidden; text-overflow: ellipsis; white-space: nowrap; }
  ul.notes .excerpt { overflow: hidden; display: -webkit-box; -webkit-line-clamp: 2; -webkit-box-orient: vertical; overflow-wrap: anywhere; }
  ul.notes li:has(> a:hover) { background: var(--soft); }
  .note-feed { margin-top: .5rem; }
  .mem-main .note-feed h2 { margin: 0; font-size: 1.25rem; line-height: 1.4; }
  .note-feed .note-date-hint { margin: 0; color: var(--journal-on-variant); font-size: .8125rem; }
  .note-feed .note-day { margin: 1rem 0 .45rem; font-size: 1rem; line-height: 1.4; color: var(--journal-primary); }
  .note-feed .note-edition {
    list-style: none; margin: 0; padding: 0; gap: .65rem;
    grid-template-columns: minmax(0, 1fr);
  }
  @media (min-width: 40.01rem) {
    .note-feed .note-edition { grid-template-columns: repeat(2, minmax(0, 1fr)); }
  }
  .note-feed .note-edition > li { min-width: 0; border-radius: 16px; }
  .note-feed .note-edition > li:first-child { grid-column: 1 / -1; }
  .note-feed .note-edition > li > a {
    display: flex; flex-direction: column; align-items: stretch; gap: .45rem;
    height: 100%; min-height: 44px; padding: .8rem; border: 0; border-radius: inherit;
    background: var(--journal-container-low); color: var(--journal-on-surface);
    text-decoration: none; line-height: 1.4; overflow-wrap: anywhere;
  }
  .note-feed .note-edition > li:nth-child(3n + 2) > a { background: var(--journal-container); }
  .note-feed .note-edition > li:first-child > a {
    padding: 1rem; background: var(--journal-primary-container); color: var(--journal-on-primary-container);
  }
  .note-feed .note-edition > li > a:hover .note-title { text-decoration: underline; text-underline-offset: .15em; }
  .note-feed .note-title { margin: 0; font-size: 1rem; line-height: 1.35; font-weight: 650; }
  .note-feed li:first-child .note-title { font-size: clamp(1.375rem, 1rem + 1.4vw, 2rem); line-height: 1.15; }
  .note-feed .note-meta { color: var(--journal-on-variant); font-size: .75rem; }
  .note-feed li:first-child .note-meta { color: inherit; }
  .note-feed .note-preview {
    margin: 0; font-size: .875rem; overflow: hidden;
    display: -webkit-box; -webkit-line-clamp: 2; -webkit-box-orient: vertical;
  }
  .note-feed li:first-child .note-preview { -webkit-line-clamp: 3; }
  .note-feed .note-tags { display: flex; flex-wrap: wrap; gap: .3rem; padding: 0; margin: auto 0 0; }
  .note-feed .note-tag {
    max-width: 100%; padding: .13rem .5rem; border-radius: 8px; background: var(--journal-chip);
    color: var(--journal-on-variant); font-size: .75rem; line-height: 1.4;
  }
  .note-feed .day-word { font-size: 1.2rem; font-weight: 700; color: var(--journal-on-surface); margin-right: .2rem; }
  .note-feed .day-empty { display: flex; flex-wrap: wrap; align-items: center; justify-content: space-between; gap: .6rem; padding: .8rem 1rem; border: 1px dashed var(--line); border-radius: 16px; }
  .note-feed .day-empty p { margin: 0; }
  .note-feed .day-objects { list-style: none; margin: 0 0 .65rem; padding: 0; display: grid; grid-template-columns: repeat(auto-fill, minmax(min(100%, 11.5rem), 1fr)); gap: .65rem; }
  @media (max-width: 40rem) { .note-feed .day-objects { grid-template-columns: repeat(2, minmax(0, 1fr)); } }
  .note-feed .day-objects > li { min-width: 0; margin: 0; }
  .note-feed .day-objects a { display: flex; flex-direction: column; align-items: stretch; gap: .3rem; height: 100%; min-width: 0; box-sizing: border-box; padding: .5rem; border-radius: 16px; background: var(--journal-container-low); color: var(--journal-on-surface); text-decoration: none; line-height: 1.35; }
  .note-feed .day-objects a:hover .obj-name { text-decoration: underline; text-underline-offset: .15em; }
  .note-feed .day-objects a:focus-visible { outline: 3px solid var(--journal-primary); outline-offset: -3px; }
  .note-feed .obj-visual { display: block; width: 100%; height: auto; aspect-ratio: 16 / 10; box-sizing: border-box; border-radius: 10px; overflow: hidden; background: var(--journal-container); }
  .note-feed img.obj-visual { object-fit: cover; }
  .note-feed img.obj-visual.obj-top { object-position: top; }
  .note-feed .obj-plain { display: flex; align-items: center; justify-content: center; font-weight: 700; color: var(--journal-on-variant); }
  .note-feed .obj-table { display: flex; flex-direction: column; justify-content: flex-start; padding: .35rem .5rem; font-size: .6875rem; }
  .note-feed .obj-row { display: grid; grid-auto-flow: column; grid-auto-columns: minmax(0, 1fr); gap: .4rem; padding: .12rem 0; border-bottom: 1px solid var(--line); }
  .note-feed .obj-row > span { white-space: nowrap; overflow: hidden; text-overflow: ellipsis; }
  .note-feed .obj-row.head { font-weight: 700; }
  .note-feed .obj-kind { align-self: flex-start; padding: .05rem .45rem; border-radius: 6px; background: var(--journal-chip); color: var(--journal-on-variant); font-size: .6875rem; font-weight: 700; }
  .note-feed .obj-name, .note-feed .obj-meta { white-space: nowrap; overflow: hidden; text-overflow: ellipsis; }
  .note-feed .obj-name { font-size: .875rem; font-weight: 650; }
  .note-feed .obj-meta { font-size: .75rem; color: var(--journal-on-variant); }
  .note-feed .day-more a { justify-content: center; align-items: center; min-height: 44px; font-weight: 650; text-align: center; }
  html:has(.note-home-head) { scroll-padding-block-start: 4.5rem; }
  @media (max-width: 23.4rem), (40rem < width <= 76rem) {
    .top .note-fab span { display: none; }
  }
  @media (max-width: 40rem) {
    html:has(.note-home-head) { scroll-padding-block-end: calc(4rem + env(safe-area-inset-bottom)); }
  }
  @media (min-width: 60.01rem) {
    .mem:has(.note-home-head) .tree-wrap { top: 4.5rem; }
  }
  @media (40rem < width <= 64rem) {
    .mem:has(.note-home-head) .tree-wrap { top: 6.5rem; }
    html:has(.note-home-head) { scroll-padding-block-start: 6.5rem; }
  }
  .note-feed li:focus-visible, .note-feed .note-edition > li > a:focus-visible {
    outline: 3px solid var(--journal-primary); outline-offset: -3px;
  }
  .note-feed .note-resume-date { display: none; }
  .note-feed li[data-feed-resume] .note-resume-date, .note-feed li:focus .note-resume-date { display: inline; }
  .note-feed [role="status"]:not([data-visible]) { position: absolute; clip-path: inset(50%); width: 1px; height: 1px; overflow: hidden; }
  .note-feed [role="status"][data-visible] { padding: .6rem .8rem; background: var(--journal-container); color: var(--journal-on-surface); border-radius: 12px; }
  .note-feed .btn { min-height: 44px; }
  body:has(.note-home-head) .find input::placeholder { color: var(--ink); opacity: 1; }
  .mem:has(.note-home-head) .tree-title .count { color: var(--ink); }
  @media (max-width: 60rem) {
    main:has(.note-home-head) { padding-top: .55rem; }
    .mem:has(.note-home-head) { gap: .6rem; }
    .mem:has(.note-home-head) .tree-box { padding-block: 0; }
  }
  @media (max-width: 22.5rem) {
    .note-feed .note-edition { grid-template-columns: minmax(0, 1fr); }
  }
  @media (min-width: 68rem) {
    /* Six colonnes, un motif de sept cartes qui se referme sans trou : 4+2, 2+2+2, 3+3.
       La derniere carte d'un jour prend la place qui reste sur sa ligne. */
    .note-feed .note-edition { grid-template-columns: repeat(6, minmax(0, 1fr)); grid-auto-flow: row dense; gap: .8rem; }
    .note-feed .note-edition > li { grid-column: span 2; }
    .note-feed .note-edition > li:nth-child(7n + 1) { grid-column: span 4; }
    .note-feed .note-edition > li:nth-child(7n + 6), .note-feed .note-edition > li:nth-child(7n) { grid-column: span 3; }
    .note-feed .note-edition > li:last-child:is(:nth-child(7n + 1), :nth-child(7n + 3), :nth-child(7n + 6)) { grid-column: 1 / -1; }
    .note-feed .note-edition > li:last-child:nth-child(7n + 4) { grid-column: span 4; }
    .note-feed .note-edition > li:is(:nth-child(7n + 1), :nth-child(7n + 6), :nth-child(7n), :last-child:nth-child(7n + 3), :last-child:nth-child(7n + 4)) > a { padding: 1rem; }
    .note-feed .note-edition > li:is(:nth-child(7n + 1), :nth-child(7n + 6), :nth-child(7n), :last-child:nth-child(7n + 3), :last-child:nth-child(7n + 4)) .note-title { font-size: 1.25rem; }
    .note-feed .note-edition > li:is(:nth-child(7n + 1), :nth-child(7n + 6), :nth-child(7n), :last-child:nth-child(7n + 3), :last-child:nth-child(7n + 4)) .note-preview { -webkit-line-clamp: 3; }
    .note-feed .note-edition > li:first-child .note-title { font-size: clamp(1.375rem, 1rem + 1.4vw, 2rem); }
    /* Texte en haut, etiquettes en bas : une carte plus haute que son texte garde un vide discret avant ses etiquettes. */
    .note-feed .note-edition > li > a { justify-content: flex-start; }
  }
  ul.pins li > div { flex: 1 1 auto; }
  /* Pages de la mémoire : titres compacts et libellés lisibles sur mobile. */
  .mem-main > h1 { font-size: clamp(1.9rem, 1.45rem + 1.7vw, 2.75rem); line-height: 1.1; letter-spacing: -.03em; font-weight: 700; margin: 0 0 .5rem; overflow-wrap: anywhere; }
  .meta { display: inline-flex; flex-wrap: wrap; align-items: center; gap: .3rem; margin: .2rem 0 .4rem; padding: .25rem .85rem; border-radius: 999px; background: var(--soft); font-size: .88rem; line-height: 1.45; }
  .search-summary { display: inline-block; max-width: 100%; overflow-wrap: anywhere; }
  /* Fil d'Ariane sur une ligne : le dernier niveau cède en premier, avec des points de suspension.
     Chaque niveau reste une cible tactile : le padding épaissit la zone sans toucher à l'ellipse. */
  .crumbs.trail { display: flex; align-items: baseline; gap: .35rem; white-space: nowrap; overflow: hidden; min-width: 0; }
  .crumbs.trail > a { flex: 0 1 auto; min-width: 1.5rem; overflow: hidden; text-overflow: ellipsis; padding: .45rem 0; }
  .crumbs.trail > a:first-child { flex: none; }
  .crumbs.trail > a:last-child { flex-shrink: 1000; min-width: min(8rem, 40%); }
  .crumbs.trail > .sep { flex: none; }
  .mem-main h2 { margin-top: 2rem; }
  .mem-main .chip .count { margin-left: .4rem; }
  a.chip[aria-current="true"] { background: var(--md-secondary-container); color: var(--md-on-primary-container); border-color: transparent; box-shadow: none; font-weight: 650; }
  span.chip { min-height: 28px; font-size: .85rem; background: var(--coral-soft); color: var(--coral); border-color: transparent; font-weight: 550; }
  details.pinned { box-shadow: var(--shadow); border-radius: var(--radius); }
  /* Lecture d'une note : texte dans une carte, historique en liste. */
  div.note.md { box-shadow: var(--shadow); margin: 1rem 0; }
  /* Texte d'une note en Markdown : titres, listes, citations, code, tableaux qui défilent dans la carte. */
  .md > :first-child { margin-top: 0; }
  .md > :last-child { margin-bottom: 0; }
  .md p { margin: .5rem 0; }
  .mem-main .md :is(h1, h2, h3, h4, h5, h6) { margin: 1.2em 0 .35em; line-height: 1.3; letter-spacing: -.01em; font-weight: 650; }
  .mem-main .md > :first-child { margin-top: 0; }
  .mem-main .md h1 { font-size: 1.45rem; }
  .mem-main .md h2 { font-size: 1.25rem; }
  .mem-main .md h3 { font-size: 1.1rem; }
  .mem-main .md :is(h4, h5, h6) { font-size: 1rem; }
  .md :is(ul, ol) { margin: .4rem 0; padding-left: 1.4rem; }
  .md li { margin: .15rem 0; }
  .md li > input[type=checkbox] { margin: 0 .45rem 0 0; vertical-align: middle; }
  .md ul:has(> li > input[type=checkbox]) { list-style: none; padding-left: .2rem; }
  .md a { color: var(--accent); }
  .md blockquote { margin: .6rem 0; padding: .1rem 0 .1rem 1rem; border-left: 3px solid var(--line-strong); color: var(--muted); }
  .md :not(pre) > code { background: var(--soft); padding: .1em .35em; border-radius: 6px; }
  .md pre { max-width: 100%; overflow-x: auto; white-space: pre; word-break: normal; overflow-wrap: normal; }
  /* Un mot de tableau reste entier : le tableau défile dans son cadre. */
  .md table { display: block; max-width: 100%; overflow-x: auto; border-collapse: collapse; margin: .6rem 0; word-break: normal; }
  .md table, .md table code { overflow-wrap: break-word; }
  .md hr { border: 0; border-top: 1px solid var(--line); margin: 1rem 0; }
  /* Épinglées : une ligne compacte, action en icône à droite. */
  ul.pins li { align-items: center; padding-top: .6rem; padding-bottom: .6rem; }
  ul.pins .excerpt { -webkit-line-clamp: 1; }
  .btn.icon-btn { width: 2.5rem; height: 2.5rem; min-height: 0; padding: 0; margin: 0; flex: none; color: var(--muted); border-color: transparent; }
  .btn.icon-btn:hover { color: var(--accent); }
  .btn.icon-btn .ic { width: 1.15rem; height: 1.15rem; }
  ul.pins form.pin button.icon-btn { min-height: 0; }
  .mem-main > form.pin button { margin-top: .4rem; min-height: 40px; padding: .35rem 1.1rem; font-size: .92rem; }
  ul.history { list-style: none; padding: 0; margin: .5rem 0 1rem; background: var(--surface); border: 1px solid var(--line); border-radius: var(--radius); box-shadow: var(--shadow); overflow: hidden; }
  ul.history li { margin: 0; padding: .6rem 1.1rem; border-bottom: 1px solid var(--line); color: var(--muted); font-size: .92rem; overflow-wrap: anywhere; }
  ul.history li:last-child { border-bottom: 0; }
  /* Nouvelle note : carte de formulaire, liste déroulante à flèche dessinée, bouton pilule. */
  .note-form .card { padding: 1.5rem 1.6rem; }
  .note-form .card > label:first-child { margin-top: 0; }
  .note-form select { -webkit-appearance: none; appearance: none; padding-right: 2.6rem; background-image: url("data:image/svg+xml,%3Csvg xmlns='http://www.w3.org/2000/svg' viewBox='0 0 24 24' fill='none' stroke='%238e8e93' stroke-width='2.2' stroke-linecap='round' stroke-linejoin='round'%3E%3Cpath d='m6 9 6 6 6-6'/%3E%3C/svg%3E"); background-repeat: no-repeat; background-position: right .85rem center; background-size: 1.1rem; text-overflow: ellipsis; }
  .note-form textarea { min-height: 12rem; resize: vertical; line-height: 1.55; }
  .note-form button[type=submit] { min-width: 12rem; margin-top: 1.4rem; }
  /* Connexion : carte centrée sous un grand titre. */
  .auth { max-width: 28rem; margin: 1.5rem auto 0; }
  .auth > h1 { font-size: clamp(2rem, 1.6rem + 1.6vw, 2.6rem); line-height: 1.1; letter-spacing: -.03em; font-weight: 700; }
  .auth-logo { display: block; width: 4rem; height: 4rem; margin: 0 auto 1.25rem; image-rendering: pixelated; filter: drop-shadow(0 6px 16px rgba(80,65,138,.25)); }
  .auth .card { border-radius: 20px; padding: 1.6rem 1.6rem 1.75rem; }
  .auth .card > h2:first-child { margin-top: 0; }
  .auth > p.muted { text-align: center; }
  .history li { margin: .3rem 0; }
  /* Réglages : colonne de navigation à gauche */
  .settings { display: grid; grid-template-columns: 15.5rem minmax(0, 1fr); gap: 2.5rem; align-items: start; }
  .side { position: sticky; top: 1rem; display: flex; flex-direction: column; gap: .15rem; }
  .side .group { font-size: .75rem; font-weight: 650; letter-spacing: .06em; text-transform: uppercase; color: var(--muted); padding: 0 .9rem; margin: 0 0 .4rem; }
  .side a { display: flex; align-items: center; gap: .65rem; min-height: 42px; padding: 0 .9rem; border-radius: 999px; text-decoration: none; color: var(--ink); font-weight: 500; }
  .side a:hover { background: var(--soft); }
  .side a[aria-current="page"] { background: var(--hl); color: var(--hl-ink); font-weight: 650; }
  .side-main { min-width: 0; }
  .side-main > h1:first-child { margin-top: 0; }
  fieldset { border: 0; padding: 0; margin: 1.1rem 0 .4rem; }
  legend { font-weight: 600; font-size: .95rem; padding: 0; margin-bottom: .3rem; }
  .scope-box { margin: .25rem 0 .75rem; }
  .picker { display: none; max-height: 18rem; overflow-y: auto; border: 1px solid var(--line); border-radius: 12px; padding: .5rem .8rem; background: var(--bg); margin: .4rem 0 .8rem; }
  .picker ul { list-style: none; padding-left: 1.1rem; margin: 0; }
  .picker > ul { padding-left: 0; }
  form:has(#access-some:checked) .picker { display: block; }
  /* Tableaux de bord */
  main:has(.dgrid), main:has(.dhome) { max-width: 76rem; }
  input[type=date], input[type=time] { display: block; width: 100%; padding: .65rem .8rem; min-height: 46px; font: inherit; line-height: 1.4; color: var(--ink); background: var(--bg); border: 1px solid var(--line); border-radius: 12px; -webkit-appearance: none; appearance: none; }
  input::-webkit-date-and-time-value { text-align: left; min-height: 1.4em; }
  .dgrid { display: flex; flex-wrap: wrap; gap: 1rem; margin-top: 1.25rem; align-items: stretch; }
  .dcard:has(> details:not([open])) { align-self: flex-start; }
  .dcard { flex: 1 1 100%; min-width: 0; margin: 0; background: var(--surface); border: 1px solid var(--line); border-radius: var(--radius); box-shadow: var(--shadow); padding: 1.1rem 1.25rem; scroll-margin-top: 1rem; }
  .dcard h2, .dcard .sub, .dcard .tl-k + span { overflow-wrap: anywhere; }
  .dcard .body { overflow-x: auto; }
  .dcard th { overflow-wrap: normal; }
  .dcard .body:has(table) { background: linear-gradient(to left, var(--surface) 30%, transparent) right / 2.5rem 100% no-repeat local, linear-gradient(to left, rgba(0,0,0,.35), transparent) right / 1rem 100% no-repeat scroll; }
  @media (max-width: 47.99rem) { .dcard th, .dcard td { padding-left: .3rem; padding-right: .3rem; font-size: .85rem; } }
  .dcard h2 { margin: 0 0 .15rem; font-size: 1.02rem; line-height: 1.35; }
  .dcard .sub { margin: 0; color: var(--muted); font-size: .88rem; line-height: 1.5; }
  .dcard .body { margin-top: .8rem; }
  .dcard summary { cursor: pointer; list-style: none; display: block; min-height: 44px; position: relative; padding-right: 2rem; }
  .dcard summary::-webkit-details-marker { display: none; }
  .dcard summary::after { content: "+"; position: absolute; right: 0; top: -.15rem; font-size: 1.5rem; color: var(--accent); }
  .dcard details[open] > summary::after { content: "−"; }
  @media (min-width: 48rem) { .w3 { flex: 1 1 15rem; } .w6 { flex: 2 1 24rem; } .w8 { flex: 3 1 32rem; } }
  .dhome { display: grid; grid-template-columns: repeat(auto-fill, minmax(min(17rem, 100%), 1fr)); grid-auto-flow: row dense; gap: 1rem; margin-top: 1.25rem; }
  .dtile { display: flex; flex-direction: column; gap: .5rem; min-width: 0; min-height: 11rem; padding: 1.15rem 1.25rem; background: var(--surface); border: 1px solid var(--line); border-radius: var(--radius); box-shadow: var(--shadow); color: inherit; text-decoration: none; overflow-wrap: anywhere; }
  .dtile:hover { border-color: var(--accent); }
  .dtile-head { display: flex; align-items: center; gap: .6rem; }
  .dtile.tasks { min-height: 0; }
  .kanban { align-items: flex-start; }
  .khead { position: relative; display: flex; flex-wrap: wrap; align-items: center; justify-content: space-between; gap: .5rem 1rem; }
  .khead h1 { margin: 0; min-width: 0; overflow-wrap: anywhere; }
  .kadd { margin-left: auto; }
  .kfolders .chip { min-height: 44px; }
  .kfolders a.chip[aria-current=true] { background: var(--hl); color: var(--hl-ink); }
  .kadd > summary { display: flex; align-items: center; justify-content: center; list-style: none; width: max-content; min-height: 44px; margin: 0; }
  .kadd > summary::-webkit-details-marker { display: none; }
  .kadd form { position: absolute; z-index: 5; top: 100%; left: 0; right: 0; box-shadow: 0 8px 24px rgb(0 0 0 / .18); display: flex; flex-wrap: wrap; align-items: flex-end; gap: .6rem; margin: .75rem 0 0; padding: .8rem; background: var(--surface); border: 1px solid var(--line); border-radius: var(--radius); }
  .kadd label { flex: 3 1 14rem; min-width: 0; margin: 0; }
  .kadd label + label { flex: 1 1 10rem; }
  .kadd input, .kadd select { display: block; margin-top: .3rem; }
  .kadd form button { margin: 0; }
  .kpick { display: none; }
  .kcol { flex: 1 1 15rem; min-width: 0; background: var(--surface); border: 1px solid var(--line); border-radius: var(--radius); padding: .8rem; }
  .kcol h2 { margin: 0 0 .6rem; font-size: 1.02rem; }
  .kcol ul { list-style: none; margin: 0; padding: 0; display: flex; flex-direction: column; gap: .6rem; }
  .kcard { background: var(--bg); border: 1px solid var(--line); border-radius: 12px; padding: .3rem .25rem; overflow-wrap: anywhere; margin: 0; }
  .kcard form { display: flex; align-items: flex-start; gap: .2rem; margin: 0; }
  .kcard p { margin: .25rem 0; }
  .kbody { flex: 1; min-width: 0; }
  .kcard .kbody .ktitle { display: flex; align-items: center; gap: .5rem; min-height: 44px; margin: 0; font-weight: 600; line-height: 1.3; }
  a.ktitle { color: inherit; text-decoration: none; }
  a.ktitle:hover { text-decoration: underline; }
  .kbody > .kbadge, .kbody > .kmeta { margin-bottom: .35rem; }
  .kcard button.kcheck, .kmove > summary { display: flex; align-items: center; justify-content: center; width: 44px; height: 44px; min-height: 44px; margin: 0; padding: 0; flex: none; background: transparent; border: 0; border-radius: 10px; color: var(--muted); cursor: pointer; }
  .kcheck i { width: 1.3rem; height: 1.3rem; border-radius: 999px; border: 2px solid var(--line-strong); }
  .kcheck[aria-pressed=true] i { background: var(--ok); border-color: var(--ok); }
  .kmove { position: relative; flex: none; }
  .kmove > summary { list-style: none; touch-action: none; -webkit-touch-callout: none; user-select: none; -webkit-user-select: none; cursor: grab; }
  .kmove > summary::-webkit-details-marker { display: none; }
  .kmenu { position: absolute; right: 0; top: 100%; z-index: 5; min-width: 11rem; padding: .35rem; background: var(--bg); border: 1px solid var(--line-strong); border-radius: 12px; box-shadow: 0 8px 24px rgba(0,0,0,.22); }
  .kmenu p { margin: .2rem .6rem .3rem; font-size: .8rem; color: var(--muted); }
  .kcard .kmenu button { display: flex; width: 100%; justify-content: flex-start; min-height: 44px; margin: 0; padding: 0 .6rem; background: transparent; color: var(--ink); border: 0; border-radius: 9px; font-weight: 500; }
  .kcard .kmenu button:hover { background: var(--soft); }
  .kcard.drag { position: relative; z-index: 10; pointer-events: none; box-shadow: 0 10px 28px rgba(0,0,0,.28); }
  .kanban.dragging { user-select: none; -webkit-user-select: none; cursor: grabbing; }
  .kcol.over { border-color: var(--accent); box-shadow: 0 0 0 2px var(--accent); }
  .ksaid { color: var(--muted); font-size: .88rem; }
  .kmeta { color: var(--muted); font-size: .85rem; }
  .kmeta:empty { display: none; }
  @media (max-width: 47.99rem) {
    .kanban.tabbed .kpick { display: grid; grid-auto-flow: column; grid-auto-columns: minmax(0, 1fr); gap: .25rem; flex: 1 1 100%; padding: .25rem; background: var(--soft); border-radius: 12px; }
    .kpick button { display: block; min-height: 44px; margin: 0; padding: .2rem; font-size: .85rem; font-weight: 500; line-height: 1.25; color: var(--ink); background: transparent; border: 0; border-radius: 9px; }
    .kpick button[aria-pressed=true] { background: var(--bg); font-weight: 700; }
    .kpick button.over { box-shadow: 0 0 0 2px var(--accent); }
    .kanban.tabbed .kcol { display: none; flex-basis: 100%; padding: 0; background: transparent; border: 0; box-shadow: none; }
    .kanban.tabbed .kcol.on { display: block; }
    .kanban.tabbed .kcol h2 { position: absolute; width: 1px; height: 1px; overflow: hidden; clip-path: inset(50%); white-space: nowrap; }
  }
  .kbadge { display: inline-block; font-size: .8rem; border: 1px solid var(--line); border-radius: 999px; padding: .1rem .55rem; margin: .2rem .3rem 0 0; }
  .kbadge.stop { border-color: currentColor; font-weight: 600; }
  .kfiche { max-width: 44rem; overflow-wrap: anywhere; }
  .kfiche h1 { margin: 0 0 .3rem; }
  .kfiche section { margin-top: 1.25rem; padding: 1rem; background: var(--surface); border: 1px solid var(--line); border-radius: var(--radius); }
  .kfiche h2 { margin: 0 0 .7rem; font-size: 1.05rem; }
  .kfiche .ktext { white-space: pre-wrap; margin: .3rem 0; }
  .kfiche .kintro { margin-top: 1rem; }
  .kfiche ol { list-style: none; margin: 0 0 1rem; padding: 0; }
  .kfiche li { margin: 0; padding: .6rem 0; border-bottom: 1px solid var(--line); }
  .kfiche li p { margin: .15rem 0; }
  .kfiche form { margin: 0; }
  .kfiche textarea { display: block; min-height: 6rem; resize: vertical; line-height: 1.5; }
  .kfiche button { margin: .7rem 0 0; }
  .kfiche summary { display: flex; align-items: center; min-height: 44px; cursor: pointer; color: var(--accent); font-weight: 600; }
  .dtile-head .ic { color: var(--accent); width: 1.35rem; height: 1.35rem; }
  .dtile-head strong { line-height: 1.3; }
  .dtile .figure { font-size: 2.1rem; line-height: 1.1; font-weight: 650; letter-spacing: -.02em; }
  .dtile .what { color: var(--muted); font-size: .88rem; display: -webkit-box; -webkit-line-clamp: 2; -webkit-box-orient: vertical; overflow: hidden; }
  .dtile .when { margin-top: auto; color: var(--muted); font-size: .8rem; }
  .spark { width: 100%; height: 3.5rem; fill: none; stroke: var(--accent); stroke-width: 2.5; stroke-linejoin: round; stroke-linecap: round; }
  @media (min-width: 48rem) { .dtile.wide { grid-column: span 2; } }
  .entry-form { display: grid; grid-template-columns: repeat(auto-fit, minmax(min(10.5rem, 100%), 1fr)); gap: .75rem 1rem; align-items: end; }
  .entry-form .field { display: flex; flex-direction: column; gap: .25rem; min-width: 0; }
  .entry-form label { margin: 0; }
  .entry-form input, .entry-form select { width: 100%; min-width: 0; height: 46px; margin: 0; }
  .entry-form button { grid-column: 1 / -1; justify-self: start; }
  .kpi { margin: 0; font-size: 2.2rem; line-height: 1.1; letter-spacing: -.02em; }
  .kpi-u { font-size: 1rem; color: var(--muted); font-weight: 500; }
  .chart { width: 100%; height: auto; }
  .chart .grid { stroke: var(--line); stroke-width: 1; }
  .chart .axis { fill: var(--muted); font-size: 11px; }
  .chart .ln { stroke-width: 2.2; }
  .chart .bar { stroke: none; }
  .s0 { stroke: #2f6f9f; fill: #2f6f9f; } .s1 { stroke: #c4622d; fill: #c4622d; } .s2 { stroke: #3d8b5a; fill: #3d8b5a; } .s3 { stroke: #8a5fb0; fill: #8a5fb0; }
  .s4 { stroke: #b08a1f; fill: #b08a1f; } .s5 { stroke: #b0475f; fill: #b0475f; } .s6 { stroke: #4a8f8f; fill: #4a8f8f; } .s7 { stroke: #6b6b6b; fill: #6b6b6b; }
  .chart polyline.ln { fill: none; }
  .legend { list-style: none; display: flex; flex-wrap: wrap; gap: .3rem 1rem; padding: 0; margin: .5rem 0; }
  .legend .sw { display: inline-block; width: .8rem; height: .8rem; border-radius: 3px; margin-right: .4rem; vertical-align: -1px; stroke: none; }
  .dcard[data-type="vega"] { background: #191824; border-color: #2a2840; color: #e8e8f0; }
  .dcard[data-type="vega"] h2 { color: #f2f2fa; }
  .dcard[data-type="vega"] .sub { color: #9a98b0; }
  .dcard[data-type="vega"] .body { margin-top: .6rem; }
  .vlegend { list-style: none; display: flex; flex-wrap: wrap; gap: .3rem 1rem; padding: 0; margin: 0 0 .5rem; }
  .vlegend li { display: inline-flex; align-items: center; gap: .4rem; font-size: .85rem; color: #c8c8d8; }
  .vlegend .vsw { display: inline-block; width: .7rem; height: .7rem; border-radius: 50%; flex: none; }
  .vchart { width: 100%; }
  .vchart svg { max-width: 100%; height: auto; }
  .timeline { list-style: none; padding: 0; margin: 0; }
  .timeline li:last-child { border-bottom: 0; }
  .timeline li { padding: .55rem 0; border-bottom: 1px solid var(--line); }
  .timeline .tl-d { color: var(--muted); }
  .timeline .tl-k { font-weight: 600; color: var(--ink); }
  .banner { padding: .6rem .9rem; border-radius: 12px; border: 1px solid var(--line); margin: .4rem 0 .8rem; }
  .banner.ok { background: var(--ok-soft); border-color: color-mix(in srgb, var(--ok) 35%, transparent); color: var(--ok); }
  .banner.err { background: var(--bad-soft); border-color: color-mix(in srgb, var(--bad) 35%, transparent); color: var(--bad); }
  @media (max-width: 60rem) {
    main { padding-top: 1.5rem; }
    h1 { font-size: 1.65rem; }
    .mem, .settings { grid-template-columns: minmax(0, 1fr); gap: 1rem; }
    .tree-wrap, .side { position: static; }
    .side { flex-direction: row; flex-wrap: wrap; padding-bottom: .4rem; }
    .side .group { display: none; }
    .side a { border: 1px solid var(--line); }
    .tree { max-height: 50vh; }
    /* Tiroir replié par défaut : une ligne « Espaces » avec chevron. */
    .tree-drawer summary { cursor: pointer; min-height: 44px; }
    .tree-drawer summary::after { content: ""; width: .5rem; height: .5rem; margin-left: auto; border-right: 2px solid var(--muted); border-bottom: 2px solid var(--muted); transform: rotate(45deg); transition: transform .12s; flex: none; }
    .tree-drawer[open] summary::after { transform: rotate(-135deg); }
    /* Compteurs compacts : deux petites rangées au lieu de grandes cartes. */
    .stats { grid-template-columns: repeat(2, 1fr); gap: .5rem; margin: 1.1rem 0; }
    .stat { flex-direction: row; align-items: center; gap: .6rem; padding: .55rem .7rem; }
    .stat strong { font-size: 1.3rem; margin-top: 0; }
    .stat-ico { width: 1.9rem; height: 1.9rem; border-radius: .65rem; }
    .stat-ico .ic { width: 1.05rem; height: 1.05rem; }
    .stat-lbl { font-size: .78rem; line-height: 1.2; }
  }
  /* Téléphone : en-tête sur deux bandes basses. Logo, recherche et déconnexion sur la première ;
     menu en ruban qui défile sur la seconde (le dernier onglet visible est coupé, ce qui montre la suite), pour laisser le contenu dans le premier écran. */
  @media (max-width: 40rem) {
    .side a { flex: 1 1 auto; justify-content: center; text-align: center; padding: .4rem .7rem; min-height: 44px; }
    :where(main li > a:first-child, main td > a:first-child) { display: inline-flex; align-items: center; min-height: 44px; padding: 0; }
    .daynav { flex-wrap: nowrap; justify-content: space-between; gap: .5rem; }
    .daynav a { min-height: 44px; }
    ul.notes li > a, ul.notes li > div > a { min-height: 44px; }
    ul.notes li { padding: .55rem 1rem .75rem; }
    /* Épinglées sur téléphone : le titre seul, une ligne par note, l'icône pour désépingler. */
    ul.pins li { flex-wrap: nowrap; gap: .5rem; padding: .1rem .15rem .1rem 1rem; }
    ul.pins li > div { flex: 1 1 auto; min-width: 0; }
    ul.pins .excerpt { display: none; }
    ul.pins form.pin button.icon-btn { width: 2.75rem; height: 2.75rem; }
    .mem-main .meta { font-size: .8rem; padding: .2rem .7rem; }
    details.pinned { padding: .1rem .2rem .2rem; margin: .75rem 0; }
    details.pinned > summary { padding: 0 .8rem; }
    details.pinned ul.notes { margin: 0 0 .1rem; box-shadow: none; }
    /* Onglets et sous-espaces : une rangée qui défile, pour garder la liste dans le premier écran. */
    .mem-main .chips.row { flex-wrap: nowrap; overflow-x: auto; scrollbar-width: none; margin: .4rem -.5rem; padding: 0 .5rem; }
    .mem-main .chips.row::-webkit-scrollbar { display: none; }
    .mem-main .chips.row .chip { flex: none; white-space: nowrap; }
    .mem-main h2 { margin: .75rem 0 .2rem; font-size: 1.2rem; }
    div.note.md { padding: 1rem 1.1rem; }
    .note-form .card { padding: 1.15rem 1.1rem 1.25rem; }
    .note-form button[type=submit] { width: 100%; }
    .note-form textarea { min-height: 9rem; }
    .auth { margin-top: .5rem; }
  }
  @media (prefers-reduced-motion: no-preference) { a, button, .chip { transition: background-color .12s, border-color .12s, color .12s, opacity .12s; } }
  .note-feed .note-edition > li > a, .top .note-fab { transition: none; }
  @media (max-width: 40rem) {
    body:has(.note-home-head) .find input { padding-inline: 1.65rem .35rem; background-position: .4rem center; font-size: .875rem; }
    .top .note-fab { padding-inline: .5rem; gap: .35rem; }
    body:has(.note-home-head) nav.tabs { background: var(--surface); }
  }
"#;

fn shell(title: &str, body: &str, nav: bool, language: Language) -> Html<String> {
    let public_header = format!(
        "<header class=\"top\"><div class=\"bar\"><span class=\"brand\">{}Loculus Scribe</span></div></header>",
        crate::ui::LOGO
    );
    let tabs = if nav { crate::ui::NAV_MARKER } else { public_header.as_str() };
    const TEMPLATE: &str = r#"<!doctype html>
<html lang="@@LANG@@">
<head>
<meta charset="utf-8">
<meta name="viewport" content="width=device-width, initial-scale=1, viewport-fit=cover">
<title>@@TITLE@@ — Loculus Scribe</title>
<link rel="icon" type="image/svg+xml" href="/logo.svg">
<link rel="icon" type="image/png" sizes="32x32" href="/favicon-32.png">
<link rel="apple-touch-icon" sizes="180x180" href="/apple-touch-icon.png">
<style>@@CSS@@</style>
</head>
<body>@@TABS@@<main id="contenu" tabindex="-1"><!--arcula-side-open-->@@BODY@@<!--arcula-side-close--></main><script>
document.addEventListener("click", function (event) {
  document.querySelectorAll("details.acct[open]").forEach(function (menu) { if (!menu.contains(event.target)) { menu.removeAttribute("open"); } });
});
document.addEventListener("keydown", function (event) {
  if (event.key === "Escape") { document.querySelectorAll("details.acct[open]").forEach(function (menu) { menu.removeAttribute("open"); }); }
});
document.querySelectorAll("form").forEach(function (form) {
  if ((form.getAttribute("method") || "").toLowerCase() === "get") { return; }
  if (form.querySelector("input[name=csrf]")) { return; }
  var match = document.cookie.match(/(?:^|; )arcula_csrf=([^;]+)/);
  if (!match) { return; }
  var input = document.createElement("input");
  input.type = "hidden"; input.name = "csrf"; input.value = decodeURIComponent(match[1]);
  form.appendChild(input);
});
(function () {
  var nav = document.querySelector("nav.tabs");
  var current = nav && nav.querySelector("[aria-current=page]");
  if (!current || nav.scrollWidth <= nav.clientWidth) { return; }
  var box = nav.getBoundingClientRect(), tab = current.getBoundingClientRect();
  nav.scrollLeft += tab.left - box.left - (box.width - tab.width) / 2;
})();
document.querySelectorAll("pre[data-copy]").forEach(function (block) {
  var english = document.documentElement.lang === "en";
  var row = document.createElement("div"), button = document.createElement("button"), timer;
  row.className = "copy-row";
  button.type = "button"; button.className = "secondary"; button.textContent = english ? "Copy" : "Copier";
  button.setAttribute("aria-live", "polite");
  block.parentNode.insertBefore(row, block); row.appendChild(block); row.appendChild(button);
  function select() {
    var range = document.createRange(), selection = window.getSelection();
    range.selectNodeContents(block); selection.removeAllRanges(); selection.addRange(range);
  }
  function say(done) {
    button.textContent = done ? (english ? "Copied" : "Copié") : (english ? "Selected" : "Sélectionné");
    clearTimeout(timer);
    timer = setTimeout(function () { button.textContent = english ? "Copy" : "Copier"; }, 2000);
  }
  function older() { select(); var done = false; try { done = document.execCommand("copy"); } catch (error) {} say(done); }
  button.addEventListener("click", function () {
    if (!navigator.clipboard) { older(); return; }
    navigator.clipboard.writeText(block.textContent).then(function () { say(true); }, older);
  });
});
document.querySelectorAll("[data-secret-toggle]").forEach(function (button) {
  var field = document.getElementById(button.getAttribute("data-secret-toggle"));
  if (!field) { return; }
  var masks = window.CSS && CSS.supports && (CSS.supports("-webkit-text-security", "disc") || CSS.supports("text-security", "disc"));
  if (!masks) { field.type = "password"; }
  button.addEventListener("click", function () {
    var shown = !button.hasAttribute("data-shown");
    if (shown) { button.setAttribute("data-shown", ""); } else { button.removeAttribute("data-shown"); }
    if (masks) { field.classList.toggle("shown", shown); } else { field.type = shown ? "text" : "password"; }
    var english = document.documentElement.lang === "en";
    button.textContent = shown ? (english ? "Hide" : "Masquer") : (english ? "Show" : "Afficher");
    button.setAttribute("aria-pressed", shown ? "true" : "false");
  });
});
</script></body>
</html>"#;
    Html(
        TEMPLATE
            .replace("@@LANG@@", language.code())
            .replace("@@TITLE@@", &escape(title))
            .replace("@@CSS@@", SHELL_CSS)
            .replace("@@TABS@@", tabs)
            .replace("@@BODY@@", body),
    )
}

pub async fn not_found(State(app): State<App>, headers: HeaderMap) -> Response {
    let language = Language::negotiate(&headers);
    let title = language.text(i18n::PAGE_NOT_FOUND);
    let body = format!(
        "<h1>{title}</h1><p>{}</p><p><a href=\"/\">{}</a></p>",
        language.text(i18n::PAGE_NOT_FOUND_HELP),
        language.text(i18n::BACK_HOME),
    );
    (
        StatusCode::NOT_FOUND,
        localized_page(
            language,
            title,
            &body,
            current_account(&app, &headers).is_some(),
        ),
    )
        .into_response()
}

pub async fn index(
    State(app): State<App>,
    peer: Peer,
    headers: HeaderMap,
    axum::extract::RawQuery(query): axum::extract::RawQuery,
) -> Response {
    let next = crate::loculus::next_from_query(query.as_deref());
    if current_account(&app, &headers).is_some() {
        return Redirect::to(&next).into_response();
    }
    let language = Language::negotiate(&headers);
    let count = {
        let store = app.store.read();
        store.account_count().unwrap_or(0)
    };
    let loculus = || crate::loculus::button_html_in_language(&next, language);
    if count == 0 {
        let title = language.text(i18n::INSTALLATION);
        if !onboarding_allowed(&app, &peer, &headers) {
            let body = format!(
                r#"<h1>Loculus Scribe</h1>
<p>{}</p>
<p class="warn"><strong>{}</strong> {}</p>{}"#,
                language.text(i18n::PUBLIC_INSTALL_REACHABLE),
                language.text(i18n::PUBLIC_INSTALL_WARNING),
                language.text(i18n::PUBLIC_INSTALL_HELP),
                loculus(),
            );
            return localized_page(language, title, &body, false);
        }
        let body = format!(
            r#"<h1>Loculus Scribe</h1>
<p class="muted">{subtitle}</p>

<div class="card">
  <h2>{before}</h2>
  <p>{service}</p>
  <p>{local}</p>
  <p class="warn">{disk}</p>
</div>

<form method="post" action="/onboarding">
  <div class="card">
    <h2>{memory}</h2>
    <label for="account">{account}</label>
    <input type="text" id="account" name="account" required pattern="[a-z0-9][a-z0-9._&#92;-]{{1,40}}" placeholder="alice">
    <label for="email">{email}</label>
    <input type="email" id="email" name="email" placeholder="alice@example.com">
    <p><label><input type="checkbox" name="accept" value="yes" required> {accept}</label></p>
    <button type="submit">{submit}</button>
  </div>
</form>"#,
            subtitle = language.text(i18n::ONBOARDING_SUBTITLE),
            before = language.text(i18n::ONBOARDING_BEFORE),
            service = language.text(i18n::ONBOARDING_SERVICE),
            local = language.text(i18n::ONBOARDING_LOCAL),
            disk = language.text(i18n::ONBOARDING_DISK),
            memory = language.text(i18n::ONBOARDING_MEMORY),
            account = language.text(i18n::ONBOARDING_ACCOUNT),
            email = language.text(i18n::ONBOARDING_EMAIL),
            accept = language.text(i18n::ONBOARDING_ACCEPT),
            submit = language.text(i18n::ONBOARDING_SUBMIT),
        );
        return localized_page(language, title, &body, false);
    }
    let body = format!(
        r#"<div class="auth"><img class="auth-logo" src="/logo.svg" alt="" width="64" height="64">{}
<p class="muted" style="font-size:.92rem"><a href="/brancher" style="color:inherit">{}</a></p></div>"#,
        loculus(),
        language.text(i18n::CONNECT_TUTORIAL),
    );
    localized_page(language, language.text(i18n::SIGN_IN), &body, false)
}

pub async fn onboarding(
    State(app): State<App>,
    peer: Peer,
    headers: HeaderMap,
    Form(form): Form<OnboardingForm>,
) -> Response {
    let language = Language::negotiate(&headers);
    if !onboarding_allowed(&app, &peer, &headers) {
        let body = format!(
            r#"<h1>{}</h1><p class="warn"><strong>{}</strong> {}</p>"#,
            language.text(i18n::ONBOARDING_PROTECTED),
            language.text(i18n::PUBLIC_INSTALL_WARNING),
            language.text(i18n::PUBLIC_INSTALL_HELP),
        );
        return (
            StatusCode::FORBIDDEN,
            localized_page(language, language.text(i18n::INSTALLATION), &body, false),
        )
            .into_response();
    }
    let account = form.account.trim().to_lowercase();
    if !valid_account(&account) {
        return localized_bad_request(language, i18n::ONBOARDING_INVALID_ACCOUNT, false);
    }
    if form.accept.as_deref() != Some("yes") {
        return localized_bad_request(language, i18n::ONBOARDING_ACK_REQUIRED, false);
    }

    let (key, token) = {
        let store = match app.store.lock() {
            Ok(store) => store,
            Err(_) => return localized_unavailable(language),
        };
        match store.account_count() {
            Ok(0) => {}
            Ok(_) => return localized_bad_request(language, i18n::ONBOARDING_HAS_OWNER, false),
            Err(_) => return localized_unavailable(language),
        }
        let email = form.email.trim();
        let email = (!email.is_empty()).then_some(email);
        if store
            .create_account(&account, email)
            .map_err(|_| ())
            .is_err()
        {
            return localized_bad_request(language, i18n::ONBOARDING_ACCOUNT_TAKEN, false);
        }
        let key = match store.create_key(&account, Some("premier assistant")) {
            Ok(key) => key,
            Err(_) => return localized_unavailable(language),
        };
        let token = match store.create_session(&account, SESSION_TTL) {
            Ok(token) => token,
            Err(_) => return localized_unavailable(language),
        };
        let _ = store.close_onboarding_window("first account created");
        (key, token)
    };

    let address = external_base(&app, &headers);
    let key_html = key_block(
        &account,
        &key,
        &address,
        language.text(i18n::API_KEY),
        language,
    );
    let body = format!(
        r#"<h1>{ready}</h1>
<p>{owner}</p>

{key_html}

<div class="card">
  <h2>{usage}</h2>
  <details class="again"><summary>{here}</summary><p>{here_text}</p></details>
  <details class="again"><summary>{devices}</summary><p>{devices_text} {awake}</p></details>
  <details class="again"><summary>{online}</summary><p>{online_text} {awake}</p></details>
</div>

<div class="card">
  <h2>{connect}</h2>
  <p>{tutorial}</p>
</div>

<p><a href="/app">{open_memory}</a></p>"#,
        ready = language.text(i18n::ONBOARDING_READY),
        owner = language.format(i18n::ONBOARDING_OWNER, &[("account", &escape(&account))]),
        connect = language.text(i18n::CONNECT_ASSISTANT),
        tutorial = language.text(i18n::ACCOUNT_TUTORIAL),
        usage = language.text(i18n::USAGE_HEADING),
        here = language.text(i18n::USAGE_HERE),
        here_text = language.text(i18n::USAGE_HERE_TEXT),
        devices = language.text(i18n::USAGE_DEVICES),
        devices_text = language.text(i18n::USAGE_DEVICES_TEXT),
        online = language.text(i18n::USAGE_ONLINE),
        online_text = language.text(i18n::USAGE_ONLINE_TEXT),
        awake = language.text(i18n::USAGE_AWAKE),
        open_memory = language.text(i18n::ONBOARDING_OPEN_MEMORY)
    );

    let response = memory_page(language, language.text(i18n::ONBOARDING_WELCOME), &body);
    attach_session(&app, response, &token)
}

pub fn totp_code(secret_b32: &str, at: i64) -> Option<String> {
    let key = base32::decode(Alphabet::Rfc4648 { padding: false }, secret_b32)?;
    let step = (at / 30) as u64;
    let mut mac = <Hmac<Sha1> as Mac>::new_from_slice(&key).ok()?;
    mac.update(&step.to_be_bytes());
    let bytes = mac.finalize().into_bytes();
    let offset = (bytes[19] & 0x0f) as usize;
    let value = (((bytes[offset] & 0x7f) as u32) << 24)
        | ((bytes[offset + 1] as u32) << 16)
        | ((bytes[offset + 2] as u32) << 8)
        | (bytes[offset + 3] as u32);
    Some(format!("{:06}", value % 1_000_000))
}

pub(crate) fn verify_totp(secret: &str, code: &str) -> bool {
    let now = arcula_core::now();
    (-1..=1).any(|delta| totp_code(secret, now + delta * 30).as_deref() == Some(code.trim()))
}

fn new_totp_secret() -> String {
    let mut bytes = uuid::Uuid::new_v4().into_bytes().to_vec();
    bytes.extend_from_slice(&uuid::Uuid::new_v4().into_bytes()[..4]);
    base32::encode(Alphabet::Rfc4648 { padding: false }, &bytes)
}

pub fn hash_password(password: &str) -> Option<String> {
    let salt = SaltString::encode_b64(&uuid::Uuid::new_v4().into_bytes()).ok()?;
    Argon2::default()
        .hash_password(password.as_bytes(), &salt)
        .ok()
        .map(|hash| hash.to_string())
}

pub(crate) fn verify_password(password: &str, hash: &str) -> bool {
    PasswordHash::new(hash)
        .map(|parsed| {
            Argon2::default()
                .verify_password(password.as_bytes(), &parsed)
                .is_ok()
        })
        .unwrap_or(false)
}

#[derive(Deserialize)]
pub struct PasswordLoginForm {
    pub account: String,
    pub password: String,
    #[serde(default)]
    pub code: String,
}

/// Value of the double-submit CSRF cookie, put into forms rendered by the
/// server (OAuth sign-in included).
pub(crate) fn csrf_token(headers: &HeaderMap) -> String {
    headers
        .get(header::COOKIE)
        .and_then(|value| value.to_str().ok())
        .unwrap_or("")
        .split(';')
        .filter_map(|part| part.trim().strip_prefix("arcula_csrf="))
        .next()
        .unwrap_or("")
        .to_string()
}

pub(crate) fn csrf_ok(headers: &HeaderMap, field: &str) -> bool {
    let cookies = headers
        .get(header::COOKIE)
        .and_then(|value| value.to_str().ok())
        .unwrap_or("");
    let cookie = cookies
        .split(';')
        .filter_map(|part| part.trim().strip_prefix("arcula_csrf="))
        .next()
        .unwrap_or("");
    !cookie.is_empty() && !field.is_empty() && cookie == field
}

/// CSRF token, and no post from another origin: a neighbouring subdomain can plant the cookie
/// of the double submit, it cannot change what the browser says about where the form is.
fn own_form(headers: &HeaderMap, field: &str) -> bool {
    let elsewhere = headers
        .get("sec-fetch-site")
        .is_some_and(|value| value != "same-origin" && value != "none");
    !elsewhere && csrf_ok(headers, field)
}

pub(crate) fn attach_session(app: &App, response: Response, token: &str) -> Response {
    attach_session_with_csrf(app, response, token, &uuid::Uuid::new_v4().simple().to_string())
}

/// Same, with the CSRF value already written in the form that this response shows.
pub(crate) fn attach_session_with_csrf(app: &App, mut response: Response, token: &str, csrf: &str) -> Response {
    let secure = if app.public { "; Secure" } else { "" };
    for cookie in [
        format!("{SESSION_COOKIE}={token}; HttpOnly; SameSite=Lax; Path=/; Max-Age={SESSION_TTL}{secure}"),
        format!("{CSRF_COOKIE}={csrf}; SameSite=Lax; Path=/; Max-Age={SESSION_TTL}{secure}"),
    ] {
        if let Ok(value) = header::HeaderValue::from_str(&cookie) {
            response.headers_mut().append(header::SET_COOKIE, value);
        }
    }
    response
}

/// The login form of a first visit: its CSRF field and the cookie must hold the same value.
pub(crate) fn attach_csrf(app: &App, mut response: Response, csrf: &str) -> Response {
    let secure = if app.public { "; Secure" } else { "" };
    let cookie = format!("{CSRF_COOKIE}={csrf}; SameSite=Lax; Path=/; Max-Age={SESSION_TTL}{secure}");
    if let Ok(value) = header::HeaderValue::from_str(&cookie) {
        response.headers_mut().append(header::SET_COOKIE, value);
    }
    // A cached form would keep a token that no longer matches the cookie.
    response.headers_mut().insert(header::CACHE_CONTROL, header::HeaderValue::from_static("no-store"));
    response
}

fn session_cookie(app: &App, token: &str) -> String {
    let secure = if app.public { "; Secure" } else { "" };
    format!("{SESSION_COOKIE}={token}; HttpOnly; SameSite=Lax; Path=/; Max-Age={SESSION_TTL}{secure}")
}

/// Sends the browser back to the account page with a one-shot success message.
/// The message travels in a short-lived cookie instead of the URL, so a link
/// such as `/account?saved=password` no longer claims a change that never
/// happened.
fn flash_to_account(app: &App, kind: &str) -> Response {
    flash_to(app, kind, "/account")
}

fn flash_to(app: &App, kind: &str, target: &str) -> Response {
    let secure = if app.public { "; Secure" } else { "" };
    let mut response = Redirect::to(target).into_response();
    if let Ok(value) = header::HeaderValue::from_str(&format!(
        "{FLASH_COOKIE}={kind}; HttpOnly; SameSite=Strict; Path={target}; Max-Age=60{secure}"
    )) {
        response.headers_mut().append(header::SET_COOKIE, value);
    }
    response
}

pub(crate) fn too_many_attempts(app: &App, account: &str) -> bool {
    let Ok(attempts) = app.login_failures.lock() else {
        return false;
    };
    match attempts.get(account) {
        Some((count, last)) if *count >= 5 && arcula_core::now() - *last < 60 => true,
        _ => false,
    }
}

pub(crate) fn record_failure(app: &App, account: &str) {
    if let Ok(mut attempts) = app.login_failures.lock() {
        let entry = attempts.entry(account.to_string()).or_insert((0, 0));
        entry.0 += 1;
        entry.1 = arcula_core::now();
    }
}

pub(crate) fn clear_failures(app: &App, account: &str) {
    if let Ok(mut attempts) = app.login_failures.lock() {
        attempts.remove(account);
    }
}

pub async fn login(
    State(app): State<App>,
    headers: HeaderMap,
    Form(form): Form<PasswordLoginForm>,
) -> Response {
    let language = Language::negotiate(&headers);
    let account = form.account.trim().to_lowercase();
    if too_many_attempts(&app, &account) {
        return localized_bad_request(language, i18n::AUTH_RATE_LIMITED, false);
    }
    let token = {
        let store = match app.store.lock() {
            Ok(store) => store,
            Err(_) => return localized_unavailable(language),
        };
        let hash = store.password_hash(&account).ok().flatten();
        let Some(hash) = hash else {
            record_failure(&app, &account);
            return localized_bad_request(language, i18n::AUTH_INVALID_PASSWORD, false);
        };
        if !verify_password(&form.password, &hash) {
            record_failure(&app, &account);
            return localized_bad_request(language, i18n::AUTH_INVALID_PASSWORD, false);
        }
        let (secret, confirmed) = store.totp_state(&account).unwrap_or((None, false));
        if confirmed {
            let ok = secret
                .as_deref()
                .map(|secret| verify_totp(secret, &form.code))
                .unwrap_or(false);
            if !ok {
                record_failure(&app, &account);
                return localized_bad_request(language, i18n::AUTH_INVALID_TOTP, false);
            }
        }
        match store.create_session(&account, SESSION_TTL) {
            Ok(token) => token,
            Err(_) => return localized_unavailable(language),
        }
    };
    clear_failures(&app, &account);
    let response = Redirect::to("/app").into_response();
    attach_session(&app, response, &token)
}

/// Legacy path: a key opens a session once, then the account must set a password.
#[derive(Deserialize)]
pub struct RecoveryLoginForm {
    pub account: String,
    pub code: String,
    #[serde(default)]
    pub csrf: String,
}

pub async fn login_recovery_page(State(app): State<App>, headers: HeaderMap) -> Response {
    let language = Language::negotiate(&headers);
    if current_account(&app, &headers).is_some() {
        return Redirect::to("/app").into_response();
    }
    let body = format!(
        r#"<h1>{login_recovery_code}</h1>
<p>{login_recovery_help}</p>
<form method="post" action="/login/recovery">
  <input type="hidden" name="csrf" value="{csrf}">
  <div class="card">
    <label for="recovery-account">{login_account_id}</label>
    <input type="text" id="recovery-account" name="account" required autocomplete="username" autocapitalize="none" spellcheck="false">
    <label for="recovery-code">{login_recovery_code}</label>
    <input type="text" id="recovery-code" name="code" required autocomplete="one-time-code" spellcheck="false">
    <button type="submit">{auth_submit}</button>
  </div>
</form>
<p class="muted"><a href="/">{auth_back}</a></p>"#,
        login_recovery_code = language.text(i18n::LOGIN_RECOVERY_CODE),
        login_recovery_help = language.text(i18n::LOGIN_RECOVERY_HELP),
        login_account_id = language.text(i18n::LOGIN_ACCOUNT_ID),
        auth_submit = language.text(i18n::AUTH_SUBMIT),
        auth_back = language.text(i18n::AUTH_BACK),
        csrf = escape(&csrf_token(&headers))
    );
    localized_page(
        language,
        language.text(i18n::LOGIN_RECOVERY_CODE),
        &body,
        false,
    )
}

pub async fn login_recovery(
    State(app): State<App>,
    headers: HeaderMap,
    Form(form): Form<RecoveryLoginForm>,
) -> Response {
    let language = Language::negotiate(&headers);
    if !csrf_ok(&headers, &form.csrf) {
        return localized_expired(language, false);
    }
    let account = form.account.trim().to_lowercase();
    if too_many_attempts(&app, &account) {
        return localized_bad_request(language, i18n::AUTH_RATE_LIMITED, false);
    }
    let code = form.code.trim().to_uppercase();
    let token = {
        let store = match app.store.lock() {
            Ok(store) => store,
            Err(_) => return localized_unavailable(language),
        };
        // Un code plus vieux que la durée de vie n'ouvre plus rien : le réglage
        // `recovery_code_ttl` (secondes) la raccourcit pour les essais, sans toucher au défaut.
        let ttl = store
            .setting("recovery_code_ttl")
            .ok()
            .flatten()
            .and_then(|value| value.trim().parse::<i64>().ok())
            .unwrap_or(arcula_core::RECOVERY_CODE_TTL);
        let hashes = store
            .recovery_code_hashes_younger_than(&account, ttl)
            .unwrap_or_default();
        let mut matched = None;
        for hash in hashes {
            if verify_password(&code, &hash)
                && store.consume_recovery_code(&account, &hash).unwrap_or(false)
            {
                matched = Some(hash);
                break;
            }
        }
        match matched {
            Some(_) => store.create_session(&account, SESSION_TTL).ok(),
            None => None,
        }
    };
    let Some(token) = token else {
        record_failure(&app, &account);
        return localized_bad_request(language, i18n::AUTH_INVALID_RECOVERY, false);
    };
    clear_failures(&app, &account);
    let response = Redirect::to("/set-password").into_response();
    attach_session(&app, response, &token)
}

pub async fn login_key_page(State(app): State<App>, headers: HeaderMap) -> Response {
    let language = Language::negotiate(&headers);
    if current_account(&app, &headers).is_some() {
        return Redirect::to("/app").into_response();
    }
    let body = format!(
        r#"<div class="auth">
<h1>{key_login_heading}</h1>
<p>{key_login_help}</p>
<form method="post" action="/login/key">
  <div class="card">
    {secret_field}
    <button type="submit">{auth_submit}</button>
  </div>
</form>
<p class="muted"><a href="/">{auth_back}</a></p>
</div>"#,
        key_login_heading = language.text(i18n::KEY_LOGIN_HEADING),
        key_login_help = language.text(i18n::KEY_LOGIN_HELP),
        auth_submit = language.text(i18n::AUTH_SUBMIT),
        auth_back = language.text(i18n::AUTH_BACK),
        secret_field = secret_field(language, "key", "key", language.text(i18n::API_KEY)),
    );
    localized_page(language, language.text(i18n::API_KEY), &body, false)
}

pub async fn login_key(
    State(app): State<App>,
    headers: HeaderMap,
    Form(form): Form<LoginForm>,
) -> Response {
    let language = Language::negotiate(&headers);
    let key = form.key.trim();
    let (token, has_password) = {
        let store = match app.store.lock() {
            Ok(store) => store,
            Err(_) => return localized_unavailable(language),
        };
        let Some(auth) = store.account_for_key(key).ok().flatten() else {
            return localized_bad_request(language, i18n::KEY_LOGIN_UNKNOWN, false);
        };
        if !auth.is_admin() {
            return localized_bad_request(language, i18n::KEY_LOGIN_RESTRICTED, false);
        }
        let account = auth.account;
        let has_password = store.password_hash(&account).ok().flatten().is_some();
        let token = match store.create_session(&account, SESSION_TTL) {
            Ok(token) => token,
            Err(_) => return localized_unavailable(language),
        };
        (token, has_password)
    };
    let next = if has_password { "/app" } else { "/set-password" };
    let response = Redirect::to(next).into_response();
    attach_session(&app, response, &token)
}

pub async fn password_page(State(app): State<App>, headers: HeaderMap) -> Response {
    let language = Language::negotiate(&headers);
    if current_account(&app, &headers).is_none() {
        return Redirect::to("/").into_response();
    }
    let body = format!(
        r#"<h1>{password_choose}</h1>
<p>{password_help}</p>
<form method="post" action="/set-password">
  <div class="card">
    <label for="current">{password_current_if_set}</label>
    <input type="password" id="current" name="current" autocomplete="current-password">
    <label for="password">{account_new_password}</label>
    <input type="password" id="password" name="password" required minlength="10" autocomplete="new-password">
    <label for="confirm">{setup_confirm}</label>
    <input type="password" id="confirm" name="confirm" required minlength="10" autocomplete="new-password">
    <button type="submit">{journal_save}</button>
  </div>
</form>"#,
        password_choose = language.text(i18n::PASSWORD_CHOOSE),
        password_help = language.text(i18n::PASSWORD_HELP),
        password_current_if_set = language.text(i18n::PASSWORD_CURRENT_IF_SET),
        account_new_password = language.text(i18n::ACCOUNT_NEW_PASSWORD),
        setup_confirm = language.text(i18n::SETUP_CONFIRM),
        journal_save = language.text(i18n::JOURNAL_SAVE),
    );
    memory_page(language, language.text(i18n::PASSWORD_TITLE), &body)
}

#[derive(Deserialize)]
pub struct SetPasswordForm {
    #[serde(default)]
    pub csrf: String,
    #[serde(default)]
    pub current: String,
    pub password: String,
    pub confirm: String,
}

fn recovery_code() -> String {
    const ALPHABET: &[u8] = b"ABCDEFGHJKLMNPQRSTUVWXYZ23456789";
    let bytes = uuid::Uuid::new_v4().into_bytes();
    let mut out = String::new();
    for (index, byte) in bytes.iter().take(8).enumerate() {
        if index == 4 {
            out.push('-');
        }
        out.push(ALPHABET[(*byte as usize) % ALPHABET.len()] as char);
    }
    out
}

pub async fn set_password(
    State(app): State<App>,
    headers: HeaderMap,
    Form(form): Form<SetPasswordForm>,
) -> Response {
    let language = Language::negotiate(&headers);
    if !csrf_ok(&headers, &form.csrf) {
        return localized_expired(language, true);
    }

    let Some(account) = current_account(&app, &headers) else {
        return Redirect::to("/").into_response();
    };
    if form.password.len() < 10 {
        return localized_bad_request(language, i18n::PASSWORD_TOO_SHORT, true);
    }
    if form.password != form.confirm {
        return localized_bad_request(language, i18n::PASSWORD_MISMATCH, true);
    }
    let Some(hash) = hash_password(&form.password) else {
        return localized_unavailable(language);
    };
    {
        let store = match app.store.lock() {
            Ok(store) => store,
            Err(_) => return localized_unavailable(language),
        };
        // Replacing an existing password requires it: a session opened with a
        // key must not let someone else take the account over.
        if let Ok(Some(current)) = store.password_hash(&account) {
            if !verify_password(&form.current, &current) {
                return localized_bad_request(language, i18n::PASSWORD_CURRENT_INCORRECT, true);
            }
        }
        if store.set_password(&account, &hash).is_err() {
            return localized_unavailable(language);
        }
        // A new password closes the sessions OAuth applications still hold.
        let _ = store.oauth_revoke_account(&account);
        let _ = store.set_setting(&format!("recovery_acked:{account}"), "yes");
    }
    flash_to_account(&app, "password")
}

/// Ten one-time recovery codes, shown once. They are optional: the account is
/// fully usable without them, and they replace a forgotten password once.
pub async fn account_recovery_codes(
    State(app): State<App>,
    headers: HeaderMap,
    Form(form): Form<CsrfOnly>,
) -> Response {
    let language = Language::negotiate(&headers);
    if !csrf_ok(&headers, &form.csrf) {
        return localized_expired(language, true);
    }
    let Some(account) = current_account(&app, &headers) else {
        return Redirect::to("/").into_response();
    };
    let codes: Vec<String> = (0..10).map(|_| recovery_code()).collect();
    let hashes: Vec<String> = codes.iter().filter_map(|code| hash_password(code)).collect();
    {
        let store = match app.store.lock() {
            Ok(store) => store,
            Err(_) => return localized_unavailable(language),
        };
        if store.replace_recovery_codes(&account, &hashes).is_err() {
            return localized_unavailable(language);
        }
    }
    let body_text = language.format(
        i18n::ACCOUNT_RECOVERY_FILE,
        &[("account", &account), ("codes", &codes.join("\n"))],
    );
    let codes_html: String = codes
        .iter()
        .map(|code| format!("<li><code>{code}</code></li>"))
        .collect();
    let body = format!(
        r#"<h1>{account_recovery}</h1>
<p>{account_recovery_codes_help}</p>
<ul>{codes_html}</ul>
<form method="post" action="/account/keys/revoke" hidden></form>
<p><a id="download-again" href="/account">{recovery_download_again}</a> · <a href="/account">{account_recovery_back}</a></p>
<script>
(function () {{
  var text = {body_js};
  function save() {{
    var blob = new Blob([text], {{ type: "text/plain" }});
    var a = document.createElement("a");
    a.href = URL.createObjectURL(blob);
    a.download = "scribe-codes-recuperation.txt";
    document.body.appendChild(a); a.click();
    setTimeout(function () {{ URL.revokeObjectURL(a.href); a.remove(); }}, 1000);
  }}
  window.addEventListener("load", save);
  document.getElementById("download-again").addEventListener("click", function (event) {{ event.preventDefault(); save(); }});
}})();
</script>"#,
        account_recovery = language.text(i18n::ACCOUNT_RECOVERY),
        account_recovery_codes_help = language.text(i18n::ACCOUNT_RECOVERY_CODES_HELP),
        recovery_download_again = language.text(i18n::RECOVERY_DOWNLOAD_AGAIN),
        account_recovery_back = language.text(i18n::ACCOUNT_RECOVERY_BACK),
        codes_html = codes_html,
        body_js = serde_json::to_string(&body_text).unwrap_or_else(|_| "\"\"".into())
    );
    memory_page(language, language.text(i18n::ACCOUNT_RECOVERY), &body)
}

#[derive(Deserialize)]
pub struct OAuthRevokeForm {
    #[serde(default)]
    pub csrf: String,
    #[serde(default)]
    pub client_id: String,
}

pub async fn account_oauth_revoke(
    State(app): State<App>,
    headers: HeaderMap,
    Form(form): Form<OAuthRevokeForm>,
) -> Response {
    let language = Language::negotiate(&headers);
    if !csrf_ok(&headers, &form.csrf) {
        return (StatusCode::FORBIDDEN, expired_session_page(language)).into_response();
    }
    let Some(account) = current_account(&app, &headers) else {
        return Redirect::to("/").into_response();
    };
    if let Ok(mut store) = app.store.lock() {
        let _ = store.oauth_revoke_client(&account, &form.client_id);
    }
    flash_to(&app, "oauth", "/connexions")
}

#[derive(Deserialize)]
pub struct AckForm {
    #[serde(default)]
    pub csrf: String,
    #[serde(default)]
    pub ack: Option<String>,
}

pub async fn password_ack(State(app): State<App>, headers: HeaderMap, Form(form): Form<AckForm>) -> Response {
    let language = Language::negotiate(&headers);
    if !csrf_ok(&headers, &form.csrf) {
        return (StatusCode::FORBIDDEN, expired_session_page(language)).into_response();
    }

    let Some(account) = current_account(&app, &headers) else {
        return Redirect::to("/").into_response();
    };
    if form.ack.as_deref() == Some("yes") {
        if let Ok(mut store) = app.store.lock() {
            let _ = store.set_setting(&format!("recovery_acked:{account}"), "yes");
        }
    }
    Redirect::to("/app").into_response()
}

pub async fn logout(State(app): State<App>, headers: HeaderMap) -> Response {
    if let Some(token) = session_token(&headers) {
        if let Ok(mut store) = app.store.lock() {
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

/// Le jour et l'heure d'un changement, dans la langue de la page : « 25 déc. 2026 08:47 ».
fn when(timestamp: i64, language: Language) -> String {
    use chrono::Datelike as _;
    let Some(at) = chrono::DateTime::from_timestamp(timestamp, 0).map(|at| at.with_timezone(&chrono::Local)) else {
        return String::new();
    };
    let months = match language {
        Language::French => {
            ["janv.", "févr.", "mars", "avr.", "mai", "juin", "juil.", "août", "sept.", "oct.", "nov.", "déc."]
        }
        Language::English => ["Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec"],
    };
    format!("{} {} {} {}", at.day(), months[(at.month() - 1) as usize], at.year(), at.format("%H:%M"))
}

fn is_live(note: &arcula_core::Note) -> bool {
    matches!(note.status, arcula_core::NoteStatus::Active | arcula_core::NoteStatus::Confirmed)
}

/// One-line preview of a note body, without its Markdown syntax.
fn excerpt(text: &str) -> String {
    let flat = crate::md::to_plain(text);
    let mut short: String = flat.chars().take(140).collect();
    if flat.chars().count() > 140 {
        short.push('…');
    }
    short
}

/// Small form that pins or unpins a note; `back` is where to return (`note` or `space`).
fn pin_form(
    space: &str,
    id: &str,
    pin: bool,
    back: &str,
    csrf: &str,
    language: Language,
) -> String {
    format!(
        "<form class=\"pin\" method=\"post\" action=\"/app/note/{}/{}/epingler\"><input type=\"hidden\" name=\"csrf\" value=\"{}\"><input type=\"hidden\" name=\"pinned\" value=\"{}\"><input type=\"hidden\" name=\"back\" value=\"{}\">{}</form>",
        crate::ui::enc(space),
        crate::ui::enc(id),
        escape(csrf),
        if pin { "1" } else { "0" },
        back,
        pin_button(pin, back, language)
    )
}

/// In the pinned block of a space the action is a small icon, named for screen readers
/// and in its tooltip; on the note page it keeps its text.
fn pin_button(pin: bool, back: &str, language: Language) -> String {
    let label = language.text(if pin { i18n::PIN } else { i18n::UNPIN });
    if back == "space" && !pin {
        format!(
            "<button class=\"btn quiet icon-btn\" type=\"submit\" aria-label=\"{label}\" title=\"{label}\">{}</button>",
            crate::ui::icon("unpin")
        )
    } else {
        format!("<button class=\"btn quiet\" type=\"submit\">{label}</button>")
    }
}

#[derive(Deserialize)]
pub struct PinForm {
    #[serde(default)]
    pub csrf: String,
    #[serde(default)]
    pub pinned: String,
    #[serde(default)]
    pub back: String,
}

/// Pins or unpins a note from the web pages: a new version of the note with the flag changed.
pub async fn note_pin(
    State(app): State<App>,
    headers: HeaderMap,
    axum::extract::Path((space, id)): axum::extract::Path<(String, String)>,
    Form(form): Form<PinForm>,
) -> Response {
    if !csrf_ok(&headers, &form.csrf) {
        return (StatusCode::FORBIDDEN, page("Sécurité", "<h1>Session expirée</h1><p>Votre session est ancienne. <a href=\"/\">Reconnectez-vous</a>, puis réessayez.</p>"))
            .into_response();
    }
    let Some(account) = current_account(&app, &headers) else {
        return Redirect::to("/").into_response();
    };
    let Some(mut store) = app.memory(&account) else { return unavailable() };
    let Ok(state) = store.state() else { return unavailable() };
    let Some(note) = state.note(&account, &space, &id).filter(|note| is_live(note)) else {
        return StatusCode::NOT_FOUND.into_response();
    };
    let wanted = form.pinned == "1";
    if note.pinned != wanted {
        let payload = arcula_core::NotePayload {
            note_id: Some(note.id.clone()),
            title: note.title.clone(),
            body: note.body.clone(),
            tags: note.tags.clone(),
            links: note.links.clone(),
            source: note.source.clone(),
            pinned: wanted,
            replaces: note.replaces.clone(),
        };
        let Ok(value) = serde_json::to_value(payload) else { return unavailable() };
        if store.append(&account, &space, EventKind::NoteUpdated, "web", value).is_err() {
            return unavailable();
        }
    }
    let target = if form.back == "note" {
        format!("/app/note/{}/{}", crate::ui::enc(&space), crate::ui::enc(&id))
    } else {
        format!("/app/space/{}", crate::ui::enc(&space))
    };
    Redirect::to(&target).into_response()
}

/// Length at which automatic titles (first line of the text) are cut.
const AUTO_TITLE_CHARS: usize = 80;

/// Title to show: an automatic title cut in the middle of the first line ends on a whole
/// word followed by an ellipsis, instead of half a word.
pub(crate) fn display_title(title: &str, body: &str) -> String {
    let title = title.trim();
    let first = body
        .lines()
        .map(str::trim)
        .find(|line| !line.is_empty())
        .unwrap_or("")
        .trim_start_matches('#')
        .trim();
    // A first line that only adds punctuation after the title (« Bilan : ») is the title itself.
    let longer = first.starts_with(title) && first[title.len()..].chars().any(char::is_alphanumeric);
    let cut = !title.is_empty() && (longer || title.chars().count() == AUTO_TITLE_CHARS);
    if !cut || title.ends_with('…') {
        return title.to_string();
    }
    let on_word_end = first.starts_with(title)
        && first[title.len()..].starts_with(char::is_whitespace);
    let kept = match title.rfind(char::is_whitespace) {
        _ if on_word_end => title,
        Some(at) if at >= title.len() / 2 => &title[..at],
        _ => title,
    };
    let kept = kept.trim_end_matches(|c: char| c.is_whitespace() || ",;:—–-(«".contains(c));
    format!("{kept}…")
}

/// Breadcrumb trail on one line: every level is a link, the last one gives way first
/// and ends with an ellipsis when the line is too short.
fn trail(language: Language, levels: &[(String, String)]) -> String {
    let mut out = format!(
        "<p class=\"crumbs trail\"><a href=\"/app\">{}</a>",
        language.text(i18n::MEMORY)
    );
    for (href, label) in levels {
        out.push_str(&format!(
            "<span class=\"sep\" aria-hidden=\"true\">›</span><a href=\"{href}\" title=\"{label}\">{label}</a>",
            label = escape(label)
        ));
    }
    out.push_str("</p>");
    out
}

fn space_levels(tree: &crate::ui::TreeData, spaces: impl IntoIterator<Item = String>) -> Vec<(String, String)> {
    spaces
        .into_iter()
        .map(|space| {
            (
                format!("/app/space/{}", crate::ui::enc(&space)),
                tree.label(&space).to_string(),
            )
        })
        .collect()
}

pub(crate) fn note_title(note: &arcula_core::Note) -> String {
    display_title(&note.title, &note.body)
}

/// Body to show under a title: without its first line when that line is the title (with or
/// without `#`). When an automatic title is the start of a longer first line, only the rest of
/// that line stays, after an ellipsis, so nothing is lost. The stored text never changes.
pub(crate) fn body_without_title<'a>(title: &str, body: &'a str) -> std::borrow::Cow<'a, str> {
    use std::borrow::Cow;
    let title = title.trim();
    if title.is_empty() {
        return Cow::Borrowed(body);
    }
    // Byte range of the first non-empty line.
    let mut start = 0;
    let mut line = "";
    for raw in body.split_inclusive('\n') {
        if !raw.trim().is_empty() {
            line = raw;
            break;
        }
        start += raw.len();
    }
    if line.is_empty() {
        return Cow::Borrowed(body);
    }
    let end = start + line.len();
    let text = line.trim();
    let heading = match text.trim_start_matches('#') {
        rest if rest.len() < text.len()
            && text.len() - rest.len() <= 6
            && (rest.is_empty() || rest.starts_with(char::is_whitespace)) =>
        {
            rest.trim()
        }
        _ => text,
    };
    let rest_of_body = || body[end..].trim_start_matches(['\n', '\r']);
    let shown = display_title(title, body);
    let same = |a: &str, b: &str| {
        a.trim_end_matches(['.', ':']).trim_end() == b.trim_end_matches(['.', ':']).trim_end()
    };
    if shown == title && same(heading, title) {
        return Cow::Owned(rest_of_body().to_string());
    }
    // An automatic title (the first 80 characters, maybe less a trailing space) is shown
    // cut: keep what the first line says after it. A shorter title that only starts like
    // the line is a title of its own, and the text stays whole.
    if title.chars().count() + 1 < AUTO_TITLE_CHARS || !heading.starts_with(title) {
        return Cow::Borrowed(body);
    }
    let Some(stem) = shown.strip_suffix('…').map(str::trim_end).filter(|stem| !stem.is_empty()) else {
        return Cow::Borrowed(body);
    };
    let Some(tail) = heading.strip_prefix(stem) else {
        return Cow::Borrowed(body);
    };
    let tail = tail.trim_start();
    if tail.chars().all(|c| c.is_ascii_punctuation() || c.is_whitespace() || c == '…') {
        return Cow::Owned(rest_of_body().to_string());
    }
    let newline = if line.ends_with('\n') { "\n" } else { "" };
    Cow::Owned(format!("…{tail}{newline}{}", &body[end..]))
}

/// One-line preview of a note under its title, without the title repeated.
pub(crate) fn note_excerpt(note: &arcula_core::Note) -> String {
    excerpt(&body_without_title(&note.title, &note.body))
}

/// Link to a note in a list: the title stays on one line, with an ellipsis when too long.
fn note_link(note: &arcula_core::Note) -> String {
    let title = note_title(note);
    format!(
        "<a href=\"/app/note/{}/{}\" title=\"{}\"><span class=\"nt\">{}</span></a>",
        crate::ui::enc(&note.space),
        crate::ui::enc(&note.id),
        escape(&title),
        escape(&title)
    )
}

fn note_item(note: &arcula_core::Note, language: Language) -> String {
    let mut line = when(note.updated_at, language);
    if !note.tags.is_empty() {
        line = format!("{} · {}", line, note.tags.join(" · "));
    }
    format!(
        "<li>{}<span class=\"excerpt\">{}</span></li>",
        note_link(note),
        escape(&line)
    )
}

const NOTE_FEED_BATCH: usize = 15;
/// Cards of files and tables shown for one day.
const DAY_CARDS: usize = 8;
/// Days holding only files or tables, past the last note.
const FILE_DAYS: usize = 30;

type FeedPosition = (i64, i64);

/// Which part of the memory a note belongs to, for the feed filter. The first matching rule wins:
/// configured work roots are « Travail »; configured agent roots and notes tagged as journals,
/// todos or automatic reports are « Agents »; everything else is « Mes notes ».
#[derive(Clone, Copy, PartialEq, Eq)]
enum FeedGroup { Mine, Agents, Work }

/// Which root spaces count as work or as agents' ground is a deployment choice: it comes from
/// `ARCULA_FEED_WORK_ROOTS` and `ARCULA_FEED_AGENT_ROOTS` (comma separated space names).
fn feed_roots(cell: &'static std::sync::OnceLock<Vec<String>>, variable: &str) -> &'static [String] {
    cell.get_or_init(|| {
        std::env::var(variable).unwrap_or_default().split(',')
            .map(|name| name.trim().to_string()).filter(|name| !name.is_empty()).collect()
    })
}
const AGENT_TAGS: [&str; 10] = ["dev", "page-du-jour", "journal", "todo", "nuit", "nuit-pro", "relais-nuit", "github-bref", "ecart", "instructions"];

fn feed_group(tree: &crate::ui::TreeData, note: &arcula_core::Note) -> FeedGroup {
    space_group(tree, &note.space, &note.tags)
}

/// The group of anything filed in a space, with its tags when it has some.
fn space_group(tree: &crate::ui::TreeData, space: &str, tags: &[String]) -> FeedGroup {
    let root = tree.ancestors(space).into_iter().next().unwrap_or_else(|| space.to_string());
    static WORK: std::sync::OnceLock<Vec<String>> = std::sync::OnceLock::new();
    static AGENTS: std::sync::OnceLock<Vec<String>> = std::sync::OnceLock::new();
    static WORK_WORDS: std::sync::OnceLock<Vec<String>> = std::sync::OnceLock::new();
    // Work words (`ARCULA_FEED_WORK_WORDS`, comma separated) are matched in tags and in the space names, wherever the note is filed.
    let words = feed_roots(&WORK_WORDS, "ARCULA_FEED_WORK_WORDS");
    let work_tagged = tags.iter().any(|tag| {
        let tag = tag.to_lowercase();
        tag == "depuis-travail" || words.iter().any(|word| tag.contains(word.as_str()))
    }) || (!words.is_empty() && tree.ancestors(space).iter().map(String::as_str).chain(std::iter::once(space))
        .any(|space| { let space = space.to_lowercase(); words.iter().any(|word| space.contains(word.as_str())) }));
    if work_tagged || feed_roots(&WORK, "ARCULA_FEED_WORK_ROOTS").contains(&root) {
        FeedGroup::Work
    } else if feed_roots(&AGENTS, "ARCULA_FEED_AGENT_ROOTS").contains(&root)
        || tags.iter().any(|tag| { let tag = tag.to_lowercase(); AGENT_TAGS.contains(&tag.as_str()) || tag.starts_with("dev/") })
    {
        FeedGroup::Agents
    } else {
        FeedGroup::Mine
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum FeedView { Mine, Agents, Work, All }

impl FeedView {
    fn parse(value: Option<&str>) -> Self {
        match value {
            Some("agents") => Self::Agents,
            Some("travail") => Self::Work,
            Some("mes-notes") => Self::Mine,
            _ => Self::All,
        }
    }
    fn param(self) -> &'static str {
        match self { Self::Mine => "mes-notes", Self::Agents => "agents", Self::Work => "travail", Self::All => "" }
    }
    fn shows(self, group: FeedGroup) -> bool {
        match self {
            Self::All => true,
            Self::Mine => group == FeedGroup::Mine,
            Self::Agents => group == FeedGroup::Agents,
            Self::Work => group == FeedGroup::Work,
        }
    }
    /// Query string that keeps the view, to append after `?` (with a leading `&` when not empty).
    fn query(self) -> String {
        if self.param().is_empty() { String::new() } else { format!("&vue={}", self.param()) }
    }
}

/// A title that says nothing by itself (« Todo », a bare date): the card shows the space and the
/// first open item instead. The stored title never changes.
fn is_generic_title(title: &str) -> bool {
    let t = title.trim().trim_end_matches(|c: char| c == '.' || c == ':').trim().to_lowercase();
    if t.chars().count() <= 2 {
        return true;
    }
    if matches!(t.as_str(), "todo" | "to-do" | "to do" | "notes" | "note" | "plan" | "suivi" | "brouillon" | "journal" | "memo" | "mémo") {
        return true;
    }
    let digits = |s: &str| !s.is_empty() && s.chars().all(|c| c.is_ascii_digit());
    let parts: Vec<&str> = t.split(|c| c == '-' || c == '/').collect();
    (parts.len() == 3 || parts.len() == 2) && parts.iter().all(|part| digits(part))
}

/// First open item of a note: the first list line that is not done, else the first plain line.
fn first_open_item(title: &str, body: &str) -> String {
    let lines = || body.lines().map(str::trim).filter(|line| !line.is_empty());
    let marker = |line: &str| -> Option<String> {
        let rest = line.strip_prefix("- ").or_else(|| line.strip_prefix("* "))
            .or_else(|| {
                let digits = line.chars().take_while(char::is_ascii_digit).count();
                (digits > 0 && digits < 4).then(|| line[digits..].strip_prefix('.').or_else(|| line[digits..].strip_prefix(')'))).flatten()
            })?;
        Some(rest.trim().to_string())
    };
    let done = |item: &str| {
        let lower = item.to_lowercase();
        lower.starts_with("[x]") || lower.starts_with("~~") || item.starts_with('✅') || ["fait", "retiré", "terminé", "clos"].iter().any(|word| lower.starts_with(word))
    };
    let clean = |item: &str| crate::md::to_plain(item.trim_start_matches("[ ]").trim());
    let pick = lines().filter_map(|line| marker(line)).find(|item| !done(item)).map(|item| clean(&item))
        .or_else(|| lines().find(|line| !line.starts_with('#')).map(|line| clean(line)))
        .unwrap_or_default();
    // A leading date (« 2026-12-17 : », « 17/12 : ») says when, not what.
    let pick = {
        let trimmed = pick.trim();
        let end = trimmed.find(|c: char| !(c.is_ascii_digit() || c == '-' || c == '/')).unwrap_or(trimmed.len());
        let (date, rest) = trimmed.split_at(end);
        let dated = date.len() >= 5 && date.chars().filter(|c| *c == '-' || *c == '/').count() >= 1;
        match rest.trim_start().strip_prefix(|c: char| c == ':' || c == ',' || c == '—' || c == '-') {
            Some(rest) if dated && !rest.trim().is_empty() => rest.trim().to_string(),
            _ => trimmed.to_string(),
        }
    };
    let pick = pick.as_str();
    if pick.is_empty() || pick.eq_ignore_ascii_case(title.trim()) {
        return String::new();
    }
    let mut short: String = pick.chars().take(70).collect();
    if pick.chars().count() > 70 {
        if let Some(at) = short.rfind(char::is_whitespace) {
            if at >= 40 { short.truncate(at); }
        }
        let trimmed = short.trim_end_matches(|c: char| c.is_whitespace() || ",;:—–-(«".contains(c)).to_string();
        return format!("{trimmed}…");
    }
    short
}

fn feed_position(note: &arcula_core::Note) -> FeedPosition {
    (note.created_at, note.last_seq)
}

fn feed_link(note: &arcula_core::Note, label: &str, description: &str, content: &str) -> String {
    format!(
        r#"<a href="/app/note/{}/{}" aria-label="{}"{description}>{content}</a>"#,
        crate::ui::enc(&note.space),
        crate::ui::enc(&note.id),
        escape(label),
    )
}

/// The continuation contains one batch. Its boundary is a value, so editing
/// or deleting the last note of the previous batch cannot move that boundary.
fn note_feed_batch(
    tree: &crate::ui::TreeData,
    notes: &[&arcula_core::Note],
    arrivals: &[crate::home::Arrival<'_>],
    before: Option<FeedPosition>,
    view: FeedView,
    language: Language,
    zone: &crate::home::Zone,
) -> String {
    use crate::civil::format_date;

    let start = before.map_or(0, |key| notes.partition_point(|note| feed_position(note) >= key));
    let end = (start + NOTE_FEED_BATCH).min(notes.len());
    let mut html = String::new();
    let card_title = |note: &arcula_core::Note| {
        let title = note_title(note);
        if title.is_empty() {
            language.text(i18n::UNTITLED_NOTE).to_owned()
        } else if is_generic_title(&title) {
            let item = first_open_item(&title, &note.body);
            let head = format!("{} {}", title.trim().trim_end_matches(|c: char| c == '.' || c == ':'), tree.label(&note.space));
            if item.is_empty() { head } else { format!("{head} : {item}") }
        } else {
            title
        }
    };
    let titles: std::collections::HashSet<_> = notes[start..end].iter()
        .map(|note| card_title(note))
        .collect();
    let space_path = |note: &arcula_core::Note| {
        let path = tree.ancestors(&note.space);
        path.iter().map(|name| tree.label(name))
            .chain(std::iter::once(tree.label(&note.space)))
            .collect::<Vec<_>>().join(" › ")
    };
    let mut homonyms = std::collections::HashMap::<_, Vec<_>>::new();
    for note in notes {
        let title = card_title(note);
        if titles.contains(&title) {
            let at = note.created_at;
            homonyms.entry((title, space_path(note), zone.day(at), zone.clock(at)))
                .or_default().push((note.created_at, note.space.as_str(), note.id.as_str()));
        }
    }
    for matches in homonyms.values_mut() {
        matches.sort_unstable();
    }
    // Each batch carries the files and tables of the days it covers: from the day
    // after the previous batch down to the day of its own last note.
    let above = before.map(|(at, _)| zone.day(at));
    let below = (end < notes.len()).then(|| zone.day(notes[end - 1].created_at));
    let mut days = std::collections::BTreeMap::<i64, (Vec<crate::home::Arrival>, &[&arcula_core::Note])>::new();
    for group in notes[start..end].chunk_by(|a, b| zone.day(a.created_at) == zone.day(b.created_at)) {
        days.entry(zone.day(group[0].created_at)).or_default().1 = group;
    }
    for arrival in arrivals {
        let day = zone.day(arrival.at());
        if above.is_none_or(|limit| day < limit) && below.is_none_or(|limit| day >= limit) {
            days.entry(day).or_default().0.push(*arrival);
        }
    }
    // Past the last note, only so many days of files.
    let oldest_note = notes[start..end].last().map(|note| zone.day(note.created_at));
    let without_notes: Vec<i64> = days.keys().rev().copied()
        .filter(|day| oldest_note.is_none_or(|oldest| *day < oldest))
        .collect();
    let more_days = without_notes.len() > FILE_DAYS;
    for day in without_notes.iter().skip(FILE_DAYS) {
        days.remove(day);
    }
    if days.is_empty() {
        return if before.is_some() {
            format!("<p>{}</p>", language.text(i18n::NO_OLDER_NOTES))
        } else {
            format!("<div class=\"empty\">{}</div>", language.text(i18n::NO_RECENT_NOTES))
        };
    }
    let today = zone.day(arcula_core::now());
    let date_of = |day: i64| crate::words::localized_date(&format_date(day), language, false);
    if before.is_none() && !days.contains_key(&today) {
        html.push_str(&format!(
            r#"<div class="day"><h3 class="note-day" id="feed-today"><span class="day-word">{word}</span> <time datetime="{date}">{label}</time></h3><div class="day-empty"><p>{nothing}</p><a class="btn" href="/app/new">{new}</a></div></div>"#,
            word = language.text(i18n::DAY_TODAY),
            date = format_date(today),
            label = escape(&date_of(today)),
            nothing = language.text(i18n::NOTHING_TODAY),
            new = language.text(i18n::NEW_NOTE),
        ));
    }
    for (day, (objects, group)) in days.into_iter().rev() {
        let date = format_date(day);
        let date_label = date_of(day);
        let word = match today - day {
            0 => format!(r#"<span class="day-word">{}</span> "#, language.text(i18n::DAY_TODAY)),
            1 => format!(r#"<span class="day-word">{}</span> "#, language.text(i18n::DAY_YESTERDAY)),
            _ => String::new(),
        };
        html.push_str(&format!(
            r#"<div class="day" data-day="{date}"><h3 class="note-day" id="feed-day-{date}">{word}<time datetime="{date}">{label}</time></h3>"#,
            label = escape(&date_label)
        ));
        if !objects.is_empty() {
            html.push_str(&format!(r#"<ul class="day-objects" role="list" aria-labelledby="feed-day-{date}">"#));
            for object in objects.iter().take(DAY_CARDS) {
                html.push_str(&crate::home::card(*object, &tree.label(object.space()), zone, language));
            }
            if let Some(hidden) = objects.get(DAY_CARDS..).filter(|rest| !rest.is_empty()) {
                let page = if hidden.iter().any(|object| object.is_file()) { "/app/files" } else { "/app/bases" };
                html.push_str(&format!(
                    r#"<li class="day-more"><a href="{page}">{}</a></li>"#,
                    language.format(i18n::DAY_MORE, &[("count", &hidden.len().to_string())]),
                ));
            }
            html.push_str("</ul>");
        }
        if !group.is_empty() {
            html.push_str(&format!(
                r#"<ul class="bento note-edition" role="list" aria-labelledby="feed-day-{date}">"#
            ));
        }
        for note in group {
            let title = card_title(note);
            let space = space_path(note);
            let clock = zone.clock(note.created_at);
            let matches = &homonyms[&(title.clone(), space.clone(), zone.day(note.created_at), clock.clone())];
            let title = if matches.len() > 1 {
                let key = (note.created_at, note.space.as_str(), note.id.as_str());
                let rank = matches.binary_search(&key).expect("note in its homonym group") + 1;
                language.format(i18n::NOTE_FEED_HOMONYM, &[("title", &title), ("rank", &rank.to_string())])
            } else {
                title
            };
            let label = format!("{title}, {space}, {date_label}, {clock}");
            let resume = if before.is_some() && std::ptr::eq(*note, notes[start]) {
                " data-feed-resume"
            } else {
                ""
            };
            use base64::{engine::general_purpose::URL_SAFE_NO_PAD, Engine as _};
            let space_id = URL_SAFE_NO_PAD.encode(&note.space);
            let note_id = URL_SAFE_NO_PAD.encode(&note.id);
            let preview = note_excerpt(note);
            let (preview, description) = if preview.is_empty() {
                (String::new(), String::new())
            } else {
                let id = format!("feed-excerpt-{space_id}.{note_id}");
                (
                    format!(r#"<p class="note-preview" id="{id}">{}</p>"#, escape(&preview)),
                    format!(r#" aria-describedby="{id}""#),
                )
            };
            let tags = if note.tags.is_empty() {
                String::new()
            } else {
                let chips: String = note.tags.iter()
                    .map(|tag| format!(r#"<span class="note-tag">{}</span>"#, escape(tag)))
                    .collect();
                format!(r#"<span class="note-tags">{chips}</span>"#)
            };
            let article = format!(
                r#"<h4 class="note-title">{title}</h4><span class="note-meta"><span class="note-resume-date"><time datetime="{date}">{day}</time> · </span>{space} · {clock}</span>{preview}{tags}"#,
                title = escape(&title),
                day = escape(&date_label),
                space = escape(&space),
            );
            html.push_str(&format!(
                r#"<li id="feed-note-{space_id}.{note_id}" tabindex="-1"{resume}>{}</li>"#,
                feed_link(note, &label, &description, &article),
            ));
        }
        if !group.is_empty() {
            html.push_str("</ul>");
        }
        html.push_str("</div>");
    }
    if more_days {
        html.push_str(&format!(r#"<p><a class="btn quiet" href="/app/files">{}</a></p>"#, language.text(i18n::OLDER_FILES)));
    }
    if end < notes.len() {
        let (at, seq) = feed_position(notes[end - 1]);
        html.push_str(&format!(
            r#"<a class="btn quiet" data-feed-more href="/app?before={at}:{seq}{view}#notes-feed">{}</a>"#,
            language.text(i18n::OLDER_NOTES),
            view = view.query(),
        ));
    }
    html
}

#[derive(Deserialize)]
pub struct NoteFeedQuery {
    before: Option<String>,
    fragment: Option<String>,
    vue: Option<String>,
}

pub async fn app_home(
    State(app): State<App>,
    headers: HeaderMap,
    axum::extract::Query(query): axum::extract::Query<NoteFeedQuery>,
) -> Response {
    let language = Language::negotiate(&headers);
    let Some(account) = current_account(&app, &headers) else {
        return Redirect::to("/").into_response();
    };
    if ensure_storage(&app).is_none() {
        return Redirect::to("/setup").into_response();
    }
    if app.memory(&account).is_none()
        && crate::keyring::Keyring::path(&app.accounts_dir.join(&account)).exists()
    {
        return Redirect::to("/unlock").into_response();
    }
    let store = match app.memory(&account) {
        Some(store) => store,
        None => return localized_unavailable(language),
    };
    let state = match store.state() {
        Ok(state) => state,
        Err(_) => return localized_unavailable(language),
    };
    let before = query.before.as_deref().and_then(|value| {
        let (at, seq) = value.split_once(':')?;
        Some((at.parse().ok()?, seq.parse().ok()?))
    });
    let tree = crate::ui::TreeData::build(&state, &account);
    let view = FeedView::parse(query.vue.as_deref());
    let mut everything: Vec<&arcula_core::Note> = state
        .notes
        .values()
        .filter(|note| note.account == account && is_live(note))
        .collect();
    everything.sort_by_key(|note| std::cmp::Reverse(feed_position(note)));
    let notes: Vec<&arcula_core::Note> = everything.iter().copied()
        .filter(|note| view.shows(feed_group(&tree, note)))
        .collect();
    crate::derive::prune(&app, &account, &state);
    // A chip counts what its view lists: notes, files and tables.
    let mut arrivals = crate::home::arrivals(&state, &account);
    let mut counts = [0usize; 3];
    for note in &everything {
        counts[feed_group(&tree, note) as usize] += 1;
    }
    for arrival in &arrivals {
        counts[space_group(&tree, arrival.space(), &[]) as usize] += 1;
    }
    let listed = everything.len() + arrivals.len();
    arrivals.retain(|arrival| view.shows(space_group(&tree, arrival.space(), &[])));
    let zone = crate::home::Zone::from_headers(&headers);

    if query.fragment.as_deref() == Some("1") {
        let batch = note_feed_batch(&tree, &notes, &arrivals, before, view, language, &zone);
        let mut response = Html(format!(r#"<div data-feed-batch>{batch}</div>"#)).into_response();
        language.set_headers(response.headers_mut());
        return response;
    }

    let stats = crate::stats::compute(&state, &account, None);
    let title = language.text(i18n::MY_MEMORY);
    let mut content = format!(r#"<div class="note-home-head"><h1>{title}</h1></div>"#);
    if everything.is_empty() && tree.total() == 0 {
        content.push_str(&format!(
            "<div class=\"empty\"><strong>{}</strong><p>{}</p><p><a class=\"btn\" href=\"/brancher\">{}</a></p></div>",
            language.text(i18n::MEMORY_EMPTY),
            language.text(i18n::MEMORY_EMPTY_HELP),
            language.text(i18n::CONNECT_ASSISTANT),
        ));
    } else {
        content.push_str(&format!(
            r#"<section class="note-feed" aria-labelledby="notes-feed" data-zone="{}"><h2 id="notes-feed" tabindex="-1">{}</h2><p class="note-date-hint">{}</p>"#,
            escape(zone.name()),
            language.text(i18n::NOTES_FEED),
            language.text(i18n::NOTE_FEED_DATES),
        ));
        let chip = |target: FeedView, label: &str, count: usize| {
            let href = if target.param().is_empty() { "/app#notes-feed".to_string() } else { format!("/app?vue={}#notes-feed", target.param()) };
            let current = if target == view { r#" aria-current="true""# } else { "" };
            format!(r#"<a class="chip" href="{href}"{current}>{} <span class="chip-count">{count}</span></a>"#, escape(label))
        };
        content.push_str(&format!(
            r#"<nav class="chips feed-views" aria-label="{}">{}{}{}{}</nav>"#,
            escape(language.text(i18n::FEED_VIEWS)),
            chip(FeedView::Mine, language.text(i18n::FEED_MINE), counts[FeedGroup::Mine as usize]),
            chip(FeedView::Agents, language.text(i18n::FEED_AGENTS), counts[FeedGroup::Agents as usize]),
            chip(FeedView::Work, language.text(i18n::FEED_WORK), counts[FeedGroup::Work as usize]),
            chip(FeedView::All, language.text(i18n::FEED_ALL), listed),
        ));
        if before.is_some() {
            let start = if view.param().is_empty() { "/app#notes-feed".to_string() } else { format!("/app?vue={}#notes-feed", view.param()) };
            content.push_str(&format!(
                r#"<a href="{start}">{}</a>"#,
                language.text(i18n::NOTE_FEED_START),
            ));
        }
        content.push_str(&format!(
            r#"<div data-feed-batch>{}</div><p role="status" data-feed-status data-loaded="{}" data-skip="{}" data-end="{}" data-missing="{}" data-failed="{}"></p>"#,
            note_feed_batch(&tree, &notes, &arrivals, before, view, language, &zone),
            escape(language.text(i18n::NOTE_FEED_LOADED)),
            escape(language.text(i18n::NOTE_FEED_SKIPPED)),
            escape(language.text(i18n::NO_OLDER_NOTES)),
            escape(language.text(i18n::NOTE_FEED_RESUME_MISSING)),
            escape(language.text(i18n::NOTE_FEED_FAILED)),
        ));
        content.push_str(include_str!("note_feed.html"));
        content.push_str("</section>");
        content.push_str(&format!(
            "<div class=\"stats\"><div class=\"stat\"><span class=\"stat-ico c-coral\">{}</span><strong>{}</strong><span class=\"stat-lbl\">{}</span></div><div class=\"stat\"><span class=\"stat-ico c-blue\">{}</span><strong>{}</strong><span class=\"stat-lbl\">{}</span></div><div class=\"stat\"><span class=\"stat-ico c-green\">{}</span><strong>{}</strong><span class=\"stat-lbl\">{}</span></div><div class=\"stat\"><span class=\"stat-ico c-purple\">{}</span><strong>{}</strong><span class=\"stat-lbl\">{}</span></div></div>",
            crate::ui::icon("pen"),
            everything.len(), language.text(if everything.len() == 1 { i18n::NOTE } else { i18n::NOTE_COUNT }),
            crate::ui::icon("folder"),
            tree.total(), language.text(if tree.total() == 1 { i18n::SPACE } else { i18n::SPACE_COUNT }),
            crate::ui::icon("dash"),
            stats.dashboards, language.text(if stats.dashboards == 1 { i18n::DASHBOARD } else { i18n::DASHBOARD_COUNT }),
            crate::ui::icon("table"),
            stats.bases, language.text(if stats.bases == 1 { i18n::BASE } else { i18n::BASE_COUNT })
        ));
    }
    let mut response = memory_page(
        language,
        title,
        &crate::ui::memory_layout_in_language(&tree, None, &content, language),
    );
    if tree.total() > 0 {
        response.extensions_mut().insert(crate::ui::NoteCreationAvailable);
    }
    response
}

#[derive(Deserialize)]
pub struct NewNoteForm {
    #[serde(default)]
    pub csrf: String,
    #[serde(default)]
    pub space: String,
    #[serde(default)]
    pub title: String,
    #[serde(default)]
    pub body: String,
}

fn new_note_form(
    language: Language,
    tree: &crate::ui::TreeData,
    csrf: &str,
    error: Option<&str>,
    sent: Option<(&str, &str, &str)>,
) -> String {
    let mut options = String::new();
    for name in tree.all() {
        let selected = sent.is_some_and(|(space, _, _)| space == name);
        options.push_str(&format!(
            "<option value=\"{}\"{}>{}</option>",
            escape(&name),
            if selected { " selected" } else { "" },
            escape(tree.label(&name))
        ));
    }
    let sent_title = sent.map(|(_, title, _)| escape(title)).unwrap_or_default();
    let sent_body = sent.map(|(_, _, body)| escape(body)).unwrap_or_default();
    let banner = error
        .map(|error| format!("<div class=\"banner err\">{}</div>", escape(error)))
        .unwrap_or_default();
    format!(
        "<p class=\"crumbs\"><a href=\"/app\">{home}</a> › {title}</p>\
         <h1>{title}</h1>\
         <p class=\"muted\">{help}</p>\
         {banner}\
         <form class=\"note-form\" method=\"post\" action=\"/app/new\">\
           <input type=\"hidden\" name=\"csrf\" value=\"{csrf}\">\
           <div class=\"card\">\
             <label for=\"space\">{space_label}</label>\
             <select id=\"space\" name=\"space\">{options}</select>\
             <label for=\"title\">{title_label}</label>\
             <input type=\"text\" id=\"title\" name=\"title\" required maxlength=\"200\" value=\"{sent_title}\">\
             <label for=\"body\">{body_label}</label>\
             <textarea id=\"body\" name=\"body\" rows=\"8\">{sent_body}</textarea>\
             <button type=\"submit\">{save}</button>\
           </div>\
         </form>",
        home = language.text(i18n::MY_MEMORY),
        title = language.text(i18n::NEW_NOTE),
        help = language.text(i18n::NEW_NOTE_HELP),
        space_label = language.text(i18n::NEW_NOTE_SPACE),
        title_label = language.text(i18n::NEW_NOTE_TITLE),
        body_label = language.text(i18n::NEW_NOTE_BODY),
        save = language.text(i18n::NEW_NOTE_SAVE),
    )
}

pub async fn new_note_page(State(app): State<App>, headers: HeaderMap) -> Response {
    let language = Language::negotiate(&headers);
    let Some(account) = current_account(&app, &headers) else {
        return Redirect::to("/").into_response();
    };
    let store = match app.memory(&account) {
        Some(store) => store,
        None => return localized_unavailable(language),
    };
    let state = match store.state() {
        Ok(state) => state,
        Err(_) => return localized_unavailable(language),
    };
    let tree = crate::ui::TreeData::build(&state, &account);
    if tree.total() == 0 {
        return Redirect::to("/app").into_response();
    }
    let content = new_note_form(language, &tree, &csrf_token(&headers), None, None);
    memory_page(
        language,
        language.text(i18n::NEW_NOTE),
        &crate::ui::memory_layout_in_language(&tree, None, &content, language),
    )
}

pub async fn new_note_save(
    State(app): State<App>,
    headers: HeaderMap,
    Form(form): Form<NewNoteForm>,
) -> Response {
    let language = Language::negotiate(&headers);
    if !csrf_ok(&headers, &form.csrf) {
        return (StatusCode::FORBIDDEN, page("Sécurité", "<h1>Session expirée</h1><p>Votre session est ancienne. <a href=\"/\">Reconnectez-vous</a>, puis réessayez.</p>"))
            .into_response();
    }
    let Some(account) = current_account(&app, &headers) else {
        return Redirect::to("/").into_response();
    };
    let mut store = match app.memory(&account) {
        Some(store) => store,
        None => return localized_unavailable(language),
    };
    let state = match store.state() {
        Ok(state) => state,
        Err(_) => return localized_unavailable(language),
    };
    let tree = crate::ui::TreeData::build(&state, &account);
    let title = form.title.trim().to_string();
    let body = form.body.trim().to_string();
    let known_space = state
        .spaces
        .contains_key(&(account.clone(), form.space.clone()))
        || state
            .notes
            .values()
            .any(|note| note.account == account && note.space == form.space);
    let error: Option<String> = if title.is_empty() {
        Some(language.text(i18n::NEW_NOTE_NEEDS_TITLE).to_string())
    } else if !known_space {
        Some(language.text(i18n::NO_SUCH_SPACE).to_string())
    } else {
        let auth = arcula_core::KeyAuth::local(&account);
        match crate::compat::guard_text(&app, &state, &auth, &[form.space.as_str()], &format!("{title}\n{body}"), false) {
            Ok(_) => None,
            Err((_, detail)) => Some(detail),
        }
    };
    if let Some(error) = &error {
        let content = new_note_form(
            language,
            &tree,
            &csrf_token(&headers),
            Some(error),
            Some((&form.space, &title, &body)),
        );
        let mut response = memory_page(
            language,
            language.text(i18n::NEW_NOTE),
            &crate::ui::memory_layout_in_language(&tree, None, &content, language),
        );
        *response.status_mut() = StatusCode::BAD_REQUEST;
        return response;
    }
    let note_id = crate::compat::new_id();
    let payload = arcula_core::NotePayload {
        note_id: Some(note_id.clone()),
        title,
        body,
        tags: Vec::new(),
        links: Vec::new(),
        source: None,
        pinned: false,
        replaces: None,
    };
    let Ok(value) = serde_json::to_value(payload) else {
        return localized_unavailable(language);
    };
    if store
        .append(&account, &form.space, EventKind::NoteCreated, "web", value)
        .is_err()
    {
        return localized_unavailable(language);
    }
    Redirect::to(&format!(
        "/app/note/{}/{}",
        crate::ui::enc(&form.space),
        crate::ui::enc(&note_id)
    ))
    .into_response()
}

/// « Mes appareils » : les sessions ouvertes du compte, groupées par appareil puis
/// par jour de connexion. Chaque ligne peut être fermée, la sienne comprise.
pub async fn devices_page(State(app): State<App>, headers: HeaderMap) -> Response {
    let Some(account) = current_account(&app, &headers) else {
        return Redirect::to("/").into_response();
    };
    let language = Language::negotiate(&headers);
    let session = session_token(&headers).unwrap_or_default();
    let fingerprint = {
        // La même empreinte que la page emploie pour désigner une session.
        use sha2::Digest;
        let digest = sha2::Sha256::digest(session.as_bytes());
        let mut text = String::new();
        for byte in &digest[..8] {
            text.push_str(&format!("{byte:02x}"));
        }
        text
    };
    let sessions = app
        .store
        .read()
        .sessions_of(&account, arcula_core::now())
        .unwrap_or_default();
    let closed = headers
        .get(header::COOKIE)
        .and_then(|value| value.to_str().ok())
        .map(|cookies| cookies.split(';').any(|part| part.trim() == format!("{FLASH_COOKIE}=device-closed")))
        .unwrap_or(false);
    let mut body = format!("<h1>{}</h1>", language.text(i18n::ACCOUNT_DEVICES));
    if closed {
        body.push_str(&format!("<p class=\"ok\">{}</p>", language.text(i18n::DEVICES_CLOSED)));
    }
    body.push_str(&format!("<p class=\"lead\">{}</p>", language.text(i18n::DEVICES_INTRO)));
    if sessions.is_empty() {
        body.push_str(&format!("<p>{}</p>", language.text(i18n::DEVICES_NONE)));
    }
    // Groupes : l'appareil d'abord, puis le jour de la connexion, sinon cent
    // cinquante lignes d'un bloc ne se lisent pas.
    let mut devices: Vec<String> = Vec::new();
    let mut days: std::collections::BTreeMap<String, Vec<String>> = std::collections::BTreeMap::new();
    let mut rows: std::collections::BTreeMap<(String, String), Vec<&arcula_core::SessionInfo>> =
        std::collections::BTreeMap::new();
    for info in &sessions {
        let device = info
            .agent
            .clone()
            .map(|agent| device_label(&agent))
            .unwrap_or_else(|| language.text(i18n::DEVICES_UNKNOWN).to_string());
        let day = date_fr(info.created_at);
        if !devices.contains(&device) {
            devices.push(device.clone());
        }
        let list = days.entry(device.clone()).or_default();
        if !list.contains(&day) {
            list.push(day.clone());
        }
        rows.entry((device, day)).or_default().push(info);
    }
    for device in devices {
        body.push_str(&format!("<section class=\"card\"><h2>{}</h2>", escape(&device)));
        for day in days.get(&device).cloned().unwrap_or_default() {
            let Some(group) = rows.get(&(device.clone(), day.clone())) else { continue };
            body.push_str(&format!("<h3>{}</h3><ul class=\"accesses\">", escape(&day)));
            for info in group {
                let connected = language.format(
                    i18n::DEVICES_CONNECTED,
                    &[("date", &when(info.created_at, language))],
                );
                let used = match info.last_used_at {
                    Some(at) => language.format(i18n::DEVICES_LAST_USE, &[("date", &when(at, language))]),
                    None => language.text(i18n::DEVICES_NEVER).to_string(),
                };
                let mine = info.id == fingerprint;
                let here = if mine {
                    format!(" <span class=\"chip\">{}</span>", language.text(i18n::DEVICES_THIS))
                } else {
                    String::new()
                };
                let button = if mine {
                    language.text(i18n::DEVICES_CLOSE_THIS).to_string()
                } else {
                    language.text(i18n::DEVICES_CLOSE).to_string()
                };
                body.push_str(&format!(
                    r#"<li><div><strong>{connected}</strong>{here}<div>{used}</div></div><form method="post" action="/account/devices/close"><input type="hidden" name="id" value="{id}"><input type="hidden" name="csrf" value="{csrf}"><button class="{} small" type="submit">{button}</button></form></li>"#,
                    if mine { "danger" } else { "secondary" },
                    connected = escape(&connected),
                    here = here,
                    used = escape(&used),
                    id = escape(&info.id),
                    csrf = escape(&csrf_token(&headers)),
                    button = escape(&button),
                ));
            }
            body.push_str("</ul>");
        }
        body.push_str("</section>");
    }
    let mut response = memory_page(language, language.text(i18n::ACCOUNT_DEVICES), &body);
    if closed {
        if let Ok(value) = header::HeaderValue::from_str(&format!(
            "{FLASH_COOKIE}=; HttpOnly; SameSite=Strict; Path=/account/devices; Max-Age=0"
        )) {
            response.headers_mut().append(header::SET_COOKIE, value);
        }
    }
    response
}

/// Un libellé court et lisible à partir de l'en-tête d'un navigateur.
fn device_label(agent: &str) -> String {
    let agent = agent.to_ascii_lowercase();
    let system = if agent.contains("iphone") {
        "iPhone"
    } else if agent.contains("ipad") {
        "iPad"
    } else if agent.contains("android") {
        "Android"
    } else if agent.contains("mac os") || agent.contains("macintosh") {
        "Mac"
    } else if agent.contains("windows") {
        "Windows"
    } else if agent.contains("linux") {
        "Linux"
    } else {
        return agent[..agent.len().min(60)].to_string();
    };
    let browser = if agent.contains("edg/") {
        "Edge"
    } else if agent.contains("firefox") {
        "Firefox"
    } else if agent.contains("chrome") || agent.contains("crios") {
        "Chrome"
    } else if agent.contains("safari") {
        "Safari"
    } else {
        ""
    };
    if browser.is_empty() {
        system.to_string()
    } else {
        format!("{system} · {browser}")
    }
}

#[derive(serde::Deserialize)]
pub struct DeviceCloseForm {
    pub id: String,
    #[serde(default)]
    pub csrf: String,
}

/// Ferme une session du compte : la sienne, ou une autre. Aucun mot de passe n'est
/// demandé, et la fermeture prend effet tout de suite.
pub async fn devices_close(
    State(app): State<App>,
    headers: HeaderMap,
    Form(form): Form<DeviceCloseForm>,
) -> Response {
    let Some(account) = current_account(&app, &headers) else {
        return Redirect::to("/").into_response();
    };
    if !csrf_ok(&headers, &form.csrf) {
        return bad_request("Votre page a expiré : rechargez « Mes appareils » et recommencez.");
    }
    let mine = session_token(&headers)
        .map(|token| {
            if token.is_empty() {
                return false;
            }
            {
                let store = match app.store.lock() {
                    Ok(store) => store,
                    Err(_) => return false,
                };
                store.account_for_session(&token).ok().flatten().as_deref() == Some(account.as_str())
            }
        })
        .unwrap_or(false);
    let closed = match app.store.lock() {
        Ok(store) => store.close_session(&account, &form.id).unwrap_or(false),
        Err(_) => false,
    };
    if closed && mine {
        // Sa propre session vient de tomber : on le dit sur la page d'accueil.
        let mut response = Redirect::to("/").into_response();
        for cookie in [
            format!("{SESSION_COOKIE}=; HttpOnly; SameSite=Lax; Path=/; Max-Age=0"),
            format!("{CSRF_COOKIE}=; SameSite=Lax; Path=/; Max-Age=0"),
        ] {
            if let Ok(value) = header::HeaderValue::from_str(&cookie) {
                response.headers_mut().append(header::SET_COOKIE, value);
            }
        }
        return response;
    }
    if closed {
        return flash_to(&app, "device-closed", "/account/devices");
    }
    bad_request("Cette session n'existe plus.")
}

pub async fn account_page(
    State(app): State<App>,
    headers: HeaderMap,
) -> Response {
    let Some(account) = current_account(&app, &headers) else {
        return Redirect::to("/").into_response();
    };
    let language = Language::negotiate(&headers);
    let created = language.text(i18n::ACCOUNT_CREATED);
    let email_saved = language.text(i18n::ACCOUNT_EMAIL_SAVED);
    let password_saved = language.text(i18n::ACCOUNT_PASSWORD_SAVED);
    let remove = language.text(i18n::ACCOUNT_REMOVE);
    let no_passkey = language.text(i18n::ACCOUNT_NO_PASSKEY);
    let manage = language.text(i18n::ACCOUNT_MANAGE);
    let linked_title = language.text(i18n::ACCOUNT_LINKED);
    let linked_help = language.text(i18n::ACCOUNT_LINKED_HELP);
    let memory_id = language.text(i18n::ACCOUNT_MEMORY_ID);
    let identity = language.text(i18n::ACCOUNT_IDENTITY);
    let account_id = language.text(i18n::ACCOUNT_ACCOUNT_ID);
    let email = language.text(i18n::ACCOUNT_EMAIL);
    let current_password = language.text(i18n::ACCOUNT_CURRENT_PASSWORD);
    let save_email = language.text(i18n::ACCOUNT_SAVE_EMAIL);
    let email_help = language.text(i18n::ACCOUNT_EMAIL_HELP);
    let new_password = language.text(i18n::ACCOUNT_NEW_PASSWORD);
    let confirm_password = language.text(i18n::ACCOUNT_CONFIRM_PASSWORD);
    let change_password = language.text(i18n::ACCOUNT_CHANGE_PASSWORD);
    let passkey_title = language.text(i18n::ACCOUNT_PASSKEY_TITLE);
    let passkey_help = language.text(i18n::ACCOUNT_PASSKEY_HELP);
    let add_passkey = language.text(i18n::ACCOUNT_ADD_PASSKEY);
    let recovery = language.text(i18n::ACCOUNT_RECOVERY);
    let recovery_help = language.text(i18n::ACCOUNT_RECOVERY_HELP);
    let make_codes = language.text(i18n::ACCOUNT_MAKE_CODES);
    let intro = language.text(i18n::ACCOUNT_INTRO);
    let assistants = language.text(i18n::ACCOUNT_ASSISTANTS);
    let assistants_help = language.text(i18n::ACCOUNT_ASSISTANTS_HELP);
    let tutorial = language.text(i18n::ACCOUNT_TUTORIAL);
    let preparing = serde_json::json!(language.text(i18n::ACCOUNT_PREPARING));
    let cancelled = serde_json::json!(language.text(i18n::ACCOUNT_CANCELLED));
    let failed = serde_json::json!(language.text(i18n::ACCOUNT_FAILED));
    let passkey_failed = serde_json::json!(language.text(i18n::ACCOUNT_PASSKEY_FAILED));
    let flash = headers
        .get(header::COOKIE)
        .and_then(|value| value.to_str().ok())
        .and_then(|cookies| {
            cookies.split(';').find_map(|part| {
                part.trim()
                    .strip_prefix(FLASH_COOKIE)
                    .map(|value| value.trim_start_matches('=').to_string())
            })
        })
        .filter(|value| !value.is_empty());
    let (stored_email, created_at) = app
        .store
        .lock()
        .ok()
        .map(|store| {
            (
                store.account_email(&account).ok().flatten().unwrap_or_default(),
                store.account_created_at(&account).ok().flatten(),
            )
        })
        .unwrap_or_default();
    let created_line = created_at
        .and_then(|at| chrono::DateTime::from_timestamp(at, 0))
        .map(|at| {
            format!(
                " · {created} {}",
                at.with_timezone(&chrono::Local).format("%d/%m/%Y")
            )
        })
        .unwrap_or_default();
    let saved_line = match flash.as_deref() {
        Some("email") => format!("<p><strong>{email_saved}</strong></p>"),
        Some("password") => format!("<p><strong>{password_saved}</strong></p>"),
        _ => String::new(),
    };
    let passkeys = passkeys_of(&app, &account);
    let mut passkey_rows = String::new();
    for passkey in &passkeys {
        use base64::Engine;
        let id = base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(passkey.cred_id().as_slice());
        let short: String = id.chars().take(12).collect();
        passkey_rows.push_str(&format!(
            r#"<li><code>{short}…</code> <form method="post" action="/account/passkey/delete" style="display:inline"><input type="hidden" name="credential_id" value="{id}"><button type="submit">{remove}</button></form></li>"#,
            short = escape(&short),
            id = escape(&id)
        ));
    }
    let passkey_list = if passkeys.is_empty() {
        format!("<p class=\"muted\">{no_passkey}</p>")
    } else {
        format!("<ul>{passkey_rows}</ul>")
    };

    let linked = app
        .store
        .lock()
        .ok()
        .and_then(|store| store.account_identity(&account).ok().flatten())
        .is_some();
    // « Mes appareils » : une carte, et la page qui va avec.
    let devices_card = format!(
        "<div class=\"card\" id=\"appareils\"><h2>{title}</h2><p>{help}</p><a class=\"btn\" href=\"/account/devices\">{link}</a></div>",
        title = language.text(i18n::ACCOUNT_DEVICES),
        help = language.text(i18n::DEVICES_INTRO),
        link = language.text(i18n::DEVICES_LINK),
    );
    let identity_card = if linked {
        let manage = crate::loculus::account_url()
            .map(|url| {
                format!(
                    "<p><a class=\"btn\" href=\"{}\">{manage}</a></p>",
                    escape(&url)
                )
            })
            .unwrap_or_default();
        format!(
            "<div class=\"card\" id=\"identite\"><h2>{linked_title}</h2>{saved_line}<p>{linked_help}</p>{manage}<p class=\"muted\">{memory_id} <code>{account}</code>{created_line}</p></div>",
            saved_line = saved_line,
            manage = manage,
            account = escape(&account),
            created_line = created_line,
        )
    } else {
        format!(
            r#"<div class="card" id="identite">
  <h2>{identity}</h2>
  {saved_line}
  <p>{account_id} <code>{account}</code>{created_line}</p>
  <form method="post" action="/account/email">
    <input type="text" name="username" value="{account}" autocomplete="username" readonly hidden>
    <label for="account-email">{email}</label>
    <input type="email" id="account-email" name="email" value="{contact_value}" autocomplete="email">
    <label for="email-current">{current_password}</label>
    <input type="password" id="email-current" name="password" required autocomplete="current-password">
    <button type="submit">{save_email}</button>
    <p class="muted">{email_help}</p>
  </form>
  <hr>
  <form method="post" action="/account/password">
    <input type="text" name="username" value="{account}" autocomplete="username" readonly hidden>
    <label for="password-current">{current_password}</label>
    <input type="password" id="password-current" name="current" autocomplete="current-password">
    <label for="password-new">{new_password}</label>
    <input type="password" id="password-new" name="new" required minlength="10" autocomplete="new-password">
    <label for="password-confirm">{confirm_password}</label>
    <input type="password" id="password-confirm" name="confirm" required minlength="10" autocomplete="new-password">
    <button type="submit">{change_password}</button>
  </form>
</div>
"#,
            account = escape(&account),
            contact_value = escape(&stored_email),
            created_line = created_line,
            saved_line = saved_line
        )
    };
    let passkey_card = if linked {
        String::new()
    } else {
        format!(
            r#"<div class="card" id="passkey">
  <h2>{passkey_title}</h2>
  <p>{passkey_help}</p>
  {passkey_list}
  <button type="button" id="passkey-add">{add_passkey}</button>
  <p id="passkey-msg" class="muted"></p>
</div>
"#,
            passkey_list = passkey_list
        )
    };
    let recovery_card = if linked {
        String::new()
    } else {
        format!("<div class=\"card\" id=\"recuperation\"><h2>{recovery}</h2><p>{recovery_help}</p><form method=\"post\" action=\"/account/recovery-codes\"><button type=\"submit\">{make_codes}</button></form></div>")
    };
    let title = language.text(i18n::ACCOUNT);
    let connect = language.text(i18n::CONNECT_ASSISTANT);
    let back = language.text(i18n::BACK_TO_MEMORY);
    let body = format!(
        r#"<h1>{title}</h1>
<p class="lead">{intro}</p>

{identity_card}

{devices_card}

{passkey_card}

<div class="card" id="connexions-lien">
  <h2>{assistants}</h2>
  <p>{assistants_help}</p>
</div>

{recovery_card}

<div class="card">
  <h2>{connect}</h2>
  <p>{tutorial}</p>
</div>

<p style="margin-top:2rem"><a href="/app">{back}</a></p>
<script>
(function () {{
  function csrf() {{
    var match = document.cookie.match(/(?:^|; )arcula_csrf=([^;]+)/);
    return match ? decodeURIComponent(match[1]) : "";
  }}
  function b64(buffer) {{
    var bytes = new Uint8Array(buffer), text = "";
    for (var i = 0; i < bytes.length; i++) text += String.fromCharCode(bytes[i]);
    return btoa(text).replace(/\+/g, "-").replace(/\//g, "_").replace(/=+$/, "");
  }}
  var button = document.getElementById("passkey-add");
  var message = document.getElementById("passkey-msg");
  if (button) button.addEventListener("click", async function () {{
    message.textContent = {preparing};
    var started = await fetch("/account/passkey/start", {{ method: "POST", headers: {{ "x-csrf": csrf() }} }});
    if (!started.ok) {{ message.textContent = await started.text(); return; }}
    var challenge = await started.json();
    var credential;
    try {{
      credential = await navigator.credentials.create(challenge.options);
    }} catch (error) {{
      message.textContent = {cancelled} + error;
      return;
    }}
    var payload = {{
      id: credential.id, rawId: b64(credential.rawId), type: credential.type,
      response: {{
        clientDataJSON: b64(credential.response.clientDataJSON),
        attestationObject: b64(credential.response.attestationObject)
      }},
      clientExtensionResults: credential.getClientExtensionResults()
    }};
    var finished = await fetch("/account/passkey/finish", {{
      method: "POST",
      headers: {{ "content-type": "application/json", "x-csrf": csrf() }},
      body: JSON.stringify({{ ceremony: challenge.ceremony, credential: payload }})
    }});
    if (finished.ok) {{ location.reload(); }}
    else {{
      var data = await finished.json().catch(function () {{ return {{ error: {failed} }}; }});
      message.textContent = data.error || {passkey_failed};
    }}
  }});
}})();
</script>"#,
        identity_card = identity_card,
        devices_card = devices_card,
        passkey_card = passkey_card,
        recovery_card = recovery_card,
    );
    let mut response = memory_page(language, title, &body);
    if flash.is_some() {
        if let Ok(value) = header::HeaderValue::from_str(&format!(
            "{}=; HttpOnly; SameSite=Strict; Path=/account; Max-Age=0",
            FLASH_COOKIE
        )) {
            response.headers_mut().append(header::SET_COOKIE, value);
        }
    }
    response
}


/// Section « Clés pour vos assistants » de la page Connexions, et sa fenêtre de création.
/// One quiet line per active key; its dates and its actions are in a window.
fn active_key(key: &arcula_core::store::KeyInfo, language: Language) -> (String, String) {
    use crate::assistants::{day, window};
    let id = escape(&key.key_id);
    let name = escape(if key.name.is_empty() {
        language.text(i18n::KEYS_KEY)
    } else {
        &key.name
    });
    let access = escape(&key_access_label(&key.scope, key.spaces.as_deref(), key.workouts, language));
    let used = key.last_used_at.map_or_else(
        || language.text(i18n::KEYS_NEVER_USED).to_string(),
        |at| language.format(i18n::KEYS_USED_WHEN, &[("when", &day(at, language))]),
    );
    let end = key.expires_at.map_or_else(
        || language.text(i18n::KEYS_NO_END).to_string(),
        |at| language.format(i18n::KEYS_ENDS, &[("date", &date_label(at, language))]),
    );
    let shown_end = key.expires_at.map(|_| format!(" · {end}")).unwrap_or_default();
    let line = format!(
        "<li><div class=\"who-ai\"><strong>{name}</strong><span class=\"muted\">{access} · {used}{shown_end}</span></div>\
<button type=\"button\" class=\"secondary small\" data-open=\"cle-{id}\" aria-haspopup=\"dialog\" aria-label=\"{manage}\">{manage_short}</button></li>",
        manage = language.format(i18n::KEYS_MANAGE_KEY, &[("name", &name)]),
        manage_short = language.text(i18n::KEYS_MANAGE),
    );
    let content = format!(
        r#"<p class="muted">{access}<br>{} {created} · {used} · {end}</p>
<form method="post" action="/account/keys/expiry"><input type="hidden" name="key_id" value="{id}"><label for="fin-{id}">{end_date}</label>
<div class="key-end"><input type="text" id="fin-{id}" name="date" inputmode="numeric" pattern="[0-9]{{2}}/[0-9]{{2}}/[0-9]{{4}}" placeholder="{placeholder}" lang="{lang}" value="{set_end}"><button type="submit" class="secondary">{set_the_end}</button></div></form>
<div class="key-actions"><form method="post" action="/account/keys/rotate"><input type="hidden" name="key_id" value="{id}"><button type="submit" class="secondary">{renew}</button></form>
<form method="post" action="/account/keys/revoke"><input type="hidden" name="key_id" value="{id}"><button type="submit" class="danger">{revoke}</button></form></div>"#,
        language.text(i18n::KEYS_CREATED),
        created = day(key.created_at, language),
        end_date = language.text(i18n::KEYS_END_DATE),
        placeholder = language.text(i18n::KEYS_DATE_PLACEHOLDER),
        lang = language.code(),
        set_end = key.expires_at.map(|at| date_label(at, language)).unwrap_or_default(),
        set_the_end = language.text(i18n::KEYS_SET_END),
        renew = language.text(i18n::KEYS_RENEW),
        revoke = language.text(i18n::KEYS_REVOKE),
    );
    (line, window(&format!("cle-{id}"), &name, &content, language))
}

/// « le 22/12/2026 » en français, « 22 Dec 2026 » en anglais, à l'heure de Paris.
fn date_label(at: i64, language: Language) -> String {
    let (year, month, day) = crate::civil::civil_from_days(crate::civil::paris_today(at));
    match language {
        Language::French => format!("le {day:02}/{month:02}/{year}"),
        Language::English => {
            const MONTHS: [&str; 12] =
                ["Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec"];
            format!("{day} {} {year}", MONTHS[(month - 1) as usize])
        }
    }
}

pub(crate) fn keys_section(app: &App, account: &str, language: Language) -> String {
    let keys = app
        .store
        .lock()
        .ok()
        .and_then(|store| store.list_keys(&account).ok())
        .unwrap_or_default();
    let now = arcula_core::now();

    let (mut rows, mut windows) = (String::new(), String::new());
    let mut history_rows = String::new();
    for key in &keys {
        let expired = key.revoked_at.is_none() && key.expires_at.is_some_and(|end| end <= now);
        let state = if key.revoked_at.is_some() {
            language.text(i18n::KEYS_REVOKED)
        } else {
            language.text(i18n::KEYS_EXPIRED)
        };
        let format = |value: Option<i64>| {
            value
                .and_then(|at| chrono::DateTime::from_timestamp(at, 0))
                .map(|at| at.with_timezone(&chrono::Local).format("%d/%m/%Y").to_string())
                .unwrap_or_else(|| "—".to_string())
        };
        let revoked = key.revoked_at.is_some();
        let actions = if revoked {
            String::new()
        } else if expired {
            // Une clé expirée ne se règle plus : seul le renouvellement a un sens.
            format!(
                r#"<div class="actions"><form method="post" action="/account/keys/rotate"><input type="hidden" name="key_id" value="{id}"><button type="submit" class="secondary small">{renew}</button></form></div>"#,
                id = escape(&key.key_id),
                renew = language.text(i18n::KEYS_RENEW),
            )
        } else {
            String::new()
        };
        if !revoked && !expired {
            let (line, sheet) = active_key(key, language);
            rows.push_str(&line);
            windows.push_str(&sheet);
            continue;
        }
        let row = format!(
            "<tr><td data-label=\"{name}\">{name_value}</td><td data-label=\"{access}\">{access_value}</td><td data-label=\"{dates}\"><div class=\"dates\"><span><b>{created}</b> {created_value}</span><span><b>{used}</b> {used_value}</span><span><b>{end}</b> {end_value}</span></div></td><td data-label=\"{state_header}\">{state_value}</td><td data-label=\"{actions_header}\">{actions_value}</td></tr>",
            name = language.text(i18n::KEYS_NAME),
            name_value = escape(if key.name.is_empty() { language.text(i18n::KEYS_KEY) } else { &key.name }),
            access = language.text(i18n::KEYS_ACCESS),
            access_value = escape(&key_access_label(&key.scope, key.spaces.as_deref(), key.workouts, language)),
            dates = language.text(i18n::KEYS_DATES),
            created = language.text(i18n::KEYS_CREATED),
            created_value = format(Some(key.created_at)),
            used = language.text(i18n::KEYS_USED),
            used_value = format(key.last_used_at),
            end = language.text(i18n::KEYS_END),
            end_value = format(key.expires_at),
            state_header = language.text(i18n::KEYS_STATE),
            state_value = state,
            actions_header = language.text(i18n::KEYS_ACTIONS),
            actions_value = actions,
        );
        history_rows.push_str(&row);
    }

    let admin_user = is_owner(&app, &account);
    let tree = app
        .memory(&account)
        .and_then(|store| store.state().ok())
        .map(|state| crate::ui::TreeData::build(&state, &account));
    let new_key_form = new_key_form(tree.as_ref(), admin_user, language);
    let keys_head = format!(
        "<thead><tr><th>{}</th><th>{}</th><th>{}</th><th>{}</th><th>{}</th></tr></thead>",
        language.text(i18n::KEYS_NAME),
        language.text(i18n::KEYS_ACCESS),
        language.text(i18n::KEYS_DATES),
        language.text(i18n::KEYS_STATE),
        language.text(i18n::KEYS_ACTIONS),
    );
    let active_table = if rows.is_empty() {
        format!("<p class=\"muted\">{}</p>", language.text(i18n::KEYS_NONE))
    } else {
        format!("<ul class=\"assistants key-list\">{rows}</ul>{windows}")
    };
    let history = if history_rows.is_empty() {
        String::new()
    } else {
        let count = history_rows.matches("<tr>").count();
        let summary = language.format(
            if count == 1 { i18n::KEYS_HISTORY_ONE } else { i18n::KEYS_HISTORY_MANY },
            &[("count", &count.to_string())],
        );
        format!(
            "<details class=\"key-history\" id=\"historique-cles\"><summary>{summary}</summary><div class=\"table-wrap\" tabindex=\"0\" role=\"region\" aria-label=\"{aria}\"><table class=\"keys-table cards-table\">{keys_head}<tbody>{history_rows}</tbody></table></div></details>",
            aria = language.text(i18n::KEYS_HISTORY_ARIA),
        )
    };
    format!(
        r#"<section class="keys" id="cles-api">
  <div class="keys-head"><div><h2>{heading}</h2>
  <p class="muted">{intro}</p></div>
  <button type="button" class="secondary small" data-open="nouvelle-cle" aria-haspopup="dialog">{plus}{new_key}</button></div>
  {active_table}
  {history}
</section>
{new_key_section}"#,
        heading = language.text(i18n::KEYS_HEADING),
        intro = language.text(i18n::KEYS_INTRO),
        plus = crate::ui::icon("plus"),
        new_key = language.text(i18n::GUIDE_NEW_KEY),
        new_key_section = crate::assistants::window(
            "nouvelle-cle",
            language.text(i18n::GUIDE_NEW_KEY),
            &new_key_form,
            language
        ),
    )
}

/// Les droits d'une application connectée, dans la langue de la page : « read write deposit »
/// devient « lire, écrire, déposer » ou « read, write, deposit » ; « health:<espace> » devient
/// un dépôt de relevés de bien-être.
pub(crate) fn grant_scopes_label(scopes: &str, language: Language) -> String {
    let mut parts: Vec<String> = Vec::new();
    for scope in scopes.split_whitespace() {
        let part = match scope {
            "read" => language.text(i18n::KEYS_SCOPE_READ).to_string(),
            "write" => language.text(i18n::KEYS_SCOPE_WRITE).to_string(),
            "deposit" => language.text(i18n::KEYS_SCOPE_DEPOSIT).to_string(),
            "health" => language.text(i18n::KEYS_SCOPE_HEALTH).to_string(),
            other => match other.strip_prefix("health:") {
                Some(space) if !space.is_empty() => {
                    language.format(i18n::KEYS_SCOPE_HEALTH_SPACE, &[("space", space)])
                }
                _ => other.to_string(),
            },
        };
        if !parts.contains(&part) {
            parts.push(part);
        }
    }
    if parts.is_empty() { "—".to_string() } else { parts.join(", ") }
}

fn key_access_label(scope: &str, spaces: Option<&str>, workouts: bool, language: Language) -> String {
    if scope == "admin" {
        return language.text(i18n::KEYS_ADMINISTRATION).to_string();
    }
    if scope == "health" {
        let added = if workouts { language.text(i18n::KEYS_AND_WORKOUTS) } else { "" };
        return format!("{}{added}", language.text(i18n::KEYS_HEALTH_DEPOSIT));
    }
    match spaces {
        None => language.text(i18n::KEYS_WHOLE_MEMORY).to_string(),
        Some(list) => {
            let entries: Vec<&str> = list.split(',').filter(|e| !e.is_empty()).collect();
            let read_only = !entries.is_empty() && entries.iter().all(|e| e.ends_with(":read"));
            let count = language.format(
                if entries.len() > 1 { i18n::KEYS_SPACE_MANY } else { i18n::KEYS_SPACE_ONE },
                &[("count", &entries.len().to_string())],
            );
            if read_only {
                language.format(i18n::KEYS_READ_ONLY, &[("count", &count)])
            } else {
                count
            }
        }
    }
}

fn new_key_form(tree: Option<&crate::ui::TreeData>, admin: bool, language: Language) -> String {
    let picker = tree.map(|t| t.checklist()).unwrap_or_default();
    let admin_option = if admin {
        format!(
            "<label><input type=\"checkbox\" name=\"admin\" value=\"yes\"> {}</label>",
            language.text(i18n::KEYS_FORM_ADMIN)
        )
    } else {
        String::new()
    };
    format!(
        r#"<form method="post" action="/account/keys">
    <label for="name">{name_label}</label>
    <input type="text" id="name" name="name" required>
    <fieldset><legend>{see}</legend>
      <label><input type="radio" name="access" id="access-all" value="all" checked> {all}</label>
      <label><input type="radio" name="access" id="access-some" value="some"> {some}</label>
      <div class="picker">
        <label><input type="checkbox" name="subs" value="1" checked> {subs}</label>
        {picker}
      </div>
    </fieldset>
    <fieldset><legend>{do_}</legend>
      <label><input type="radio" name="rights" value="rw" checked> {rw}</label>
      <label><input type="radio" name="rights" value="ro"> {ro}</label>
    </fieldset>
    {admin_option}
    <label for="expiry">{validity}</label>
    <select id="expiry" name="expiry"><option value="never">{unlimited}</option><option value="30">{days_30}</option><option value="90">{days_90}</option><option value="365">{year}</option></select>
    <button type="submit">{create}</button>
  </form>"#,
        name_label = language.text(i18n::KEYS_FORM_NAME),
        see = language.text(i18n::KEYS_FORM_SEE),
        all = language.text(i18n::KEYS_FORM_ALL),
        some = language.text(i18n::KEYS_FORM_SOME),
        subs = language.text(i18n::KEYS_FORM_SUBS),
        do_ = language.text(i18n::KEYS_FORM_DO),
        rw = language.text(i18n::KEYS_FORM_RW),
        ro = language.text(i18n::KEYS_FORM_RO),
        validity = language.text(i18n::KEYS_FORM_VALIDITY),
        unlimited = language.text(i18n::VOICE_KEY_UNLIMITED),
        days_30 = language.text(i18n::VOICE_KEY_DAYS_30),
        days_90 = language.text(i18n::VOICE_KEY_DAYS_90),
        year = language.text(i18n::VOICE_KEY_YEAR),
        create = language.text(i18n::KEYS_FORM_CREATE),
    )
}

fn valid_email(value: &str) -> bool {
    if value.len() > 254 || value.contains(char::is_whitespace) {
        return false;
    }
    let Some((local, domain)) = value.split_once('@') else {
        return false;
    };
    !local.is_empty()
        && !domain.is_empty()
        && !domain.contains('@')
        && domain.contains('.')
        && !domain.starts_with('.')
        && !domain.ends_with('.')
}

#[derive(Deserialize)]
pub struct EmailChangeForm {
    #[serde(default)]
    pub csrf: String,
    #[serde(default)]
    pub password: String,
    #[serde(default)]
    pub email: String,
}

pub async fn account_email(
    State(app): State<App>,
    headers: HeaderMap,
    Form(form): Form<EmailChangeForm>,
) -> Response {
    let language = Language::negotiate(&headers);
    if !csrf_ok(&headers, &form.csrf) {
        return localized_expired(language, true);
    }
    let Some(account) = current_account(&app, &headers) else {
        return Redirect::to("/").into_response();
    };
    let email = form.email.trim().to_lowercase();
    if !email.is_empty() && !valid_email(&email) {
        return localized_bad_request(language, i18n::ACCOUNT_INVALID_EMAIL, true);
    }
    let hash = match app.store.read().password_hash(&account) {
        Ok(Some(hash)) => hash,
        Ok(None) => return localized_bad_request(language, i18n::ACCOUNT_PASSWORD_REQUIRED, true),
        Err(_) => return localized_unavailable(language),
    };
    if !verify_password(&form.password, &hash) {
        return localized_bad_request(language, i18n::PASSWORD_CURRENT_INCORRECT, true);
    }
    let store = match app.store.lock() {
        Ok(store) => store,
        Err(_) => return localized_unavailable(language),
    };
    if store
        .set_email(&account, (!email.is_empty()).then_some(email.as_str()))
        .is_err()
    {
        return localized_unavailable(language);
    }
    flash_to_account(&app, "email")
}

#[derive(Deserialize)]
pub struct PasswordChangeForm {
    #[serde(default)]
    pub csrf: String,
    #[serde(default)]
    pub current: String,
    #[serde(default)]
    pub new: String,
    #[serde(default)]
    pub confirm: String,
}

pub async fn account_password(
    State(app): State<App>,
    headers: HeaderMap,
    Form(form): Form<PasswordChangeForm>,
) -> Response {
    let language = Language::negotiate(&headers);
    if !csrf_ok(&headers, &form.csrf) {
        return localized_expired(language, true);
    }
    let Some(account) = current_account(&app, &headers) else {
        return Redirect::to("/").into_response();
    };
    if form.new.len() < 10 {
        return localized_bad_request(language, i18n::ACCOUNT_PASSWORD_TOO_SHORT, true);
    }
    if form.new != form.confirm {
        return localized_bad_request(language, i18n::PASSWORD_MISMATCH, true);
    }
    let token = session_token(&headers).unwrap_or_default();
    let store = match app.store.lock() {
        Ok(store) => store,
        Err(_) => return localized_unavailable(language),
    };
    if let Ok(Some(hash)) = store.password_hash(&account) {
        if !verify_password(&form.current, &hash) {
            return localized_bad_request(language, i18n::PASSWORD_CURRENT_INCORRECT, true);
        }
    }
    let Some(hash) = hash_password(&form.new) else {
        return localized_unavailable(language);
    };
    if store.set_password(&account, &hash).is_err() {
        return localized_unavailable(language);
    }
    if !token.is_empty() {
        let _ = store.delete_other_sessions(&account, &token);
    }
    let _ = store.oauth_revoke_account(&account);
    flash_to_account(&app, "password")
}

#[derive(Deserialize)]
pub struct NewKeyForm {
    #[serde(default)]
    pub csrf: String,
    pub name: String,
    #[serde(default)]
    pub scope: String,
    #[serde(default)]
    pub expiry: String,
    #[serde(default)]
    pub spaces: String,
}

pub async fn create_key(State(app): State<App>, headers: HeaderMap, body: String) -> Response {
    let language = Language::negotiate(&headers);
    let pairs = crate::ui::form_pairs(&body);
    let one = |name: &str| -> &str {
        pairs.iter().find(|(key, _)| key == name).map(|(_, value)| value.as_str()).unwrap_or("")
    };
    if !csrf_ok(&headers, one("csrf")) {
        return (StatusCode::FORBIDDEN, expired_session_page(language)).into_response();
    }

    let Some(account) = current_account(&app, &headers) else {
        return Redirect::to("/").into_response();
    };
    let name = one("name").trim();
    if name.is_empty() {
        return bad_request("Donnez un nom à la clé.");
    }
    let admin_key = one("admin") == "yes" || one("scope") == "admin";
    if admin_key && !is_owner(&app, &account) {
        return bad_request("Seuls les administrateurs peuvent créer une clé d'administration.");
    }
    let scope = if admin_key { "admin" } else { "memory" };
    let read_only = one("rights") == "ro";
    let spaces = if admin_key {
        if !one("spaces").trim().is_empty() {
            return bad_request("Une clé d'administration ne se limite pas à des espaces : choisissez « Toute ma mémoire ».");
        }
        None
    } else if !one("spaces").trim().is_empty() {
        // Ancien format : liste d'espaces séparés par des virgules.
        match arcula_core::normalize_space_grants(one("spaces")) {
            Ok(spaces) => spaces,
            Err(message) => return bad_request(&message),
        }
    } else {
        let tree = app
            .memory(&account)
            .and_then(|store| store.state().ok())
            .map(|state| crate::ui::TreeData::build(&state, &account));
        let mut chosen: Vec<String> = Vec::new();
        if one("access") == "some" {
            let picked: Vec<&str> = pairs.iter().filter(|(key, _)| key == "space").map(|(_, value)| value.as_str()).collect();
            if picked.is_empty() {
                return bad_request("Cochez au moins un espace, ou choisissez « Toute ma mémoire ».");
            }
            for space in picked {
                if let Some(tree) = &tree {
                    if !tree.all().iter().any(|known| known == space) {
                        return bad_request("Un des espaces choisis n'existe plus. Rechargez la page et recommencez.");
                    }
                    if one("subs") == "1" {
                        chosen.extend(tree.descendants(space));
                    }
                }
                chosen.push(space.to_string());
            }
        } else if read_only {
            chosen = tree.as_ref().map(|tree| tree.all()).unwrap_or_default();
            if chosen.is_empty() {
                return bad_request("Votre mémoire n'a pas encore d'espace : une clé en lecture seule n'aurait rien à lire.");
            }
        }
        chosen.sort();
        chosen.dedup();
        if chosen.is_empty() {
            None
        } else {
            let list = chosen
                .iter()
                .map(|space| if read_only { format!("{space}:read") } else { space.clone() })
                .collect::<Vec<_>>()
                .join(",");
            match arcula_core::normalize_space_grants(&list) {
                Ok(spaces) => spaces,
                Err(message) => return bad_request(&message),
            }
        }
    };
    let expires_at = match one("expiry") {
        "30" => Some(arcula_core::now() + 30 * 86400),
        "90" => Some(arcula_core::now() + 90 * 86400),
        "365" => Some(arcula_core::now() + 365 * 86400),
        _ => None,
    };
    let (key, key_id) = {
        let store = match app.store.lock() {
            Ok(store) => store,
            Err(_) => return unavailable(),
        };
        match store.create_key_full(&account, name, scope, expires_at, spaces.as_deref()) {
            Ok(pair) => pair,
            Err(_) => return unavailable(),
        }
    };
    let mut store = match app.store.lock() {
        Ok(store) => store,
        Err(_) => return unavailable(),
    };
    let _ = store.append(
        &account,
        "account",
        EventKind::KeyCreated,
        "site",
        serde_json::json!({ "key_id": key_id, "name": name, "scope": scope }),
    );
    drop(store);

    let address = external_base(&app, &headers);
    let key_html = key_block(&account, &key, &address, language.text(i18n::KEY_KIND_API), language);
    let body = format!(
        r#"<h1>{heading}</h1><p>{name}</p>{key_html}<p><a href="/connexions#cles-api">{back}</a></p>"#,
        heading = language.text(i18n::KEYS_CREATED_PAGE_TITLE),
        name = escape(name),
        back = language.text(i18n::KEYS_CREATED_PAGE_BACK),
    );
    memory_page(language, language.text(i18n::KEYS_CREATED_PAGE_TITLE), &body)
}

#[derive(Deserialize)]
pub struct KeyActionForm {
    #[serde(default)]
    pub csrf: String,
    pub key_id: String,
    #[serde(default)]
    pub date: String,
}

pub async fn revoke_key(
    State(app): State<App>,
    headers: HeaderMap,
    Form(form): Form<KeyActionForm>,
) -> Response {
    let language = Language::negotiate(&headers);
    if !csrf_ok(&headers, &form.csrf) {
        return (StatusCode::FORBIDDEN, expired_session_page(language)).into_response();
    }

    let Some(account) = current_account(&app, &headers) else {
        return Redirect::to("/").into_response();
    };
    {
        let store = match app.store.lock() {
            Ok(store) => store,
            Err(_) => return unavailable(),
        };
        let keys = store.list_keys(&account).unwrap_or_default();
        let target = keys.iter().find(|key| key.key_id == form.key_id);
        let is_admin = target.map(|key| key.scope == "admin").unwrap_or(false);
        let active_admins = store.active_admin_keys(&account).unwrap_or(0);
        if is_admin
            && active_admins <= 1
            && target.map(|key| key.revoked_at.is_none()).unwrap_or(false)
        {
            return bad_request(
                "Impossible de révoquer la dernière clé d'administration active du propriétaire. Créez-en une autre d'abord.",
            );
        }
        if !store.revoke_key_id(&account, &form.key_id).unwrap_or(false) {
            return bad_request("Clé introuvable ou déjà révoquée.");
        }
    }
    if let Ok(mut store) = app.store.lock() {
        let _ = store.append(
            &account,
            "account",
            EventKind::KeyRevoked,
            "site",
            serde_json::json!({ "key_id": form.key_id }),
        );
    }
    Redirect::to("/connexions#cles-api").into_response()
}

pub async fn key_expiry(
    State(app): State<App>,
    headers: HeaderMap,
    Form(form): Form<KeyActionForm>,
) -> Response {
    let language = Language::negotiate(&headers);
    if !csrf_ok(&headers, &form.csrf) {
        return (StatusCode::FORBIDDEN, expired_session_page(language)).into_response();
    }

    let Some(account) = current_account(&app, &headers) else {
        return Redirect::to("/").into_response();
    };
    let expires_at = if form.date.is_empty() {
        None
    } else {
        use chrono::Datelike;
        let typed = form.date.trim();
        let parsed = chrono::NaiveDate::parse_from_str(typed, "%d/%m/%Y").or_else(|_| chrono::NaiveDate::parse_from_str(typed, "%Y-%m-%d"));
        match parsed {
            // The day someone types is a Paris day, and the page shows it back
            // through the Paris calendar: the end of that day is stored in
            // Paris time, so the date typed is the date shown whatever timezone
            // this machine runs in.
            Ok(date) => {
                let days = crate::civil::days_from_civil(
                    i64::from(date.year()),
                    i64::from(date.month()),
                    i64::from(date.day()),
                );
                Some(crate::civil::paris_day_start(days) + 86_399)
            }
            Err(_) => None,
        }
    };
    if let Ok(mut store) = app.store.lock() {
        if !store.set_key_expiry(&account, &form.key_id, expires_at).unwrap_or(false) {
            drop(store);
            return bad_request("Clé introuvable.");
        }
    }
    Redirect::to("/connexions#cles-api").into_response()
}

pub async fn rotate_key(
    State(app): State<App>,
    headers: HeaderMap,
    Form(form): Form<KeyActionForm>,
) -> Response {
    let language = Language::negotiate(&headers);
    if !csrf_ok(&headers, &form.csrf) {
        return (StatusCode::FORBIDDEN, expired_session_page(language)).into_response();
    }

    let Some(account) = current_account(&app, &headers) else {
        return Redirect::to("/").into_response();
    };
    let (name, scope) = {
        let store = match app.store.lock() {
            Ok(store) => store,
            Err(_) => return unavailable(),
        };
        match store
            .list_keys(&account)
            .unwrap_or_default()
            .into_iter()
            .find(|key| key.key_id == form.key_id)
        {
            Some(key) => (key.name, key.scope),
            None => return bad_request("Clé introuvable."),
        }
    };
    let (key, key_id) = {
        let store = match app.store.lock() {
            Ok(store) => store,
            Err(_) => return unavailable(),
        };
        match store.create_key_full(&account, &name, &scope, None, None) {
            Ok(pair) => pair,
            Err(_) => return unavailable(),
        }
    };
    if let Ok(mut store) = app.store.lock() {
        let _ = store.append(
            &account,
            "account",
            EventKind::KeyCreated,
            "site",
            serde_json::json!({ "key_id": key_id, "name": name, "scope": scope, "rotated_from": form.key_id }),
        );
    }
    let address = external_base(&app, &headers);
    let key_html = key_block(&account, &key, &address, language.text(i18n::KEY_KIND_NEW), language);
    let body = format!(
        r#"<h1>{heading}</h1><p>{hint}</p>{key_html}<p><a href="/connexions#cles-api">{back}</a></p>"#,
        heading = language.text(i18n::KEYS_NEW_PAGE_TITLE),
        hint = language.format(i18n::KEYS_NEW_PAGE_HINT, &[("name", &escape(&name))]),
        back = language.text(i18n::KEYS_BACK_TO_CONNECTIONS),
    );
    memory_page(language, language.text(i18n::KEYS_NEW_PAGE_TITLE), &body)
}


fn ensure_storage(app: &App) -> Option<String> {
    app.store
        .lock()
        .ok()
        .and_then(|store| store.setting("storage").ok().flatten())
}

pub async fn two_factor_page(State(app): State<App>, headers: HeaderMap) -> Response {
    let Some(account) = current_account(&app, &headers) else {
        return Redirect::to("/").into_response();
    };
    let (secret, confirmed) = app
        .store
        .lock()
        .ok()
        .and_then(|store| store.totp_state(&account).ok())
        .unwrap_or((None, false));
    let secret = match secret {
        Some(secret) => secret,
        None => {
            let secret = new_totp_secret();
            if let Ok(mut store) = app.store.lock() {
                let _ = store.set_totp_secret(&account, &secret);
            }
            secret
        }
    };
    let url = format!("otpauth://totp/Scribe:{account}?secret={secret}&issuer=Scribe");
    let qr = qrcode::QrCode::new(url.as_bytes())
        .ok()
        .map(|code| {
            code.render::<qrcode::render::svg::Color>()
                .min_dimensions(220, 220)
                .build()
        })
        .unwrap_or_default();
    let state_line = if confirmed {
        "<p>Le code à deux facteurs est actif sur ce compte.</p>"
    } else {
        "<p>Scannez ce QR code avec votre application d'authentification, puis saisissez le code affiché.</p>"
    };
    let body = format!(
        r#"<h1>Code à deux facteurs</h1>
{state_line}
<div class="card">{qr}
<p>Clé à saisir à la main : <code>{secret}</code></p>
<form method="post" action="/account/2fa/confirm">
  <label for="code">Code à 6 chiffres</label>
  <input type="text" id="code" name="code" inputmode="numeric" required>
  <button type="submit">Activer</button>
</form>
</div>
<p><a href="/account">Retour</a></p>"#,
        state_line = state_line,
        qr = qr,
        secret = escape(&secret)
    );
    page("Code à deux facteurs", &body).into_response()
}

#[derive(Deserialize)]
pub struct TotpForm {
    #[serde(default)]
    pub csrf: String,
    #[serde(default)]
    pub code: String,
}

pub async fn two_factor_confirm(
    State(app): State<App>,
    headers: HeaderMap,
    Form(form): Form<TotpForm>,
) -> Response {
    if !csrf_ok(&headers, &form.csrf) {
        return (StatusCode::FORBIDDEN, page("Sécurité", "<h1>Session expirée</h1><p>Votre session est ancienne. <a href=\"/\">Reconnectez-vous</a>, puis réessayez.</p>"))
            .into_response();
    }
    let Some(account) = current_account(&app, &headers) else {
        return Redirect::to("/").into_response();
    };
    let ok = app
        .store
        .lock()
        .ok()
        .and_then(|store| store.totp_state(&account).ok())
        .and_then(|(secret, _)| secret)
        .map(|secret| verify_totp(&secret, &form.code))
        .unwrap_or(false);
    if !ok {
        return bad_request("Code invalide. Vérifiez l'heure de votre appareil et réessayez.");
    }
    if let Ok(mut store) = app.store.lock() {
        let _ = store.confirm_totp(&account);
    }
    Redirect::to("/account").into_response()
}

pub async fn setup_page(State(app): State<App>, headers: HeaderMap) -> Response {
    let Some(account) = current_account(&app, &headers) else {
        return Redirect::to("/").into_response();
    };
    let _ = account;
    let language = Language::negotiate(&headers);
    let chosen = ensure_storage(&app).unwrap_or_default();
    let body = format!(
        r#"<h1>{heading}</h1>
<p class="muted">{intro}</p>

<form method="post" action="/setup" class="setup-storage">
<div class="bento">
  <label class="bento-card bento-wide {sqlite_class}">
    <input type="radio" name="storage" value="sqlite" {sqlite_checked}>
    <strong>SQLite <span class="badge">{recommended}</span></strong>
    <p>{sqlite_storage}</p>
    <ul class="pros">
      <li>{sqlite_features}</li>
      <li>{sqlite_restart}</li>
      <li>{sqlite_speed}</li>
    </ul>
    <ul class="cons">
      <li>{sqlite_disk}</li>
    </ul>
  </label>

  <div class="bento-card">
    <label><input type="radio" name="storage" value="sqlcipher" {cipher_checked}> <strong>SQLCipher</strong></label>
    <p>{cipher_storage}</p>
    <ul class="pros"><li>{cipher_disk}</li><li>{cipher_features}</li></ul>
    <ul class="cons"><li>{cipher_restart}</li><li>{cipher_recovery}</li></ul>
    <label for="passphrase">{passphrase}</label>
    <input type="password" id="passphrase" name="passphrase" autocomplete="new-password">
    <label for="cipher-confirm">{confirm}</label>
    <input type="password" id="cipher-confirm" name="confirm" autocomplete="new-password">
    <p><label><input type="checkbox" name="accept" value="yes"> {acknowledge}</label></p>
  </div>

  <div class="bento-card disabled">
    <strong>{folder}</strong>
    <p>{folder_storage}</p>
    <ul class="pros"><li>{folder_read}</li><li>{folder_cloud}</li></ul>
    <ul class="cons"><li>{folder_privacy}</li><li>{folder_features}</li><li>{folder_history}</li></ul>
    <p class="soon">{next_release}</p>
  </div>

  <div class="bento-card disabled">
    <strong>Google Docs (Gemini, NotebookLM)</strong>
    <p>{docs}</p>
    <p class="soon">{soon}</p>
  </div>
</div>
<p><button type="submit">{continue_button}</button></p>
</form>"#,
        heading = language.text(i18n::SETUP_TITLE),
        intro = language.text(i18n::SETUP_INTRO),
        recommended = language.text(i18n::SETUP_RECOMMENDED),
        sqlite_storage = language.text(i18n::SETUP_SQLITE_STORAGE),
        sqlite_features = language.text(i18n::SETUP_SQLITE_FEATURES),
        sqlite_restart = language.text(i18n::SETUP_SQLITE_RESTART),
        sqlite_speed = language.text(i18n::SETUP_SQLITE_SPEED),
        sqlite_disk = language.text(i18n::SETUP_SQLITE_DISK),
        cipher_storage = language.text(i18n::SETUP_CIPHER_STORAGE),
        cipher_disk = language.text(i18n::SETUP_CIPHER_DISK),
        cipher_features = language.text(i18n::SETUP_CIPHER_FEATURES),
        cipher_restart = language.text(i18n::SETUP_CIPHER_RESTART),
        cipher_recovery = language.text(i18n::SETUP_CIPHER_RECOVERY),
        passphrase = language.text(i18n::SETUP_PASSPHRASE),
        confirm = language.text(i18n::SETUP_CONFIRM),
        acknowledge = language.text(i18n::SETUP_ACKNOWLEDGE),
        folder = language.text(i18n::SETUP_FOLDER),
        folder_storage = language.text(i18n::SETUP_FOLDER_STORAGE),
        folder_read = language.text(i18n::SETUP_FOLDER_READ),
        folder_cloud = language.text(i18n::SETUP_FOLDER_CLOUD),
        folder_privacy = language.text(i18n::SETUP_FOLDER_PRIVACY),
        folder_features = language.text(i18n::SETUP_FOLDER_FEATURES),
        folder_history = language.text(i18n::SETUP_FOLDER_HISTORY),
        next_release = language.text(i18n::SETUP_NEXT_RELEASE),
        docs = language.text(i18n::SETUP_DOCS),
        soon = language.text(i18n::SETUP_SOON),
        continue_button = language.text(i18n::SETUP_CONTINUE_BUTTON),
        sqlite_class = if chosen == "sqlcipher" { "" } else { "chosen" },
        sqlite_checked = if chosen == "sqlcipher" { "" } else { "checked" },
        cipher_checked = if chosen == "sqlcipher" { "checked" } else { "" },
    );
    memory_page(language, language.text(i18n::SETUP_TITLE), &body)
}

#[derive(Deserialize)]
pub struct SetupForm {
    #[serde(default)]
    pub csrf: String,
    #[serde(default)]
    pub storage: String,
    #[serde(default)]
    pub passphrase: String,
    #[serde(default)]
    pub confirm: String,
    #[serde(default)]
    pub accept: Option<String>,
}

pub async fn setup_save(
    State(app): State<App>,
    headers: HeaderMap,
    Form(form): Form<SetupForm>,
) -> Response {
    let language = Language::negotiate(&headers);
    if !csrf_ok(&headers, &form.csrf) {
        return localized_expired(language, true);
    }
    let Some(account) = current_account(&app, &headers) else {
        return Redirect::to("/").into_response();
    };
    match form.storage.as_str() {
        "sqlite" => {
            if let Ok(mut store) = app.store.lock() {
                let _ = store.set_setting("storage", "sqlite");
            }
            Redirect::to("/import").into_response()
        }
        "sqlcipher" => {
            if form.accept.as_deref() != Some("yes") {
                return localized_bad_request(language, i18n::SETUP_CIPHER_ACK_REQUIRED, true);
            }
            if form.passphrase.len() < 10 || form.passphrase != form.confirm {
                return localized_bad_request(
                    language,
                    i18n::SETUP_CIPHER_PASSPHRASE_INVALID,
                    true,
                );
            }
            let recovery = crate::keyring::new_recovery_key();
            let Some((keyring, db_key)) = crate::keyring::Keyring::create(&form.passphrase, &recovery) else {
                return localized_unavailable(language);
            };
            let Some(store) = app.memory(&account) else {
                return localized_unavailable(language);
            };
            let dir = app.accounts_dir.join(&account);
            let plain = dir.join("arcula.db");
            let cipher = dir.join("arcula.db.cipher");
            let backup = dir.join("arcula.db.plain-backup");
            let expected = store.events().map(|events| events.len()).unwrap_or(0);
            let _ = std::fs::remove_file(&cipher);
            let _ = std::fs::remove_file(&backup);
            if store.export_encrypted(&cipher, &db_key).is_err() {
                return localized_unavailable(language);
            }
            drop(store);
            if std::fs::rename(&plain, &backup).is_err()
                || std::fs::rename(&cipher, &plain).is_err()
            {
                return localized_unavailable(language);
            }
            if keyring.save(&dir).is_err() {
                let _ = std::fs::rename(&backup, &plain);
                return localized_unavailable(language);
            }
            // The ciphertext replaced the plaintext database. Verify it opens
            // with the new key, then remove the clear copy: it must not survive
            // the switch. Any failure rolls the plain database back.
            let verified = arcula_core::Store::open_with_key(&plain, &db_key)
                .and_then(|store| store.events())
                .map(|events| events.len() == expected)
                .unwrap_or(false);
            let removed = verified && std::fs::remove_file(&backup).is_ok();
            if !removed {
                let _ = std::fs::remove_file(crate::keyring::Keyring::path(&dir));
                let _ = std::fs::remove_file(&plain);
                let _ = std::fs::rename(&backup, &plain);
                return localized_unavailable(language);
            }
            if let Ok(mut keys) = app.unlock_keys.lock() {
                keys.insert(account.clone(), db_key.clone());
            }
            if let Ok(mut store) = app.store.lock() {
                let _ = store.set_setting("storage", "sqlcipher");
            }
            let positions = challenge_positions();
            if let Ok(mut pending) = app.pending_recovery.lock() {
                pending.insert(account.clone(), (recovery.clone(), positions.clone()));
            }
            let body = recovery_panel(
                language,
                &account,
                &recovery,
                &positions,
                "/setup/recovery-ack",
                "/import",
                "",
            );
            memory_page(language, language.text(i18n::STORAGE_RECOVERY_KEY), &body)
        }
        _ => {
            // Resubmitting the page without picking a storage must not fail
            // when a storage is already in place.
            if !ensure_storage(&app).unwrap_or_default().is_empty() {
                return Redirect::to("/import").into_response();
            }
            localized_bad_request(language, i18n::SETUP_STORAGE_UNAVAILABLE, true)
        }
    }
}

/// Four positions on the non-dash characters of a recovery key, drawn at
/// random so that copying the displayed key does not by itself pass the check.
fn challenge_positions() -> Vec<usize> {
    let raw = uuid::Uuid::new_v4();
    let mut positions = Vec::new();
    for byte in raw.as_bytes() {
        let slot = (*byte as usize) % 32;
        let index = (slot / 4) * 5 + slot % 4;
        if !positions.contains(&index) {
            positions.push(index);
        }
        if positions.len() == 4 {
            break;
        }
    }
    positions.sort_unstable();
    positions
}

fn recovery_panel(
    language: Language,
    account: &str,
    recovery: &str,
    positions: &[usize],
    action: &str,
    next: &str,
    error: &str,
) -> String {
    let mut display = String::new();
    for (index, character) in recovery.chars().enumerate() {
        let rendered = escape(&character.to_string());
        if positions.contains(&index) {
            display.push_str(&format!("<mark>{rendered}</mark>"));
        } else {
            display.push_str(&rendered);
        }
    }
    let mut fields = String::new();
    for (order, index) in positions.iter().enumerate() {
        let character = recovery.chars().nth(*index).unwrap_or('?');
        let group = index / 5 + 1;
        fields.push_str(&format!(
            r#"<label for="c{order}">{position_label}</label>
<input type="text" id="c{order}" name="c{order}" maxlength="1" size="2" required autocomplete="off">
"#,
            order = order + 1,
            position_label = language.format(
                i18n::RECOVERY_POSITION,
                &[
                    ("order", &(order + 1).to_string()),
                    ("group", &group.to_string()),
                ]
            ),
        ));
        let _ = character;
    }
    let error_line = if error.is_empty() {
        String::new()
    } else {
        format!(r#"<p class="warn">{}</p>"#, escape(error))
    };
    let body_text = language.format(
        i18n::RECOVERY_DOWNLOAD_TEXT,
        &[
            ("account", account),
            ("recovery", recovery),
            ("warning", language.text(i18n::RECOVERY_WARNING)),
        ],
    );
    format!(
        r#"<h1>{recovery_heading}</h1>
<p class="warn"><strong>{recovery_warning}</strong></p>
<pre data-copy>{display}</pre>
<p>{recovery_downloaded}</p>
<p><a id="download-again" href="/storage">{recovery_download_again}</a></p>
{error_line}
<form method="post" action="{action}">
  <input type="hidden" name="next" value="{next}">
  <p>{recovery_copy_check}</p>
  {fields}
  <p><label><input type="checkbox" name="ack" value="yes" required> {recovery_saved}</label></p>
  <button type="submit">{continue_button}</button>
</form>
<script>
(function () {{
  var text = {body_js};
  function save() {{
    var blob = new Blob([text], {{ type: "text/plain" }});
    var a = document.createElement("a");
    a.href = URL.createObjectURL(blob);
    a.download = "scribe-cle-recuperation.txt";
    document.body.appendChild(a); a.click();
    setTimeout(function () {{ URL.revokeObjectURL(a.href); a.remove(); }}, 1000);
  }}
  window.addEventListener("load", save);
  document.getElementById("download-again").addEventListener("click", function (event) {{ event.preventDefault(); save(); }});
}})();
</script>"#,
        recovery_heading = language.text(i18n::RECOVERY_HEADING),
        recovery_warning = language.text(i18n::RECOVERY_WARNING),
        recovery_downloaded = language.text(i18n::RECOVERY_DOWNLOADED),
        recovery_download_again = language.text(i18n::RECOVERY_DOWNLOAD_AGAIN),
        recovery_copy_check = language.text(i18n::RECOVERY_COPY_CHECK),
        recovery_saved = language.text(i18n::RECOVERY_SAVED),
        continue_button = language.text(i18n::SETUP_CONTINUE_BUTTON),
        body_js = serde_json::to_string(&body_text).unwrap_or_else(|_| "\"\"".into())
    )
}

#[derive(Deserialize)]
pub struct AckOnly {
    #[serde(default)]
    pub csrf: String,
    #[serde(default)]
    pub ack: Option<String>,
    #[serde(default)]
    pub next: String,
    #[serde(default)]
    pub c1: String,
    #[serde(default)]
    pub c2: String,
    #[serde(default)]
    pub c3: String,
    #[serde(default)]
    pub c4: String,
}

fn ack_next(next: &str) -> &str {
    match next {
        "/storage" => "/storage",
        _ => "/import",
    }
}

pub async fn recovery_ack(
    State(app): State<App>,
    headers: HeaderMap,
    Form(form): Form<AckOnly>,
) -> Response {
    let language = Language::negotiate(&headers);
    if !csrf_ok(&headers, &form.csrf) {
        return localized_expired(language, true);
    }
    let Some(account) = current_account(&app, &headers) else {
        return Redirect::to("/").into_response();
    };
    let pending = app
        .pending_recovery
        .lock()
        .ok()
        .and_then(|pending| pending.get(&account).cloned());
    let Some((recovery, positions)) = pending else {
        return localized_bad_request(language, i18n::RECOVERY_NOT_PENDING, true);
    };
    let typed = [form.c1.as_str(), form.c2.as_str(), form.c3.as_str(), form.c4.as_str()];
    let mut ok = typed.len() == positions.len();
    if ok {
        for (typed, index) in typed.iter().zip(positions.iter()) {
            let expected = recovery.chars().nth(*index).unwrap_or('?');
            let typed = typed.trim().chars().next().unwrap_or(' ').to_ascii_uppercase();
            if typed != expected.to_ascii_uppercase() {
                ok = false;
            }
        }
    }
    if !ok {
        let body = recovery_panel(
            language,
            &account,
            &recovery,
            &positions,
            "/setup/recovery-ack",
            ack_next(&form.next),
            language.text(i18n::RECOVERY_MISMATCH),
        );
        return (
            StatusCode::BAD_REQUEST,
            memory_page(language, language.text(i18n::STORAGE_RECOVERY_KEY), &body),
        )
            .into_response();
    }
    if form.ack.as_deref() == Some("yes") {
        if let Ok(mut store) = app.store.lock() {
            let _ = store.set_setting(&format!("recovery_key_acked:{account}"), "yes");
        }
    }
    if let Ok(mut pending) = app.pending_recovery.lock() {
        pending.remove(&account);
    }
    Redirect::to(ack_next(&form.next)).into_response()
}

pub async fn storage_recovery_page(State(app): State<App>, headers: HeaderMap) -> Response {
    let language = Language::negotiate(&headers);
    let Some(account) = current_account(&app, &headers) else {
        return Redirect::to("/").into_response();
    };
    if !is_owner(&app, &account) {
        return StatusCode::FORBIDDEN.into_response();
    }
    let dir = app.accounts_dir.join(&account);
    if !crate::keyring::Keyring::path(&dir).exists() {
        return Redirect::to("/storage").into_response();
    }
    let body = format!(
        r#"<h1>{storage_recovery_key}</h1>
<p>{storage_recovery_help}</p>
<div class="card">
  <h2>{storage_recovery_rotate}</h2>
  <p class="muted">{storage_recovery_rotate_help}</p>
  <form method="post" action="/storage/recovery">
    <label for="secret">{storage_recovery_secret}</label>
    <input type="password" id="secret" name="secret" required autocomplete="current-password">
    <p><label><input type="checkbox" name="confirm" value="yes" required> {storage_recovery_ack}</label></p>
    <button type="submit">{storage_recovery_rotate}</button>
  </form>
</div>
<p><a href="/storage">{storage_recovery_back}</a></p>"#,
        storage_recovery_key = language.text(i18n::STORAGE_RECOVERY_KEY),
        storage_recovery_help = language.text(i18n::STORAGE_RECOVERY_HELP),
        storage_recovery_rotate = language.text(i18n::STORAGE_RECOVERY_ROTATE),
        storage_recovery_rotate_help = language.text(i18n::STORAGE_RECOVERY_ROTATE_HELP),
        storage_recovery_secret = language.text(i18n::STORAGE_RECOVERY_SECRET),
        storage_recovery_ack = language.text(i18n::STORAGE_RECOVERY_ACK),
        storage_recovery_back = language.text(i18n::STORAGE_RECOVERY_BACK),
    );
    memory_page(language, language.text(i18n::STORAGE_RECOVERY_KEY), &body)
}

#[derive(Deserialize)]
pub struct RecoveryForm {
    #[serde(default)]
    pub csrf: String,
    #[serde(default)]
    pub secret: String,
    #[serde(default)]
    pub confirm: Option<String>,
}

pub async fn storage_recovery(
    State(app): State<App>,
    headers: HeaderMap,
    Form(form): Form<RecoveryForm>,
) -> Response {
    let language = Language::negotiate(&headers);
    if !csrf_ok(&headers, &form.csrf) {
        return localized_expired(language, true);
    }
    let Some(account) = current_account(&app, &headers) else {
        return Redirect::to("/").into_response();
    };
    if !is_owner(&app, &account) || form.confirm.as_deref() != Some("yes") {
        return StatusCode::FORBIDDEN.into_response();
    }
    let dir = app.accounts_dir.join(&account);
    let Some(mut keyring) = crate::keyring::Keyring::load(&dir) else {
        return localized_bad_request(language, i18n::RECOVERY_NOT_ENCRYPTED, true);
    };
    let Some(key) = keyring.unwrap_with(form.secret.trim()) else {
        return localized_bad_request(language, i18n::RECOVERY_SECRET_INVALID, true);
    };
    let recovery = crate::keyring::new_recovery_key();
    if !keyring.replace_recovery(&recovery, &key) || keyring.save(&dir).is_err() {
        return localized_unavailable(language);
    }
    let positions = challenge_positions();
    if let Ok(mut pending) = app.pending_recovery.lock() {
        pending.insert(account.clone(), (recovery.clone(), positions.clone()));
    }
    let body = recovery_panel(
        language,
        &account,
        &recovery,
        &positions,
        "/setup/recovery-ack",
        "/storage",
        "",
    );
    memory_page(language, language.text(i18n::RECOVERY_NEW_KEY), &body)
}

#[derive(Deserialize)]
pub struct ConvertForm {
    #[serde(default)]
    pub csrf: String,
    #[serde(default)]
    pub secret: String,
    #[serde(default)]
    pub confirm: Option<String>,
}

/// Switch back from SQLCipher to plain SQLite. A ciphertext backup and the old
/// keyring are kept beside the database; the TPM enrollment is removed because
/// there is nothing left to seal.
pub async fn storage_convert(
    State(app): State<App>,
    headers: HeaderMap,
    Form(form): Form<ConvertForm>,
) -> Response {
    let language = Language::negotiate(&headers);
    if !csrf_ok(&headers, &form.csrf) {
        return (StatusCode::FORBIDDEN, expired_session_page(language)).into_response();
    }
    let Some(account) = current_account(&app, &headers) else {
        return Redirect::to("/").into_response();
    };
    if !is_owner(&app, &account) {
        return StatusCode::FORBIDDEN.into_response();
    }
    if form.confirm.as_deref() != Some("yes") {
        return bad_request("Il faut confirmer le passage en base en clair.");
    }
    let dir = app.accounts_dir.join(&account);
    let db = dir.join("arcula.db");
    if !matches!(Store::detect_storage(&db), Ok(StorageKind::SqlCipher)) {
        return bad_request("La mémoire n'est pas chiffrée.");
    }
    let Some(keyring) = crate::keyring::Keyring::load(&dir) else {
        return bad_request("La clé de cette mémoire est introuvable.");
    };
    let Some(key) = keyring.unwrap_with(form.secret.trim()) else {
        return bad_request("Phrase de passe ou clé de récupération incorrecte.");
    };
    let store = match Store::open_with_key(&db, &key) {
        Ok(store) => store,
        Err(_) => return bad_request("Impossible d'ouvrir la mémoire avec cette clé."),
    };
    let expected = store.events().map(|events| events.len()).unwrap_or(0);
    let plain = dir.join("arcula.plain.tmp");
    let _ = std::fs::remove_file(&plain);
    if store.decrypt_to(&plain).is_err() {
        let _ = std::fs::remove_file(&plain);
        return unavailable();
    }
    drop(store);
    let copied = Store::open(&plain)
        .and_then(|copy| copy.events())
        .map(|events| events.len())
        .unwrap_or(0);
    if copied != expected || !matches!(Store::detect_storage(&plain), Ok(StorageKind::Sqlite)) {
        let _ = std::fs::remove_file(&plain);
        return bad_request("La copie en clair n'a pas pu être vérifiée ; rien n'a changé.");
    }
    let stamp = arcula_core::now();
    let cipher_backup = dir.join(format!("arcula.db.cipher-backup-{stamp}"));
    if std::fs::rename(&db, &cipher_backup).is_err() || std::fs::rename(&plain, &db).is_err() {
        let _ = std::fs::rename(&cipher_backup, &db);
        return unavailable();
    }
    if crate::keyring::Keyring::path(&dir).exists() {
        let _ = std::fs::rename(
            crate::keyring::Keyring::path(&dir),
            dir.join(format!("keyring.json.replaced-{stamp}")),
        );
    }
    let _ = tpm::disable(&app.tpm_paths);
    if let Ok(mut keys) = app.unlock_keys.lock() {
        keys.remove(&account);
    }
    crate::derive::drop_db(&dir);
    if let Ok(mut store) = app.store.lock() {
        let _ = store.set_setting("storage", "sqlite");
    }
    Redirect::to("/storage").into_response()
}

pub async fn unlock_page(State(app): State<App>, headers: HeaderMap) -> Response {
    let language = Language::negotiate(&headers);
    let Some(account) = current_account(&app, &headers) else {
        return Redirect::to("/").into_response();
    };
    // A plain-text memory has nothing to unlock: send the user to the app
    // instead of a password prompt that cannot work. The keyring is what
    // makes a memory encrypted, exactly as in `unlock_submit` and `app_home`.
    if !crate::keyring::Keyring::path(&app.accounts_dir.join(&account)).exists() {
        return Redirect::to("/app").into_response();
    }
    let body = format!(
        r#"<h1>{unlock_title}</h1>
<p>{unlock_help}</p>
<form method="post" action="/unlock">
  <div class="card">
    <label for="secret">{unlock_secret}</label>
    <input type="password" id="secret" name="secret" required autocomplete="current-password">
    <button type="submit">{unlock_button}</button>
  </div>
</form>
<p class="muted">{unlock_account} {account}</p>"#,
        unlock_title = language.text(i18n::UNLOCK_TITLE),
        unlock_help = language.text(i18n::UNLOCK_HELP),
        unlock_secret = language.text(i18n::UNLOCK_SECRET),
        unlock_button = language.text(i18n::UNLOCK_BUTTON),
        unlock_account = language.text(i18n::UNLOCK_ACCOUNT),
        account = escape(&account)
    );
    memory_page(language, language.text(i18n::UNLOCK_TITLE), &body)
}

#[derive(Deserialize)]
pub struct UnlockForm {
    #[serde(default)]
    pub csrf: String,
    pub secret: String,
}

pub async fn unlock_submit(
    State(app): State<App>,
    headers: HeaderMap,
    Form(form): Form<UnlockForm>,
) -> Response {
    let language = Language::negotiate(&headers);
    if !csrf_ok(&headers, &form.csrf) {
        return localized_expired(language, true);
    }
    let Some(account) = current_account(&app, &headers) else {
        return Redirect::to("/").into_response();
    };
    let dir = app.accounts_dir.join(&account);
    let Some(keyring) = crate::keyring::Keyring::load(&dir) else {
        return localized_bad_request(language, i18n::RECOVERY_NOT_ENCRYPTED, true);
    };
    let Some(key) = keyring.unwrap_with(form.secret.trim()) else {
        return localized_bad_request(language, i18n::RECOVERY_SECRET_INVALID, true);
    };
    if arcula_core::Store::open_with_key(dir.join("arcula.db"), &key).is_err() {
        return localized_bad_request(language, i18n::UNLOCK_FAILED, true);
    }
    if let Ok(mut keys) = app.unlock_keys.lock() {
        keys.insert(account.clone(), key);
    }
    Redirect::to("/app").into_response()
}

pub async fn import_page(State(app): State<App>, headers: HeaderMap) -> Response {
    let Some(account) = current_account(&app, &headers) else {
        return Redirect::to("/").into_response();
    };
    if !is_owner(&app, &account) {
        return crate::ui::forbidden("Import");
    }
    if ensure_storage(&app).is_none() {
        return Redirect::to("/setup").into_response();
    }
    let server_path = server_export_path();
    let source = match &server_path {
        Some(path) if path.is_dir() => format!(
            r#"<div class="card">
  <h2>Export déjà présent sur ce serveur</h2>
  <p class="muted">{}</p>
  <form method="post" action="/import/server">
    <input type="hidden" name="mode" value="append">
    <button type="submit">Importer cet export</button>
  </form>
  <form method="post" action="/import/server" style="margin-top:1.5rem">
    <input type="hidden" name="mode" value="replace">
    <p class="warn"><strong>Remplacer par un import frais</strong> : une sauvegarde de la base actuelle est conservée, l'import se fait dans une base temporaire, puis la bascule est atomique. En cas d'échec, rien ne change.</p>
    <p><label><input type="checkbox" name="confirm" value="yes" required> Je comprends que la mémoire actuelle sera remplacée.</label></p>
    <button type="submit">Remplacer par un import frais</button>
  </form>
</div>"#,
            escape(&path.display().to_string())
        ),
        _ => "<p class=\"muted\">Aucun export détecté sur le serveur.</p>".to_string(),
    };
    let _ = account;
    let body = format!(
        r#"<h1>Importer</h1>
<p>Vos espaces, notes, bases et tableaux de bord sont repris. Rien n'est supprimé de la source.</p>
{source}
<div class="card disabled">
  <h2>Téléverser un zip</h2>
  <p class="soon">Dans la prochaine version</p>
</div>
<p style="margin-top:1.5rem"><a href="/app"><strong>Passer : aller directement à ma mémoire</strong></a></p>
<div class="card" id="progress" hidden>
  <h2>Import en cours</h2>
  <p id="line">Démarrage…</p>
  <p id="counts" class="muted"></p>
  <progress id="bar" value="0" max="100" style="width:100%"></progress>
  <ul id="spaces"></ul>
</div>
<p><a href="/app">Ma mémoire</a></p>
<script>
(function () {{
  var box = document.getElementById("progress");
  function poll() {{
    fetch("/import/status", {{ credentials: "same-origin" }})
      .then(function (r) {{ return r.json(); }})
      .then(function (s) {{
        if (!s.running && !s.finished) {{ return; }}
        box.hidden = false;
        var pct = s.spaces_total ? Math.round(100 * s.spaces_done / s.spaces_total) : 0;
        document.getElementById("bar").value = pct;
        document.getElementById("line").textContent =
          (s.finished ? "Terminé" : "Import en cours") + " — " + pct + " %";
        document.getElementById("counts").textContent =
          s.spaces_done + " / " + s.spaces_total + " espaces · " +
          s.notes + " notes, " + s.bases + " bases, " + s.dashboards + " tableaux de bord" +
          (s.running ? " · " + (s.current || "") : "");
        var list = document.getElementById("spaces");
        list.innerHTML = "";
        (s.per_space || []).forEach(function (item) {{
          var li = document.createElement("li");
          li.textContent = item[0] + " : " + item[1] + " notes";
          list.appendChild(li);
        }});
        if (s.error) {{
          document.getElementById("line").textContent = "Erreur : " + s.error;
        }}
        if (s.running) {{ setTimeout(poll, 1000); }}
      }})
      .catch(function () {{ setTimeout(poll, 2000); }});
  }}
  setTimeout(poll, 500);
}})();
</script>"#
    );
    page("Importer", &body).into_response()
}

fn server_export_path() -> Option<std::path::PathBuf> {
    let path = std::path::PathBuf::from(std::env::var("ARCULA_EXPORT_DIR").ok()?);
    path.is_dir().then_some(path)
}

#[derive(Deserialize)]
pub struct ImportForm {
    #[serde(default)]
    pub csrf: String,
    #[serde(default)]
    pub mode: String,
    #[serde(default)]
    pub confirm: Option<String>,
}

pub async fn import_server(
    State(app): State<App>,
    headers: HeaderMap,
    Form(form): Form<ImportForm>,
) -> Response {
    if !csrf_ok(&headers, &form.csrf) {
        return (StatusCode::FORBIDDEN, page("Sécurité", "<h1>Session expirée</h1><p>Votre session est ancienne. <a href=\"/\">Reconnectez-vous</a>, puis réessayez.</p>"))
            .into_response();
    }
    let Some(account) = current_account(&app, &headers) else {
        return Redirect::to("/").into_response();
    };
    if !is_owner(&app, &account) {
        return crate::ui::forbidden("Import");
    }
    if ensure_storage(&app).is_none() {
        return Redirect::to("/setup").into_response();
    }
    let Some(export) = server_export_path().filter(|path| path.is_dir()) else {
        return bad_request("Aucun export n'est présent sur ce serveur.");
    };
    if app.accounts_dir.as_os_str().is_empty() {
        return bad_request("Import indisponible sur cette instance.");
    }
    {
        let mut state = match app.import.lock() {
            Ok(state) => state,
            Err(_) => return unavailable(),
        };
        if state.running {
            return Redirect::to("/import").into_response();
        }
        *state = crate::import::ImportProgress {
            running: true,
            ..Default::default()
        };
    }
    let progress = app.import.clone();
    let dir = app.accounts_dir.join(&account);
    if std::fs::create_dir_all(&dir).is_err() {
        return unavailable();
    }
    let db = dir.join("arcula.db");
    let replace = form.mode == "replace";
    if replace && form.confirm.as_deref() != Some("yes") {
        return bad_request("Il faut confirmer le remplacement de la mémoire.");
    }
    if !replace {
        let already = app
            .memory(&account)
            .map(|store| {
                store
                    .state()
                    .map(|state| state.notes.values().any(|note| note.account == account))
                    .unwrap_or(false)
            })
            .unwrap_or(false);
        if already {
            return bad_request(
                "Cette mémoire contient déjà des notes : utilisez « Remplacer par un import frais ».",
            );
        }
    }
    std::thread::spawn(move || {
        if replace {
            crate::import::run_replace(export, db, account, progress);
        } else {
            crate::import::run(export, db, account, progress);
        }
    });
    Redirect::to("/import").into_response()
}

pub async fn import_status(State(app): State<App>, headers: HeaderMap) -> Response {
    match current_account(&app, &headers) {
        Some(account) if is_owner(&app, &account) => {}
        _ => return (StatusCode::UNAUTHORIZED, Json(json!({ "error": "session requise" }))).into_response(),
    }
    let state = match app.import.lock() {
        Ok(state) => state.clone(),
        Err(_) => return Json(json!({ "error": "locked" })).into_response(),
    };
    Json(serde_json::to_value(state).unwrap_or_else(|_| json!({}))).into_response()
}

#[derive(Deserialize)]
pub struct TypeQuery {
    #[serde(default)]
    pub r#type: String,
}

pub async fn space_page(
    State(app): State<App>,
    headers: HeaderMap,
    axum::extract::Path(space): axum::extract::Path<String>,
    axum::extract::Query(query): axum::extract::Query<TypeQuery>,
) -> Response {
    let Some(account) = current_account(&app, &headers) else {
        return Redirect::to("/").into_response();
    };
    let store = match app.memory(&account) {
        Some(store) => store,
        None => return unavailable(),
    };
    let state = match store.state() {
        Ok(state) => state,
        Err(_) => return unavailable(),
    };
    let language = Language::negotiate(&headers);
    let tree = crate::ui::TreeData::build(&state, &account);
    let known = state.spaces.contains_key(&(account.clone(), space.clone()))
        || state
            .notes
            .values()
            .any(|note| note.account == account && note.space == space);
    if !known {
        let title = language.text(i18n::SPACE_NOT_FOUND);
        let content = format!(
            "<h1>{title}</h1><div class=\"empty\">{}</div><p><a class=\"btn\" href=\"/app\">{}</a></p>",
            language.text(i18n::NO_SUCH_SPACE),
            language.text(i18n::BACK_TO_MEMORY),
        );
        let mut response = memory_page(
            language,
            title,
            &crate::ui::memory_layout_in_language(&tree, None, &content, language),
        );
        *response.status_mut() = StatusCode::NOT_FOUND;
        return response;
    }
    let stats = crate::stats::compute(&state, &account, Some(&space));
    let wanted = query.r#type.trim();
    let mut notes: Vec<_> = state
        .notes_in(&account, &space)
        .into_iter()
        .filter(|note| is_live(note))
        .filter(|note| wanted.is_empty() || crate::stats::kind_of(note) == wanted)
        .collect();
    notes.sort_by(|a, b| b.updated_at.cmp(&a.updated_at));
    // Pinned notes sit in their own block above the feed, whatever the type filter.
    let mut pinned: Vec<_> = state
        .notes_in(&account, &space)
        .into_iter()
        .filter(|note| is_live(note) && note.pinned)
        .collect();
    pinned.sort_by(|a, b| b.updated_at.cmp(&a.updated_at));
    notes.retain(|note| !note.pinned);
    let csrf = csrf_token(&headers);

    let mut content = trail(language, &space_levels(&tree, tree.ancestors(&space)));
    content.push_str(&format!("<h1>{}</h1>", escape(tree.label(&space))));
    // Header and tabs count the same notes: the live ones (no replaced version, no retracted note).
    let counts = crate::stats::live_counts(&state, &account, &space);
    let mut facts = vec![plural(
        counts.all,
        language.text(i18n::ACTIVE_NOTE),
        language.text(i18n::ACTIVE_NOTES),
    )];
    if stats.replaced > 0 {
        facts.push(plural(
            stats.replaced,
            language.text(i18n::REPLACED_VERSION),
            language.text(i18n::REPLACED_VERSIONS),
        ));
    }
    if stats.retracted > 0 {
        facts.push(plural(
            stats.retracted,
            language.text(i18n::RETRACTED_NOTE),
            language.text(i18n::RETRACTED_NOTES),
        ));
    }
    content.push_str(&format!("<p class=\"muted meta\">{}</p>", facts.join(" · ")));

    let kids = tree.children_of(&space);
    if !kids.is_empty() {
        content.push_str(&format!(
            "<h2>{}</h2><div class=\"chips row\">",
            language.text(i18n::CHILD_SPACES)
        ));
        for kid in kids {
            content.push_str(&format!(
                "<a class=\"chip\" href=\"/app/space/{}\">{} <span class=\"count\">{}</span></a>",
                crate::ui::enc(kid),
                escape(tree.label(kid)),
                tree.count(kid)
            ));
        }
        content.push_str("</div>");
    }

    let base = format!("/app/space/{}", crate::ui::enc(&space));
    let filters = [
        ("", i18n::ALL, counts.all),
        ("note", i18n::NOTES, counts.notes),
        ("todo", i18n::TODO, counts.todo),
        ("instructions", i18n::INSTRUCTIONS, counts.instructions),
        ("etat", i18n::STATES, counts.etat),
        ("reve", i18n::DREAMS, counts.reve),
        ("sante", i18n::HEALTH_DATA, counts.sante),
    ];
    if !pinned.is_empty() {
        content.push_str(&format!(
            "<details class=\"pinned\" id=\"pinned\" open><summary>{} <span class=\"count\">{}</span></summary><ul class=\"notes pins\">",
            language.text(i18n::PINNED_NOTES),
            pinned.len()
        ));
        for note in &pinned {
            content.push_str(&format!(
                "<li><div>{link}<span class=\"excerpt\">{preview}</span></div>{form}</li>",
                link = note_link(note),
                preview = escape(&note_excerpt(note)),
                form = pin_form(&space, &note.id, false, "space", &csrf, language),
            ));
        }
        content.push_str("</ul></details><script>(function(){var d=document.getElementById('pinned');if(!d)return;var k='arcula.pinned.open';try{if(localStorage.getItem(k)==='0')d.open=false;d.addEventListener('toggle',function(){localStorage.setItem(k,d.open?'1':'0')});}catch(e){}})();</script>");
    }
    content.push_str(&format!(
        "<h2>{}</h2><div class=\"chips row filters\">",
        language.text(i18n::NOTES)
    ));
    for (kind, label, count) in filters {
        if count == 0 && !kind.is_empty() {
            continue;
        }
        let href = if kind.is_empty() { base.clone() } else { format!("{base}?type={kind}") };
        let current = if kind == wanted { " aria-current=\"true\"" } else { "" };
        let label = language.text(label);
        content.push_str(&format!("<a class=\"chip\" href=\"{href}\"{current}>{label} {count}</a>"));
    }
    content.push_str("</div>");
    if notes.is_empty() && !pinned.is_empty() && wanted.is_empty() {
        // Everything is pinned: the block above is the whole list.
    } else if notes.is_empty() {
        let label = if wanted.is_empty() {
            i18n::NO_NOTES_IN_SPACE
        } else {
            i18n::NO_NOTES_OF_TYPE
        };
        content.push_str(&format!(
            "<div class=\"empty\">{}</div>",
            language.text(label)
        ));
    } else {
        content.push_str("<ul class=\"notes\">");
        for note in notes.iter().take(500) {
            content.push_str(&note_item(note, language));
        }
        content.push_str("</ul>");
        if notes.len() > 500 {
            content.push_str(&format!(
                "<p class=\"muted\">{}</p>",
                language.text(i18n::NOTE_LIMIT)
            ));
        }
    }
    memory_page(
        language,
        tree.label(&space),
        &crate::ui::memory_layout_in_language(&tree, Some(&space), &content, language),
    )
}

pub async fn note_page(
    State(app): State<App>,
    headers: HeaderMap,
    axum::extract::Path((space, id)): axum::extract::Path<(String, String)>,
) -> Response {
    let Some(account) = current_account(&app, &headers) else {
        return Redirect::to("/").into_response();
    };
    let store = match app.memory(&account) {
        Some(store) => store,
        None => return unavailable(),
    };
    let state = match store.state() {
        Ok(state) => state,
        Err(_) => return unavailable(),
    };
    let tree = crate::ui::TreeData::build(&state, &account);
    let language = Language::negotiate(&headers);
    let Some(note) = state.note(&account, &space, &id) else {
        let title = language.text(i18n::NOTE_NOT_FOUND);
        let content = format!(
            "<h1>{}</h1><div class=\"empty\">{}</div><p><a class=\"btn\" href=\"/app\">{}</a></p>",
            title,
            language.text(i18n::NO_SUCH_NOTE),
            language.text(i18n::BACK_TO_MEMORY)
        );
        let mut response = memory_page(
            language,
            title,
            &crate::ui::memory_layout_in_language(&tree, None, &content, language),
        );
        *response.status_mut() = StatusCode::NOT_FOUND;
        return response;
    };
    let mut levels = tree.ancestors(&space);
    levels.push(space.clone());
    let mut content = trail(language, &space_levels(&tree, levels));
    let status = match note.status {
        arcula_core::NoteStatus::Active => language.text(i18n::NOTE_STATUS_ACTIVE),
        arcula_core::NoteStatus::Replaced => language.text(i18n::NOTE_STATUS_REPLACED),
        arcula_core::NoteStatus::Retracted => language.text(i18n::NOTE_STATUS_RETRACTED),
        arcula_core::NoteStatus::Confirmed => language.text(i18n::NOTE_STATUS_CONFIRMED),
    };
    let version_line = language.format(
        i18n::NOTE_VERSION_LINE,
        &[
            ("version", &note.version.to_string()),
            ("status", status),
            ("date", &when(note.updated_at, language)),
        ],
    );
    let title = note_title(note);
    content.push_str(&format!(
        "<h1>{}</h1><p class=\"muted meta\">{}</p>",
        escape(&title),
        version_line
    ));
    if is_live(note) {
        content.push_str(&pin_form(
            &space,
            &id,
            !note.pinned,
            "note",
            &csrf_token(&headers),
            language,
        ));
    }
    if !note.tags.is_empty() {
        content.push_str("<div class=\"chips\">");
        for tag in &note.tags {
            content.push_str(&format!("<span class=\"chip\">{}</span>", escape(tag)));
        }
        content.push_str("</div>");
    }
    content.push_str(&format!("<div class=\"note md\">{}</div>", crate::md::to_html(&body_without_title(&note.title, &note.body))));
    content.push_str(&format!("<h2>{}</h2>", language.text(i18n::NOTE_HISTORY)));
    if note.history.is_empty() {
        content.push_str(&format!(
            "<p class=\"muted\">{}</p>",
            language.text(i18n::NOTE_NO_HISTORY)
        ));
    } else {
        content.push_str("<ul class=\"history\">");
        for version in note.history.iter().rev().take(50) {
            let line = language.format(
                i18n::NOTE_HISTORY_LINE,
                &[
                    ("version", &version.version.to_string()),
                    ("date", &when(version.at, language)),
                    ("title", &escape(&version.title)),
                ],
            );
            content.push_str(&format!("<li>{}</li>", line));
        }
        content.push_str("</ul>");
    }
    content.push_str(&format!(
        "<p><a class=\"btn quiet\" href=\"/app/space/{}\">{}</a></p>",
        crate::ui::enc(&space),
        language.text(i18n::BACK_TO_SPACE)
    ));
    memory_page(
        language,
        &title,
        &crate::ui::memory_layout_in_language(&tree, Some(&space), &content, language),
    )
    .into_response()
}

#[derive(Deserialize)]
pub struct SearchQuery {
    #[serde(default)]
    pub q: String,
}

pub async fn search_page(
    State(app): State<App>,
    headers: HeaderMap,
    axum::extract::Query(query): axum::extract::Query<SearchQuery>,
) -> Response {
    let Some(account) = current_account(&app, &headers) else {
        return Redirect::to("/").into_response();
    };
    let store = match app.memory(&account) {
        Some(store) => store,
        None => return unavailable(),
    };
    let state = match store.state() {
        Ok(state) => state,
        Err(_) => return unavailable(),
    };
    let tree = crate::ui::TreeData::build(&state, &account);
    let language = Language::negotiate(&headers);
    let needle = query.q.trim().to_lowercase();
    let mut hits: Vec<&arcula_core::Note> = Vec::new();
    if !needle.is_empty() {
        for note in state.notes.values() {
            if note.account != account || !is_live(note) {
                continue;
            }
            let haystack = format!("{} {} {}", note.title, note.body, note.tags.join(" ")).to_lowercase();
            if haystack.contains(&needle) {
                hits.push(note);
            }
        }
    }
    hits.sort_by(|a, b| b.updated_at.cmp(&a.updated_at));
    let mut content = format!("<h1>{}</h1>", language.text(i18n::SEARCH));
    if needle.is_empty() {
        content.push_str(&format!(
            "<div class=\"empty\">{}</div>",
            language.text(i18n::SEARCH_EMPTY)
        ));
    } else {
        let total = hits.len();
        let noun = match (language, total) {
            (Language::French, 0) | (_, 1) => i18n::RESULT,
            _ => i18n::RESULTS,
        };
        let count = format!("{total} {}", language.text(noun));
        let line = language.format(
            i18n::SEARCH_RESULTS,
            &[("count", &count), ("query", &escape(query.q.trim()))],
        );
        content.push_str(&format!("<p class=\"muted meta search-summary\">{}</p>", line));
        if hits.is_empty() {
            content.push_str(&format!(
                "<div class=\"empty\">{}</div>",
                language.text(i18n::SEARCH_NO_MATCH)
            ));
        } else {
            content.push_str("<ul class=\"notes\">");
            for note in hits.iter().take(200) {
                content.push_str(&format!(
                    "<li>{}<span class=\"excerpt\">{} · {}</span><span class=\"excerpt\">{}</span></li>",
                    note_link(note),
                    escape(tree.label(&note.space)),
                    when(note.updated_at, language),
                    escape(&note_excerpt(note))
                ));
            }
            content.push_str("</ul>");
            if hits.len() > 200 {
                content.push_str(&format!(
                    "<p class=\"muted\">{}</p>",
                    language.text(i18n::SEARCH_LIMIT)
                ));
            }
        }
    }
    memory_page(
        language,
        language.text(i18n::SEARCH),
        &crate::ui::memory_layout_in_language(&tree, None, &content, language),
    )
    .into_response()
}

fn french_date(at: i64) -> String {
    let (year, month, day) = crate::civil::civil_from_days(crate::civil::paris_today(at));
    const MONTHS: [&str; 12] =
        ["janv.", "févr.", "mars", "avr.", "mai", "juin", "juil.", "août", "sept.", "oct.", "nov.", "déc."];
    format!("{day} {} {year}", MONTHS[(month - 1) as usize])
}

/// La même date, dans la langue de la page : « 15 janv. 2026 » ou « 15 Jan 2026 ».
pub(crate) fn page_date(at: i64, language: Language) -> String {
    match language {
        Language::French => french_date(at),
        Language::English => {
            const MONTHS: [&str; 12] =
                ["Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec"];
            let (year, month, day) = crate::civil::civil_from_days(crate::civil::paris_today(at));
            format!("{day} {} {year}", MONTHS[(month - 1) as usize])
        }
    }
}

pub async fn bases_page(State(app): State<App>, headers: HeaderMap) -> Response {
    let Some(account) = current_account(&app, &headers) else {
        return Redirect::to("/").into_response();
    };
    let language = Language::negotiate(&headers);
    let store = match app.memory(&account) {
        Some(store) => store,
        None => return unavailable(),
    };
    let state = match store.state() {
        Ok(state) => state,
        Err(_) => return unavailable(),
    };
    let title = language.text(i18n::TABLES);
    let mut body = format!("<h1>{title}</h1><ul class=\"rowlist\">");
    let Ok(tasks) = crate::card_table::tables(&store, &state, &account, |_| true, language) else {
        return unavailable();
    };
    let mut bases: Vec<_> = state.live_bases(&account).filter(|b| !state.is_retired(&account, &b.space)).chain(&tasks).collect();
    bases.sort_by(|a, b| (&a.space, &a.name).cmp(&(&b.space, &b.name)));
    for base in &bases {
        let count = base.active_count();
        let last = base.row_log.iter().map(|row| row.created_at).max().unwrap_or(base.created_at);
        let rows = if count > 1 { i18n::TABLES_ROW_MANY } else { i18n::TABLES_ROW_ONE };
        body.push_str(&format!(
            "<li><a href=\"/app/base/{}/{}\"><span class=\"rl-icon\">{}</span><span class=\"rl-text\"><strong>{}</strong><span>{} · {} · {}</span></span></a></li>",
            escape(&base.space),
            escape(&base.id),
            crate::ui::icon("table"),
            escape(&base.name),
            escape(&crate::words::label(&base.space)),
            language.format(rows, &[("count", &count.to_string())]),
            language.format(i18n::TABLES_UPDATED, &[("date", &page_date(last, language))]),
        ));
    }
    if bases.is_empty() {
        body.push_str(&format!("<li class=\"muted\">{}</li>", language.text(i18n::TABLES_EMPTY)));
    }
    body.push_str("</ul>");
    memory_page(language, title, &body)
}

pub async fn dashboards_page(State(app): State<App>, headers: HeaderMap) -> Response {
    let Some(account) = current_account(&app, &headers) else {
        return Redirect::to("/").into_response();
    };
    let language = Language::negotiate(&headers);
    let store = match app.memory(&account) {
        Some(store) => store,
        None => return unavailable(),
    };
    let state = match store.state() {
        Ok(state) => state,
        Err(_) => return unavailable(),
    };
    let broken: Vec<(String, String)> = state
        .broken_dashboards
        .keys()
        .filter(|(acc, _, _)| acc == &account)
        .map(|(_, space, id)| (space.clone(), id.clone()))
        .collect();
    let title = language.text(i18n::DASHBOARDS);
    memory_page(language, title, &crate::dash_web::home(&app, &account, &broken, language))
}

pub async fn help_page(State(app): State<App>, headers: HeaderMap) -> Response {
    let language = Language::negotiate(&headers);
    let admin = current_account(&app, &headers).is_some_and(|account| is_owner(&app, &account));
    let version = env!("CARGO_PKG_VERSION");
    let (storage, available) = match app.store.lock() {
        Ok(store) => (crate::admin::storage_name(&store), store.state().is_ok()),
        Err(_) => (language.text(i18n::HELP_UNKNOWN).to_string(), false),
    };
    let state = language.text(if available {
        i18n::HELP_AVAILABLE
    } else {
        i18n::HELP_LOCKED
    });
    let mut guides = String::new();
    for guide in arcula_core::HELP_GUIDES {
        if !admin && guide.id != "nouvel-appareil" {
            continue;
        }
        let (title, steps) = match language {
            Language::French => (guide.title, guide.steps),
            Language::English => (guide.title_en, guide.steps_en),
        };
        guides.push_str(&format!(
            "<div class=\"card\"><h2>{title}</h2><ol>{steps}</ol></div>",
            title = escape(title),
            steps = steps
                .iter()
                .map(|step| format!("<li>{}</li>", escape(step)))
                .collect::<String>()
        ));
    }
    let admin_note = if admin {
        String::new()
    } else {
        format!(" {}", language.text(i18n::HELP_ADMIN_ONLY))
    };
    let title = language.text(i18n::HELP_TITLE);
    let body = format!(
        r#"<h1>{title}</h1>
<p>Version {version} · {storage_label} <strong>{storage}</strong> · {state_label} <strong>{state}</strong></p>
<div class="card">
  <h2>{branch_heading}</h2>
  <p>{branch_text} <a href="/brancher">{branch_link}</a>.</p>
</div>
{guides}
<p class="muted">{footer}{admin_note}</p>"#,
        storage = escape(&storage),
        storage_label = language.text(i18n::HELP_STORAGE_LABEL),
        state_label = language.text(i18n::HELP_STATE_LABEL),
        branch_heading = language.text(i18n::HELP_BRANCH_HEADING),
        branch_text = language.text(i18n::HELP_BRANCH_TEXT),
        branch_link = language.text(i18n::HELP_BRANCH_LINK),
        footer = language.text(i18n::HELP_FOOTER),
    );
    memory_page(language, title, &body)
}

// ---------------------------------------------------------------------------
// Passkeys (WebAuthn)
// ---------------------------------------------------------------------------

fn webauthn_for(headers: &HeaderMap) -> Option<webauthn_rs::prelude::Webauthn> {
    use webauthn_rs::prelude::{Url, WebauthnBuilder};
    let host = headers
        .get(header::HOST)
        .and_then(|value| value.to_str().ok())
        .unwrap_or("localhost");
    let host = host.split(':').next().unwrap_or(host);
    let (rp_id, origin) = match (
        std::env::var("ARCULA_RP_ID").ok(),
        std::env::var("ARCULA_RP_ORIGIN").ok(),
    ) {
        (Some(id), Some(origin)) => (id, origin),
        _ => {
            let scheme = if host == "localhost" || host == "127.0.0.1" {
                "http"
            } else {
                "https"
            };
            let origin = format!("{scheme}://{host}");
            (host.to_string(), origin)
        }
    };
    let origin = Url::parse(&origin).ok()?;
    WebauthnBuilder::new(&rp_id, &origin)
        .ok()?
        .rp_name("Scribe")
        .build()
        .ok()
}

fn csrf_header_ok(headers: &HeaderMap) -> bool {
    let token = headers
        .get("x-csrf")
        .and_then(|value| value.to_str().ok())
        .unwrap_or("");
    csrf_ok(headers, token)
}

fn passkeys_of(app: &App, account: &str) -> Vec<webauthn_rs::prelude::Passkey> {
    app.store
        .lock()
        .ok()
        .and_then(|store| store.setting(&format!("passkeys:{account}")).ok().flatten())
        .and_then(|text| serde_json::from_str(&text).ok())
        .unwrap_or_default()
}

fn save_passkeys(app: &App, account: &str, passkeys: &[webauthn_rs::prelude::Passkey]) -> bool {
    let Ok(text) = serde_json::to_string(passkeys) else {
        return false;
    };
    app.store
        .lock()
        .map(|store| store.set_setting(&format!("passkeys:{account}"), &text).is_ok())
        .unwrap_or(false)
}

fn passkey_user_id(app: &App, account: &str) -> uuid::Uuid {
    let key = format!("passkey_user:{account}");
    let existing = app
        .store
        .lock()
        .ok()
        .and_then(|store| store.setting(&key).ok().flatten())
        .and_then(|value| uuid::Uuid::parse_str(&value).ok());
    if let Some(id) = existing {
        return id;
    }
    let id = uuid::Uuid::new_v4();
    if let Ok(mut store) = app.store.lock() {
        let _ = store.set_setting(&key, &id.to_string());
    }
    id
}

#[derive(Deserialize)]
pub struct PasskeyFinish {
    #[serde(default)]
    pub csrf: String,
    pub ceremony: String,
    pub credential: serde_json::Value,
}

pub async fn passkey_register_start(State(app): State<App>, headers: HeaderMap) -> Response {
    if !csrf_header_ok(&headers) {
        return (StatusCode::FORBIDDEN, "Jeton de session manquant ou expiré.").into_response();
    }
    let Some(account) = current_account(&app, &headers) else {
        return StatusCode::UNAUTHORIZED.into_response();
    };
    let Some(webauthn) = webauthn_for(&headers) else {
        return (StatusCode::BAD_REQUEST, "Passkey indisponible sur cette adresse : utilisez HTTPS ou localhost.").into_response();
    };
    let existing = passkeys_of(&app, &account);
    let exclude: Vec<_> = existing.iter().map(|passkey| passkey.cred_id().clone()).collect();
    let user_id = passkey_user_id(&app, &account);
    let Ok((options, state)) =
        webauthn.start_passkey_registration(user_id, &account, &account, Some(exclude))
    else {
        return (StatusCode::INTERNAL_SERVER_ERROR, "Préparation de la clé impossible.").into_response();
    };
    let ceremony = uuid::Uuid::new_v4().simple().to_string();
    if let Ok(mut pending) = app.passkey_reg.lock() {
        pending.insert(ceremony.clone(), (account, state));
    }
    Json(json!({ "ceremony": ceremony, "options": options })).into_response()
}

pub async fn passkey_register_finish(
    State(app): State<App>,
    headers: HeaderMap,
    Json(form): Json<PasskeyFinish>,
) -> Response {
    if !csrf_header_ok(&headers) {
        return (StatusCode::FORBIDDEN, Json(json!({ "error": "Jeton de session manquant ou expiré." }))).into_response();
    }
    let Some(account) = current_account(&app, &headers) else {
        return (StatusCode::UNAUTHORIZED, Json(json!({ "error": "Session absente." }))).into_response();
    };
    let Some(webauthn) = webauthn_for(&headers) else {
        return (StatusCode::BAD_REQUEST, Json(json!({ "error": "Passkey indisponible." }))).into_response();
    };
    let pending = app
        .passkey_reg
        .lock()
        .ok()
        .and_then(|mut pending| pending.remove(&form.ceremony));
    let Some((owner, state)) = pending else {
        return (StatusCode::BAD_REQUEST, Json(json!({ "error": "Cette demande a expiré, recommencez." }))).into_response();
    };
    if owner != account {
        return (StatusCode::FORBIDDEN, Json(json!({ "error": "Demande d'un autre compte." }))).into_response();
    }
    let Ok(credential) =
        serde_json::from_value::<webauthn_rs::prelude::RegisterPublicKeyCredential>(form.credential)
    else {
        return (StatusCode::BAD_REQUEST, Json(json!({ "error": "Réponse de la clé illisible." }))).into_response();
    };
    let Ok(passkey) = webauthn.finish_passkey_registration(&credential, &state) else {
        return (StatusCode::BAD_REQUEST, Json(json!({ "error": "La clé n'a pas pu être vérifiée." }))).into_response();
    };
    // A credential must belong to one account only.
    let accounts = app
        .store
        .lock()
        .ok()
        .and_then(|store| store.accounts().ok())
        .unwrap_or_default();
    for other in accounts.iter().filter(|other| *other != &account) {
        if passkeys_of(&app, other)
            .iter()
            .any(|existing| existing.cred_id() == passkey.cred_id())
        {
            return (StatusCode::CONFLICT, Json(json!({ "error": "Cette clé est déjà liée à un autre compte." }))).into_response();
        }
    }
    let mut passkeys = passkeys_of(&app, &account);
    if !passkeys.iter().any(|existing| existing.cred_id() == passkey.cred_id()) {
        passkeys.push(passkey);
    }
    if !save_passkeys(&app, &account, &passkeys) {
        return (StatusCode::INTERNAL_SERVER_ERROR, Json(json!({ "error": "Enregistrement impossible." }))).into_response();
    }
    Json(json!({ "ok": true })).into_response()
}

#[derive(Deserialize)]
pub struct PasskeyDelete {
    #[serde(default)]
    pub csrf: String,
    pub credential_id: String,
}

pub async fn passkey_delete(
    State(app): State<App>,
    headers: HeaderMap,
    Form(form): Form<PasskeyDelete>,
) -> Response {
    let language = Language::negotiate(&headers);
    if !csrf_ok(&headers, &form.csrf) {
        return (StatusCode::FORBIDDEN, expired_session_page(language)).into_response();
    }
    let Some(account) = current_account(&app, &headers) else {
        return Redirect::to("/").into_response();
    };
    let mut passkeys = passkeys_of(&app, &account);
    passkeys.retain(|passkey| {
        use base64::Engine;
        let id = base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(passkey.cred_id().as_slice());
        id != form.credential_id
    });
    let _ = save_passkeys(&app, &account, &passkeys);
    Redirect::to("/account").into_response()
}

pub async fn passkey_login_start(State(app): State<App>, headers: HeaderMap) -> Response {
    if !csrf_header_ok(&headers) {
        return (StatusCode::FORBIDDEN, Json(json!({ "error": "Jeton de session manquant ou expiré." }))).into_response();
    }
    let Some(webauthn) = webauthn_for(&headers) else {
        return (StatusCode::BAD_REQUEST, Json(json!({ "error": "Passkey indisponible sur cette adresse." }))).into_response();
    };
    let accounts = app
        .store
        .lock()
        .ok()
        .and_then(|store| store.accounts().ok())
        .unwrap_or_default();
    let credentials: Vec<_> = accounts
        .iter()
        .flat_map(|account| passkeys_of(&app, account))
        .collect();
    if credentials.is_empty() {
        return (StatusCode::BAD_REQUEST, Json(json!({ "error": "Aucune clé d'accès enregistrée sur cette instance." }))).into_response();
    }
    let Ok((options, state)) = webauthn.start_passkey_authentication(&credentials) else {
        return (StatusCode::INTERNAL_SERVER_ERROR, Json(json!({ "error": "Préparation de la connexion impossible." }))).into_response();
    };
    let ceremony = uuid::Uuid::new_v4().simple().to_string();
    if let Ok(mut pending) = app.passkey_auth.lock() {
        pending.insert(ceremony.clone(), state);
    }
    Json(json!({ "ceremony": ceremony, "options": options })).into_response()
}

pub async fn passkey_login_finish(
    State(app): State<App>,
    headers: HeaderMap,
    Json(form): Json<PasskeyFinish>,
) -> Response {
    if !csrf_header_ok(&headers) {
        return (StatusCode::FORBIDDEN, Json(json!({ "error": "Jeton de session manquant ou expiré." }))).into_response();
    }
    let Some(webauthn) = webauthn_for(&headers) else {
        return (StatusCode::BAD_REQUEST, Json(json!({ "error": "Passkey indisponible." }))).into_response();
    };
    let state = app
        .passkey_auth
        .lock()
        .ok()
        .and_then(|mut pending| pending.remove(&form.ceremony));
    let Some(state) = state else {
        return (StatusCode::BAD_REQUEST, Json(json!({ "error": "Cette demande a expiré, recommencez." }))).into_response();
    };
    let Ok(credential) =
        serde_json::from_value::<webauthn_rs::prelude::PublicKeyCredential>(form.credential)
    else {
        return (StatusCode::BAD_REQUEST, Json(json!({ "error": "Réponse de la clé illisible." }))).into_response();
    };
    let Ok(result) = webauthn.finish_passkey_authentication(&credential, &state) else {
        return (StatusCode::UNAUTHORIZED, Json(json!({ "error": "Clé d'accès refusée." }))).into_response();
    };
    let accounts = app
        .store
        .lock()
        .ok()
        .and_then(|store| store.accounts().ok())
        .unwrap_or_default();
    for account in accounts {
        let mut passkeys = passkeys_of(&app, &account);
        if let Some(position) = passkeys
            .iter()
            .position(|passkey| passkey.cred_id() == result.cred_id())
        {
            let mut passkey = passkeys[position].clone();
            passkey.update_credential(&result);
            passkeys[position] = passkey;
            let _ = save_passkeys(&app, &account, &passkeys);
            let token = match app
                .store
                .lock()
                .ok()
                .and_then(|store| store.create_session(&account, SESSION_TTL).ok())
            {
                Some(token) => token,
                None => {
                    return (StatusCode::INTERNAL_SERVER_ERROR, Json(json!({ "error": "Session impossible." }))).into_response();
                }
            };
            let response = Json(json!({ "ok": true, "redirect": "/app" })).into_response();
            return attach_session(&app, response, &token);
        }
    }
    (StatusCode::UNAUTHORIZED, Json(json!({ "error": "Clé d'accès inconnue." }))).into_response()
}

pub(crate) fn is_owner(app: &App, account: &str) -> bool {
    app.store
        .lock()
        .ok()
        .and_then(|store| store.account_is_admin(account).ok())
        .unwrap_or(false)
}

pub async fn rules_page(State(app): State<App>, headers: HeaderMap) -> Response {
    let Some(account) = current_account(&app, &headers) else {
        return Redirect::to("/").into_response();
    };
    if !is_owner(&app, &account) {
        return crate::ui::forbidden("Règles d'administration");
    }
    page("Règles d'administration", &crate::rules::admin_html(&app, &account)).into_response()
}

pub async fn users_page(State(app): State<App>, headers: HeaderMap) -> Response {
    let Some(account) = current_account(&app, &headers) else {
        return Redirect::to("/").into_response();
    };
    if !is_owner(&app, &account) {
        return crate::ui::forbidden("Utilisateurs");
    }
    let (accounts, invites) = {
        let store = app.store.read();
        let mut accounts = Vec::new();
        if let Ok(rows) = store.state() {
            let mut names: Vec<String> = rows.spaces.keys().map(|(owner, _)| owner.clone()).collect();
            names.sort();
            names.dedup();
            accounts = names;
        }
        (accounts, store.list_invites().unwrap_or_default())
    };
    let _ = accounts;
    let mut list = String::new();
    for (token, expires_at, used_at, used_by) in &invites {
        let state = if used_at.is_some() { "utilisée" } else { "active" };
        list.push_str(&format!(
            "<tr><td><code>/join?token={}</code></td><td>{}</td><td>{}</td><td>{}</td></tr>",
            escape(token),
            chrono::DateTime::from_timestamp(*expires_at, 0)
                .map(|at| at.with_timezone(&chrono::Local).format("%d/%m %H:%M").to_string())
                .unwrap_or_default(),
            state,
            escape(used_by.as_deref().unwrap_or("—"))
        ));
    }
    let body = format!(
        r#"<h1>Utilisateurs</h1>
<p class="muted">Chaque personne a son compte. Les invitations sont à usage unique et expirent.</p>
<div class="card">
  <h2>Inviter</h2>
  <form method="post" action="/users/invite">
    <button type="submit">Créer un lien d'invitation (7 jours)</button>
  </form>
</div>
LOCULUS_INVITE_CARD
<div class="card">
  <h2>Invitations</h2>
  <div class="table-wrap" tabindex="0" role="region" aria-label="Tableau"><table border="1" cellpadding="6">
    <tr><th>Lien</th><th>Expire</th><th>État</th><th>Utilisée par</th></tr>
    {list}
  </table></div>
</div>
<p><a href="/account">Mon compte</a></p>"#,
        list = list
    );
    let card = if crate::loculus::enabled() {
        r#"<div class="card">
  <h2>Inviter avec un compte Loculus</h2>
  <p>La personne crée son compte Loculus, puis obtient sa propre mémoire, séparée de la vôtre.</p>
  <form method="post" action="/loculus/invitation">
    <label for="invite-email">Adresse e-mail de la personne (facultatif)</label>
    <input type="email" id="invite-email" name="email" autocomplete="off">
    <button type="submit">Inviter avec Loculus (lien de 7 jours)</button>
  </form>
</div>"#
    } else {
        ""
    };
    page("Utilisateurs", &body.replace("LOCULUS_INVITE_CARD", card)).into_response()
}

#[derive(Deserialize)]
pub struct LoculusInviteForm {
    #[serde(default)]
    pub csrf: String,
    #[serde(default)]
    pub email: String,
}

pub async fn users_loculus_invite(
    State(app): State<App>,
    headers: HeaderMap,
    Form(form): Form<LoculusInviteForm>,
) -> Response {
    let language = Language::negotiate(&headers);
    if !csrf_ok(&headers, &form.csrf) {
        return (StatusCode::FORBIDDEN, expired_session_page(language)).into_response();
    }
    let Some(account) = current_account(&app, &headers) else {
        return Redirect::to("/").into_response();
    };
    if !is_owner(&app, &account) {
        return StatusCode::FORBIDDEN.into_response();
    }
    let email = form.email.trim().to_lowercase();
    let email = (!email.is_empty()).then_some(email);
    let by = account.clone();
    let result = tokio::task::spawn_blocking(move || crate::loculus::create_invitation(email.as_deref(), &by)).await;
    match result {
        Ok(Ok(url)) => page(
            "Invitation",
            &format!(
                "<h1>Invitation créée</h1><p>Lien à transmettre à la personne (valable 7 jours, une seule fois) :</p><pre data-copy>{}</pre><p><a href=\"/users\">Utilisateurs</a></p>",
                escape(&url)
            ),
        )
        .into_response(),
        Ok(Err(message)) => bad_request(&message),
        Err(_) => unavailable(),
    }
}

#[derive(Deserialize)]
pub struct CsrfOnly {
    #[serde(default)]
    pub csrf: String,
}

pub async fn users_invite(
    State(app): State<App>,
    headers: HeaderMap,
    Form(form): Form<CsrfOnly>,
) -> Response {
    let language = Language::negotiate(&headers);
    if !csrf_ok(&headers, &form.csrf) {
        return (StatusCode::FORBIDDEN, expired_session_page(language)).into_response();
    }
    let Some(account) = current_account(&app, &headers) else {
        return Redirect::to("/").into_response();
    };
    if !is_owner(&app, &account) {
        return StatusCode::FORBIDDEN.into_response();
    }
    let token = {
        let store = match app.store.lock() {
            Ok(store) => store,
            Err(_) => return unavailable(),
        };
        match store.create_invite(&account, 7 * 86400) {
            Ok(token) => token,
            Err(_) => return unavailable(),
        }
    };
    let body = format!(
        "<h1>Invitation créée</h1><p>Lien à transmettre :</p><pre data-copy>{}/join?token={}</pre><p><a href=\"/users\">Utilisateurs</a></p>",
        escape(&external_base(&app, &headers)),
        escape(&token)
    );
    page("Invitation", &body).into_response()
}

#[derive(Deserialize)]
pub struct JoinForm {
    pub token: String,
    pub account: String,
    pub password: String,
    pub confirm: String,
    #[serde(default)]
    pub csrf: String,
}

/// Clé du compteur d'échecs d'un lien d'invitation : le jeton lui-même n'est
/// jamais gardé en mémoire en clair.
fn invite_attempt_key(token: &str) -> String {
    use sha2::Digest;
    let digest = sha2::Sha256::digest(token.as_bytes());
    let mut text = String::with_capacity(digest.len() * 2);
    for byte in digest {
        text.push_str(&format!("{byte:02x}"));
    }
    format!("invite:{text}")
}

pub async fn join_page(
    State(app): State<App>,
    headers: HeaderMap,
    axum::extract::Query(params): axum::extract::Query<std::collections::HashMap<String, String>>,
) -> Response {
    let token = params.get("token").cloned().unwrap_or_default();
    if token.is_empty() {
        return bad_request("Lien d'invitation incomplet.");
    }
    // Le formulaire porte son propre jeton : une page d'un autre site ne peut pas
    // ouvrir un compte avec le lien d'invitation de quelqu'un d'autre. La première
    // visite n'a pas encore de cookie, on en pose un et on écrit la même valeur.
    let mut csrf = csrf_token(&headers);
    let fresh = csrf.is_empty();
    if fresh {
        csrf = uuid::Uuid::new_v4().simple().to_string();
    }
    let body = format!(
        r#"<h1>Rejoindre cette mémoire</h1>
<p>Choisissez votre identifiant et votre mot de passe. Vos notes resteront séparées de celles des autres comptes.</p>
<form method="post" action="/join">
  <input type="hidden" name="token" value="{token}">
  <input type="hidden" name="csrf" value="{csrf}">
  <div class="card">
    <label for="account">Identifiant</label>
    <input type="text" id="account" name="account" required pattern="[a-z0-9][a-z0-9._&#92;-]{{1,40}}">
    <label for="password">Mot de passe (10 caractères minimum)</label>
    <input type="password" id="password" name="password" required minlength="10">
    <label for="confirm">Confirmer</label>
    <input type="password" id="confirm" name="confirm" required minlength="10">
    <button type="submit">Créer mon compte</button>
  </div>
</form>"#,
        token = escape(&token),
        csrf = escape(&csrf)
    );
    let mut response = page_public("Invitation", &body).into_response();
    if fresh {
        response = attach_csrf(&app, response, &csrf);
    }
    response
}

pub async fn join_submit(
    State(app): State<App>,
    headers: HeaderMap,
    Form(form): Form<JoinForm>,
) -> Response {
    if !csrf_ok(&headers, &form.csrf) {
        return bad_request("Votre page a expiré : rouvrez le lien d'invitation et recommencez.");
    }
    let account = form.account.trim().to_lowercase();
    if !valid_account(&account) {
        return bad_request("Identifiant invalide.");
    }
    if form.password.len() < 10 || form.password != form.confirm {
        return bad_request("Mot de passe trop court ou différent de la confirmation.");
    }
    // Un lien se devine mal, mais il ne doit pas non plus se réessayer sans fin.
    let attempt = invite_attempt_key(form.token.trim());
    if too_many_attempts(&app, &attempt) {
        return too_many("Trop d'essais sur ce lien d'invitation. Réessayez dans une minute.");
    }
    let Some(hash) = hash_password(&form.password) else {
        return unavailable();
    };
    let refused = {
        let store = match app.store.lock() {
            Ok(store) => store,
            Err(_) => return unavailable(),
        };
        if !store.consume_invite(form.token.trim(), &account).unwrap_or(false) {
            Some(bad_request("Invitation inconnue, déjà utilisée ou expirée."))
        } else if store.create_account(&account, None).is_err() {
            Some(bad_request("Cet identifiant est déjà pris."))
        } else if store.set_password(&account, &hash).is_err() {
            return unavailable();
        } else {
            None
        }
    };
    match refused {
        Some(response) => {
            if response.status() == StatusCode::BAD_REQUEST {
                record_failure(&app, &attempt);
            }
            response
        }
        None => {
            clear_failures(&app, &attempt);
            Redirect::to("/").into_response()
        }
    }
}

pub async fn providers_page(State(app): State<App>, headers: HeaderMap) -> Response {
    let language = Language::negotiate(&headers);
    let Some(account) = current_account(&app, &headers) else {
        return Redirect::to("/").into_response();
    };
    if !is_owner(&app, &account) {
        return crate::ui::localized_forbidden(language, language.text(i18n::SETTINGS_PROVIDERS));
    }
    let providers = app
        .store
        .lock()
        .ok()
        .and_then(|store| store.list_providers().ok())
        .unwrap_or_default();
    let mut rows = String::new();
    for (id, name, base_url, model, state, error) in &providers {
        rows.push_str(&format!(
            r#"<tr><td>{name}</td><td>{model}</td><td>{base_url}</td><td class="prov-state">{state}</td><td class="prov-error">{error}</td>
<td>
<form method="post" action="/providers/test" class="prov-test" style="display:inline"><input type="hidden" name="id" value="{id}"><button type="submit">{provider_test}</button></form>
<form method="post" action="/providers/delete" style="display:inline"><input type="hidden" name="id" value="{id}"><button type="submit" class="danger small">{provider_delete}</button></form>
</td></tr>"#,
        provider_test = language.text(i18n::PROVIDER_TEST),
        provider_delete = language.text(i18n::PROVIDER_DELETE),
            name = escape(name),
            model = escape(model),
            base_url = escape(base_url),
            state = escape(match state.as_str() {
                "connecté" => language.text(i18n::PROVIDER_CONNECTED),
                "non vérifié" => language.text(i18n::PROVIDER_UNVERIFIED),
                "en erreur" => language.text(i18n::PROVIDER_ERROR),
                "inconnu" => language.text(i18n::PROVIDER_UNKNOWN),
                other => other,
            }),
            error = escape(match (language, error.as_deref()) {
                (_, None) => "—",
                (Language::French, Some(error)) => error,
                (Language::English, Some(_)) => language.text(i18n::PROVIDER_FAILED_CHECK),
            }),
            id = escape(id)
        ));
    }
    let json_label = |label| serde_json::Value::String(language.text(label).to_owned());
    let body = format!(
        r#"<h1>{provider_heading}</h1>
<p>{provider_help}</p>
<div class="card">
  <h2>{provider_configured}</h2>
  <div class="table-wrap" tabindex="0" role="region" aria-label="{provider_table}"><table border="1" cellpadding="6"><tr><th>{provider_name}</th><th>{provider_model}</th><th>{provider_address}</th><th>{provider_state}</th><th>{provider_last_error}</th><th>{provider_actions}</th></tr>{rows}</table></div>
  <p><button type="button" id="prov-open">{provider_add}</button></p>
</div>
<dialog id="prov-dialog">
  <form method="post" action="/providers/add" id="prov-form">
    <h2>{provider_add}</h2>
    <label for="name">{provider_name}</label><input type="text" id="name" name="name" required autocomplete="off" placeholder="{provider_name_example}">
    <label for="base_url">{provider_address_label}</label><input type="text" id="base_url" name="base_url" required autocomplete="off" spellcheck="false" placeholder="{provider_address_example}">
    <label for="kind">{provider_kind}</label>
    <select id="kind" name="kind"><option value="auto">{provider_kind_auto}</option><option value="openai">{provider_kind_openai} (OpenRouter, Ollama, LM Studio, vLLM…)</option><option value="anthropic">Anthropic</option></select>
    {secret_field}
    <label for="model">{provider_model}</label>
    <input type="text" id="model" name="model" list="prov-models" required autocomplete="off" spellcheck="false" placeholder="{provider_choose_model}">
    <datalist id="prov-models"></datalist>
    <p id="prov-status" class="muted" role="status" aria-live="polite">{provider_waiting}</p>
    <p><button type="submit">{provider_save}</button> <button type="button" class="secondary" id="prov-close">{provider_cancel}</button></p>
  </form>
</dialog>
<p><a href="/settings">{settings}</a></p>
<script>
(function () {{
  var dialog = document.getElementById("prov-dialog");
  var form = document.getElementById("prov-form");
  var status = document.getElementById("prov-status");
  var list = document.getElementById("prov-models");
  document.getElementById("prov-open").addEventListener("click", function () {{ dialog.showModal(); }});
  form.addEventListener("submit", function () {{ var b = form.querySelector('button[type="submit"]'); if (b) {{ b.disabled = true; b.textContent = {js_provider_saving}; }} }});
  document.getElementById("prov-close").addEventListener("click", function () {{ dialog.close(); }});
  function csrf(f) {{ var c = f.querySelector('input[name="csrf"]'); return c ? c.value : ""; }}
  var timer = null, seq = 0;
  function discover() {{
    var url = form.elements.base_url.value.trim(), key = form.elements.key.value.trim();
    var mine = ++seq;
    if (!url || !key) {{ list.textContent = ""; status.textContent = {js_provider_waiting}; return; }}
    status.textContent = {js_provider_loading};
    var body = new URLSearchParams({{ csrf: csrf(form), base_url: url, key: key, kind: form.elements.kind.value }});
    fetch("/providers/models", {{ method: "POST", body: body, credentials: "same-origin" }})
      .then(function (r) {{ if (!r.ok || r.redirected) {{ throw new Error("session"); }} return r.json(); }})
      .then(function (d) {{
        if (mine !== seq) {{ return; }}
        list.textContent = "";
        if (d.ok) {{
          d.models.forEach(function (m) {{ var o = document.createElement("option"); o.value = m; list.appendChild(o); }});
          status.textContent = {js_provider_models_prefix} + d.models.length + {js_provider_models_suffix};
        }} else {{
          status.textContent = d.error + {js_provider_enter_model};
        }}
      }})
      .catch(function (e) {{ if (mine === seq) {{ status.textContent = (e && e.message === "session" ? {js_provider_session_expired} : {js_provider_no_response}) + {js_provider_enter_model}; }} }});
  }}
  function later() {{ clearTimeout(timer); seq++; list.textContent = ""; timer = setTimeout(discover, 700); }}
  ["base_url", "key", "kind"].forEach(function (n) {{ form.elements[n].addEventListener("input", later); form.elements[n].addEventListener("change", later); }});
  document.querySelectorAll("form.prov-test").forEach(function (f) {{
    f.addEventListener("submit", function (e) {{
      e.preventDefault();
      var row = f.closest("tr"), state = row.querySelector(".prov-state"), err = row.querySelector(".prov-error");
      state.textContent = {js_provider_testing};
      var body = new URLSearchParams({{ csrf: csrf(f), id: f.elements.id.value }});
      fetch("/providers/test", {{ method: "POST", body: body, credentials: "same-origin", headers: {{ "X-Requested-With": "fetch" }} }})
        .then(function (r) {{ if (!r.ok || r.redirected) {{ throw new Error("session"); }} return r.json(); }})
        .then(function (d) {{
          if (d.ok) {{ state.textContent = "OK, " + d.count + {js_provider_model_count}; err.textContent = "—"; }}
          else {{ state.textContent = {js_provider_error}; err.textContent = d.error; }}
        }})
        .catch(function (e) {{ state.textContent = {js_provider_unknown}; err.textContent = e && e.message === "session" ? {js_provider_session_expired} : {js_provider_no_response}; }});
    }});
  }});
}})();
</script>"#,
        provider_heading = language.text(i18n::PROVIDER_HEADING),
        provider_help = language.text(i18n::PROVIDER_HELP),
        provider_configured = language.text(i18n::PROVIDER_CONFIGURED),
        provider_table = language.text(i18n::PROVIDER_TABLE),
        provider_address_label = language.text(i18n::PROVIDER_ADDRESS_LABEL),
        provider_address_example = language.text(i18n::PROVIDER_ADDRESS_EXAMPLE),
        provider_last_error = language.text(i18n::PROVIDER_LAST_ERROR),
        provider_actions = language.text(i18n::PROVIDER_ACTIONS),
        provider_add = language.text(i18n::PROVIDER_ADD),
        provider_name_example = language.text(i18n::PROVIDER_NAME_EXAMPLE),
        provider_kind = language.text(i18n::PROVIDER_KIND),
        provider_kind_auto = language.text(i18n::PROVIDER_KIND_AUTO),
        provider_kind_openai = language.text(i18n::PROVIDER_KIND_OPENAI),
        provider_choose_model = language.text(i18n::PROVIDER_CHOOSE_MODEL),
        provider_waiting = language.text(i18n::PROVIDER_WAITING),
        provider_address = language.text(i18n::PROVIDER_ADDRESS),
        provider_name = language.text(i18n::PROVIDER_NAME),
        provider_model = language.text(i18n::PROVIDER_MODEL),
        provider_state = language.text(i18n::PROVIDER_STATE),
        provider_save = language.text(i18n::PROVIDER_SAVE),
        provider_cancel = language.text(i18n::PROVIDER_CANCEL),
        js_provider_saving = json_label(i18n::PROVIDER_SAVING),
        js_provider_waiting = json_label(i18n::PROVIDER_WAITING),
        js_provider_loading = json_label(i18n::PROVIDER_LOADING),
        js_provider_models_prefix = json_label(i18n::PROVIDER_MODELS_PREFIX),
        js_provider_models_suffix = json_label(i18n::PROVIDER_MODELS_SUFFIX),
        js_provider_enter_model = json_label(i18n::PROVIDER_ENTER_MODEL),
        js_provider_session_expired = json_label(i18n::PROVIDER_SESSION_EXPIRED),
        js_provider_no_response = json_label(i18n::PROVIDER_NO_RESPONSE),
        js_provider_testing = json_label(i18n::PROVIDER_TESTING),
        js_provider_model_count = json_label(i18n::PROVIDER_MODEL_COUNT),
        js_provider_error = json_label(i18n::PROVIDER_ERROR),
        js_provider_unknown = json_label(i18n::PROVIDER_UNKNOWN),
        settings = language.text(i18n::SETTINGS_TITLE),
        rows = rows,
        secret_field = secret_field(language, "key", "key", language.text(i18n::API_KEY))
    );
    memory_page(language, language.text(i18n::SETTINGS_PROVIDERS), &body)
}

#[derive(Deserialize)]
pub struct ProviderForm {
    #[serde(default)]
    pub csrf: String,
    #[serde(default)]
    pub name: String,
    #[serde(default)]
    pub base_url: String,
    #[serde(default)]
    pub kind: String,
    #[serde(default)]
    pub key: String,
    #[serde(default)]
    pub model: String,
}

/// Explain why a provider could not be saved.
fn provider_problem(language: Language, status: StatusCode, message: &str) -> Response {
    let body = format!(
        "<h1>{}</h1><p>{}</p><p>{}</p><p><a href=\"/providers\">{}</a></p>",
        language.text(i18n::PROVIDER_NOT_SAVED),
        escape(message),
        language.text(i18n::PROVIDER_NOT_SAVED_HELP),
        language.text(i18n::PROVIDER_RETURN),
    );
    (
        status,
        memory_page(language, language.text(i18n::PROVIDER_ERROR_TITLE), &body),
    )
        .into_response()
}

/// Owner-only gate shared by the provider handlers: Err carries the response to return.
fn provider_owner(
    app: &App,
    headers: &HeaderMap,
    csrf: &str,
    language: Language,
) -> Result<(), Response> {
    if !csrf_ok(headers, csrf) {
        return Err(localized_expired(language, true));
    }
    let Some(account) = current_account(app, headers) else {
        return Err(Redirect::to("/").into_response());
    };
    if !is_owner(app, &account) {
        return Err(crate::ui::localized_forbidden(
            language,
            language.text(i18n::SETTINGS_PROVIDERS),
        ));
    }
    Ok(())
}

fn localized_provider_address_error(language: Language, message: String) -> String {
    match language {
        Language::French => message,
        Language::English => language.text(i18n::PROVIDER_INVALID_ADDRESS).to_owned(),
    }
}

/// Read the model list with the key sent by the form (it is never sent back).
async fn read_models(
    form: &ProviderForm,
    language: Language,
) -> Result<(String, Vec<String>), (bool, String)> {
    let key = form.key.trim().to_string();
    if key.is_empty() || key.chars().any(char::is_control) {
        return Err((true, language.text(i18n::PROVIDER_KEY_INVALID).into()));
    }
    let api = crate::providers::Api::choose(form.kind.trim(), &form.base_url);
    let base_url = crate::providers::normalize_base(api, &form.base_url)
        .map_err(|message| (true, localized_provider_address_error(language, message)))?;
    let listing = base_url.clone();
    match tokio::task::spawn_blocking(move || crate::providers::list_models(api, &listing, &key)).await {
        Ok(Ok(models)) => Ok((base_url, models)),
        Ok(Err(crate::providers::ListError::Refused(code))) => {
            eprintln!("arcula: fournisseur: clé refusée (HTTP {code})");
            Err((
                true,
                language.format(i18n::PROVIDER_KEY_REJECTED, &[("code", &code.to_string())]),
            ))
        }
        Ok(Err(other)) => {
            let text = other.message();
            eprintln!("arcula: fournisseur: liste des modèles indisponible : {text}");
            Err((
                false,
                match language {
                    Language::French => {
                        format!("La liste des modèles n'a pas pu être lue ({text}).")
                    }
                    Language::English => language.text(i18n::PROVIDER_MODELS_FAILED).to_owned(),
                },
            ))
        }
        Err(_) => Err((
            false,
            language.text(i18n::PROVIDER_CHECK_INTERRUPTED).into(),
        )),
    }
}

/// Live discovery for the form: JSON `{ok, models}` or `{ok:false, error}`. Stores nothing.
pub async fn providers_models(
    State(app): State<App>,
    headers: HeaderMap,
    Form(form): Form<ProviderForm>,
) -> Response {
    let language = Language::negotiate(&headers);
    if let Err(response) = provider_owner(&app, &headers, &form.csrf, language) {
        return response;
    }
    match read_models(&form, language).await {
        Ok((_, models)) => axum::Json(json!({ "ok": true, "models": models })).into_response(),
        Err((_, error)) => axum::Json(json!({ "ok": false, "error": error })).into_response(),
    }
}

/// Save a provider. The model list is read once more to set the state: "connecté", or
/// "non vérifié" when the list cannot be read (free entry stays possible).
pub async fn providers_add(
    State(app): State<App>,
    headers: HeaderMap,
    Form(form): Form<ProviderForm>,
) -> Response {
    let language = Language::negotiate(&headers);
    if let Err(response) = provider_owner(&app, &headers, &form.csrf, language) {
        return response;
    }
    let name = form.name.trim().to_string();
    let model = form.model.trim().to_string();
    if name.is_empty()
        || name.chars().any(char::is_control)
        || model.is_empty()
        || model.chars().any(char::is_control)
    {
        return provider_problem(
            language,
            StatusCode::BAD_REQUEST,
            language.text(i18n::PROVIDER_FIELDS_REQUIRED),
        );
    }
    let api = crate::providers::Api::choose(form.kind.trim(), &form.base_url);
    let (base_url, verified) = match read_models(&form, language).await {
        Ok((base_url, _)) => (base_url, true),
        Err((true, message)) => {
            return provider_problem(language, StatusCode::BAD_REQUEST, &message)
        }
        Err(_) => match crate::providers::normalize_base(api, &form.base_url) {
            Ok(base_url) => (base_url, false),
            Err(message) => {
                return provider_problem(
                    language,
                    StatusCode::BAD_REQUEST,
                    &localized_provider_address_error(language, message),
                )
            }
        },
    };
    let dir = crate::providers::base_dir(&app.db_path);
    let cipher = match crate::providers::encrypt_checked(&dir, form.key.trim()) {
        Ok(cipher) => cipher,
        Err(cause) => {
            eprintln!("arcula: fournisseur {name}: clé non chiffrée : {cause}");
            return provider_problem(
                language,
                StatusCode::SERVICE_UNAVAILABLE,
                language.text(i18n::PROVIDER_ENCRYPTION_ERROR),
            );
        }
    };
    let state = if verified { "connecté" } else { "non vérifié" };
    let outcome = match app.store.lock() {
        Ok(store) => match store.add_provider(&name, &base_url, &model, &cipher) {
            Ok(id) => {
                let _ = store.set_provider_state(&id, state, None);
                Ok(())
            }
            Err(error) => Err(format!("écriture du fournisseur : {error}")),
        },
        Err(_) => Err("verrou du magasin indisponible".to_string()),
    };
    match outcome {
        Ok(()) => Redirect::to("/providers").into_response(),
        Err(cause) => {
            eprintln!("arcula: fournisseur {name}: enregistrement impossible : {cause}");
            provider_problem(
                language,
                StatusCode::SERVICE_UNAVAILABLE,
                language.text(i18n::PROVIDER_STORAGE_ERROR),
            )
        }
    }
}

#[derive(Deserialize)]
pub struct ProviderIdForm {
    #[serde(default)]
    pub csrf: String,
    #[serde(default)]
    pub id: String,
}

pub async fn providers_test(
    State(app): State<App>,
    headers: HeaderMap,
    Form(form): Form<ProviderIdForm>,
) -> Response {
    let language = Language::negotiate(&headers);
    if let Err(response) = provider_owner(&app, &headers, &form.csrf, language) {
        return response;
    }
    let cipher = app
        .store
        .lock()
        .ok()
        .and_then(|store| store.provider_cipher(&form.id).ok().flatten());
    let Some((cipher, base_url)) = cipher else {
        return localized_bad_request(language, i18n::PROVIDER_NOT_FOUND, true);
    };
    let Some(secret) = crate::providers::decrypt(&crate::providers::base_dir(&app.db_path), &cipher) else {
        return localized_unavailable(language);
    };
    let outcome = tokio::task::spawn_blocking(move || crate::providers::test(&base_url, &secret))
        .await
        .unwrap_or_else(|_| Err("vérification interrompue".to_string()));
    if let Ok(mut store) = app.store.lock() {
        match &outcome {
            Ok(_) => {
                let _ = store.set_provider_state(&form.id, "connecté", None);
            }
            Err(error) => {
                let _ = store.set_provider_state(&form.id, "en erreur", Some(error));
            }
        }
    }
    if headers.get("x-requested-with").is_some_and(|v| v == "fetch") {
        return axum::Json(match outcome {
            Ok(count) => json!({ "ok": true, "count": count }),
            Err(error) => json!({ "ok": false, "error": match language {
                Language::French => error,
                Language::English => language.text(i18n::PROVIDER_FAILED_CHECK).to_owned(),
            } }),
        })
        .into_response();
    }
    Redirect::to("/providers").into_response()
}

pub async fn providers_delete(
    State(app): State<App>,
    headers: HeaderMap,
    Form(form): Form<ProviderIdForm>,
) -> Response {
    let language = Language::negotiate(&headers);
    if let Err(response) = provider_owner(&app, &headers, &form.csrf, language) {
        return response;
    }
    if let Ok(mut store) = app.store.lock() {
        let _ = store.delete_provider(&form.id);
    }
    Redirect::to("/providers").into_response()
}

pub async fn janitor_page(State(app): State<App>, headers: HeaderMap) -> Response {
    let Some(account) = current_account(&app, &headers) else {
        return Redirect::to("/").into_response();
    };
    if !is_owner(&app, &account) {
        return crate::ui::forbidden("Ménage");
    }
    let summary = {
        let store = app.store.read();
        let last_run = store
            .setting("janitor_last_run").ok().flatten()
            .and_then(|value| value.parse::<i64>().ok());
        json!({ "dernier_passage": last_run })
    };
    let proposals = app
        .store
        .lock()
        .ok()
        .and_then(|store| store.list_proposals(&account).ok())
        .unwrap_or_default();
    let mut pending = String::new();
    for (id, kind, space, note_id, payload, status) in &proposals {
        if status != "propose" {
            continue;
        }
        let label = match kind.as_str() {
            "link" => format!(
                "Relier à « {} » (tag {})",
                payload.get("target_title").and_then(|v| v.as_str()).unwrap_or(""),
                payload.get("tag").and_then(|v| v.as_str()).unwrap_or("")
            ),
            "tag" => format!(
                "Ajouter le tag « {} »",
                payload.get("tag").and_then(|v| v.as_str()).unwrap_or("")
            ),
            "retract" => "Retirer cette note (doublon ou vide)".to_string(),
            _ => kind.clone(),
        };
        pending.push_str(&format!(
            r#"<li><strong>{space}</strong> · {label}
<form method="post" action="/janitor/decide" style="display:inline"><input type="hidden" name="id" value="{id}"><input type="hidden" name="decision" value="accept"><button type="submit">Accepter</button></form>
<form method="post" action="/janitor/decide" style="display:inline"><input type="hidden" name="id" value="{id}"><input type="hidden" name="decision" value="refuse"><button type="submit">Refuser</button></form>
</li>"#,
            space = escape(space),
            label = escape(&label),
            id = escape(id)
        ));
    }
    let enabled = app
        .store
        .lock()
        .ok()
        .and_then(|store| store.setting("janitor_enabled").ok().flatten())
        .as_deref()
        == Some("1");
    let minutes = app
        .store
        .lock()
        .ok()
        .and_then(|store| store.setting("janitor_inactivity_minutes").ok().flatten())
        .unwrap_or_else(|| "30".to_string());
    let body = format!(
        r#"<h1>Ménage</h1>
<p>Quand la mémoire est inactive, un modèle choisi relit les notes pour les relier, les taguer et repérer les doublons. Tout est proposé, rien n'est appliqué sans validation.</p>
<div class="card">
  <h2>Dernier passage</h2>
  <pre>{summary}</pre>
  <form method="post" action="/janitor/run"><button type="submit">Lancer maintenant</button></form>
</div>
<div class="card">
  <h2>Réglages</h2>
  <form method="post" action="/janitor/settings">
    <p><label><input type="checkbox" name="enabled" value="yes" {checked}> Lancer automatiquement après une inactivité.</label></p>
    <label for="minutes">Inactivité en minutes</label>
    <input type="number" id="minutes" name="minutes" min="5" max="1440" value="{minutes}">
    <button type="submit">Enregistrer</button>
  </form>
</div>
<div class="card">
  <h2>À valider</h2>
  <ul>{pending}</ul>
</div>
<p><a href="/providers">Fournisseurs</a> · <a href="/settings">Paramètres</a></p>"#,
        summary = escape(&serde_json::to_string_pretty(&summary).unwrap_or_default()),
        checked = if enabled { "checked" } else { "" },
        minutes = escape(&minutes),
        pending = if pending.is_empty() {
            "<li class=\"muted\">Rien à valider.</li>".to_string()
        } else {
            pending
        }
    );
    page("Ménage", &body).into_response()
}

#[derive(Deserialize)]
pub struct DecideForm {
    #[serde(default)]
    pub csrf: String,
    #[serde(default)]
    pub id: String,
    #[serde(default)]
    pub decision: String,
}

#[derive(Deserialize)]
pub struct JanitorSettingsForm {
    #[serde(default)]
    pub csrf: String,
    #[serde(default)]
    pub enabled: Option<String>,
    #[serde(default)]
    pub minutes: Option<i64>,
}

pub async fn janitor_settings(
    State(app): State<App>,
    headers: HeaderMap,
    Form(form): Form<JanitorSettingsForm>,
) -> Response {
    if !csrf_ok(&headers, &form.csrf) {
        return (StatusCode::FORBIDDEN, page("Sécurité", "<h1>Session expirée</h1><p>Votre session est ancienne. <a href=\"/\">Reconnectez-vous</a>, puis réessayez.</p>"))
            .into_response();
    }
    let Some(account) = current_account(&app, &headers) else {
        return Redirect::to("/").into_response();
    };
    if !is_owner(&app, &account) {
        return StatusCode::FORBIDDEN.into_response();
    }
    if let Ok(mut store) = app.store.lock() {
        let _ = store.set_setting(
            "janitor_enabled",
            if form.enabled.as_deref() == Some("yes") { "1" } else { "0" },
        );
        let minutes = form.minutes.unwrap_or(30).clamp(5, 1440);
        let _ = store.set_setting("janitor_inactivity_minutes", &minutes.to_string());
    }
    Redirect::to("/janitor").into_response()
}

pub async fn janitor_decide(
    State(app): State<App>,
    headers: HeaderMap,
    Form(form): Form<DecideForm>,
) -> Response {
    if !csrf_ok(&headers, &form.csrf) {
        return (StatusCode::FORBIDDEN, page("Sécurité", "<h1>Session expirée</h1><p>Votre session est ancienne. <a href=\"/\">Reconnectez-vous</a>, puis réessayez.</p>"))
            .into_response();
    }
    let Some(account) = current_account(&app, &headers) else {
        return Redirect::to("/").into_response();
    };
    if !is_owner(&app, &account) {
        return StatusCode::FORBIDDEN.into_response();
    }
    let auth = arcula_core::KeyAuth::local(&account);
    let _ = crate::janitor::decide(&app, &auth, &form.id, form.decision == "accept");
    Redirect::to("/janitor").into_response()
}

pub async fn janitor_run_web(
    State(app): State<App>,
    headers: HeaderMap,
    Form(form): Form<CsrfOnly>,
) -> Response {
    if !csrf_ok(&headers, &form.csrf) {
        return (StatusCode::FORBIDDEN, page("Sécurité", "<h1>Session expirée</h1><p>Votre session est ancienne. <a href=\"/\">Reconnectez-vous</a>, puis réessayez.</p>"))
            .into_response();
    }
    let Some(account) = current_account(&app, &headers) else {
        return Redirect::to("/").into_response();
    };
    if !is_owner(&app, &account) {
        return StatusCode::FORBIDDEN.into_response();
    }
    let auth = arcula_core::KeyAuth::local(&account);
    let report = crate::janitor::propose(&app, &auth).unwrap_or_else(|_| json!({}));
    if let Ok(mut store) = app.store.lock() {
        let _ = store.set_setting("janitor_last_run", &arcula_core::now().to_string());
    }
    let _ = report;
    Redirect::to("/janitor").into_response()
}

pub async fn storage_page(State(app): State<App>, headers: HeaderMap) -> Response {
    let Some(account) = current_account(&app, &headers) else {
        return Redirect::to("/").into_response();
    };
    if !is_owner(&app, &account) {
        return crate::ui::forbidden("Stockage");
    }
    let Some(storage) = ensure_storage(&app) else {
        return Redirect::to("/setup").into_response();
    };
    let account_db = app.accounts_dir.join(&account).join("arcula.db");
    let db_size = std::fs::metadata(&app.db_path).map(|m| m.len()).unwrap_or(0);
    let wal_size = std::fs::metadata(app.db_path.with_extension("db-wal")).map(|m| m.len()).unwrap_or(0);
    let free = fs2::available_space(if app.db_path.as_os_str().is_empty() { "." } else { app.db_path.to_str().unwrap_or(".") }).unwrap_or(0);
    let text_bytes = app
        .store
        .lock()
        .ok()
        .and_then(|store| store.state().ok())
        .map(|state| crate::stats::compute(&state, &account, None).text_bytes)
        .unwrap_or(0);
    // The encrypted memory is the account database; the auth database can
    // stay plain. Fall back to the single database when no account dir exists.
    let encrypted = Store::is_encrypted(if account_db.exists() {
        &account_db
    } else {
        &app.db_path
    });
    let tpm_state = tpm::status(app.tpm.as_ref(), &app.tpm_paths);
    let cipher_card = if encrypted {
        r#"<div class="bento-card chosen">
    <strong>SQLCipher</strong>
    <p>Actif. Base chiffrée dans le dossier de l'application.</p>
    <p class="muted">État : chiffré.</p>
    <p><a href="/storage/recovery">Clé de récupération</a></p>
  </div>
  <div class="card">
    <h2>Repasser en base en clair</h2>
    <p class="warn"><strong>La base sera écrite en clair sur le disque.</strong> Le déverrouillage automatique par TPM sera désactivé, la clé de récupération ne servira plus, et toute personne ayant accès au disque pourra lire la mémoire. Une copie chiffrée de la base est conservée à côté.</p>
    <form method="post" action="/storage/convert">
      <label for="convert-secret">Phrase de passe ou clé de récupération</label>
      <input type="password" id="convert-secret" name="secret" required autocomplete="current-password">
      <p><label><input type="checkbox" name="confirm" value="yes" required> Je comprends que la base sera en clair sur le disque.</label></p>
      <button type="submit">Convertir en base en clair</button>
    </form>
  </div>"#
            .to_string()
    } else {
        r#"<div class="bento-card disabled"><strong>SQLCipher</strong><p class="muted">Disponible à la mise en place d'une nouvelle mémoire.</p></div>"#
            .to_string()
    };
    let sqlite_card = if encrypted {
        r#"<div class="bento-card">
    <strong>SQLite</strong>
    <p>Base en clair, remplacée par SQLCipher.</p>
    <p class="muted">État : inactif.</p>
  </div>"#
            .to_string()
    } else {
        r#"<div class="bento-card chosen">
    <strong>SQLite</strong>
    <p>Actif. Base en clair dans le dossier de l'application.</p>
    <p class="muted">État : à jour.</p>
  </div>"#
            .to_string()
    };
    let settings = |key: &str| {
        app.store
            .lock()
            .ok()
            .and_then(|store| store.setting(key).ok().flatten())
    };
    let markdown_active = settings("markdown_active").as_deref() == Some("1");
    let markdown_dir = settings("markdown_dir").unwrap_or_default();
    let markdown_report: Option<crate::markdown::Report> = settings("markdown_last_report")
        .and_then(|text| serde_json::from_str(&text).ok());
    let (markdown_card, markdown_panel) = if markdown_active {
        (
            format!(
                r#"<div class="bento-card chosen"><strong>Dossier Markdown</strong><p>Actif : <code>{}</code></p><p class="muted">Chaque note est une copie .md ; le journal reste la source.</p></div>"#,
                escape(&markdown_dir)
            ),
            format!(
                r#"<div class="card">
  <h2>Dossier Markdown actif</h2>
  <p>Dossier : <code>{dir}</code></p>
  {report}
  <p class="warn"><strong>Stockages multiples :</strong> le journal est l'unique source. Chaque stockage reçoit une copie ; une modification faite à la main dans le dossier revient comme un événement, et la dernière écriture gagne. N'activez pas deux dossiers synchronisés à la fois sur la même mémoire.</p>
  <form method="post" action="/storage/markdown" style="display:inline">
    <input type="hidden" name="action" value="sync">
    <button type="submit">Synchroniser maintenant</button>
  </form>
  <form method="post" action="/storage/markdown" style="display:inline">
    <input type="hidden" name="action" value="disable">
    <button type="submit">Désactiver</button>
  </form>
</div>"#,
                dir = escape(&markdown_dir),
                report = markdown_report
                    .map(|report| {
                        let error = report
                            .error
                            .as_deref()
                            .map(|error| format!("<p class=\"warn\">{}</p>", escape(error)))
                            .unwrap_or_default();
                        format!(
                            "<p class=\"muted\">Dernière synchronisation : {}, {}, {}, {}, {}.</p>{}",
                            plural(report.files, "élément", "éléments"),
                            plural(report.written, "fichier écrit", "fichiers écrits"),
                            plural(report.updated, "mise à jour", "mises à jour"),
                            plural(report.created, "création", "créations"),
                            plural(report.skipped, "fichier ignoré", "fichiers ignorés"),
                            error
                        )
                    })
                    .unwrap_or_else(|| "<p class=\"muted\">Pas encore synchronisé.</p>".to_string())
            ),
        )
    } else {
        (
            r#"<div class="bento-card disabled"><strong>Dossier Markdown</strong><p class="muted">Inactif. Activez un dossier ci-dessous.</p></div>"#.to_string(),
            r#"<div class="card">
  <h2>Dossier Markdown</h2>
  <p>Un dossier sur ce serveur (y compris un dossier OneDrive, Google Drive ou Syncthing synchronisé) reçoit une copie .md de chaque note. Le journal reste l'unique source ; une modification à la main revient comme un événement. Les fichiers ne sont jamais supprimés par Scribe.</p>
  <form method="post" action="/storage/markdown">
    <label for="markdown-path">Chemin du dossier sur le serveur</label>
    <input type="text" id="markdown-path" name="path" placeholder="/home/alice/Scribe" required>
    <p class="warn">Le dossier doit déjà exister. En cas de stockages multiples, n'activez qu'un seul dossier synchronisé par mémoire.</p>
    <button type="submit">Activer ce dossier</button>
  </form>
</div>"#.to_string()
        )
    };
    let body = format!(
        r#"<h1>Stockage</h1>
<div class="card">
  <h2>SQLite</h2>
  <p>Base : {db} · journal en cours d'écriture : {wal} · texte stocké : {text} · espace libre sur le disque : {free}</p>
</div>
<div class="bento">
  {sqlite}
  {cipher}
  {markdown}
  <div class="bento-card disabled"><strong>Google Docs</strong><p class="soon">Bientôt</p></div>
</div>
{tpm}
{markdown_panel}
<p>Stockage retenu : <strong>{storage}</strong></p>
<p><a href="/import">Importer un export</a></p>"#,
        db = human(db_size),
        wal = human(wal_size),
        text = human(text_bytes as u64),
        free = human(free),
        sqlite = sqlite_card,
        cipher = cipher_card,
        markdown = markdown_card,
        markdown_panel = markdown_panel,
        tpm = tpm_card(encrypted, &tpm_state),
    );
    page("Stockage", &body).into_response()
}

/// The "Mon compte > Stockage" card for the TPM option. Shows the current
/// state and the switch in both directions.
fn tpm_card(encrypted: bool, status: &tpm::Status) -> String {
    if !encrypted {
        return r#"<div class="card">
  <h2>Déverrouillage automatique (TPM)</h2>
  <p class="muted">Disponible avec le stockage chiffré SQLCipher. Une base en clair n'a rien à protéger par la puce.</p>
</div>"#
            .to_string();
    }
    let error = match &status.last_error {
        Some(error) => format!(
            r#"<p class="warn">Dernière erreur de descellement : {}</p>"#,
            escape(error)
        ),
        None => String::new(),
    };
    if !status.available {
        let reason = escape(
            status
                .reason
                .as_deref()
                .unwrap_or("Aucune puce TPM 2.0 utilisable."),
        );
        return format!(
            r#"<div class="card">
  <h2>Déverrouillage automatique (TPM)</h2>
  <p class="warn">Option indisponible : {reason}</p>
  <p class="muted">La base reste verrouillée après chaque redémarrage et s'ouvre avec la phrase de passe (<code>scribe unlock</code>).</p>
  {error}
</div>"#
        );
    }
    if status.enrolled {
        format!(
            r#"<div class="card">
  <h2>Déverrouillage automatique (TPM)</h2>
  <p><strong>Se déverrouille seule au démarrage.</strong></p>
  <p class="muted">La phrase de passe est scellée par la puce TPM. Elle reste aussi valable à la main si le TPM disparaît.</p>
  <form method="post" action="/storage/tpm">
    <input type="hidden" name="action" value="disable">
    <button type="submit">Désactiver</button>
  </form>
  {error}
</div>"#
        )
    } else {
        format!(
            r#"<div class="card">
  <h2>Déverrouillage automatique (TPM)</h2>
  <p><strong>Verrouillée après chaque redémarrage.</strong></p>
  <p class="muted">Activez cette option pour sceller la phrase de passe dans la puce TPM. La phrase de passe reste nécessaire après un changement de carte mère.</p>
  <form method="post" action="/storage/tpm">
    <input type="hidden" name="action" value="enable">
    <label for="tpm-passphrase">Phrase de passe de la base</label>
    <input type="password" id="tpm-passphrase" name="passphrase" required autocomplete="current-password">
    <button type="submit">Activer</button>
  </form>
  {error}
</div>"#
        )
    }
}

#[derive(Deserialize)]
pub struct TpmForm {
    #[serde(default)]
    pub csrf: String,
    pub action: String,
    #[serde(default)]
    pub passphrase: String,
}

/// Enable or disable the TPM option from the storage page. The passphrase is
/// sent in the request body, never in the URL, and is not logged.
pub async fn storage_tpm(
    State(app): State<App>,
    headers: HeaderMap,
    Form(form): Form<TpmForm>,
) -> Response {
    let language = Language::negotiate(&headers);
    if !csrf_ok(&headers, &form.csrf) {
        return (StatusCode::FORBIDDEN, expired_session_page(language)).into_response();
    }

    let Some(account) = current_account(&app, &headers) else {
        return Redirect::to("/").into_response();
    };
    let is_owner = is_owner(&app, &account);
    if !is_owner {
        return crate::ui::forbidden("Stockage");
    }
    let account_db = app.accounts_dir.join(&account).join("arcula.db");
    let encrypted = Store::is_encrypted(if account_db.exists() {
        &account_db
    } else {
        &app.db_path
    });
    match form.action.as_str() {
        "enable" => {
            if !encrypted {
                return bad_request("Activez d'abord le stockage chiffré SQLCipher.");
            }
            if !app.tpm.available() {
                return bad_request(&format!(
                    "Option indisponible : {}",
                    app.tpm.unavailable_reason()
                ));
            }
            let target = if account_db.exists() {
                &account_db
            } else {
                &app.db_path
            };
            if Store::open_with_key(target, &form.passphrase).is_err() {
                return bad_request("Phrase de passe incorrecte ou base illisible.");
            }
            if let Err(error) = tpm::enroll(app.tpm.as_ref(), &app.tpm_paths, &form.passphrase) {
                return bad_request(&format!("Activation impossible : {error}"));
            }
            Redirect::to("/storage").into_response()
        }
        "disable" => {
            if let Err(error) = tpm::disable(&app.tpm_paths) {
                return bad_request(&format!("Désactivation impossible : {error}"));
            }
            Redirect::to("/storage").into_response()
        }
        _ => bad_request("Action inconnue."),
    }
}

#[derive(Deserialize)]
pub struct MarkdownForm {
    #[serde(default)]
    pub csrf: String,
    #[serde(default)]
    pub action: String,
    #[serde(default)]
    pub path: String,
}

pub async fn storage_markdown(
    State(app): State<App>,
    headers: HeaderMap,
    Form(form): Form<MarkdownForm>,
) -> Response {
    let language = Language::negotiate(&headers);
    if !csrf_ok(&headers, &form.csrf) {
        return (StatusCode::FORBIDDEN, expired_session_page(language)).into_response();
    }
    let Some(account) = current_account(&app, &headers) else {
        return Redirect::to("/").into_response();
    };
    if !is_owner(&app, &account) {
        return StatusCode::FORBIDDEN.into_response();
    }
    match form.action.as_str() {
        "enable" | "sync" => {
            let root = if form.action == "enable" {
                form.path.trim().to_string()
            } else {
                app.store
                    .lock()
                    .ok()
                    .and_then(|store| store.setting("markdown_dir").ok().flatten())
                    .unwrap_or_default()
            };
            if root.is_empty() {
                return bad_request("Indiquez le chemin du dossier.");
            }
            let path = std::path::PathBuf::from(&root);
            if !path.is_dir() {
                return bad_request("Ce dossier n'existe pas sur le serveur.");
            }
            if form.action == "enable" {
                if let Ok(mut store) = app.store.lock() {
                    let _ = store.set_setting("markdown_dir", &root);
                    let _ = store.set_setting("markdown_active", "1");
                }
            }
            let report = crate::markdown::sync(&app, &account, &path);
            if let Ok(mut store) = app.store.lock() {
                let _ = store.set_setting("markdown_last_sync", &report.at.to_string());
                if let Ok(text) = serde_json::to_string(&report) {
                    let _ = store.set_setting("markdown_last_report", &text);
                }
            }
            if let Some(error) = report.error {
                return bad_request(&error);
            }
            Redirect::to("/storage").into_response()
        }
        "disable" => {
            if let Ok(mut store) = app.store.lock() {
                let _ = store.set_setting("markdown_active", "0");
            }
            Redirect::to("/storage").into_response()
        }
        _ => bad_request("Action inconnue."),
    }
}

pub async fn settings_page(State(app): State<App>, headers: HeaderMap) -> Response {
    let language = Language::negotiate(&headers);
    let Some(account) = current_account(&app, &headers) else {
        return Redirect::to("/").into_response();
    };
    if !is_owner(&app, &account) {
        return crate::ui::localized_forbidden(language, language.text(i18n::SETTINGS_TITLE));
    }
    let address = external_base(&app, &headers);
    let version = env!("CARGO_PKG_VERSION");
    let window = app
        .store
        .lock()
        .ok()
        .and_then(|store| store.onboarding_window_open().ok())
        .unwrap_or(false);
    let window_line = if window {
        language.text(i18n::SETTINGS_WINDOW_OPEN)
    } else {
        language.text(i18n::SETTINGS_WINDOW_CLOSED)
    };
    let body = format!(
        r#"<h1>{heading}</h1>

<div class="card">
  <h2>{access}</h2>
  <p>{public_address} <code>{address}</code></p>
  <p>Adresse MCP, à donner à un assistant :</p><pre data-copy>{address}/mcp</pre>
  <p>{local_access} <code>http://127.0.0.1:8791</code> {local_help}</p>
</div>

<div class="card">
  <h2>{window_title}</h2>
  <p>{window_line} {window_help}</p>
  <form method="post" action="/settings/window"><button type="submit">{open_window}</button></form>
</div>

<div class="card">
  <h2>{storage_title}</h2>
  <p><a href="/storage">{storage}</a> · <a href="/providers">{providers}</a> · <a href="/janitor">{janitor}</a> · <a href="/users">{users}</a></p>
</div>

<div class="card">
  <h2>Service</h2>
  <p>{service_help}</p>
  <pre>sudo systemctl enable --now arcula
sudo systemctl disable --now arcula</pre>
</div>

<div class="card">
  <h2>Version</h2>
  <p>Loculus Scribe {version}</p>
</div>"#,
        heading = language.text(i18n::SETTINGS_HEADING),
        access = language.text(i18n::SETTINGS_ACCESS),
        public_address = language.text(i18n::SETTINGS_PUBLIC_ADDRESS),
        local_access = language.text(i18n::SETTINGS_LOCAL_ACCESS),
        local_help = language.text(i18n::SETTINGS_LOCAL_HELP),
        window_title = language.text(i18n::SETTINGS_WINDOW_TITLE),
        window_help = language.text(i18n::SETTINGS_WINDOW_HELP),
        open_window = language.text(i18n::SETTINGS_OPEN_WINDOW),
        storage_title = language.text(i18n::SETTINGS_STORAGE_TITLE),
        storage = language.text(i18n::SETTINGS_STORAGE),
        providers = language.text(i18n::SETTINGS_PROVIDERS),
        janitor = language.text(i18n::SETTINGS_JANITOR),
        users = language.text(i18n::SETTINGS_USERS),
        service_help = language.text(i18n::SETTINGS_SERVICE_HELP),
        address = escape(&address),
        window_line = window_line,
        version = version
    );
    memory_page(language, language.text(i18n::SETTINGS_TITLE), &body)
}

#[derive(Deserialize)]
pub struct WindowForm {
    #[serde(default)]
    pub csrf: String,
}

pub async fn settings_window(
    State(app): State<App>,
    headers: HeaderMap,
    Form(form): Form<WindowForm>,
) -> Response {
    let language = Language::negotiate(&headers);
    if !csrf_ok(&headers, &form.csrf) {
        return localized_expired(language, true);
    }
    let Some(account) = current_account(&app, &headers) else {
        return Redirect::to("/").into_response();
    };
    if !is_owner(&app, &account) {
        return StatusCode::FORBIDDEN.into_response();
    }
    if let Ok(mut store) = app.store.lock() {
        let _ = store.open_onboarding_window(15);
    }
    Redirect::to("/settings").into_response()
}

fn human(bytes: u64) -> String {
    const UNITS: [&str; 4] = ["o", "Ko", "Mo", "Go"];
    let mut value = bytes as f64;
    let mut unit = 0;
    while value >= 1024.0 && unit < UNITS.len() - 1 {
        value /= 1024.0;
        unit += 1;
    }
    format!("{value:.1} {}", UNITS[unit])
}

const RESERVED_ACCOUNTS: [&str; 18] = [
    "admin", "root", "system", "arcula", "loculus", "api", "www", "mcp", "accounts", "config",
    "null", "none", "owner", "support", "public", "static", "default", "anonymous",
];

/// Nom de compte accepte : minuscules, chiffres, point, tiret, tiret bas ; 2 a 41 caracteres ;
/// commence et finit par une lettre ou un chiffre ; pas de `..` ; pas de nom reserve.
pub(crate) fn valid_account(account: &str) -> bool {
    let len = account.chars().count();
    let edge = |c: char| c.is_ascii_lowercase() || c.is_ascii_digit();
    (2..=41).contains(&len)
        && account
            .chars()
            .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '.' || c == '-' || c == '_')
        && account.chars().next().is_some_and(edge)
        && account.chars().last().is_some_and(edge)
        && !account.contains("..")
        && !RESERVED_ACCOUNTS.contains(&account)
}

pub(crate) fn bad_request(message: &str) -> Response {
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

/// Trop d'essais en peu de temps : on le dit franchement, avec le délai à attendre.
pub(crate) fn too_many(message: &str) -> Response {
    (
        StatusCode::TOO_MANY_REQUESTS,
        [(
            header::RETRY_AFTER,
            header::HeaderValue::from_static("60"),
        )],
        page(
            "Trop d'essais",
            &format!(
                "<h1>Patientez un instant</h1><p>{}</p><p><a href=\"/\">Retour</a></p>",
                escape(message)
            ),
        ),
    )
        .into_response()
}

fn localized_bad_request(language: Language, message: i18n::Label, nav: bool) -> Response {
    let body = format!(
        "<h1>{}</h1><p>{}</p><p><a href=\"/\">{}</a></p>",
        language.text(i18n::ERROR_HEADING),
        escape(language.text(message)),
        language.text(i18n::ERROR_BACK),
    );
    (
        StatusCode::BAD_REQUEST,
        localized_page(language, language.text(i18n::ERROR_TITLE), &body, nav),
    )
        .into_response()
}

pub(crate) fn localized_expired(language: Language, nav: bool) -> Response {
    let body = format!(
        "<h1>{}</h1><p>{}</p>",
        language.text(i18n::SESSION_EXPIRED),
        language.text(if nav {
            i18n::SESSION_EXPIRED_SIGN_IN
        } else {
            i18n::SESSION_EXPIRED_HELP
        }),
    );
    (
        StatusCode::FORBIDDEN,
        localized_page(language, language.text(i18n::SECURITY), &body, nav),
    )
        .into_response()
}

/// A dashboard whose stored payload cannot be decoded fails on its own page,
/// never for the rest of the memory. The page keeps the application shell.
pub(crate) fn broken_dashboard(id: &str) -> Response {
    let body = format!(
        "<h1>Tableau de bord indisponible</h1><p>Le contenu enregistré pour « {} » ne peut pas être lu.</p><p class=\"muted\">Le reste de la mémoire et les autres tableaux de bord restent accessibles.</p><p><a href=\"/app/dashboards\">Retour aux tableaux de bord</a></p>",
        escape(id)
    );
    (StatusCode::INTERNAL_SERVER_ERROR, page("Tableau de bord indisponible", &body)).into_response()
}

/// The store could not be used: a French page in the site template (never raw JSON),
/// and a journal line that names the place of the failure.
#[track_caller]
pub(crate) fn unavailable() -> Response {
    localized_unavailable(Language::French)
}

#[track_caller]
fn localized_unavailable(language: Language) -> Response {
    let place = std::panic::Location::caller();
    eprintln!("arcula: stockage indisponible ({}:{})", place.file(), place.line());
    let title = language.text(i18n::SERVICE_UNAVAILABLE_TITLE);
    let body = format!(
        "<h1>{title}</h1><p>{}</p><p><a href=\"/\">{}</a></p>",
        language.text(i18n::SERVICE_UNAVAILABLE_HELP),
        language.text(i18n::BACK_HOME),
    );
    (
        StatusCode::SERVICE_UNAVAILABLE,
        localized_page(language, title, &body, false),
    )
        .into_response()
}

/// A key or token field: masked on screen without being a password field, so
/// password managers do not offer to save it. A button shows it on demand.
/// `-webkit-text-security` does the masking; where the browser lacks it, the script
/// falls back to a real password field (masked, and a manager may then react).
fn secret_field(language: Language, id: &str, name: &str, label: &str) -> String {
    format!(
        "<label for=\"{id}\">{label}</label>\n    <div class=\"secret-row\"><input type=\"text\" id=\"{id}\" name=\"{name}\" class=\"secret-field\" required \
autocomplete=\"off\" autocapitalize=\"off\" autocorrect=\"off\" spellcheck=\"false\" \
data-1p-ignore data-op-ignore data-lpignore=\"true\" data-bwignore=\"true\" data-form-type=\"other\">\
<button type=\"button\" class=\"secondary small\" data-secret-toggle=\"{id}\" aria-pressed=\"false\">{show}</button></div>",
        id = id,
        name = name,
        label = label,
        show = language.text(i18n::SHOW_SECRET)
    )
}

#[cfg(test)]
mod totp_tests {
    use super::totp_code;

    #[test]
    fn matches_the_rfc_vector() {
        // RFC 6238 test secret "12345678901234567890", T = 59, six digits.
        let secret = "GEZDGNBVGY3TQOJQGEZDGNBVGY3TQOJQ";
        assert_eq!(totp_code(secret, 59).as_deref(), Some("287082"));
        assert_eq!(totp_code(secret, 1111111109).as_deref(), Some("081804"));
    }
}

#[cfg(test)]
mod account_name_tests {
    use super::valid_account;

    #[test]
    fn account_names_are_hardened() {
        for good in ["alice", "membre-1a2b3c4d", "jean.dupont", "a1", "x_y"] {
            assert!(valid_account(good), "{good}");
        }
        for bad in ["", "a", ".hidden", "-x", "x-", "a..b", "..", ".", "admin", "root", "Arcula", "a/b", "a b", "é1", "mcp", "loculus"] {
            assert!(!valid_account(bad), "{bad}");
        }
    }
}

/// The logo and the icons, served from the binary (public: the login page uses them too).
pub async fn logo_svg() -> Response {
    asset("image/svg+xml", include_bytes!("../assets/arcula-logo.svg"))
}

pub async fn geist_font() -> Response {
    asset("font/woff2", include_bytes!("../assets/geist.woff2"))
}

pub async fn favicon_32() -> Response {
    asset("image/png", include_bytes!("../assets/arcula-logo-32.png"))
}

pub async fn apple_touch_icon() -> Response {
    asset("image/png", include_bytes!("../assets/arcula-logo-180.png"))
}

fn asset(kind: &'static str, bytes: &'static [u8]) -> Response {
    ([(header::CONTENT_TYPE, kind), (header::CACHE_CONTROL, "public, max-age=86400")], bytes).into_response()
}

#[cfg(test)]
mod grant_label_tests {
    use super::grant_scopes_label;
    use crate::i18n::Language;

    #[test]
    fn connected_app_rights_follow_the_page_language() {
        assert_eq!(grant_scopes_label("read write deposit", Language::French), "lire, écrire, déposer");
        assert_eq!(
            grant_scopes_label("read health:cible", Language::French),
            "lire, déposer des relevés de bien-être (espace cible)"
        );
        assert_eq!(grant_scopes_label("read read", Language::French), "lire");
        assert_eq!(grant_scopes_label("", Language::French), "—");
        let text = grant_scopes_label("read write deposit health:cible", Language::French);
        assert!(!text.contains("deposit") && !text.contains("health:"), "{text}");
        assert_eq!(
            grant_scopes_label("read write deposit", Language::English),
            "read, write, deposit"
        );
        assert_eq!(
            grant_scopes_label("health:cible", Language::English),
            "deposit health readings (space cible)"
        );
    }
}

#[cfg(test)]
mod display_title_tests {
    use super::display_title;

    #[test]
    fn a_title_cut_mid_word_ends_on_a_word_with_an_ellipsis() {
        let first = "Compte rendu de la réunion du lundi matin sur le planning et les congés (semaine 12, 14h)";
        let auto: String = first.chars().take(80).collect();
        let shown = display_title(&auto, &format!("{first}\nsuite"));
        assert!(shown.ends_with('…'), "{shown}");
        assert!(first.starts_with(shown.trim_end_matches('…')), "{shown}");
        assert!(shown.chars().count() <= 81);
        assert!(!shown.trim_end_matches('…').ends_with(['(', ',', ' ']), "{shown}");
    }

    #[test]
    fn a_whole_title_is_left_alone() {
        assert_eq!(display_title("Liste de courses", "Liste de courses\npain"), "Liste de courses");
        assert_eq!(display_title("Titre choisi", "Un autre texte"), "Titre choisi");
        assert_eq!(display_title("Déjà coupé…", "Déjà coupé avant"), "Déjà coupé…");
        assert_eq!(display_title("Bilan", "## Bilan :\nsuite"), "Bilan");
    }
}

#[cfg(test)]
mod body_without_title_tests {
    use super::body_without_title;

    #[test]
    fn a_first_line_equal_to_the_title_is_not_shown() {
        assert_eq!(body_without_title("Liste de courses", "Liste de courses\npain, lait"), "pain, lait");
        assert_eq!(body_without_title("Liste de courses", "\n# Liste de courses\n\n- pain"), "- pain");
        assert_eq!(body_without_title("Bilan", "## Bilan :\r\n\r\nTexte inventé."), "Texte inventé.");
        assert_eq!(body_without_title("Point du jour.", "Point du jour\nSuite."), "Suite.");
        assert_eq!(body_without_title("Seule ligne", "Seule ligne"), "");
    }

    #[test]
    fn a_cut_title_leaves_the_end_of_its_line() {
        let first = "Compte rendu de la réunion du lundi matin sur le planning et les congés (semaine 12, 14h)";
        let auto: String = first.chars().take(80).collect();
        let body = format!("{first}\n\nSuite inventée.");
        let shown = super::display_title(&auto, &body);
        let rest = body_without_title(&auto, &body);
        let tail = &first[shown.trim_end_matches('…').len()..];
        assert_eq!(rest, format!("…{}\n\nSuite inventée.", tail.trim_start()));
    }

    #[test]
    fn any_other_text_is_left_alone() {
        for (title, body) in [
            ("Idée", "Un texte qui ne commence pas par son titre."),
            ("Idée", "Idées en vrac\nsuite"),
            ("", "Texte sans titre"),
            ("Titre", ""),
            ("Titre", "#Titre collé\nsuite"),
        ] {
            assert_eq!(body_without_title(title, body), body, "{title:?} {body:?}");
        }
    }
}

#[cfg(test)]
mod feed_filter_tests {
    use super::*;

    #[test]
    fn generic_titles_are_recognised() {
        for title in ["Todo", "todo.", "To-do", "Notes", "2026-12-09", "15/12", "x"] {
            assert!(is_generic_title(title), "{title}");
        }
        for title in ["Todo du projet", "Cibles trimestrielles", "Bilan du 09/12", "Réunion du lundi"] {
            assert!(!is_generic_title(title), "{title}");
        }
    }

    #[test]
    fn first_open_item_skips_done_items_and_dates() {
        let body = "# Todo\n\n- [x] déjà fait\n- Retiré le 17/12 : ancien point\n- 2026-12-17 : rapprocher les 23 lignes du journal\n- suivante";
        assert_eq!(first_open_item("Todo", body), "rapprocher les 23 lignes du journal");
        assert_eq!(first_open_item("Todo", "# Todo\n\nRègle de lecture courte."), "Règle de lecture courte.");
        assert_eq!(first_open_item("Todo", "# Todo"), "");
        let long = format!("- {}", "mot ".repeat(40));
        assert!(first_open_item("Todo", &long).ends_with('…'));
    }

    #[test]
    fn feed_view_keeps_its_name_in_links() {
        // The feed opens on « Tout »; « Mes notes » is a choice that keeps its name.
        assert!(FeedView::parse(None) == FeedView::All);
        assert!(FeedView::parse(Some("tout")) == FeedView::All);
        assert_eq!(FeedView::parse(None).query(), "");
        assert_eq!(FeedView::parse(Some("mes-notes")).query(), "&vue=mes-notes");
        assert_eq!(FeedView::parse(Some("agents")).query(), "&vue=agents");
        assert_eq!(FeedView::parse(Some("n'importe quoi")).query(), "");
        assert!(FeedView::Mine.shows(FeedGroup::Mine) && !FeedView::Mine.shows(FeedGroup::Agents));
        assert!(FeedView::All.shows(FeedGroup::Work));
    }

    #[test]
    fn public_base_follows_the_request_host_among_several_addresses() {
        let list = "https://one.example.test, https://two.example.test/";
        assert_eq!(
            pick_public_base(list, Some("two.example.test")),
            Some("https://two.example.test".to_string())
        );
        assert_eq!(
            pick_public_base(list, Some("ONE.example.test:443")),
            Some("https://one.example.test".to_string())
        );
        // Unknown host, missing host: the first address.
        assert_eq!(
            pick_public_base(list, Some("other.example.test")),
            Some("https://one.example.test".to_string())
        );
        assert_eq!(pick_public_base(list, None), Some("https://one.example.test".to_string()));
        // A single address behaves as before; an empty list gives nothing.
        assert_eq!(
            pick_public_base("https://solo.example.test/", Some("x.test")),
            Some("https://solo.example.test".to_string())
        );
        assert_eq!(pick_public_base("  , ", Some("x.test")), None);
        assert_eq!(pick_public_base("", None), None);
    }
}

/// Page web Transcription : reglages voix du compte (moteur, langue,
/// vocabulaire, fils, conservation de l audio), un formulaire simple.
pub async fn voice_page(State(app): State<App>, headers: HeaderMap) -> Response {
    let Some(account) = current_account(&app, &headers) else {
        return Redirect::to("/").into_response();
    };
    let language = Language::negotiate(&headers);
    let settings = app
        .store
        .lock()
        .ok()
        .and_then(|store| store.voice_settings(&account).ok())
        .unwrap_or_default();
    let saved = headers
        .get(header::COOKIE)
        .and_then(|value| value.to_str().ok())
        .map(|cookies| {
            cookies
                .split(';')
                .any(|part| part.trim() == format!("{FLASH_COOKIE}=voice-saved"))
        })
        .unwrap_or(false);
    let saved_line = if saved {
        format!("<p>{}</p>", language.text(i18n::VOICE_SAVED))
    } else {
        String::new()
    };
    let engine_local = if settings.engine == "remote" { "" } else { " selected" };
    let engine_remote = if settings.engine == "remote" { " selected" } else { "" };
    let keep = if settings.keep_audio { " checked" } else { "" };
    let model = settings.model.clone().unwrap_or_default();
    let lang = settings.language.clone().unwrap_or_else(|| "fr".into());
    let vocab = settings.vocabulary.clone().unwrap_or_default();
    let remote_base = settings.remote_base.clone().unwrap_or_default();
    // A session without the CSRF cookie yet must not get a form that cannot be sent.
    let mut csrf = csrf_token(&headers);
    let new_csrf = csrf.is_empty();
    if new_csrf {
        csrf = uuid::Uuid::new_v4().simple().to_string();
    }
    let keys_section = voice_keys_section(&app, &account, language, &csrf);
    let body = format!(
        r#"{saved_line}
<h1>{title}</h1>
<p>{intro}</p>
<form method="post" action="/voice/settings/web" class="card">
  <input type="hidden" name="csrf" value="{csrf}">
  <label>{engine}
    <select name="engine">
      <option value="local"{engine_local}>{engine_local_label}</option>
      <option value="remote"{engine_remote}>{engine_remote_label}</option>
    </select>
  </label>
  <label>{remote_base_label}
    <input name="remote_base" value="{remote_base}" placeholder="https://...">
  </label>
  <label>{model_label}
    <input name="model" value="{model}" placeholder="whisper-1">
  </label>
  <label>{language_label}
    <input name="language" value="{lang}">
  </label>
  <label>{vocabulary_label}
    <textarea name="vocabulary" rows="3">{vocab}</textarea>
  </label>
  <label><input type="checkbox" name="keep_audio" value="1"{keep}> {keep_label}</label>
  <button type="submit">{save}</button>
</form>
<h2>{keys_heading}</h2>
<p>{keys_intro}</p>
<form method="post" action="/voice/keys/web" class="card">
  <input type="hidden" name="csrf" value="{csrf}">
  <label>{key_name}
    <input name="name" placeholder="téléphone, tour de voix..." required>
  </label>
  <label>{key_duration}
    <select name="days">
      <option value="">{unlimited}</option>
      <option value="30">{days_30}</option>
      <option value="90">{days_90}</option>
      <option value="365">{year}</option>
    </select>
  </label>
  <fieldset><legend>{key_right}</legend>
    <label><input type="radio" name="deposit" value="" checked> <span>{dictation_only}<br><span class="hint">{dictation_only_hint}</span></span></label>
    <label><input type="radio" name="deposit" value="1"> <span>{with_deposit}<br><span class="hint">{with_deposit_hint}</span></span></label>
  </fieldset>
  <button type="submit">{create_key}</button>
</form>
{keys_section}"#,
        title = language.text(i18n::TRANSCRIPTION),
        intro = language.text(i18n::VOICE_INTRO),
        engine = language.text(i18n::VOICE_ENGINE),
        engine_local_label = language.text(i18n::VOICE_ENGINE_LOCAL),
        engine_remote_label = language.text(i18n::VOICE_ENGINE_REMOTE),
        remote_base_label = language.text(i18n::VOICE_REMOTE_BASE),
        remote_base = escape(&remote_base),
        model_label = language.text(i18n::VOICE_MODEL),
        model = escape(&model),
        language_label = language.text(i18n::VOICE_LANG),
        lang = escape(&lang),
        vocabulary_label = language.text(i18n::VOICE_VOCABULARY),
        vocab = escape(&vocab),
        keep_label = language.text(i18n::VOICE_KEEP),
        keep = keep,
        save = language.text(i18n::VOICE_SAVE),
        keys_heading = language.text(i18n::VOICE_KEYS_HEADING),
        keys_intro = language.text(i18n::VOICE_KEYS_INTRO),
        key_name = language.text(i18n::VOICE_KEY_NAME),
        key_duration = language.text(i18n::VOICE_KEY_DURATION),
        unlimited = language.text(i18n::VOICE_KEY_UNLIMITED),
        days_30 = language.text(i18n::VOICE_KEY_DAYS_30),
        days_90 = language.text(i18n::VOICE_KEY_DAYS_90),
        year = language.text(i18n::VOICE_KEY_YEAR),
        create_key = language.text(i18n::VOICE_KEY_CREATE),
        key_right = language.text(i18n::VOICE_KEY_RIGHT),
        dictation_only = language.text(i18n::VOICE_KEY_DICTATION),
        dictation_only_hint = language.text(i18n::VOICE_KEY_DICTATION_HINT),
        with_deposit = language.text(i18n::VOICE_KEY_DEPOSIT),
        with_deposit_hint = language.text(i18n::VOICE_KEY_DEPOSIT_HINT),
        keys_section = keys_section,
        csrf = escape(&csrf),
    );
    let mut response = memory_page(language, language.text(i18n::TRANSCRIPTION), &body);
    if new_csrf {
        response = attach_csrf(&app, response, &csrf);
    }
    if saved {
        if let Ok(value) = header::HeaderValue::from_str(&format!(
            "{}=; HttpOnly; SameSite=Strict; Path=/voice; Max-Age=0",
            FLASH_COOKIE
        )) {
            response.headers_mut().append(header::SET_COOKIE, value);
        }
    }
    response
}

/// La section des clés de dictée du compte : liste lisible (jamais le hash),
/// création avec durée au choix, révocation d'un clic.
fn voice_keys_section(app: &App, account: &str, language: Language, csrf: &str) -> String {
    let csrf = escape(csrf);
    let keys = app
        .store
        .lock()
        .ok()
        .and_then(|store| store.voice_keys_list(account).ok())
        .unwrap_or_default();
    let now = arcula_core::now();
    let mut list = String::new();
    for key in &keys {
        let active = key.revoked_at.is_none() && key.expires_at.map_or(true, |e| e > now);
        let etat = if key.revoked_at.is_some() {
            language.text(i18n::VOICE_KEY_REVOKED)
        } else if active {
            language.text(i18n::VOICE_KEY_ACTIVE)
        } else {
            language.text(i18n::VOICE_KEY_EXPIRED)
        };
        let expire = key
            .expires_at
            .map(|e| date_fr(e))
            .unwrap_or_else(|| language.text(i18n::VOICE_KEY_NEVER).into());
        let utilisée = key
            .last_used_at
            .map(|u| language.format(i18n::VOICE_KEY_USED_ON, &[("date", &date_fr(u))]))
            .unwrap_or_default();
        let action = if active {
            format!(
                r#"<form method="post" action="/voice/keys/deposit/web"><input type="hidden" name="csrf" value="{csrf}"><input type="hidden" name="id" value="{id}"><input type="hidden" name="deposit" value="{value}"><button class="secondary small" type="submit">{change}</button></form><form method="post" action="/voice/keys/revoke/web"><input type="hidden" name="csrf" value="{csrf}"><input type="hidden" name="id" value="{id}"><button class="danger small" type="submit">{revoke}</button></form>"#,
                id = key.id,
                value = if key.deposit { "" } else { "1" },
                change = language.text(if key.deposit { i18n::VOICE_KEY_LIMIT } else { i18n::VOICE_KEY_ALLOW }),
                revoke = language.text(i18n::KEYS_REVOKE),
            )
        } else {
            String::new()
        };
        list.push_str(&format!(
            r#"<li><div><strong>{}</strong><div>{}</div><span>{}</span></div>{}</li>"#,
            escape(&key.name),
            language.text(if key.deposit { i18n::VOICE_KEY_DEPOSIT } else { i18n::VOICE_KEY_DICTATION }),
            language.format(
                i18n::VOICE_KEY_LINE,
                &[
                    ("created", &date_fr(key.created_at)),
                    ("expires", &expire),
                    ("used", &utilisée),
                    ("state", etat),
                ],
            ),
            action
        ));
    }
    if list.is_empty() {
        format!("<p>{}</p>", language.text(i18n::VOICE_KEY_NONE))
    } else {
        format!(r#"<ul class="accesses">{list}</ul>"#)
    }
}

fn date_fr(epoch: i64) -> String {
    // Une date lisible à l'heure de Paris, comme le journal et les autres
    // écrans : en UTC, une clé créée après minuit portait la veille.
    let (y, m, d) = crate::civil::civil_from_days(crate::civil::paris_today(epoch));
    format!("{d:02}/{m:02}/{y}")
}

#[cfg(test)]
mod date_fr_tests {
    use super::*;

    #[test]
    fn une_cle_creee_apres_minuit_porte_le_jour_de_paris() {
        // 2026-12-21 23 h 39 UTC, donc le 22 à 00 h 39 à Paris.
        assert_eq!(date_fr(1_797_896_343), "22/12/2026");
        // 2026-12-21 12 h 00 UTC, le même jour des deux côtés.
        assert_eq!(date_fr(1_797_854_400), "21/12/2026");
    }
}

#[derive(serde::Deserialize)]
pub struct VoiceKeyNewForm {
    #[serde(default)]
    pub csrf: String,
    #[serde(default)]
    pub name: String,
    #[serde(default)]
    pub days: String,
    /// `1` : dictée et dépôt de notes. Autre chose, ou rien : dictée seule.
    #[serde(default)]
    pub deposit: String,
}

#[derive(serde::Deserialize)]
pub struct VoiceKeyRevokeForm {
    #[serde(default)]
    pub csrf: String,
    pub id: i64,
}

#[derive(serde::Deserialize)]
pub struct VoiceKeyDepositForm {
    #[serde(default)]
    pub csrf: String,
    pub id: i64,
    #[serde(default)]
    pub deposit: String,
}

/// Crée une clé de dictée depuis l'écran : la clé en clair est affichée une
/// seule fois, dans la réponse même, jamais stockée ni journalisée.
pub async fn voice_key_new_web(
    State(app): State<App>,
    headers: HeaderMap,
    form: axum::Form<VoiceKeyNewForm>,
) -> Response {
    if !own_form(&headers, &form.csrf) {
        return localized_expired(Language::negotiate(&headers), true);
    }
    let Some(account) = current_account(&app, &headers) else {
        return Redirect::to("/").into_response();
    };
    let days: Option<i64> = form.days.trim().parse().ok();
    let deposit = form.deposit == "1";
    let key = {
        let Ok(mut store) = app.store.lock() else {
            return Redirect::to("/voice").into_response();
        };
        match store.voice_key_create(&account, form.name.trim(), days, deposit) {
            Ok(key) => key,
            Err(_) => return Redirect::to("/voice").into_response(),
        }
    };
    let language = Language::negotiate(&headers);
    let keys_section = voice_keys_section(&app, &account, language, &form.csrf);
    let title = language.text(i18n::TRANSCRIPTION);
    let body = format!(
        r#"<h1>{title}</h1>
<h2>{created_heading}</h2>
<p>{here}</p>
<p><code class="key">{key}</code></p>
<p>{copy}</p>
<h2>{keys_heading}</h2>
{keys_section}"#,
        created_heading = language.text(i18n::VOICE_KEY_CREATED_HEADING),
        here = language.text(i18n::VOICE_KEY_CREATED_HERE),
        key = escape(&key),
        copy = language.text(if deposit { i18n::VOICE_KEY_CREATED_COPY_DEPOSIT } else { i18n::VOICE_KEY_CREATED_COPY }),
        keys_heading = language.text(i18n::VOICE_KEYS_HEADING),
        keys_section = keys_section,
    );
    memory_page(language, title, &body)
}

/// Révoque une clé de dictée depuis l'écran.
pub async fn voice_key_revoke_web(
    State(app): State<App>,
    headers: HeaderMap,
    form: axum::Form<VoiceKeyRevokeForm>,
) -> Response {
    if !own_form(&headers, &form.csrf) {
        return localized_expired(Language::negotiate(&headers), true);
    }
    let Some(account) = current_account(&app, &headers) else {
        return Redirect::to("/").into_response();
    };
    if let Ok(mut store) = app.store.lock() {
        let _ = store.voice_key_revoke(&account, form.id);
    }
    flash_to(&app, "voice-saved", "/voice")
}

/// Change le droit d'une clé de dictée depuis l'écran.
pub async fn voice_key_deposit_web(
    State(app): State<App>,
    headers: HeaderMap,
    form: axum::Form<VoiceKeyDepositForm>,
) -> Response {
    if !own_form(&headers, &form.csrf) {
        return localized_expired(Language::negotiate(&headers), true);
    }
    let Some(account) = current_account(&app, &headers) else {
        return Redirect::to("/").into_response();
    };
    if let Ok(store) = app.store.lock() {
        let _ = store.voice_key_set_deposit(&account, form.id, form.deposit == "1");
    }
    flash_to(&app, "voice-saved", "/voice")
}

#[derive(serde::Deserialize)]
pub struct VoiceSettingsForm {
    #[serde(default)]
    pub csrf: String,
    pub engine: String,
    #[serde(default)]
    pub remote_base: String,
    #[serde(default)]
    pub model: String,
    #[serde(default)]
    pub language: String,
    #[serde(default)]
    pub vocabulary: String,
    #[serde(default)]
    pub threads: Option<i64>,
    #[serde(default)]
    pub keep_audio: Option<String>,
}

pub async fn voice_save_web(
    State(app): State<App>,
    headers: HeaderMap,
    form: axum::Form<VoiceSettingsForm>,
) -> Response {
    if !own_form(&headers, &form.csrf) {
        return localized_expired(Language::negotiate(&headers), true);
    }
    let Some(account) = current_account(&app, &headers) else {
        return Redirect::to("/").into_response();
    };
    let engine = if form.engine == "remote" { "remote" } else { "local" }.to_string();
    let mut settings = app
        .store
        .lock()
        .ok()
        .and_then(|store| store.voice_settings(&account).ok())
        .unwrap_or_default();
    settings.engine = engine;
    settings.remote_base = clean_option(&form.remote_base);
    settings.model = clean_option(&form.model);
    settings.language = clean_option(&form.language);
    settings.vocabulary = clean_option(&form.vocabulary);
    settings.threads = form.threads.unwrap_or(settings.threads).clamp(1, 16);
    settings.keep_audio = form.keep_audio.as_deref() == Some("1");
    if let Ok(mut store) = app.store.lock() {
        if let Err(e) = store.voice_settings_set(&account, &settings) {
            tracing::warn!("reglages de transcription non enregistres : {e}");
        }
    }
    flash_to(&app, "voice-saved", "/voice")
}

fn clean_option(value: &str) -> Option<String> {
    let trimmed = value.trim();
    if trimmed.is_empty() {
        None
    } else {
        Some(trimmed.to_string())
    }
}
