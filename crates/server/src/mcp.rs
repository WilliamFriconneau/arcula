use arcula_core::{EventKind, NotePayload, NoteStatus};
use axum::{
    extract::State,
    http::{header, HeaderMap, StatusCode},
    response::{IntoResponse, Response},
    Json,
};
use serde_json::{json, Value};

use crate::App;

const PROTOCOL_VERSION: &str = "2025-06-18";

pub async fn describe() -> Json<Value> {
    Json(json!({
        "service": "arcula",
        "transport": "streamable-http",
        "endpoint": "/mcp",
        "auth": "Bearer <api key>"
    }))
}

pub async fn handle(
    State(app): State<App>,
    headers: HeaderMap,
    body: String,
) -> Response {
    let Some(account) = account_from(&app, &headers) else {
        return (
            StatusCode::UNAUTHORIZED,
            [(header::WWW_AUTHENTICATE, "Bearer")],
            Json(json!({ "error": "missing or invalid api key" })),
        )
            .into_response();
    };

    let request: Value = match serde_json::from_str(&body) {
        Ok(value) => value,
        Err(error) => {
            return rpc_error(Value::Null, -32700, &format!("parse error: {error}"));
        }
    };

    match dispatch(&app, &account, &request) {
        Some(response) => Json(response).into_response(),
        None => StatusCode::ACCEPTED.into_response(),
    }
}

/// One request handler shared by the HTTP and the stdio transports.
/// Returns `None` for a JSON-RPC notification (no response must be sent).
pub fn dispatch(app: &App, account: &str, request: &Value) -> Option<Value> {
    let id = request.get("id")?.clone();
    let method = request.get("method").and_then(Value::as_str).unwrap_or("");
    let params = request.get("params").cloned().unwrap_or(Value::Null);

    let result = match method {
        "initialize" => Ok(json!({
            "protocolVersion": PROTOCOL_VERSION,
            "capabilities": { "tools": { "listChanged": false } },
            "serverInfo": { "name": "arcula", "version": env!("CARGO_PKG_VERSION") }
        })),
        "ping" => Ok(json!({})),
        "tools/list" => Ok(json!({ "tools": tools() })),
        "tools/call" => call_tool(app, account, &params),
        other => Err((-32601, format!("method not found: {other}"))),
    };

    Some(match result {
        Ok(value) => json!({ "jsonrpc": "2.0", "id": id, "result": value }),
        Err((code, message)) => json!({
            "jsonrpc": "2.0",
            "id": id,
            "error": { "code": code, "message": message }
        }),
    })
}

fn account_from(app: &App, headers: &HeaderMap) -> Option<String> {
    let value = headers.get(header::AUTHORIZATION)?.to_str().ok()?;
    let key = value.strip_prefix("Bearer ").or_else(|| value.strip_prefix("bearer "))?;
    let store = app.store.lock().ok()?;
    store.account_for_key(key.trim()).ok().flatten()
}

fn rpc_error(id: Value, code: i64, message: &str) -> Response {
    Json(json!({
        "jsonrpc": "2.0",
        "id": id,
        "error": { "code": code, "message": message }
    }))
    .into_response()
}

fn tool(name: &str, description: &str, schema: Value) -> Value {
    json!({ "name": name, "description": description, "inputSchema": schema })
}

fn tools() -> Value {
    json!([
        tool(
            "memory_write",
            "Create or update a note. The journal keeps every version.",
            json!({
                "type": "object",
                "properties": {
                    "space": { "type": "string", "description": "Memory space, e.g. inbox" },
                    "note_id": { "type": "string", "description": "Existing note to update; omit to create" },
                    "title": { "type": "string" },
                    "body": { "type": "string" },
                    "tags": { "type": "array", "items": { "type": "string" } },
                    "links": { "type": "array", "items": { "type": "string" } },
                    "source": { "type": "string" }
                },
                "required": ["space", "title"]
            }),
        ),
        tool(
            "memory_read",
            "Read one note by id.",
            json!({
                "type": "object",
                "properties": {
                    "space": { "type": "string" },
                    "note_id": { "type": "string" }
                },
                "required": ["space", "note_id"]
            }),
        ),
        tool(
            "memory_search",
            "Search active notes of this account by words.",
            json!({
                "type": "object",
                "properties": {
                    "query": { "type": "string" },
                    "space": { "type": "string" },
                    "limit": { "type": "integer", "minimum": 1, "maximum": 100 }
                },
                "required": ["query"]
            }),
        ),
        tool(
            "stats",
            "Counts by type and sizes for this account, optionally for one space.",
            json!({ "type": "object", "properties": { "space": { "type": "string" } } }),
        ),
        tool(
            "whoami",
            "Return the account this key belongs to, and the server version.",
            json!({ "type": "object", "properties": {} }),
        ),
        tool(
            "spaces_list",
            "List the memory spaces of this account.",
            json!({ "type": "object", "properties": {} }),
        ),
        tool(
            "memory_retract",
            "Retract a note: it stays in the journal and history, never deleted.",
            json!({
                "type": "object",
                "properties": {
                    "space": { "type": "string" },
                    "note_id": { "type": "string" }
                },
                "required": ["space", "note_id"]
            }),
        ),
    ])
}

