pub mod mcp;
pub mod paths;
pub mod service;
pub mod site;
pub mod stdio;

use std::sync::{Arc, Mutex};

use arcula_core::Store;
use axum::{
    routing::{get, post},
    Router,
};

#[derive(Clone)]
pub struct App {
    pub store: Arc<Mutex<Store>>,
    /// True when this instance is reachable through a public route.
    /// The owner can then be created only from a local or private network.
    pub public: bool,
}

impl App {
    pub fn new(store: Store) -> Self {
        App::with_public(store, public_from_env())
    }

    pub fn with_public(store: Store, public: bool) -> Self {
        App {
            store: Arc::new(Mutex::new(store)),
            public,
        }
    }
}

pub fn public_from_env() -> bool {
    std::env::var("ARCULA_PUBLIC").is_ok_and(|value| value == "1")
}

pub fn router(store: Store) -> Router {
    router_with(store, public_from_env())
}

pub fn router_with(store: Store, public: bool) -> Router {
    Router::new()
        .route("/healthz", get(healthz))
        .route("/mcp", post(mcp::handle).get(mcp::describe))
        .route("/", get(site::index))
        .route("/onboarding", post(site::onboarding))
        .route("/login", post(site::login))
        .route("/logout", post(site::logout))
        .route("/app", get(site::app_home))
        .route("/account", get(site::account_page))
        .route("/account/renew", post(site::renew_key))
        .with_state(App::with_public(store, public))
}

async fn healthz() -> axum::Json<serde_json::Value> {
    axum::Json(serde_json::json!({ "status": "ok", "service": "arcula" }))
}
