// SPDX-License-Identifier: AGPL-3.0-only
pub mod admin;
mod assistants;
pub mod base_copy;
pub mod bases;
pub mod buffer;
pub mod cards;
mod card_board;
mod card_page;
mod card_repeat;
mod card_table;
pub mod civil;
pub mod cli;
pub mod apps;
mod dash_web;
mod home;
pub mod todo_import;
mod tutorial;
pub mod dashboards;
mod words;
pub mod dedup;
pub mod daily;
pub mod db;
pub mod derive;
pub mod compat;
pub mod guard;
pub mod health;
pub mod import;
mod i18n;
pub mod markdown;
pub mod md;
pub mod keyring;
pub mod key_spaces;
pub mod janitor;
pub mod loculus;
pub mod codemap;
pub mod progress;
pub mod repo;
pub mod explorer;
pub mod files;
pub mod mcp;
pub mod voice;
pub mod oauth;
mod offload;
pub mod paths;
pub mod providers;
pub mod ratelimit;
pub mod rules;
pub mod service;
pub mod setup;
pub mod stats;
pub mod site;
mod slim;
pub mod stdio;
pub mod tpm;
pub mod vaults;
pub mod replay;
pub mod watchdog;
pub mod ui;
pub mod vendor;

use tower_http::compression::predicate::{DefaultPredicate, Predicate, SizeAbove};
use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::{Arc, Mutex};

use crate::import::ImportProgress;
use arcula_core::{NewEvent, Store as MemoryStore};
use crate::tpm::{SystemTpm, Tpm, TpmPaths};

use arcula_core::Store;
use axum::{
    body::Body,
    extract::{
        connect_info::ConnectInfo,
        Request, State,
    },
    http::{header, HeaderMap, StatusCode},
    middleware::Next,
    response::{IntoResponse, Response},
    routing::{get, post},
    Router,
};

#[derive(Clone)]
pub struct App {
    pub store: Arc<db::Db>,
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
    /// One write lock per account: "read the state, then write" must not interleave.
    pub account_locks: Arc<Mutex<HashMap<String, Arc<Mutex<()>>>>>,
    /// Separate lock for rebuilding a single account's proposals across write batches.
    proposal_refresh_locks: Arc<Mutex<HashMap<String, Arc<Mutex<()>>>>>,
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
    /// Ecritures deja rejouees par le tampon frontal (idempotence).
    pub replay: Arc<replay::Ledger>,
}

/// How long a write waits for the account lock before answering "busy" (under the 10 s a
/// client tolerates). Reads never take it.
pub const ACCOUNT_LOCK_WAIT: std::time::Duration = std::time::Duration::from_secs(8);

impl App {
    /// Run a write that reads the state then appends, alone for this account. `None` when the
    /// lock stayed taken for `ACCOUNT_LOCK_WAIT`: the caller answers "busy", nothing was done.
    pub fn with_account_lock<T>(&self, account: &str, work: impl FnOnce() -> T) -> Option<T> {
        let lock = {
            let mut map = self.account_locks.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
            map.entry(account.to_string()).or_default().clone()
        };
        let deadline = std::time::Instant::now() + ACCOUNT_LOCK_WAIT;
        loop {
            match lock.try_lock() {
                Ok(_guard) => return Some(work()),
                Err(std::sync::TryLockError::Poisoned(poisoned)) => {
                    let _guard = poisoned.into_inner();
                    return Some(work());
                }
                Err(std::sync::TryLockError::WouldBlock) => {
                    if std::time::Instant::now() >= deadline {
                        return None;
                    }
                    std::thread::sleep(std::time::Duration::from_millis(2));
                }
            }
        }
    }

    pub fn new(store: Store) -> Self {
        App::with_public(store, public_from_env())
    }

