// SPDX-License-Identifier: AGPL-3.0-only
use std::io::IsTerminal;
use std::path::PathBuf;

use clap::{Parser, Subcommand};
use serde_json::{json, Value};

#[derive(Parser)]
#[command(name = "arcula", version, about = "Arcula — personal memory server")]
pub struct Cli {
    /// Database file. Defaults to the data directory of this OS.
    #[arg(long, global = true, env = "ARCULA_DB")]
    pub db: Option<PathBuf>,

    #[command(subcommand)]
    pub command: Command,
}

#[derive(Subcommand)]
pub enum Command {
    /// Create the database and its schema.
    Init,
    /// Manage accounts.
    Account {
        #[command(subcommand)]
        cmd: AccountCmd,
    },
    /// Manage API keys.
    Key {
        #[command(subcommand)]
        cmd: KeyCmd,
    },
    /// Run the HTTP server: site and /mcp.
    Serve {
        /// Address to listen on.
        #[arg(long, env = "ARCULA_BIND", default_value = "127.0.0.1:8791")]
        bind: String,
        /// Mark this instance as reachable through a public route.
        #[arg(long, env = "ARCULA_PUBLIC")]
        public: bool,
    },
    /// Speak MCP over stdin/stdout for a local assistant.
    Mcp {
        /// Account used by this stdio session.
        #[arg(long, env = "ARCULA_ACCOUNT")]
        account: String,
    },
    /// Check the journal hash chain.
    Verify,
    /// Connect this machine to an Arcula instance.
    Login {
        url: String,
        /// API key; asked on the terminal when omitted.
        #[arg(long)]
        key: Option<String>,
    },
    /// Import an Arcula export (folder) into an account.
    Import {
        path: PathBuf,
        #[arg(long)]
        account: String,
    },
    /// Manage the temporary first-account installation window.
    Onboarding {
        #[command(subcommand)]
        cmd: OnboardingCmd,
    },
    /// Print the service definition for this OS (systemd, launchd, sc.exe).
    Service {
        #[command(subcommand)]
        cmd: ServiceCmd,
    },
    /// Commands that speak to an instance, named like the MCP tools.
    #[command(flatten)]
    Api(ApiCommand),
}

#[derive(Subcommand)]
pub enum AccountCmd {
    /// Create an account.
    Create {
        id: String,
        #[arg(long)]
        email: Option<String>,
    },
}

#[derive(Subcommand)]
pub enum OnboardingCmd {
    /// Allow the first account for a few minutes, even through a public route.
    Open {
        #[arg(long, default_value_t = 15)]
        minutes: i64,
    },
}

#[derive(Subcommand)]
pub enum ServiceCmd {
    /// Print the unit file for this OS on stdout.
    Print {
        #[arg(long, default_value = "127.0.0.1:8791")]
        bind: String,
    },
}

#[derive(Subcommand)]
pub enum KeyCmd {
    /// Create a key and print it once.
    Create {
        account: String,
        #[arg(long)]
        label: Option<String>,
    },
}

