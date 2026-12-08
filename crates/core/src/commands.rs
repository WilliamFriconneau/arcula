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
}

impl ParamKind {
    pub fn json_type(self) -> &'static str {
        match self {
            ParamKind::Text | ParamKind::Space | ParamKind::NoteId => "string",
            ParamKind::Integer => "integer",
            ParamKind::Boolean => "boolean",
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
    for param in spec.params {
        let mut schema = Map::new();
        schema.insert("type".into(), json!(param.kind.json_type()));
        schema.insert("description".into(), json!(param.summary));
        if param.name == "tags" || param.name == "links" {
            schema.insert("items".into(), json!({ "type": "string" }));
            schema.insert("type".into(), json!("array"));
        }
        properties.insert(param.name.to_string(), Value::Object(schema));
        if param.required {
            required.push(json!(param.name));
        }
    }
    json!({
        "name": spec.name,
        "description": spec.summary,
        "inputSchema": {
            "type": "object",
            "properties": properties,
            "required": required
        },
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
