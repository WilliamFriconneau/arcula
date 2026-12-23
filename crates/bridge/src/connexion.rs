// SPDX-License-Identifier: AGPL-3.0-only
//! How the app gets in: by the browser (the server's own OAuth pages, PKCE,
//! a public client registered on the spot), or with a key the person pastes.
//! The app only ever asks the right to deposit; it never sees a password.
//!
//! Nothing is stored here: the caller keeps the [`Access`] in the Keychain
//! and gives it back.

use base64::Engine;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use sha2::{Digest, Sha256};

use crate::upload::{self, DepositError, Reason, Scribe};

/// The one right the app asks for: add notes, never read them.
const SCOPE: &str = "deposit";

/// An access token is renewed when it has less than this left: a long audio
/// must not outlive the token it left with.
const MARGIN: i64 = 30 * 60;

/// The service answered at another address before. Its accesses name no
/// server: the ones it gave there are good here.
const OLD_HOME: &str = "https://arcula.loculus.dev";
const HOME: &str = "https://scribe.loculus.dev";

/// Why the person is not in, or not any more. Each has its own words in the
/// app, and its own way out.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Failure {
    /// The address is not one the app may talk to.
    Address,
    /// Nothing answered.
    Unreachable,
    /// Something answered, but not a Scribe server.
    NotScribe,
    /// The person said no on the consent page.
    Denied,
    /// The person let the app in without the right to deposit.
    NoDeposit,
    /// The key is wrong, expired or revoked.
    Key,
    /// The key is good, but only for dictation.
    DictationOnly,
    /// The access was ended: the person has to sign in again.
    Ended,
    /// The answer that came back is not the one this sign-in waits for.
    Mismatch,
    /// The server failed on its own side.
    Server,
}

impl Failure {
    pub fn code(self) -> &'static str {
        match self {
            Failure::Address => "address",
            Failure::Unreachable => "unreachable",
            Failure::NotScribe => "not_scribe",
            Failure::Denied => "denied",
            Failure::NoDeposit => "no_deposit",
            Failure::Key => "key",
            Failure::DictationOnly => "dictation_only",
            Failure::Ended => "ended",
            Failure::Mismatch => "mismatch",
            Failure::Server => "server",
        }
    }
}

/// What lets the app in: the server, and what to say to it. With a key, the
/// key is the bearer and nothing else is there.
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Access {
    pub server: String,
    pub bearer: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub client_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub refresh: Option<String>,
    /// When the bearer stops working (Unix time); 0 for a key.
    #[serde(default)]
    pub expires_at: i64,
}

impl std::fmt::Debug for Access {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Access")
            .field("server", &self.server)
            .field("expires_at", &self.expires_at)
            .finish_non_exhaustive()
    }
}

/// A sign-in under way: the page to open, and what to check the answer with.
#[derive(Clone, Serialize, Deserialize)]
pub struct Pending {
    pub url: String,
    server: String,
    redirect: String,
    client_id: String,
    verifier: String,
    state: String,
}

/// First step: the app presents itself to the server, which gives it a name
/// of its own; the page to open in the browser comes back. A new client each
/// time: the server drops the ones that never served.
pub fn start(server: &str, redirect: &str) -> Result<Pending, Failure> {
    let server = upload::address(server).map_err(|_| Failure::Address)?;
    let (status, answer) = send(
        &format!("{server}/register"),
        "application/json",
        &json!({
            "client_name": "Loculus Scribe (Mac)",
            "redirect_uris": [redirect],
            "token_endpoint_auth_method": "none",
        })
        .to_string(),
    )?;
    let client_id = match (status, answer.get("client_id").and_then(Value::as_str)) {
        (200 | 201, Some(id)) => id.to_string(),
        (429 | 500.., _) => return Err(Failure::Server),
        _ => return Err(Failure::NotScribe),
    };
    let verifier = random();
    let state = random();
    let challenge = base64::engine::general_purpose::URL_SAFE_NO_PAD
        .encode(Sha256::digest(verifier.as_bytes()));
    let url = url::Url::parse_with_params(
        &format!("{server}/authorize"),
        [
            ("response_type", "code"),
            ("client_id", client_id.as_str()),
            ("redirect_uri", redirect),
            ("code_challenge", challenge.as_str()),
            ("code_challenge_method", "S256"),
            ("state", state.as_str()),
            ("scope", SCOPE),
        ],
    )
    .map_err(|_| Failure::Address)?;
    Ok(Pending {
        url: url.into(),
        server,
        redirect: redirect.to_string(),
        client_id,
        verifier,
        state,
    })
}

