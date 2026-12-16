//! Short form of the answers sent to an assistant.
//!
//! Everything an assistant receives is paid for in tokens, again at every turn of the
//! conversation. This module drops what carries no information (empty fields, default
//! values) and what the caller has just sent (the text of a note it wrote). It runs on
//! MCP answers only: pages and embedded applications read the full form. An error is
//! never touched.

use serde_json::{json, Value};

/// Text of a note echoed by a write: enough to recognise it, the caller has the rest.
const ECHO_CHARS: usize = 200;

const NOTE_READS: &[&str] = &["recall", "list", "read", "start", "history", "review"];
const NOTE_WRITES: &[&str] = &[
    "remember", "remember_many", "supersede", "pin", "tags_set", "confirm", "retire", "restore",
];

/// Rewrites the answer of tool `name` in place.
pub(crate) fn response(name: &str, args: &Value, result: &mut Value) {
    if result["isError"] == json!(true) {
        return;
    }
    let reads = NOTE_READS.contains(&name);
    let writes = NOTE_WRITES.contains(&name);
    let full = args.get("full").and_then(Value::as_bool).unwrap_or(false);
    if !reads && !writes && !matches!(name, "base_list" | "base_rows" | "base_add" | "base_update" | "file_list") {
        return;
    }
    let Some(mut value) = result["content"][0]["text"].as_str().and_then(|text| serde_json::from_str::<Value>(text).ok())
    else {
        return;
    };
    match name {
        "base_list" => {
            if !full {
                each(&mut value, short_columns);
            }
        }
        "base_rows" => {
            if let Some(items) = value.get_mut("items") {
                each(items, short_row);
            }
        }
        "file_list" => {
            if let Some(items) = value.get_mut("items").filter(|_| !full) {
                each(items, short_file);
            }
        }
        "base_add" => each(&mut value, short_added),
        "base_update" => value = pick(&value, &["id", "at", "replaces"]),
        _ => {
            if writes {
                if let Some(conflict) = value.get("conflict").cloned() {
                    // The version to merge with: kept whole.
                    short_echo(&mut value);
                    value["conflict"] = conflict;
                } else {
                    short_echo(&mut value);
                }
            }
            clean_notes(&mut value, matches!(name, "recall" | "list"));
        }
    }
    result["content"][0]["text"] = json!(value.to_string());
}

fn each(value: &mut Value, change: impl Fn(&mut Value)) {
    for item in value.as_array_mut().into_iter().flatten() {
        change(item);
    }
}

fn pick(value: &Value, keys: &[&str]) -> Value {
    Value::Object(
        keys.iter()
            .filter_map(|key| value.get(*key).filter(|v| !v.is_null()).map(|v| ((*key).to_owned(), v.clone())))
            .collect(),
    )
}

/// Drops the empty fields of every note of the answer. `defaults` also drops the values a
/// filtered list repeats on each line (not pinned, active).
fn clean_notes(value: &mut Value, defaults: bool) {
    match value {
        Value::Array(items) => items.iter_mut().for_each(|item| clean_notes(item, defaults)),
        Value::Object(map) => {
            if map.contains_key("id") && map.contains_key("space") {
                map.retain(|key, value| match key.as_str() {
                    "author" | "origin" | "reason" | "replaces" | "source" => !value.is_null(),
                    "truncated" => value != &json!(false),
                    "pinned" => !defaults || value != &json!(false),
                    "status" => !defaults || value != &json!("active"),
                    _ => true,
                });
            }
            map.values_mut().for_each(|value| clean_notes(value, defaults));
        }
        _ => {}
    }
}

/// Shortens the text of the notes a write gives back (key `fact`, at any depth).
fn short_echo(value: &mut Value) {
    match value {
        Value::Array(items) => items.iter_mut().for_each(short_echo),
        Value::Object(map) => {
            if let Some(fact) = map.get_mut("fact").and_then(Value::as_object_mut) {
                let cut = fact
                    .get("text")
                    .and_then(Value::as_str)
                    .and_then(|text| text.char_indices().nth(ECHO_CHARS).map(|(end, _)| text[..end].to_owned()));
                if let Some(head) = cut {
                    fact.remove("text");
                    fact.insert("excerpt".into(), json!(head));
                    fact.insert("truncated".into(), json!(true));
                }
            }
            map.values_mut().for_each(short_echo);
        }
        _ => {}
    }
}

/// `{name, kind, required}` becomes `name:kind`, with `*` when required and no kind for text.
fn short_columns(base: &mut Value) {
    for column in base.get_mut("columns").and_then(Value::as_array_mut).into_iter().flatten() {
        let Some(name) = column["name"].as_str() else { continue };
        let kind = match column["kind"].as_str() {
            None | Some("text") => String::new(),
            Some(kind) => format!(":{kind}"),
        };
        let required = if column["required"] == json!(true) { "*" } else { "" };
        *column = json!(format!("{name}{kind}{required}"));
    }
}

/// The base is the one just asked for; `values` is never touched.
fn short_row(row: &mut Value) {
    let Some(map) = row.as_object_mut() else { return };
    let at = map.get("at").cloned();
    map.retain(|key, value| match key.as_str() {
        "base" => false,
        "source" => value != &json!("mcp"),
        "status" => value != &json!("active"),
        "created_at" => Some(&*value) != at.as_ref(),
        "values" => true,
        _ => !value.is_null(),
    });
}

