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
            "Ouvrez /account sur votre instance Scribe.",
            "Créez une clé d'administration (case réservée aux administrateurs).",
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
    pub title_en: &'static str,
    pub steps: &'static [&'static str],
    pub steps_en: &'static [&'static str],
}

pub const HELP_GUIDES: &[HelpGuide] = &[
    HelpGuide {
        id: "recuperation",
        title: "Le serveur ne répond plus",
        title_en: "The server is not responding",
        steps: &[
            "Vérifiez que le service Scribe est démarré : l'adresse /healthz de votre instance doit répondre.",
            "Ouvrez la page Aide : elle indique si la mémoire est disponible ou verrouillée.",
            "Si elle est verrouillée (stockage chiffré), saisissez votre phrase de passe sur la page de déverrouillage.",
        ],
        steps_en: &[
            "Check that the Scribe service is running: the /healthz address of your instance must answer.",
            "Open the Help page: it says whether the memory is available or locked.",
            "If it is locked (encrypted storage), enter your passphrase on the unlock page.",
        ],
    },
    HelpGuide {
        id: "migration",
        title: "Changer de machine",
        title_en: "Moving to another machine",
        steps: &[
            "Sur l'ancienne machine, exportez vos espaces depuis l'application.",
            "Installez Scribe sur la nouvelle machine et créez le premier compte.",
            "Dans Administration, page Import, importez l'export, puis comparez le nombre de notes avec l'ancienne machine.",
        ],
        steps_en: &[
            "On the old machine, export your spaces from the application.",
            "Install Scribe on the new machine and create the first account.",
            "In Administration, on the Import page, import the export, then compare the number of notes with the old machine.",
        ],
    },
    HelpGuide {
        id: "nouvel-appareil",
        title: "Brancher un nouvel appareil",
        title_en: "Connecting a new device",
        steps: &[
            "Ouvrez la page Compte et créez une clé pour cet appareil.",
            "Choisissez ce que la clé peut voir (toute la mémoire ou certains espaces) et faire (lire et écrire, ou lecture seule).",
            "Sur l'appareil, lancez : arcula login <adresse> --key <clé>.",
        ],
        steps_en: &[
            "Open the Account page and create a key for this device.",
            "Choose what the key may see (the whole memory or some spaces) and do (read and write, or read only).",
            "On the device, run: arcula login <address> --key <key>.",
        ],
    },
    HelpGuide {
        id: "ecriture-sans-doublon",
        title: "Écrire sans doublons ni étiquettes en double",
        title_en: "Writing without duplicates or duplicated labels",
        steps: &[
            "Une note identique à une note déjà présente dans le même espace n'est pas écrite deux fois : la réponse porte outcome « duplicate » et l'identifiant de la note existante. Ce n'est pas une erreur.",
            "Une note très proche (même titre ou presque les mêmes mots, mêmes étiquettes) est écrite et signalée par outcome « similar » avec les identifiants proches : pour la mettre à jour, utilisez supersede. Le paramètre force à vrai écrit sans ces contrôles.",
            "Un alias d'étiquette du registre du compte est remplacé par l'étiquette canonique (tags_normalized dans la réponse) ; une nouvelle étiquette proche d'une existante est gardée avec un avertissement tag_similar qui propose l'existante. L'outil tags (lecture seule) liste les étiquettes d'un espace avec leur nombre et le registre des alias.",
        ],
        steps_en: &[
            "A note identical to one already in the same space is not written twice: the answer carries outcome \"duplicate\" and the id of the existing note. This is not an error.",
            "A very close note (same title or nearly the same words, same labels) is written and flagged with outcome \"similar\" and the close ids: to update it, use supersede. Setting force to true writes without these checks.",
            "A label alias from the account registry is replaced by the canonical label (tags_normalized in the answer); a new label close to an existing one is kept, with a tag_similar warning that offers the existing one. The tags tool (read only) lists the labels of a space with their counts and the alias registry.",
        ],
    },
    HelpGuide {
        id: "depot-sante",
        title: "Brancher une application de santé",
        title_en: "Connecting a health application",
        steps: &[
            "Créez une clé de portée « health » limitée aux espaces de dépôt (par exemple apple-health-export) : elle ne sait que déposer des relevés vitals_day et symptom.",
            "L'outil health_targets lui dit où elle peut écrire et quel espace est proposé par défaut ; il ne renvoie que des noms.",
            "L'outil health_status lui dit ce qui est déjà reçu : par kind, la première et la dernière date, le nombre de jours et les trous (100 plus récents). La portée health ne lit que des dates et des comptes, jamais une valeur stockée.",
            "Une fois un lot déposé et le calme revenu, le serveur lance seul la vérification de doublons du gardien (propositions uniquement), au plus une fois toutes les 10 minutes par compte, si le gardien est activé.",
        ],
        steps_en: &[
            "Create a key with the health scope, limited to the deposit spaces (for example apple-health-export): it can only deposit vitals_day and symptom entries.",
            "The health_targets tool tells it where it may write and which space is proposed by default; it only returns names.",
            "The health_status tool tells it what has already arrived: per kind, the first and last date, the number of days and the gaps (100 most recent). The health scope only reads dates and counts, never a stored value.",
            "Once a batch is deposited and things have settled, the server runs the janitor duplicate check by itself (proposals only), at most once every 10 minutes per account, when the janitor is on.",
        ],
    },
    HelpGuide {
        id: "page-du-jour",
        title: "Écrire dans la page du jour",
        title_en: "Writing in the daily page",
        steps: &[
            "Ouvrez la page Journal : une page par date, créée à la première saisie dans l'espace privé « journal ». Écrivez librement ; un paragraphe ou une puce devient une note, gardée mot pour mot (seule la puce de début de ligne est retirée).",
            "Un #mot qui est le nom d'un espace ou un alias envoie le bloc dans cet espace ; plusieurs espaces cités : le premier reçoit la note, les autres une copie. Un #mot inconnu est une simple étiquette : le bloc va dans l'espace inbox, rien ne se perd. Les alias (par exemple #sante vers un espace) se règlent sur la page Journal.",
            "Scribe ajoute en fin de bloc un repère ^identifiant. Gardez-le : tant qu'il est là, modifier le bloc remplace sa note, supprimer le bloc la retire, enregistrer sans changement n'écrit rien. Sans le repère, le bloc est vu comme nouveau. La page est la source : une note dérivée retirée ou déplacée à la main est recréée au prochain enregistrement tant que le bloc existe ; retirez le bloc de la page.",
            "Les assistants utilisent daily_append (ajoute du texte à la page, date facultative) et daily_read. Une clé limitée à d'autres espaces ne lit jamais la page du jour : elle voit seulement les notes routées vers ses espaces.",
            "Les dates écrites dans le texte (« hier », « lundi ») ne sont pas interprétées : la note porte la date de la page. Les chiffres (« squat 80 kg ») restent du texte.",
        ],
        steps_en: &[
            "Open the Journal page: one page per date, created on the first entry in the private \"journal\" space. Write freely; a paragraph or a bullet becomes a note, kept word for word (only the bullet at the start of the line is removed).",
            "A #word that is the name of a space or an alias sends the block to that space; when several spaces are named, the first receives the note and the others a copy. An unknown #word is a plain label: the block goes to the inbox space, nothing is lost. Aliases (for example #health pointing to a space) are set on the Journal page.",
            "Scribe adds a ^id marker at the end of the block. Keep it: while it is there, editing the block replaces its note, deleting the block removes it, and saving without changes writes nothing. Without the marker the block is seen as new. The page is the source: a note derived from a block that is removed or moved by hand is recreated on the next save as long as the block exists; remove the block from the page.",
            "Assistants use daily_append (adds text to the page, date optional) and daily_read. A key limited to other spaces never reads the daily page: it only sees the notes routed to its spaces.",
            "Dates written in the text (\"yesterday\", \"Monday\") are not interpreted: the note carries the date of the page. Numbers (\"squat 80 kg\") stay text.",
        ],
    },
    HelpGuide {
        id: "mise-a-jour",
        title: "Mettre à jour Scribe",
        title_en: "Updating Scribe",
        steps: &[
            "Faites une copie de la base avant toute mise à jour.",
            "Remplacez le programme Scribe, puis redémarrez le service.",
            "Ouvrez la page Aide : la version et l'état de la mémoire s'affichent.",
        ],
        steps_en: &[
            "Make a copy of the database before any update.",
            "Replace the Scribe program, then restart the service.",
            "Open the Help page: the version and the memory state are shown.",
        ],
    },
    HelpGuide {
        id: "restauration",
        title: "Restaurer une sauvegarde",
        title_en: "Restoring a backup",
        steps: &[
            "Arrêtez le service Scribe.",
            "Remplacez le fichier de la base par votre copie de sauvegarde.",
            "Redémarrez le service, puis ouvrez la page Aide pour vérifier que la mémoire est de nouveau disponible.",
        ],
        steps_en: &[
            "Stop the Scribe service.",
            "Replace the database file with your backup copy.",
            "Restart the service, then open the Help page to check that the memory is available again.",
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
            assert!(!guide.steps.is_empty(), "{} has no step", guide.id);
            assert!(
                !guide.title_en.trim().is_empty(),
                "{} has no English title",
                guide.id
            );
            assert_eq!(
                guide.steps.len(),
                guide.steps_en.len(),
                "{} has a different number of English steps",
                guide.id
            );
            assert!(
                guide.steps_en.iter().all(|step| !step.trim().is_empty()),
                "{} has an empty English step",
                guide.id
            );
        }
    }
}
