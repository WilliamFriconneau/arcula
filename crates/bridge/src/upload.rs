// SPDX-License-Identifier: AGPL-3.0-only
//! The deposit of one audio to a Scribe server, by the route the server
//! already serves (`/voice/upload`: start, PUT by chunks, finish).
//! The key and the server's address come from the caller; neither is stored.

use std::time::Duration;

use serde_json::{Value, json};

/// The biggest chunk one PUT takes, whatever the server says: a server that
/// answers something wild does not pin the app's memory down.
const CHUNK_MAX: i64 = 64 * 1024 * 1024;

/// Why a deposit failed: the network or the server's own trouble does not
/// count against the item, a refusal (4xx) does.
#[derive(Debug)]
pub enum Reason {
    /// Nothing answered, or the answer came too late.
    Network,
    /// The server refused: wrong key, bad request, too big. `0` is the
    /// address itself, refused before any request leaves.
    Refused(u16),
    /// The server failed on its own side.
    Server(u16),
}

/// A deposit that failed, with what the server said.
#[derive(Debug)]
pub struct DepositError {
    pub reason: Reason,
    pub message: String,
}

impl DepositError {
    /// True when this must not count as an attempt against the item.
    pub fn harmless(&self) -> bool {
        matches!(self.reason, Reason::Network | Reason::Server(_))
    }
}

impl std::fmt::Display for DepositError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{}", self.message)
    }
}

impl std::error::Error for DepositError {}

/// Sends one audio to a Scribe server. `base` is the server's address
/// (`https://scribe.example.net`); a plain `http://` is refused unless it
/// points at this machine (`localhost`, `127.0.0.1`, `[::1]`).
pub struct Scribe {
    base: String,
    key: String,
    agent: ureq::Agent,
}

impl Scribe {
    pub fn new(base: &str, key: &str) -> Result<Scribe, DepositError> {
        let base = base.trim().trim_end_matches('/').to_string();
        match base.strip_prefix("http://") {
            Some(rest) => {
                let host = rest.split('/').next().unwrap_or("");
                let hostname = match host.strip_prefix('[') {
                    Some(inside) => inside.split(']').next().unwrap_or(""),
                    None => host.rsplit_once(':').map_or(host, |(h, _)| h),
                };
                if !["localhost", "127.0.0.1", "::1"].contains(&hostname) {
                    return Err(DepositError {
                        reason: Reason::Refused(0),
                        message: format!(
                            "the address {base} is not secure: https:// is required, except on this machine"
                        ),
                    });
                }
            }
            None if !base.starts_with("https://") => {
                return Err(DepositError {
                    reason: Reason::Refused(0),
                    message: format!("the address {base} must start with https://"),
                });
            }
            None => {}
        }
        let agent = ureq::Agent::new_with_config(
            ureq::config::Config::builder()
                .timeout_connect(Some(Duration::from_secs(10)))
                .timeout_global(Some(Duration::from_secs(600)))
                .build(),
        );
        Ok(Scribe {
            base,
            key: key.to_string(),
            agent,
        })
    }

    /// True when the server answers and the key is accepted.
    pub fn check(&self) -> Result<(), DepositError> {
        self.agent
            .get(&format!("{}/v1/models", self.base))
            .header("Authorization", format!("Bearer {}", self.key))
            .call()
            .map_err(error_of)?;
        Ok(())
    }

    /// Asks the server to take an audio of `size` bytes. The chunk size the
    /// server chose comes back: it must be sane, or the deposit stops here.
    pub fn start(
        &self,
        title: &str,
        source_name: &str,
        mime: &str,
        size: u64,
    ) -> Result<(String, usize), DepositError> {
        let start = json!({
            "title": title,
            "space": "journal",
            "size_bytes": size,
            "source_name": source_name,
            "mime": mime,
        });
        let response = self.post("/voice/upload/start", &start)?;
        let task_id = response
            .get("task_id")
            .and_then(Value::as_str)
            .ok_or_else(|| DepositError {
                reason: Reason::Network,
                message: "the server did not answer a task id".into(),
            })?
            .to_string();
        let chunk_size = response
            .get("chunk_size")
            .and_then(Value::as_i64)
            .unwrap_or(0);
        if chunk_size <= 0 || chunk_size > CHUNK_MAX {
            return Err(DepositError {
                reason: Reason::Server(0),
                message: format!("the server asked for chunks of {chunk_size} bytes: refusing"),
            });
        }
        Ok((task_id, chunk_size as usize))
    }

