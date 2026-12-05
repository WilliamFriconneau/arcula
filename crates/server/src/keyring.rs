// SPDX-License-Identifier: AGPL-3.0-only
use std::path::{Path, PathBuf};

use argon2::Argon2;
use chacha20poly1305::aead::{Aead, KeyInit};
use chacha20poly1305::{XChaCha20Poly1305, XNonce};
use serde::{Deserialize, Serialize};

/// Two envelopes around one random database key: the passphrase and the
/// recovery key. Losing both means losing the memory, by design.
#[derive(Clone, Serialize, Deserialize)]
pub struct Keyring {
    pub version: u8,
    pub salt_pass: String,
    pub nonce_pass: String,
    pub wrapped_pass: String,
    pub salt_recovery: String,
    pub nonce_recovery: String,
    pub wrapped_recovery: String,
}

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|byte| format!("{byte:02x}")).collect()
}

fn unhex(value: &str) -> Option<Vec<u8>> {
    if value.len() % 2 != 0 {
        return None;
    }
    (0..value.len())
        .step_by(2)
        .map(|index| u8::from_str_radix(&value[index..index + 2], 16).ok())
        .collect()
}

fn derive(secret: &str, salt: &[u8]) -> Option<[u8; 32]> {
    let mut out = [0u8; 32];
    Argon2::default()
        .hash_password_into(secret.as_bytes(), salt, &mut out)
        .ok()?;
    Some(out)
}

fn random_hex(bytes: usize) -> String {
    let mut out = Vec::with_capacity(bytes);
    while out.len() < bytes {
        out.extend_from_slice(uuid::Uuid::new_v4().as_bytes());
    }
    out.truncate(bytes);
    hex(&out)
}

fn wrap(secret: &str, key: &[u8]) -> Option<(String, String, String)> {
    let salt = random_hex(16);
    let nonce = random_hex(24);
    let derived = derive(secret, &unhex(&salt)?)?;
    let cipher = XChaCha20Poly1305::new((&derived).into());
    let wrapped = cipher
        .encrypt(XNonce::from_slice(&unhex(&nonce)?), key)
        .ok()?;
    Some((salt, nonce, hex(&wrapped)))
}

fn unwrap(secret: &str, salt: &str, nonce: &str, wrapped: &str) -> Option<Vec<u8>> {
    let derived = derive(secret, &unhex(salt)?)?;
    let cipher = XChaCha20Poly1305::new((&derived).into());
    cipher
        .decrypt(XNonce::from_slice(&unhex(nonce)?), unhex(wrapped)?.as_slice())
        .ok()
}

impl Keyring {
    pub fn create(passphrase: &str, recovery: &str) -> Option<(Self, String)> {
        let key = random_hex(32);
        let key_bytes = unhex(&key)?;
        let (salt_pass, nonce_pass, wrapped_pass) = wrap(passphrase, &key_bytes)?;
        let (salt_recovery, nonce_recovery, wrapped_recovery) = wrap(recovery, &key_bytes)?;
        Some((
            Keyring {
                version: 1,
                salt_pass,
                nonce_pass,
                wrapped_pass,
                salt_recovery,
                nonce_recovery,
                wrapped_recovery,
            },
            key,
        ))
    }

    /// Replace the recovery envelope while keeping the same database key and
    /// the existing passphrase envelope. The old recovery key stops working.
    pub fn replace_recovery(&mut self, recovery: &str, key: &str) -> bool {
        let Some(bytes) = unhex(key) else {
            return false;
        };
        let Some((salt_recovery, nonce_recovery, wrapped_recovery)) = wrap(recovery, &bytes) else {
            return false;
        };
        self.salt_recovery = salt_recovery;
        self.nonce_recovery = nonce_recovery;
        self.wrapped_recovery = wrapped_recovery;
        true
    }

    pub fn unwrap_with(&self, secret: &str) -> Option<String> {
        unwrap(
            secret,
            &self.salt_pass,
            &self.nonce_pass,
            &self.wrapped_pass,
        )
        .or_else(|| {
            unwrap(
                secret,
                &self.salt_recovery,
                &self.nonce_recovery,
                &self.wrapped_recovery,
            )
        })
        .map(|key| hex(&key))
    }

    pub fn save(&self, dir: &Path) -> std::io::Result<()> {
        std::fs::create_dir_all(dir)?;
        std::fs::write(
            dir.join("keyring.json"),
            serde_json::to_vec_pretty(self).unwrap_or_default(),
        )
    }

    pub fn load(dir: &Path) -> Option<Self> {
        let text = std::fs::read_to_string(dir.join("keyring.json")).ok()?;
        serde_json::from_str(&text).ok()
    }

    pub fn path(dir: &Path) -> PathBuf {
        dir.join("keyring.json")
    }
}

/// A recovery key the user writes down: 8 groups of 4 base32 characters.
pub fn new_recovery_key() -> String {
    let alphabet = b"ABCDEFGHJKLMNPQRSTUVWXYZ23456789";
    let hex = random_hex(32);
    let bytes = unhex(&hex).unwrap_or_default();
    let mut out = String::new();
    for (index, byte) in bytes.iter().enumerate() {
        if index > 0 && index % 4 == 0 {
            out.push('-');
        }
        out.push(alphabet[(*byte as usize) % alphabet.len()] as char);
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn unwraps_with_either_secret() {
        let recovery = new_recovery_key();
        let (keyring, key) = Keyring::create("correct horse battery", &recovery).unwrap();
        assert_eq!(keyring.unwrap_with("correct horse battery").as_deref(), Some(key.as_str()));
        assert_eq!(keyring.unwrap_with(&recovery).as_deref(), Some(key.as_str()));
        assert!(keyring.unwrap_with("wrong").is_none());
    }

    #[test]
    fn replaces_only_the_recovery_envelope() {
        let old = new_recovery_key();
        let (mut keyring, key) = Keyring::create("correct horse battery", &old).unwrap();
        let new = new_recovery_key();
        assert!(keyring.replace_recovery(&new, &key));
        assert_eq!(keyring.unwrap_with("correct horse battery").as_deref(), Some(key.as_str()));
        assert_eq!(keyring.unwrap_with(&new).as_deref(), Some(key.as_str()));
        assert!(keyring.unwrap_with(&old).is_none());
    }

    #[test]
    fn recovery_key_has_the_expected_shape() {
        let key = new_recovery_key();
        assert_eq!(key.len(), 8 * 4 + 7);
        assert!(key.chars().all(|c| c == '-' || c.is_ascii_alphanumeric()));
    }
}