    pub fn with_public(store: Store, public: bool) -> Self {
        let data = crate::paths::data_dir();
        App {
            store: Arc::new(db::Db::new(store)),
            public,
            db_path: PathBuf::new(),
            accounts_dir: PathBuf::new(),
            import: Arc::new(Mutex::new(ImportProgress::default())),
            login_failures: Arc::new(Mutex::new(HashMap::new())),
            unlock_keys: Arc::new(Mutex::new(HashMap::new())),
            account_locks: Arc::new(Mutex::new(HashMap::new())),
            proposal_refresh_locks: Arc::new(Mutex::new(HashMap::new())),
            pending_recovery: Arc::new(Mutex::new(HashMap::new())),
            passkey_reg: Arc::new(Mutex::new(HashMap::new())),
            passkey_auth: Arc::new(Mutex::new(HashMap::new())),
            tpm: Arc::new(SystemTpm),
            tpm_paths: TpmPaths::from_env(&data),
            guard: crate::guard::ContentGuard::from_env(),
            replay: Arc::new(replay::Ledger::open(None)),
        }
    }
}

fn replay_path(db_path: &std::path::Path) -> Option<PathBuf> {
    let parent = db_path.parent().filter(|p| !p.as_os_str().is_empty())?;
    Some(parent.join("replay.db"))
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
    let db_path_for_replay = db_path.clone();
    App {
        store: Arc::new(db::Db::new(store)),
        public,
        accounts_dir: db_path
            .parent()
            .map(|parent| parent.join("accounts"))
            .unwrap_or_default(),
        db_path,
        import: Arc::new(Mutex::new(ImportProgress::default())),
        login_failures: Arc::new(Mutex::new(HashMap::new())),
        unlock_keys: Arc::new(Mutex::new(HashMap::new())),
        account_locks: Arc::new(Mutex::new(HashMap::new())),
        proposal_refresh_locks: Arc::new(Mutex::new(HashMap::new())),
        pending_recovery: Arc::new(Mutex::new(HashMap::new())),
        passkey_reg: Arc::new(Mutex::new(HashMap::new())),
        passkey_auth: Arc::new(Mutex::new(HashMap::new())),
        tpm,
        tpm_paths,
        guard: crate::guard::ContentGuard::from_env(),
        replay: Arc::new(replay::Ledger::open(replay_path(&db_path_for_replay).as_deref())),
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
        .route("/logo.svg", get(site::logo_svg))
        .route("/font/geist.woff2", get(site::geist_font))
        .route("/favicon-32.png", get(site::favicon_32))
        .route("/apple-touch-icon.png", get(site::apple_touch_icon))
        .route("/auth/loculus/start", get(loculus::start))
        .route("/auth/loculus/callback", get(loculus::callback))
        .route("/auth/loculus/create", post(loculus::create))
        .route(
            "/mcp",
            post(mcp::handle)
                .layer(axum::extract::DefaultBodyLimit::max(100 * 1024 * 1024))
                .get(mcp::get_mcp),
        )
        .route("/mcp/info", get(mcp::describe))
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
        .route("/revoke", post(oauth::revoke))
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
        .route("/providers/models", post(site::providers_models))
        .route("/providers/add", post(site::providers_add))
        .route("/providers/test", post(site::providers_test))
        .route("/providers/delete", post(site::providers_delete))
        .route("/journal", get(daily::web::journal_page).post(daily::web::journal_save))
        .route("/journal/alias", post(daily::web::journal_alias))
        .route("/janitor", get(site::janitor_page))
        .route("/janitor/run", post(site::janitor_run_web))
        .route("/janitor/decide", post(site::janitor_decide))
        .route("/janitor/settings", post(site::janitor_settings))
        .route("/users/invite", post(site::users_invite))
        .route("/loculus/invitation", post(site::users_loculus_invite))
        .route("/join", get(site::join_page).post(site::join_submit))
        .route("/logout", post(site::logout))
        .route("/app", get(site::app_home))
        .route("/app/thumb/{id}", get(derive::thumb))
        .route("/app/new", get(site::new_note_page).post(site::new_note_save))
        .route("/app/validate", get(setup::setup_page).post(setup::setup_save))
        .route("/aide", get(site::help_page))
        .route("/voice", get(site::voice_page))
        .route("/voice/settings/web", post(site::voice_save_web))
        .route("/voice/keys/web", post(site::voice_key_new_web))
        .route("/voice/keys/revoke/web", post(site::voice_key_revoke_web))
        .route("/voice/keys/deposit/web", post(site::voice_key_deposit_web))
        .merge(voice::routes())
        .route("/account", get(site::account_page))
        .route("/account/email", post(site::account_email))
        .route("/account/password", post(site::account_password))
        .route("/account/keys", post(site::create_key))
        .route("/account/keys/revoke", post(site::revoke_key))
        .route("/account/keys/expiry", post(site::key_expiry))
        .route("/account/keys/rotate", post(site::rotate_key))
        .route("/account/devices", get(site::devices_page))
        .route("/account/devices/close", post(site::devices_close))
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
        .route("/app/note/{space}/{id}/epingler", post(site::note_pin))
        .route("/app/search", get(site::search_page))
        .route("/app/bases", get(site::bases_page))
        .route("/app/base/{space}/{id}", get(apps::table_page))
        .route("/app/base/{space}/{id}/grille", get(apps::table_content))
        .route("/app/base/{space}/{id}/api", post(apps::table_api))
        .route("/app/base/{space}/{id}/export.csv", get(apps::table_export))
        .route("/app/dashboards", get(site::dashboards_page))
        .route("/connexions", get(ui::connections_page))
        .route("/brancher", get(tutorial::page))
        .route("/brancher/autorisation.png", get(tutorial::consent_image))
        .route("/brancher/acces.png", get(tutorial::grants_image))
        .route("/admin", get(ui::admin_page))
        .route("/regles", get(site::rules_page))
        .route("/dash/vendor/{file}", get(vendor::vendor_file))
        .route("/app/dashboard/{space}/{id}", get(dash_web::dashboard_page))
        .route("/app/dashboard/{space}/{id}/saisie", post(dash_web::dashboard_entry))
        .route("/app/dashboard/{space}/{id}/deplacer", post(card_board::move_card))
        .route("/app/dashboard/{space}/{id}/ajouter", post(card_board::add_card))
        .route("/app/dashboard/{space}/{id}/carte/{card}", get(card_page::show))
        .route("/app/dashboard/{space}/{id}/carte/{card}/commenter", post(card_page::comment))
        .route("/app/dashboard/{space}/{id}/carte/{card}/resultat", post(card_page::result))
        .route("/apps/{name}", get(apps::short_page))
        .route("/apps/{name}/", get(apps::short_page))
        .route("/app/page/{space}/{id}", get(apps::page))
        .route("/app/page/{space}/{id}/contenu", get(apps::content))
        .route("/app/page/{space}/{id}/api", post(apps::api).layer(axum::extract::DefaultBodyLimit::max(apps::MAX_BODY)))
        .route("/app/explorer", get(explorer::root))
        .route("/app/explorer/{space}", get(explorer::folder))
        .route("/app/explorer/{space}/fichiers", get(explorer::files))
        .route("/app/explorer/{space}/carte", get(codemap::page))
        .route("/app/explorer/{space}/carte/donnees", get(codemap::data))
        .route("/app/explorer/{space}/carte/relier", post(codemap::link))
        .route("/codemap/{version}/{*file}", get(codemap::file))
        .route("/app/explorer/{space}/suivi", get(progress::page))
        .route("/app/explorer/{space}/suivi/relier", post(progress::link))
        .route("/app/explorer/{space}/suivi/relire", post(progress::refresh))
        .route("/app/files", get(apps::files_list))
        .route("/app/files/{space}", get(apps::files_page))
        .route("/app/files/{space}/depot", get(apps::files_content))
        .route("/app/files/{space}/telecharger", get(apps::files_download))
        .route("/app/files/{space}/rapport", get(apps::files_report))
        .route("/app/files/{space}/retirer", post(apps::files_remove))
        .route("/app/files/{space}/api", post(apps::files_api).layer(axum::extract::DefaultBodyLimit::max(apps::MAX_BODY)))
        .fallback(site::not_found)
        .layer(axum::middleware::from_fn_with_state(app.clone(), ui::nav_middleware))
        .layer(axum::middleware::from_fn_with_state(app.clone(), site::keep_asked_page))
        .layer(axum::middleware::from_fn_with_state(
            app.clone(),
            ensure_csrf_cookie,
        ))
        .layer(axum::middleware::from_fn(no_store))
        .layer(axum::middleware::from_fn(cors))
        .layer(axum::middleware::from_fn(security_headers))
        .layer(axum::middleware::from_fn_with_state(
            Arc::new(ratelimit::RateLimiter::default()),
            ratelimit::middleware,
        ))
        .layer(axum::middleware::from_fn_with_state(app.clone(), replay::dedupe))
        .layer(axum::middleware::from_fn(watchdog::track))
        // Every handler and layer above runs off the async workers.
        .layer(axum::middleware::from_fn(offload::middleware))
        // Outermost: the replay ledger and the page rewriting see plain bodies.
        .layer(
            tower_http::compression::CompressionLayer::new()
                .compress_when(DefaultPredicate::new().and(SizeAbove::new(1024)).and(text_like)),
        )
        .with_state(app)
}

impl App {
    /// Open the memory database of one account, creating it and copying that
    /// account's events from the legacy single database on first use.
    pub fn memory(&self, account: &str) -> Option<MemoryStore> {
        if self.accounts_dir.as_os_str().is_empty() {
            return None;
        }
        if account.is_empty()
            || account == "."
            || account == ".."
            || account.contains('/')
            || account.contains('\\')
            || account.contains('\0')
        {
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
                let meta = self.store.read();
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
/// rendered by that response can work. Secure follows the instance: a public
/// route is https only, a local instance keeps its plain-http cookies
/// usable. The cookie stays readable from JavaScript on purpose: the pages
/// read it to fill the double-submit CSRF field, so HttpOnly would break
/// them.
async fn ensure_csrf_cookie(State(app): State<App>, request: Request, next: Next) -> Response {
    let cookies = request
        .headers()
        .get(header::COOKIE)
        .and_then(|value| value.to_str().ok())
        .unwrap_or("")
        .to_string();
    let has_csrf = cookies.contains("arcula_csrf=");
    let mut response = next.run(request).await;
    // A static file is the same for everyone: no personal cookie on a response caches may keep.
    if is_public_asset(&response) || response.extensions().get::<derive::PrivateRevalidate>().is_some() {
        return response;
    }
    let response_sets_csrf = response
        .headers()
        .get_all(header::SET_COOKIE)
        .iter()
        .filter_map(|value| value.to_str().ok())
        .any(|value| value.starts_with("arcula_csrf="));
    if !has_csrf && !response_sets_csrf {
        let token = uuid::Uuid::new_v4().simple().to_string();
        let secure = if app.public { "; Secure" } else { "" };
        let cookie = format!(
            "arcula_csrf={token}; SameSite=Lax; Path=/; Max-Age={}{secure}",
            crate::site::SESSION_TTL
        );
        if let Ok(value) = header::HeaderValue::from_str(&cookie) {
            response.headers_mut().append(header::SET_COOKIE, value);
        }
    }
    response
}

/// True for the embedded files (font, logo, chart libraries), which ask for a public cache.
/// Everything else may carry personal data and is never stored.
fn is_public_asset(response: &Response) -> bool {
    response.status() == StatusCode::OK
        && response
            .headers()
            .get(header::CACHE_CONTROL)
            .and_then(|value| value.to_str().ok())
            .is_some_and(|value| value.starts_with("public"))
}

/// Only text gains from compression; fonts, images, archives and documents are already compressed.
fn text_like(_: StatusCode, _: axum::http::Version, headers: &HeaderMap, _: &axum::http::Extensions) -> bool {
    headers
        .get(header::CONTENT_TYPE)
        .and_then(|value| value.to_str().ok())
        .is_some_and(|kind| {
            kind.starts_with("text/")
                || kind.starts_with("application/json")
                || kind.starts_with("application/javascript")
                || kind.starts_with("image/svg+xml")
        })
}

async fn no_store(request: axum::extract::Request, next: Next) -> Response {
    let mut response = next.run(request).await;
    if is_public_asset(&response) || response.extensions().get::<derive::PrivateRevalidate>().is_some() {
        return response;
    }
    response.headers_mut().insert(
        header::CACHE_CONTROL,
        header::HeaderValue::from_static("no-store"),
    );
    response
}

/// True when the request reached the origin through the public https route.
/// Cloudflare announces it in `CF-Visitor`, other proxies in
/// `X-Forwarded-Proto`. Plain http from a local or private address stays
/// plain: the site still serves the local network, only the public path is
/// https.
fn request_is_public_https(headers: &HeaderMap) -> bool {
    headers
        .get("cf-visitor")
        .and_then(|value| value.to_str().ok())
        .is_some_and(|value| value.contains("\"https\""))
        || headers
            .get("x-forwarded-proto")
            .and_then(|value| value.to_str().ok())
            .is_some_and(|value| value.split(',').next().map(str::trim) == Some("https"))
}

/// Hardening applied to every response:
/// - mandatory security headers (HSTS, frame denial, nosniff, referrer
///   policy, and a Content-Security-Policy with a fresh nonce per request);
/// - a plain-http connection from an address that is neither local nor on a
///   private network is refused instead of served;
/// - the site's own inline scripts get the CSP nonce so they keep working
///   while arbitrary inline scripts stay blocked. User content is always
///   escaped before it reaches the page, so only the server's own script
///   blocks can carry the nonce.
async fn security_headers(request: Request, next: Next) -> Response {
    let nonce = uuid::Uuid::new_v4().simple().to_string();
    let peer = request
        .extensions()
        .get::<ConnectInfo<std::net::SocketAddr>>()
        .map(|info| info.0);
    if !request_is_public_https(request.headers()) {
        if let Some(peer) = peer {
            if !crate::site::is_private(peer.ip()) {
                return (
                    StatusCode::FORBIDDEN,
                    "Requête http non locale refusée : utilisez https.",
                )
                    .into_response();
            }
        }
    }
    let mut response = next.run(request).await;
    let isolated = response.extensions().get::<apps::Isolated>().is_some();
    let downloads = response.extensions().get::<apps::Downloads>().is_some();
    let scripts = response.extensions().get::<codemap::Scripts>().copied();
    let headers = response.headers_mut();
    headers.insert(
        header::STRICT_TRANSPORT_SECURITY,
        header::HeaderValue::from_static("max-age=31536000; includeSubDomains"),
    );
    if let Ok(value) = header::HeaderValue::from_str(&format!(
        "default-src 'none'; script-src 'nonce-{nonce}'; style-src 'unsafe-inline'; \
         img-src 'self' data:; font-src 'self'; connect-src 'self'; form-action 'self'; \
         base-uri 'none'; frame-ancestors 'none'; frame-src 'self'; object-src 'none'"
    )) {
        headers.insert(header::CONTENT_SECURITY_POLICY, value);
    }
    headers.insert(
        header::X_CONTENT_TYPE_OPTIONS,
        header::HeaderValue::from_static("nosniff"),
    );
    headers.insert(
        header::REFERRER_POLICY,
        header::HeaderValue::from_static("strict-origin-when-cross-origin"),
    );
    headers.insert(
        header::X_FRAME_OPTIONS,
        header::HeaderValue::from_static("DENY"),
    );
    // The code map alone loads modules from this server, compiles WebAssembly and starts a worker.
    if let Some(scripts) = scripts {
        let policy = if scripts.asset {
            "default-src 'none'; script-src 'self' 'wasm-unsafe-eval'; connect-src 'self'; frame-ancestors 'none'".to_string()
        } else {
            format!(
                "default-src 'none'; script-src 'nonce-{nonce}' 'self' 'wasm-unsafe-eval'; worker-src 'self'; \
                 style-src 'self' 'unsafe-inline'; img-src 'self' data:; font-src 'self'; connect-src 'self'; \
                 form-action 'self'; base-uri 'none'; frame-ancestors 'none'; object-src 'none'"
            )
        };
        if let Ok(value) = header::HeaderValue::from_str(&policy) {
            headers.insert(header::CONTENT_SECURITY_POLICY, value);
        }
    }
    // Contenu d'une page applicative : sa propre politique, plus stricte, et aucun nonce.
    if isolated {
        headers.remove(header::X_FRAME_OPTIONS);
        let policy = if downloads { apps::downloads_csp() } else { apps::ISOLATED_CSP.to_string() };
        if let Ok(value) = header::HeaderValue::from_str(&policy) {
            headers.insert(header::CONTENT_SECURITY_POLICY, value);
        }
        return response;
    }
    if response
        .headers()
        .get(header::CONTENT_TYPE)
        .and_then(|value| value.to_str().ok())
        .is_some_and(|value| value.starts_with("text/html"))
    {
        let (parts, body) = response.into_parts();
        let rewritten = match axum::body::to_bytes(body, 16 * 1024 * 1024).await {
            Ok(raw) => String::from_utf8_lossy(&raw)
                .replace("<script>", &format!("<script nonce=\"{nonce}\">"))
                .replace(vendor::SCRIPT_OPEN, &format!("<script nonce=\"{nonce}\" src=\"/dash/vendor/")),
            // The pages are far smaller than the limit; this cannot happen.
            Err(_) => String::from("<html lang=\"fr\"><body></body></html>"),
        };
        response = Response::from_parts(parts, Body::from(rewritten));
    }
    response
}

async fn healthz() -> axum::Json<serde_json::Value> {
    axum::Json(serde_json::json!({ "status": "ok", "service": "arcula", "watchdog": watchdog::report() }))
}

/// CORS pour les clients web des assistants (claude.ai) sur les points d'entree OAuth et MCP.
/// L'origine est reprise telle quelle si elle est dans la liste, jamais `*` : les requetes portent Authorization.
async fn cors(request: Request, next: Next) -> Response {
    const ALLOWED: [&str; 1] = ["https://claude.ai"];
    let path = request.uri().path().to_string();
    let applies = path == "/mcp"
        || path == "/token"
        || path == "/revoke"
        || path == "/register"
        || path.starts_with("/.well-known/");
    let origin = request
        .headers()
        .get(header::ORIGIN)
        .and_then(|value| value.to_str().ok())
        .filter(|origin| ALLOWED.contains(origin))
        .map(str::to_string);
    let preflight = request.method() == axum::http::Method::OPTIONS;
    let mut response = if applies && preflight {
        StatusCode::NO_CONTENT.into_response()
    } else {
        next.run(request).await
    };
    if applies {
        if let Some(origin) = origin {
            let headers = response.headers_mut();
            if let Ok(value) = header::HeaderValue::from_str(&origin) {
                headers.insert(header::ACCESS_CONTROL_ALLOW_ORIGIN, value);
            }
            headers.append(header::VARY, header::HeaderValue::from_static("Origin"));
            headers.insert(
                header::ACCESS_CONTROL_ALLOW_METHODS,
                header::HeaderValue::from_static("GET, POST, OPTIONS"),
            );
            headers.insert(
                header::ACCESS_CONTROL_ALLOW_HEADERS,
                header::HeaderValue::from_static(
                    "Authorization, Content-Type, Mcp-Protocol-Version, Mcp-Session-Id",
                ),
            );
            headers.insert(
                header::ACCESS_CONTROL_EXPOSE_HEADERS,
                header::HeaderValue::from_static("WWW-Authenticate, Mcp-Session-Id"),
            );
            headers.insert(
                header::ACCESS_CONTROL_MAX_AGE,
                header::HeaderValue::from_static("600"),
            );
        }
    }
    response
}

/// Refuse qu'une base de compte (`<instance>/accounts/<id>/arcula.db`) serve de base d'instance :
/// l'ouvrir comme telle créerait en silence un compte imbriqué (`accounts/<id>/accounts/<id>`)
/// avec une copie des données.
pub fn refuse_account_database(path: &std::path::Path) -> Result<(), String> {
    let full = std::fs::canonicalize(path).unwrap_or_else(|_| path.to_path_buf());
    let is_named = full.file_name().and_then(|n| n.to_str()) == Some("arcula.db");
    let grand = full
        .parent()
        .and_then(|dir| dir.parent())
        .and_then(|dir| dir.file_name())
        .and_then(|n| n.to_str());
    if is_named && grand == Some("accounts") {
        let instance = full
            .parent()
            .and_then(|dir| dir.parent())
            .and_then(|dir| dir.parent())
            .map(|dir| dir.join("arcula.db"))
            .unwrap_or_default();
        return Err(format!(
            "« {} » est la base d'un compte, pas celle de l'instance. Passez la base de l'instance ({}) avec --db et le compte avec --account : sinon un compte imbriqué serait créé en silence.",
            path.display(),
            instance.display()
        ));
    }
    Ok(())
}
