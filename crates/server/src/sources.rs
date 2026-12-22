// SPDX-License-Identifier: AGPL-3.0-only
use std::fmt::Write as _;

use axum::{
    extract::State,
    http::{HeaderMap, StatusCode},
    response::{IntoResponse, Redirect, Response},
};
use serde::{Deserialize, Serialize};

use crate::site::{csrf_token, escape, is_owner, page, session_token};
use crate::{civil, google_health, health, App};

pub(crate) fn owner(app: &App, headers: &HeaderMap) -> Result<String, Response> {
    let account = session_token(headers).and_then(|token| {
        app.store
            .read()
            .account_for_loculus_session(&token)
            .ok()
            .flatten()
    });
    match account {
        Some(account) if is_owner(app, &account) => Ok(account),
        Some(_) => Err(StatusCode::FORBIDDEN.into_response()),
        None if crate::loculus::enabled() => {
            Err(Redirect::to("/auth/loculus/start?next=%2Fsources").into_response())
        }
        None => Err((
            StatusCode::FORBIDDEN,
            crate::site::page_public(
                "Sources",
                "<h1>Sources</h1><p>Une session Loculus est requise.</p>",
            ),
        )
            .into_response()),
    }
}

#[derive(Default, Deserialize, Serialize)]
struct Receipt {
    last_success: i64,
    last_error: bool,
}

fn receipt_key(account: &str, source: &str) -> String {
    format!("health_source_receipt:{account}:{source}")
}

fn decode_receipt(value: Option<String>) -> Receipt {
    value
        .and_then(|text| serde_json::from_str(&text).ok())
        .unwrap_or_default()
}

/// Observe accepted inbound batches, including replays, without changing their result.
pub(crate) fn record_receipt(
    app: &App,
    account: &str,
    source: &str,
    (accepted, error): (bool, bool),
) {
    if !matches!(source, "apple-sante" | "kalios") || !(accepted || error) {
        return;
    }
    let Ok(store) = app.store.lock() else { return };
    let key = receipt_key(account, source);
    let Ok(before) = store.setting(&key) else {
        return;
    };
    let mut receipt = decode_receipt(before);
    if accepted {
        receipt.last_success = arcula_core::now();
    }
    receipt.last_error = error;
    if let Ok(value) = serde_json::to_string(&receipt) {
        let _ = store.set_setting(&key, &value);
    }
}

/// Older batches did not track receipts separately. Only a journal write by the normalized
/// health importer attests a receipt. A bounded suffix is enough to recover recent ones.
fn historical_receipt(app: &App, account: &str, source: &str) -> i64 {
    const WINDOW: u32 = 256;
    let events = if app.accounts_dir.join(account).join("arcula.db").is_file() {
        app.memory(account)
            .and_then(|store| store.recent_events(WINDOW).ok())
    } else {
        app.store.read().recent_events(WINDOW).ok()
    };
    let Some(events) = events else { return 0 };
    last_normalized_write(&events, account, source)
}

fn last_normalized_write(events: &[arcula_core::Event], account: &str, source: &str) -> i64 {
    use arcula_core::EventKind;

    let raw: std::collections::HashSet<_> = events
        .iter()
        .filter(|event| {
            event.account == account
                && event.kind == EventKind::BaseCreated
                && event.payload["name"]
                    .as_str()
                    .is_some_and(health::is_raw_health_table)
        })
        .filter_map(|event| Some((event.space.as_str(), event.payload["id"].as_str()?)))
        .collect();
    let matches_row = |row: &serde_json::Value| {
        row["source"].as_str() == Some("health_ingest")
            && row["values"]["source"].as_str() == Some(source)
    };
    events
        .iter()
        .filter(|event| {
            event.account == account
                && event.payload["base"]
                    .as_str()
                    .is_some_and(|id| raw.contains(&(event.space.as_str(), id)))
                && match event.kind {
                    EventKind::RowsAdded => event.payload["rows"]
                        .as_array()
                        .is_some_and(|rows| rows.iter().any(matches_row)),
                    EventKind::RowSuperseded => matches_row(&event.payload["new"]),
                    _ => false,
                }
        })
        .map(|event| event.at)
        .max()
        .unwrap_or_default()
}

