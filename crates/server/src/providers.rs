// SPDX-License-Identifier: AGPL-3.0-only
use std::path::Path;

use chacha20poly1305::aead::{Aead, KeyInit};
use chacha20poly1305::{XChaCha20Poly1305, XNonce};

fn instance_key(path: &Path) -> Option<[u8; 32]> {
    instance_key_checked(path).ok()
}

fn instance_key_checked(path: &Path) -> Result<[u8; 32], String> {
    if let Ok(bytes) = std::fs::read(path) {
        if bytes.len() == 32 {
            let mut key = [0u8; 32];
            key.copy_from_slice(&bytes);
            return Ok(key);
        }
    }
    let mut key = [0u8; 32];
    let uuid = uuid::Uuid::new_v4();
    key[..16].copy_from_slice(uuid.as_bytes());
    key[16..].copy_from_slice(uuid::Uuid::new_v4().as_bytes());
    std::fs::write(path, key).map_err(|e| format!("écriture de {} impossible : {e}", path.display()))?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o600))
            .map_err(|e| format!("droits de {} impossibles : {e}", path.display()))?;
    }
    Ok(key)
}

pub fn key_path(base: &Path) -> std::path::PathBuf {
    base.join("providers.key")
}

/// Directory that holds `providers.key`: the database folder. `ARCULA_DB` names a
/// file, so a file path is replaced by its parent (the key was once searched
/// *inside* the database file, which always failed).
pub fn base_dir(db_path: &Path) -> std::path::PathBuf {
    if db_path.is_dir() {
        return db_path.to_path_buf();
    }
    match db_path.parent() {
        Some(parent) if !parent.as_os_str().is_empty() => parent.to_path_buf(),
        _ => crate::paths::data_dir(),
    }
}

pub fn encrypt(base: &Path, secret: &str) -> Option<String> {
    encrypt_checked(base, secret).ok()
}

/// Like `encrypt`, with the cause of a failure (never the secret).
pub fn encrypt_checked(base: &Path, secret: &str) -> Result<String, String> {
    let key = instance_key_checked(&key_path(base))?;
    let cipher = XChaCha20Poly1305::new((&key).into());
    let nonce_bytes = uuid::Uuid::new_v4().into_bytes();
    let mut nonce = [0u8; 24];
    nonce[..16].copy_from_slice(&nonce_bytes);
    nonce[16..].copy_from_slice(&uuid::Uuid::new_v4().into_bytes()[..8]);
    let encrypted = cipher
        .encrypt(XNonce::from_slice(&nonce), secret.as_bytes())
        .map_err(|_| "chiffrement impossible".to_string())?;
    let mut out = nonce.to_vec();
    out.extend_from_slice(&encrypted);
    Ok(out.iter().map(|byte| format!("{byte:02x}")).collect())
}

pub fn decrypt(base: &Path, cipher_hex: &str) -> Option<String> {
    let key = instance_key(&key_path(base))?;
    let bytes: Vec<u8> = (0..cipher_hex.len())
        .step_by(2)
        .map(|index| u8::from_str_radix(&cipher_hex[index..index + 2], 16).ok())
        .collect::<Option<Vec<_>>>()?;
    if bytes.len() < 25 {
        return None;
    }
    let cipher = XChaCha20Poly1305::new((&key).into());
    cipher
        .decrypt(XNonce::from_slice(&bytes[..24]), &bytes[24..])
        .ok()
        .and_then(|plain| String::from_utf8(plain).ok())
}

/// Which model-list API a provider speaks.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Api {
    OpenAi,
    Anthropic,
}

impl Api {
    /// `choice` comes from the form (`openai`, `anthropic`, anything else = automatic).
    pub fn choose(choice: &str, base_url: &str) -> Api {
        match choice {
            "anthropic" => Api::Anthropic,
            "openai" => Api::OpenAi,
            _ if host_of(base_url).is_some_and(|host| host == "api.anthropic.com") => Api::Anthropic,
            _ => Api::OpenAi,
        }
    }
}

fn host_of(base_url: &str) -> Option<String> {
    let rest = base_url.trim().split_once("://")?.1;
    let authority = rest.split(['/', '?', '#']).next()?;
    let host = authority.rsplit('@').next()?.split(':').next()?;
    (!host.is_empty()).then(|| host.to_ascii_lowercase())
}

