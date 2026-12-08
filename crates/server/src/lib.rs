// SPDX-License-Identifier: AGPL-3.0-only
pub mod admin;
pub mod cli;
pub mod compat;
pub mod guard;
pub mod import;
pub mod markdown;
pub mod keyring;
pub mod janitor;
pub mod mcp;
pub mod oauth;
pub mod paths;
pub mod providers;
pub mod service;
pub mod stats;
pub mod site;
pub mod stdio;
pub mod tpm;

use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::{Arc, Mutex};

use crate::import::ImportProgress;
use arcula_core::{NewEvent, Store as MemoryStore};
use crate::tpm::{SystemTpm, Tpm, TpmPaths};

use arcula_core::Store;
use axum::{
    http::header,
    middleware::Next,
    response::Response,
    routing::{get, post},
    Router,
};

#[derive(Clone)]
pub struct App {
    pub store: Arc<Mutex<Store>>,
    /// True when this instance is reachable through a public route.
    /// The owner can then be created only from a local or private network.
    pub public: bool,
    /// Where the database lives; used by the importer.
    pub db_path: PathBuf,
    /// One memory database per account, under accounts/<id>/.
    pub accounts_dir: PathBuf,
    pub import: Arc<Mutex<ImportProgress>>,
    pub login_failures: Arc<Mutex<HashMap<String, (u32, i64)>>>,
    /// SQLCipher keys held in memory only, per account.
    pub unlock_keys: Arc<Mutex<HashMap<String, String>>>,
    /// Recovery key waiting for its four-character check, per account, with
    /// the character positions asked for.
    pub pending_recovery: Arc<Mutex<HashMap<String, (String, Vec<usize>)>>>,
    /// Pending WebAuthn ceremonies, keyed by an unguessable ceremony id.
    pub passkey_reg: Arc<Mutex<HashMap<String, (String, webauthn_rs::prelude::PasskeyRegistration)>>>,
    pub passkey_auth: Arc<Mutex<HashMap<String, webauthn_rs::prelude::PasskeyAuthentication>>>,
    /// TPM used by the storage page; replaced by a fake in tests.
    pub tpm: Arc<dyn Tpm + Send + Sync>,
    pub tpm_paths: TpmPaths,
    /// Guarded spaces for personal data, from the ARCULA_GUARD environment.
    pub guard: crate::guard::ContentGuard,
}

impl App {
    pub fn new(store: Store) -> Self {
        App::with_public(store, public_from_env())
    }

