use std::path::Path;

use arcula_core::Store;
use clap::Parser;
use tracing_subscriber::EnvFilter;

mod paths;

use arcula_server::cli::{
    AccountCmd, Cli, Command, KeyCmd, OnboardingCmd, ServiceCmd,
};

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
        Command::Login { url, key } => {
            arcula_server::cli::login(&url, key)?;
        }
        Command::Import {
            path: export,
            account,
        } => {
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
        Command::Api(api) => {
            arcula_server::cli::run_api(api).map_err(std::io::Error::other)?;
        }
    }
    Ok(())
}
