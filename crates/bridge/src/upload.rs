// SPDX-License-Identifier: AGPL-3.0-only
//! The deposit of one audio to a Scribe server, by the route the server
//! already serves (`/voice/upload`: start, PUT by chunks, finish).
//! The key and the server's address come from the caller; neither is stored.

use serde_json::{Value, json};

/// A deposit that failed, with what the server said.
#[derive(Debug)]
pub struct DepositError {
    pub status: u16,
    pub message: String,
}

impl std::fmt::Display for DepositError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        if self.status == 0 {
            write!(f, "{}", self.message)
        } else {
            write!(f, "{} (HTTP {})", self.message, self.status)
        }
    }
}

impl std::error::Error for DepositError {}

/// One audio deposited: the task the server transcribes, and its id.
#[derive(Debug)]
pub struct Deposit {
    pub task_id: String,
}

/// Sends one audio to a Scribe server. `base` is the server's address
/// (`https://scribe.example.net`, no trailing slash); `key` is a dictation
/// key (`lv_`) or the account's own key.
pub struct Scribe {
    pub base: String,
    pub key: String,
}

impl Scribe {
    /// Asks the server to take an audio of `size_bytes` bytes, then sends it by
    /// chunks at the size the server chose, then closes the task.
    pub fn deposit(
        &self,
        title: &str,
        source_name: &str,
        mime: &str,
        bytes: &[u8],
    ) -> Result<Deposit, DepositError> {
        let start = json!({
            "title": title,
            "space": "journal",
            "size_bytes": bytes.len(),
            "source_name": source_name,
            "mime": mime,
        });
        let response = self.post("/voice/upload/start", &start)?;
        let task_id = response
            .get("task_id")
            .and_then(Value::as_str)
            .ok_or_else(|| DepositError {
                status: 0,
                message: "the server did not answer a task id".into(),
            })?
            .to_string();
        let chunk_size = response
            .get("chunk_size")
            .and_then(Value::as_i64)
            .unwrap_or(4 * 1024 * 1024) as usize;
        let mut offset = 0usize;
        while offset < bytes.len() {
            let end = (offset + chunk_size).min(bytes.len());
            self.put_chunk(&task_id, offset, &bytes[offset..end])?;
            offset = end;
        }
        self.post(&format!("/voice/upload/{task_id}/finish"), &json!({}))?;
        Ok(Deposit { task_id })
    }

    /// True when the server answers and the key is accepted.
    pub fn check(&self) -> Result<(), DepositError> {
        let url = format!("{}/v1/models", self.base.trim_end_matches('/'));
        ureq::get(&url)
            .header("Authorization", format!("Bearer {}", self.key))
            .call()
            .map_err(error_of)?;
        Ok(())
    }

    fn post(&self, path: &str, body: &Value) -> Result<Value, DepositError> {
        let url = format!("{}{}", self.base.trim_end_matches('/'), path);
        let mut response = ureq::post(&url)
            .header("Authorization", format!("Bearer {}", self.key))
            .header("Content-Type", "application/json")
            .send(serde_json::to_string(body).unwrap_or_default().as_bytes())
            .map_err(error_of)?;
        let status = response.status().as_u16();
        let value = response
            .body_mut()
            .read_json::<Value>()
            .map_err(|e| DepositError { status, message: e.to_string() })?;
        if !(200..300).contains(&status) {
            return Err(DepositError {
                status,
                message: message_of(&value, status),
            });
        }
        Ok(value)
    }

    fn put_chunk(&self, task_id: &str, offset: usize, bytes: &[u8]) -> Result<(), DepositError> {
        let url = format!(
            "{}/voice/upload/{}/{}",
            self.base.trim_end_matches('/'),
            task_id,
            offset
        );
        let response = ureq::put(&url)
            .header("Authorization", format!("Bearer {}", self.key))
            .header("Content-Type", "application/octet-stream")
            .send(bytes)
            .map_err(error_of)?;
        let status = response.status().as_u16();
        if !(200..300).contains(&status) {
            return Err(DepositError {
                status,
                message: format!("chunk refused (HTTP {status})"),
            });
        }
        Ok(())
    }
}

/// ureq hands the 4xx and 5xx over as `StatusCode`: the server's own words are
/// not in the error, its code is.
fn error_of(error: ureq::Error) -> DepositError {
    match &error {
        ureq::Error::StatusCode(status) => DepositError {
            status: *status,
            message: match *status {
                401 => "the key was refused".into(),
                404 => "no such route on this server".into(),
                409 => "the deposit conflicted".into(),
                413 => "the audio is too big for one request".into(),
                _ => format!("HTTP {status}"),
            },
        },
        other => DepositError {
            status: 0,
            message: other.to_string(),
        },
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