/// Every command of this group exists with the same name as an MCP tool.
#[derive(Subcommand)]
pub enum ApiCommand {
    /// Help: version, storage, state and guides, even when the memory is locked.
    #[command(name = "aide")]
    Aide,
    /// Instance status (admin key).
    #[command(name = "status")]
    Status,
    /// Show the account bound to this machine.
    #[command(name = "whoami")]
    Whoami,
    /// Counts by type and sizes.
    #[command(name = "stats")]
    Stats {
        #[arg(long)]
        space: Option<String>,
        #[arg(long)]
        json: bool,
    },
    /// List the memory spaces.
    #[command(name = "spaces_list", alias = "spaces")]
    SpacesList,
    /// Search the memory.
    #[command(name = "memory_search", alias = "recall")]
    MemorySearch {
        query: String,
        #[arg(long)]
        space: Option<String>,
        #[arg(long)]
        limit: Option<u32>,
    },
    /// Read a note by id.
    #[command(name = "memory_read", alias = "read")]
    MemoryRead {
        id: String,
        #[arg(long)]
        space: Option<String>,
    },
    /// Write a note.
    #[command(name = "memory_write", alias = "remember")]
    MemoryWrite {
        #[arg(long)]
        space: String,
        text: String,
        #[arg(long)]
        title: Option<String>,
    },
    /// Retract a note; the journal keeps every version.
    #[command(name = "memory_retract")]
    MemoryRetract {
        #[arg(long)]
        space: String,
        id: String,
    },
    /// Show the pinned todo of a space.
    #[command(name = "todo")]
    Todo { space: String },
    /// List the keys of the account: name, scope, dates and state (admin key).
    #[command(name = "keys_list")]
    KeysList,
    /// Storage of the instance: kind and sizes (admin key).
    #[command(name = "storage_list")]
    StorageList,
    /// State of the last import (admin key).
    #[command(name = "import_status")]
    ImportStatus,
    /// Last janitor pass and pending work (admin key).
    #[command(name = "janitor_status")]
    JanitorStatus,
    /// Run the janitor (admin key).
    #[command(name = "janitor_run")]
    JanitorRun {
        /// Only show what would change.
        #[arg(long)]
        dry_run: bool,
    },
    /// List the notes the janitor proposes to retract (admin key).
    #[command(name = "janitor_review")]
    JanitorReview,
    /// List account anomalies (refused accesses), newest first.
    #[command(name = "anomalies")]
    Anomalies {
        /// Only anomalies at or after this Unix time.
        #[arg(long)]
        since: Option<i64>,
        /// Most anomalies returned (1 to 200).
        #[arg(long)]
        limit: Option<u32>,
    },
    /// Store raw health records read from a JSON file (or - for stdin).
    #[command(name = "health_ingest")]
    HealthIngest {
        #[arg(long)]
        space: String,
        #[arg(long)]
        source: String,
        /// JSON array of {kind, id, data}.
        #[arg(long)]
        records: String,
    },
    /// Ingest health notes of a space; dry run unless --dry-run false.
    #[command(name = "health_ingest_notes")]
    HealthIngestNotes {
        #[arg(long)]
        from_space: String,
        #[arg(long)]
        source: String,
        #[arg(long)]
        dry_run: Option<bool>,
    },
    /// Add a row to a typed table.
    #[command(name = "base_add")]
    BaseAdd {
        #[arg(long)]
        space: String,
        #[arg(long)]
        base_id: String,
        row: Vec<String>,
    },
    /// Replace a row of a typed table.
    #[command(name = "base_update")]
    BaseUpdate {
        #[arg(long)]
        space: String,
        #[arg(long)]
        base_id: String,
        index: usize,
        row: Vec<String>,
    },
}

/// The MCP-equivalent command group, for surface alignment checks.
pub fn api_command() -> clap::Command {
    use clap::Subcommand as _;
    ApiCommand::augment_subcommands(clap::Command::new("arcula"))
}

pub fn config_path() -> PathBuf {
    let base = std::env::var("XDG_CONFIG_HOME")
        .map(PathBuf::from)
        .unwrap_or_else(|_| {
            PathBuf::from(std::env::var("HOME").unwrap_or_else(|_| ".".into())).join(".config")
        });
    base.join("arcula").join("credentials.json")
}

pub fn load() -> Option<(String, String)> {
    let text = std::fs::read_to_string(config_path()).ok()?;
    let value: Value = serde_json::from_str(&text).ok()?;
    Some((
        value.get("url")?.as_str()?.to_string(),
        value.get("key")?.as_str()?.to_string(),
    ))
}

pub fn save(url: &str, key: &str) -> std::io::Result<()> {
    let path = config_path();
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent)?;
    }
    let body = json!({ "url": url.trim_end_matches('/'), "key": key });
    std::fs::write(&path, serde_json::to_vec_pretty(&body).unwrap_or_default())?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o600))?;
    }
    Ok(())
}

pub fn call(url: &str, key: &str, tool: &str, arguments: Value) -> Result<Value, String> {
    let body = json!({
        "jsonrpc": "2.0",
        "id": 1,
        "method": "tools/call",
        "params": { "name": tool, "arguments": arguments }
    });
    let response = ureq::post(&format!("{}/mcp", url.trim_end_matches('/')))
        .header("Authorization", &format!("Bearer {key}"))
        .header("Content-Type", "application/json")
        .send(body.to_string())
        .map_err(|error| format!("connexion à {url} impossible : {error}"))?;
    let value: Value = response
        .into_body()
        .read_json()
        .map_err(|error| format!("réponse illisible : {error}"))?;
    if let Some(error) = value.get("error") {
        return Err(error
            .get("message")
            .and_then(Value::as_str)
            .unwrap_or("erreur")
            .to_string());
    }
    let result = value.get("result").cloned().unwrap_or(Value::Null);
    if result.get("isError").and_then(Value::as_bool) == Some(true) {
        let text = result
            .pointer("/content/0/text")
            .and_then(Value::as_str)
            .unwrap_or("erreur");
        return Err(render_error(url, text));
    }
    Ok(result)
}

