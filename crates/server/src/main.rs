// SPDX-License-Identifier: AGPL-3.0-only
use std::path::{Path, PathBuf};

use arcula_core::{StorageKind, Store};
use arcula_server::tpm::{self, SystemTpm, TpmPaths};
use clap::{Parser, Subcommand};
use tracing_subscriber::EnvFilter;

mod paths;

#[derive(Parser)]
#[command(name = "scribe", version, about = "Scribe — personal memory server")]
struct Cli {
    /// Database file. Defaults to the data directory of this OS.
    #[arg(long, global = true, env = "ARCULA_DB")]
    db: Option<PathBuf>,

    #[command(subcommand)]
    command: Command,
}

#[derive(Subcommand)]
enum Command {
    /// Create the database and its schema.
    Init,
    /// Record that a backup of the data folder just succeeded (`status` shows it as
    /// `last_backup_at`). Call it from the backup job, after the copy is verified.
    BackupDone,
    /// Manage accounts.
    Account {
        #[command(subcommand)]
        cmd: AccountCmd,
    },
    /// Manage the read-only code copies of the code map.
    Code {
        #[command(subcommand)]
        cmd: CodeCmd,
    },
    /// Manage API keys.
    Key {
        #[command(subcommand)]
        cmd: KeyCmd,
    },
    /// Import voice keys (lv_) from an account-service database, hashes as they are.
    ImportVoiceKeys {
        /// Path of the source SQLite database (its voice_keys table).
        #[arg(long)]
        from: String,
        /// Owner written on the imported keys (the account that will manage them here).
        #[arg(long)]
        owner: String,
        /// Count what would be imported, change nothing.
        #[arg(long)]
        dry_run: bool,
    },
    /// Run the HTTP server: site and /mcp.
    Serve {
        /// Address(es) to listen on, comma-separated.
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
    /// Connect this machine to a Scribe instance.
    Login {
        url: String,
        /// API key; asked on the terminal when omitted.
        #[arg(long)]
        key: Option<String>,
    },
    /// Show the account bound to this machine.
    Whoami,
    /// List the memory spaces.
    Spaces,
    /// Search the memory.
    Recall { query: String },
    /// Read a note by id.
    Read {
        id: String,
        #[arg(long)]
        space: Option<String>,
    },
    /// Write a note.
    Remember {
        #[arg(long)]
        space: String,
        text: String,
        #[arg(long)]
        title: Option<String>,
    },
    /// Show the pinned todo of a space.
    Todo { space: String },
    /// Counts by type and sizes.
    Stats {
        #[arg(long)]
        space: Option<String>,
        #[arg(long)]
        json: bool,
    },
    /// Import a Scribe export (folder) into an account.
    Import {
        path: PathBuf,
        #[arg(long)]
        account: String,
    },
    /// Add what is new or changed in a source export (folder), by id, to an
    /// account memory: never replaces, never deletes (use with --db of the account).
    SyncImport {
        path: PathBuf,
        #[arg(long)]
        account: String,
        /// Report what would be appended without writing.
        #[arg(long)]
        dry_run: bool,
    },
    /// Reprendre les lignes ouvertes d'un fichier de to-do markdown en cartes, dans un
    /// coffre dédié (le fichier n'est jamais modifié ; `--dry-run` montre sans écrire).
    TodoImport {
        file: PathBuf,
        #[arg(long)]
        account: String,
        #[arg(long)]
        vault: String,
        /// Montrer le compte et les intitulés sans rien écrire.
        #[arg(long)]
        dry_run: bool,
        /// Base du compte à ouvrir (par défaut `<instance>/accounts/<compte>/arcula.db`) ; sert à essayer sur une copie.
        #[arg(long)]
        account_db: Option<std::path::PathBuf>,
    },
    /// Copy the active rows of one base into another (idempotent, key by columns,
    /// `--dry-run` first). Use with --db of the instance and --account (the account base is opened for you).
    BaseCopy {
        #[arg(long)]
        account: String,
        #[arg(long)]
        from: String,
        #[arg(long)]
        to: String,
        #[arg(long, default_value = "copie")]
        origin_app: String,
        /// Key columns, comma separated.
        #[arg(long, default_value = "date,source")]
        key: String,
        #[arg(long)]
        dry_run: bool,
        /// Base du compte à ouvrir (par défaut `<instance>/accounts/<compte>/arcula.db`) ; sert à simuler sur une copie.
        #[arg(long)]
        account_db: Option<std::path::PathBuf>,
    },
    /// Migrate the health tables to one table per data type: merge the two signs journals into
    /// "Symptômes", carry the training log v1 to v2, optionally clean identity keys of the daily
    /// rows and retire the replaced tables (rows are never deleted). Idempotent: always run
    /// with --dry-run first. Use with --db of the instance and --account.
    HealthMigrate {
        #[arg(long)]
        account: String,
        /// Space of the health tables.
        #[arg(long)]
        space: String,
        /// Report the counts without writing anything (not even the backup).
        #[arg(long)]
        dry_run: bool,
        /// Folder of the dated exports of every touched table (required unless --dry-run).
        #[arg(long)]
        backup_dir: Option<std::path::PathBuf>,
        /// Remove date of birth, sex, skin type and blood type from the `extra` of the daily rows.
        #[arg(long)]
        scrub_identity: bool,
        /// Retire the rows of the replaced tables once carried. Reversible with --restore-old.
        #[arg(long)]
        retire_old: bool,
        /// Bring back the rows retired by --retire-old (instead of migrating).
        #[arg(long)]
        restore_old: bool,
        /// Base du compte à ouvrir (par défaut `<instance>/accounts/<compte>/arcula.db`) ; sert à simuler sur une copie.
        #[arg(long)]
        account_db: Option<std::path::PathBuf>,
    },
    /// Per-space counts of the account memory (active notes, pins, bases, active rows, files), as JSON.
    SpaceCounts {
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
    /// Automatic unlock at boot with the TPM 2.0 chip (Linux).
    Tpm {
        #[command(subcommand)]
        cmd: TpmCmd,
    },
    /// Rescue: open the encrypted database with its passphrase and serve it.
    Unlock {
        /// Address(es) to listen on, comma-separated.
        #[arg(long, env = "ARCULA_BIND", default_value = "127.0.0.1:8791")]
        bind: String,
        /// Mark this instance as reachable through a public route.
        #[arg(long, env = "ARCULA_PUBLIC")]
        public: bool,
    },
}

#[derive(Subcommand)]
enum TpmCmd {
    /// Show TPM availability and enrollment state.
    Status {
        /// Print machine-readable JSON.
        #[arg(long)]
        json: bool,
    },
    /// Seal the database passphrase with the TPM (prompted on the terminal).
    Enroll,
    /// Revoke the enrollment; the passphrase still opens the database.
    Disable,
    /// Revoke then seal again, after a motherboard change.
    Reenroll,
}

#[derive(Subcommand)]
enum AccountCmd {
    /// Create an account.
    Create {
        id: String,
        #[arg(long)]
        email: Option<String>,
    },
    /// Autorise, une seule fois, la reprise d'un compte existant par un compte Loculus.
    AllowClaim { id: String },
    /// Donne (ou retire avec --remove) les droits d'administration de l'instance.
    Admin {
        id: String,
        #[arg(long)]
        remove: bool,
    },
}

#[derive(Subcommand)]
enum OnboardingCmd {
    /// Allow the first account for a few minutes, even through a public route.
    Open {
        #[arg(long, default_value_t = 15)]
        minutes: i64,
    },
}

#[derive(Subcommand)]
enum ServiceCmd {
    /// Print the unit file for this OS on stdout.
    Print {
        #[arg(long, default_value = "127.0.0.1:8791")]
        bind: String,
    },
}

#[derive(Subcommand)]
enum CodeCmd {
    /// Print a filtered, read-only copy of the committed sources of a local git repository.
    Pack {
        repository: PathBuf,
        #[arg(long, default_value = "HEAD")]
        revision: String,
        #[arg(long)]
        name: String,
    },
    /// Read one revision of owner/name from the host and store its copy for one account.
    Fetch {
        account: String,
        repository: String,
        #[arg(long, default_value = "HEAD")]
        revision: String,
    },
    /// Store the copy read on standard input for one account (see the code map of the explorer).
    Add { account: String, name: String },
    /// List the copies of one account.
    List { account: String },
}

#[derive(Subcommand)]
enum KeyCmd {
    /// Create a key and print it once.
    Create {
        account: String,
        #[arg(long)]
        label: Option<String>,
        /// Comma-separated space grants: `space` (lecture + écriture), `space:deposit` (écriture sans lecture), `space:read` (lecture seule).
        #[arg(long)]
        spaces: Option<String>,
        /// `memory` (mémoire seulement), `admin` ou `health` (dépôt de relevés `vitals_day`, `symptom` et `status_period` seulement, exige --spaces). Par défaut : `memory` avec --spaces, `admin` sinon.
        #[arg(long)]
        scope: Option<String>,
        /// Durée de validité en jours (sans valeur : la clé n'expire pas).
        #[arg(long)]
        expires_days: Option<u32>,
        /// La clé `health` peut aussi déposer des séances de sport (kind `workout`). Refusé sans cette option.
        #[arg(long)]
        workouts: bool,
    },
    /// Show the spaces of an existing key, add one or remove one. The key itself does not change.
    Spaces {
        account: String,
        /// Label of the key, or its identifier when several active keys share the label.
        key: String,
        /// Space to add: `space`, `space:read` or `space:deposit`.
        #[arg(long, conflicts_with = "remove")]
        add: Option<String>,
        /// Space to remove.
        #[arg(long)]
        remove: Option<String>,
    },
    /// Give an existing health key the right to deposit workouts. The key itself does not change.
    Workouts {
        account: String,
        /// Label of the key, or its identifier when several active keys share the label.
        key: String,
        /// Take the right back.
        #[arg(long)]
        remove: bool,
    },
}

fn main() -> Result<std::process::ExitCode, Box<dyn std::error::Error>> {
    // The confined helper of the thumbnails: before any thread or any option.
    let mut args = std::env::args_os().skip(1);
    if args.next().is_some_and(|first| first == arcula_server::derive::SANDBOX_ARG) {
        return Ok(arcula_server::derive::sandbox_main(args.collect()));
    }
    let cli = Cli::parse();
    run(cli)?;
    Ok(std::process::ExitCode::SUCCESS)
}

#[tokio::main]
async fn run(cli: Cli) -> Result<(), Box<dyn std::error::Error>> {
    if let Command::Code { cmd: CodeCmd::Pack { repository, revision, name } } = &cli.command {
        let copy = arcula_server::codemap::pack(repository, revision, name)?;
        eprintln!("{} files, left out: {:?}", copy.files.len(), copy.skipped);
        serde_json::to_writer(std::io::stdout().lock(), &copy)?;
        return Ok(());
    }
    let path = match cli.db.clone() {
        Some(path) => path,
        None => paths::default_database(matches!(
            cli.command,
            Command::Account { .. }
                | Command::Code { .. }
                | Command::Key { .. }
                | Command::Mcp { .. }
                | Command::Onboarding { .. }
        ))?,
    };
    arcula_server::refuse_account_database(&path)?;
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent)?;
    }

