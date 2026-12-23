// SPDX-License-Identifier: AGPL-3.0-only
//! Voix : dépôt de fichiers audio, transcription asynchrone et compatibilité
//! OpenAI (`/v1/models`, `/v1/audio/transcriptions`).
//!
//! Le moteur est un processus à part (whisper.cpp en serveur local, ou un
//! point d'accès distant compatible OpenAI), jamais lié au binaire : un
//! plantage du moteur ne fait pas tomber la mémoire. Le dépôt passe par une
//! file persistante : la requête ne bloque jamais sur une heure d'audio, et
//! l'audio est supprimé après transcription, sauf choix explicite du compte.

use std::io::Write;
use std::path::PathBuf;

use axum::{
    body::Bytes,
    extract::{DefaultBodyLimit, Path as AxumPath, State},
    http::{header, HeaderMap, StatusCode},
    response::{IntoResponse, Response},
    Json,
};
use serde_json::{json, Value};

use arcula_core::store::{VoiceSettings, VoiceTask};
use arcula_core::{KeyAuth, NotePayload};
use crate::App;

/// Un dépôt asynchrone part par morceaux de 4 Mo.
pub const CHUNK_SIZE: i64 = 4 * 1024 * 1024;
/// Taille maximale d'un dépôt (réglable plus tard par compte) : 2 Go.
const MAX_UPLOAD: i64 = 2 * 1024 * 1024 * 1024;
/// Le synchrone compatible OpenAI garde la limite du relais qu'il remplace.
const MAX_SYNC: usize = 25 * 1024 * 1024;
/// Durée maximale d'un audio traité : 4 h. Le convertisseur coupe au-delà.
const MAX_DURATION_S: &str = "14400";
/// Un seul travail à la fois par défaut, pour ne pas saturer la machine.
const WORKER_TICK: std::time::Duration = std::time::Duration::from_secs(5);

fn err(status: StatusCode, code: &str, message: &str) -> Response {
    (status, Json(json!({ "error": { "code": code, "message": message } }))).into_response()
}

fn auth(app: &App, headers: &HeaderMap) -> Option<KeyAuth> {
    let value = headers.get(header::AUTHORIZATION)?.to_str().ok()?;
    let key = value.strip_prefix("Bearer ").or_else(|| value.strip_prefix("bearer "))?.trim();
    {
        let store = app.store.read();
        if let Some(auth) = store.account_for_key(key).ok().flatten() {
            return Some(auth);
        }
        if let Some(auth) = store.oauth_access(key).ok().flatten() {
            return Some(auth);
        }
    }
    // Une clé voix d un service de comptes externe (`lv_`) garde le droit de
    // transcrire : la parité avec le client existant ne casse pas. Elle ne
    // dépose pas : la transcription seule, jamais d'écriture (`deposit_auth`).
    // Une clé tenue par ce serveur dépose si on le lui a permis. Le mécanisme de
    // vérification est branchable : sans VOICE_VERIFY_URL, ce serveur n en a
    // pas, et ses propres clés suffisent ; le service de comptes ne sert que
    // dans le déploiement qui le configure.
    if key.starts_with("lv_") {
        // Une clé tenue par ce serveur se vérifie chez lui, sans appel externe,
        // et résout vers son propriétaire : ses réglages de transcription sont
        // les siens.
        let owner = {
            let store = app.store.read();
            store.voice_key_local_active(key).unwrap_or(None)
        };
        if let Some(owner) = owner {
            return Some(KeyAuth::local(&owner));
        }
        // Une clé connue ici mais refusée (révoquée, expirée) le reste : le service de comptes
        // ignore la révocation faite ici et ne doit pas la rouvrir.
        let known = {
            let store = app.store.read();
            store.voice_key_known(key).unwrap_or(false)
        };
        if known {
            return None;
        }
        // Tant que la bascule n'est pas faite, une clé inconnue localement
        // reste vérifiée par le service de comptes qui l'a émise.
        if voice_key_active(key) {
            return Some(KeyAuth::local("compte-voix"));
        }
    }
    None
}

/// La clé portée par l'en-tête, sans interprétation : les endpoints de
/// gestion distinguent une clé lv_ (qui transcrit, elle ne gère pas) d'une
/// clé du serveur.
fn bearer(headers: &HeaderMap) -> Option<String> {
    let value = headers.get(header::AUTHORIZATION)?.to_str().ok()?;
    let key = value.strip_prefix("Bearer ").or_else(|| value.strip_prefix("bearer "))?.trim();
    Some(key.to_string())
}

/// Le compte qui dépose, suit ou règle : une clé `lv_` limitée à la dictée
/// est reconnue, mais refusée ici (403), avec ce qu'il faut faire ; toute autre
/// clé sans droit de dépôt (un jeton OAuth « lecture », une clé d'ingestion
/// santé) l'est tout autant.
fn deposit_auth(app: &App, headers: &HeaderMap) -> Result<KeyAuth, Response> {
    let Some(auth) = auth(app, headers) else {
        return Err(err(StatusCode::UNAUTHORIZED, "unauthorized", "clé absente ou invalide"));
    };
    if let Some(key) = bearer(headers).filter(|key| key.starts_with("lv_")) {
        if !app.store.read().voice_key_may_deposit(&key).unwrap_or(false) {
            return Err(err(
                StatusCode::FORBIDDEN,
                "dictation_only",
                "cette clé est limitée à la dictée : elle ne dépose pas de note. Changez son droit dans Transcription, ou créez une clé « dictée et dépôt de notes »",
            ));
        }
    } else if !may_voice(&auth) {
        return Err(err(
            StatusCode::FORBIDDEN,
            "forbidden_scope",
            "cette clé n'a pas le droit de déposer : accordez-lui le droit de dépôt ou d'écriture, ou utilisez une clé qui l'a",
        ));
    }
    Ok(auth)
}

/// Vérifie une clé `lv_` auprès du service compte, comme le relais Python.
/// La clé et les en-têtes ne sont jamais journalisés.
fn voice_key_active(key: &str) -> bool {
    // Sans adresse configurée, ce serveur ne connaît aucun service de
    // comptes externe : les clés lv_ sont refusées, les siennes suffisent.
    let Ok(url) = std::env::var("VOICE_VERIFY_URL") else {
        return false;
    };
    let url = url.trim().to_string();
    if url.is_empty() {
        return false;
    }
    let internal = std::fs::read_to_string(
        std::env::var("VOICE_INTERNAL_KEY_FILE").unwrap_or_else(|_| {
            std::env::var("HOME")
                .map(|home| format!("{home}/.config/loculus-voice/internal_key"))
                .unwrap_or_default()
        }),
    )
    .map(|v| v.trim().to_string())
    .unwrap_or_default();
    let body = json!({ "key": key }).to_string();
    let request = ureq::post(&url)
        .header("Content-Type", "application/json")
        .header("X-Internal-Key", internal);
    match request.send(body.as_bytes()) {
        Ok(mut response) => match response.body_mut().read_json::<Value>() {
            Ok(data) => data.get("active").and_then(Value::as_bool).unwrap_or(false),
            Err(_) => false,
        },
        Err(_) => false,
    }
}

/// La voix engage des notes : il faut le droit de déposer et au moins un
/// espace où le faire (une clé d'API « lecture » ne porte que des limites d'espace).
fn may_voice(auth: &KeyAuth) -> bool {
    auth.has_deposit_right()
        && auth
            .spaces
            .as_ref()
            .is_none_or(|grants| grants.iter().any(|grant| grant.write || grant.deposit))
}

/// Gérer les clés vocales, ou dire où part le son (moteur distant), engage tout
/// le compte : il faut un droit d'écriture sans limite d'espace.
fn may_manage(auth: &KeyAuth) -> bool {
    auth.has_write_right() && auth.spaces.is_none()
}

const MANAGE_REFUSAL: &str = "cette action demande un droit d'écriture sur tout le compte";

fn task_dir(app: &App, account: &str, id: &str) -> PathBuf {
    app.accounts_dir.join(account).join("voice").join(id)
}