/// Turn a structured MCP error into a readable message with its guide.
fn render_error(url: &str, text: &str) -> String {
    let Ok(value) = serde_json::from_str::<Value>(text) else {
        return text.to_string();
    };
    let Some(error) = value.get("error") else {
        return text.to_string();
    };
    let message = error
        .get("message")
        .and_then(Value::as_str)
        .unwrap_or("erreur");
    let mut out = message.to_string();
    if let Some(detail) = error.get("detail").and_then(Value::as_str) {
        out.push_str(&format!("\nDétail : {detail}"));
    }
    if let Some(steps) = error.get("guide").and_then(Value::as_array) {
        for step in steps.iter().filter_map(Value::as_str) {
            out.push_str(&format!("\n  - {step}"));
        }
    }
    out.push_str(&format!("\nAide : {}/aide", url.trim_end_matches('/')));
    out
}

pub fn text_of(result: &Value) -> String {
    result
        .pointer("/content/0/text")
        .and_then(Value::as_str)
        .unwrap_or("")
        .to_string()
}

pub fn login(url: &str, key: Option<String>) -> Result<(), String> {
    let key = match key {
        Some(key) => key,
        None => {
            if std::io::stdin().is_terminal() {
                rpassword::prompt_password("Clé d'accès (ark_...) : ")
                    .map_err(|error| error.to_string())?
            } else {
                return Err("Aucune clé fournie. Utilisez --key ou un terminal.".to_string());
            }
        }
    };
    let result = call(url, key.trim(), "whoami", json!({}))?;
    let account = text_of(&result);
    save(url, key.trim()).map_err(|error| error.to_string())?;
    println!("Connecté à {url} en tant que {account}");
    Ok(())
}

/// Read a secret from the controlling terminal (`/dev/tty`). Secrets are never
/// accepted as command-line arguments and never echoed.
pub fn read_passphrase(prompt: &str) -> Result<String, String> {
    rpassword::prompt_password(prompt)
        .map_err(|error| format!("lecture sur le terminal impossible : {error}"))
}

/// Read the same secret twice; refuses an empty or differing entry.
pub fn read_new_passphrase() -> Result<String, String> {
    let first = read_passphrase("Phrase de passe de la base : ")?;
    if first.is_empty() {
        return Err("La phrase de passe est vide.".to_string());
    }
    let again = read_passphrase("Répétez la phrase de passe : ")?;
    if first != again {
        return Err("Les deux saisies diffèrent.".to_string());
    }
    Ok(first)
}

pub fn require() -> Result<(String, String), String> {
    load().ok_or_else(|| {
        "Aucune instance connectée. Lancez : arcula login <adresse> --key <clé>".to_string()
    })
}

pub fn print_json(value: &Value) {
    if let Ok(text) = serde_json::from_str::<Value>(
        value
            .pointer("/content/0/text")
            .and_then(Value::as_str)
            .unwrap_or("null"),
    ) {
        println!("{}", serde_json::to_string_pretty(&text).unwrap_or_default());
    } else {
        println!("{}", text_of(value));
    }
}

fn call_connected(tool: &str, arguments: Value) -> Result<Value, String> {
    let (url, key) = require()?;
    call(&url, &key, tool, arguments)
}

