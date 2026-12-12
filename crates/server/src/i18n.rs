// SPDX-License-Identifier: AGPL-3.0-only

use axum::http::{header, HeaderMap, HeaderValue};

#[derive(Clone, Copy, Default)]
pub(crate) enum Language {
    #[default]
    French,
    English,
}

impl Language {
    pub(crate) fn negotiate(headers: &HeaderMap) -> Self {
        let mut french = None;
        let mut english = None;
        let mut wildcard = None;
        let ranges = headers
            .get_all(header::ACCEPT_LANGUAGE)
            .iter()
            .filter_map(|value| value.to_str().ok())
            .flat_map(|value| value.split(','));
        for (index, range) in ranges.enumerate() {
            let (tag, quality) = match range.trim().split_once(';') {
                Some((tag, parameter)) => {
                    let Some((name, value)) = parameter.trim().split_once('=') else {
                        continue;
                    };
                    if !name.trim().eq_ignore_ascii_case("q") {
                        continue;
                    }
                    let Ok(quality) = value.trim().parse::<f32>() else {
                        continue;
                    };
                    if !(0.0..=1.0).contains(&quality) {
                        continue;
                    }
                    (tag.trim(), quality)
                }
                None => (range.trim(), 1.0),
            };
            let primary = tag.split('-').next().unwrap_or("");
            let preference: &mut Option<(f32, std::cmp::Reverse<usize>)> =
                if primary.eq_ignore_ascii_case("fr") {
                    &mut french
                } else if primary.eq_ignore_ascii_case("en") {
                    &mut english
                } else if tag == "*" {
                    &mut wildcard
                } else {
                    continue;
                };
            let candidate = (quality, std::cmp::Reverse(index));
            if preference.is_none_or(|current| candidate > current) {
                *preference = Some(candidate);
            }
        }
        let french = french.or(wildcard);
        let english = english.or(wildcard);
        if english.is_some_and(|preference| preference.0 > 0.0) && english > french {
            Self::English
        } else {
            Self::French
        }
    }

    pub(crate) fn from_response(headers: &HeaderMap) -> Self {
        match headers.get(header::CONTENT_LANGUAGE) {
            Some(value) if value == "en" => Self::English,
            _ => Self::French,
        }
    }

    pub(crate) fn code(self) -> &'static str {
        match self {
            Self::French => "fr",
            Self::English => "en",
        }
    }

    pub(crate) fn set_headers(self, headers: &mut HeaderMap) {
        headers.insert(
            header::CONTENT_LANGUAGE,
            HeaderValue::from_static(self.code()),
        );
        headers.append(header::VARY, HeaderValue::from_static("Accept-Language"));
    }

    pub(crate) fn text(self, label: Label) -> &'static str {
        match self {
            Self::French => label.0,
            Self::English => label.1,
        }
    }
}

pub(crate) struct Label(&'static str, &'static str);

pub(crate) const MEMORY: Label = Label("Mémoire", "Memory");
pub(crate) const JOURNAL: Label = Label("Journal", "Journal");
pub(crate) const DASHBOARDS: Label = Label("Tableaux de bord", "Dashboards");
pub(crate) const TABLES: Label = Label("Tables", "Tables");
pub(crate) const FILES: Label = Label("Fichiers", "Files");
pub(crate) const CONNECTIONS: Label = Label("Connexions", "Connections");
pub(crate) const ACCOUNT: Label = Label("Compte", "Account");
pub(crate) const ADMIN: Label = Label("Administration", "Administration");
pub(crate) const SKIP: Label = Label("Aller au contenu", "Skip to content");
pub(crate) const SEARCH_PLACEHOLDER: Label = Label("Rechercher", "Search");
pub(crate) const SEARCH_LABEL: Label = Label("Rechercher dans ma mémoire", "Search my memory");
pub(crate) const SEARCH_BUTTON: Label = Label("Chercher", "Search");
pub(crate) const LOG_OUT: Label = Label("Se déconnecter", "Sign out");
pub(crate) const MAIN_MENU: Label = Label("Menu principal", "Main menu");
pub(crate) const SPACES: Label = Label("Espaces", "Spaces");
pub(crate) const NO_SPACES: Label = Label("Aucun espace pour l'instant.", "No spaces yet.");

