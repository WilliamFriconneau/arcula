// SPDX-License-Identifier: AGPL-3.0-only
//! First-sign-in setup: one flat page, "Validate the proposed setup", pre-filled from the
//! account's current configuration. Validate applies it, Adjust makes the choices editable.
//! No wizard, nothing that folds or moves. The choice lives in the database (setting
//! `setup:{account}`); an account that already validated goes straight to the application.

use axum::{
    extract::{Query, State},
    http::{HeaderMap, StatusCode},
    response::{IntoResponse, Redirect, Response},
    Form,
};
use serde::{Deserialize, Serialize};

use crate::site::{csrf_ok, current_account, escape, is_owner, page};
use crate::vaults::VaultEntry;
use crate::App;

/// Where the Apple Health data goes.
#[derive(Clone, Copy, Debug, Default, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum Sync {
    Local,
    #[default]
    Arcula,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct Setup {
    pub validated: bool,
    pub health_vault: bool,
    pub daily_health: bool,
    pub symptom_frequency: bool,
    pub apple_health: Sync,
}

impl Default for Setup {
    fn default() -> Self {
        Setup { validated: false, health_vault: true, daily_health: true, symptom_frequency: true, apple_health: Sync::Arcula }
    }
}

fn key(account: &str) -> String {
    format!("setup:{account}")
}

pub fn load(app: &App, account: &str) -> Setup {
    app.store
        .lock()
        .ok()
        .and_then(|store| store.setting(&key(account)).ok().flatten())
        .and_then(|raw| serde_json::from_str(&raw).ok())
        .unwrap_or_default()
}

fn save(app: &App, account: &str, setup: &Setup) -> bool {
    let Ok(raw) = serde_json::to_string(setup) else { return false };
    app.store.lock().ok().and_then(|store| store.set_setting(&key(account), &raw).ok()).is_some()
}

/// The Health vault is shown among the human's vaults. With no configured vaults the default
/// (every root space) already includes it, so nothing is written.
fn ensure_health_vault(app: &App, account: &str) {
    let mut entries = crate::vaults::config(app, account);
    if entries.is_empty() || entries.iter().any(|e| e.space == "health") {
        return;
    }
    entries.push(VaultEntry { space: "health".into(), name: None, folded: false });
    if let (Ok(raw), Ok(store)) = (serde_json::to_string(&entries), app.store.lock()) {
        let _ = store.set_setting(&format!("vaults:{account}"), &raw);
    }
}

#[derive(Deserialize)]
pub struct Params {
    #[serde(default)]
    adjust: Option<String>,
}

fn yes_no(on: bool) -> &'static str {
    if on {
        "On"
    } else {
        "Off"
    }
}

fn render(app: &App, account: &str, setup: &Setup, adjust: bool) -> Response {
    let current: Vec<String> = crate::vaults::config(app, account)
        .iter()
        .map(|e| escape(e.name.as_deref().unwrap_or(&e.space)))
        .collect();
    let rest = if current.is_empty() {
        "Your current vaults and aliases stay as they are.".to_string()
    } else {
        format!("Your current vaults stay as they are: {}.", current.join(", "))
    };
    let row = |name: &str, label: &str, on: bool| {
        if adjust {
            format!(
                "<li><label><input type=\"checkbox\" name=\"{name}\" value=\"1\"{}> {label}</label></li>",
                if on { " checked" } else { "" }
            )
        } else {
            format!("<li>{label}: <strong>{}</strong></li>", yes_no(on))
        }
    };
    let sync = if adjust {
        let pick = |value: &str, label: &str, on: bool| {
            format!("<li><label><input type=\"radio\" name=\"apple_health\" value=\"{value}\"{}> {label}</label></li>", if on { " checked" } else { "" })
        };
        format!(
            "{}{}",
            pick("arcula", "Apple Health to Loculus Scribe", setup.apple_health == Sync::Arcula),
            pick("local", "Apple Health to a local folder", setup.apple_health == Sync::Local)
        )
    } else {
        let label = if setup.apple_health == Sync::Arcula { "to Loculus Scribe" } else { "to a local folder" };
        format!("<li>Apple Health sync: <strong>{label}</strong></li>")
    };
    let items = format!(
        "{}{}{}{sync}",
        row("health_vault", "A Health vault", setup.health_vault),
        row("daily_health", "Daily notes with your Apple Health data", setup.daily_health),
        row("symptom_frequency", "Symptom frequency detection (recurring or not)", setup.symptom_frequency),
    );
    let action = if adjust {
        String::new()
    } else {
        "<a class=\"btn quiet\" href=\"/app/validate?adjust=1\">Adjust</a>".to_string()
    };
    let body = format!(
        "<h1>Validate the proposed setup</h1><form method=\"post\" action=\"/app/validate\"><ul>{items}</ul><p>{rest}</p><p><button type=\"submit\" class=\"btn\">Validate</button> {action}</p></form>"
    );
    page("Validate the proposed setup", &body).into_response()
}

pub async fn setup_page(State(app): State<App>, headers: HeaderMap, Query(params): Query<Params>) -> Response {
    let Some(account) = current_account(&app, &headers) else {
        return Redirect::to("/").into_response();
    };
    if !is_owner(&app, &account) {
        return Redirect::to("/app").into_response();
    }
    let setup = load(&app, &account);
    if setup.validated {
        return Redirect::to("/app").into_response();
    }
    render(&app, &account, &setup, params.adjust.is_some())
}

#[derive(Deserialize)]
pub struct SetupForm {
    #[serde(default)]
    csrf: String,
    health_vault: Option<String>,
    daily_health: Option<String>,
    symptom_frequency: Option<String>,
    apple_health: Option<String>,
}

pub async fn setup_save(State(app): State<App>, headers: HeaderMap, Form(form): Form<SetupForm>) -> Response {
    if !csrf_ok(&headers, &form.csrf) {
        return (StatusCode::FORBIDDEN, page("Security", "<p>The page expired. Reload and try again.</p>")).into_response();
    }
    let Some(account) = current_account(&app, &headers) else {
        return Redirect::to("/").into_response();
    };
    if !is_owner(&app, &account) {
        return StatusCode::FORBIDDEN.into_response();
    }
    // The plain Validate button sends no checkbox at all: it accepts what the page proposed.
    let proposed = form.health_vault.is_none()
        && form.daily_health.is_none()
        && form.symptom_frequency.is_none()
        && form.apple_health.is_none();
    let setup = if proposed {
        Setup { validated: true, ..load(&app, &account) }
    } else {
        Setup {
            validated: true,
            health_vault: form.health_vault.is_some(),
            daily_health: form.daily_health.is_some(),
            symptom_frequency: form.symptom_frequency.is_some(),
            apple_health: if form.apple_health.as_deref() == Some("local") { Sync::Local } else { Sync::Arcula },
        }
    };
    if setup.health_vault {
        ensure_health_vault(&app, &account);
    }
    if !save(&app, &account, &setup) {
        return (StatusCode::INTERNAL_SERVER_ERROR, page("Setup", "<p>The setup could not be saved. Nothing was changed.</p>")).into_response();
    }
    Redirect::to("/app").into_response()
}
