// SPDX-License-Identifier: AGPL-3.0-only
//! Stable error codes and the guides shown by the `aide` tool and `/aide`.
//!
//! Every MCP error carries a stable code, a self-contained French message and
//! numbered steps. The text always points to `/aide` on the instance.

use serde_json::{json, Value};

pub struct ErrorSpec {
    pub code: &'static str,
    pub message: &'static str,
    pub guide: &'static [&'static str],
}

pub const ERROR_SPECS: &[ErrorSpec] = &[
    ErrorSpec {
        code: "admin_scope_required",
        message: "Outil réservé aux clés d'administration. Voir /aide sur l'instance.",
        guide: &[
            "Ouvrez /account sur votre instance Arcula.",
            "Créez une clé avec la portée « Administration ».",
            "Reconnectez l'assistant avec cette clé : arcula login <adresse> --key <clé>.",
        ],
    },
    ErrorSpec {
        code: "space_not_allowed",
        message: "Cet espace n'est pas autorisé pour cette clé. Voir /aide sur l'instance.",
        guide: &[
            "Ouvrez /account et vérifiez les espaces associés à la clé.",
            "Créez une clé avec tous les espaces, ou changez d'espace.",
            "Reconnectez l'assistant avec la nouvelle clé.",
        ],
    },
    ErrorSpec {
        code: "invalid_argument",
        message: "Argument manquant ou invalide. Voir /aide sur l'instance.",
        guide: &[
            "Vérifiez les paramètres de l'outil avec tools/list.",
            "Corrigez l'appel puis relancez-le.",
        ],
    },
    ErrorSpec {
        code: "note_not_found",
        message: "Note introuvable dans cet espace. Voir /aide sur l'instance.",
        guide: &[
            "Vérifiez l'identifiant de la note et son espace.",
            "Cherchez la note avec memory_search.",
        ],
    },
    ErrorSpec {
        code: "store_unavailable",
        message: "La mémoire est indisponible pour le moment. Voir /aide sur l'instance.",
        guide: &[
            "Réessayez dans quelques instants.",
            "Si le message persiste, ouvrez /aide et suivez le guide de récupération.",
        ],
    },
    ErrorSpec {
        code: "unknown_tool",
        message: "Outil inconnu. Voir /aide sur l'instance.",
        guide: &[
            "Demandez la liste des outils avec tools/list.",
            "Utilisez le nom exact exposé par cette instance.",
        ],
    },
    ErrorSpec {
        code: "import_unavailable",
        message: "Aucun import n'est disponible sur cette instance. Voir /aide sur l'instance.",
        guide: &[
            "Ouvrez /import et vérifiez qu'un export est présent.",
            "Lancez l'import depuis la page, puis relisez son état.",
        ],
    },
    ErrorSpec {
        code: "janitor_failed",
        message: "Le janitor n'a pas pu terminer. Voir /aide sur l'instance.",
        guide: &[
            "Relancez janitor_status pour lire l'état courant.",
            "Consultez /aide, guide de récupération, si l'erreur persiste.",
        ],
    },
    ErrorSpec {
        code: "space_not_found",
        message: "Espace introuvable. Voir /aide sur l'instance.",
        guide: &[
            "Vérifiez le nom de l'espace avec l'outil spaces.",
            "Créez l'espace avec space_create s'il n'existe pas.",
        ],
    },
    ErrorSpec {
        code: "space_not_empty",
        message: "L'espace contient encore des notes actives, des bases ou des sous-espaces. Voir /aide sur l'instance.",
        guide: &[
            "Retirez ou déplacez les notes actives (hors todo) de l'espace.",
            "Retirez d'abord les sous-espaces actifs.",
            "Relancez space_retire.",
        ],
    },
    ErrorSpec {
        code: "space_retired",
        message: "L'espace est retiré. Voir /aide sur l'instance.",
        guide: &[
            "Créez l'espace à nouveau avec space_create pour le réactiver.",
        ],
    },
    ErrorSpec {
        code: "personal_data",
        message: "Le texte ressemble à des données personnelles dans un espace qui n'en doit pas contenir. Voir /aide sur l'instance.",
        guide: &[
            "Anonymisez le texte (prénoms, coordonnées, numéros) et réessayez.",
            "Une clé d'administration peut passer allow_personal pour écrire quand même.",
        ],
    },
    ErrorSpec {
        code: "note_not_active",
        message: "La note n'est plus active (retirée ou remplacée). Voir /aide sur l'instance.",
        guide: &[
            "Consultez l'historique de la note avec history.",
            "Restaurer-la avec restore si nécessaire.",
        ],
    },
    ErrorSpec {
        code: "note_not_retired",
        message: "La note n'est pas retirée. Voir /aide sur l'instance.",
        guide: &["Retirez d'abord la note avec retire."],
    },
    ErrorSpec {
        code: "not_a_state_note",
        message: "Cette note n'est pas une note d'état (tag etat). Voir /aide sur l'instance.",
        guide: &["Vérifiez les étiquettes de la note avec read."],
    },
    ErrorSpec {
        code: "alias_not_found",
        message: "Alias introuvable. Voir /aide sur l'instance.",
        guide: &["Créez l'alias avec alias_set."],
    },
    ErrorSpec {
        code: "invalid_parent",
        message: "Parent d'espace invalide. Voir /aide sur l'instance.",
        guide: &[
            "Vérifiez que le parent existe et ne crée pas de cycle.",
            "Relancez space_move avec un parent valide.",
        ],
    },
    ErrorSpec {
        code: "internal_error",
        message: "Erreur interne du serveur. Voir /aide sur l'instance.",
        guide: &[
            "Réessayez une fois.",
            "Si l'erreur persiste, consultez /aide et les journaux du service.",
        ],
    },
];

