// SPDX-License-Identifier: AGPL-3.0-only
//! One registry of the commands exposed both by the CLI and by the MCP tools.
//!
//! The registry is the single source of truth: the MCP tool list is generated
//! from it and a test fails when the CLI surface and the registry diverge.

use serde_json::{json, Map, Value};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ParamKind {
    Text,
    Space,
    NoteId,
    Integer,
    Boolean,
    /// Integer from 1 to the given maximum.
    Limit(u16),
    /// Array of 1 to 500 `{kind, id, data}` health records.
    Records,
}

impl ParamKind {
    pub fn json_type(self) -> &'static str {
        match self {
            ParamKind::Text | ParamKind::Space | ParamKind::NoteId => "string",
            ParamKind::Integer | ParamKind::Limit(_) => "integer",
            ParamKind::Boolean => "boolean",
            ParamKind::Records => "array",
        }
    }
}

#[derive(Clone, Copy, Debug)]
pub struct ParamSpec {
    pub name: &'static str,
    pub kind: ParamKind,
    pub required: bool,
    pub summary: &'static str,
}

#[derive(Clone, Copy, Debug)]
pub struct CommandSpec {
    /// Name exposed identically by the CLI and by MCP.
    pub name: &'static str,
    /// Extra CLI spellings kept for convenience; never exposed over MCP.
    pub aliases: &'static [&'static str],
    pub summary: &'static str,
    pub params: &'static [ParamSpec],
    /// Admin tools are listed and accepted only for an admin key.
    pub admin_only: bool,
}

const fn param(
    name: &'static str,
    kind: ParamKind,
    required: bool,
    summary: &'static str,
) -> ParamSpec {
    ParamSpec {
        name,
        kind,
        required,
        summary,
    }
}

/// Tools whose schema is strict (no unknown field) and carries no per-field text.
pub const STRICT_TOOLS: &[&str] = &["anomalies", "health_ingest", "health_ingest_notes"];

const HEALTH_INGEST_SUMMARY: &str = "Store raw health records in the bases \"Sant\u{e9} quotidienne\" (one row per source and \
date), \"Sant\u{e9} quotidienne (priorit\u{e9})\" (one row per date, apple-sante before \
kalios) and \"Activit\u{e9}s\", created when missing. records holds 1 to 500 of \
{kind, id, data}; kinds: vitals_day, sleep_night, body, workout. Replays are \
idempotent; a changed record supersedes its row. Unknown keys go to the extra column. \
A decimal in a whole-number field (steps) is rounded to the nearest integer and \
counted in rounded; text, a negative or a non-finite number is an error. Returns \
{created, updated, unchanged, view, records_ok, duplicates, identical, overwritten, \
overwrites, rounded, repaired, errors_total, errors_by_kind, errors, unknown_keys, \
unknown_types}. duplicates counts records whose kind and row key (date, or workout \
id) are already stored for the source or earlier in the batch; identical are the \
duplicates changing no value, overwritten the records replacing a different value \
(the last record wins); overwrites samples 50 of them as {type, key, field, old, \
new, note|index}. errors_by_kind is {reason: count} over all \
errors; errors lists at most 50 of them. unknown_keys is [{key, count}] and \
unknown_types [{type, count}], most frequent first, at most 50.";

const HEALTH_INGEST_NOTES_SUMMARY: &str = "Read the notes of a space shaped \"[Kalios] <kind> <id>: <json>\" and ingest them like \
health_ingest. dry_run (default true) writes nothing and creates no base. Returns \
{dry_run, notes, ingest}: notes holds notes_scanned, ignored, by_kind and the summary \
of health_ingest (records_ok, duplicates, identical, overwritten, overwrites, rounded, \
repaired, errors_total, errors_by_kind, errors with the note id (at most 50), unknown_keys, unknown_types), \
the same for a dry run and a write, over parse and validation errors alike; ingest \
({created, updated, unchanged, view}) only when written. A note whose JSON object is \
followed by stray characters (no letter, digit, brace, bracket or quote) is accepted \
and counted in repaired; truncated or otherwise invalid JSON stays an error. Notes \
are never changed or retired. Rows are written by slices of 500 at most, not in one \
transaction: an error in the middle leaves the earlier slices written; replays are \
idempotent.";

