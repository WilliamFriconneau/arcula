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
}

impl App {
    pub fn new(store: Store) -> Self {
        App {
            store: Arc::new(Mutex::new(store)),
        }
    }
}

pub fn router(store: Store) -> Router {
    Router::new()
        .route("/healthz", get(healthz))
        .route("/mcp", post(mcp::handle).get(mcp::describe))
        .route("/", get(site::index))
        .route("/onboarding", post(site::onboarding))
        .route("/login", post(site::login))
        .route("/logout", post(site::logout))
        .route("/app", get(site::app_home))
        .with_state(App::new(store))
}

async fn healthz() -> axum::Json<serde_json::Value> {
    axum::Json(serde_json::json!({ "status": "ok", "service": "arcula" }))
}