    match cli.command {
        Command::Init => {
            Store::open(&path)?;
            println!("database ready: {}", path.display());
        }
        Command::BackupDone => {
            // Never create a database here: a wrong path must fail, not look backed up.
            if !path.is_file() {
                return Err(format!("no database at {}", path.display()).into());
            }
            Store::open(&path)?.set_setting("last_backup_at", &arcula_core::now().to_string())?;
            println!("backup recorded");
        }
        Command::Account { cmd } => {
            let store = Store::open(&path)?;
            match cmd {
                AccountCmd::Create { id, email } => {
                    store.create_account(&id, email.as_deref())?;
                    println!("account created: {id}");
                }
                AccountCmd::AllowClaim { id } => {
                    if !store.account_exists(&id)? {
                        return Err(format!("compte inconnu : {id}").into());
                    }
                    store.set_setting(&format!("loculus_claim_ok:{id}"), "ok")?;
                    println!("reprise de {id} autorisee une fois");
                }
                AccountCmd::Admin { id, remove } => {
                    if !store.account_exists(&id)? {
                        return Err(format!("compte inconnu : {id}").into());
                    }
                    store.set_admin(&id, !remove)?;
                    println!("{id} : administrateur = {}", !remove);
                }
            }
        }
        Command::ImportVoiceKeys { from, owner, dry_run } => {
        let store = Store::open(&path)?;
        let source = rusqlite::Connection::open(&from)
            .map_err(|e| format!("base source illisible ({from}) : {e}"))?;
        let mut statement = source
            .prepare(
                "SELECT name, key_hash, created, expires, revoked, last_used FROM voice_keys",
            )
            .map_err(|e| format!("table voice_keys introuvable : {e}"))?;
        let rows = statement
            .query_map([], |row| {
                Ok(arcula_core::store::VoiceKeyImport {
                    owner: owner.clone(),
                    name: row.get::<_, Option<String>>(0)?.unwrap_or_else(|| "cle vocale".into()),
                    key_hash: row.get::<_, String>(1)?,
                    created_at: row.get::<_, i64>(2)?,
                    expires_at: row.get::<_, Option<i64>>(3)?,
                    revoked_at: row.get::<_, Option<i64>>(4)?,
                    last_used_at: row.get::<_, Option<i64>>(5)?,
                })
            })?
            .collect::<Result<Vec<_>, _>>()
            .map_err(|e| format!("lecture des cles : {e}"))?;
        let now = arcula_core::now();
        let actives = rows
            .iter()
            .filter(|r| r.revoked_at.is_none() && r.expires_at.map_or(true, |e| e > now))
            .count();
        let revoquees = rows.iter().filter(|r| r.revoked_at.is_some()).count();
        let expirees = rows
            .iter()
            .filter(|r| r.revoked_at.is_none() && r.expires_at.map_or(false, |e| e <= now))
            .count();
        println!("source : {} cles ({} actives, {} revoquees, {} expirees)", rows.len(), actives, revoquees, expirees);
        if dry_run {
            println!("essai : rien n'est ecrit");
            return Ok(());
        }
        let (imported, skipped) = store.voice_keys_import(&rows)?;
        let liste = store.voice_keys_list(&owner)?;
        let apres_actives = liste
            .iter()
            .filter(|k| k.revoked_at.is_none() && k.expires_at.map_or(true, |e| e > now))
            .count();
        println!(
            "cible : {} importees, {} ignorees (deja presentes) ; {} cles au total pour ce proprietaire, {} actives",
            imported, skipped, liste.len(), apres_actives
        );
    }
    Command::Code { cmd } => {
            let data = path.parent().ok_or("the database has no folder")?;
            match cmd {
                CodeCmd::Pack { .. } => {}
                CodeCmd::Fetch { account, repository, revision } => {
                    let name = arcula_server::repo::name_of(&repository).ok_or("repository: owner/name expected")?;
                    let fetched = arcula_server::repo::fetch(data, &repository, &revision)?;
                    let copy = arcula_server::codemap::pack(fetched.path(), "FETCH_HEAD", name)?;
                    let copy = arcula_server::codemap::add(data, &account, name, copy)?;
                    println!("{name}: {} files at {}, left out: {:?}", copy.files.len(), copy.revision, copy.skipped);
                }
                CodeCmd::Add { account, name } => {
                    // Raw text takes more room once escaped: twice the source limit is plenty.
                    let input = std::io::Read::take(std::io::stdin().lock(), 160 * 1024 * 1024);
                    let copy = arcula_server::codemap::add(data, &account, &name, serde_json::from_reader(input)?)?;
                    println!("{name}: {} files at {}, left out: {:?}", copy.files.len(), copy.revision, copy.skipped);
                }
                CodeCmd::List { account } => {
                    for name in arcula_server::codemap::copies(data, &account) {
                        println!("{name}");
                    }
                }
            }
        }
    Command::Key { cmd } => {
            let mut store = Store::open(&path)?;
            match cmd {
                KeyCmd::Spaces { account, key, add, remove } => {
                    use arcula_server::key_spaces::Change;
                    let change = match (add.as_deref(), remove.as_deref()) {
                        (Some(space), _) => Change::Add(space),
                        (None, Some(space)) => Change::Remove(space),
                        (None, None) => Change::Show,
                    };
                    let spaces = arcula_server::key_spaces::change(&mut store, &path, &account, &key, change)?;
                    println!("{key} : {}", spaces.as_deref().unwrap_or("tous les espaces"));
                }
                KeyCmd::Create { account, label, spaces, scope, expires_days, workouts } => {
                    let spaces = match spaces.as_deref() {
                        Some(list) => arcula_core::normalize_space_grants(list)?,
                        None => None,
                    };
                    let scope = match scope.as_deref() {
                        Some("memory") => "memory",
                        Some("admin") => "admin",
                        Some("health") => {
                            if spaces.is_none() {
                                return Err("la portée health exige --spaces (un espace en écriture)".into());
                            }
                            "health"
                        }
                        Some(other) => {
                            return Err(format!("portée inconnue : {other} (memory, admin ou health)").into())
                        }
                        None if spaces.is_some() => "memory",
                        None => "admin",
                    };
                    if workouts && scope != "health" {
                        return Err("--workouts exige --scope health".into());
                    }
                    let expires_at =
                        expires_days.map(|days| arcula_core::now() + i64::from(days) * 86400);
                    let (key, key_id) = store.create_key_full(
                        &account,
                        label.as_deref().unwrap_or("clé"),
                        scope,
                        expires_at,
                        spaces.as_deref(),
                    )?;
                    if workouts {
                        store.set_key_workouts(&account, &key_id, true)?;
                    }
                    println!("{key}");
                }
                KeyCmd::Workouts { account, key, remove } => {
                    let found: Vec<_> = store
                        .list_keys(&account)?
                        .into_iter()
                        .filter(|info| info.revoked_at.is_none() && (info.name == key || info.key_id == key))
                        .collect();
                    let info = match found.as_slice() {
                        [info] => info,
                        [] => return Err(format!("aucune clé active « {key} »").into()),
                        several => {
                            let ids: Vec<&str> = several.iter().map(|info| info.key_id.as_str()).collect();
                            return Err(format!("plusieurs clés « {key} », donner l'identifiant : {}", ids.join(", ")).into());
                        }
                    };
                    if !store.set_key_workouts(&account, &info.key_id, !remove)? {
                        return Err(format!("la clé « {} » n'a pas la portée health", info.name).into());
                    }
                    println!("{} : séances {}", info.name, if remove { "refusées" } else { "acceptées" });
                }
            }
        }
        Command::Serve { bind, public } => {
            let store = open_database(&path)?;
            serve(store, bind, public, path.clone()).await?;
        }
        Command::Mcp { account } => {
            let store = Store::open(&path)?;
            if !store.account_exists(&account)? {
                return Err(format!("compte inconnu : {account}").into());
            }
            arcula_server::stdio::run(store, &account, path.clone())?;
        }
        Command::Login { url, key } => {
            arcula_server::cli::login(&url, key)?;
        }
        Command::Whoami => {
            let (url, key) = arcula_server::cli::require()?;
            let result = arcula_server::cli::call(&url, &key, "whoami", serde_json::json!({}))?;
            println!("{}", arcula_server::cli::text_of(&result));
        }
        Command::Spaces => {
            let (url, key) = arcula_server::cli::require()?;
            let result =
                arcula_server::cli::call(&url, &key, "spaces_list", serde_json::json!({}))?;
            arcula_server::cli::print_json(&result);
        }
        Command::Recall { query } => {
            let (url, key) = arcula_server::cli::require()?;
            let result = arcula_server::cli::call(
                &url,
                &key,
                "memory_search",
                serde_json::json!({ "query": query }),
            )?;
            arcula_server::cli::print_json(&result);
        }
        Command::Read { id, space } => {
            let (url, key) = arcula_server::cli::require()?;
            let space = match space {
                Some(space) => space,
                None => {
                    let found = arcula_server::cli::call(
                        &url,
                        &key,
                        "memory_search",
                        serde_json::json!({ "query": id }),
                    )?;
                    let text = arcula_server::cli::text_of(&found);
                    let value: serde_json::Value = serde_json::from_str(&text).unwrap_or_default();
                    value
                        .pointer("/hits/0/space")
                        .and_then(|value| value.as_str())
                        .unwrap_or("inbox")
                        .to_string()
                }
            };
            let result = arcula_server::cli::call(
                &url,
                &key,
                "memory_read",
                serde_json::json!({ "space": space, "note_id": id }),
            )?;
            arcula_server::cli::print_json(&result);
        }
        Command::Remember { space, text, title } => {
            let (url, key) = arcula_server::cli::require()?;
            let title = title.unwrap_or_else(|| {
                text.lines().next().unwrap_or("Note").chars().take(80).collect()
            });
            let result = arcula_server::cli::call(
                &url,
                &key,
                "memory_write",
                serde_json::json!({ "space": space, "title": title, "body": text }),
            )?;
            arcula_server::cli::print_json(&result);
        }
        Command::Stats { space, json } => {
            let (url, key) = arcula_server::cli::require()?;
            let result = arcula_server::cli::call(
                &url,
                &key,
                "stats",
                serde_json::json!({ "space": space }),
            )?;
            if json {
                arcula_server::cli::print_json(&result);
            } else {
                let text = arcula_server::cli::text_of(&result);
                let value: serde_json::Value = serde_json::from_str(&text).unwrap_or_default();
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
        Command::Todo { space } => {
            let (url, key) = arcula_server::cli::require()?;
            let result = arcula_server::cli::call(
                &url,
                &key,
                "memory_search",
                serde_json::json!({ "query": "todo", "space": space }),
            )?;
            arcula_server::cli::print_json(&result);
        }
        Command::Import { path: export, account } => {
            let progress = std::sync::Arc::new(std::sync::Mutex::new(
                arcula_server::import::ImportProgress::default(),
            ));
            arcula_server::import::run(export, path.clone(), account, progress.clone());
            let state = progress.lock().unwrap();
            match &state.error {
                Some(error) => eprintln!("import failed: {error}"),
                None => println!(
                    "imported {} notes, {} bases, {} dashboards in {} spaces",
                    state.notes, state.bases, state.dashboards, state.spaces_done
                ),
            }
        }
        Command::SyncImport { path: export, account, dry_run } => {
            let mut store = Store::open(&path).map_err(|e| format!("base illisible : {e}"))?;
            let blobs = path.parent().map(|dir| dir.join("blobs"));
            let mut last = None;
            for attempt in 0..4 {
                match arcula_server::import::sync_incremental_with(&mut store, &export, &account, dry_run, blobs.as_deref()) {
                    Ok(report) => {
                        last = Some(Ok(report));
                        break;
                    }
                    Err(error) if attempt < 3 && error.contains("locked") => {
                        std::thread::sleep(std::time::Duration::from_secs(2));
                    }
                    Err(error) => {
                        last = Some(Err(error));
                        break;
                    }
                }
            }
            match last {
                Some(Ok(report)) => println!("{}", serde_json::to_string_pretty(&report)?),
                Some(Err(error)) => {
                    eprintln!("sync-import failed: {error}");
                    std::process::exit(1);
                }
                None => std::process::exit(1),
            }
        }
        Command::TodoImport { file, account, vault, dry_run, account_db } => {
            let markdown = std::fs::read_to_string(&file).map_err(|e| format!("fichier illisible : {e}"))?;
            let source = file.display().to_string();
            let lines = arcula_server::todo_import::open_lines(&markdown);
            let titles: Vec<String> = if dry_run {
                println!("{} lignes ouvertes, rien écrit (--dry-run)", lines.len());
                lines.iter().map(|line| line.text.clone()).collect()
            } else {
                // Comme `base-copy` : la base de l'instance avec `--db`, celle du compte ouverte ici.
                let account_dir = path.parent().unwrap_or_else(|| std::path::Path::new(".")).join("accounts").join(&account);
                if arcula_server::keyring::Keyring::path(&account_dir).exists() {
                    return Err("compte chiffré : l'import en ligne de commande n'est pas pris en charge".into());
                }
                let target = account_db.unwrap_or_else(|| account_dir.join("arcula.db"));
                if !target.exists() {
                    return Err(format!("base du compte introuvable : {}", target.display()).into());
                }
                let mut store = Store::open(&target).map_err(|e| format!("base illisible : {e}"))?;
                let written = arcula_server::todo_import::write(
                    &mut store,
                    &account,
                    &vault,
                    &source,
                    &lines,
                    arcula_core::now(),
                )?;
                println!("{} cartes dans le coffre « {} »", written.titles.len(), written.vault);
                written.titles
            };
            for title in &titles {
                println!("- {title}");
            }
        }
        Command::BaseCopy { account, from, to, origin_app, key, dry_run, account_db } => {
            if account.is_empty() || account == "." || account == ".." || account.contains(['/', '\\', '\0']) {
                return Err("compte invalide".into());
            }
            let account_dir = path.parent().unwrap_or_else(|| std::path::Path::new(".")).join("accounts").join(&account);
            if arcula_server::keyring::Keyring::path(&account_dir).exists() {
                return Err("compte chiffré : la copie en ligne de commande n'est pas prise en charge".into());
            }
            let target = account_db.unwrap_or_else(|| account_dir.join("arcula.db"));
            if !target.exists() {
                return Err(format!("base du compte introuvable : {}", target.display()).into());
            }
            let mut store = Store::open(&target).map_err(|e| format!("base illisible : {e}"))?;
            let options = arcula_server::base_copy::CopyOptions {
                account: &account,
                from: &from,
                to: &to,
                origin_app: &origin_app,
                key: key.split(',').map(|k| k.trim().to_owned()).filter(|k| !k.is_empty()).collect(),
                dry_run,
            };
            match arcula_server::base_copy::copy_rows(&mut store, &options) {
                Ok(report) => println!("{}", serde_json::to_string_pretty(&report)?),
                Err(error) => {
                    eprintln!("base-copy failed: {error}");
                    std::process::exit(1);
                }
            }
        }
        Command::HealthMigrate { account, space, dry_run, backup_dir, scrub_identity, retire_old, restore_old, account_db } => {
            if account.is_empty() || account == "." || account == ".." || account.contains(['/', '\\', '\0']) {
                return Err("compte invalide".into());
            }
            let account_dir = path.parent().unwrap_or_else(|| std::path::Path::new(".")).join("accounts").join(&account);
            if arcula_server::keyring::Keyring::path(&account_dir).exists() {
                return Err("compte chiffré : la migration en ligne de commande n'est pas prise en charge".into());
            }
            let target = account_db.unwrap_or_else(|| account_dir.join("arcula.db"));
            if !target.exists() {
                return Err(format!("base du compte introuvable : {}", target.display()).into());
            }
            let mut store = Store::open(&target).map_err(|e| format!("base illisible : {e}"))?;
            let blobs = account_dir.join("blobs");
            let options = arcula_server::health::migrate::Options {
                account: &account,
                space: &space,
                backup_dir: backup_dir.as_deref(),
                dry_run,
                scrub_identity,
                retire_old,
                restore_old,
                blobs_dir: Some(blobs.as_path()),
            };
            match arcula_server::health::migrate::migrate(&mut store, &options) {
                Ok(report) => println!("{}", serde_json::to_string_pretty(&report)?),
                Err(error) => {
                    eprintln!("health-migrate failed: {error}");
                    std::process::exit(1);
                }
            }
        }
        Command::SpaceCounts { account } => {
            let store = Store::open(&path).map_err(|e| format!("base illisible : {e}"))?;
            let state = store.state()?;
            let mut out: std::collections::BTreeMap<String, serde_json::Value> = Default::default();
            for ((owner, space), _) in state.spaces.iter() {
                if owner != &account {
                    continue;
                }
                let notes: Vec<_> = state
                    .notes
                    .values()
                    .filter(|n| n.account == account && &n.space == space)
                    .filter(|n| matches!(n.status, arcula_core::NoteStatus::Active | arcula_core::NoteStatus::Confirmed))
                    .collect();
                let bases: Vec<_> = state
                    .live_bases(&account)
                    .filter(|b| &b.space == space)
                    .collect();
                let rows: usize = bases.iter().map(|b| b.rows.len()).sum();
                let files = state
                    .files
                    .values()
                    .filter(|f| f.account == account && &f.space == space && f.status == arcula_core::FileStatus::Active)
                    .count();
                out.insert(
                    space.clone(),
                    serde_json::json!({
                        "notes": notes.len(),
                        "pins": notes.iter().filter(|n| n.pinned).count(),
                        "bases": bases.len(),
                        "rows": rows,
                        "files": files,
                    }),
                );
            }
            println!("{}", serde_json::to_string_pretty(&out)?);
        }
        Command::Onboarding { cmd } => match cmd {
            OnboardingCmd::Open { minutes } => {
                let store = Store::open(&path)?;
                let expires_at = store.open_onboarding_window(minutes)?;
                let deadline = chrono::DateTime::from_timestamp(expires_at, 0)
                    .map(|at| at.with_timezone(&chrono::Local))
                    .map(|at| at.format("%H:%M").to_string())
                    .unwrap_or_else(|| expires_at.to_string());
                tracing::info!(expires_at, "onboarding window opened");
                println!("fenêtre ouverte jusqu'à {deadline}");
            }
        },
        Command::Service { cmd } => match cmd {
            ServiceCmd::Print { bind } => {
                let bin = std::env::current_exe()?;
                let data = path
                    .parent()
                    .map(Path::to_path_buf)
                    .unwrap_or_else(arcula_server::paths::data_dir);
                print!("{}", arcula_server::service::render(&bin, &data, &bind));
            }
        },
        Command::Tpm { cmd } => {
            let data = path
                .parent()
                .map(Path::to_path_buf)
                .unwrap_or_else(arcula_server::paths::data_dir);
            let tpm_paths = TpmPaths::from_env(&data);
            let tpm = SystemTpm;
            match cmd {
                TpmCmd::Status { json } => {
                    let status = tpm::status(&tpm, &tpm_paths);
                    if json {
                        println!("{}", serde_json::to_string_pretty(&status)?);
                    } else {
                        print_tpm_status(&status);
                    }
                }
                TpmCmd::Enroll => {
                    require_encrypted(&path)?;
                    let passphrase = arcula_server::cli::read_new_passphrase()?;
                    verify_passphrase(&path, &passphrase)?;
                    tpm::enroll(&tpm, &tpm_paths, &passphrase)?;
                    println!("Déverrouillage automatique activé : la base se déverrouille seule au démarrage.");
                }
                TpmCmd::Disable => {
                    tpm::disable(&tpm_paths)?;
                    println!("Déverrouillage automatique désactivé : la base reste chiffrée et se déverrouille avec la phrase de passe.");
                }
                TpmCmd::Reenroll => {
                    require_encrypted(&path)?;
                    let passphrase = arcula_server::cli::read_new_passphrase()?;
                    verify_passphrase(&path, &passphrase)?;
                    tpm::reenroll(&tpm, &tpm_paths, &passphrase)?;
                    println!("Nouvel enrôlement TPM enregistré.");
                }
            }
        }
        Command::Unlock { bind, public } => {
            if !path.exists() {
                return Err(format!("Base introuvable : {}", path.display()).into());
            }
            match Store::detect_storage(&path)? {
                StorageKind::SqlCipher => {}
                StorageKind::Sqlite => {
                    return Err("Cette base n'est pas chiffrée : rien à déverrouiller.".into())
                }
            }
            let passphrase = arcula_server::cli::read_passphrase("Phrase de passe : ")?;
            let store = Store::open_with_key(&path, &passphrase)
                .map_err(|_| "Phrase de passe incorrecte ou base illisible.")?;
            println!("Base déverrouillée.");
            serve(store, bind, public, path.clone()).await?;
        }
        Command::Verify => {
            let store = Store::open(&path)?;
            let checked = store.verify_chain()?;
            println!("{checked} events, chain ok");
        }
    }
    Ok(())
}

async fn serve(
    store: Store,
    bind: String,
    public: bool,
    path: PathBuf,
) -> Result<(), Box<dyn std::error::Error>> {
    tracing_subscriber::fmt()
        .with_env_filter(
            EnvFilter::try_from_default_env().unwrap_or_else(|_| EnvFilter::new("info")),
        )
        .init();
    let mut addresses: Vec<String> = bind
        .split(',')
        .map(|item| item.trim().to_string())
        .filter(|item| !item.is_empty())
        .collect();
    if addresses.is_empty() {
        addresses.push("127.0.0.1:8791".to_string());
    }
    let app = arcula_server::app_at(store, public, path);
    // At boot, a TPM-sealed passphrase also unlocks any account memory whose
    // keyring accepts it. Without a TPM the site keeps asking for the
    // passphrase, exactly as before.
    if let Ok(passphrase) = arcula_server::tpm::unseal_passphrase(&SystemTpm, &app.tpm_paths) {
        let accounts = app
            .store
            .lock()
            .ok()
            .and_then(|store| store.accounts().ok())
            .unwrap_or_default();
        for account in accounts {
            let dir = app.accounts_dir.join(&account);
            if let Some(keyring) = arcula_server::keyring::Keyring::load(&dir) {
                if let Some(key) = keyring.unwrap_with(passphrase.trim()) {
                    if let Ok(mut keys) = app.unlock_keys.lock() {
                        keys.insert(account, key);
                    }
                }
            }
        }
    }
    arcula_server::watchdog::spawn_runtime_tick();
    arcula_server::voice::spawn_worker(app.clone());
    let flusher = app.clone();
    tokio::spawn(async move {
        let mut interval = tokio::time::interval(std::time::Duration::from_secs(30));
        loop {
            interval.tick().await;
            let app = flusher.clone();
            let _ = tokio::task::spawn_blocking(move || {
                if let Some(store) = app.store.lock_for(std::time::Duration::from_secs(5)) {
                    let _ = store.flush_key_uses();
                }
            })
            .await;
        }
    });
    let ticker = app.clone();
    tokio::spawn(async move {
        let mut interval = tokio::time::interval(std::time::Duration::from_secs(60));
        loop {
            interval.tick().await;
            // Both wait for the store: keep them off the async workers.
            let worker = ticker.clone();
            let _ = tokio::task::spawn_blocking(move || {
                arcula_server::markdown::tick(&worker);
                worker.janitor_tick();
            })
            .await;
        }
    });
    let mut handles = Vec::new();
    for address in &addresses {
        let listener = tokio::net::TcpListener::bind(address).await?;
        println!("Scribe listening on http://{address}");
        let router = arcula_server::router_with_app(app.clone());
        handles.push(tokio::spawn(async move {
            axum::serve(
                listener,
                router.into_make_service_with_connect_info::<std::net::SocketAddr>(),
            )
            .await
        }));
    }
    if arcula_server::watchdog::start(app.store.clone()) {
        println!("Chien de garde systemd arme");
    }
    arcula_server::watchdog::ready();
    for handle in handles {
        handle.await??;
    }
    Ok(())
}

/// Open the database at boot. Plain SQLite opens directly. SQLCipher first
/// looks for the passphrase unsealed by systemd (`LoadCredentialEncrypted=`),
/// then tries the TPM itself; otherwise it reports the rescue command.
fn open_database(path: &Path) -> Result<Store, Box<dyn std::error::Error>> {
    if !path.exists() {
        return Ok(Store::open(path)?);
    }
    match Store::detect_storage(path)? {
        StorageKind::Sqlite => Ok(Store::open(path)?),
        StorageKind::SqlCipher => {
            if let Some(directory) = std::env::var_os("CREDENTIALS_DIRECTORY") {
                let file = PathBuf::from(directory).join(tpm::CREDENTIAL_NAME);
                if let Ok(passphrase) = std::fs::read_to_string(&file) {
                    return Ok(Store::open_with_key(path, passphrase.trim_end_matches('\n'))?);
                }
            }
            let data = path
                .parent()
                .map(Path::to_path_buf)
                .unwrap_or_else(arcula_server::paths::data_dir);
            let tpm_paths = TpmPaths::from_env(&data);
            match tpm::unseal_passphrase(&SystemTpm, &tpm_paths) {
                Ok(passphrase) => Ok(Store::open_with_key(path, &passphrase)?),
                Err(_) => Err(
                    "Base chiffrée verrouillée. Lancez `scribe unlock` pour saisir la phrase de passe."
                        .into(),
                ),
            }
        }
    }
}

fn require_encrypted(path: &Path) -> Result<(), String> {
    if Store::is_encrypted(path) {
        Ok(())
    } else {
        Err("La base n'est pas chiffrée : activez d'abord le stockage chiffré SQLCipher."
            .to_string())
    }
}

fn verify_passphrase(path: &Path, passphrase: &str) -> Result<(), String> {
    Store::open_with_key(path, passphrase)
        .map(|_| ())
        .map_err(|_| "Phrase de passe incorrecte ou base illisible.".to_string())
}

fn print_tpm_status(status: &tpm::Status) {
    if status.available {
        println!("TPM 2.0 : disponible");
    } else {
        println!("TPM 2.0 : indisponible");
        if let Some(reason) = &status.reason {
            println!("Raison : {reason}");
        }
    }
    if status.enrolled {
        println!("Enrôlement : actif — se déverrouille seule au démarrage");
    } else {
        println!("Enrôlement : inactif — verrouillée après chaque redémarrage");
    }
    println!("Credential : {}", status.credential_path);
    if let Some(at) = status.enrolled_at {
        let when = chrono::DateTime::from_timestamp(at, 0)
            .map(|at| at.with_timezone(&chrono::Local))
            .map(|at| at.format("%Y-%m-%d %H:%M").to_string())
            .unwrap_or_else(|| at.to_string());
        println!("Enrôlé le : {when}");
    }
    if let Some(error) = &status.last_error {
        println!("Dernière erreur de descellement : {error}");
    }
}
