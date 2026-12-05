use std::path::{Path, PathBuf};

use arcula_core::Store;
use clap::{Parser, Subcommand};
use tracing_subscriber::EnvFilter;

mod paths;

#[derive(Parser)]
#[command(name = "arcula", version, about = "Arcula — personal memory server")]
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
}

#[derive(Subcommand)]
enum AccountCmd {
    /// Create an account.
    Create {
        id: String,
        #[arg(long)]
        email: Option<String>,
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
enum KeyCmd {
    /// Create a key and print it once.
    Create {
        account: String,
        #[arg(long)]
        label: Option<String>,
    },
}

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let cli = Cli::parse();
    run(cli)
}

#[tokio::main]
async fn run(cli: Cli) -> Result<(), Box<dyn std::error::Error>> {
    let path = cli
        .db
        .clone()
        .unwrap_or_else(|| paths::data_dir().join("arcula.db"));
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent)?;
    }

    match cli.command {
        Command::Init => {
            Store::open(&path)?;
            println!("database ready: {}", path.display());
        }
        Command::Account { cmd } => {
            let store = Store::open(&path)?;
            match cmd {
                AccountCmd::Create { id, email } => {
                    store.create_account(&id, email.as_deref())?;
                    println!("account created: {id}");
                }
            }
        }
        Command::Key { cmd } => {
            let store = Store::open(&path)?;
            match cmd {
                KeyCmd::Create { account, label } => {
                    let key = store.create_key(&account, label.as_deref())?;
                    println!("{key}");
                }
            }
        }
        Command::Serve { bind, public } => {
            tracing_subscriber::fmt()
                .with_env_filter(
                    EnvFilter::try_from_default_env().unwrap_or_else(|_| EnvFilter::new("info")),
                )
                .init();
            let store = Store::open(&path)?;
            let listener = tokio::net::TcpListener::bind(&bind).await?;
            println!("Arcula listening on http://{bind}");
            let app = arcula_server::router_at(store, public, path.clone());
            axum::serve(
                listener,
                app.into_make_service_with_connect_info::<std::net::SocketAddr>(),
            )
            .await?;
        }
        Command::Mcp { account } => {
            let store = Store::open(&path)?;
            arcula_server::stdio::run(store, &account)?;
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
        Command::Verify => {
            let store = Store::open(&path)?;
            let checked = store.verify_chain()?;
            println!("{checked} events, chain ok");
        }
    }
    Ok(())
}