/// The checksum serves to verify one file: file_get gives it, or `full` here.
fn short_file(file: &mut Value) {
    let Some(map) = file.as_object_mut() else { return };
    map.retain(|key, value| match key.as_str() {
        "sha256" => false,
        "status" => value != &json!("active"),
        _ => !value.is_null(),
    });
}

/// A created row holds what the caller sent: its id is enough. A replayed row is shown
/// whole, since it may differ from what was sent.
fn short_added(item: &mut Value) {
    if item["outcome"] == json!("created") {
        item["row"] = pick(&item["row"], &["id", "at"]);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn run(name: &str, args: Value, value: Value) -> Value {
        let mut result = json!({ "content": [{ "type": "text", "text": value.to_string() }], "isError": false });
        response(name, &args, &mut result);
        serde_json::from_str(result["content"][0]["text"].as_str().unwrap()).unwrap()
    }

    fn note(text: &str) -> Value {
        json!({ "id": "a", "space": "home", "text": text, "author": null, "origin": null, "reason": null,
            "replaces": null, "source": null, "pinned": false, "status": "active", "version": 1 })
    }

    #[test]
    fn empty_fields_go_and_facts_stay() {
        let out = run("recall", json!({}), json!([{ "fact": note("bonjour"), "snippet": "bonjour" }]));
        assert_eq!(out, json!([{ "fact": { "id": "a", "space": "home", "text": "bonjour", "version": 1 }, "snippet": "bonjour" }]));
        let out = run("read", json!({}), note("bonjour"));
        assert_eq!((&out["pinned"], &out["status"]), (&json!(false), &json!("active")));
    }

    #[test]
    fn a_paged_answer_keeps_its_end_marker() {
        let out = run("list", json!({}), json!({ "items": [note("x")], "next_cursor": null }));
        assert!(out.as_object().unwrap().contains_key("next_cursor"));
    }

    #[test]
    fn a_write_echoes_the_start_of_a_long_text_only() {
        let long = "é".repeat(500);
        let out = run("supersede", json!({}), json!({ "fact": note(&long), "outcome": "superseded" }));
        assert_eq!(out["fact"]["excerpt"].as_str().unwrap().chars().count(), ECHO_CHARS);
        assert_eq!((&out["fact"]["truncated"], out["fact"].get("text")), (&json!(true), None));
        let out = run("pin", json!({}), json!({ "fact": note("court"), "outcome": "ok" }));
        assert_eq!(out["fact"]["text"], "court");
    }

    #[test]
    fn the_version_to_merge_with_is_whole() {
        let long = "x".repeat(900);
        let out = run("supersede", json!({}), json!({ "outcome": "conflict", "conflict": { "current": note(&long) } }));
        assert_eq!(out["conflict"]["current"]["text"], long);
    }

    #[test]
    fn rows_keep_every_value_even_empty() {
        let row = json!({ "id": "r", "base": "b", "values": { "Note": null, "base": "x" }, "at": 5, "author": "k",
            "source": "mcp", "origin": null, "created_at": 5, "replaces": null, "status": "active", "reason": null });
        let out = run("base_rows", json!({}), json!({ "items": [row], "next_cursor": null }));
        assert_eq!(out["items"][0], json!({ "id": "r", "values": { "Note": null, "base": "x" }, "at": 5, "author": "k" }));
    }

    #[test]
    fn a_replayed_row_is_whole_and_a_created_one_is_short() {
        let row = json!({ "id": "r", "at": 5, "values": { "Nom": "a" } });
        let out = run("base_add", json!({}), json!([{ "row": row, "outcome": "created" }, { "row": row, "outcome": "replayed" }]));
        assert_eq!(out, json!([{ "row": { "id": "r", "at": 5 }, "outcome": "created" }, { "row": row, "outcome": "replayed" }]));
    }

    #[test]
    fn columns_are_short_unless_full() {
        let bases = json!([{ "id": "b", "columns": [{ "name": "Nom", "kind": "text", "required": true }, { "name": "Prix", "kind": "number", "required": false }] }]);
        assert_eq!(run("base_list", json!({}), bases.clone())[0]["columns"], json!(["Nom*", "Prix:number"]));
        assert_eq!(run("base_list", json!({ "full": true }), bases.clone()), bases);
    }

    #[test]
    fn a_file_line_is_short_unless_full() {
        let files = json!({ "items": [{ "id": "f", "name": "a.pdf", "size": 3, "note": null, "sha256": "00", "status": "active" }], "next_cursor": null });
        assert_eq!(run("file_list", json!({}), files.clone())["items"][0], json!({ "id": "f", "name": "a.pdf", "size": 3 }));
        assert_eq!(run("file_list", json!({ "full": true }), files.clone()), files);
    }

    #[test]
    fn an_error_is_untouched() {
        let mut result = json!({ "content": [{ "type": "text", "text": "{\"error\":{\"detail\":null}}" }], "isError": true });
        let before = result.clone();
        response("recall", &json!({}), &mut result);
        assert_eq!(result, before);
    }
}