/// Second step: the browser came back with `callback`. Its code becomes the
/// access, once, and only for the sign-in that asked.
pub fn finish(pending: &Pending, callback: &str, now: i64) -> Result<Access, Failure> {
    let callback = url::Url::parse(callback).map_err(|_| Failure::Mismatch)?;
    let said = |name: &str| {
        callback
            .query_pairs()
            .find(|(key, _)| key == name)
            .map(|(_, value)| value.into_owned())
    };
    if said("state").as_deref() != Some(pending.state.as_str()) {
        return Err(Failure::Mismatch);
    }
    if let Some(error) = said("error") {
        return Err(if error == "access_denied" {
            Failure::Denied
        } else {
            Failure::Server
        });
    }
    let code = said("code").ok_or(Failure::Mismatch)?;
    let (status, answer) = form(
        &format!("{}/token", pending.server),
        &[
            ("grant_type", "authorization_code"),
            ("client_id", &pending.client_id),
            ("code", &code),
            ("redirect_uri", &pending.redirect),
            ("code_verifier", &pending.verifier),
        ],
    )?;
    let access = match status {
        200 => read(&pending.server, &pending.client_id, &answer, now)?,
        400..500 => return Err(Failure::Mismatch),
        _ => return Err(Failure::Server),
    };
    let may = answer
        .get("scope")
        .and_then(Value::as_str)
        .unwrap_or("")
        .split_whitespace()
        .any(|scope| scope == SCOPE || scope == "write");
    if !may {
        // An access that cannot do the one thing the app does is not kept.
        revoke(&access);
        return Err(Failure::NoDeposit);
    }
    Ok(access)
}

/// The other way in: a key the person created on the server's own page. It
/// is tried on the deposit's own ground before it is accepted.
pub fn with_key(server: &str, key: &str) -> Result<Access, Failure> {
    let server = upload::address(server).map_err(|_| Failure::Address)?;
    let key = key.trim();
    let scribe = Scribe::new(&server, key).map_err(|_| Failure::Address)?;
    scribe.check().map_err(|e| failure_of(&e))?;
    Ok(Access {
        server,
        bearer: key.to_string(),
        client_id: None,
        refresh: None,
        expires_at: 0,
    })
}

/// A fresh access when the one at hand is about to end, or when the server
/// just refused it (`force`); `None` when it still does. A key never ends on
/// its own: refused, it is over.
pub fn renew(access: &Access, force: bool, now: i64) -> Result<Option<Access>, Failure> {
    let (Some(client_id), Some(refresh)) = (&access.client_id, &access.refresh) else {
        return if force { Err(Failure::Ended) } else { Ok(None) };
    };
    if !force && access.expires_at - now > MARGIN {
        return Ok(None);
    }
    let (status, answer) = form(
        &format!("{}/token", access.server),
        &[
            ("grant_type", "refresh_token"),
            ("client_id", client_id),
            ("refresh_token", refresh),
        ],
    )?;
    match status {
        200 => read(&access.server, client_id, &answer, now).map(Some),
        // Only the server's own word ends an access: a proxy's 404 or a
        // server that restarts does not sign anybody out.
        400 | 401
            if matches!(
                answer.get("error").and_then(Value::as_str),
                Some("invalid_grant" | "invalid_client")
            ) =>
        {
            Err(Failure::Ended)
        }
        _ => Err(Failure::Server),
    }
}