fn task_status_json(task: &VoiceTask) -> Value {
    json!({
        "task_id": task.id,
        "status": task.status,
        "title": task.title,
        "space": task.space,
        "size_bytes": task.size_bytes,
        "chunk_size": task.chunk_size,
        "chunks_done": task.chunks_done,
        "received_bytes": (task.chunks_done * task.chunk_size).min(task.size_bytes),
        "engine": task.engine,
        "error": task.error,
        "note_id": task.note_id,
        "created_at": task.created_at,
        "started_at": task.started_at,
        "finished_at": task.finished_at,
    })
}

// Dépôt par morceaux -------------------------------------------------------

pub async fn upload_start(
    State(app): State<App>,
    headers: HeaderMap,
    Json(body): Json<Value>,
) -> Response {
    let auth = match deposit_auth(&app, &headers) {
        Ok(auth) => auth,
        Err(refusal) => return refusal,
    };
    let Some(size) = body.get("size_bytes").and_then(Value::as_i64) else {
        return err(StatusCode::BAD_REQUEST, "bad_request", "size_bytes requis");
    };
    if size <= 0 || size > MAX_UPLOAD {
        return err(StatusCode::PAYLOAD_TOO_LARGE, "too_large", "taille refusée");
    }
    let title = body
        .get("title")
        .and_then(Value::as_str)
        .unwrap_or("Audio")
        .trim()
        .to_string();
    let space = body
        .get("space")
        .and_then(Value::as_str)
        .unwrap_or("journal")
        .trim()
        .to_string();
    let source_name = body
        .get("source_name")
        .and_then(Value::as_str)
        .unwrap_or("audio.bin")
        .to_string();
    let mime = body
        .get("mime")
        .and_then(Value::as_str)
        .unwrap_or("application/octet-stream")
        .to_string();
    if !auth.writes_space(&space) {
        return err(StatusCode::FORBIDDEN, "forbidden_scope", "cette clé ne peut pas déposer dans cet espace");
    }
    let settings = match app.store.read().voice_settings(&auth.account) {
        Ok(s) => s,
        Err(e) => return err(StatusCode::INTERNAL_SERVER_ERROR, "internal", &e.to_string()),
    };
    let task = VoiceTask {
        id: uuid::Uuid::new_v4().simple().to_string(),
        account: auth.account.clone(),
        status: "uploading".to_string(),
        title,
        space,
        source_name,
        mime,
        size_bytes: size,
        chunk_size: CHUNK_SIZE,
        chunks_done: 0,
        engine: settings.engine.clone(),
        keep_audio: settings.keep_audio,
        error: None,
        note_id: None,
        created_at: arcula_core::now(),
        started_at: None,
        finished_at: None,
    };
    let dir = task_dir(&app, &auth.account, &task.id);
    if std::fs::create_dir_all(&dir).is_err() {
        return err(StatusCode::INTERNAL_SERVER_ERROR, "internal", "dossier de dépôt indisponible");
    }
    let locked = app.store.lock().unwrap_or_else(|e| e.into_inner());
    if let Err(e) = locked.voice_task_add(&task) {
        let _ = std::fs::remove_dir_all(&dir);
        return err(StatusCode::INTERNAL_SERVER_ERROR, "internal", &e.to_string());
    }
    (StatusCode::CREATED, Json(json!({
        "task_id": task.id,
        "chunk_size": CHUNK_SIZE,
        "upload": format!("/voice/upload/{}/{{offset}}", task.id),
        "finish": format!("/voice/upload/{}/finish", task.id),
    })))
    .into_response()
}

/// Un morceau : le corps binaire est posé à l'offset demandé. Seul l'offset
/// qui prolonge exactement le fichier est accepté : un envoi interrompu
/// reprend en demandant l'offset courant (409 sinon).
pub async fn upload_chunk(
    State(app): State<App>,
    AxumPath((id, offset)): AxumPath<(String, i64)>,
    headers: HeaderMap,
    body: Bytes,
) -> Response {
    let auth = match deposit_auth(&app, &headers) {
        Ok(auth) => auth,
        Err(refusal) => return refusal,
    };
    let Some(task) = app.store.read().voice_task(&id).ok().flatten() else {
        return err(StatusCode::NOT_FOUND, "not_found", "dépôt inconnu");
    };
    if task.account != auth.account {
        return err(StatusCode::FORBIDDEN, "forbidden", "dépôt d'un autre compte");
    }
    if !auth.writes_space(&task.space) {
        return err(StatusCode::FORBIDDEN, "forbidden_scope", "cette clé n'a pas accès à cet espace");
    }
    if task.status != "uploading" {
        return err(StatusCode::CONFLICT, "wrong_state", "dépôt déjà terminé");
    }
    let expected = task.chunks_done * task.chunk_size;
    if offset != expected {
        return (
            StatusCode::CONFLICT,
            Json(json!({ "error": { "code": "wrong_offset", "next_offset": expected } })),
        )
            .into_response();
    }
    if body.is_empty() {
        return err(StatusCode::BAD_REQUEST, "bad_request", "morceau vide");
    }
    let path = task_dir(&app, &auth.account, &id).join("part.bin");
    let Ok(mut file) = std::fs::OpenOptions::new().create(true).append(true).open(&path) else {
        return err(StatusCode::INTERNAL_SERVER_ERROR, "internal", "écriture impossible");
    };
    // Un envoi repris au même offset ne doit pas dupliquer d octets : on
    // repart de la taille attendue avant d ajouter le morceau.
    if file.set_len(expected as u64).is_err() {
        return err(StatusCode::INTERNAL_SERVER_ERROR, "internal", "écriture impossible");
    };
    if file.write_all(&body).is_err() {
        return err(StatusCode::INTERNAL_SERVER_ERROR, "internal", "écriture impossible");
    }
    let _ = app.store.lock().unwrap_or_else(|e| e.into_inner()).voice_task_progress(&id, task.chunks_done + 1);
    (StatusCode::NO_CONTENT, Json(json!({ "next_offset": expected + body.len() as i64 })))
        .into_response()
}

/// État d'un dépôt : l'offset où reprendre.
pub async fn upload_status(
    State(app): State<App>,
    AxumPath(id): AxumPath<String>,
    headers: HeaderMap,
) -> Response {
    let auth = match deposit_auth(&app, &headers) {
        Ok(auth) => auth,
        Err(refusal) => return refusal,
    };
    let Some(task) = app.store.read().voice_task(&id).ok().flatten() else {
        return err(StatusCode::NOT_FOUND, "not_found", "dépôt inconnu");
    };
    if task.account != auth.account {
        return err(StatusCode::FORBIDDEN, "forbidden", "dépôt d'un autre compte");
    }
    if !auth.writes_space(&task.space) {
        return err(StatusCode::FORBIDDEN, "forbidden_scope", "cette clé n'a pas accès à cet espace");
    }
    let next_offset = if task.status == "uploading" { task.chunks_done * task.chunk_size } else { task.size_bytes };
    Json(json!({ "task_id": id, "status": task.status, "next_offset": next_offset }))
        .into_response()
}

// The body says nothing, but it is read: a handler that answers without it
// makes the server close the connection when it arrives late, and the
// client's next request on that connection is lost.
pub async fn upload_finish(
    State(app): State<App>,
    AxumPath(id): AxumPath<String>,
    headers: HeaderMap,
    _body: Bytes,
) -> Response {
    let auth = match deposit_auth(&app, &headers) {
        Ok(auth) => auth,
        Err(refusal) => return refusal,
    };
    let Some(task) = app.store.read().voice_task(&id).ok().flatten() else {
        return err(StatusCode::NOT_FOUND, "not_found", "dépôt inconnu");
    };
    if task.account != auth.account {
        return err(StatusCode::FORBIDDEN, "forbidden", "dépôt d'un autre compte");
    }
    if !auth.writes_space(&task.space) {
        return err(StatusCode::FORBIDDEN, "forbidden_scope", "cette clé n'a pas accès à cet espace");
    }
    if task.status != "uploading" {
        return err(StatusCode::CONFLICT, "wrong_state", "dépôt déjà terminé");
    }
    let path = task_dir(&app, &auth.account, &id).join("part.bin");
    let actual = std::fs::metadata(&path).map(|m| m.len() as i64).unwrap_or(0);
    if actual != task.size_bytes {
        return err(
            StatusCode::BAD_REQUEST,
            "incomplete",
            &format!("reçu {actual} octets sur {}", task.size_bytes),
        );
    }
    if let Err(e) = app.store.lock().unwrap_or_else(|e| e.into_inner()).voice_task_set_status(&id, "queued", None, None) {
        return err(StatusCode::INTERNAL_SERVER_ERROR, "internal", &e.to_string());
    }
    Json(task_status_json(&task)).into_response()
}