pub fn run_api(api: ApiCommand) -> Result<(), String> {
    match api {
        ApiCommand::Whoami => {
            let result = call_connected("whoami", json!({}))?;
            println!("{}", text_of(&result));
        }
        ApiCommand::Aide => print_json(&call_connected("aide", json!({}))?),
        ApiCommand::BaseAdd {
            space,
            base_id,
            row,
        } => {
            let result = call_connected(
                "base_add",
                json!({ "space": space, "base_id": base_id, "row": row }),
            )?;
            print_json(&result);
        }
        ApiCommand::BaseUpdate {
            space,
            base_id,
            index,
            row,
        } => {
            let result = call_connected(
                "base_update",
                json!({ "space": space, "base_id": base_id, "index": index, "row": row }),
            )?;
            print_json(&result);
        }
        ApiCommand::Anomalies { since, limit } => {
            let mut arguments = json!({});
            if let Some(since) = since {
                arguments["since"] = json!(since);
            }
            if let Some(limit) = limit {
                arguments["limit"] = json!(limit);
            }
            print_json(&call_connected("anomalies", arguments)?);
        }
        ApiCommand::HealthIngest {
            space,
            source,
            records,
        } => {
            let raw = if records == "-" {
                std::io::read_to_string(std::io::stdin()).map_err(|error| error.to_string())?
            } else {
                std::fs::read_to_string(&records).map_err(|error| error.to_string())?
            };
            let records: Value = serde_json::from_str(&raw)
                .map_err(|error| format!("JSON invalide : {error}"))?;
            print_json(&call_connected(
                "health_ingest",
                json!({ "space": space, "source": source, "records": records }),
            )?);
        }
        ApiCommand::HealthIngestNotes {
            from_space,
            source,
            dry_run,
        } => {
            let mut arguments = json!({ "from_space": from_space, "source": source });
            if let Some(dry_run) = dry_run {
                arguments["dry_run"] = json!(dry_run);
            }
            print_json(&call_connected("health_ingest_notes", arguments)?);
        }
        ApiCommand::Status => print_json(&call_connected("status", json!({}))?),
        ApiCommand::SpacesList => print_json(&call_connected("spaces_list", json!({}))?),
        ApiCommand::MemorySearch {
            query,
            space,
            limit,
        } => {
            let mut args = json!({ "query": query });
            if let Some(space) = space {
                args["space"] = json!(space);
            }
            if let Some(limit) = limit {
                args["limit"] = json!(limit);
            }
            print_json(&call_connected("memory_search", args)?);
        }
        ApiCommand::MemoryRead { id, space } => {
            let space = match space {
                Some(space) => space,
                None => {
                    let found = call_connected(
                        "memory_search",
                        json!({ "query": id }),
                    )?;
                    let text = text_of(&found);
                    let value: Value = serde_json::from_str(&text).unwrap_or_default();
                    value
                        .pointer("/hits/0/space")
                        .and_then(Value::as_str)
                        .unwrap_or("inbox")
                        .to_string()
                }
            };
            print_json(&call_connected(
                "memory_read",
                json!({ "space": space, "note_id": id }),
            )?);
        }
        ApiCommand::MemoryWrite {
            space,
            text,
            title,
        } => {
            let title =
                title.unwrap_or_else(|| text.lines().next().unwrap_or("Note").chars().take(80).collect());
            print_json(&call_connected(
                "memory_write",
                json!({ "space": space, "title": title, "body": text }),
            )?);
        }
        ApiCommand::MemoryRetract { space, id } => print_json(&call_connected(
            "memory_retract",
            json!({ "space": space, "note_id": id }),
        )?),
        ApiCommand::Todo { space } => {
            print_json(&call_connected("todo", json!({ "space": space }))?)
        }
        ApiCommand::KeysList => print_json(&call_connected("keys_list", json!({}))?),
        ApiCommand::StorageList => print_json(&call_connected("storage_list", json!({}))?),
        ApiCommand::ImportStatus => print_json(&call_connected("import_status", json!({}))?),
        ApiCommand::JanitorStatus => print_json(&call_connected("janitor_status", json!({}))?),
        ApiCommand::JanitorRun { dry_run } => print_json(&call_connected(
            "janitor_run",
            json!({ "apply": !dry_run }),
        )?),
        ApiCommand::JanitorReview => print_json(&call_connected("janitor_review", json!({}))?),
        ApiCommand::Stats { space, json } => {
            let mut args = json!({});
            if let Some(space) = space {
                args["space"] = json!(space);
            }
            let result = call_connected("stats", args)?;
            if json {
                print_json(&result);
            } else {
                let text = text_of(&result);
                let value: Value = serde_json::from_str(&text).unwrap_or_default();
                println!(
                    "{} : {} notes, {} todo, {} instructions, {} états, {} rêvées, {} santé, {} bases ({} lignes), {} tableaux, {} octets",
                    value.get("scope").and_then(|v| v.as_str()).unwrap_or("mémoire"),
                    value.get("notes").and_then(|v| v.as_u64()).unwrap_or(0),
                    value.get("todo").and_then(|v| v.as_u64()).unwrap_or(0),
                    value.get("instructions").and_then(|v| v.as_u64()).unwrap_or(0),
                    value.get("etat").and_then(|v| v.as_u64()).unwrap_or(0),
                    value.get("reve").and_then(|v| v.as_u64()).unwrap_or(0),
                    value.get("sante").and_then(|v| v.as_u64()).unwrap_or(0),
                    value.get("bases").and_then(|v| v.as_u64()).unwrap_or(0),
                    value.get("base_rows").and_then(|v| v.as_u64()).unwrap_or(0),
                    value.get("dashboards").and_then(|v| v.as_u64()).unwrap_or(0),
                    value.get("text_bytes").and_then(|v| v.as_u64()).unwrap_or(0),
                );
            }
        }
    }
    Ok(())
}