fn text(value: Value, is_error: bool) -> Value {
    json!({
        "content": [{ "type": "text", "text": value.to_string() }],
        "isError": is_error
    })
}

fn call_tool(app: &App, account: &str, params: &Value) -> Result<Value, (i64, String)> {
    let name = params.get("name").and_then(Value::as_str).unwrap_or("");
    let args = params.get("arguments").cloned().unwrap_or(json!({}));

    match name {
        "memory_write" => memory_write(app, account, &args),
        "memory_read" => memory_read(app, account, &args),
        "memory_search" => memory_search(app, account, &args),
        "stats" => {
            let space = args.get("space").and_then(Value::as_str);
            let store = match app.store.lock() {
                Ok(store) => store,
                Err(_) => return Ok(text(json!({ "error": "store busy" }), true)),
            };
            match store.state() {
                Ok(state) => Ok(text(
                    json!(crate::stats::compute(&state, account, space)),
                    false,
                )),
                Err(error) => Ok(text(json!({ "error": error.to_string() }), true)),
            }
        }
        "whoami" => Ok(text(
            json!({ "account": account, "version": env!("CARGO_PKG_VERSION") }),
            false,
        )),
        "spaces_list" => spaces_list(app, account),
        "memory_retract" => memory_retract(app, account, &args),
        other => Ok(text(json!({ "error": format!("unknown tool: {other}") }), true)),
    }
}

fn strings(args: &Value, field: &str) -> Vec<String> {
    args.get(field)
        .and_then(Value::as_array)
        .map(|items| {
            items
                .iter()
                .filter_map(Value::as_str)
                .map(str::to_string)
                .collect()
        })
        .unwrap_or_default()
}

fn memory_write(app: &App, account: &str, args: &Value) -> Result<Value, (i64, String)> {
    let space = args
        .get("space")
        .and_then(Value::as_str)
        .filter(|s| !s.trim().is_empty())
        .ok_or((-32602, "space is required".to_string()))?
        .to_string();
    let title = args
        .get("title")
        .and_then(Value::as_str)
        .ok_or((-32602, "title is required".to_string()))?
        .to_string();
    let requested_id = args
        .get("note_id")
        .and_then(Value::as_str)
        .map(str::to_string);

    let mut store = app.store.lock().map_err(|_| (-32603, "store busy".into()))?;
    let state = store.state().map_err(|e| (-32603, e.to_string()))?;
    let note_id = requested_id
        .clone()
        .unwrap_or_else(|| uuid::Uuid::new_v4().to_string());
    let existing = state.note(account, &space, &note_id).is_some();
    let kind = if existing {
        EventKind::NoteUpdated
    } else {
        EventKind::NoteCreated
    };
    let payload = NotePayload {
        note_id: Some(note_id.clone()),
        title,
        body: args
            .get("body")
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_string(),
        tags: strings(args, "tags"),
        links: strings(args, "links"),
        source: args
            .get("source")
            .and_then(Value::as_str)
            .map(str::to_string),
        pinned: args.get("pinned").and_then(Value::as_bool).unwrap_or(false),
        replaces: args
            .get("replaces")
            .and_then(Value::as_str)
            .map(str::to_string),
    };
    let payload = serde_json::to_value(payload).map_err(|e| (-32603, e.to_string()))?;
    let event = store
        .append(account, &space, kind, "mcp", payload)
        .map_err(|e| (-32603, e.to_string()))?;
    let state = store.state().map_err(|e| (-32603, e.to_string()))?;
    let note = state
        .note(account, &space, &note_id)
        .ok_or((-32603, "note missing after write".to_string()))?;
    Ok(text(
        json!({
            "note": note,
            "event": { "seq": event.seq, "id": event.id, "kind": event.kind },
        }),
        false,
    ))
}