pub async fn task_status(
    State(app): State<App>,
    AxumPath(id): AxumPath<String>,
    headers: HeaderMap,
) -> Response {
    let auth = match deposit_auth(&app, &headers) {
        Ok(auth) => auth,
        Err(refusal) => return refusal,
    };
    let Some(task) = app.store.read().voice_task(&id).ok().flatten() else {
        return err(StatusCode::NOT_FOUND, "not_found", "tâche inconnue");
    };
    if task.account != auth.account {
        return err(StatusCode::FORBIDDEN, "forbidden", "tâche d'un autre compte");
    }
    if !auth.writes_space(&task.space) {
        return err(StatusCode::FORBIDDEN, "forbidden_scope", "cette clé n'a pas accès à cet espace");
    }
    Json(task_status_json(&task)).into_response()
}

pub async fn task_list(
    State(app): State<App>,
    headers: HeaderMap,
) -> Response {
    let auth = match deposit_auth(&app, &headers) {
        Ok(auth) => auth,
        Err(refusal) => return refusal,
    };
    match app.store.read().voice_tasks(&auth.account) {
        Ok(tasks) => Json(json!({ "tasks": tasks.iter().filter(|task| auth.writes_space(&task.space)).map(task_status_json).collect::<Vec<_>>() }))
            .into_response(),
        Err(e) => err(StatusCode::INTERNAL_SERVER_ERROR, "internal", &e.to_string()),
    }
}

pub async fn task_cancel(
    State(app): State<App>,
    AxumPath(id): AxumPath<String>,
    headers: HeaderMap,
) -> Response {
    let auth = match deposit_auth(&app, &headers) {
        Ok(auth) => auth,
        Err(refusal) => return refusal,
    };
    let Some(task) = app.store.read().voice_task(&id).ok().flatten() else {
        return err(StatusCode::NOT_FOUND, "not_found", "tâche inconnue");
    };
    if task.account != auth.account {
        return err(StatusCode::FORBIDDEN, "forbidden", "tâche d'un autre compte");
    }
    if !auth.writes_space(&task.space) {
        return err(StatusCode::FORBIDDEN, "forbidden_scope", "cette clé n'a pas accès à cet espace");
    }
    if matches!(task.status.as_str(), "done" | "error" | "cancelled") {
        return err(StatusCode::CONFLICT, "wrong_state", "tâche déjà terminée");
    }
    if let Err(e) = app.store.lock().unwrap_or_else(|e| e.into_inner()).voice_task_set_status(&id, "cancelled", None, None) {
        return err(StatusCode::INTERNAL_SERVER_ERROR, "internal", &e.to_string());
    }
    // Cancelling gives the audio up. A failure does not: the app has already
    // dropped its own copy, so this one may be the last.
    if !task.keep_audio {
        let _ = std::fs::remove_dir_all(task_dir(&app, &task.account, &task.id));
    }
    Json(json!({ "task_id": id, "status": "cancelled" })).into_response()
}

// Réglages du compte ------------------------------------------------------

/// Les clés vocales `lv_` du compte : liste sans hash ni clé en clair.
/// Une clé lv_ elle-même n'y a pas accès : elle transcrit, elle ne gère pas.
pub async fn keys_list(State(app): State<App>, headers: HeaderMap) -> Response {
    let Some(auth) = auth(&app, &headers) else {
        return err(StatusCode::UNAUTHORIZED, "unauthorized", "clé API absente, invalide, expirée ou révoquée");
    };
    if bearer(&headers).as_deref().map(|k| k.starts_with("lv_")) == Some(true) {
        return err(StatusCode::FORBIDDEN, "forbidden", "une clé vocale transcrit, elle ne gère pas les clés");
    }
    let keys = {
        let store = app.store.read();
        match store.voice_keys_list(&auth.account) {
            Ok(keys) => keys,
            Err(e) => return err(StatusCode::INTERNAL_SERVER_ERROR, "store_error", &e.to_string()),
        }
    };
    Json(json!({ "keys": keys })).into_response()
}

/// Crée une clé vocale `lv_` : la clé en clair est renvoyée une seule fois.
/// `days` absent : la clé n'expire pas. `deposit` absent : dictée seule.
pub async fn keys_create(
    State(app): State<App>,
    headers: HeaderMap,
    axum::Json(body): axum::Json<Value>,
) -> Response {
    let Some(auth) = auth(&app, &headers) else {
        return err(StatusCode::UNAUTHORIZED, "unauthorized", "clé API absente, invalide, expirée ou révoquée");
    };
    if bearer(&headers).as_deref().map(|k| k.starts_with("lv_")) == Some(true) {
        return err(StatusCode::FORBIDDEN, "forbidden", "une clé vocale transcrit, elle ne gère pas les clés");
    }
    if !may_manage(&auth) {
        return err(StatusCode::FORBIDDEN, "forbidden_scope", MANAGE_REFUSAL);
    }
    let name = body.get("name").and_then(Value::as_str).unwrap_or("cle vocale");
    let days = body.get("days").and_then(Value::as_i64);
    let deposit = body.get("deposit").and_then(Value::as_bool).unwrap_or(false);
    let key = {
        let mut store = app.store.lock().unwrap_or_else(|e| e.into_inner());
        match store.voice_key_create(&auth.account, name, days, deposit) {
            Ok(key) => key,
            Err(e) => return err(StatusCode::INTERNAL_SERVER_ERROR, "store_error", &e.to_string()),
        }
    };
    Json(json!({ "key": key, "shown_once": true, "deposit": deposit })).into_response()
}

/// Change le droit d'une clé vocale : `{"deposit": true}` pour la dictée et le
/// dépôt de notes, `false` pour la dictée seule.
pub async fn keys_set_deposit(
    State(app): State<App>,
    headers: HeaderMap,
    axum::extract::Path(id): axum::extract::Path<i64>,
    axum::Json(body): axum::Json<Value>,
) -> Response {
    let Some(auth) = auth(&app, &headers) else {
        return err(StatusCode::UNAUTHORIZED, "unauthorized", "clé API absente, invalide, expirée ou révoquée");
    };
    if bearer(&headers).as_deref().map(|k| k.starts_with("lv_")) == Some(true) {
        return err(StatusCode::FORBIDDEN, "forbidden", "une clé vocale transcrit, elle ne gère pas les clés");
    }
    if !may_manage(&auth) {
        return err(StatusCode::FORBIDDEN, "forbidden_scope", MANAGE_REFUSAL);
    }
    let Some(deposit) = body.get("deposit").and_then(Value::as_bool) else {
        return err(StatusCode::BAD_REQUEST, "bad_request", "deposit requis (true ou false)");
    };
    let changed = {
        let store = app.store.lock().unwrap_or_else(|e| e.into_inner());
        match store.voice_key_set_deposit(&auth.account, id, deposit) {
            Ok(changed) => changed,
            Err(e) => return err(StatusCode::INTERNAL_SERVER_ERROR, "store_error", &e.to_string()),
        }
    };
    if changed {
        Json(json!({ "deposit": deposit })).into_response()
    } else {
        err(StatusCode::NOT_FOUND, "not_found", "clé vocale inconnue ou déjà révoquée")
    }
}