pub const COMMANDS: &[CommandSpec] = &[
    CommandSpec {
        name: "aide",
        aliases: &[],
        summary: "Aide de l'instance : version, stockage, état et guides. Disponible sans mémoire déverrouillée.",
        params: &[],
        admin_only: false,
    },
    CommandSpec {
        name: "status",
        aliases: &[],
        summary: "État de l'instance : version, stockage, verrouillage, dernière sauvegarde, machines.",
        params: &[],
        admin_only: true,
    },
    CommandSpec {
        name: "whoami",
        aliases: &[],
        summary: "Compte, portée de la clé et espaces autorisés.",
        params: &[],
        admin_only: false,
    },
    CommandSpec {
        name: "base_add",
        aliases: &[],
        summary: "Ajoute une ligne à une table typée ; la même ligne deux fois ne change rien.",
        params: &[
            param("space", ParamKind::Space, true, "Espace de la table."),
            param("base_id", ParamKind::Text, true, "Identifiant de la table."),
        ],
        admin_only: false,
    },
    CommandSpec {
        name: "base_update",
        aliases: &[],
        summary: "Remplace la ligne à un index donné dans une table typée.",
        params: &[
            param("space", ParamKind::Space, true, "Espace de la table."),
            param("base_id", ParamKind::Text, true, "Identifiant de la table."),
            param("index", ParamKind::Integer, true, "Index de la ligne à remplacer."),
        ],
        admin_only: false,
    },
    CommandSpec {
        name: "anomalies",
        aliases: &[],
        summary: "List account anomalies",
        params: &[
            param("since", ParamKind::Integer, false, ""),
            param("limit", ParamKind::Limit(200), false, ""),
        ],
        admin_only: false,
    },
    CommandSpec {
        name: "health_ingest",
        aliases: &[],
        summary: HEALTH_INGEST_SUMMARY,
        params: &[
            param("space", ParamKind::Space, true, ""),
            param("source", ParamKind::Text, true, ""),
            param("records", ParamKind::Records, true, ""),
        ],
        admin_only: false,
    },
    CommandSpec {
        name: "health_ingest_notes",
        aliases: &[],
        summary: HEALTH_INGEST_NOTES_SUMMARY,
        params: &[
            param("from_space", ParamKind::Space, true, ""),
            param("source", ParamKind::Text, true, ""),
            param("dry_run", ParamKind::Boolean, false, ""),
        ],
        admin_only: false,
    },
    CommandSpec {
        name: "stats",
        aliases: &[],
        summary: "Nombre de notes par type et tailles, pour le compte ou pour un espace.",
        params: &[param("space", ParamKind::Space, false, "Espace à mesurer ; tous par défaut.")],
        admin_only: false,
    },
    CommandSpec {
        name: "spaces_list",
        aliases: &["spaces"],
        summary: "Liste les espaces mémoire du compte.",
        params: &[],
        admin_only: false,
    },
    CommandSpec {
        name: "memory_search",
        aliases: &["recall"],
        summary: "Cherche des mots dans les notes actives du compte.",
        params: &[
            param("query", ParamKind::Text, true, "Mots à chercher."),
            param("space", ParamKind::Space, false, "Restreindre à un espace."),
            param("limit", ParamKind::Integer, false, "Nombre maximum de résultats (1 à 100)."),
        ],
        admin_only: false,
    },
    CommandSpec {
        name: "memory_read",
        aliases: &["read"],
        summary: "Lit une note par son identifiant.",
        params: &[
            param("space", ParamKind::Space, true, "Espace de la note."),
            param("note_id", ParamKind::NoteId, true, "Identifiant de la note."),
        ],
        admin_only: false,
    },
    CommandSpec {
        name: "memory_write",
        aliases: &["remember"],
        summary: "Crée ou met à jour une note ; le journal garde chaque version.",
        params: &[
            param("space", ParamKind::Space, true, "Espace de la note."),
            param("title", ParamKind::Text, true, "Titre de la note."),
            param("body", ParamKind::Text, false, "Corps de la note."),
            param("note_id", ParamKind::NoteId, false, "Note existante à mettre à jour."),
            param("tags", ParamKind::Text, false, "Étiquettes de la note."),
            param("links", ParamKind::Text, false, "Identifiants de notes liées."),
            param("source", ParamKind::Text, false, "Origine de la note."),
            param("pinned", ParamKind::Boolean, false, "Épingler la note."),
            param("replaces", ParamKind::NoteId, false, "Note remplacée par celle-ci."),
            param("allow_personal", ParamKind::Boolean, false, "Écriture malgré la garde des données personnelles (clé admin)."),
        ],
        admin_only: false,
    },
    CommandSpec {
        name: "memory_retract",
        aliases: &[],
        summary: "Retire une note : elle reste dans le journal et l'historique.",
        params: &[
            param("space", ParamKind::Space, true, "Espace de la note."),
            param("note_id", ParamKind::NoteId, true, "Identifiant de la note."),
        ],
        admin_only: false,
    },
    CommandSpec {
        name: "todo",
        aliases: &[],
        summary: "Affiche le todo épinglé d'un espace.",
        params: &[param("space", ParamKind::Space, true, "Espace à consulter.")],
        admin_only: false,
    },
    CommandSpec {
        name: "keys_list",
        aliases: &[],
        summary: "Liste les clés du compte : nom, portée, dates et état, jamais de secret.",
        params: &[],
        admin_only: true,
    },
    CommandSpec {
        name: "storage_list",
        aliases: &[],
        summary: "Stockage de l'instance : type, tailles et espace libre.",
        params: &[],
        admin_only: true,
    },
    CommandSpec {
        name: "import_status",
        aliases: &[],
        summary: "État du dernier import : progression, notes reprises, erreurs.",
        params: &[],
        admin_only: true,
    },
    CommandSpec {
        name: "janitor_status",
        aliases: &[],
        summary: "Dernier passage du janitor et travaux en attente.",
        params: &[],
        admin_only: true,
    },
    CommandSpec {
        name: "janitor_run",
        aliases: &[],
        summary: "Lance le janitor ; sans application, montre seulement ce qu'il ferait.",
        params: &[param(
            "apply",
            ParamKind::Boolean,
            false,
            "Appliquer les retraits ; false pour une simulation.",
        )],
        admin_only: true,
    },
    CommandSpec {
        name: "janitor_review",
        aliases: &[],
        summary: "Liste les notes que le janitor propose de retirer, avec la raison.",
        params: &[],
        admin_only: true,
    },
];