pub struct HelpGuide {
    pub id: &'static str,
    pub title: &'static str,
    pub steps: &'static [&'static str],
}

pub const HELP_GUIDES: &[HelpGuide] = &[
    HelpGuide {
        id: "recuperation",
        title: "Récupération d'une instance",
        steps: &[
            "Vérifiez que le service Arcula tourne et répond sur /healthz.",
            "Ouvrez /aide et lisez l'état du stockage.",
            "Si la mémoire est verrouillée, saisissez la phrase de passe depuis le service.",
        ],
    },
    HelpGuide {
        id: "migration",
        title: "Migration vers une autre machine",
        steps: &[
            "Exportez vos espaces depuis l'application.",
            "Installez Arcula sur la nouvelle machine et créez le premier compte.",
            "Importez l'export depuis /import, puis vérifiez les compteurs avec stats.",
        ],
    },
    HelpGuide {
        id: "nouvel-appareil",
        title: "Brancher un nouvel appareil",
        steps: &[
            "Ouvrez /account et créez une clé pour cet appareil.",
            "Choisissez la portée adaptée : mémoire, ou administration pour les outils d'état.",
            "Lancez arcula login <adresse> --key <clé> depuis l'appareil.",
        ],
    },
    HelpGuide {
        id: "mise-a-jour",
        title: "Mise à jour",
        steps: &[
            "Sauvegardez la base avant toute mise à jour.",
            "Remplacez le binaire puis redémarrez le service.",
            "Vérifiez version et état avec l'outil status.",
        ],
    },
    HelpGuide {
        id: "restauration",
        title: "Restauration d'une sauvegarde",
        steps: &[
            "Arrêtez le service Arcula.",
            "Replacez le fichier de sauvegarde à la place de la base courante.",
            "Redémarrez le service et vérifiez le journal avec l'outil status.",
        ],
    },
];

pub fn spec(code: &str) -> Option<&'static ErrorSpec> {
    ERROR_SPECS.iter().find(|spec| spec.code == code)
}

/// Structured error payload returned by every failing MCP tool.
pub fn payload(code: &str, detail: Option<&str>) -> Value {
    match spec(code) {
        Some(spec) => json!({
            "error": {
                "code": spec.code,
                "message": spec.message,
                "detail": detail,
                "guide": spec.guide,
                "help_url": "/aide"
            }
        }),
        None => json!({
            "error": {
                "code": "internal_error",
                "message": "Erreur interne du serveur. Voir /aide sur l'instance.",
                "detail": code,
                "guide": ["Réessayez une fois.", "Si l'erreur persiste, consultez /aide."],
                "help_url": "/aide"
            }
        }),
    }
}

pub fn guides() -> Vec<Value> {
    HELP_GUIDES
        .iter()
        .map(|guide| {
            json!({
                "id": guide.id,
                "title": guide.title,
                "steps": guide.steps,
            })
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::BTreeSet;

    #[test]
    fn every_error_code_has_a_guide_and_points_to_aide() {
        let mut seen = BTreeSet::new();
        for spec in ERROR_SPECS {
            assert!(seen.insert(spec.code), "duplicate error code {}", spec.code);
            assert!(!spec.guide.is_empty(), "{} has an empty guide", spec.code);
            assert!(
                spec.guide.iter().all(|step| !step.trim().is_empty()),
                "{} has an empty step",
                spec.code
            );
            assert!(!spec.message.trim().is_empty());
            assert!(
                spec.message.contains("/aide"),
                "{} does not point to /aide",
                spec.code
            );
        }
        for guide in HELP_GUIDES {
            assert!(!guide.steps.is_empty());
        }
    }
}