/// Révoque une clé vocale : elle cesse immédiatement de transcrire.
pub async fn keys_revoke(
    State(app): State<App>,
    headers: HeaderMap,
    axum::extract::Path(id): axum::extract::Path<i64>,
) -> Response {
    let Some(auth) = auth(&app, &headers) else {
        return err(StatusCode::UNAUTHORIZED, "unauthorized", "clé API absente, invalide, expirée ou révoquée");
    };
    if bearer(&headers).as_deref().map(|k| k.starts_with("lv_")) == Some(true) {
        return err(StatusCode::FORBIDDEN, "forbidden", "une clé vocale transcrit, elle ne gère pas les clés");
    }
    if !may_manage(&auth) {
        return err(StatusCode::FORBIDDEN, "forbidden_scope", MANAGE_REFUSAL);
    }
    let revoked = {
        let mut store = app.store.lock().unwrap_or_else(|e| e.into_inner());
        match store.voice_key_revoke(&auth.account, id) {
            Ok(revoked) => revoked,
            Err(e) => return err(StatusCode::INTERNAL_SERVER_ERROR, "store_error", &e.to_string()),
        }
    };
    if revoked {
        Json(json!({ "revoked": true })).into_response()
    } else {
        err(StatusCode::NOT_FOUND, "not_found", "clé vocale inconnue ou déjà révoquée")
    }
}

pub async fn settings_get(State(app): State<App>, headers: HeaderMap) -> Response {
    let auth = match deposit_auth(&app, &headers) {
        Ok(auth) => auth,
        Err(refusal) => return refusal,
    };
    match app.store.read().voice_settings(&auth.account) {
        Ok(s) => Json(settings_json(&s)).into_response(),
        Err(e) => err(StatusCode::INTERNAL_SERVER_ERROR, "internal", &e.to_string()),
    }
}

fn settings_json(s: &VoiceSettings) -> Value {
    json!({
        "engine": s.engine,
        "model": s.model,
        "language": s.language,
        "vocabulary": s.vocabulary,
        "threads": s.threads,
        "keep_audio": s.keep_audio,
        "remote_base": s.remote_base,
        // Le secret du moteur distant n'est jamais renvoyé.
        "remote_key_set": s.remote_key.is_some(),
    })
}

pub async fn settings_set(
    State(app): State<App>,
    headers: HeaderMap,
    Json(body): Json<Value>,
) -> Response {
    let auth = match deposit_auth(&app, &headers) {
        Ok(auth) => auth,
        Err(refusal) => return refusal,
    };
    if bearer(&headers).is_some_and(|key| key.starts_with("lv_")) {
        return err(StatusCode::FORBIDDEN, "forbidden", "une clé vocale transcrit, elle ne change pas les réglages");
    }
    if ["engine", "remote_base", "remote_key"].iter().any(|field| body.get(field).is_some()) && !may_manage(&auth) {
        return err(StatusCode::FORBIDDEN, "forbidden_scope", MANAGE_REFUSAL);
    }
    let mut settings = match app.store.read().voice_settings(&auth.account) {
        Ok(s) => s,
        Err(e) => return err(StatusCode::INTERNAL_SERVER_ERROR, "internal", &e.to_string()),
    };
    if let Some(engine) = body.get("engine").and_then(Value::as_str) {
        if !matches!(engine, "local" | "remote") {
            return err(StatusCode::BAD_REQUEST, "bad_request", "moteur inconnu (local ou remote)");
        }
        settings.engine = engine.to_string();
    }
    for field in ["model", "language", "vocabulary", "remote_base"] {
        if let Some(v) = body.get(field) {
            let value = v.as_str().map(|s| s.trim().to_string()).filter(|s| !s.is_empty());
            match field {
                "model" => settings.model = value,
                "language" => settings.language = value,
                "vocabulary" => settings.vocabulary = value,
                _ => settings.remote_base = value,
            }
        }
    }
    if let Some(v) = body.get("remote_key") {
        settings.remote_key = v.as_str().map(|s| s.trim().to_string()).filter(|s| !s.is_empty());
    }
    if let Some(threads) = body.get("threads").and_then(Value::as_i64) {
        settings.threads = threads.clamp(1, 8);
    }
    if let Some(keep) = body.get("keep_audio").and_then(Value::as_bool) {
        settings.keep_audio = keep;
    }
    if settings.engine == "remote" && settings.remote_base.is_none() {
        return err(StatusCode::BAD_REQUEST, "bad_request", "moteur distant : remote_base requis");
    }
    if let Err(e) = app.store.lock().unwrap_or_else(|e| e.into_inner()).voice_settings_set(&auth.account, &settings) {
        return err(StatusCode::INTERNAL_SERVER_ERROR, "internal", &e.to_string());
    }
    Json(settings_json(&settings)).into_response()
}

// Compatibilité OpenAI ----------------------------------------------------

pub async fn models(State(app): State<App>, headers: HeaderMap) -> Response {
    if auth(&app, &headers).is_none() {
        return err(StatusCode::UNAUTHORIZED, "unauthorized", "clé absente, invalide, expirée ou révoquée");
    }
    Json(json!({
        "object": "list",
        "data": [
            { "id": "whisper-large-v3-turbo", "object": "model", "task": "automatic-speech-recognition" }
        ]
    }))
    .into_response()
}

/// Un champ textuel d'un corps multipart, trouvé par `name=`.
fn multipart_field(body: &[u8], boundary: &str, name: &str) -> Option<String> {
    let marker = format!("--{boundary}");
    let text = String::from_utf8_lossy(body);
    for part in text.split(&marker) {
        let Some(head_end) = part.find("\r\n\r\n") else { continue };
        let head = &part[..head_end];
        if head.contains(&format!("name=\"{name}\"")) && !head.contains("filename=") {
            let rest = &part[head_end + 4..];
            let value = rest.strip_suffix("\r\n").unwrap_or(rest);
            return Some(value.to_string());
        }
    }
    None
}

/// Le fichier d'un corps multipart (première partie avec un `filename=`),
/// renvoyé brut : le texte peut être binaire.
fn multipart_file(body: &[u8], boundary: &str) -> Option<Vec<u8>> {
    let marker = format!("--{boundary}").into_bytes();
    let mut start = 0;
    while let Some(pos) = find(body, &marker, start) {
        let head_end = find(body, b"\r\n\r\n", pos)?;
        let head = String::from_utf8_lossy(&body[pos..head_end]).to_string();
        let tail = find(body, &marker, head_end + 4).unwrap_or(body.len());
        if head.contains("filename=") {
            let mut end = tail;
            if tail >= 2 && &body[tail - 2..tail] == b"\r\n" {
                end -= 2;
            }
            return Some(body[head_end + 4..end].to_vec());
        }
        start = tail;
    }
    None
}

fn find(haystack: &[u8], needle: &[u8], from: usize) -> Option<usize> {
    if needle.is_empty() || from >= haystack.len() {
        return None;
    }
    haystack[from..]
        .windows(needle.len())
        .position(|window| window == needle)
        .map(|pos| pos + from)
}

fn boundary_of(headers: &HeaderMap) -> Option<String> {
    let value = headers.get(header::CONTENT_TYPE)?.to_str().ok()?;
    let rest = value.strip_prefix("multipart/form-data")?;
    for part in rest.split(';') {
        let part = part.trim();
        if let Some(b) = part.strip_prefix("boundary=") {
            return Some(b.trim_matches('"').to_string());
        }
    }
    None
}