struct Card {
    source: &'static str,
    name: &'static str,
    scope: &'static str,
    state: &'static str,
    tone: &'static str,
    last_success: i64,
    last_error: &'static str,
    actions: String,
}

fn inbound(
    app: &App,
    account: &str,
    source: &'static str,
    name: &'static str,
    scope: &'static str,
) -> Card {
    let stored = app
        .store
        .read()
        .setting(&receipt_key(account, source))
        .ok()
        .flatten();
    let mut receipt = decode_receipt(stored);
    if receipt.last_success == 0 && source == "apple-sante" {
        receipt.last_success = historical_receipt(app, account, source);
    }
    let (state, tone) = if receipt.last_error {
        ("Envoi en erreur", "warn")
    } else if receipt.last_success > 0 {
        ("Envoi reçu", "ok")
    } else {
        ("État inconnu", "muted")
    };
    Card {
        source,
        name,
        scope,
        state,
        tone,
        last_success: receipt.last_success,
        last_error: if receipt.last_error {
            "Au moins un relevé du dernier envoi a été refusé"
        } else {
            ""
        },
        actions: String::new(),
    }
}

fn action(path: &str, label: &str, csrf: &str) -> String {
    format!(
        r#"<form method="post" action="/sources/google-health/{path}"><input type="hidden" name="csrf" value="{}"><button>{label}</button></form>"#,
        escape(csrf),
    )
}

