// SPDX-License-Identifier: AGPL-3.0-only
//! The deposit of one audio to a Scribe server, by the route the server
//! already serves (`/voice/upload`: start, PUT by chunks, finish).
//! The key and the server's address come from the caller; neither is stored.

use std::time::Duration;

use serde_json::{json, Value};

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
    /// The machine's own disk refused: not the network, not the server,
    /// and the deposit must not read it as harmless.
    Local,
    /// The server holds the task but it is going nowhere: `error`,
    /// `cancelled`, or a status the app does not know. The audio stays
    /// here, and the failure is counted.
    Dead,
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

    /// The failure in one word, for the app to say in the person's language.
    pub fn code(&self) -> &'static str {
        match self.reason {
            Reason::Network => "unreachable",
            Reason::Server(_) => "server",
            Reason::Refused(401) => "unauthorized",
            Reason::Refused(403) => "dictation_only",
            Reason::Refused(413) => "too_large",
            Reason::Refused(_) => "refused",
            Reason::Local => "local",
            Reason::Dead => "dead",
        }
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

/// The server's address, as the app may use it. Typed without a scheme, it
/// is an `https://` one.
pub(crate) fn address(typed: &str) -> Result<String, DepositError> {
    let base = typed.trim().trim_end_matches('/');
    let base = if base.contains("://") || base.is_empty() {
        base.to_string()
    } else {
        format!("https://{base}")
    };
    let refused = |message: String| DepositError {
        reason: Reason::Refused(0),
        message,
    };
    if let Some(rest) = base.strip_prefix("http://") {
        let host = rest.split('/').next().unwrap_or("");
        let hostname = match host.strip_prefix('[') {
            Some(inside) => inside.split(']').next().unwrap_or(""),
            None => host.rsplit_once(':').map_or(host, |(h, _)| h),
        };
        if !["localhost", "127.0.0.1", "::1"].contains(&hostname) {
            return Err(refused(format!(
                "the address {base} is not secure: https:// is required, except on this machine"
            )));
        }
    } else if !base.starts_with("https://") {
        return Err(refused(format!(
            "the address {base} must start with https://"
        )));
    }
    Ok(base)
}

pub(crate) fn agent(seconds: u64) -> ureq::Agent {
    ureq::Agent::new_with_config(
        ureq::config::Config::builder()
            // The status codes come back in the answer, not as errors: the
            // server's own words are in the body, and they are the ones to
            // show.
            .http_status_as_error(false)
            .timeout_connect(Some(Duration::from_secs(10)))
            .timeout_global(Some(Duration::from_secs(seconds)))
            .build(),
    )
}

/// What became of an audio the server took.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Fate {
    /// Waiting for the engine, or in it.
    Working,
    /// The note is there: `space/id`.
    Ready(String),
    /// It will never be a note, with the server's own words.
    Failed(String),
    /// The server does not know this audio.
    Unknown,
}

impl Scribe {
    pub fn new(base: &str, key: &str) -> Result<Scribe, DepositError> {
        Ok(Scribe {
            base: address(base)?,
            key: key.to_string(),
            agent: agent(600),
        })
    }

    /// The server answers, and this key may deposit: a route of the deposit
    /// itself is asked, one that changes nothing.
    pub fn check(&self) -> Result<(), DepositError> {
        let answer = self.get("/voice/tasks")?;
        if answer.is_null() {
            // Some other site answered with a page of its own.
            return Err(DepositError {
                reason: Reason::Refused(404),
                message: "this is not a Scribe server".into(),
            });
        }
        Ok(())
    }

    /// Where the transcription of an audio stands, once the server has it.
    pub fn fate(&self, task_id: &str) -> Result<Fate, DepositError> {
        let task = match self.get(&format!("/voice/task/{task_id}")) {
            Ok(task) => task,
            // Forgotten, or another account's: not this one's audio.
            Err(DepositError {
                reason: Reason::Refused(403 | 404),
                ..
            }) => return Ok(Fate::Unknown),
            Err(e) => return Err(e),
        };
        let text = |name: &str| task.get(name).and_then(Value::as_str).unwrap_or("");
        Ok(match text("status") {
            "done" if !text("note_id").is_empty() => {
                Fate::Ready(format!("{}/{}", text("space"), text("note_id")))
            }
            "error" | "cancelled" | "done" => Fate::Failed(text("error").to_string()),
            _ => Fate::Working,
        })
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
        match self.get(&format!("/voice/upload/{task_id}")).map(|v| {
            (
                v.get("status")
                    .and_then(Value::as_str)
                    .unwrap_or("")
                    .to_string(),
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

    pub fn put_chunk(
        &self,
        task_id: &str,
        offset: usize,
        bytes: &[u8],
    ) -> Result<(), DepositError> {
        let mut response = self
            .agent
            .put(&format!("{}/voice/upload/{task_id}/{offset}", self.base))
            .header("Authorization", format!("Bearer {}", self.key))
            .header("Content-Type", "application/octet-stream")
            .send(bytes)
            .map_err(error_of)?;
        let status = response.status().as_u16();
        let value = response
            .body_mut()
            .read_json::<Value>()
            .unwrap_or(Value::Null);
        self.answer_of(status, value).map(|_| ())
    }

    pub fn finish(&self, task_id: &str) -> Result<(), DepositError> {
        self.post(&format!("/voice/upload/{task_id}/finish"), &json!({}))?;
        Ok(())
    }

    /// One answer: the status decides, the server's own words are the
    /// message. Anything of 4xx is a refusal, anything of 5xx is the
    /// server's own trouble. A body that is not JSON counts as empty: the
    /// status alone still says what happened.
    fn answer_of(&self, status: u16, value: Value) -> Result<Value, DepositError> {
        if status >= 500 {
            return Err(DepositError {
                reason: Reason::Server(status),
                message: message_of(&value, status),
            });
        }
        if status >= 400 {
            return Err(DepositError {
                reason: Reason::Refused(status),
                message: message_of(&value, status),
            });
        }
        Ok(value)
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
            .unwrap_or(Value::Null);
        self.answer_of(status, value)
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
            .unwrap_or(Value::Null);
        self.answer_of(status, value)
    }
}

/// Only the wire's own troubles reach this: the status codes come back in
/// the answer itself (`http_status_as_error(false)`), so what lands here is
/// a connection that never opened or an answer that came too late.
fn error_of(error: ureq::Error) -> DepositError {
    DepositError {
        reason: Reason::Network,
        message: error.to_string(),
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_the_wire_and_the_server_are_harmless() {
        let network = DepositError {
            reason: Reason::Network,
            message: "x".into(),
        };
        let server = DepositError {
            reason: Reason::Server(500),
            message: "x".into(),
        };
        assert!(network.harmless());
        assert!(server.harmless());
        // A refusal counts against the item; so does a disk that refuses,
        // and so does a task the server is not going to treat.
        let refused = DepositError {
            reason: Reason::Refused(401),
            message: "x".into(),
        };
        let local = DepositError {
            reason: Reason::Local,
            message: "x".into(),
        };
        let dead = DepositError {
            reason: Reason::Dead,
            message: "x".into(),
        };
        assert!(!refused.harmless());
        assert!(!local.harmless());
        assert!(!dead.harmless());
    }
}