/// La route synchrone du relais, servie telle quelle : fichiers courts,
/// réponse `{"text": ...}` identique, même limite de 25 Mo.
pub async fn transcriptions(
    State(app): State<App>,
    headers: HeaderMap,
    body: Bytes,
) -> Response {
    let Some(caller) = auth(&app, &headers) else {
        return err(StatusCode::UNAUTHORIZED, "unauthorized", "clé absente, invalide, expirée ou révoquée");
    };
    if !bearer(&headers).is_some_and(|key| key.starts_with("lv_")) && !may_voice(&caller) {
        return err(StatusCode::FORBIDDEN, "forbidden_scope", "cette clé n'a pas le droit de transcrire");
    }
    if body.len() > MAX_SYNC {
        return err(StatusCode::PAYLOAD_TOO_LARGE, "too_large", "taille refusée");
    }
    let Some(boundary) = boundary_of(&headers) else {
        return err(StatusCode::BAD_REQUEST, "bad_request", "multipart requis");
    };
    let Some(file) = multipart_file(&body, &boundary) else {
        return err(StatusCode::BAD_REQUEST, "bad_request", "fichier audio absent");
    };
    // La dictée suit les réglages du compte ; la requête garde le dernier mot.
    let settings = app.store.read().voice_settings(&caller.account).unwrap_or_default();
    let language = multipart_field(&body, &boundary, "language").or_else(|| settings.language.clone());
    let prompt = multipart_field(&body, &boundary, "prompt").or_else(|| prompt_of(&settings));
    let tmp = std::env::temp_dir().join(format!("scribe-sync-{}", uuid::Uuid::new_v4().simple()));
    if std::fs::write(&tmp, &file).is_err() {
        return err(StatusCode::INTERNAL_SERVER_ERROR, "internal", "écriture impossible");
    }
    let result = convert_and_transcribe(&settings, &tmp, language.as_deref(), prompt.as_deref());
    let _ = std::fs::remove_file(&tmp);
    match result {
        Ok((text, _)) => Json(json!({ "text": text.split_whitespace().collect::<Vec<_>>().join(" ") }))
            .into_response(),
        Err(message) => err(StatusCode::BAD_GATEWAY, "engine_error", &message),
    }
}

// Moteur ------------------------------------------------------------------

/// Convertit en 16 kHz mono avec ffmpeg, hors réseau et plafonné en durée.
fn convert(src: &std::path::Path) -> Result<PathBuf, String> {
    let dst = src.with_extension("convert-16k.wav");
    // La priorite est reglee par le service (Nice=10) : nice plantait sous le bac a sable systemd.
    let output = std::process::Command::new("ffmpeg")
        .args([
            "-nostdin",
            "-v",
            "error",
            "-i",
            src.to_string_lossy().as_ref(),
            "-ar",
            "16000",
            "-ac",
            "1",
            "-t",
            MAX_DURATION_S,
            "-y",
            dst.to_string_lossy().as_ref(),
        ])
        .env_remove("http_proxy")
        .env_remove("https_proxy")
        .output()
        .map_err(|e| format!("ffmpeg indisponible : {e}"))?;
    if !output.status.success() {
        return Err(format!(
            "conversion impossible : {}",
            String::from_utf8_lossy(&output.stderr)
        ));
    }
    Ok(dst)
}

fn prompt_of(settings: &VoiceSettings) -> Option<String> {
    settings.vocabulary.as_ref().map(|v| {
        // Le vocabulaire du compte arrive au moteur comme amorce, comme le
        // relais le faisait en ligne de commande.
        format!("Dictée en français. Vocabulaire : {v}")
    })
}

/// Transcrit : renvoie (texte, segments horodatés).
fn transcribe_local(
    _settings: &VoiceSettings,
    path: &std::path::Path,
    language: Option<&str>,
    prompt: Option<&str>,
) -> Result<(String, Vec<(f64, f64, String)>), String> {
    let url = std::env::var("WHISPER_URL").unwrap_or_else(|_| "http://127.0.0.1:8178/inference".to_string());
    let data = std::fs::read(path).map_err(|e| format!("lecture impossible : {e}"))?;
    let boundary = "scribe-multipart-7f3c";
    let mut body: Vec<u8> = Vec::new();
    let mut field = |name: &str, value: &str| {
        body.extend_from_slice(format!("--{boundary}\r\nContent-Disposition: form-data; name=\"{name}\"\r\n\r\n{value}\r\n").as_bytes());
    };
    field("response_format", "verbose_json");
    if let Some(l) = language.filter(|l: &&str| *l != "auto") {
        field("language", l);
    }
    if let Some(p) = prompt {
        field("prompt", p);
    }
    body.extend_from_slice(
        format!(
            "--{boundary}\r\nContent-Disposition: form-data; name=\"file\"; filename=\"audio.wav\"\r\nContent-Type: audio/wav\r\n\r\n"
        )
        .as_bytes(),
    );
    body.extend_from_slice(&data);
    body.extend_from_slice(format!("\r\n--{boundary}--\r\n").as_bytes());
    let response = ureq::post(&url)
        .header("Content-Type", format!("multipart/form-data; boundary={boundary}"))
        .send(body.as_slice())
        .map_err(|e| format!("Whisper local indisponible : {e}"))?
        .body_mut()
        .read_to_string()
        .map_err(|e| format!("réponse Whisper illisible : {e}"))?;
    let data: Value = serde_json::from_str(&response).map_err(|e| format!("réponse Whisper illisible : {e}"))?;
    let text = data.get("text").and_then(Value::as_str).unwrap_or("").to_string();
    let segments = data
        .get("segments")
        .and_then(Value::as_array)
        .map(|list| {
            list.iter()
                .filter_map(|s| {
                    Some((
                        s.get("start")?.as_f64()?,
                        s.get("end")?.as_f64()?,
                        s.get("text")?.as_str()?.trim().to_string(),
                    ))
                })
                .collect()
        })
        .unwrap_or_default();
    Ok((text, segments))
}

fn transcribe_remote(
    settings: &VoiceSettings,
    path: &std::path::Path,
    language: Option<&str>,
    prompt: Option<&str>,
) -> Result<(String, Vec<(f64, f64, String)>), String> {
    let base = settings
        .remote_base
        .as_deref()
        .ok_or("moteur distant : adresse absente")?;
    let key = settings.remote_key.as_deref().unwrap_or("");
    let data = std::fs::read(path).map_err(|e| format!("lecture impossible : {e}"))?;
    let boundary = "scribe-multipart-7f3c";
    let mut body: Vec<u8> = Vec::new();
    let mut field = |name: &str, value: &str| {
        body.extend_from_slice(format!("--{boundary}\r\nContent-Disposition: form-data; name=\"{name}\"\r\n\r\n{value}\r\n").as_bytes());
    };
    field("response_format", "verbose_json");
    field("model", settings.model.as_deref().unwrap_or("whisper-1"));
    if let Some(l) = language.filter(|l: &&str| *l != "auto") {
        field("language", l);
    }
    if let Some(p) = prompt {
        field("prompt", p);
    }
    body.extend_from_slice(
        format!(
            "--{boundary}\r\nContent-Disposition: form-data; name=\"file\"; filename=\"audio.wav\"\r\nContent-Type: audio/wav\r\n\r\n"
        )
        .as_bytes(),
    );
    body.extend_from_slice(&data);
    body.extend_from_slice(format!("\r\n--{boundary}--\r\n").as_bytes());
    let response = ureq::post(&format!("{base}/v1/audio/transcriptions"))
        .header("Content-Type", format!("multipart/form-data; boundary={boundary}"))
        .header("Authorization", format!("Bearer {key}"))
        .send(body.as_slice())
        .map_err(|e| format!("moteur distant indisponible : {e}"))?
        .body_mut()
        .read_to_string()
        .map_err(|e| format!("réponse illisible : {e}"))?;
    let data: Value = serde_json::from_str(&response).map_err(|e| format!("réponse illisible : {e}"))?;
    let text = data.get("text").and_then(Value::as_str).unwrap_or("").to_string();
    let segments = data
        .get("segments")
        .and_then(Value::as_array)
        .map(|list| {
            list.iter()
                .filter_map(|s| {
                    Some((
                        s.get("start")?.as_f64()?,
                        s.get("end")?.as_f64()?,
                        s.get("text")?.as_str()?.trim().to_string(),
                    ))
                })
                .collect()
        })
        .unwrap_or_default();
    Ok((text, segments))
}

fn transcribe(
    settings: &VoiceSettings,
    path: &std::path::Path,
    language: Option<&str>,
    prompt: Option<&str>,
) -> Result<(String, Vec<(f64, f64, String)>), String> {
    match settings.engine.as_str() {
        "remote" => transcribe_remote(settings, path, language, prompt),
        _ => transcribe_local(settings, path, language, prompt),
    }
}

