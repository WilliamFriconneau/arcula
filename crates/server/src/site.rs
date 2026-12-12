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
    let store = app.store.read();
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
pub(crate) fn external_base(app: &App, headers: &HeaderMap) -> String {
    if let Ok(base) = std::env::var("ARCULA_PUBLIC_URL") {
        let base = base.trim().trim_end_matches('/').to_string();
        if !base.is_empty() {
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
  <p><a href="/account">Mon compte</a></p>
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

pub(crate) fn page(title: &str, body: &str) -> Html<String> {
    shell(title, body, true)
}

/// Pages shown before a session exists: the application navigation would
/// only bounce back to the sign-in form, so it stays hidden.
pub(crate) fn page_public(title: &str, body: &str) -> Html<String> {
    shell(title, body, false)
}

const SHELL_CSS: &str = r#"
  :root { color-scheme: light dark; --bg:#f5f6f8; --surface:#ffffff; --ink:#1c1e22; --muted:#5b616b; --line:#e2e5ea; --soft:#eef0f3; --accent:#2b59c3; --hl:#e6edfb; --hl-ink:#1f449c; --btn:#1c1e22; --btn-ink:#ffffff; --ok:#15803d; --bad:#b42318; --warn:#b45309; --radius:16px; --shadow:0 1px 2px rgba(16,24,40,.05), 0 6px 18px -10px rgba(16,24,40,.12); }
  @media (prefers-color-scheme: dark) { :root { --bg:#111315; --surface:#1a1d21; --ink:#eceef1; --muted:#a3a9b3; --line:#2d3137; --soft:#16181b; --accent:#8fb2ff; --hl:#1f2c48; --hl-ink:#d6e2ff; --btn:#eceef1; --btn-ink:#111315; --ok:#4ade80; --bad:#f87171; --warn:#fbbf24; --shadow:none; } }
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
  body { margin: 0; font: 16px/1.6 system-ui, -apple-system, "Segoe UI", sans-serif; background: var(--bg); color: var(--ink); -webkit-font-smoothing: antialiased; }
  main { max-width: 46rem; margin: 0 auto; padding: 2.5rem 1.25rem 5rem; }
  main:has(.mem), main:has(.settings) { max-width: 76rem; }
  h1 { font-size: 2rem; line-height: 1.15; letter-spacing: -.02em; font-weight: 650; margin: 0 0 .6rem; }
  h2 { font-size: 1.15rem; letter-spacing: -.01em; font-weight: 650; margin: 2.25rem 0 .6rem; }
  h3 { font-size: 1rem; font-weight: 650; margin: 1.5rem 0 .4rem; }
  p { margin: .65rem 0; }
  a { color: var(--accent); text-underline-offset: .18em; }
  hr { border: 0; border-top: 1px solid var(--line); margin: 1.5rem 0; }
  .muted { color: var(--muted); }
  .lead { font-size: 1.05rem; color: var(--muted); max-width: 40rem; }
  .card { background: var(--surface); border: 1px solid var(--line); border-radius: var(--radius); padding: 1.5rem; margin: 1rem 0; box-shadow: var(--shadow); }
  .card > :first-child { margin-top: 0; }
  .card > :last-child { margin-bottom: 0; }
  label { display: block; font-weight: 600; font-size: .95rem; margin: 1rem 0 .3rem; }
  input[type=text], input[type=email], input[type=password], input[type=search], input[type=number], select, textarea { width: 100%; padding: .65rem .8rem; min-height: 46px; font: inherit; color: var(--ink); background: var(--bg); border: 1px solid var(--line); border-radius: 12px; }
  input:focus, select:focus, textarea:focus { border-color: var(--accent); }
  input[type=checkbox], input[type=radio] { width: 1.15rem; height: 1.15rem; margin: .32rem .6rem 0 0; accent-color: var(--btn); flex: none; }
  label:has(> input[type=checkbox]), label:has(> input[type=radio]) { display: flex; align-items: flex-start; font-weight: 400; margin: .45rem 0; }
  button, .btn { display: inline-flex; align-items: center; justify-content: center; gap: .5rem; margin-top: 1.1rem; padding: .65rem 1.35rem; min-height: 46px; font: inherit; font-weight: 600; color: var(--btn-ink); background: var(--btn); border: 1px solid transparent; border-radius: 999px; cursor: pointer; text-decoration: none; }
  .btn-block { display: flex; width: 100%; padding: .85rem 1.35rem; min-height: 52px; font-size: 1.05rem; }
  button:hover, .btn:hover { opacity: .88; }
  button.secondary, .btn.quiet, .who .quiet { background: transparent; color: var(--ink); border-color: var(--line); font-weight: 500; }
  button.secondary:hover, .btn.quiet:hover { background: var(--soft); opacity: 1; }
  button.danger, .btn.danger { background: var(--bad); color: #fff; }
  td button, td .btn, .btn.small, button.small { margin-top: 0; min-height: 36px; padding: .3rem .9rem; font-size: .9em; }
  code, pre { font-family: ui-monospace, SFMono-Regular, Menlo, monospace; font-size: .9em; }
  code { background: var(--soft); border-radius: 6px; padding: .1em .35em; overflow-wrap: anywhere; }
  pre { background: var(--soft); padding: .9rem 1rem; border-radius: 12px; overflow-x: auto; }
  pre code { background: none; padding: 0; }
  .warn { border-left: 4px solid var(--warn); padding: .2rem 0 .2rem .9rem; }
  ul { padding-left: 1.2rem; }
  :focus-visible { outline: 3px solid var(--accent); outline-offset: 2px; border-radius: 6px; }
  .skip { position: absolute; left: -999px; top: 0; }
  .skip:focus { left: 1rem; top: 1rem; z-index: 10; background: var(--surface); color: var(--ink); padding: .5rem .75rem; border-radius: 12px; box-shadow: 0 2px 8px rgba(0,0,0,.2); }
  .chips { display: flex; flex-wrap: wrap; gap: .4rem; margin: .6rem 0; }
  .chip { display: inline-flex; align-items: center; min-height: 34px; padding: .1rem .8rem; border: 1px solid var(--line); border-radius: 999px; text-decoration: none; background: var(--surface); color: inherit; }
  a.chip:hover { background: var(--soft); }
  a.chip[aria-current="true"] { background: var(--hl); color: var(--hl-ink); border-color: transparent; font-weight: 600; }
  ul.notes { list-style: none; padding: 0; margin: .5rem 0; }
  ul.notes li { padding: .75rem 0; border-bottom: 1px solid var(--line); }
  ul.notes a { font-weight: 600; text-decoration: none; color: var(--ink); }
  ul.notes a:hover { text-decoration: underline; }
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
  td .key-edit form { display: flex; flex-wrap: wrap; gap: .4rem; align-items: center; margin: .4rem 0; }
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
  pre.note { white-space: pre-wrap; overflow-wrap: anywhere; word-break: break-word; background: var(--surface); border: 1px solid var(--line); padding: 1.25rem 1.5rem; font-family: inherit; font-size: 1.02rem; line-height: 1.7; border-radius: var(--radius); }
  .empty { background: var(--surface); border: 1px dashed var(--line); border-radius: var(--radius); padding: 1.5rem; color: var(--muted); }
  .empty strong { color: var(--ink); }
  .alert { border: 1px solid var(--line); border-left-width: 4px; border-radius: 12px; padding: .7rem 1rem; background: var(--surface); margin: 1rem 0; }
  .alert.ok { border-left-color: var(--ok); }
  .alert.warn { border-left-color: var(--warn); }
  .alert.bad { border-left-color: var(--bad); }
  ::placeholder { color: var(--muted); opacity: .8; }
  .ic { width: 1.15rem; height: 1.15rem; flex: none; fill: none; stroke: currentColor; stroke-width: 1.8; stroke-linecap: round; stroke-linejoin: round; }
  /* En-tête et menu */
  .top { background: var(--surface); border-bottom: 1px solid var(--line); }
  .top .bar { display: flex; align-items: center; gap: 1rem; flex-wrap: wrap; max-width: 76rem; margin: 0 auto; padding: .7rem 1.25rem .3rem; }
  .brand { display: inline-flex; align-items: center; gap: .55rem; font-weight: 700; font-size: 1.2rem; letter-spacing: -.01em; text-decoration: none; color: var(--ink); }
  .brand .logo { width: 1.75rem; height: 1.75rem; }
  .brand .ic { width: 1.5rem; height: 1.5rem; stroke-width: 2.2; color: var(--accent); }
  .find { flex: 1 1 14rem; display: flex; gap: .5rem; margin: 0; max-width: 32rem; margin-left: auto; }
  .find input { min-height: 42px; border-radius: 999px; padding-left: 1.1rem; background-color: var(--soft); border-color: transparent; }
  .find input::placeholder { color: var(--muted); opacity: 1; }
  .find button { margin-top: 0; min-height: 42px; }
  /* Menu du compte : la déconnexion, rare, n'est pas en premier plan. */
  .acct, .more { position: relative; }
  .acct > summary, .more > summary { list-style: none; cursor: pointer; }
  .acct > summary::-webkit-details-marker, .more > summary::-webkit-details-marker { display: none; }
  .acct > summary { display: grid; place-items: center; width: 42px; height: 42px; border-radius: 50%; background: var(--soft); color: var(--ink); }
  .acct > summary .ic { width: 1.3rem; height: 1.3rem; }
  .acct.on > summary, .acct[open] > summary { background: var(--hl); color: var(--hl-ink); }
  .top .menu { position: absolute; right: 0; top: calc(100% + .4rem); z-index: 20; min-width: 15rem; padding: .4rem; background: var(--surface); border: 1px solid var(--line); border-radius: 14px; box-shadow: 0 10px 30px -8px rgba(16,24,40,.25); }
  .top .menu a, .menu-out { display: flex; align-items: center; gap: .6rem; width: 100%; min-height: 44px; margin: 0; padding: 0 .8rem; border: 0; border-radius: 10px; background: none; color: var(--ink); font: inherit; font-weight: 500; text-decoration: none; justify-content: flex-start; }
  .top .menu a:hover, .menu-out:hover { background: var(--soft); opacity: 1; }
  .top .menu a[aria-current="page"] { background: var(--hl); color: var(--hl-ink); }
  .menu-out { color: var(--bad); }
  .menu form { margin: .3rem 0 0; padding-top: .3rem; border-top: 1px solid var(--line); }
  .menu-who { margin: .2rem .8rem .5rem; font-size: .88rem; overflow-wrap: anywhere; }
  .menu-who .badge { margin-left: .3rem; }
  /* Le menu reste sur une ligne à toute largeur. */
  nav.tabs { display: flex; gap: .2rem; flex-wrap: nowrap; overflow-x: auto; scrollbar-width: thin; max-width: 76rem; margin: 0 auto; padding: .2rem 1.25rem .7rem; }
  nav.tabs a { flex: none; white-space: nowrap; display: inline-flex; align-items: center; gap: .4rem; min-height: 40px; padding: 0 .8rem; text-decoration: none; font-weight: 600; color: var(--ink); border-radius: 999px; }
  nav.tabs a:hover { background: var(--soft); }
  nav.tabs .short, nav.tabs .more { display: none; }
  /* Liens de liste et de tableau : cible d'au moins 24 px (44 px sur téléphone). Sans priorité, les styles de classe gardent la main. */
  :where(main li > a:first-child, main td > a:first-child) { display: inline-block; padding: .2rem 0; }
  /* Jour précédent, aujourd'hui, jour suivant : un contrôle segmenté, pas des liens soulignés. */
  .daynav { display: flex; align-items: stretch; margin: .9rem 0 1.25rem; padding: 3px; gap: 3px; background: var(--soft); border-radius: 12px; max-width: 26rem; }
  .daynav a { flex: 1 1 0; display: inline-flex; align-items: center; justify-content: center; gap: .25rem; min-height: 40px; padding: 0 .6rem; border-radius: 9px; color: var(--ink); font-weight: 600; font-size: .92rem; text-decoration: none; white-space: nowrap; }
  .daynav a:hover { background: var(--surface); }
  .daynav a[aria-current="date"] { background: var(--surface); box-shadow: 0 1px 3px rgba(16,24,40,.12); }
  .daynav .ic { width: 1rem; height: 1rem; stroke-width: 2.2; }
  .day-title { white-space: nowrap; font-size: clamp(1.3rem, 6.2vw, 2rem); }
  .entries { display: grid; gap: .75rem; margin: 0 0 1.25rem; }
  .entry { background: var(--surface); border: 1px solid var(--line); border-radius: 14px; padding: .8rem 1rem .85rem; box-shadow: var(--shadow); min-width: 0; }
  .entry-meta { margin: 0 0 .25rem; font-size: .82rem; color: var(--muted); }
  .entry-meta time { font-variant-numeric: tabular-nums; font-weight: 600; color: var(--ink); }
  .entry-who { font-weight: 600; }
  .entry-sum { margin: 0; font-size: 1.05rem; line-height: 1.4; font-weight: 600; overflow-wrap: anywhere; display: -webkit-box; -webkit-line-clamp: 3; -webkit-box-orient: vertical; overflow: hidden; }
  .entry-more > summary { cursor: pointer; list-style: none; display: inline-flex; align-items: center; gap: .3rem; min-height: 44px; margin-bottom: -.5rem; color: var(--accent); font-weight: 600; font-size: .9rem; }
  .entry-more > summary::-webkit-details-marker { display: none; }
  .entry-more > summary::after { content: ""; width: .45rem; height: .45rem; border-right: 2px solid currentColor; border-bottom: 2px solid currentColor; transform: rotate(-45deg); }
  .entry-more[open] > summary { margin-bottom: .25rem; }
  .entry-more[open] > summary::after { transform: rotate(45deg); }
  .entry-text { white-space: pre-wrap; overflow-wrap: anywhere; font-size: .88rem; line-height: 1.5; color: var(--muted); max-height: 55vh; overflow: auto; padding: .6rem .75rem; background: var(--soft); border-radius: 10px; }
  .entries-empty { margin: 0; padding: 1.25rem 1rem; text-align: center; color: var(--muted); background: var(--surface); border: 1px dashed var(--line); border-radius: 14px; }
  details.fold { border: 1px solid var(--line); border-radius: 14px; padding: 0 1rem; margin: .75rem 0; background: var(--surface); }
  details.fold[open] { padding-bottom: 1rem; }
  details.fold > summary { cursor: pointer; list-style: none; display: flex; align-items: center; justify-content: space-between; min-height: 48px; font-weight: 600; }
  details.fold > summary::-webkit-details-marker { display: none; }
  details.fold > summary::after { content: "+"; font-size: 1.35rem; line-height: 1; color: var(--accent); }
  details.fold[open] > summary::after { content: "\2212"; }
  .fold-h { font-size: 1rem; margin: 1.25rem 0 .5rem; }
  .routing { padding-left: 1.1rem; font-size: .9rem; overflow-wrap: anywhere; }
  nav.tabs a[aria-current="page"] { background: var(--hl); color: var(--hl-ink); }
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
  .count { font-size: .72rem; color: var(--muted); background: var(--soft); border-radius: 999px; padding: 0 .5rem; margin-left: .35rem; }
  .crumbs { font-size: .9rem; color: var(--muted); margin: 0 0 .5rem; }
  .crumbs a { color: var(--muted); }
  .stats { display: grid; grid-template-columns: repeat(auto-fit, minmax(8rem, 1fr)); gap: .75rem; margin: 1.25rem 0; }
  .stat { background: var(--surface); border: 1px solid var(--line); border-radius: var(--radius); padding: .9rem 1.1rem; box-shadow: var(--shadow); color: var(--muted); }
  .stat strong { display: block; font-size: 1.6rem; line-height: 1.2; color: var(--ink); letter-spacing: -.02em; }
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
  .banner.ok { background: #e9f6ec; border-color: #a9d8b4; color: #1d5130; }
  .banner.err { background: #fdeceb; border-color: #e7b1ac; color: #7a211a; }
  @media (max-width: 60rem) {
    main { padding-top: 1.5rem; }
    h1 { font-size: 1.65rem; }
    .mem, .settings { grid-template-columns: 1fr; gap: 1rem; }
    .tree-wrap, .side { position: static; }
    .side { flex-direction: row; flex-wrap: wrap; padding-bottom: .4rem; }
    .side .group { display: none; }
    .side a { border: 1px solid var(--line); }
    .tree { max-height: 50vh; }
    .find { order: 3; flex: 1 1 100%; max-width: none; margin-left: 0; }
    .acct { margin-left: auto; }
  }
  /* Téléphone : une bande basse en haut (logo, recherche, compte) et une barre d'onglets en bas
     de l'écran, quatre cases qui tiennent toutes à 320 px ; le reste passe dans « Plus ». */
  @media (max-width: 40rem) {
    .top .bar { flex-wrap: nowrap; gap: .5rem; padding: .45rem .75rem; }
    .brand { font-size: 1.05rem; gap: .4rem; flex: none; }
    .brand .logo { width: 1.6rem; height: 1.6rem; }
    .find { order: 0; flex: 1 1 0; min-width: 0; margin-left: 0; }
    /* Une loupe devant le texte d'invite ; 16 px évite le zoom automatique de Safari. */
    .find input { min-height: 40px; height: 40px; padding: .3rem .6rem .3rem 2.1rem; background-image: url("data:image/svg+xml,%3Csvg xmlns='http://www.w3.org/2000/svg' viewBox='0 0 24 24' fill='none' stroke='%236b7280' stroke-width='2.2' stroke-linecap='round'%3E%3Ccircle cx='11' cy='11' r='6.5'/%3E%3Cpath d='m20 20-4.2-4.2'/%3E%3C/svg%3E"); background-repeat: no-repeat; background-position: .75rem center; background-size: 1.05rem; font-size: 16px; }
    .find button { display: none; }
    .acct { flex: none; margin-left: 0; }
    .acct > summary { width: 40px; height: 40px; }
    nav.tabs { position: fixed; left: 0; right: 0; bottom: 0; z-index: 15; display: grid; grid-template-columns: repeat(4, 1fr); gap: 0; max-width: none; margin: 0; overflow: visible; padding: .25rem .25rem calc(.25rem + env(safe-area-inset-bottom)); background: var(--surface); border-top: 1px solid var(--line); }
    nav.tabs > a, nav.tabs .more > summary { display: flex; flex-direction: column; align-items: center; justify-content: center; gap: .15rem; min-height: 52px; padding: .2rem 0; border-radius: 10px; font-size: .72rem; font-weight: 600; color: var(--muted); text-decoration: none; white-space: nowrap; }
    nav.tabs > a .ic, nav.tabs .more > summary .ic { width: 1.4rem; height: 1.4rem; }
    nav.tabs > a:hover { background: none; }
    nav.tabs > a[aria-current="page"], nav.tabs .more.on > summary, nav.tabs .more[open] > summary { background: none; color: var(--accent); }
    nav.tabs > a.sec, nav.tabs .full { display: none; }
    nav.tabs .short { display: inline; }
    nav.tabs .more { display: block; }
    nav.tabs .more .menu { top: auto; bottom: calc(100% + .5rem); right: .25rem; }
    main { padding: 1.25rem 1rem calc(6rem + env(safe-area-inset-bottom)); }
    .side a { flex: 1 1 auto; justify-content: center; text-align: center; padding: .4rem .7rem; min-height: 44px; }
    :where(main li > a:first-child, main td > a:first-child) { display: inline-flex; align-items: center; min-height: 44px; padding: 0; }
    .daynav { max-width: none; }
    .daynav a { min-height: 44px; }
  }
  @media (max-width: 22.5rem) {
    .brand .brand-name { display: none; }
  }
  @media (prefers-reduced-motion: no-preference) { a, button, .chip { transition: background-color .12s, border-color .12s, color .12s, opacity .12s; } }
"#;

fn shell(title: &str, body: &str, nav: bool) -> Html<String> {
    let public_header = format!(
        "<header class=\"top\"><div class=\"bar\"><span class=\"brand\">{}Arcula</span></div></header>",
        crate::ui::LOGO
    );
    let tabs = if nav { crate::ui::NAV_MARKER } else { public_header.as_str() };
    const TEMPLATE: &str = r#"<!doctype html>
<html lang="fr">
<head>
<meta charset="utf-8">
<meta name="viewport" content="width=device-width, initial-scale=1, viewport-fit=cover">
<title>@@TITLE@@ — Arcula</title>
<link rel="icon" type="image/svg+xml" href="/logo.svg">
<link rel="icon" type="image/png" sizes="32x32" href="/favicon-32.png">
<link rel="apple-touch-icon" sizes="180x180" href="/apple-touch-icon.png">
<style>@@CSS@@</style>
</head>
<body>@@TABS@@<main id="contenu"><!--arcula-side-open-->@@BODY@@<!--arcula-side-close--></main><script>
document.querySelectorAll("form").forEach(function (form) {
  if (form.querySelector("input[name=csrf]")) { return; }
  var match = document.cookie.match(/(?:^|; )arcula_csrf=([^;]+)/);
  if (!match) { return; }
  var input = document.createElement("input");
  input.type = "hidden"; input.name = "csrf"; input.value = decodeURIComponent(match[1]);
  form.appendChild(input);
});
document.addEventListener("click", function (event) {
  document.querySelectorAll("details.acct[open], details.more[open]").forEach(function (menu) {
    if (!menu.contains(event.target)) { menu.removeAttribute("open"); }
  });
});
document.addEventListener("keydown", function (event) {
  if (event.key !== "Escape") { return; }
  document.querySelectorAll("details.acct[open], details.more[open]").forEach(function (menu) {
    menu.removeAttribute("open"); menu.querySelector("summary").focus();
  });
});
(function () {
  var nav = document.querySelector("nav.tabs");
  var current = nav && nav.querySelector("[aria-current=page]");
  if (!current || nav.scrollWidth <= nav.clientWidth) { return; }
  var box = nav.getBoundingClientRect(), tab = current.getBoundingClientRect();
  nav.scrollLeft += tab.left - box.left - (box.width - tab.width) / 2;
})();
document.querySelectorAll("[data-secret-toggle]").forEach(function (button) {
  var field = document.getElementById(button.getAttribute("data-secret-toggle"));
  if (!field) { return; }
  var masks = window.CSS && CSS.supports && (CSS.supports("-webkit-text-security", "disc") || CSS.supports("text-security", "disc"));
  if (!masks) { field.type = "password"; }
  button.addEventListener("click", function () {
    var shown = !button.hasAttribute("data-shown");
    if (shown) { button.setAttribute("data-shown", ""); } else { button.removeAttribute("data-shown"); }
    if (masks) { field.classList.toggle("shown", shown); } else { field.type = shown ? "text" : "password"; }
    button.textContent = shown ? "Masquer" : "Afficher";
    button.setAttribute("aria-pressed", shown ? "true" : "false");
  });
});
</script></body>
</html>"#;
    Html(
        TEMPLATE
            .replace("@@TITLE@@", &escape(title))
            .replace("@@CSS@@", SHELL_CSS)
            .replace("@@TABS@@", tabs)
            .replace("@@BODY@@", body),
    )
}

pub async fn not_found(State(app): State<App>, headers: HeaderMap) -> Response {
    let body = "<h1>Page introuvable</h1><p>Cette adresse n'existe pas.</p><p><a href=\"/\">Revenir à l'accueil</a></p>";
    let html = if current_account(&app, &headers).is_some() {
        page("Page introuvable", body)
    } else {
        page_public("Page introuvable", body)
    };
    (StatusCode::NOT_FOUND, html).into_response()
}

pub async fn index(State(app): State<App>, peer: Peer, headers: HeaderMap) -> Response {
    if current_account(&app, &headers).is_some() {
        return Redirect::to("/app").into_response();
    }
    let count = {
        let store = app.store.read();
        store.account_count().unwrap_or(0)
    };
    if count == 0 {
        if !onboarding_allowed(&app, &peer, &headers) {
            return page_public(
                "Installation",
                &(r#"<h1>Arcula</h1>
<p>Cette instance est joignable depuis l'extérieur.</p>
<p class="warn"><strong>Terminez l'installation depuis votre réseau local.</strong> Le premier compte ne peut être créé que depuis la machine elle-même, votre réseau local ou votre tailnet.</p>"#
                    .to_string()
                    + &crate::loculus::button_html("/app")),
            )
            .into_response();
        }
        return page_public(
            "Installation",
            r#"<h1>Arcula</h1>
<p class="muted">Mémoire personnelle, sur cet ordinateur.</p>

<div class="card">
  <h2>Avant de commencer</h2>
  <p>Arcula installe un <strong>serveur</strong> : cet ordinateur doit rester allumé pour que votre mémoire et votre assistant soient disponibles.</p>
  <p>La base reste sur cette machine. Rien n'est envoyé ailleurs.</p>
  <p class="warn"><strong>Stockage :</strong> SQLite, en clair sur le disque. Le stockage chiffré (SQLCipher) arrivera dans une prochaine version ; il demandera de déverrouiller la mémoire après chaque redémarrage.</p>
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
    let loculus = crate::loculus::button_html("/app");
    page_public(
        "Connexion",
        &format!(
            r#"{loculus}
<p class="muted" style="font-size:.92rem"><a href="/brancher" style="color:inherit">Brancher Arcula à votre IA : le tutoriel complet</a></p>"#,
            loculus = loculus
        ),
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

    let address = external_base(&app, &headers);
    let key_html = key_block(&account, &key, &address, "clé API");
    let body = format!(
        r#"<h1>C'est prêt.</h1>
<p>Votre compte <strong>{account}</strong> est le propriétaire de cette instance.</p>

{key_html}

<div class="card">
  <h2>Brancher un assistant</h2>
  <p>Pour relier Claude, ChatGPT ou un autre assistant à votre mémoire, suivez le tutoriel <a href="/brancher">Brancher Arcula à votre IA</a>.</p>
</div>

<p><a href="/app">Ouvrir ma mémoire</a></p>"#,
        account = escape(&account)
    );

    let response = page("Bienvenue", &body).into_response();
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

pub(crate) fn attach_session(app: &App, mut response: Response, token: &str) -> Response {
    let csrf = uuid::Uuid::new_v4().simple().to_string();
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

pub async fn login(State(app): State<App>, Form(form): Form<PasswordLoginForm>) -> Response {
    let account = form.account.trim().to_lowercase();
    if too_many_attempts(&app, &account) {
        return bad_request("Trop de tentatives. Réessayez dans une minute.");
    }
    let token = {
        let store = match app.store.lock() {
            Ok(store) => store,
            Err(_) => return unavailable(),
        };
        let hash = store.password_hash(&account).ok().flatten();
        let Some(hash) = hash else {
            record_failure(&app, &account);
            return bad_request("Identifiant ou mot de passe incorrect.");
        };
        if !verify_password(&form.password, &hash) {
            record_failure(&app, &account);
            return bad_request("Identifiant ou mot de passe incorrect.");
        }
        let (secret, confirmed) = store.totp_state(&account).unwrap_or((None, false));
        if confirmed {
            let ok = secret
                .as_deref()
                .map(|secret| verify_totp(secret, &form.code))
                .unwrap_or(false);
            if !ok {
                record_failure(&app, &account);
                return bad_request("Code d'authentification requis ou invalide.");
            }
        }
        match store.create_session(&account, SESSION_TTL) {
            Ok(token) => token,
            Err(_) => return unavailable(),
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
    if current_account(&app, &headers).is_some() {
        return Redirect::to("/app").into_response();
    }
    let body = format!(
        r#"<h1>Code de récupération</h1>
<p>Chaque code remplace votre mot de passe une seule fois. Après connexion, choisissez un nouveau mot de passe.</p>
<form method="post" action="/login/recovery">
  <input type="hidden" name="csrf" value="{csrf}">
  <div class="card">
    <label for="recovery-account">Identifiant</label>
    <input type="text" id="recovery-account" name="account" required autocomplete="username" autocapitalize="none" spellcheck="false">
    <label for="recovery-code">Code de récupération</label>
    <input type="text" id="recovery-code" name="code" required autocomplete="one-time-code" spellcheck="false">
    <button type="submit">Se connecter</button>
  </div>
</form>
<p class="muted"><a href="/">Revenir à la connexion</a></p>"#,
        csrf = escape(&csrf_token(&headers))
    );
    page_public("Code de récupération", &body).into_response()
}

pub async fn login_recovery(
    State(app): State<App>,
    headers: HeaderMap,
    Form(form): Form<RecoveryLoginForm>,
) -> Response {
    if !csrf_ok(&headers, &form.csrf) {
        return (StatusCode::FORBIDDEN, page_public("Sécurité", "<h1>Session expirée</h1><p>Rechargez la page et réessayez.</p>")).into_response();
    }
    let account = form.account.trim().to_lowercase();
    if too_many_attempts(&app, &account) {
        return bad_request("Trop de tentatives. Réessayez dans une minute.");
    }
    let code = form.code.trim().to_uppercase();
    let token = {
        let store = match app.store.lock() {
            Ok(store) => store,
            Err(_) => return unavailable(),
        };
        let hashes = store.recovery_code_hashes(&account).unwrap_or_default();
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
        return bad_request("Identifiant ou code de récupération incorrect.");
    };
    clear_failures(&app, &account);
    let response = Redirect::to("/set-password").into_response();
    attach_session(&app, response, &token)
}

pub async fn login_key_page(State(app): State<App>, headers: HeaderMap) -> Response {
    if current_account(&app, &headers).is_some() {
        return Redirect::to("/app").into_response();
    }
    let body = r#"<h1>Se connecter avec une clé API</h1>
<p>Réservé à une clé d'administration, pour une première connexion sur un compte existant. Une clé mémoire n'ouvre pas le site : elle sert seulement aux assistants.</p>
<form method="post" action="/login/key">
  <div class="card">
    SECRET_FIELD_LOGIN
    <button type="submit">Se connecter</button>
  </div>
</form>
<p class="muted"><a href="/">Revenir à la connexion</a></p>"#
        .replace("SECRET_FIELD_LOGIN", &secret_field("key", "key", "Clé API"));
    page_public("Clé API", &body).into_response()
}

pub async fn login_key(State(app): State<App>, Form(form): Form<LoginForm>) -> Response {
    let key = form.key.trim();
    let (account, token, has_password) = {
        let store = match app.store.lock() {
            Ok(store) => store,
            Err(_) => return unavailable(),
        };
        let Some(auth) = store.account_for_key(key).ok().flatten() else {
            return bad_request("Clé inconnue ou révoquée.");
        };
        if !auth.is_admin() {
            return bad_request(
                "Cette clé ne donne pas accès au site : elle sert seulement aux assistants.",
            );
        }
        let account = auth.account;
        let has_password = store.password_hash(&account).ok().flatten().is_some();
        let token = match store.create_session(&account, SESSION_TTL) {
            Ok(token) => token,
            Err(_) => return unavailable(),
        };
        (account, token, has_password)
    };
    let next = if has_password { "/app" } else { "/set-password" };
    let response = Redirect::to(next).into_response();
    let mut response = attach_session(&app, response, &token);
    let _ = account;
    response
}

pub async fn password_page(State(app): State<App>, headers: HeaderMap) -> Response {
    if current_account(&app, &headers).is_none() {
        return Redirect::to("/").into_response();
    }
    let body = r#"<h1>Choisissez votre mot de passe</h1>
<p>Il ouvre le site. La clé d'accès ne sert plus qu'aux assistants.</p>
<form method="post" action="/set-password">
  <div class="card">
    <label for="current">Mot de passe actuel (si un mot de passe existe déjà)</label>
    <input type="password" id="current" name="current" autocomplete="current-password">
    <label for="password">Nouveau mot de passe (10 caractères minimum)</label>
    <input type="password" id="password" name="password" required minlength="10" autocomplete="new-password">
    <label for="confirm">Confirmer</label>
    <input type="password" id="confirm" name="confirm" required minlength="10" autocomplete="new-password">
    <button type="submit">Enregistrer</button>
  </div>
</form>"#;
    page("Mot de passe", body).into_response()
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
    if !csrf_ok(&headers, &form.csrf) {
        return (StatusCode::FORBIDDEN, page("Sécurité", "<h1>Session expirée</h1><p>Votre session est ancienne. <a href=\"/\">Reconnectez-vous</a>, puis réessayez.</p>")).into_response();
    }

    let Some(account) = current_account(&app, &headers) else {
        return Redirect::to("/").into_response();
    };
    if form.password.len() < 10 {
        return bad_request("Le mot de passe doit faire au moins 10 caractères.");
    }
    if form.password != form.confirm {
        return bad_request("Les deux mots de passe ne correspondent pas.");
    }
    let Some(hash) = hash_password(&form.password) else {
        return unavailable();
    };
    {
        let store = match app.store.lock() {
            Ok(store) => store,
            Err(_) => return unavailable(),
        };
        // Replacing an existing password requires it: a session opened with a
        // key must not let someone else take the account over.
        if let Ok(Some(current)) = store.password_hash(&account) {
            if !verify_password(&form.current, &current) {
                return bad_request("Mot de passe actuel incorrect.");
            }
        }
        if store.set_password(&account, &hash).is_err() {
            return unavailable();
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
    if !csrf_ok(&headers, &form.csrf) {
        return (StatusCode::FORBIDDEN, page("Sécurité", "<h1>Session expirée</h1><p>Votre session est ancienne. <a href=\"/\">Reconnectez-vous</a>, puis réessayez.</p>")).into_response();
    }
    let Some(account) = current_account(&app, &headers) else {
        return Redirect::to("/").into_response();
    };
    let codes: Vec<String> = (0..10).map(|_| recovery_code()).collect();
    let hashes: Vec<String> = codes.iter().filter_map(|code| hash_password(code)).collect();
    {
        let store = match app.store.lock() {
            Ok(store) => store,
            Err(_) => return unavailable(),
        };
        if store.replace_recovery_codes(&account, &hashes).is_err() {
            return unavailable();
        }
    }
    let body_text = format!(
        "Arcula — codes de récupération\nCompte : {account}\n\n{}",
        codes.join("\n")
    );
    let codes_html: String = codes
        .iter()
        .map(|code| format!("<li><code>{code}</code></li>"))
        .collect();
    let body = format!(
        r#"<h1>Codes de récupération</h1>
<p>Dix codes à usage unique. Chacun remplace votre mot de passe une seule fois.</p>
<ul>{codes_html}</ul>
<form method="post" action="/account/keys/revoke" hidden></form>
<p><a id="download-again" href="/account">Télécharger à nouveau</a> · <a href="/account">Retour au compte</a></p>
<script>
(function () {{
  var text = {body_js};
  function save() {{
    var blob = new Blob([text], {{ type: "text/plain" }});
    var a = document.createElement("a");
    a.href = URL.createObjectURL(blob);
    a.download = "arcula-codes-recuperation.txt";
    document.body.appendChild(a); a.click();
    setTimeout(function () {{ URL.revokeObjectURL(a.href); a.remove(); }}, 1000);
  }}
  window.addEventListener("load", save);
  document.getElementById("download-again").addEventListener("click", function (event) {{ event.preventDefault(); save(); }});
}})();
</script>"#,
        codes_html = codes_html,
        body_js = serde_json::to_string(&body_text).unwrap_or_else(|_| "\"\"".into())
    );
    page("Codes de récupération", &body).into_response()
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
    if !csrf_ok(&headers, &form.csrf) {
        return (StatusCode::FORBIDDEN, page("Sécurité", "<h1>Session expirée</h1><p>Votre session est ancienne. <a href=\"/\">Reconnectez-vous</a>, puis réessayez.</p>")).into_response();
    }
    let Some(account) = current_account(&app, &headers) else {
        return Redirect::to("/").into_response();
    };
    if let Ok(store) = app.store.lock() {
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
    if !csrf_ok(&headers, &form.csrf) {
        return (StatusCode::FORBIDDEN, page("Sécurité", "<h1>Session expirée</h1><p>Votre session est ancienne. <a href=\"/\">Reconnectez-vous</a>, puis réessayez.</p>")).into_response();
    }

    let Some(account) = current_account(&app, &headers) else {
        return Redirect::to("/").into_response();
    };
    if form.ack.as_deref() == Some("yes") {
        if let Ok(store) = app.store.lock() {
            let _ = store.set_setting(&format!("recovery_acked:{account}"), "yes");
        }
    }
    Redirect::to("/app").into_response()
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

fn when(timestamp: i64) -> String {
    chrono::DateTime::from_timestamp(timestamp, 0)
        .map(|at| at.with_timezone(&chrono::Local).format("%d/%m/%Y %H:%M").to_string())
        .unwrap_or_default()
}

fn is_live(note: &arcula_core::Note) -> bool {
    matches!(note.status, arcula_core::NoteStatus::Active | arcula_core::NoteStatus::Confirmed)
}

fn excerpt(text: &str) -> String {
    let flat: String = text.split_whitespace().collect::<Vec<_>>().join(" ");
    let mut short: String = flat.chars().take(140).collect();
    if flat.chars().count() > 140 {
        short.push('…');
    }
    short
}

/// Small form that pins or unpins a note; `back` is where to return (`note` or `space`).
fn pin_form(space: &str, id: &str, pin: bool, back: &str, csrf: &str) -> String {
    format!(
        "<form class=\"pin\" method=\"post\" action=\"/app/note/{}/{}/epingler\"><input type=\"hidden\" name=\"csrf\" value=\"{}\"><input type=\"hidden\" name=\"pinned\" value=\"{}\"><input type=\"hidden\" name=\"back\" value=\"{}\"><button class=\"btn quiet\" type=\"submit\">{}</button></form>",
        crate::ui::enc(space),
        crate::ui::enc(id),
        escape(csrf),
        if pin { "1" } else { "0" },
        back,
        if pin { "Épingler" } else { "Désépingler" }
    )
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

fn note_item(tree: &crate::ui::TreeData, note: &arcula_core::Note, with_space: bool) -> String {
    let mut line = when(note.updated_at);
    if with_space {
        line = format!("{} · {}", tree.label(&note.space), line);
    }
    if !note.tags.is_empty() {
        line = format!("{} · {}", line, note.tags.join(" · "));
    }
    format!(
        "<li><a href=\"/app/note/{}/{}\">{}</a><span class=\"excerpt\">{}</span></li>",
        crate::ui::enc(&note.space),
        crate::ui::enc(&note.id),
        escape(&note.title),
        escape(&line)
    )
}

pub async fn app_home(State(app): State<App>, headers: HeaderMap) -> Response {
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
        None => return unavailable(),
    };
    let state = match store.state() {
        Ok(state) => state,
        Err(_) => return unavailable(),
    };
    let tree = crate::ui::TreeData::build(&state, &account);
    let stats = crate::stats::compute(&state, &account, None);
    let mut notes: Vec<&arcula_core::Note> = state
        .notes
        .values()
        .filter(|note| note.account == account && is_live(note))
        .collect();
    notes.sort_by(|a, b| b.updated_at.cmp(&a.updated_at));

    let mut content = String::from("<h1>Ma mémoire</h1>");
    if notes.is_empty() && tree.total() == 0 {
        content.push_str(
            "<div class=\"empty\"><strong>Votre mémoire est vide.</strong><p>Elle se remplit quand votre assistant y écrit des notes. Commencez par le brancher.</p><p><a class=\"btn\" href=\"/brancher\">Brancher un assistant</a></p></div>",
        );
    } else {
        content.push_str(&format!(
            "<div class=\"stats\"><div class=\"stat\"><strong>{}</strong>{}</div><div class=\"stat\"><strong>{}</strong>{}</div><div class=\"stat\"><strong>{}</strong>{}</div><div class=\"stat\"><strong>{}</strong>{}</div></div>",
            notes.len(), if notes.len() == 1 { "note" } else { "notes" },
            tree.total(), if tree.total() == 1 { "espace" } else { "espaces" },
            stats.dashboards, if stats.dashboards == 1 { "tableau de bord" } else { "tableaux de bord" },
            stats.bases, if stats.bases == 1 { "base" } else { "bases" }
        ));
        content.push_str("<h2>Dernières notes</h2>");
        if notes.is_empty() {
            content.push_str("<div class=\"empty\">Aucune note pour l'instant. Choisissez un espace dans l'arbre pour voir son contenu.</div>");
        } else {
            content.push_str("<ul class=\"notes\">");
            for note in notes.iter().take(15) {
                content.push_str(&note_item(&tree, note, true));
            }
            content.push_str("</ul>");
        }
    }
    page("Ma mémoire", &crate::ui::memory_layout(&tree, None, &content)).into_response()
}

pub async fn account_page(
    State(app): State<App>,
    headers: HeaderMap,
) -> Response {
    let Some(account) = current_account(&app, &headers) else {
        return Redirect::to("/").into_response();
    };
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
    let (email, created_at) = app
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
                " · compte créé le {}",
                at.with_timezone(&chrono::Local).format("%d/%m/%Y")
            )
        })
        .unwrap_or_default();
    let saved_line = match flash.as_deref() {
        Some("email") => "<p><strong>Adresse e-mail enregistrée.</strong></p>",
        Some("password") => "<p><strong>Mot de passe changé. Les autres sessions ont été déconnectées.</strong></p>",
        _ => "",
    };
    let passkeys = passkeys_of(&app, &account);
    let mut passkey_rows = String::new();
    for passkey in &passkeys {
        use base64::Engine;
        let id = base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(passkey.cred_id().as_slice());
        let short: String = id.chars().take(12).collect();
        passkey_rows.push_str(&format!(
            r#"<li><code>{short}…</code> <form method="post" action="/account/passkey/delete" style="display:inline"><input type="hidden" name="credential_id" value="{id}"><button type="submit">Retirer</button></form></li>"#,
            short = escape(&short),
            id = escape(&id)
        ));
    }
    let passkey_list = if passkeys.is_empty() {
        "<p class=\"muted\">Aucune clé d'accès pour ce compte.</p>".to_string()
    } else {
        format!("<ul>{passkey_rows}</ul>")
    };

    let linked = app
        .store
        .lock()
        .ok()
        .and_then(|store| store.account_identity(&account).ok().flatten())
        .is_some();
    let identity_card = if linked {
        let manage = crate::loculus::account_url()
            .map(|url| format!("<p><a class=\"btn\" href=\"{}\">Gérer mon compte Loculus</a></p>", escape(&url)))
            .unwrap_or_default();
        format!(
            "<div class=\"card\" id=\"identite\"><h2>Connecté avec votre compte Loculus</h2>{saved_line}<p>Vous vous connectez à Arcula avec votre compte Loculus. Votre mot de passe et vos moyens de connexion se gèrent chez Loculus, pas ici.</p>{manage}<p class=\"muted\">Identifiant de votre mémoire : <code>{account}</code>{created_line}</p></div>",
            saved_line = saved_line,
            manage = manage,
            account = escape(&account),
            created_line = created_line,
        )
    } else {
        format!(
            r#"<div class="card" id="identite">
  <h2>Identité et mot de passe</h2>
  {saved_line}
  <p>Identifiant : <code>{account}</code>{created_line}</p>
  <form method="post" action="/account/email">
    <input type="text" name="username" value="{account}" autocomplete="username" readonly hidden>
    <label for="account-email">Adresse e-mail</label>
    <input type="email" id="account-email" name="email" value="{email}" autocomplete="email">
    <label for="email-current">Mot de passe actuel</label>
    <input type="password" id="email-current" name="password" required autocomplete="current-password">
    <button type="submit">Enregistrer l'adresse</button>
    <p class="muted">L'adresse reste une information de contact : Arcula ne l'utilise pas encore pour envoyer des codes.</p>
  </form>
  <hr>
  <form method="post" action="/account/password">
    <input type="text" name="username" value="{account}" autocomplete="username" readonly hidden>
    <label for="password-current">Mot de passe actuel</label>
    <input type="password" id="password-current" name="current" autocomplete="current-password">
    <label for="password-new">Nouveau mot de passe (10 caractères minimum)</label>
    <input type="password" id="password-new" name="new" required minlength="10" autocomplete="new-password">
    <label for="password-confirm">Confirmer le nouveau mot de passe</label>
    <input type="password" id="password-confirm" name="confirm" required minlength="10" autocomplete="new-password">
    <button type="submit">Changer le mot de passe</button>
  </form>
</div>
"#,
            account = escape(&account),
            email = escape(&email),
            created_line = created_line,
            saved_line = saved_line
        )
    };
    let passkey_card = if linked {
        String::new()
    } else {
        format!(
            r#"<div class="card" id="passkey">
  <h2>Clé d'accès (passkey)</h2>
  <p>Une clé d'accès remplace le mot de passe sur ce site : empreinte, visage ou code de l'appareil. Elle ne sert qu'à vous connecter ici.</p>
  {passkey_list}
  <button type="button" id="passkey-add">Ajouter une clé d'accès</button>
  <p id="passkey-msg" class="muted"></p>
</div>
"#,
            passkey_list = passkey_list
        )
    };
    let recovery_card = if linked {
        String::new()
    } else {
        "<div class=\"card\" id=\"recuperation\"><h2>Codes de récupération</h2><p>Dix codes à usage unique pour vous reconnecter si vous oubliez votre mot de passe. Gardez-les en lieu sûr : chaque code ne fonctionne qu'une fois.</p><form method=\"post\" action=\"/account/recovery-codes\"><button type=\"submit\">Générer de nouveaux codes</button></form></div>".to_string()
    };
    let body = format!(
        r#"<h1>Compte</h1>
<p class="lead">Votre connexion et la sécurité de votre compte. Les assistants et applications se gèrent dans <a href="/connexions">Connexions</a>.</p>

{identity_card}

{passkey_card}

<div class="card" id="connexions-lien">
  <h2>Assistants et applications</h2>
  <p>Les clés de vos assistants et les applications autorisées se gèrent maintenant dans <a href="/connexions">Connexions</a>.</p>
</div>

{recovery_card}

<div class="card">
  <h2>Brancher un assistant</h2>
  <p>Pour relier Claude, ChatGPT ou un autre assistant à votre mémoire, suivez le tutoriel <a href="/brancher">Brancher Arcula à votre IA</a>.</p>
</div>

<p style="margin-top:2rem"><a href="/app">Retour à ma mémoire</a></p>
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
    message.textContent = "Préparation…";
    var started = await fetch("/account/passkey/start", {{ method: "POST", headers: {{ "x-csrf": csrf() }} }});
    if (!started.ok) {{ message.textContent = await started.text(); return; }}
    var challenge = await started.json();
    var credential;
    try {{
      credential = await navigator.credentials.create(challenge.options);
    }} catch (error) {{
      message.textContent = "Création annulée : " + error;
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
      var data = await finished.json().catch(function () {{ return {{ error: "Échec." }}; }});
      message.textContent = data.error || "La clé n'a pas pu être ajoutée.";
    }}
  }});
}})();
</script>"#,
        identity_card = identity_card,
        passkey_card = passkey_card,
        recovery_card = recovery_card,
    );
    let mut response = page("Compte", &body).into_response();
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


/// Cartes « clés pour vos assistants » et « applications connectées », affichées dans Connexions.
pub(crate) fn assistant_cards(app: &App, account: &str) -> String {
    let keys = app
        .store
        .lock()
        .ok()
        .and_then(|store| store.list_keys(&account).ok())
        .unwrap_or_default();
    let now = arcula_core::now();

    let mut rows = String::new();
    let mut history_rows = String::new();
    for key in &keys {
        let expired = key.revoked_at.is_none() && key.expires_at.is_some_and(|end| end <= now);
        let state = if key.revoked_at.is_some() {
            "révoquée".to_string()
        } else if expired {
            "expirée".to_string()
        } else {
            "active".to_string()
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
                r#"<div class="actions"><form method="post" action="/account/keys/rotate"><input type="hidden" name="key_id" value="{id}"><button type="submit" class="secondary small">Renouveler la clé</button></form></div>"#,
                id = escape(&key.key_id)
            )
        } else {
            format!(
                r#"<div class="actions"><form method="post" action="/account/keys/revoke"><input type="hidden" name="key_id" value="{id}"><button type="submit" class="danger small">Révoquer</button></form>
<div class="key-edit">
<form method="post" action="/account/keys/expiry"><input type="hidden" name="key_id" value="{id}"><input type="text" name="date" inputmode="numeric" pattern="[0-9]{{2}}/[0-9]{{2}}/[0-9]{{4}}" placeholder="jj/mm/aaaa" lang="fr" aria-label="Date de fin de la clé (jj/mm/aaaa)"><button type="submit" class="secondary small">Fixer la fin</button></form>
<form method="post" action="/account/keys/rotate"><input type="hidden" name="key_id" value="{id}"><button type="submit" class="secondary small">Renouveler la clé</button></form>
</div></div>"#,
                id = escape(&key.key_id)
            )
        };
        let row = format!(
            "<tr><td data-label=\"Nom\">{name}</td><td data-label=\"Accès\">{access}</td><td data-label=\"Dates\"><div class=\"dates\"><span><b>Créée</b> {created}</span><span><b>Utilisée</b> {used}</span><span><b>Fin</b> {expires}</span></div></td><td data-label=\"État\">{state}</td><td data-label=\"Actions\">{actions}</td></tr>",
            name = escape(if key.name.is_empty() { "clé" } else { &key.name }),
            access = escape(&key_access_label(&key.scope, key.spaces.as_deref())),
            created = format(Some(key.created_at)),
            used = format(key.last_used_at),
            expires = format(key.expires_at),
            state = state,
            actions = actions,
        );
        if revoked || expired {
            history_rows.push_str(&row);
        } else {
            rows.push_str(&row);
        }
    }

    let oauth_rows = app
        .store
        .lock()
        .ok()
        .and_then(|store| store.oauth_grants(&account).ok())
        .unwrap_or_default();
    let mut grants = String::new();
    for (client_id, client_name, scopes, created_at, last_used) in &oauth_rows {
        let format = |value: Option<i64>| {
            value
                .and_then(|at| chrono::DateTime::from_timestamp(at, 0))
                .map(|at| at.with_timezone(&chrono::Local).format("%d/%m/%Y").to_string())
                .unwrap_or_else(|| "—".to_string())
        };
        grants.push_str(&format!(
            r#"<tr><td data-label="Application">{name}</td><td data-label="Droits">{scopes}</td><td data-label="Autorisée le">{created}</td><td data-label="Dernier appel">{used}</td><td data-label="Actions">
<form method="post" action="/account/oauth/revoke" style="display:inline"><input type="hidden" name="client_id" value="{id}"><button type="submit" class="danger small">Retirer l'accès</button></form>
</td></tr>"#,
            name = escape(client_name),
            scopes = escape(&grant_scopes_label(scopes)),
            created = format(Some(*created_at)),
            used = format(*last_used),
            id = escape(client_id)
        ));
    }
    let grants_table = if oauth_rows.is_empty() {
        "<p class=\"muted\">Aucune application connectée pour l'instant. Pour en ajouter une, suivez l'étape 1 plus haut.</p>".to_string()
    } else {
        format!(
            r#"<div class="table-wrap" tabindex="0" role="region" aria-label="Applications OAuth"><table class="cards-table">
<thead><tr><th>Application</th><th>Droits</th><th>Autorisée le</th><th>Dernier appel</th><th>Actions</th></tr></thead>
<tbody>{grants}</tbody>
</table></div>"#
        )
    };

    let admin_user = is_owner(&app, &account);
    let tree = app
        .memory(&account)
        .and_then(|store| store.state().ok())
        .map(|state| crate::ui::TreeData::build(&state, &account));
    let new_key_form = new_key_form(tree.as_ref(), admin_user);
    let keys_head = "<thead><tr><th>Nom</th><th>Accès</th><th>Dates</th><th>État</th><th>Actions</th></tr></thead>";
    let active_table = if rows.is_empty() {
        "<p class=\"muted\">Aucune clé active.</p>".to_string()
    } else {
        format!("<div class=\"table-wrap\" tabindex=\"0\" role=\"region\" aria-label=\"Clés API\"><table class=\"keys-table cards-table\">{keys_head}<tbody>{rows}</tbody></table></div>")
    };
    let history = if history_rows.is_empty() {
        String::new()
    } else {
        let count = history_rows.matches("<tr>").count();
        format!(
            "<details class=\"key-history\" id=\"historique-cles\"><summary>Historique : {count} {}</summary><div class=\"table-wrap\" tabindex=\"0\" role=\"region\" aria-label=\"Clés révoquées ou expirées\"><table class=\"keys-table cards-table\">{keys_head}<tbody>{history_rows}</tbody></table></div></details>",
            if count == 1 { "clé révoquée ou expirée" } else { "clés révoquées ou expirées" }
        )
    };
    format!(
        r#"<div class="card" id="cles-api">
  <h2>Clés pour vos assistants</h2>
  <p>Une clé est un mot de passe long, réservé aux applications : assistants (Claude, ChatGPT…), applications de bureau, scripts. Elle donne accès à votre mémoire sans passer par cette page, et elle n'est affichée qu'une fois, à sa création. Pour la plupart des assistants, la connexion par autorisation (étape 1 ci-dessus) est plus simple.</p>
  {active_table}
  {history}
  {new_key_form}
</div>

<div class="card" id="applications">
  <h2>Applications connectées</h2>
  <p>Les applications qui utilisent la page de connexion d'Arcula apparaissent ici avec les droits que vous leur avez accordés.</p>
  {grants_table}
</div>"#
    )
}

/// Les droits d'une application connectée, en français : « read write deposit » devient
/// « lire, écrire, déposer » ; « health:<espace> » devient un dépôt de relevés de bien-être.
pub(crate) fn grant_scopes_label(scopes: &str) -> String {
    let mut parts: Vec<String> = Vec::new();
    for scope in scopes.split_whitespace() {
        let part = match scope {
            "read" => "lire".to_string(),
            "write" => "écrire".to_string(),
            "deposit" => "déposer".to_string(),
            "health" => "déposer des relevés de bien-être".to_string(),
            other => match other.strip_prefix("health:") {
                Some(space) if !space.is_empty() => {
                    format!("déposer des relevés de bien-être (espace {space})")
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

fn key_access_label(scope: &str, spaces: Option<&str>) -> String {
    if scope == "admin" {
        return "Administration".to_string();
    }
    if scope == "health" {
        return "Dépôt de relevés de bien-être".to_string();
    }
    match spaces {
        None => "Toute la mémoire".to_string(),
        Some(list) => {
            let entries: Vec<&str> = list.split(',').filter(|e| !e.is_empty()).collect();
            let read_only = !entries.is_empty() && entries.iter().all(|e| e.ends_with(":read"));
            let count = plural(entries.len(), "espace", "espaces");
            if read_only { format!("Lecture seule · {count}") } else { count }
        }
    }
}

fn new_key_form(tree: Option<&crate::ui::TreeData>, admin: bool) -> String {
    let picker = tree.map(|t| t.checklist()).unwrap_or_default();
    let admin_option = if admin {
        "<label><input type=\"checkbox\" name=\"admin\" value=\"yes\"> Clé d'administration (pour les outils d'exploitation du serveur, sans accès aux notes)</label>"
    } else {
        ""
    };
    format!(
        r#"<h3>Nouvelle clé</h3>
  <form method="post" action="/account/keys">
    <label for="name">Nom de la clé <span class="muted">(par exemple « Assistant du bureau », « Téléphone »)</span></label>
    <input type="text" id="name" name="name" required>
    <fieldset><legend>Ce que la clé peut voir</legend>
      <label><input type="radio" name="access" id="access-all" value="all" checked> Toute ma mémoire</label>
      <label><input type="radio" name="access" id="access-some" value="some"> Seulement certains espaces</label>
      <div class="picker">
        <label><input type="checkbox" name="subs" value="1" checked> Inclure aussi les sous-espaces</label>
        {picker}
      </div>
    </fieldset>
    <fieldset><legend>Ce que la clé peut faire</legend>
      <label><input type="radio" name="rights" value="rw" checked> Lire et écrire</label>
      <label><input type="radio" name="rights" value="ro"> Lecture seule</label>
    </fieldset>
    {admin_option}
    <label for="expiry">Durée de validité</label>
    <select id="expiry" name="expiry"><option value="never">Illimitée</option><option value="30">30 jours</option><option value="90">90 jours</option><option value="365">1 an</option></select>
    <button type="submit">Créer la clé</button>
  </form>"#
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
    if !csrf_ok(&headers, &form.csrf) {
        return (StatusCode::FORBIDDEN, page("Sécurité", "<h1>Session expirée</h1><p>Votre session est ancienne. <a href=\"/\">Reconnectez-vous</a>, puis réessayez.</p>")).into_response();
    }
    let Some(account) = current_account(&app, &headers) else {
        return Redirect::to("/").into_response();
    };
    let email = form.email.trim().to_lowercase();
    if !email.is_empty() && !valid_email(&email) {
        return bad_request("Cette adresse e-mail n'est pas valide.");
    }
    let hash = match app.store.read().password_hash(&account) {
        Ok(Some(hash)) => hash,
        Ok(None) => return bad_request("Définissez d'abord un mot de passe pour ce compte."),
        Err(_) => return unavailable(),
    };
    if !verify_password(&form.password, &hash) {
        return bad_request("Mot de passe actuel incorrect.");
    }
    let store = match app.store.lock() {
        Ok(store) => store,
        Err(_) => return unavailable(),
    };
    if store
        .set_email(&account, (!email.is_empty()).then_some(email.as_str()))
        .is_err()
    {
        return unavailable();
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
    if !csrf_ok(&headers, &form.csrf) {
        return (StatusCode::FORBIDDEN, page("Sécurité", "<h1>Session expirée</h1><p>Votre session est ancienne. <a href=\"/\">Reconnectez-vous</a>, puis réessayez.</p>")).into_response();
    }
    let Some(account) = current_account(&app, &headers) else {
        return Redirect::to("/").into_response();
    };
    if form.new.len() < 10 {
        return bad_request("Le nouveau mot de passe doit faire au moins 10 caractères.");
    }
    if form.new != form.confirm {
        return bad_request("Les deux mots de passe ne correspondent pas.");
    }
    let token = session_token(&headers).unwrap_or_default();
    let store = match app.store.lock() {
        Ok(store) => store,
        Err(_) => return unavailable(),
    };
    if let Ok(Some(hash)) = store.password_hash(&account) {
        if !verify_password(&form.current, &hash) {
            return bad_request("Mot de passe actuel incorrect.");
        }
    }
    let Some(hash) = hash_password(&form.new) else {
        return unavailable();
    };
    if store.set_password(&account, &hash).is_err() {
        return unavailable();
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
    let pairs = crate::ui::form_pairs(&body);
    let one = |name: &str| -> &str {
        pairs.iter().find(|(key, _)| key == name).map(|(_, value)| value.as_str()).unwrap_or("")
    };
    if !csrf_ok(&headers, one("csrf")) {
        return (StatusCode::FORBIDDEN, page("Sécurité", "<h1>Session expirée</h1><p>Votre session est ancienne. <a href=\"/\">Reconnectez-vous</a>, puis réessayez.</p>")).into_response();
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
    let key_html = key_block(&account, &key, &address, "clé API");
    let body = format!(
        r#"<h1>Clé créée</h1><p>{name}</p>{key_html}<p><a href="/connexions#cles-api">Retour à mes clés</a></p>"#,
        name = escape(name)
    );
    page("Clé créée", &body).into_response()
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
    if !csrf_ok(&headers, &form.csrf) {
        return (StatusCode::FORBIDDEN, page("Sécurité", "<h1>Session expirée</h1><p>Votre session est ancienne. <a href=\"/\">Reconnectez-vous</a>, puis réessayez.</p>")).into_response();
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
    if !csrf_ok(&headers, &form.csrf) {
        return (StatusCode::FORBIDDEN, page("Sécurité", "<h1>Session expirée</h1><p>Votre session est ancienne. <a href=\"/\">Reconnectez-vous</a>, puis réessayez.</p>")).into_response();
    }

    let Some(account) = current_account(&app, &headers) else {
        return Redirect::to("/").into_response();
    };
    let expires_at = if form.date.is_empty() {
        None
    } else {
        let typed = form.date.trim();
        let parsed = chrono::NaiveDate::parse_from_str(typed, "%d/%m/%Y").or_else(|_| chrono::NaiveDate::parse_from_str(typed, "%Y-%m-%d"));
        match parsed {
            Ok(date) => date
                .and_hms_opt(23, 59, 59)
                .and_then(|naive| naive.and_local_timezone(chrono::Local).single())
                .map(|at| at.timestamp()),
            Err(_) => None,
        }
    };
    if let Ok(store) = app.store.lock() {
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
    if !csrf_ok(&headers, &form.csrf) {
        return (StatusCode::FORBIDDEN, page("Sécurité", "<h1>Session expirée</h1><p>Votre session est ancienne. <a href=\"/\">Reconnectez-vous</a>, puis réessayez.</p>")).into_response();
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
    let key_html = key_block(&account, &key, &address, "nouvelle clé");
    let body = format!(
        r#"<h1>Nouvelle clé</h1><p>{name} — l'ancienne reste active jusqu'à sa révocation ou sa date de fin.</p>{key_html}<p><a href="/connexions#cles-api">Retour à Connexions</a></p>"#,
        name = escape(&name)
    );
    page("Nouvelle clé", &body).into_response()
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
            if let Ok(store) = app.store.lock() {
                let _ = store.set_totp_secret(&account, &secret);
            }
            secret
        }
    };
    let url = format!("otpauth://totp/Arcula:{account}?secret={secret}&issuer=Arcula");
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
    if let Ok(store) = app.store.lock() {
        let _ = store.confirm_totp(&account);
    }
    Redirect::to("/account").into_response()
}

pub async fn setup_page(State(app): State<App>, headers: HeaderMap) -> Response {
    let Some(account) = current_account(&app, &headers) else {
        return Redirect::to("/").into_response();
    };
    let _ = account;
    let chosen = ensure_storage(&app).unwrap_or_default();
    let body = format!(
        r#"<h1>Mise en place</h1>
<p class="muted">Choisissez où vit votre mémoire. Vous pourrez en ajouter d'autres plus tard.</p>

<form method="post" action="/setup">
<div class="bento">
  <label class="bento-card bento-wide {sqlite_class}">
    <input type="radio" name="storage" value="sqlite" {sqlite_checked}>
    <strong>SQLite <span class="badge">Recommandé</span></strong>
    <p>Une base de données dans le dossier de l'application.</p>
    <ul class="pros">
      <li>Tout fonctionne : tableaux de bord, bases, historique.</li>
      <li>Disponible dès le redémarrage, sans manipulation.</li>
      <li>Rapide.</li>
    </ul>
    <ul class="cons">
      <li>Fichier en clair sur la machine. Protégez le disque : FileVault, BitLocker ou LUKS2.</li>
    </ul>
  </label>

  <div class="bento-card">
    <label><input type="radio" name="storage" value="sqlcipher" {cipher_checked}> <strong>SQLCipher</strong></label>
    <p>La même base, chiffrée par une phrase de passe.</p>
    <ul class="pros"><li>Chiffrée sur la machine.</li><li>Tout fonctionne.</li></ul>
    <ul class="cons"><li>Verrouillée après chaque redémarrage : les assistants n'ont plus de mémoire tant que vous ne l'avez pas déverrouillée.</li><li>Phrase de passe perdue = données perdues sans la clé de récupération.</li></ul>
    <label for="passphrase">Phrase de passe (10 caractères minimum)</label>
    <input type="password" id="passphrase" name="passphrase" autocomplete="new-password">
    <label for="cipher-confirm">Confirmer</label>
    <input type="password" id="cipher-confirm" name="confirm" autocomplete="new-password">
    <p><label><input type="checkbox" name="accept" value="yes"> Je comprends que la mémoire sera verrouillée après chaque redémarrage.</label></p>
  </div>

  <div class="bento-card disabled">
    <strong>Dossier sur ce serveur</strong>
    <p>Des fichiers Markdown, lisibles dans Obsidian ou un dossier synchronisé (Drive, OneDrive, iCloud, Syncthing).</p>
    <ul class="pros"><li>Lisible et modifiable partout.</li><li>Synchronisable avec votre cloud.</li></ul>
    <ul class="cons"><li>En clair ; le service cloud voit vos notes.</li><li>Sans tableaux de bord ni bases.</li><li>Historique seulement avec git.</li></ul>
    <p class="soon">Dans la prochaine version</p>
  </div>

  <div class="bento-card disabled">
    <strong>Google Docs (Gemini, NotebookLM)</strong>
    <p>Un Doc et des Sheets tenus à jour dans votre Drive.</p>
    <p class="soon">Bientôt</p>
  </div>
</div>
<p><button type="submit">Continuer</button></p>
</form>"#,
        sqlite_class = if chosen == "sqlcipher" { "" } else { "chosen" },
        sqlite_checked = if chosen == "sqlcipher" { "" } else { "checked" },
        cipher_checked = if chosen == "sqlcipher" { "checked" } else { "" },
    );
    page("Mise en place", &body).into_response()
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
    if !csrf_ok(&headers, &form.csrf) {
        return (StatusCode::FORBIDDEN, page("Sécurité", "<h1>Session expirée</h1><p>Votre session est ancienne. <a href=\"/\">Reconnectez-vous</a>, puis réessayez.</p>"))
            .into_response();
    }
    let Some(account) = current_account(&app, &headers) else {
        return Redirect::to("/").into_response();
    };
    match form.storage.as_str() {
        "sqlite" => {
            if let Ok(store) = app.store.lock() {
                let _ = store.set_setting("storage", "sqlite");
            }
            Redirect::to("/import").into_response()
        }
        "sqlcipher" => {
            if form.accept.as_deref() != Some("yes") {
                return bad_request(
                    "Il faut confirmer que la mémoire sera verrouillée après chaque redémarrage.",
                );
            }
            if form.passphrase.len() < 10 || form.passphrase != form.confirm {
                return bad_request("Phrase de passe trop courte ou différente de la confirmation.");
            }
            let recovery = crate::keyring::new_recovery_key();
            let Some((keyring, db_key)) = crate::keyring::Keyring::create(&form.passphrase, &recovery) else {
                return unavailable();
            };
            let Some(store) = app.memory(&account) else {
                return unavailable();
            };
            let dir = app.accounts_dir.join(&account);
            let plain = dir.join("arcula.db");
            let cipher = dir.join("arcula.db.cipher");
            let backup = dir.join("arcula.db.plain-backup");
            let expected = store.events().map(|events| events.len()).unwrap_or(0);
            let _ = std::fs::remove_file(&cipher);
            let _ = std::fs::remove_file(&backup);
            if store.export_encrypted(&cipher, &db_key).is_err() {
                return unavailable();
            }
            drop(store);
            if std::fs::rename(&plain, &backup).is_err()
                || std::fs::rename(&cipher, &plain).is_err()
            {
                return unavailable();
            }
            if keyring.save(&dir).is_err() {
                let _ = std::fs::rename(&backup, &plain);
                return unavailable();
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
                return unavailable();
            }
            if let Ok(mut keys) = app.unlock_keys.lock() {
                keys.insert(account.clone(), db_key.clone());
            }
            if let Ok(store) = app.store.lock() {
                let _ = store.set_setting("storage", "sqlcipher");
            }
            let positions = challenge_positions();
            if let Ok(mut pending) = app.pending_recovery.lock() {
                pending.insert(account.clone(), (recovery.clone(), positions.clone()));
            }
            let body = recovery_panel(&account, &recovery, &positions, "/setup/recovery-ack", "/import", "");
            page("Clé de récupération", &body).into_response()
        }
        _ => {
            // Resubmitting the page without picking a storage must not fail
            // when a storage is already in place.
            if !ensure_storage(&app).unwrap_or_default().is_empty() {
                return Redirect::to("/import").into_response();
            }
            bad_request("Ce stockage arrive dans la prochaine version.")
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
            r#"<label for="c{order}">Caractère n°{order} (groupe {group})</label>
<input type="text" id="c{order}" name="c{order}" maxlength="1" size="2" required autocomplete="off">
"#,
            order = order + 1,
            group = group
        ));
        let _ = character;
    }
    let error_line = if error.is_empty() {
        String::new()
    } else {
        format!(r#"<p class="warn">{}</p>"#, escape(error))
    };
    let body_text = format!(
        "Arcula — clé de récupération\nCompte : {account}\n\n{recovery}\n\nSans cette clé, si la machine ou sa puce change, vos données sont perdues. Personne, pas même nous, ne peut les récupérer."
    );
    format!(
        r#"<h1>Votre clé de récupération</h1>
<p class="warn"><strong>Sans cette clé, si la machine ou sa puce change, vos données sont perdues. Personne, pas même nous, ne peut les récupérer.</strong></p>
<pre>{display}</pre>
<p>Le fichier a été téléchargé automatiquement.</p>
<p><a id="download-again" href="/storage">Télécharger à nouveau</a></p>
{error_line}
<form method="post" action="{action}">
  <input type="hidden" name="next" value="{next}">
  <p>Recopiez les quatre caractères surlignés : c'est la seule vérification qui prouve que vous avez bien noté la clé.</p>
  {fields}
  <p><label><input type="checkbox" name="ack" value="yes" required> Je l'ai rangée en lieu sûr (gestionnaire de mots de passe ou papier).</label></p>
  <button type="submit">Continuer</button>
</form>
<script>
(function () {{
  var text = {body_js};
  function save() {{
    var blob = new Blob([text], {{ type: "text/plain" }});
    var a = document.createElement("a");
    a.href = URL.createObjectURL(blob);
    a.download = "arcula-cle-recuperation.txt";
    document.body.appendChild(a); a.click();
    setTimeout(function () {{ URL.revokeObjectURL(a.href); a.remove(); }}, 1000);
  }}
  window.addEventListener("load", save);
  document.getElementById("download-again").addEventListener("click", function (event) {{ event.preventDefault(); save(); }});
}})();
</script>"#,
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
    if !csrf_ok(&headers, &form.csrf) {
        return (StatusCode::FORBIDDEN, page("Sécurité", "<h1>Session expirée</h1><p>Votre session est ancienne. <a href=\"/\">Reconnectez-vous</a>, puis réessayez.</p>"))
            .into_response();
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
        return bad_request("Aucune clé de récupération n'attend d'être vérifiée.");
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
            &account,
            &recovery,
            &positions,
            "/setup/recovery-ack",
            ack_next(&form.next),
            "Ces quatre caractères ne correspondent pas à la clé. Vérifiez votre copie et réessayez.",
        );
        return (StatusCode::BAD_REQUEST, page("Clé de récupération", &body)).into_response();
    }
    if form.ack.as_deref() == Some("yes") {
        if let Ok(store) = app.store.lock() {
            let _ = store.set_setting(&format!("recovery_key_acked:{account}"), "yes");
        }
    }
    if let Ok(mut pending) = app.pending_recovery.lock() {
        pending.remove(&account);
    }
    Redirect::to(ack_next(&form.next)).into_response()
}

pub async fn storage_recovery_page(State(app): State<App>, headers: HeaderMap) -> Response {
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
    let body = r#"<h1>Clé de récupération</h1>
<p>La clé de récupération ouvre la mémoire chiffrée si la phrase de passe est perdue et si la puce TPM change. La régénérer rend l'ancienne clé définitivement inutilisable.</p>
<div class="card">
  <h2>Régénérer la clé</h2>
  <p class="muted">Entrez la phrase de passe actuelle (ou l'ancienne clé de récupération). Une nouvelle clé sera affichée une seule fois et téléchargée.</p>
  <form method="post" action="/storage/recovery">
    <label for="secret">Phrase de passe ou ancienne clé</label>
    <input type="password" id="secret" name="secret" required autocomplete="current-password">
    <p><label><input type="checkbox" name="confirm" value="yes" required> Je comprends que l'ancienne clé ne fonctionnera plus.</label></p>
    <button type="submit">Régénérer la clé</button>
  </form>
</div>
<p><a href="/storage">Retour au stockage</a></p>"#;
    page("Clé de récupération", body).into_response()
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
    if !csrf_ok(&headers, &form.csrf) {
        return (StatusCode::FORBIDDEN, page("Sécurité", "<h1>Session expirée</h1><p>Votre session est ancienne. <a href=\"/\">Reconnectez-vous</a>, puis réessayez.</p>")).into_response();
    }
    let Some(account) = current_account(&app, &headers) else {
        return Redirect::to("/").into_response();
    };
    if !is_owner(&app, &account) || form.confirm.as_deref() != Some("yes") {
        return StatusCode::FORBIDDEN.into_response();
    }
    let dir = app.accounts_dir.join(&account);
    let Some(mut keyring) = crate::keyring::Keyring::load(&dir) else {
        return bad_request("Cette mémoire n'est pas chiffrée.");
    };
    let Some(key) = keyring.unwrap_with(form.secret.trim()) else {
        return bad_request("Phrase de passe ou clé de récupération incorrecte.");
    };
    let recovery = crate::keyring::new_recovery_key();
    if !keyring.replace_recovery(&recovery, &key) || keyring.save(&dir).is_err() {
        return unavailable();
    }
    let positions = challenge_positions();
    if let Ok(mut pending) = app.pending_recovery.lock() {
        pending.insert(account.clone(), (recovery.clone(), positions.clone()));
    }
    let body = recovery_panel(&account, &recovery, &positions, "/setup/recovery-ack", "/storage", "");
    page("Nouvelle clé de récupération", &body).into_response()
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
    if !csrf_ok(&headers, &form.csrf) {
        return (StatusCode::FORBIDDEN, page("Sécurité", "<h1>Session expirée</h1><p>Votre session est ancienne. <a href=\"/\">Reconnectez-vous</a>, puis réessayez.</p>")).into_response();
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
    if let Ok(store) = app.store.lock() {
        let _ = store.set_setting("storage", "sqlite");
    }
    Redirect::to("/storage").into_response()
}

pub async fn unlock_page(State(app): State<App>, headers: HeaderMap) -> Response {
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
        r#"<h1>Mémoire verrouillée</h1>
<p>Cette mémoire est chiffrée. Entrez la phrase de passe ou la clé de récupération pour la déverrouiller.</p>
<form method="post" action="/unlock">
  <div class="card">
    <label for="secret">Phrase de passe ou clé de récupération</label>
    <input type="password" id="secret" name="secret" required autocomplete="current-password">
    <button type="submit">Déverrouiller</button>
  </div>
</form>
<p class="muted">Compte : {account}</p>"#,
        account = escape(&account)
    );
    page("Mémoire verrouillée", &body).into_response()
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
    if !csrf_ok(&headers, &form.csrf) {
        return (StatusCode::FORBIDDEN, page("Sécurité", "<h1>Session expirée</h1><p>Votre session est ancienne. <a href=\"/\">Reconnectez-vous</a>, puis réessayez.</p>"))
            .into_response();
    }
    let Some(account) = current_account(&app, &headers) else {
        return Redirect::to("/").into_response();
    };
    let dir = app.accounts_dir.join(&account);
    let Some(keyring) = crate::keyring::Keyring::load(&dir) else {
        return bad_request("Cette mémoire n'est pas chiffrée.");
    };
    let Some(key) = keyring.unwrap_with(form.secret.trim()) else {
        return bad_request("Phrase de passe ou clé de récupération incorrecte.");
    };
    if arcula_core::Store::open_with_key(dir.join("arcula.db"), &key).is_err() {
        return bad_request("Impossible d'ouvrir la mémoire avec cette clé.");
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
    let tree = crate::ui::TreeData::build(&state, &account);
    let known = state.spaces.contains_key(&(account.clone(), space.clone()))
        || state
            .notes
            .values()
            .any(|note| note.account == account && note.space == space);
    if !known {
        let content = "<h1>Espace introuvable</h1><div class=\"empty\">Cet espace n'existe pas ou a été retiré. Choisissez un autre espace dans l'arbre.</div><p><a class=\"btn\" href=\"/app\">Retour à la mémoire</a></p>";
        return (
            StatusCode::NOT_FOUND,
            page("Espace introuvable", &crate::ui::memory_layout(&tree, None, content)),
        )
            .into_response();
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

    let mut content = String::from("<p class=\"crumbs\"><a href=\"/app\">Mémoire</a>");
    for ancestor in tree.ancestors(&space) {
        content.push_str(&format!(
            " › <a href=\"/app/space/{}\">{}</a>",
            crate::ui::enc(&ancestor),
            escape(tree.label(&ancestor))
        ));
    }
    content.push_str("</p>");
    content.push_str(&format!("<h1>{}</h1>", escape(tree.label(&space))));
    let mut facts = vec![plural(stats.active, "note active", "notes actives")];
    if stats.replaced > 0 {
        facts.push(plural(stats.replaced, "version remplacée", "versions remplacées"));
    }
    if stats.retracted > 0 {
        facts.push(plural(stats.retracted, "note retirée", "notes retirées"));
    }
    content.push_str(&format!("<p class=\"muted\">{}</p>", facts.join(" · ")));

    let kids = tree.children_of(&space);
    if !kids.is_empty() {
        content.push_str("<h2>Sous-espaces</h2><div class=\"chips\">");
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
        ("", "Tout".to_string()),
        ("note", format!("Notes {}", stats.notes)),
        ("todo", format!("À faire {}", stats.todo)),
        ("instructions", format!("Instructions {}", stats.instructions)),
        ("etat", format!("États {}", stats.etat)),
        ("reve", format!("Rêves {}", stats.reve)),
        ("sante", format!("Données de santé {}", stats.sante)),
    ];
    if !pinned.is_empty() {
        content.push_str(&format!(
            "<details class=\"pinned\" id=\"pinned\" open><summary>Épinglées <span class=\"count\">{}</span></summary><ul class=\"notes pins\">",
            pinned.len()
        ));
        for note in &pinned {
            content.push_str(&format!(
                "<li><div><a href=\"/app/note/{space_enc}/{id}\">{title}</a><span class=\"excerpt\">{preview}</span></div>{form}</li>",
                space_enc = crate::ui::enc(&space),
                id = crate::ui::enc(&note.id),
                title = escape(&note.title),
                preview = escape(&excerpt(&note.body)),
                form = pin_form(&space, &note.id, false, "space", &csrf),
            ));
        }
        content.push_str("</ul></details><script>(function(){var d=document.getElementById('pinned');if(!d)return;var k='arcula.pinned.open';try{if(localStorage.getItem(k)==='0')d.open=false;d.addEventListener('toggle',function(){localStorage.setItem(k,d.open?'1':'0')});}catch(e){}})();</script>");
    }
    content.push_str("<h2>Notes</h2><div class=\"chips\">");
    for (kind, label) in filters {
        let href = if kind.is_empty() { base.clone() } else { format!("{base}?type={kind}") };
        let current = if kind == wanted { " aria-current=\"true\"" } else { "" };
        content.push_str(&format!("<a class=\"chip\" href=\"{href}\"{current}>{label}</a>"));
    }
    content.push_str("</div>");
    if notes.is_empty() && !pinned.is_empty() && wanted.is_empty() {
        // Everything is pinned: the block above is the whole list.
    } else if notes.is_empty() {
        content.push_str(if wanted.is_empty() {
            "<div class=\"empty\">Aucune note dans cet espace pour l'instant. Elles apparaîtront ici dès que votre assistant en écrira.</div>"
        } else {
            "<div class=\"empty\">Aucune note de ce type dans cet espace. Choisissez « Tout » pour tout voir.</div>"
        });
    } else {
        content.push_str("<ul class=\"notes\">");
        for note in notes.iter().take(500) {
            content.push_str(&note_item(&tree, note, false));
        }
        content.push_str("</ul>");
        if notes.len() > 500 {
            content.push_str("<p class=\"muted\">Les 500 notes les plus récentes sont affichées. Utilisez la recherche pour trouver les autres.</p>");
        }
    }
    page(tree.label(&space), &crate::ui::memory_layout(&tree, Some(&space), &content)).into_response()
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
    let Some(note) = state.note(&account, &space, &id) else {
        let content = "<h1>Note introuvable</h1><div class=\"empty\">Cette note n'existe pas ou a été retirée. Retrouvez-la avec la recherche ou depuis l'arbre des espaces.</div><p><a class=\"btn\" href=\"/app\">Retour à la mémoire</a></p>";
        return (
            StatusCode::NOT_FOUND,
            page("Note introuvable", &crate::ui::memory_layout(&tree, None, content)),
        )
            .into_response();
    };
    let mut content = String::from("<p class=\"crumbs\"><a href=\"/app\">Mémoire</a>");
    for ancestor in tree.ancestors(&space) {
        content.push_str(&format!(
            " › <a href=\"/app/space/{}\">{}</a>",
            crate::ui::enc(&ancestor),
            escape(tree.label(&ancestor))
        ));
    }
    content.push_str(&format!(
        " › <a href=\"/app/space/{}\">{}</a></p>",
        crate::ui::enc(&space),
        escape(tree.label(&space))
    ));
    let status = match note.status {
        arcula_core::NoteStatus::Active => "active",
        arcula_core::NoteStatus::Replaced => "remplacée par une version plus récente",
        arcula_core::NoteStatus::Retracted => "retirée",
        arcula_core::NoteStatus::Confirmed => "état confirmé",
    };
    content.push_str(&format!(
        "<h1>{}</h1><p class=\"muted\">Version {} · {} · modifiée le {}</p>",
        escape(&note.title),
        note.version,
        status,
        when(note.updated_at)
    ));
    if is_live(note) {
        content.push_str(&pin_form(&space, &id, !note.pinned, "note", &csrf_token(&headers)));
    }
    if !note.tags.is_empty() {
        content.push_str("<div class=\"chips\">");
        for tag in &note.tags {
            content.push_str(&format!("<span class=\"chip\">{}</span>", escape(tag)));
        }
        content.push_str("</div>");
    }
    content.push_str(&format!("<pre class=\"note\">{}</pre>", escape(&note.body)));
    content.push_str("<h2>Historique</h2>");
    if note.history.is_empty() {
        content.push_str("<p class=\"muted\">Cette note n'a pas été modifiée depuis sa création.</p>");
    } else {
        content.push_str("<ul class=\"history\">");
        for version in note.history.iter().rev().take(50) {
            content.push_str(&format!(
                "<li>Version {} — {} — {}</li>",
                version.version,
                when(version.at),
                escape(&version.title)
            ));
        }
        content.push_str("</ul>");
    }
    content.push_str(&format!(
        "<p><a class=\"btn quiet\" href=\"/app/space/{}\">Retour à l'espace</a></p>",
        crate::ui::enc(&space)
    ));
    page(&note.title, &crate::ui::memory_layout(&tree, Some(&space), &content)).into_response()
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
    let needle = query.q.trim().to_lowercase();
    let mut hits: Vec<&arcula_core::Note> = Vec::new();
    if !needle.is_empty() {
        for note in state.notes.values() {
            if note.account != account || note.status == arcula_core::NoteStatus::Retracted {
                continue;
            }
            let haystack = format!("{} {} {}", note.title, note.body, note.tags.join(" ")).to_lowercase();
            if haystack.contains(&needle) {
                hits.push(note);
            }
        }
    }
    hits.sort_by(|a, b| b.updated_at.cmp(&a.updated_at));
    let mut content = String::from("<h1>Recherche</h1>");
    if needle.is_empty() {
        content.push_str("<div class=\"empty\">Tapez un mot dans la barre de recherche en haut de la page : titres, textes et tags sont fouillés.</div>");
    } else {
        content.push_str(&format!(
            "<p class=\"muted\">{} pour « {} »</p>",
            plural(hits.len(), "résultat", "résultats"),
            escape(query.q.trim())
        ));
        if hits.is_empty() {
            content.push_str("<div class=\"empty\">Aucune note ne correspond. Essayez un mot plus court ou une autre orthographe.</div>");
        } else {
            content.push_str("<ul class=\"notes\">");
            for note in hits.iter().take(200) {
                content.push_str(&format!(
                    "<li><a href=\"/app/note/{}/{}\">{}</a><span class=\"excerpt\">{} · {}</span><span class=\"excerpt\">{}</span></li>",
                    crate::ui::enc(&note.space),
                    crate::ui::enc(&note.id),
                    escape(&note.title),
                    escape(tree.label(&note.space)),
                    when(note.updated_at),
                    escape(&excerpt(&note.body))
                ));
            }
            content.push_str("</ul>");
            if hits.len() > 200 {
                content.push_str("<p class=\"muted\">Les 200 résultats les plus récents sont affichés : précisez votre recherche.</p>");
            }
        }
    }
    page("Recherche", &crate::ui::memory_layout(&tree, None, &content)).into_response()
}

fn french_date(at: i64) -> String {
    let (year, month, day) = crate::civil::civil_from_days(crate::civil::paris_today(at));
    format!("{day:02}/{month:02}/{year}")
}

pub async fn bases_page(State(app): State<App>, headers: HeaderMap) -> Response {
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
    let mut body = String::from("<h1>Tables</h1><ul>");
    let mut bases: Vec<_> = state.live_bases(&account).filter(|b| !state.is_retired(&account, &b.space)).collect();
    bases.sort_by(|a, b| (&a.space, &a.name).cmp(&(&b.space, &b.name)));
    for base in &bases {
        let count = base.active_count();
        let last = base.row_log.iter().map(|row| row.created_at).max().unwrap_or(base.created_at);
        body.push_str(&format!(
            "<li><a href=\"/app/base/{}/{}\">{}</a> <span class=\"muted\">{} · {count} ligne{} · modifiée le {}</span></li>",
            escape(&base.space),
            escape(&base.id),
            escape(&base.name),
            escape(&crate::words::label(&base.space)),
            if count > 1 { "s" } else { "" },
            french_date(last)
        ));
    }
    if bases.is_empty() {
        body.push_str("<li class=\"muted\">Aucune base pour l'instant. Une base range des données en lignes et en colonnes ; elle se crée depuis votre assistant (voir Connexions pour le brancher).</li>");
    }
    body.push_str("</ul><p><a href=\"/app\">Retour à ma mémoire</a></p>");
    page("Tables", &body).into_response()
}

pub async fn dashboards_page(State(app): State<App>, headers: HeaderMap) -> Response {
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
    let broken: Vec<(String, String)> = state
        .broken_dashboards
        .keys()
        .filter(|(acc, _, _)| acc == &account)
        .map(|(_, space, id)| (space.clone(), id.clone()))
        .collect();
    page("Tableaux de bord", &crate::dash_web::home(&app, &account, &broken)).into_response()
}

pub async fn help_page(State(app): State<App>, headers: HeaderMap) -> Response {
    let admin = current_account(&app, &headers).is_some_and(|account| is_owner(&app, &account));
    let version = env!("CARGO_PKG_VERSION");
    let (storage, available) = match app.store.lock() {
        Ok(store) => (crate::admin::storage_name(&store), store.state().is_ok()),
        Err(_) => ("inconnu".to_string(), false),
    };
    let state = if available { "disponible" } else { "verrouillée" };
    let mut guides = String::new();
    for guide in arcula_core::HELP_GUIDES {
        if !admin && guide.id != "nouvel-appareil" {
            continue;
        }
        guides.push_str(&format!(
            "<div class=\"card\"><h2>{title}</h2><ol>{steps}</ol></div>",
            title = escape(guide.title),
            steps = guide
                .steps
                .iter()
                .map(|step| format!("<li>{}</li>", escape(step)))
                .collect::<String>()
        ));
    }
    let body = format!(
        r#"<h1>Aide</h1>
<p>Version {version} · stockage <strong>{storage}</strong> · état <strong>{state}</strong></p>
<div class="card">
  <h2>Brancher un assistant</h2>
  <p>Les étapes pour relier Claude, ChatGPT ou un autre assistant à votre mémoire sont dans le tutoriel <a href="/brancher">Brancher Arcula à votre IA</a>.</p>
</div>
{guides}
<p class="muted">Tout reste sur cette instance. Aucun secret n'apparaît sur cette page.{admin_note}</p>"#,
        storage = escape(&storage),
        admin_note = if admin { "" } else { " Les guides d'administration (sauvegarde, mise à jour, migration) sont réservés aux administrateurs." },
    );
    page("Aide", &body).into_response()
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
        .rp_name("Arcula")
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
    if let Ok(store) = app.store.lock() {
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
    if !csrf_ok(&headers, &form.csrf) {
        return (StatusCode::FORBIDDEN, page("Sécurité", "<h1>Session expirée</h1><p>Votre session est ancienne. <a href=\"/\">Reconnectez-vous</a>, puis réessayez.</p>")).into_response();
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
    if !csrf_ok(&headers, &form.csrf) {
        return (StatusCode::FORBIDDEN, page("Sécurité", "<h1>Session expirée</h1><p>Votre session est ancienne. <a href=\"/\">Reconnectez-vous</a>, puis réessayez.</p>")).into_response();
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
                "<h1>Invitation créée</h1><p>Lien à transmettre à la personne (valable 7 jours, une seule fois) :</p><pre>{}</pre><p><a href=\"/users\">Utilisateurs</a></p>",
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
    if !csrf_ok(&headers, &form.csrf) {
        return (StatusCode::FORBIDDEN, page("Sécurité", "<h1>Session expirée</h1><p>Votre session est ancienne. <a href=\"/\">Reconnectez-vous</a>, puis réessayez.</p>")).into_response();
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
        "<h1>Invitation créée</h1><p>Lien à transmettre :</p><pre>{}/join?token={}</pre><p><a href=\"/users\">Utilisateurs</a></p>",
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
}

pub async fn join_page(
    State(app): State<App>,
    axum::extract::Query(params): axum::extract::Query<std::collections::HashMap<String, String>>,
) -> Response {
    let token = params.get("token").cloned().unwrap_or_default();
    if token.is_empty() {
        return bad_request("Lien d'invitation incomplet.");
    }
    let body = format!(
        r#"<h1>Rejoindre cette mémoire</h1>
<p>Choisissez votre identifiant et votre mot de passe. Vos notes resteront séparées de celles des autres comptes.</p>
<form method="post" action="/join">
  <input type="hidden" name="token" value="{token}">
  <div class="card">
    <label for="account">Identifiant</label>
    <input type="text" id="account" name="account" required pattern="[a-z0-9][a-z0-9._-]{{1,40}}">
    <label for="password">Mot de passe (10 caractères minimum)</label>
    <input type="password" id="password" name="password" required minlength="10">
    <label for="confirm">Confirmer</label>
    <input type="password" id="confirm" name="confirm" required minlength="10">
    <button type="submit">Créer mon compte</button>
  </div>
</form>"#,
        token = escape(&token)
    );
    page_public("Invitation", &body).into_response()
}

pub async fn join_submit(
    State(app): State<App>,
    Form(form): Form<JoinForm>,
) -> Response {
    let account = form.account.trim().to_lowercase();
    if !valid_account(&account) {
        return bad_request("Identifiant invalide.");
    }
    if form.password.len() < 10 || form.password != form.confirm {
        return bad_request("Mot de passe trop court ou différent de la confirmation.");
    }
    let Some(hash) = hash_password(&form.password) else {
        return unavailable();
    };
    {
        let store = match app.store.lock() {
            Ok(store) => store,
            Err(_) => return unavailable(),
        };
        if !store.consume_invite(&form.token, &account).unwrap_or(false) {
            return bad_request("Invitation inconnue, déjà utilisée ou expirée.");
        }
        if store.create_account(&account, None).is_err() {
            return bad_request("Cet identifiant est déjà pris.");
        }
        if store.set_password(&account, &hash).is_err() {
            return unavailable();
        }
    }
    Redirect::to("/").into_response()
}

pub async fn providers_page(State(app): State<App>, headers: HeaderMap) -> Response {
    let Some(account) = current_account(&app, &headers) else {
        return Redirect::to("/").into_response();
    };
    if !is_owner(&app, &account) {
        return crate::ui::forbidden("Fournisseurs");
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
<form method="post" action="/providers/test" class="prov-test" style="display:inline"><input type="hidden" name="id" value="{id}"><button type="submit">Tester</button></form>
<form method="post" action="/providers/delete" style="display:inline"><input type="hidden" name="id" value="{id}"><button type="submit" class="danger small">Supprimer</button></form>
</td></tr>"#,
            name = escape(name),
            model = escape(model),
            base_url = escape(base_url),
            state = escape(state),
            error = escape(error.as_deref().unwrap_or("—")),
            id = escape(id)
        ));
    }
    let body = format!(
        r#"<h1>Fournisseurs d'IA</h1>
<p>Utilisés par le ménage automatique et, plus tard, par d'autres fonctions. La clé est chiffrée sur l'instance et n'est jamais réaffichée.</p>
<div class="card">
  <h2>Configurés</h2>
  <div class="table-wrap" tabindex="0" role="region" aria-label="Tableau"><table border="1" cellpadding="6"><tr><th>Nom</th><th>Modèle</th><th>Adresse</th><th>État</th><th>Dernière erreur</th><th>Actions</th></tr>{rows}</table></div>
  <p><button type="button" id="prov-open">Ajouter un fournisseur</button></p>
</div>
<dialog id="prov-dialog">
  <form method="post" action="/providers/add" id="prov-form">
    <h2>Ajouter un fournisseur</h2>
    <label for="name">Nom</label><input type="text" id="name" name="name" required autocomplete="off" placeholder="Mon fournisseur">
    <label for="base_url">Adresse du service</label><input type="text" id="base_url" name="base_url" required autocomplete="off" spellcheck="false" placeholder="https://exemple.tld/v1">
    <label for="kind">Type de service</label>
    <select id="kind" name="kind"><option value="auto">Détection automatique</option><option value="openai">Compatible OpenAI (OpenRouter, Ollama, LM Studio, vLLM…)</option><option value="anthropic">Anthropic</option></select>
    {secret_field}
    <label for="model">Modèle</label>
    <input type="text" id="model" name="model" list="prov-models" required autocomplete="off" spellcheck="false" placeholder="Choisir dans la liste ou saisir un nom">
    <datalist id="prov-models"></datalist>
    <p id="prov-status" class="muted" role="status" aria-live="polite">La liste des modèles se charge dès que l'adresse et la clé sont saisies.</p>
    <p><button type="submit">Enregistrer</button> <button type="button" class="secondary" id="prov-close">Annuler</button></p>
  </form>
</dialog>
<p><a href="/settings">Paramètres</a></p>
<script>
(function () {{
  var dialog = document.getElementById("prov-dialog");
  var form = document.getElementById("prov-form");
  var status = document.getElementById("prov-status");
  var list = document.getElementById("prov-models");
  document.getElementById("prov-open").addEventListener("click", function () {{ dialog.showModal(); }});
  form.addEventListener("submit", function () {{ var b = form.querySelector('button[type="submit"]'); if (b) {{ b.disabled = true; b.textContent = "Enregistrement…"; }} }});
  document.getElementById("prov-close").addEventListener("click", function () {{ dialog.close(); }});
  function csrf(f) {{ var c = f.querySelector('input[name="csrf"]'); return c ? c.value : ""; }}
  var timer = null, seq = 0;
  function discover() {{
    var url = form.elements.base_url.value.trim(), key = form.elements.key.value.trim();
    var mine = ++seq;
    if (!url || !key) {{ list.textContent = ""; status.textContent = "La liste des modèles se charge dès que l'adresse et la clé sont saisies."; return; }}
    status.textContent = "Lecture des modèles en cours…";
    var body = new URLSearchParams({{ csrf: csrf(form), base_url: url, key: key, kind: form.elements.kind.value }});
    fetch("/providers/models", {{ method: "POST", body: body, credentials: "same-origin" }})
      .then(function (r) {{ if (!r.ok || r.redirected) {{ throw new Error("session"); }} return r.json(); }})
      .then(function (d) {{
        if (mine !== seq) {{ return; }}
        list.textContent = "";
        if (d.ok) {{
          d.models.forEach(function (m) {{ var o = document.createElement("option"); o.value = m; list.appendChild(o); }});
          status.textContent = "Connexion vérifiée : " + d.models.length + " modèle(s). Choisissez dans la liste ou saisissez un nom.";
        }} else {{
          status.textContent = d.error + " Vous pouvez saisir le nom du modèle à la main.";
        }}
      }})
      .catch(function (e) {{ if (mine === seq) {{ status.textContent = (e && e.message === "session" ? "Session expirée : rechargez la page et reconnectez-vous." : "Le serveur n'a pas répondu.") + " Vous pouvez saisir le nom du modèle à la main."; }} }});
  }}
  function later() {{ clearTimeout(timer); seq++; list.textContent = ""; timer = setTimeout(discover, 700); }}
  ["base_url", "key", "kind"].forEach(function (n) {{ form.elements[n].addEventListener("input", later); form.elements[n].addEventListener("change", later); }});
  document.querySelectorAll("form.prov-test").forEach(function (f) {{
    f.addEventListener("submit", function (e) {{
      e.preventDefault();
      var row = f.closest("tr"), state = row.querySelector(".prov-state"), err = row.querySelector(".prov-error");
      state.textContent = "Test en cours…";
      var body = new URLSearchParams({{ csrf: csrf(f), id: f.elements.id.value }});
      fetch("/providers/test", {{ method: "POST", body: body, credentials: "same-origin", headers: {{ "X-Requested-With": "fetch" }} }})
        .then(function (r) {{ if (!r.ok || r.redirected) {{ throw new Error("session"); }} return r.json(); }})
        .then(function (d) {{
          if (d.ok) {{ state.textContent = "OK, " + d.count + " modèle(s)"; err.textContent = "—"; }}
          else {{ state.textContent = "en erreur"; err.textContent = d.error; }}
        }})
        .catch(function (e) {{ state.textContent = "inconnu"; err.textContent = e && e.message === "session" ? "Session expirée : rechargez la page et reconnectez-vous." : "Le serveur n'a pas répondu."; }});
    }});
  }});
}})();
</script>"#,
        rows = rows,
        secret_field = secret_field("key", "key", "Clé API")
    );
    page("Fournisseurs", &body).into_response()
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

/// Page shown when a provider cannot be saved: French text, same template.
fn provider_problem(status: StatusCode, message: &str) -> Response {
    (
        status,
        page(
            "Fournisseur d'IA",
            &format!(
                "<h1>Le fournisseur n'a pas été enregistré</h1><p>{}</p><p>Rien n'a été conservé. Vous pouvez corriger et recommencer.</p><p><a href=\"/providers\">Retour aux fournisseurs</a></p>",
                escape(message)
            ),
        ),
    )
        .into_response()
}

/// Owner-only gate shared by the provider handlers: Err carries the response to return.
fn provider_owner(app: &App, headers: &HeaderMap, csrf: &str) -> Result<(), Response> {
    if !csrf_ok(headers, csrf) {
        return Err((StatusCode::FORBIDDEN, page("Sécurité", "<h1>Session expirée</h1><p>Votre session est ancienne. <a href=\"/\">Reconnectez-vous</a>, puis réessayez.</p>")).into_response());
    }
    let Some(account) = current_account(app, headers) else {
        return Err(Redirect::to("/").into_response());
    };
    if !is_owner(app, &account) {
        return Err(StatusCode::FORBIDDEN.into_response());
    }
    Ok(())
}

/// Read the model list with the key sent by the form (it is never sent back).
async fn read_models(form: &ProviderForm) -> Result<(String, Vec<String>), (bool, String)> {
    let key = form.key.trim().to_string();
    if key.is_empty() || key.chars().any(char::is_control) {
        return Err((true, "La clé est vide ou contient un caractère interdit.".into()));
    }
    let api = crate::providers::Api::choose(form.kind.trim(), &form.base_url);
    let base_url = crate::providers::normalize_base(api, &form.base_url).map_err(|m| (true, m))?;
    let listing = base_url.clone();
    match tokio::task::spawn_blocking(move || crate::providers::list_models(api, &listing, &key)).await {
        Ok(Ok(models)) => Ok((base_url, models)),
        Ok(Err(crate::providers::ListError::Refused(code))) => {
            eprintln!("arcula: fournisseur: clé refusée (HTTP {code})");
            Err((true, format!("Le serveur refuse cette clé (HTTP {code}). Vérifiez la clé et l'adresse.")))
        }
        Ok(Err(other)) => {
            let text = other.message();
            eprintln!("arcula: fournisseur: liste des modèles indisponible : {text}");
            Err((false, format!("La liste des modèles n'a pas pu être lue ({text}).")))
        }
        Err(_) => Err((false, "La vérification a été interrompue. Réessayez.".into())),
    }
}

/// Live discovery for the form: JSON `{ok, models}` or `{ok:false, error}`. Stores nothing.
pub async fn providers_models(
    State(app): State<App>,
    headers: HeaderMap,
    Form(form): Form<ProviderForm>,
) -> Response {
    if let Err(response) = provider_owner(&app, &headers, &form.csrf) {
        return response;
    }
    match read_models(&form).await {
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
    if let Err(response) = provider_owner(&app, &headers, &form.csrf) {
        return response;
    }
    let name = form.name.trim().to_string();
    let model = form.model.trim().to_string();
    if name.is_empty() || name.chars().any(char::is_control) || model.is_empty() || model.chars().any(char::is_control) {
        return provider_problem(StatusCode::BAD_REQUEST, "Donnez un nom, une clé et un modèle.");
    }
    let api = crate::providers::Api::choose(form.kind.trim(), &form.base_url);
    let (base_url, verified) = match read_models(&form).await {
        Ok((base_url, _)) => (base_url, true),
        Err((true, message)) => return provider_problem(StatusCode::BAD_REQUEST, &message),
        Err(_) => match crate::providers::normalize_base(api, &form.base_url) {
            Ok(base_url) => (base_url, false),
            Err(message) => return provider_problem(StatusCode::BAD_REQUEST, &message),
        },
    };
    let dir = crate::providers::base_dir(&app.db_path);
    let cipher = match crate::providers::encrypt_checked(&dir, form.key.trim()) {
        Ok(cipher) => cipher,
        Err(cause) => {
            eprintln!("arcula: fournisseur {name}: clé non chiffrée : {cause}");
            return provider_problem(StatusCode::SERVICE_UNAVAILABLE, "La clé n'a pas pu être chiffrée sur le serveur. L'incident est journalisé ; prévenez l'administrateur.");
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
            provider_problem(StatusCode::SERVICE_UNAVAILABLE, "Le magasin est momentanément occupé ou indisponible. L'incident est journalisé ; réessayez dans un instant.")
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
    if !csrf_ok(&headers, &form.csrf) {
        return (StatusCode::FORBIDDEN, page("Sécurité", "<h1>Session expirée</h1><p>Votre session est ancienne. <a href=\"/\">Reconnectez-vous</a>, puis réessayez.</p>")).into_response();
    }
    let Some(account) = current_account(&app, &headers) else {
        return Redirect::to("/").into_response();
    };
    if !is_owner(&app, &account) {
        return StatusCode::FORBIDDEN.into_response();
    }
    let cipher = app
        .store
        .lock()
        .ok()
        .and_then(|store| store.provider_cipher(&form.id).ok().flatten());
    let Some((cipher, base_url)) = cipher else {
        return bad_request("Fournisseur introuvable.");
    };
    let Some(secret) = crate::providers::decrypt(&crate::providers::base_dir(&app.db_path), &cipher) else {
        return unavailable();
    };
    let outcome = tokio::task::spawn_blocking(move || crate::providers::test(&base_url, &secret))
        .await
        .unwrap_or_else(|_| Err("vérification interrompue".to_string()));
    if let Ok(store) = app.store.lock() {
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
            Err(error) => json!({ "ok": false, "error": error }),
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
    if !csrf_ok(&headers, &form.csrf) {
        return (StatusCode::FORBIDDEN, page("Sécurité", "<h1>Session expirée</h1><p>Votre session est ancienne. <a href=\"/\">Reconnectez-vous</a>, puis réessayez.</p>")).into_response();
    }
    let Some(account) = current_account(&app, &headers) else {
        return Redirect::to("/").into_response();
    };
    if !is_owner(&app, &account) {
        return StatusCode::FORBIDDEN.into_response();
    }
    if let Ok(store) = app.store.lock() {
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
    if let Ok(store) = app.store.lock() {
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
    if let Ok(store) = app.store.lock() {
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
  <p>Un dossier sur ce serveur (y compris un dossier OneDrive, Google Drive ou Syncthing synchronisé) reçoit une copie .md de chaque note. Le journal reste l'unique source ; une modification à la main revient comme un événement. Les fichiers ne sont jamais supprimés par Arcula.</p>
  <form method="post" action="/storage/markdown">
    <label for="markdown-path">Chemin du dossier sur le serveur</label>
    <input type="text" id="markdown-path" name="path" placeholder="/home/alice/Arcula" required>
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
  <p class="muted">La base reste verrouillée après chaque redémarrage et s'ouvre avec la phrase de passe (<code>arcula unlock</code>).</p>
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
    if !csrf_ok(&headers, &form.csrf) {
        return (StatusCode::FORBIDDEN, page("Sécurité", "<h1>Session expirée</h1><p>Votre session est ancienne. <a href=\"/\">Reconnectez-vous</a>, puis réessayez.</p>")).into_response();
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
    if !csrf_ok(&headers, &form.csrf) {
        return (StatusCode::FORBIDDEN, page("Sécurité", "<h1>Session expirée</h1><p>Votre session est ancienne. <a href=\"/\">Reconnectez-vous</a>, puis réessayez.</p>")).into_response();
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
                if let Ok(store) = app.store.lock() {
                    let _ = store.set_setting("markdown_dir", &root);
                    let _ = store.set_setting("markdown_active", "1");
                }
            }
            let report = crate::markdown::sync(&app, &account, &path);
            if let Ok(store) = app.store.lock() {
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
            if let Ok(store) = app.store.lock() {
                let _ = store.set_setting("markdown_active", "0");
            }
            Redirect::to("/storage").into_response()
        }
        _ => bad_request("Action inconnue."),
    }
}

pub async fn settings_page(State(app): State<App>, headers: HeaderMap) -> Response {
    let Some(account) = current_account(&app, &headers) else {
        return Redirect::to("/").into_response();
    };
    if !is_owner(&app, &account) {
        return crate::ui::forbidden("Paramètres");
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
        "Une fenêtre d'installation est ouverte (15 minutes)."
    } else {
        "Aucune fenêtre d'installation ouverte."
    };
    let body = format!(
        r#"<h1>Paramètres du serveur</h1>

<div class="card">
  <h2>Adresse et accès</h2>
  <p>Adresse publique de cette instance : <code>{address}</code></p>
  <p>MCP : <code>{address}/mcp</code></p>
  <p>Accès local : <code>http://127.0.0.1:8791</code> (ou l'adresse de la machine sur votre réseau).</p>
</div>

<div class="card">
  <h2>Fenêtre d'installation</h2>
  <p>{window_line} Elle permet de créer le premier compte depuis une route publique.</p>
  <form method="post" action="/settings/window"><button type="submit">Ouvrir 15 minutes</button></form>
</div>

<div class="card">
  <h2>Stockage et mémoire</h2>
  <p><a href="/storage">Stockage</a> · <a href="/providers">Fournisseurs</a> · <a href="/janitor">Ménage</a> · <a href="/users">Utilisateurs</a></p>
</div>

<div class="card">
  <h2>Service</h2>
  <p>Démarrage automatique : géré par le service du système. Pour l'activer ou le désactiver :</p>
  <pre>sudo systemctl enable --now arcula
sudo systemctl disable --now arcula</pre>
</div>

<div class="card">
  <h2>Version</h2>
  <p>Arcula {version}</p>
</div>"#,
        address = escape(&address),
        window_line = window_line,
        version = version
    );
    page("Paramètres", &body).into_response()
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
    if !csrf_ok(&headers, &form.csrf) {
        return (
            StatusCode::FORBIDDEN,
            page("Sécurité", "<h1>Session expirée</h1><p>Votre session est ancienne. <a href=\"/\">Reconnectez-vous</a>, puis réessayez.</p>"),
        )
            .into_response();
    }
    let Some(account) = current_account(&app, &headers) else {
        return Redirect::to("/").into_response();
    };
    if !is_owner(&app, &account) {
        return StatusCode::FORBIDDEN.into_response();
    }
    if let Ok(store) = app.store.lock() {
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
    let place = std::panic::Location::caller();
    eprintln!("arcula: stockage indisponible ({}:{})", place.file(), place.line());
    (
        StatusCode::SERVICE_UNAVAILABLE,
        page_public(
            "Service momentanément indisponible",
            "<h1>Service momentanément indisponible</h1><p>Arcula n'a pas pu accéder à son stockage. Rien n'a été perdu ; réessayez dans un instant. Si cela dure, prévenez l'administrateur : l'incident est journalisé.</p><p><a href=\"/\">Retour à l'accueil</a></p>",
        ),
    )
        .into_response()
}

/// A key or token field: masked on screen without being a password field, so
/// password managers do not offer to save it. A button shows it on demand.
/// `-webkit-text-security` does the masking; where the browser lacks it, the script
/// falls back to a real password field (masked, and a manager may then react).
pub(crate) fn secret_field(id: &str, name: &str, label: &str) -> String {
    format!(
        "<label for=\"{id}\">{label}</label>\n    <div class=\"secret-row\"><input type=\"text\" id=\"{id}\" name=\"{name}\" class=\"secret-field\" required \
autocomplete=\"off\" autocapitalize=\"off\" autocorrect=\"off\" spellcheck=\"false\" \
data-1p-ignore data-op-ignore data-lpignore=\"true\" data-bwignore=\"true\" data-form-type=\"other\">\
<button type=\"button\" class=\"secondary small\" data-secret-toggle=\"{id}\" aria-pressed=\"false\">Afficher</button></div>",
        id = id,
        name = name,
        label = label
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

    #[test]
    fn connected_app_rights_read_in_french() {
        assert_eq!(grant_scopes_label("read write deposit"), "lire, écrire, déposer");
        assert_eq!(
            grant_scopes_label("read health:cible"),
            "lire, déposer des relevés de bien-être (espace cible)"
        );
        assert_eq!(grant_scopes_label("read read"), "lire");
        assert_eq!(grant_scopes_label(""), "—");
        let text = grant_scopes_label("read write deposit health:cible");
        assert!(!text.contains("deposit") && !text.contains("health:"), "{text}");
    }
}