    /// Where an interrupted deposit stands: `None` when the server knows
    /// nothing of the task any more, else `(status, next_offset)`.
    pub fn status(&self, task_id: &str) -> Result<Option<(String, usize)>, DepositError> {
        match self
            .get(&format!("/voice/upload/{task_id}"))
            .map(|v| {
                (
                    v.get("status").and_then(Value::as_str).unwrap_or("").to_string(),
                    v.get("next_offset").and_then(Value::as_i64).unwrap_or(0) as usize,
                )
            }) {
            Ok(pair) => Ok(Some(pair)),
            Err(e) => match e.reason {
                Reason::Refused(404) => Ok(None),
                _ => Err(e),
            },
        }
    }

    pub fn put_chunk(&self, task_id: &str, offset: usize, bytes: &[u8]) -> Result<(), DepositError> {
        let response = self
            .agent
            .put(&format!("{}/voice/upload/{task_id}/{offset}", self.base))
            .header("Authorization", format!("Bearer {}", self.key))
            .header("Content-Type", "application/octet-stream")
            .send(bytes)
            .map_err(error_of)?;
        let status = response.status().as_u16();
        if !(200..300).contains(&status) {
            return Err(DepositError {
                reason: Reason::Refused(status),
                message: format!("chunk refused (HTTP {status})"),
            });
        }
        Ok(())
    }

    pub fn finish(&self, task_id: &str) -> Result<(), DepositError> {
        self.post(&format!("/voice/upload/{task_id}/finish"), &json!({}))?;
        Ok(())
    }

    fn post(&self, path: &str, body: &Value) -> Result<Value, DepositError> {
        let mut response = self
            .agent
            .post(&format!("{}{}", self.base, path))
            .header("Authorization", format!("Bearer {}", self.key))
            .header("Content-Type", "application/json")
            .send(serde_json::to_string(body).unwrap_or_default().as_bytes())
            .map_err(error_of)?;
        let status = response.status().as_u16();
        let value = response
            .body_mut()
            .read_json::<Value>()
            .map_err(|e| DepositError { reason: Reason::Network, message: e.to_string() })?;
        if status >= 500 {
            return Err(DepositError { reason: Reason::Server(status), message: message_of(&value, status) });
        }
        if status >= 400 {
            return Err(DepositError { reason: Reason::Refused(status), message: message_of(&value, status) });
        }
        Ok(value)
    }

    fn get(&self, path: &str) -> Result<Value, DepositError> {
        let mut response = self
            .agent
            .get(&format!("{}{}", self.base, path))
            .header("Authorization", format!("Bearer {}", self.key))
            .call()
            .map_err(error_of)?;
        let status = response.status().as_u16();
        let value = response
            .body_mut()
            .read_json::<Value>()
            .map_err(|e| DepositError { reason: Reason::Network, message: e.to_string() })?;
        if status >= 500 {
            return Err(DepositError { reason: Reason::Server(status), message: message_of(&value, status) });
        }
        if status >= 400 {
            return Err(DepositError { reason: Reason::Refused(status), message: message_of(&value, status) });
        }
        Ok(value)
    }
}

/// ureq hands the 4xx and 5xx over as `StatusCode`: the server's own words are
/// not in the error, its code is. Anything else is the network's.
fn error_of(error: ureq::Error) -> DepositError {
    match &error {
        ureq::Error::StatusCode(status) => {
            let status = *status;
            let message = match status {
                401 => "the key was refused".into(),
                404 => "no such route on this server".into(),
                409 => "the deposit conflicted".into(),
                413 => "the audio is too big for one request".into(),
                s if s >= 500 => format!("the server failed (HTTP {s})"),
                s => format!("HTTP {s}"),
            };
            if status >= 500 {
                DepositError { reason: Reason::Server(status), message }
            } else {
                DepositError { reason: Reason::Refused(status), message }
            }
        }
        other => DepositError { reason: Reason::Network, message: other.to_string() },
    }
}

fn message_of(value: &Value, status: u16) -> String {
    value
        .get("error")
        .and_then(|e| {
            e.get("message")
                .and_then(Value::as_str)
                .map(String::from)
                .or_else(|| e.as_str().map(String::from))
        })
        .unwrap_or_else(|| format!("HTTP {status}"))
}