fn convert_and_transcribe(
    settings: &VoiceSettings,
    src: &std::path::Path,
    language: Option<&str>,
    prompt: Option<&str>,
) -> Result<(String, Vec<(f64, f64, String)>), String> {
    let converted = convert(src)?;
    let result = transcribe(settings, &converted, language, prompt);
    let _ = std::fs::remove_file(&converted);
    result
}

fn horodatage(seconds: f64) -> String {
    let total = seconds as i64;
    format!("{:02}:{:02}", total / 60, total % 60)
}

fn note_body(task: &VoiceTask, segments: &[(f64, f64, String)], engine_label: &str) -> String {
    let mut body = String::new();
    body.push_str(&format!(
        "- **Source** : {} (audio déposé)\n- **Date** : {}\n",
        task.source_name,
        chrono::Local::now().format("%d/%m/%Y %H:%M")
    ));
    if let Some((_, last, _)) = segments.last() {
        body.push_str(&format!("- **Durée** : {}\n", horodatage(*last)));
    }
    body.push_str(&format!("- **Moteur** : {engine_label}\n\n## Transcription\n\n"));
    if segments.is_empty() {
        body.push_str("_(aucune parole détectée)_\n");
    } else {
        for (start, _, text) in segments {
            body.push_str(&format!("[{}] {}\n", horodatage(*start), text));
        }
    }
    body
}

/// Le travailleur : une tâche à la fois, en tâche de fond, reprise après
/// redémarrage (les tâches `running` orphelines repartent en file).
pub fn spawn_worker(app: App) {
    // Avant le premier pas : ce qui est « en cours » ici vient d'un arrêt.
    let requeued = app.store.lock().unwrap_or_else(|e| e.into_inner()).voice_tasks_requeue_running();
    if let Err(e) = requeued {
        eprintln!("voice: {e}");
    }
    std::thread::Builder::new()
        .name("scribe-voix".to_string())
        .spawn(move || loop {
            match run_one(&app) {
                Ok(true) => continue,
                Ok(false) => std::thread::sleep(WORKER_TICK),
                Err(e) => {
                    eprintln!("voice: {e}");
                    std::thread::sleep(WORKER_TICK);
                }
            }
        })
        .expect("thread voix");
}

/// Un pas du travailleur, exposé pour les tests et le CLI : traite une tâche
/// de la file, ou rend la main (false) quand il ny en a pas.
pub fn worker_step(app: &App) -> Result<bool, String> {
    run_one(app)
}

/// Traite une tâche, ou rend la main quand la file est vide.
fn run_one(app: &App) -> Result<bool, String> {
    let queued = app.store.read().voice_tasks_queued().map_err(|e| e.to_string())?;
    // Une mémoire verrouillée ne peut pas recevoir sa note : sa tâche attend le déverrouillage et
    // laisse passer celles des autres comptes.
    let Some(task) = queued.into_iter().find(|task| app.memory(&task.account).is_some()) else {
        return Ok(false);
    };
    {
        let store = app.store.lock().unwrap_or_else(|e| e.into_inner());
        store.voice_task_set_status(&task.id, "running", None, None).map_err(|e| e.to_string())?;
    }
    let dir = task_dir(app, &task.account, &task.id);
    let source = dir.join("part.bin");
    if !source.exists() {
        app.store
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .voice_task_set_status(&task.id, "error", Some("audio absent"), None)
            .map_err(|e| e.to_string())?;
        return Ok(true);
    }
    let settings = app.store.read().voice_settings(&task.account).unwrap_or_default();
    if app.store.read().voice_task(&task.id).ok().flatten().map(|t| t.status) != Some("running".to_string()) {
        return Ok(true); // annulée pendant la préparation
    }
    // Une conversion refusée ne doit pas laisser la tâche « running » à
    // jamais : elle passe à « error » avec ce que ffmpeg a dit, et la file
    // continue.
    let converted = match convert(&source) {
        Ok(converted) => converted,
        Err(message) => {
            eprintln!("voice task {}: {message}", task.id);
            app.store
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .voice_task_set_status(&task.id, "error", Some("conversion impossible : fichier audio illisible"), None)
                .map_err(|e| e.to_string())?;
            return Ok(true);
        }
    };
    if app.store.read().voice_task(&task.id).ok().flatten().map(|t| t.status) != Some("running".to_string()) {
        let _ = std::fs::remove_file(&converted);
        return Ok(true); // annulée pendant la conversion
    }
    let language = settings.language.clone();
    let prompt = prompt_of(&settings);
    let engine_label = match settings.engine.as_str() {
        "remote" => format!(
            "distant {} ({})",
            settings.remote_base.as_deref().unwrap_or("?"),
            settings.model.as_deref().unwrap_or("whisper-1")
        ),
        // The local engine picks its own model and threads when it starts.
        _ => "whisper.cpp local".to_string(),
    };
    let result = transcribe(&settings, &converted, language.as_deref(), prompt.as_deref());
    let _ = std::fs::remove_file(&converted);
    let (_text, segments) = match result {
        Ok(pair) => pair,
        Err(message) => {
            app.store
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .voice_task_set_status(&task.id, "error", Some(&message), None)
                .map_err(|e| e.to_string())?;
            return Ok(true);
        }
    };
    let segments = segments_nettoyes(&segments);
    if segments.is_empty() {
        app.store
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .voice_task_set_status(&task.id, "error", Some("aucune parole détectée"), None)
            .map_err(|e| e.to_string())?;
        return Ok(true);
    }
    if app.store.read().voice_task(&task.id).ok().flatten().map(|t| t.status) != Some("running".to_string()) {
        return Ok(true); // annulée pendant la transcription
    }
    let body = note_body(&task, &segments, &engine_label);
    let note_id = crate::compat::new_id();
    let payload = NotePayload {
        note_id: Some(note_id.clone()),
        title: task.title.clone(),
        body,
        tags: vec!["transcription".to_string()],
        links: Vec::new(),
        source: Some(task.source_name.clone()),
        pinned: false,
        replaces: None,
    };
    let payload = serde_json::to_value(payload).map_err(|e| e.to_string())?;
    // La note va dans la mémoire du compte, celle que lisent le site et les assistants.
    let created = match app.memory(&task.account) {
        Some(mut memory) => memory
            .append(&task.account, &task.space, arcula_core::EventKind::NoteCreated, "voice", payload)
            .map_err(|e| e.to_string()),
        None => Err("mémoire indisponible".to_string()),
    };
    if let Err(e) = created {
        app.store
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .voice_task_set_status(&task.id, "error", Some(&format!("note refusée : {e}")), None)
            .map_err(|e| e.to_string())?;
        return Ok(true);
    }
    app.store
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .voice_task_set_status(&task.id, "done", None, Some(&note_id))
        .map_err(|e| e.to_string())?;
    if !task.keep_audio {
        let _ = std::fs::remove_dir_all(&dir);
    } else {
        let _ = std::fs::rename(dir.join("part.bin"), dir.join("original.bin"));
    }
    Ok(true)
}

// Registre des routes, monté par lib.rs.
pub fn routes() -> axum::Router<App> {
    use axum::routing::{get, post, put};
    axum::Router::new()
        .route("/voice/upload/start", post(upload_start))
        .route("/voice/upload/{id}", get(upload_status))
        .route("/voice/upload/{id}/finish", post(upload_finish))
        .route("/voice/task/{id}", get(task_status))
        .route("/voice/tasks", get(task_list))
        .route("/voice/task/{id}/cancel", post(task_cancel))
        .route("/voice/settings", get(settings_get).post(settings_set))
        .route("/voice/keys", get(keys_list).post(keys_create))
        .route("/voice/keys/{id}/revoke", post(keys_revoke))
        .route("/voice/keys/{id}/deposit", post(keys_set_deposit))
        .route("/v1/models", get(models))
        .route(
            "/v1/audio/transcriptions",
            post(transcriptions).layer(DefaultBodyLimit::max(MAX_SYNC * 2)),
        )
        .route(
            "/voice/upload/{id}/{offset}",
            put(upload_chunk).layer(DefaultBodyLimit::max((CHUNK_SIZE * 2) as usize)),
        )
}


