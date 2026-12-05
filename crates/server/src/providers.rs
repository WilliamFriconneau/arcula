// SPDX-License-Identifier: AGPL-3.0-only
use std::path::Path;

use chacha20poly1305::aead::{Aead, KeyInit};
use chacha20poly1305::{XChaCha20Poly1305, XNonce};

fn instance_key(path: &Path) -> Option<[u8; 32]> {
    if let Ok(bytes) = std::fs::read(path) {
        if bytes.len() == 32 {
            let mut key = [0u8; 32];
            key.copy_from_slice(&bytes);
            return Some(key);
        }
    }
    let mut key = [0u8; 32];
    let uuid = uuid::Uuid::new_v4();
    key[..16].copy_from_slice(uuid.as_bytes());
    key[16..].copy_from_slice(uuid::Uuid::new_v4().as_bytes());
    std::fs::write(path, key).ok()?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o600)).ok()?;
    }
    Some(key)
}

pub fn key_path(base: &Path) -> std::path::PathBuf {
    base.join("providers.key")
}

pub fn encrypt(base: &Path, secret: &str) -> Option<String> {
    let key = instance_key(&key_path(base))?;
    let cipher = XChaCha20Poly1305::new((&key).into());
    let nonce_bytes = uuid::Uuid::new_v4().into_bytes();
    let mut nonce = [0u8; 24];
    nonce[..16].copy_from_slice(&nonce_bytes);
    nonce[16..].copy_from_slice(&uuid::Uuid::new_v4().into_bytes()[..8]);
    let encrypted = cipher.encrypt(XNonce::from_slice(&nonce), secret.as_bytes()).ok()?;
    let mut out = nonce.to_vec();
    out.extend_from_slice(&encrypted);
    Some(out.iter().map(|byte| format!("{byte:02x}")).collect())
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

/// Probe an OpenAI-compatible endpoint; returns Ok(()) or a short error.
pub fn test(base_url: &str, secret: &str) -> Result<(), String> {
    let url = format!("{}/models", base_url.trim_end_matches('/'));
    call_with_backoff(
        || {
            let response = ureq::get(&url)
                .header("Authorization", &format!("Bearer {secret}"))
                .call();
            match response {
                Ok(_) => Ok(()),
                Err(error) => Err(match error {
                    ureq::Error::StatusCode(code) => format!("HTTP {code}"),
                    other => other.to_string(),
                }),
            }
        },
        |seconds| std::thread::sleep(std::time::Duration::from_secs(seconds)),
    )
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