/// A clean base address, or the reason it cannot be used.
pub fn normalize_base(api: Api, base_url: &str) -> Result<String, String> {
    let mut base = base_url.trim().trim_end_matches('/').to_string();
    if base.is_empty() && api == Api::Anthropic {
        base = "https://api.anthropic.com".into();
    }
    if !(base.starts_with("https://") || base.starts_with("http://")) {
        return Err("L'adresse doit commencer par https:// (ou http:// pour un serveur local).".into());
    }
    if base.chars().any(|c| c.is_whitespace() || c.is_control()) || base.contains('?') || base.contains('#') {
        return Err("L'adresse contient des caractères non permis.".into());
    }
    let authority = base.split_once("://").map(|(_, rest)| rest.split('/').next().unwrap_or("")).unwrap_or("");
    if host_of(&base).is_none() || authority.contains('@') {
        return Err("L'adresse n'est pas valide (nom de serveur absent ou identifiant dans l'adresse).".into());
    }
    Ok(base)
}

/// URL of the model list: `{base}/models` when the base already ends in a version
/// segment (`/v1`), else `{base}/v1/models`.
pub fn models_url(_api: Api, base_url: &str) -> String {
    let base = base_url.trim_end_matches('/');
    let versioned = base.rsplit('/').next().is_some_and(|last| {
        last.len() > 1 && last.starts_with('v') && last[1..].chars().next().is_some_and(|c| c.is_ascii_digit())
    });
    if versioned {
        format!("{base}/models")
    } else {
        format!("{base}/v1/models")
    }
}

/// Why the model list could not be read.
#[derive(Debug, PartialEq, Eq)]
pub enum ListError {
    /// 401 or 403: the key (or its rights) is refused.
    Refused(u16),
    /// Anything else: unreachable server, no list endpoint, unexpected answer.
    Other(String),
}

impl ListError {
    pub fn message(&self) -> String {
        match self {
            ListError::Refused(code) => format!("le serveur refuse cette clé (HTTP {code})"),
            ListError::Other(text) => text.clone(),
        }
    }
}

fn agent() -> ureq::Agent {
    ureq::Agent::config_builder()
        .timeout_global(Some(std::time::Duration::from_secs(12)))
        .max_redirects(0)
        .build()
        .into()
}

fn status_error(code: u16) -> ListError {
    match code {
        401 | 403 => ListError::Refused(code),
        404 | 405 => ListError::Other(format!("ce serveur n'a pas de liste de modèles à cette adresse (HTTP {code})")),
        429 => ListError::Other("HTTP 429 (trop de requêtes)".into()),
        _ => ListError::Other(format!("HTTP {code}")),
    }
}

fn short(text: &str) -> String {
    text.chars().take(120).collect()
}

/// One page of the model list; returns the ids and, for Anthropic, the next cursor.
fn url_encode(text: &str) -> String {
    text.bytes()
        .map(|b| if b.is_ascii_alphanumeric() || b"-_.~".contains(&b) { (b as char).to_string() } else { format!("%{b:02X}") })
        .collect()
}

fn fetch_page(api: Api, url: &str, secret: &str) -> Result<(Vec<String>, Option<String>), ListError> {
    let mut request = agent().get(url).header("Accept", "application/json");
    request = match api {
        Api::OpenAi => request.header("Authorization", &format!("Bearer {secret}")),
        Api::Anthropic => request
            .header("x-api-key", secret)
            .header("Authorization", &format!("Bearer {secret}"))
            .header("anthropic-version", "2023-06-01"),
    };
    let mut response = match request.call() {
        Ok(response) => response,
        Err(ureq::Error::StatusCode(code)) => return Err(status_error(code)),
        Err(other) => return Err(ListError::Other(format!("serveur injoignable ({})", short(&other.to_string())))),
    };
    let value: serde_json::Value = response
        .body_mut()
        .with_config()
        .limit(4 * 1024 * 1024)
        .read_json()
        .map_err(|_| ListError::Other("réponse inattendue (ce n'est pas une liste de modèles)".into()))?;
    let items = value
        .get("data")
        .and_then(|data| data.as_array())
        .or_else(|| value.get("models").and_then(|data| data.as_array()))
        .ok_or_else(|| ListError::Other("réponse inattendue (pas de champ « data »)".into()))?;
    let ids: Vec<String> = items
        .iter()
        .filter_map(|item| item.get("id").or_else(|| item.get("name")).and_then(|id| id.as_str()))
        .filter(|id| !id.is_empty() && id.len() <= 200)
        .map(str::to_string)
        .collect();
    let more = value.get("has_more").and_then(|v| v.as_bool()).unwrap_or(false);
    let last = value.get("last_id").and_then(|v| v.as_str()).map(str::to_string);
    Ok((ids, if more { last } else { None }))
}