fn memory_read(app: &App, account: &str, args: &Value) -> Result<Value, (i64, String)> {
    let space = args
        .get("space")
        .and_then(Value::as_str)
        .ok_or((-32602, "space is required".to_string()))?;
    let note_id = args
        .get("note_id")
        .and_then(Value::as_str)
        .ok_or((-32602, "note_id is required".to_string()))?;
    let store = app.store.lock().map_err(|_| (-32603, "store busy".into()))?;
    let state = store.state().map_err(|e| (-32603, e.to_string()))?;
    match state.note(account, space, note_id) {
        Some(note) => Ok(text(json!(note), false)),
        None => Ok(text(json!({ "error": "not found" }), true)),
    }
}

fn memory_search(app: &App, account: &str, args: &Value) -> Result<Value, (i64, String)> {
    let query = args
        .get("query")
        .and_then(Value::as_str)
        .unwrap_or("")
        .to_lowercase();
    let space_filter = args.get("space").and_then(Value::as_str);
    let limit = args
        .get("limit")
        .and_then(Value::as_u64)
        .unwrap_or(20)
        .clamp(1, 100) as usize;

    let store = app.store.lock().map_err(|_| (-32603, "store busy".into()))?;
    let state = store.state().map_err(|e| (-32603, e.to_string()))?;
    let words: Vec<&str> = query.split_whitespace().collect();

    let mut hits: Vec<Value> = state
        .notes
        .values()
        .filter(|note| note.account == account)
        .filter(|note| note.status != NoteStatus::Retracted)
        .filter(|note| space_filter.is_none_or(|space| note.space == space))
        .filter(|note| {
            let haystack = format!(
                "{} {} {} {}",
                note.title,
                note.body,
                note.tags.join(" "),
                note.space
            )
            .to_lowercase();
            words.iter().all(|word| haystack.contains(word))
        })
        .map(|note| {
            json!({
                "id": note.id,
                "space": note.space,
                "title": note.title,
                "status": note.status,
                "tags": note.tags,
                "updated_at": note.updated_at,
                "snippet": note.body.chars().take(240).collect::<String>(),
            })
        })
        .take(limit)
        .collect();

    hits.sort_by(|a, b| b["updated_at"].as_i64().cmp(&a["updated_at"].as_i64()));
    Ok(text(json!({ "hits": hits, "count": hits.len() }), false))
}

fn spaces_list(app: &App, account: &str) -> Result<Value, (i64, String)> {
    let store = app.store.lock().map_err(|_| (-32603, "store busy".into()))?;
    let state = store.state().map_err(|e| (-32603, e.to_string()))?;
    let mut spaces = Vec::new();
    for key in state.spaces.keys().filter(|(owner, _)| owner == account) {
        spaces.push(json!({
            "account": key.0,
            "space": key.1,
            "notes": state.note_count(account, &key.1),
        }));
    }
    Ok(text(json!({ "spaces": spaces }), false))
}

fn memory_retract(app: &App, account: &str, args: &Value) -> Result<Value, (i64, String)> {
    let space = args
        .get("space")
        .and_then(Value::as_str)
        .ok_or((-32602, "space is required".to_string()))?;
    let note_id = args
        .get("note_id")
        .and_then(Value::as_str)
        .ok_or((-32602, "note_id is required".to_string()))?;
    let mut store = app.store.lock().map_err(|_| (-32603, "store busy".into()))?;
    let payload = serde_json::to_value(NotePayload {
        note_id: Some(note_id.to_string()),
        ..Default::default()
    })
    .map_err(|e| (-32603, e.to_string()))?;
    let event = store
        .append(account, space, EventKind::NoteRetracted, "mcp", payload)
        .map_err(|e| (-32603, e.to_string()))?;
    Ok(text(
        json!({ "retracted": note_id, "event": event.seq }),
        false,
    ))
}