// Repris de l ancien MemCP (hemcp-bridge, crates/bridge/src/whisper.rs) :
// Whisper invente du texte sur un silence ou un bruit (« Sous-titrage
// Société Radio-Canada », amara.org). Un segment qui ne porte que ces
// phrases, une ligne sans mot et la meme phrase repetee en boucle sont
// ecartes avant d ecrire la note.

const PARASITES: [&str; 8] = [
    "sous-titr",
    "amara.org",
    "merci d'avoir regard",
    "merci d’avoir regard",
    "abonnez-vous",
    "thanks for watching",
    "sous titres réalisé",
    "sous titres par",
];

/// Le texte n est fait que de phrases inventees : une fois chaque phrase
/// connue (et ce qui la suit sur sa ligne) retiree, il ne reste que de la
/// ponctuation. « Penser a verifier les sous-titres du film » est de la
/// parole, et reste.
fn parasite(text: &str) -> bool {
    let low = text.to_lowercase();
    if !PARASITES.iter().any(|p| low.contains(p)) {
        return false;
    }
    low.lines().all(|line| {
        let mut rest = line.to_string();
        for p in PARASITES {
            if let Some(at) = rest.find(p) {
                rest.truncate(at);
            }
        }
        rest.chars().filter(|c| c.is_alphanumeric()).count() < 3
    })
}