pub(crate) const MY_MEMORY: Label = Label("Ma mémoire", "My memory");
pub(crate) const MEMORY_EMPTY: Label = Label("Votre mémoire est vide.", "Your memory is empty.");
pub(crate) const MEMORY_EMPTY_HELP: Label = Label(
    "Elle se remplit quand votre assistant y écrit des notes. Commencez par le brancher.",
    "Notes appear here when your assistant writes them. Start by connecting an assistant.",
);
pub(crate) const CONNECT_ASSISTANT: Label = Label("Brancher un assistant", "Connect an assistant");
pub(crate) const RECENT_NOTES: Label = Label("Dernières notes", "Recent notes");
pub(crate) const NO_RECENT_NOTES: Label = Label(
    "Aucune note pour l'instant. Choisissez un espace dans l'arbre pour voir son contenu.",
    "No notes yet. Choose a space in the tree to see its contents.",
);
pub(crate) const NOTE: Label = Label("note", "note");
pub(crate) const NOTE_COUNT: Label = Label("notes", "notes");
pub(crate) const SPACE: Label = Label("espace", "space");
pub(crate) const SPACE_COUNT: Label = Label("espaces", "spaces");
pub(crate) const DASHBOARD: Label = Label("tableau de bord", "dashboard");
pub(crate) const DASHBOARD_COUNT: Label = Label("tableaux de bord", "dashboards");
pub(crate) const BASE: Label = Label("base", "table");
pub(crate) const BASE_COUNT: Label = Label("bases", "tables");

pub(crate) const SPACE_NOT_FOUND: Label = Label("Espace introuvable", "Space not found");
pub(crate) const NO_SUCH_SPACE: Label = Label(
    "Cet espace n'existe pas ou a été retiré. Choisissez un autre espace dans l'arbre.",
    "This space does not exist or was removed. Choose another space in the tree.",
);
pub(crate) const BACK_TO_MEMORY: Label = Label("Retour à la mémoire", "Back to memory");
pub(crate) const ACTIVE_NOTE: Label = Label("note active", "active note");
pub(crate) const ACTIVE_NOTES: Label = Label("notes actives", "active notes");
pub(crate) const REPLACED_VERSION: Label = Label("version remplacée", "replaced version");
pub(crate) const REPLACED_VERSIONS: Label = Label("versions remplacées", "replaced versions");
pub(crate) const RETRACTED_NOTE: Label = Label("note retirée", "retracted note");
pub(crate) const RETRACTED_NOTES: Label = Label("notes retirées", "retracted notes");
pub(crate) const CHILD_SPACES: Label = Label("Sous-espaces", "Subspaces");
pub(crate) const ALL: Label = Label("Tout", "All");
pub(crate) const NOTES: Label = Label("Notes", "Notes");
pub(crate) const TODO: Label = Label("À faire", "To do");
pub(crate) const INSTRUCTIONS: Label = Label("Instructions", "Instructions");
pub(crate) const STATES: Label = Label("États", "States");
pub(crate) const DREAMS: Label = Label("Rêves", "Dreams");
pub(crate) const HEALTH_DATA: Label = Label("Données de santé", "Health data");
pub(crate) const PINNED_NOTES: Label = Label("Épinglées", "Pinned notes");
pub(crate) const PIN: Label = Label("Épingler", "Pin");
pub(crate) const UNPIN: Label = Label("Désépingler", "Unpin");
pub(crate) const NO_NOTES_IN_SPACE: Label = Label(
    "Aucune note dans cet espace pour l'instant. Elles apparaîtront ici dès que votre assistant en écrira.",
    "No notes in this space yet. They will appear here when your assistant writes them.",
);
pub(crate) const NO_NOTES_OF_TYPE: Label = Label(
    "Aucune note de ce type dans cet espace. Choisissez « Tout » pour tout voir.",
    "No notes of this type in this space. Choose “All” to see every note.",
);
pub(crate) const NOTE_LIMIT: Label = Label(
    "Les 500 notes les plus récentes sont affichées. Utilisez la recherche pour trouver les autres.",
    "The 500 most recent notes are shown. Use search to find the others.",
);
