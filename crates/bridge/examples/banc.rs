// SPDX-License-Identifier: AGPL-3.0-only
//! A Scribe server for the app's own trial: one account, its key, a speech
//! engine that always answers the same sentence. Everything lives in a
//! temporary folder and stays on this machine.
//!
//! It takes its time to receive and to transcribe, so that each step can be
//! seen.
//!
//! `cargo run -p bridge --example banc -- <file>` writes the address, the key
//! and the way to sign in to `<file>`, as shell variables, then serves until it
//! is stopped.

use std::net::SocketAddr;
use std::time::Duration;

use arcula_core::Store;

const MOT_DE_PASSE: &str = "correct-horse";
const PHRASE: &str = "Bonjour la réunion de test";

fn main() {
    let sortie = std::env::args()
        .nth(1)
        .expect("the file to write the address in");
    let dossier = tempfile::tempdir().unwrap();
    let base = dossier.path().join("arcula.db");
    let store = Store::open(&base).unwrap();
    store.create_account("alice", None).unwrap();
    let key = store.create_key("alice", None).unwrap();
    let hash = arcula_server::site::hash_password(MOT_DE_PASSE).unwrap();
    store.set_password("alice", &hash).unwrap();
    let app = arcula_server::app_at(store, false, base);
    let scribe = servir(
        arcula_server::router_with_app(app.clone())
            .layer(axum::Extension(axum::extract::connect_info::ConnectInfo(
                SocketAddr::from(([127, 0, 0, 1], 0)),
            )))
            .layer(axum::middleware::from_fn(
                |request: axum::extract::Request, next: axum::middleware::Next| async {
                    if request.method() == axum::http::Method::PUT {
                        tokio::time::sleep(Duration::from_secs(8)).await;
                    }
                    next.run(request).await
                },
            )),
    );
    let moteur = servir(
        axum::Router::new()
            .route(
                "/v1/audio/transcriptions",
                axum::routing::post(|_: axum::body::Bytes| async {
                    tokio::time::sleep(Duration::from_secs(5)).await;
                    axum::Json(serde_json::json!({
                        "text": PHRASE,
                        "segments": [{ "start": 0.0, "end": 2.5, "text": PHRASE }],
                    }))
                }),
            )
            .layer(axum::extract::DefaultBodyLimit::max(64 * 1024 * 1024)),
    );
    ureq::post(format!("{scribe}/voice/settings"))
        .header("Authorization", format!("Bearer {key}"))
        .send_json(serde_json::json!({
            "engine": "remote",
            "remote_base": moteur,
            "remote_key": "k",
            "language": "fr",
        }))
        .expect("the engine is set");
    std::fs::write(&sortie, format!("SCRIBE_BASE={scribe}\nSCRIBE_KEY={key}\nSCRIBE_LOGIN=alice\nSCRIBE_PASSWORD={MOT_DE_PASSE}\n")).unwrap();
    loop {
        match arcula_server::voice::worker_step(&app) {
            Ok(true) => {}
            Ok(false) => std::thread::sleep(Duration::from_millis(200)),
            Err(e) => {
                eprintln!("{e}");
                std::thread::sleep(Duration::from_secs(1));
            }
        }
    }
}

/// Serves on an ephemeral port, in its own thread; returns the address.
fn servir(router: axum::Router) -> String {
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let port = listener.local_addr().unwrap().port();
    std::thread::spawn(move || {
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap();
        runtime.block_on(async move {
            listener.set_nonblocking(true).unwrap();
            let listener = tokio::net::TcpListener::from_std(listener).unwrap();
            axum::serve(listener, router).await.unwrap();
        });
    });
    format!("http://127.0.0.1:{port}")
}