/// Le texte sans ce que Whisper invente : une ligne qui n est qu une phrase
/// inventee, une ligne sans mot (« . . . . »), et la meme phrase dite
/// plusieurs fois de suite (une boucle du modele) gardee une fois.
fn nettoyer(text: &str) -> String {
    let mut out: Vec<String> = Vec::new();
    for line in text.lines().map(str::trim) {
        if line.chars().filter(|c| c.is_alphanumeric()).count() == 0 || parasite(line) {
            continue;
        }
        let mut kept: Vec<&str> = Vec::new();
        for phrase in line.split_inclusive(['.', '!', '?']) {
            let same = kept.last().is_some_and(|l| {
                l.trim().to_lowercase() == phrase.trim().to_lowercase()
                    && phrase.chars().filter(|c| c.is_alphanumeric()).count() > 0
            });
            if !same {
                kept.push(phrase);
            }
        }
        let line = kept.concat().trim().to_string();
        if out.last().is_some_and(|l| l.to_lowercase() == line.to_lowercase()) {
            continue;
        }
        out.push(line);
    }
    out.join("
")
}

/// Applique le nettoyage aux segments horodates avant la note.
fn segments_nettoyes(segments: &[(f64, f64, String)]) -> Vec<(f64, f64, String)> {
    segments
        .iter()
        .filter(|(_, _, t)| !parasite(t) && t.chars().filter(|c| c.is_alphanumeric()).count() > 0)
        .cloned()
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;


    #[test]
    fn hallucinations_ecartees_et_boucle_gardee_une_fois() {
        let raw = "Bonjour a tous.
Sous-titrage ST 501
Sous-titrage ST 501
. . . . . .
On commence.
On commence.
Merci d'avoir regarde cette video !
Oui.";
        assert_eq!(
            nettoyer(raw),
            "Bonjour a tous.
On commence.
Oui."
        );
        assert_eq!(nettoyer("Sous-titrage Societe Radio-Canada
. . ."), "");
        assert_eq!(
            nettoyer("Penser a verifier les sous-titres du film"),
            "Penser a verifier les sous-titres du film"
        );
    }

    #[test]
    fn phrases_inventees_distinguees_de_la_parole() {
        for t in [
            "Sous-titrage Societe Radio-Canada",
            "Sous-titres realises par la communaute d'Amara.org",
            "Merci d'avoir regarde cette video !",
        ] {
            assert!(parasite(t), "{t}");
        }
        assert!(!parasite("Acheter du pain."));
        assert!(!parasite("Penser a verifier les sous-titres du film"));
    }

    #[test]
    fn segments_filtres_avant_la_note() {
        let segments = vec![
            (0.0, 2.0, "Bonjour.".to_string()),
            (2.0, 4.0, "Sous-titrage Societe Radio-Canada".to_string()),
            (4.0, 6.0, "...".to_string()),
        ];
        let kept = segments_nettoyes(&segments);
        assert_eq!(kept.len(), 1);
        assert_eq!(kept[0].2, "Bonjour.");
    }

    #[test]
    fn horodatage_forme_mmss() {
        assert_eq!(horodatage(0.0), "00:00");
        assert_eq!(horodatage(65.4), "01:05");
        assert_eq!(horodatage(3600.0), "60:00");
    }

    #[test]
    fn note_de_transcription_complete() {
        let task = VoiceTask {
            id: "abc".into(),
            account: "test".into(),
            status: "done".into(),
            title: "Réunion test".into(),
            space: "reunions".into(),
            source_name: "reunion.m4a".into(),
            mime: "audio/mp4".into(),
            size_bytes: 123,
            chunk_size: CHUNK_SIZE,
            chunks_done: 1,
            engine: "local".into(),
            keep_audio: false,
            error: None,
            note_id: None,
            created_at: 0,
            started_at: None,
            finished_at: None,
        };
        let segments = vec![
            (0.0, 3.0, "Bonjour".to_string()),
            (65.0, 70.0, "On avance sur le lot voix".to_string()),
        ];
        let body = note_body(&task, &segments, "whisper.cpp local (4 fils)");
        assert!(body.contains("## Transcription"));
        assert!(body.contains("- **Source** : reunion.m4a"));
        assert!(body.contains("[00:00] Bonjour"));
        assert!(body.contains("[01:05] On avance sur le lot voix"));
        assert!(body.contains("Moteur** : whisper.cpp local (4 fils)"));
        let vide = note_body(&task, &[], "x");
        assert!(vide.contains("aucune parole détectée"));
    }

    #[test]
    fn multipart_champs_et_fichier() {
        let boundary = "B";
        let mut body: Vec<u8> = Vec::new();
        body.extend_from_slice(b"--B\r\nContent-Disposition: form-data; name=\"language\"\r\n\r\nfr\r\n");
        body.extend_from_slice(b"--B\r\nContent-Disposition: form-data; name=\"file\"; filename=\"a.wav\"\r\nContent-Type: audio/wav\r\n\r\n");
        body.extend_from_slice(&[0x00, 0x01, 0xFF, 0x49, 0x44, 0x33, 0x0D, 0x0A]);
        body.extend_from_slice(b"\r\n--B--\r\n");
        assert_eq!(multipart_field(&body, boundary, "language").as_deref(), Some("fr"));
        assert_eq!(multipart_field(&body, boundary, "absent"), None);
        let file = multipart_file(&body, boundary).expect("fichier trouvé");
        assert_eq!(file, vec![0x00, 0x01, 0xFF, 0x49, 0x44, 0x33, 0x0D, 0x0A]);
    }

    #[test]
    fn limite_detectee_depuis_content_type() {
        let mut headers = HeaderMap::new();
        headers.insert(
            header::CONTENT_TYPE,
            header::HeaderValue::from_static("multipart/form-data; boundary=\"xyz\""),
        );
        assert_eq!(boundary_of(&headers).as_deref(), Some("xyz"));
    }
}

// Outils MCP ---------------------------------------------------------------

use arcula_core::KeyScope;

fn outil(
    name: &str,
    description: &str,
    properties: Value,
    required: &[&str],
) -> Value {
    json!({
        "name": name,
        "description": description,
        "inputSchema": { "type": "object", "properties": properties, "required": required },
        "annotations": { "admin_only": false }
    })
}

pub fn tools() -> Vec<Value> {
    vec![
        outil(
            "voice_upload_start",
            "Ouvre un dépôt d'audio pour transcription asynchrone (jusqu'à 2 Go). Ensuite, envoie les morceaux en HTTP brut : PUT {adresse de ce serveur MCP}/voice/upload/{task_id}/{offset} avec la même autorisation Bearer que cette connexion, morceaux de chunk_size octets à partir de 0 ; un envoi interrompu reprend à l'offset renvoyé. Puis POST .../voice/upload/{task_id}/finish. Une note markdown horodatée est déposée dans l'espace quand la transcription est finie ; l'audio est supprimé, sauf réglage du compte.",
            json!({
                "title": { "type": "string" }, "space": { "type": "string" },
                "size_bytes": { "type": "integer" }, "source_name": { "type": "string" },
                "mime": { "type": "string" }
            }),
            &["title", "size_bytes"],
        ),
        outil(
            "voice_task",
            "État d'un dépôt vocal : statut (uploading, queued, running, done, error, cancelled), progression, erreur éventuelle, note produite.",
            json!({ "task_id": { "type": "string" } }),
            &["task_id"],
        ),
        outil(
            "voice_tasks",
            "Liste les derniers dépôts vocaux du compte, du plus récent au plus ancien.",
            json!({}),
            &[],
        ),
        outil(
            "voice_settings",
            "Lit ou règle la transcription du compte : engine (local ou remote), model (moteur distant seulement), language (code langue ou auto), vocabulary (mots propres transmis au moteur comme amorce), threads (sans effet, gardé pour les anciens clients), keep_audio (garder l'audio après transcription), remote_base et remote_key (moteur distant compatible OpenAI). Sans argument : lecture. Le secret du moteur n'est jamais renvoyé.",
            json!({
                "engine": { "type": "string", "enum": ["local", "remote"] },
                "model": { "type": "string" }, "language": { "type": "string" },
                "vocabulary": { "type": "string" }, "threads": { "type": "integer" },
                "keep_audio": { "type": "boolean" }, "remote_base": { "type": "string" },
                "remote_key": { "type": "string" }
            }),
            &[],
        ),
    ]
}

pub fn is_write(name: &str) -> bool {
    matches!(name, "voice_upload_start" | "voice_settings")
}

pub fn call(app: &App, auth: &KeyAuth, name: &str, args: &Value) -> Option<Result<Value, String>> {
    match name {
        "voice_upload_start" => Some(tool_upload_start(app, auth, args)),
        "voice_task" => Some(tool_task(app, auth, args)),
        "voice_tasks" => Some(tool_tasks(app, auth)),
        "voice_settings" => Some(tool_settings(app, auth, args)),
        _ => None,
    }
}

fn tool_upload_start(app: &App, auth: &KeyAuth, args: &Value) -> Result<Value, String> {
    let Some(size) = args.get("size_bytes").and_then(Value::as_i64) else {
        return Err("size_bytes requis".to_string());
    };
    if size <= 0 || size > MAX_UPLOAD {
        return Err(format!("taille refusée (maximum {MAX_UPLOAD} octets)"));
    }
    let title = args.get("title").and_then(Value::as_str).unwrap_or("Audio").trim().to_string();
    let space = args.get("space").and_then(Value::as_str).unwrap_or("journal").trim().to_string();
    let source_name = args
        .get("source_name")
        .and_then(Value::as_str)
        .unwrap_or("audio.bin")
        .to_string();
    let mime = args
        .get("mime")
        .and_then(Value::as_str)
        .unwrap_or("application/octet-stream")
        .to_string();
    if !auth.has_deposit_right() || !auth.writes_space(&space) {
        return Err("forbidden_scope : cette clé n'a pas le droit de déposer dans cet espace".to_string());
    }
    let settings = app
        .store
        .read()
        .voice_settings(&auth.account)
        .map_err(|e| e.to_string())?;
    let task = VoiceTask {
        id: uuid::Uuid::new_v4().simple().to_string(),
        account: auth.account.clone(),
        status: "uploading".to_string(),
        title,
        space,
        source_name,
        mime,
        size_bytes: size,
        chunk_size: CHUNK_SIZE,
        chunks_done: 0,
        engine: settings.engine.clone(),
        keep_audio: settings.keep_audio,
        error: None,
        note_id: None,
        created_at: arcula_core::now(),
        started_at: None,
        finished_at: None,
    };
    let dir = task_dir(app, &auth.account, &task.id);
    std::fs::create_dir_all(&dir).map_err(|_| "dossier de dépôt indisponible".to_string())?;
    app.store
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .voice_task_add(&task)
        .map_err(|e| {
            let _ = std::fs::remove_dir_all(&dir);
            e.to_string()
        })?;
    Ok(json!({
        "task_id": task.id,
        "chunk_size": CHUNK_SIZE,
        "upload": "PUT {adresse}/voice/upload/{task_id}/{offset} (Bearer, morceaux de chunk_size octets, offsets 0, chunk_size, 2*chunk_size...)",
        "finish": "POST {adresse}/voice/upload/{task_id}/finish puis suivre avec voice_task",
    }))
}

fn tool_task(app: &App, auth: &KeyAuth, args: &Value) -> Result<Value, String> {
    let Some(id) = args.get("task_id").and_then(Value::as_str) else {
        return Err("task_id requis".to_string());
    };
    let task = app
        .store
        .read()
        .voice_task(id)
        .map_err(|e| e.to_string())?
        .ok_or_else(|| "tâche inconnue".to_string())?;
    if task.account != auth.account {
        return Err("tâche d'un autre compte".to_string());
    }
    if !may_voice(auth) || !auth.writes_space(&task.space) {
        return Err("forbidden_scope : cette clé n'a pas accès à ce dépôt".to_string());
    }
    Ok(task_status_json(&task))
}

fn tool_tasks(app: &App, auth: &KeyAuth) -> Result<Value, String> {
    if !may_voice(auth) {
        return Err("forbidden_scope : cette clé n'a pas accès aux dépôts".to_string());
    }
    let tasks = app
        .store
        .read()
        .voice_tasks(&auth.account)
        .map_err(|e| e.to_string())?;
    Ok(json!({ "tasks": tasks.iter().filter(|task| auth.writes_space(&task.space)).map(task_status_json).collect::<Vec<_>>() }))
}

fn tool_settings(app: &App, auth: &KeyAuth, args: &Value) -> Result<Value, String> {
    let mut settings = app
        .store
        .read()
        .voice_settings(&auth.account)
        .map_err(|e| e.to_string())?;
    let écrit = !args.as_object().map(|o| o.is_empty()).unwrap_or(true);
    if écrit {
        if !may_voice(auth) {
            return Err("forbidden_scope : cette clé n'a pas le droit de changer les réglages".to_string());
        }
        if ["engine", "remote_base", "remote_key"].iter().any(|field| args.get(field).is_some()) && !may_manage(auth) {
            return Err(format!("forbidden_scope : {MANAGE_REFUSAL}"));
        }
        if let Some(engine) = args.get("engine").and_then(Value::as_str) {
            if !matches!(engine, "local" | "remote") {
                return Err("moteur inconnu (local ou remote)".to_string());
            }
            settings.engine = engine.to_string();
        }
        for (champ, cible) in [
            ("model", 0),
            ("language", 1),
            ("vocabulary", 2),
            ("remote_base", 3),
        ] {
            if let Some(v) = args.get(champ) {
                let value = v.as_str().map(|s| s.trim().to_string()).filter(|s| !s.is_empty());
                match cible {
                    0 => settings.model = value,
                    1 => settings.language = value,
                    2 => settings.vocabulary = value,
                    _ => settings.remote_base = value,
                }
            }
        }
        if let Some(v) = args.get("remote_key") {
            settings.remote_key = v.as_str().map(|s| s.trim().to_string()).filter(|s| !s.is_empty());
        }
        if let Some(threads) = args.get("threads").and_then(Value::as_i64) {
            settings.threads = threads.clamp(1, 8);
        }
        if let Some(keep) = args.get("keep_audio").and_then(Value::as_bool) {
            settings.keep_audio = keep;
        }
        if settings.engine == "remote" && settings.remote_base.is_none() {
            return Err("moteur distant : remote_base requis".to_string());
        }
        app.store
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .voice_settings_set(&auth.account, &settings)
            .map_err(|e| e.to_string())?;
    }
    let mut value = settings_json(&settings);
    value["engine_effectif"] = json!(if settings.engine == "remote" { "remote" } else { "local" });
    Ok(value)
}