fn google(google: google_health::SourceState, csrf: &str) -> Card {
    let (state, tone) = if !google.configured {
        ("Non configuré", "muted")
    } else if google.reconnect {
        ("À reconnecter", "warn")
    } else if google.linked {
        ("Connecté", "ok")
    } else {
        ("Déconnecté", "muted")
    };
    let can_start = google.configured && (!google.linked || google.reconnect);
    let mut actions = String::new();
    if csrf.is_empty() && (can_start || google.linked) {
        actions.push_str(r#"<p><a href="/sources">Recharger pour gérer la connexion</a></p>"#);
    } else {
        if can_start {
            actions.push_str(&action(
                "start",
                if google.reconnect {
                    "Reconnecter"
                } else {
                    "Connecter"
                },
                csrf,
            ));
        }
        if google.linked {
            actions.push_str(&action("disconnect", "Déconnecter", csrf));
        }
    }
    Card {
        source: google_health::SOURCE,
        name: "Google Health",
        scope: "Pas par heure, distance, sommeil, fréquence cardiaque, SpO₂, respiration et variabilité cardiaque (RMSSD)",
        state, tone,
        last_success: google.last_success,
        last_error: google.last_error,
        actions,
    }
}

fn render(mut cards: [Card; 3]) -> String {
    let priority = |card: &Card| health::source_priority(card.source).0;
    cards.sort_by_key(|card| (priority(card).unwrap_or(usize::MAX), card.source));
    let mut body = String::from(
        r#"
<style>
.sources { max-width: 42rem; margin-inline: auto; }
.sources .summary, .sources .actions { display: flex; flex-wrap: wrap; align-items: baseline; gap: .5rem 1rem; }
.sources .summary { justify-content: space-between; }
.sources h2, .sources p { margin: 0 0 .4rem; }
.sources form { margin: 0; }
.sources .ok { color: var(--ok); }
.sources .warn { color: var(--warn); }
</style>
<div class="sources">
<h1>Sources</h1>
<p>Ce que Scribe lit pour vous. Retrouvez les assistants dans <a href="/connexions">Connexions</a>.</p>"#,
    );

    for card in &cards {
        let rank = priority(card).map_or_else(
            || "hors classement explicite".to_owned(),
            |rank| format!("rang {rank}"),
        );
        let last = if card.last_success > 0 {
            format!(
                "{} à {} (Paris)",
                civil::format_date(civil::paris_today(card.last_success)),
                civil::paris_clock(card.last_success)
            )
        } else {
            "Inconnue".into()
        };
        let error = if card.last_error.is_empty() {
            "Aucune erreur connue"
        } else {
            card.last_error
        };
        let _ = write!(
            body,
            r#"<section class="card">
<div class="summary"><h2>{name}</h2><strong class="{tone}">{state}</strong></div>
<p class="muted">Priorité : {rank}</p>
<p>{scope}</p>
<p class="muted">Dernière lecture réussie : {last}</p>
<p class="muted">Dernière erreur : {error}</p>
<div class="actions">{actions}</div>
</section>"#,
            name = card.name,
            tone = card.tone,
            state = card.state,
            scope = card.scope,
            actions = card.actions
        );
    }
    let (_, complete) = health::source_priority(google_health::SOURCE);
    let _ = write!(
        body,
        r#"<section class="card"><h2>Quelle source compte ?</h2>
<p>Scribe choisit une seule source par groupe de mesures, selon le rang et les relevés disponibles.</p>
<p>Pour le sommeil, la première source avec des phases et au moins {complete} % de la nuit la plus longue est prioritaire. Pour les pas, la première source qui atteint {complete} % du plus grand total est prioritaire.</p>
</section></div>"#
    );
    body
}

pub(crate) async fn show(State(app): State<App>, headers: HeaderMap) -> Response {
    let account = match owner(&app, &headers) {
        Ok(account) => account,
        Err(response) => return response,
    };
    let cards = [
        inbound(
            &app,
            &account,
            "apple-sante",
            "Apple Santé",
            "Pas, sommeil, fréquence cardiaque, SpO₂ et séances",
        ),
        google(
            google_health::source_state(&app, &account),
            &csrf_token(&headers),
        ),
        inbound(
            &app,
            &account,
            "kalios",
            "Kalios",
            "Pas, fréquence cardiaque et poids",
        ),
    ];
    page("Sources", &render(cards)).into_response()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn history_uses_normalized_raw_writes_for_the_right_account_and_source() {
        use arcula_core::EventKind;
        use serde_json::json;

        let event = |account, kind, at, payload| {
            arcula_core::Event::new(account, "health", kind, "fixture", payload, at, "")
        };
        let apple = json!({"source":"health_ingest","values":{"source":"apple-sante"}});
        let other = json!({"source":"health_ingest","values":{"source":"kalios"}});
        let raw_table = "Santé quotidienne";
        let events = [
            event(
                "owner",
                EventKind::BaseCreated,
                1,
                json!({"id":"raw", "name":raw_table}),
            ),
            event(
                "owner",
                EventKind::RowsAdded,
                11,
                json!({"base":"raw", "rows":[apple]}),
            ),
            event(
                "owner",
                EventKind::RowSuperseded,
                12,
                json!({"base":"raw", "new":apple}),
            ),
            event(
                "owner",
                EventKind::RowsAdded,
                13,
                json!({"base":"view", "rows":[apple]}),
            ),
            event(
                "owner",
                EventKind::RowsAdded,
                14,
                json!({"base":"raw", "rows":[other]}),
            ),
            event(
                "guest",
                EventKind::RowsAdded,
                15,
                json!({"base":"raw", "rows":[apple]}),
            ),
        ];
        assert_eq!(last_normalized_write(&events, "owner", "apple-sante"), 12);
        assert_eq!(
            last_normalized_write(&events[1..], "owner", "apple-sante"),
            0
        );
    }

    #[test]
    fn google_actions_follow_the_connection_and_require_a_form_token() {
        let state = |linked, reconnect| google_health::SourceState {
            configured: true,
            linked,
            reconnect,
            last_success: 0,
            last_error: "",
        };
        let first = google(state(false, false), "form-token");
        assert!(first.actions.contains(">Connecter<"));
        assert!(!first.actions.contains("disconnect"));
        let linked = google(state(true, false), "form-token");
        assert!(!linked.actions.contains("/start"));
        assert!(linked.actions.contains(">Déconnecter<"));
        let expired = google(state(true, true), "form-token");
        assert_eq!(expired.state, "À reconnecter");
        assert!(expired.actions.contains(">Reconnecter<"));
        assert!(expired.actions.contains("value=\"form-token\""));
        assert!(!google(state(true, true), "").actions.contains("<form"));
    }
}