pub fn find(name: &str) -> Option<&'static CommandSpec> {
    COMMANDS.iter().find(|spec| spec.name == name)
}

pub fn names() -> Vec<&'static str> {
    COMMANDS.iter().map(|spec| spec.name).collect()
}

/// JSON schema of one tool, generated from the registry.
pub fn tool_json(spec: &CommandSpec) -> Value {
    let mut properties = Map::new();
    let mut required = Vec::new();
    let strict = STRICT_TOOLS.contains(&spec.name);
    for param in spec.params {
        let mut schema = Map::new();
        schema.insert("type".into(), json!(param.kind.json_type()));
        if !param.summary.is_empty() {
            schema.insert("description".into(), json!(param.summary));
        }
        match param.kind {
            ParamKind::Limit(maximum) => {
                schema.insert("minimum".into(), json!(1));
                schema.insert("maximum".into(), json!(maximum));
            }
            ParamKind::Records => {
                schema.insert("minItems".into(), json!(1));
                schema.insert("maxItems".into(), json!(500));
                schema.insert(
                    "items".into(),
                    json!({
                        "type": "object",
                        "properties": {
                            "kind": { "type": "string" },
                            "id": { "type": "string" },
                            "data": { "type": "object" }
                        },
                        "required": ["kind", "id", "data"],
                        "additionalProperties": false
                    }),
                );
            }
            _ => {}
        }
        if param.name == "tags" || param.name == "links" {
            schema.insert("items".into(), json!({ "type": "string" }));
            schema.insert("type".into(), json!("array"));
        }
        properties.insert(param.name.to_string(), Value::Object(schema));
        if param.required {
            required.push(json!(param.name));
        }
    }
    let mut input = json!({
        "type": "object",
        "properties": properties,
        "required": required
    });
    if strict {
        input["additionalProperties"] = json!(false);
    }
    json!({
        "name": spec.name,
        "description": spec.summary,
        "inputSchema": input,
        "annotations": { "admin_only": spec.admin_only }
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::BTreeSet;

    #[test]
    fn names_are_unique() {
        let mut seen = BTreeSet::new();
        for spec in COMMANDS {
            assert!(seen.insert(spec.name), "duplicate command {}", spec.name);
            assert!(!spec.summary.trim().is_empty());
        }
    }

    #[test]
    fn alias_never_shadows_a_canonical_name() {
        for spec in COMMANDS {
            for alias in spec.aliases {
                assert_ne!(alias, &spec.name);
                assert!(find(alias).is_none(), "alias {alias} is a canonical name");
            }
        }
    }

    #[test]
    fn every_tool_schema_lists_its_required_params() {
        for spec in COMMANDS {
            let tool = tool_json(spec);
            let required = tool["inputSchema"]["required"].as_array().unwrap();
            for param in spec.params.iter().filter(|param| param.required) {
                assert!(required.iter().any(|item| item == param.name));
            }
        }
    }
}

#[cfg(test)]
mod registry_tests {
    #[test]
    fn base_tools_are_registered() {
        assert!(super::find("base_add").is_some());
        assert!(super::find("base_update").is_some());
    }
}
