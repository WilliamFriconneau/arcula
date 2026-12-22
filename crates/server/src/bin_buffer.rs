// SPDX-License-Identifier: AGPL-3.0-only
//! `arcula-buffer` : tampon frontal d'Arcula (voir `arcula_server::buffer`).
use std::path::PathBuf;
use std::time::Duration;

use arcula_server::buffer::{router, Buffer, Config};
use clap::Parser;

#[derive(Parser)]
#[command(name = "arcula-buffer", about = "Tampon frontal de Loculus Scribe : met les ecritures en attente quand Loculus Scribe est indisponible")]
struct Args {
    /// Adresses d'ecoute, separees par des virgules.
    #[arg(long, env = "ARCULA_BUFFER_LISTEN", default_value = "127.0.0.1:8791")]
    listen: String,
    /// Adresse d'Arcula.
    #[arg(long, env = "ARCULA_BUFFER_UPSTREAM", default_value = "127.0.0.1:8792")]
    upstream: String,
    /// Dossier de la file (jamais dans un depot).
    #[arg(long, env = "ARCULA_BUFFER_DIR", default_value = "/var/lib/arcula-buffer")]
    dir: PathBuf,
    /// Taille maximale de la file, en Mo.
    #[arg(long, env = "ARCULA_BUFFER_MAX_MB", default_value_t = 5120)]
    max_mb: u64,
    /// Age maximal de la plus ancienne ecriture en attente, en heures.
    #[arg(long, env = "ARCULA_BUFFER_MAX_HOURS", default_value_t = 168)]
    max_hours: u64,
    /// Delai de reponse d'Arcula pour une ecriture, en secondes.
    #[arg(long, env = "ARCULA_BUFFER_FORWARD_SECS", default_value_t = 30)]
    forward_secs: u64,
    /// Commande d'alerte (sh -c).
    #[arg(long, env = "ARCULA_BUFFER_ALERT_CMD")]
    alert_cmd: Option<String>,
}

#[tokio::main]
async fn main() -> Result<(), Box<dyn std::error::Error>> {
    let args = Args::parse();
    let mut cfg = Config::new(&args.upstream, &args.dir);
    cfg.max_bytes = args.max_mb * 1024 * 1024;
    cfg.max_age = Duration::from_secs(args.max_hours * 3600);
    cfg.forward_timeout = Duration::from_secs(args.forward_secs);
    cfg.alert_cmd = args.alert_cmd;
    let buffer = Buffer::new(cfg)?;
    tokio::spawn(buffer.clone().replay_loop());
    let mut handles = Vec::new();
    for address in args.listen.split(',').map(str::trim).filter(|a| !a.is_empty()) {
        let listener = tokio::net::TcpListener::bind(address).await?;
        println!("arcula-buffer sur http://{address} -> {}", args.upstream);
        let app = router(buffer.clone());
        handles.push(tokio::spawn(async move {
            axum::serve(listener, app.into_make_service_with_connect_info::<std::net::SocketAddr>()).await
        }));
    }
    // Chien de garde systemd : le battement prouve que l'executeur tourne.
    if let (Ok(socket), Some(micros)) = (
        std::env::var("NOTIFY_SOCKET"),
        std::env::var("WATCHDOG_USEC").ok().and_then(|v| v.parse::<u64>().ok()),
    ) {
        let every = Duration::from_micros(micros / 3).max(Duration::from_secs(1));
        tokio::spawn(async move {
            loop {
                let _ = arcula_server::watchdog::notify_to(&socket, "WATCHDOG=1");
                tokio::time::sleep(every).await;
            }
        });
    }
    arcula_server::watchdog::ready();
    for handle in handles {
        handle.await??;
    }
    Ok(())
}