/// Read the model list of a provider (the key never leaves the server).
pub fn list_models(api: Api, base_url: &str, secret: &str) -> Result<Vec<String>, ListError> {
    let url = models_url(api, base_url);
    let mut all: Vec<String> = Vec::new();
    let mut after: Option<String> = None;
    loop {
        let page_url = match (api, &after) {
            (Api::Anthropic, Some(cursor)) => format!("{url}?limit=1000&after_id={}", url_encode(cursor)),
            (Api::Anthropic, None) => format!("{url}?limit=1000"),
            _ => url.clone(),
        };
        let (ids, next) = fetch_page(api, &page_url, secret)?;
        all.extend(ids);
        match next {
            // A cursor that does not move would loop forever: stop there.
            Some(cursor) if after.as_deref() != Some(cursor.as_str()) => after = Some(cursor),
            _ => break,
        }
    }
    all.sort();
    all.dedup();
    Ok(all)
}

/// Probe a provider; returns Ok(()) or a short error.
pub fn test(base_url: &str, secret: &str) -> Result<(), String> {
    let api = Api::choose("", base_url);
    // Providers saved before the discovery step were probed on {base}/models: keep that
    // address first, then fall back to the discovery address.
    let direct = format!("{}/models", base_url.trim_end_matches('/'));
    call_with_backoff(
        || {
            if fetch_page(api, &direct, secret).is_ok() {
                return Ok(());
            }
            list_models(api, base_url, secret).map(|_| ()).map_err(|e| e.message())
        },
        |seconds| std::thread::sleep(std::time::Duration::from_secs(seconds)),
    )
}

// ---- pending entries between "discover" and "add" -------------------------

/// A provider whose key was checked and sealed, waiting for the model choice.
/// The key is only held encrypted, and only here: the browser keeps an opaque token.
pub struct Pending {
    pub account: String,
    pub name: String,
    pub base_url: String,
    pub cipher: String,
    pub models: Vec<String>,
    pub verified: bool,
    expires: i64,
}

const PENDING_TTL: i64 = 15 * 60;

fn pending_map() -> &'static std::sync::Mutex<std::collections::HashMap<String, Pending>> {
    static MAP: std::sync::OnceLock<std::sync::Mutex<std::collections::HashMap<String, Pending>>> = std::sync::OnceLock::new();
    MAP.get_or_init(Default::default)
}

pub fn pending_put(account: &str, name: &str, base_url: &str, cipher: String, models: Vec<String>, verified: bool) -> String {
    let now = arcula_core::now();
    let token = uuid::Uuid::new_v4().simple().to_string();
    let mut map = pending_map().lock().unwrap_or_else(|e| e.into_inner());
    map.retain(|_, p| p.expires > now);
    map.insert(
        token.clone(),
        Pending {
            account: account.to_string(),
            name: name.to_string(),
            base_url: base_url.to_string(),
            cipher,
            models,
            verified,
            expires: now + PENDING_TTL,
        },
    );
    token
}

/// Peek at an entry (same account only) without consuming it.
pub fn pending_view(token: &str, account: &str) -> Option<(String, String, Vec<String>, bool)> {
    let now = arcula_core::now();
    let map = pending_map().lock().unwrap_or_else(|e| e.into_inner());
    map.get(token)
        .filter(|p| p.expires > now && p.account == account)
        .map(|p| (p.name.clone(), p.base_url.clone(), p.models.clone(), p.verified))
}

/// Take an entry (same account only).
pub fn pending_take(token: &str, account: &str) -> Option<Pending> {
    let now = arcula_core::now();
    let mut map = pending_map().lock().unwrap_or_else(|e| e.into_inner());
    if map.get(token).is_some_and(|p| p.expires > now && p.account == account) {
        map.remove(token)
    } else {
        None
    }
}

/// One call at a time; on 429 back off 2, 4, 8, 16 seconds (max 5 attempts).
pub fn call_with_backoff<F, S>(mut call: F, mut sleep: S) -> Result<(), String>
where
    F: FnMut() -> Result<(), String>,
    S: FnMut(u64),
{
    let delays = [2u64, 4, 8, 16];
    let mut attempts = 0;
    loop {
        match call() {
            Ok(()) => return Ok(()),
            Err(error) => {
                attempts += 1;
                if !error.contains("429") || attempts > delays.len() {
                    return Err(error);
                }
                sleep(delays[attempts - 1]);
            }
        }
    }
}