    pub fn with_public(store: Store, public: bool) -> Self {
        let data = crate::paths::data_dir();
        App {
            store: Arc::new(Mutex::new(store)),
            public,
            db_path: PathBuf::new(),
            accounts_dir: PathBuf::new(),
            import: Arc::new(Mutex::new(ImportProgress::default())),
            login_failures: Arc::new(Mutex::new(HashMap::new())),
            unlock_keys: Arc::new(Mutex::new(HashMap::new())),
            pending_recovery: Arc::new(Mutex::new(HashMap::new())),
            passkey_reg: Arc::new(Mutex::new(HashMap::new())),
            passkey_auth: Arc::new(Mutex::new(HashMap::new())),
            tpm: Arc::new(SystemTpm),
            tpm_paths: TpmPaths::from_env(&data),
            guard: crate::guard::ContentGuard::from_env(),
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
    router_at(store, public, PathBuf::new())
}

pub fn router_at(store: Store, public: bool, db_path: PathBuf) -> Router {
    router_with_app(app_at(store, public, db_path))
}

/// Build the application state alone, so the server can also run a background
/// ticker on the same state (Markdown folder sync, janitor inactivity).
pub fn app_at(store: Store, public: bool, db_path: PathBuf) -> App {
    let data = db_path
        .parent()
        .map(std::path::Path::to_path_buf)
        .unwrap_or_else(crate::paths::data_dir);
    app_full(
        store,
        public,
        db_path,
        Arc::new(SystemTpm),
        TpmPaths::from_env(&data),
    )
}

/// Application state with an injected TPM implementation, used by tests.
pub fn app_full(
    store: Store,
    public: bool,
    db_path: PathBuf,
    tpm: Arc<dyn Tpm + Send + Sync>,
    tpm_paths: TpmPaths,
) -> App {
    App {
        store: Arc::new(Mutex::new(store)),
        public,
        accounts_dir: db_path
            .parent()
            .map(|parent| parent.join("accounts"))
            .unwrap_or_default(),
        db_path,
        import: Arc::new(Mutex::new(ImportProgress::default())),
        login_failures: Arc::new(Mutex::new(HashMap::new())),
        unlock_keys: Arc::new(Mutex::new(HashMap::new())),
        pending_recovery: Arc::new(Mutex::new(HashMap::new())),
        passkey_reg: Arc::new(Mutex::new(HashMap::new())),
        passkey_auth: Arc::new(Mutex::new(HashMap::new())),
        tpm,
        tpm_paths,
        guard: crate::guard::ContentGuard::from_env(),
    }
}

/// Router with an injected TPM implementation, used by tests.
pub fn router_full(
    store: Store,
    public: bool,
    db_path: PathBuf,
    tpm: Arc<dyn Tpm + Send + Sync>,
    tpm_paths: TpmPaths,
) -> Router {
    router_with_app(app_full(store, public, db_path, tpm, tpm_paths))
}

pub fn router_with_app(app: App) -> Router {
    Router::new()
        .route("/healthz", get(healthz))
        .route("/mcp", post(mcp::handle).get(mcp::describe))
        .route(
            "/.well-known/oauth-protected-resource",
            get(oauth::protected_resource),
        )
        .route(
            "/.well-known/oauth-protected-resource/mcp",
            get(oauth::protected_resource),
        )
        .route(
            "/.well-known/oauth-authorization-server",
            get(oauth::authorization_server),
        )
        .route(
            "/.well-known/oauth-authorization-server/mcp",
            get(oauth::authorization_server),
        )
        .route("/register", post(oauth::register))
        .route("/authorize", get(oauth::authorize).post(oauth::authorize_submit))
        .route("/authorize/consent", post(oauth::consent))
        .route("/token", post(oauth::token))
        .route("/", get(site::index))
        .route("/onboarding", post(site::onboarding))
        .route("/login", post(site::login))
        .route("/login/key", get(site::login_key_page).post(site::login_key))
        .route(
            "/login/recovery",
            get(site::login_recovery_page).post(site::login_recovery),
        )
        .route("/set-password", get(site::password_page).post(site::set_password))
        .route("/set-password/ack", post(site::password_ack))
        .route("/account/2fa", get(site::two_factor_page))
        .route("/account/2fa/confirm", post(site::two_factor_confirm))
        .route("/users", get(site::users_page))
        .route("/providers", get(site::providers_page))
        .route("/providers/add", post(site::providers_add))
        .route("/providers/test", post(site::providers_test))
        .route("/providers/delete", post(site::providers_delete))
        .route("/janitor", get(site::janitor_page))
        .route("/janitor/run", post(site::janitor_run_web))
        .route("/janitor/decide", post(site::janitor_decide))
        .route("/janitor/settings", post(site::janitor_settings))
        .route("/users/invite", post(site::users_invite))
        .route("/join", get(site::join_page).post(site::join_submit))
        .route("/logout", post(site::logout))
        .route("/app", get(site::app_home))
        .route("/aide", get(site::help_page))
        .route("/account", get(site::account_page))
        .route("/account/email", post(site::account_email))
        .route("/account/password", post(site::account_password))
        .route("/account/keys", post(site::create_key))
        .route("/account/keys/revoke", post(site::revoke_key))
        .route("/account/keys/expiry", post(site::key_expiry))
        .route("/account/keys/rotate", post(site::rotate_key))
        .route("/account/recovery-codes", post(site::account_recovery_codes))
        .route("/account/oauth/revoke", post(site::account_oauth_revoke))
        .route("/setup", get(site::setup_page).post(site::setup_save))
        .route("/setup/recovery-ack", post(site::recovery_ack))
        .route("/storage/recovery", get(site::storage_recovery_page).post(site::storage_recovery))
        .route("/storage/convert", post(site::storage_convert))
        .route("/account/passkey/start", post(site::passkey_register_start))
        .route("/account/passkey/finish", post(site::passkey_register_finish))
        .route("/account/passkey/delete", post(site::passkey_delete))
        .route("/login/passkey/start", post(site::passkey_login_start))
        .route("/login/passkey/finish", post(site::passkey_login_finish))
        .route("/unlock", get(site::unlock_page).post(site::unlock_submit))
        .route("/import", get(site::import_page))
        .route("/import/server", post(site::import_server))
        .route("/import/status", get(site::import_status))
        .route("/storage", get(site::storage_page))
        .route("/storage/tpm", post(site::storage_tpm))
        .route("/storage/markdown", post(site::storage_markdown))
        .route("/settings", get(site::settings_page))
        .route("/settings/window", post(site::settings_window))
        .route("/app/space/{space}", get(site::space_page))
        .route("/app/note/{space}/{id}", get(site::note_page))
        .route("/app/search", get(site::search_page))
        .route("/app/bases", get(site::bases_page))
        .route("/app/base/{space}/{id}", get(site::base_page))
        .route("/app/dashboards", get(site::dashboards_page))
        .route("/app/dashboard/{space}/{id}", get(site::dashboard_page))
        .layer(axum::middleware::from_fn(ensure_csrf_cookie))
        .fallback(site::not_found)
        .layer(axum::middleware::from_fn(no_store))
        .with_state(app)
}

impl App {
    /// Open the memory database of one account, creating it and copying that
    /// account's events from the legacy single database on first use.
    pub fn memory(&self, account: &str) -> Option<MemoryStore> {
        if self.accounts_dir.as_os_str().is_empty() {
            return None;
        }
        let dir = self.accounts_dir.join(account);
        std::fs::create_dir_all(&dir).ok()?;
        let path = dir.join("arcula.db");
        if crate::keyring::Keyring::path(&dir).exists() {
            let key = self.unlock_keys.lock().ok()?.get(account).cloned()?;
            return MemoryStore::open_with_key(&path, &key).ok();
        }
        let fresh = !path.exists();
        let mut store = MemoryStore::open(&path).ok()?;
        if fresh {
            let expected = {
                let meta = self.store.lock().ok()?;
                let events = meta.events().ok()?;
                let batch: Vec<NewEvent> = events
                    .into_iter()
                    .filter(|event| event.account == account)
                    .map(|event| NewEvent {
                        account: event.account,
                        space: event.space,
                        kind: event.kind,
                        at: event.at,
                        actor: event.actor,
                        payload: event.payload,
                    })
                    .collect();
                let expected = batch.len();
                if expected > 0 {
                    store.append_batch(batch).ok()?;
                }
                expected
            };
            if store.events().ok()?.len() != expected {
                return None;
            }
        }
        Some(store)
    }
}

/// Give an older session its CSRF cookie on the next page load, so forms
/// rendered by that response can work.
async fn ensure_csrf_cookie(request: axum::extract::Request, next: Next) -> Response {
    let cookies = request
        .headers()
        .get(header::COOKIE)
        .and_then(|value| value.to_str().ok())
        .unwrap_or("")
        .to_string();
    let has_csrf = cookies.contains("arcula_csrf=");
    let mut response = next.run(request).await;
    if !has_csrf {
        let token = uuid::Uuid::new_v4().simple().to_string();
        let cookie = format!("arcula_csrf={token}; SameSite=Strict; Path=/");
        if let Ok(value) = header::HeaderValue::from_str(&cookie) {
            response.headers_mut().append(header::SET_COOKIE, value);
        }
    }
    response
}

async fn no_store(request: axum::extract::Request, next: Next) -> Response {
    let mut response = next.run(request).await;
    response.headers_mut().insert(
        header::CACHE_CONTROL,
        header::HeaderValue::from_static("no-store"),
    );
    response
}

async fn healthz() -> axum::Json<serde_json::Value> {
    axum::Json(serde_json::json!({ "status": "ok", "service": "arcula" }))
}