/// Ends the access on the server too. The person leaves either way: a server
/// that does not answer does not hold them back.
pub fn revoke(access: &Access) {
    if let (Some(client_id), Some(refresh)) = (&access.client_id, &access.refresh) {
        let _ = form(
            &format!("{}/revoke", access.server),
            &[("client_id", client_id), ("token", refresh)],
        );
    }
}

/// The same access at the service's present address; `None` when it is not
/// one of its old ones.
pub fn moved(access: &Access) -> Option<Access> {
    (access.server == OLD_HOME).then(|| Access {
        server: HOME.into(),
        ..access.clone()
    })
}

/// The account the access is for, as the server names it: the proof, too,
/// that the server answers and still lets the app in.
pub fn account(access: &Access) -> Result<String, Failure> {
    let mut response = upload::agent(30)
        .post(format!("{}/mcp", access.server))
        .header("Content-Type", "application/json")
        .header("Authorization", format!("Bearer {}", access.bearer))
        .send(
            json!({
                "jsonrpc": "2.0", "id": 1, "method": "tools/call",
                "params": { "name": "whoami", "arguments": {} },
            })
            .to_string(),
        )
        .map_err(|_| Failure::Unreachable)?;
    match response.status().as_u16() {
        200 => {}
        401 => return Err(Failure::Key),
        500.. | 429 => return Err(Failure::Server),
        _ => return Err(Failure::NotScribe),
    }
    let answer: Value = response
        .body_mut()
        .read_json()
        .map_err(|_| Failure::NotScribe)?;
    answer
        .pointer("/result/content/0/text")
        .and_then(Value::as_str)
        .and_then(|text| serde_json::from_str::<Value>(text).ok())
        .and_then(|said| said.get("account")?.as_str().map(String::from))
        .ok_or(Failure::NotScribe)
}

fn read(server: &str, client_id: &str, answer: &Value, now: i64) -> Result<Access, Failure> {
    let text = |name: &str| {
        answer
            .get(name)
            .and_then(Value::as_str)
            .map(String::from)
            .ok_or(Failure::Server)
    };
    Ok(Access {
        server: server.to_string(),
        bearer: text("access_token")?,
        client_id: Some(client_id.to_string()),
        refresh: Some(text("refresh_token")?),
        expires_at: now
            + answer
                .get("expires_in")
                .and_then(Value::as_i64)
                .unwrap_or(0),
    })
}

fn failure_of(error: &DepositError) -> Failure {
    match error.reason {
        Reason::Network => Failure::Unreachable,
        Reason::Refused(0) => Failure::Address,
        Reason::Refused(401) => Failure::Key,
        Reason::Refused(403) => Failure::DictationOnly,
        Reason::Refused(_) => Failure::NotScribe,
        _ => Failure::Server,
    }
}

/// 244 bits from the system's own generator, in the 43 to 128 characters
/// PKCE asks for.
fn random() -> String {
    format!(
        "{}{}",
        uuid::Uuid::new_v4().simple(),
        uuid::Uuid::new_v4().simple()
    )
}

fn form(url: &str, fields: &[(&str, &str)]) -> Result<(u16, Value), Failure> {
    let body = url::form_urlencoded::Serializer::new(String::new())
        .extend_pairs(fields)
        .finish();
    send(url, "application/x-www-form-urlencoded", &body)
}

fn send(url: &str, mime: &str, body: &str) -> Result<(u16, Value), Failure> {
    let mut response = upload::agent(30)
        .post(url)
        .header("Content-Type", mime)
        .send(body.as_bytes())
        .map_err(|_| Failure::Unreachable)?;
    let status = response.status().as_u16();
    Ok((
        status,
        response.body_mut().read_json().unwrap_or(Value::Null),
    ))
}
