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

    /// Remplit une chaîne à placeholders `{cle}` avec les valeurs fournies.
    pub(crate) fn format(self, label: Label, args: &[(&str, &str)]) -> String {
        let mut result = self.text(label).to_string();
        for (key, value) in args {
            result = result.replace(&format!("{{{key}}}"), value);
        }
        result
    }
}

pub(crate) struct Label(&'static str, &'static str);

pub(crate) const MEMORY: Label = Label("Mémoire", "Memory");
pub(crate) const JOURNAL: Label = Label("Journal", "Journal");
pub(crate) const DAILY_NOTE: Label = Label("Note du jour", "Daily note");
pub(crate) const TABLES: Label = Label("Tables", "Tables");
pub(crate) const TABLE_EXPORT_CSV: Label = Label("Exporter en CSV", "Export CSV");
pub(crate) const TABLE_SESSION_EXPIRED: Label = Label(
    "Session expirée. Rechargez la page.",
    "Your session has expired. Reload the page.",
);
pub(crate) const TABLE_NOT_FOUND: Label = Label("Base introuvable.", "Table not found.");
pub(crate) const TABLE_NOT_FOUND_TITLE: Label = Label("Base introuvable", "Table not found");
pub(crate) const TABLE_NOT_FOUND_DETAIL: Label = Label(
    "Cette base n'existe pas ou a été retirée.",
    "This table does not exist or has been retired.",
);
pub(crate) const BACK_TO_TABLES: Label = Label("Retour aux bases", "Back to tables");
pub(crate) const TABLE_UNKNOWN_OPERATION: Label =
    Label("Opération inconnue.", "Unknown operation.");
pub(crate) const TABLE_ROW_CHANGED: Label = Label(
    "Cette ligne a changé. Rechargez la page.",
    "This row has changed. Reload the page.",
);
pub(crate) const TABLE_SAVE_FAILED: Label = Label(
    "Rien n'a été enregistré. Vérifiez les valeurs, puis réessayez.",
    "Nothing was saved. Check the values and try again.",
);
pub(crate) const FILE_TOO_BIG: Label = Label(
    "Fichier trop gros : 8 Mo au maximum. Rien n'a été déposé.",
    "File too big: 8 MB at most. Nothing was deposited.",
);
pub(crate) const FILE_KIND_REFUSED: Label = Label(
    "Ce type de fichier n'est pas accepté. Rien n'a été déposé.",
    "This kind of file is not accepted. Nothing was deposited.",
);
pub(crate) const EXPLORER: Label = Label("Explorateur", "Explorer");
pub(crate) const XP_VAULTS: Label = Label("Coffres", "Vaults");
pub(crate) const XP_FOLDER: Label = Label("Dossier", "Folder");
pub(crate) const XP_TASK: Label = Label("Tâche", "Task");
pub(crate) const XP_DASHBOARD: Label = Label("Tableau de bord", "Dashboard");
pub(crate) const XP_PAGE: Label = Label("Page", "Page");
pub(crate) const XP_REPORT: Label = Label("Rapport", "Report");
pub(crate) const XP_NOTE: Label = Label("Note", "Note");
pub(crate) const XP_EMPTY: Label = Label("Ce dossier est vide", "This folder is empty");
pub(crate) const XP_NO_MATCH: Label = Label("Aucun nom ne correspond dans ce dossier.", "No name matches in this folder.");
pub(crate) const XP_SEARCH: Label = Label("Chercher dans ce dossier", "Search this folder");
pub(crate) const XP_SEARCH_HINT: Label = Label("Chercher", "Search");
pub(crate) const XP_ADD_FILE: Label = Label("Ajouter un fichier", "Add a file");
pub(crate) const XP_GRID: Label = Label("Grille", "Grid");
pub(crate) const XP_LIST: Label = Label("Liste", "List");
pub(crate) const XP_SORT: Label = Label("Trier par", "Sort by");
pub(crate) const XP_NAME: Label = Label("Nom", "Name");
pub(crate) const XP_TYPE: Label = Label("Type", "Type");
pub(crate) const XP_CHANGED: Label = Label("Modifié", "Modified");
pub(crate) const XP_SIZE: Label = Label("Taille", "Size");
pub(crate) const XP_PLACE: Label = Label("Emplacement", "Location");
pub(crate) const XP_OPEN: Label = Label("Ouvrir", "Open");
pub(crate) const XP_CLOSE: Label = Label("Fermer l’aperçu", "Close preview");
pub(crate) const XP_UP: Label = Label("Dossier parent", "Parent folder");
pub(crate) const XP_PREVIEW: Label = Label("Aperçu", "Preview");
pub(crate) const XP_ITEM: Label = Label("{count} élément", "{count} item");
pub(crate) const XP_ITEMS: Label = Label("{count} éléments", "{count} items");
pub(crate) const XP_NOTHING: Label = Label("vide", "empty");
pub(crate) const XP_PREVIOUS: Label = Label("Précédents", "Previous");
pub(crate) const XP_NEXT: Label = Label("Suivants", "Next");
pub(crate) const CODE_MAP: Label = Label("Carte du code", "Code map");
pub(crate) const CM_SEARCH: Label = Label("Fonction ou fichier", "Function or file");
pub(crate) const CM_LOADING: Label = Label("Lecture du code…", "Reading the code…");
pub(crate) const CM_READING: Label = Label("Analyse {done} / {total}", "Analysing {done} / {total}");
pub(crate) const CM_FAILED: Label = Label("La carte n’a pas pu être dessinée.", "The map could not be drawn.");
pub(crate) const CM_CHOOSE: Label = Label("Choisissez une fonction", "Choose a function");
pub(crate) const CM_CHOOSE_HINT: Label = Label("Vous verrez qui l’appelle et son code.", "You will see who calls it and its code.");
pub(crate) const CM_FUNCTION: Label = Label("{count} élément", "{count} item");
pub(crate) const CM_FUNCTIONS: Label = Label("{count} éléments", "{count} items");
pub(crate) const CM_FILE: Label = Label("{count} fichier", "{count} file");
pub(crate) const CM_FILES: Label = Label("{count} fichiers", "{count} files");
pub(crate) const CM_LINES: Label = Label("lignes {from} à {to}", "lines {from} to {to}");
pub(crate) const CM_CALLERS: Label = Label("Qui l’appelle", "Called by");
pub(crate) const CM_CALLEES: Label = Label("Ce qu’elle appelle", "Calls");
pub(crate) const CM_USED_BY: Label = Label("Utilisé par", "Used by");
pub(crate) const CM_USES: Label = Label("Utilise", "Uses");
pub(crate) const CM_CONTAINS: Label = Label("Dans ce fichier", "In this file");
pub(crate) const CM_CALL: Label = Label("appel", "call");
pub(crate) const CM_USE: Label = Label("utilisation", "use");
pub(crate) const CM_TOP_LEVEL: Label = Label("code hors fonction", "code outside functions");
pub(crate) const CM_INFERRED: Label = Label("déduit", "inferred");
pub(crate) const CM_INFERRED_NOTE: Label = Label("« Déduit » : lien probable, à vérifier. Les appels dynamiques peuvent manquer.", "“Inferred”: a likely link, to be checked. Dynamic calls may be missing.");
pub(crate) const CM_WHOLE_FILE: Label = Label("La carte montre les liens de tout le fichier {name}.", "The map shows the links of the whole file {name}.");
pub(crate) const CM_NOBODY: Label = Label("Aucun appel trouvé. Cela ne veut pas dire « inutile ».", "No call found. This does not mean “unused”.");
pub(crate) const CM_NOTHING: Label = Label("Rien de trouvé", "Nothing found");
pub(crate) const CM_ON_MAP: Label = Label("Sur la carte", "On the map");
pub(crate) const CM_SEE_MAP: Label = Label("Voir la carte", "See the map");
pub(crate) const CM_PARTIAL_ONE: Label = Label("Dessin partiel : {count} élément non dessiné. La liste ci‑dessus est complète.", "Partial drawing: {count} element not drawn. The list above is complete.");
pub(crate) const CM_PARTIAL_MANY: Label = Label("Dessin partiel : {count} éléments non dessinés. La liste ci‑dessus est complète.", "Partial drawing: {count} elements not drawn. The list above is complete.");
pub(crate) const CM_RESULTS: Label = Label("Résultats", "Results");
pub(crate) const CM_NO_RESULT: Label = Label("Aucun nom ne correspond.", "No name matches.");
pub(crate) const CM_MORE: Label = Label("Précisez la recherche pour voir la suite.", "Refine the search to see more.");
pub(crate) const CM_BACK: Label = Label("Retour", "Back");
pub(crate) const CM_CODE: Label = Label("Code", "Code");
pub(crate) const CM_READ_IN_CODE: Label = Label("lu dans le code", "read in the code");
pub(crate) const CM_FIT: Label = Label("Tout voir", "Show all");
pub(crate) const CM_ZOOM_IN: Label = Label("Agrandir", "Zoom in");
pub(crate) const CM_ZOOM_OUT: Label = Label("Réduire", "Zoom out");
pub(crate) const CM_SYNTAX: Label = Label("{count} fichiers illisibles par l’analyse : ni fonctions ni liens.", "{count} files the analysis cannot read: no functions or links.");
pub(crate) const CM_SYNTAX_ONE: Label = Label("{count} fichier illisible par l’analyse : ni fonctions ni liens.", "{count} file the analysis cannot read: no functions or links.");
pub(crate) const CM_ROOT_FILES: Label = Label("Racine", "Root");
pub(crate) const CM_SESSION: Label = Label("Session expirée. Rechargez la page.", "Session expired. Reload the page.");
pub(crate) const CM_UNLINK: Label = Label("Délier", "Unlink");
pub(crate) const CM_COPY: Label = Label("Copie en lecture seule : {name} · version {revision} · {date}", "Read-only copy: {name} · version {revision} · {date}");
pub(crate) const CM_NO_LINK: Label = Label("Aucun dépôt relié à ce projet", "No repository linked to this project");
pub(crate) const CM_NO_LINK_HINT: Label = Label("Reliez un dépôt de code pour voir ses fichiers, ses fonctions et leurs liens.", "Link a code repository to see its files, functions and links.");
pub(crate) const CM_NO_COPY: Label = Label("Aucune copie de code n’est encore sur ce serveur.", "No copy of code is on this server yet.");
pub(crate) const CM_COPY_LABEL: Label = Label("Dépôt", "Repository");
pub(crate) const CM_LINK: Label = Label("Relier un dépôt", "Link a repository");
pub(crate) const CM_APART: Label = Label("Le code reste à part de vos notes et de leur recherche.", "The code stays apart from your notes and their search.");
pub(crate) const CM_LEFT_OUT: Label = Label("Fichiers écartés", "Files left out");
pub(crate) const CM_LEFT_OUT_ONE: Label = Label("{count} fichier écarté : secret probable, trop gros ou illisible.", "{count} file left out: likely secret, too large or unreadable.");
pub(crate) const CM_LEFT_OUT_MANY: Label = Label("{count} fichiers écartés : secrets probables, trop gros ou illisibles.", "{count} files left out: likely secrets, too large or unreadable.");
pub(crate) const CM_NOTHING_READABLE: Label = Label("Aucun fichier lisible pour l’instant", "No readable file yet");
pub(crate) const CM_NO_SOURCE: Label = Label("Aucun langage de ce dépôt n’est lu par la carte.", "The map reads none of the languages of this repository.");
pub(crate) const CM_SEE_FILES: Label = Label("Voir les fichiers", "See the files");
pub(crate) const FILES: Label = Label("Fichiers", "Files");
pub(crate) const FILES_INTRO: Label = Label(
    "Un dépôt par espace. Vos assistants voient les fichiers déposés.",
    "Each space has its own file area. Your assistants can see uploaded files.",
);
pub(crate) const FILES_BACK: Label = Label("Retour aux fichiers", "Back to files");
pub(crate) const FILES_SPACE_NOT_FOUND: Label = Label("Espace introuvable", "Space not found");
pub(crate) const FILE_COUNT: Label = Label("{count} fichier", "{count} file");
pub(crate) const FILE_COUNT_PLURAL: Label = Label("{count} fichiers", "{count} files");

pub(crate) const CONNECTIONS: Label = Label("Connexions", "Connections");
pub(crate) const ACCOUNT: Label = Label("Compte", "Account");
pub(crate) const ADMIN: Label = Label("Administration", "Administration");
pub(crate) const SKIP: Label = Label("Aller au contenu", "Skip to content");
pub(crate) const SEARCH_PLACEHOLDER: Label = Label("Rechercher", "Search");
pub(crate) const SEARCH_LABEL: Label = Label("Rechercher dans ma mémoire", "Search my memory");
pub(crate) const LOG_OUT: Label = Label("Se déconnecter", "Sign out");
pub(crate) const MAIN_MENU: Label = Label("Menu principal", "Main menu");
pub(crate) const DASHBOARDS: Label = Label("Tableaux", "Dashboards");
pub(crate) const DASHBOARD_NOT_FOUND_TITLE: Label =
    Label("Tableau de bord introuvable", "Dashboard not found");
pub(crate) const DASHBOARD_NOT_FOUND_DETAIL: Label = Label(
    "Ce tableau de bord n'existe pas ou a été retiré.",
    "This dashboard does not exist or has been retired.",
);
pub(crate) const BACK_TO_DASHBOARDS: Label =
    Label("Retour aux tableaux de bord", "Back to dashboards");
pub(crate) const NAV_LOCAL_ACCOUNT: Label = Label("Compte local", "Local account");
pub(crate) const NAV_ADMIN_ROLE: Label = Label(" · Administrateur", " · Administrator");
pub(crate) const NAV_MY_ACCOUNT: Label = Label("Mon compte", "My account");
pub(crate) const SPACES: Label = Label("Espaces", "Spaces");
pub(crate) const NO_SPACES: Label = Label("Aucun espace pour l'instant.", "No spaces yet.");

pub(crate) const MY_MEMORY: Label = Label("Ma mémoire", "My memory");
pub(crate) const NEW_NOTE: Label = Label("Nouvelle note", "New note");
pub(crate) const NEW_NOTE_HELP: Label = Label(
    "Elle s'ajoute à l'espace choisi, comme une note écrite par l'assistant.",
    "It is added to the chosen space, like a note written by the assistant.",
);
pub(crate) const NEW_NOTE_SPACE: Label = Label("Espace", "Space");
pub(crate) const NEW_NOTE_TITLE: Label = Label("Titre", "Title");
pub(crate) const NEW_NOTE_BODY: Label = Label("Contenu", "Content");
pub(crate) const NEW_NOTE_SAVE: Label = Label("Enregistrer", "Save");
pub(crate) const NEW_NOTE_NEEDS_TITLE: Label = Label("Choisissez un titre.", "Enter a title.");
pub(crate) const MEMORY_EMPTY: Label = Label("Votre mémoire est vide.", "Your memory is empty.");
pub(crate) const MEMORY_EMPTY_HELP: Label = Label(
    "Elle se remplit quand votre assistant y écrit des notes. Commencez par le brancher.",
    "Notes appear here when your assistant writes them. Start by connecting an assistant.",
);
pub(crate) const CONNECT_ASSISTANT: Label = Label("Brancher un assistant", "Connect an assistant");
pub(crate) const UNTITLED_NOTE: Label = Label("Note sans titre", "Untitled note");
pub(crate) const DAY_TODAY: Label = Label("Aujourd’hui", "Today");
pub(crate) const DAY_YESTERDAY: Label = Label("Hier", "Yesterday");
pub(crate) const NOTHING_TODAY: Label = Label("Rien encore aujourd’hui.", "Nothing yet today.");
pub(crate) const DAY_MORE: Label = Label("Voir les {count} autres", "See the other {count}");
pub(crate) const OLDER_FILES: Label = Label("Voir les fichiers plus anciens", "See older files");
pub(crate) const KIND_REPORT: Label = Label("Rapport", "Report");
pub(crate) const KIND_IMAGE: Label = Label("Image", "Image");
pub(crate) const KIND_FILE: Label = Label("Fichier", "File");
pub(crate) const KIND_TABLE: Label = Label("Tableau", "Table");
pub(crate) const NOTES_FEED: Label = Label("Arrivé récemment", "Recent arrivals");
pub(crate) const OLDER_NOTES: Label = Label("Afficher les notes précédentes", "Show older notes");
pub(crate) const NO_OLDER_NOTES: Label = Label("Aucune autre note.", "No more notes.");
pub(crate) const FEED_VIEWS: Label = Label("Parties de la mémoire", "Parts of the memory");
pub(crate) const FEED_MINE: Label = Label("Mes notes", "My notes");
pub(crate) const FEED_AGENTS: Label = Label("Agents", "Agents");
pub(crate) const FEED_WORK: Label = Label("Travail", "Work");
pub(crate) const FEED_ALL: Label = Label("Tout", "All");
pub(crate) const NOTE_FEED_DATES: Label = Label("Par date de création", "By creation date");
pub(crate) const NOTE_FEED_START: Label = Label("Revenir au début du fil", "Back to the start of the feed");
pub(crate) const NOTE_FEED_LOADED: Label = Label("Notes précédentes affichées. Total : {count}.", "Older notes loaded. Total: {count}.");
pub(crate) const NOTE_FEED_SKIPPED: Label = Label("Notes déjà affichées. Vous pouvez continuer.", "Notes already displayed. You can continue.");
pub(crate) const NOTE_FEED_FAILED: Label = Label(
    "Les notes précédentes n’ont pas pu être affichées. Vous pouvez réessayer.",
    "Older notes could not be loaded. You can try again.",
);
pub(crate) const NOTE_FEED_RESUME_MISSING: Label = Label(
    "La note a changé de position ou n'est plus disponible sur cette page.",
    "The note has moved or is no longer available on this page.",
);
pub(crate) const NOTE_FEED_HOMONYM: Label = Label("{title}, note {rank}", "{title}, note {rank}");
pub(crate) const NO_RECENT_NOTES: Label = Label(
    "Aucune note pour l’instant. Sélectionnez Nouvelle note pour commencer.",
    "No notes yet. Select New note to get started.",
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

// --- Détail de note ---
pub(crate) const NOTE_NOT_FOUND: Label = Label("Note introuvable", "Note not found");
pub(crate) const NO_SUCH_NOTE: Label = Label(
    "Cette note n'existe pas ou a été retirée. Retrouvez-la avec la recherche ou depuis l'arbre des espaces.",
    "This note does not exist or has been retracted. Find it with search or from the spaces tree.",
);
pub(crate) const NOTE_STATUS_ACTIVE: Label = Label("active", "active");
pub(crate) const NOTE_STATUS_REPLACED: Label = Label(
    "remplacée par une version plus récente",
    "replaced by a newer version",
);
pub(crate) const NOTE_STATUS_RETRACTED: Label = Label("retirée", "retracted");
pub(crate) const NOTE_STATUS_CONFIRMED: Label = Label("état confirmé", "confirmed state");
pub(crate) const NOTE_VERSION_LINE: Label = Label(
    "Version {version} · {status} · modifiée le {date}",
    "Version {version} · {status} · modified on {date}",
);
pub(crate) const NOTE_HISTORY: Label = Label("Historique", "History");
pub(crate) const NOTE_NO_HISTORY: Label = Label(
    "Cette note n'a pas été modifiée depuis sa création.",
    "This note has not been modified since its creation.",
);
pub(crate) const NOTE_HISTORY_LINE: Label = Label(
    "Version {version} — {date} — {title}",
    "Version {version} — {date} — {title}",
);
pub(crate) const BACK_TO_SPACE: Label = Label("Retour à l'espace", "Back to space");

// --- Recherche ---
pub(crate) const SEARCH: Label = Label("Recherche", "Search");
pub(crate) const SEARCH_EMPTY: Label = Label(
    "Tapez un mot dans la barre de recherche en haut de la page : titres, textes et tags sont fouillés.",
    "Type a word in the search bar at the top of the page: titles, texts, and tags are searched.",
);
pub(crate) const SEARCH_RESULTS: Label = Label("{count} pour « {query} »", "{count} for “{query}”");
pub(crate) const RESULT: Label = Label("résultat", "result");
pub(crate) const RESULTS: Label = Label("résultats", "results");
pub(crate) const SEARCH_NO_MATCH: Label = Label(
    "Aucune note ne correspond. Essayez un mot plus court ou une autre orthographe.",
    "No note matches. Try a shorter word or a different spelling.",
);
pub(crate) const SEARCH_LIMIT: Label = Label(
    "Les 200 résultats les plus récents sont affichés : précisez votre recherche.",
    "The 200 most recent results are shown: refine your search.",
);

// --- Journal ---
pub(crate) const JOURNAL_SAVED: Label = Label("Page enregistrée.", "Page saved.");
pub(crate) const SECURITY: Label = Label("Sécurité", "Security");
pub(crate) const JOURNAL_CONFLICT: Label = Label(
    "Non enregistré : la page a changé depuis son ouverture (un assistant ou un autre onglet). Votre texte est conservé ci-dessous ; rechargez la page, reprenez vos ajouts, puis enregistrez.",
    "Not saved: the page changed since it was opened (an assistant or another tab). Your text is kept below; reload the page, resume your additions, then save.",
);
pub(crate) fn journal_save_summary(
    language: Language,
    created: u64,
    modified: u64,
    retired: u64,
    unchanged: u64,
) -> String {
    match language {
        Language::French => {
            let suffix = |count| if count > 1 { "s" } else { "" };
            format!(
                "Enregistré : {created} créée{}, {modified} modifiée{}, {retired} retirée{}, {unchanged} inchangée{}.",
                suffix(created),
                suffix(modified),
                suffix(retired),
                suffix(unchanged),
            )
        }
        Language::English => {
            format!("Saved: {created} created, {modified} modified, {retired} retired, {unchanged} unchanged.")
        }
    }
}
pub(crate) const JOURNAL_SAVE_ERROR: Label = Label(
    "Non enregistré ({code}) : {detail}",
    "Not saved ({code}): {detail}",
);
pub(crate) const JOURNAL_READ_ERROR: Label = Label(
    "Lecture impossible ({code}) : {detail}. Réessayez dans un instant ; rien n'a été modifié.",
    "Cannot read ({code}): {detail}. Try again in a moment; nothing was changed.",
);
pub(crate) const JOURNAL_TITLE: Label = Label("Journal du {date}", "Journal for {date}");
pub(crate) const JOURNAL_CHANGE_DAY: Label = Label("Changer de jour", "Change day");
pub(crate) const JOURNAL_PREVIOUS: Label = Label("Jour précédent, {date}", "Previous day, {date}");
pub(crate) const JOURNAL_NEXT: Label = Label("Jour suivant, {date}", "Next day, {date}");
pub(crate) const JOURNAL_ENTRIES: Label = Label("Entrées du jour", "Entries for this day");
pub(crate) const JOURNAL_YOU: Label = Label("Vous", "You");
pub(crate) const JOURNAL_TO_SORT: Label = Label("à trier", "to sort");
pub(crate) const JOURNAL_EMPTY_ENTRY: Label = Label("(entrée vide)", "(empty entry)");
pub(crate) const JOURNAL_DETAIL: Label = Label("Détail", "Details");
pub(crate) const JOURNAL_EMPTY: Label = Label("Rien pour ce jour.", "No entries for this day.");
pub(crate) const JOURNAL_EDIT: Label = Label("Modifier la page", "Edit the page");
pub(crate) const JOURNAL_WRITE: Label = Label("Écrire dans le journal", "Write in the journal");
pub(crate) const JOURNAL_TODAY: Label = Label("Aujourd’hui", "Today");
pub(crate) const JOURNAL_SAVE: Label = Label("Enregistrer", "Save");
pub(crate) const JOURNAL_HELP: Label = Label(
    "Un paragraphe ou une puce = une note. <code>#espace</code> ou <code>#alias</code> envoie le bloc dans cet espace ; un autre <code>#mot</code> est une étiquette et le bloc va dans l'inbox. Le repère <code>^…</code> en fin de bloc est ajouté par Scribe : gardez-le pour que la note suive vos modifications.",
    "A paragraph or a bullet = a note. <code>#space</code> or <code>#alias</code> routes the block to that space; any other <code>#word</code> is a label and the block goes to the inbox. The <code>^…</code> marker at the end of a block is added by Scribe: keep it so the note follows your changes.",
);
pub(crate) const JOURNAL_ROUTING: Label = Label("Où va chaque bloc", "Where each block goes");
pub(crate) const JOURNAL_ALIAS: Label = Label("Alias", "Aliases");
pub(crate) const JOURNAL_ALIAS_LABEL: Label = Label("Alias (sans #)", "Alias (without #)");
pub(crate) const JOURNAL_SPACE_LABEL: Label = Label("Espace", "Space");
pub(crate) const JOURNAL_DEFINE: Label = Label("Définir", "Set");
pub(crate) const JOURNAL_NO_ALIAS: Label = Label("Aucun alias.", "No aliases.");
pub(crate) const JOURNAL_NO_BLOCKS: Label = Label(
    "Rien d'enregistré pour ce jour.",
    "Nothing saved for this day.",
);
pub(crate) const JOURNAL_REMOVE: Label = Label("Retirer", "Remove");
pub(crate) const JOURNAL_PAGE_ARIA: Label = Label("Page du {date}", "Page of {date}");
pub(crate) const JOURNAL_LABELS: Label = Label(" · étiquettes : #{labels}", " · labels: #{labels}");
pub(crate) const JOURNAL_INBOX_HINT: Label = Label(
    " (# inconnu : ira dans l'inbox)",
    " (unknown #: goes to the inbox)",
);
pub(crate) const JOURNAL_INBOX_JS: Label = Label(
    "Ira dans l'inbox (étiquette) : #",
    "Will go to the inbox (label): #",
);
pub(crate) const JOURNAL_ALIAS_ERROR: Label = Label(
    "Alias non enregistré ({code}) : {detail}",
    "Alias not saved ({code}): {detail}",
);

pub(crate) const SETTINGS_HEADING: Label = Label("Paramètres du serveur", "Server settings");
pub(crate) const SETTINGS_ACCESS: Label = Label("Adresse et accès", "Address and access");
pub(crate) const SETTINGS_PUBLIC_ADDRESS: Label = Label(
    "Adresse publique de cette instance :",
    "Public address of this instance:",
);
pub(crate) const SETTINGS_LOCAL_ACCESS: Label = Label("Accès local :", "Local access:");
pub(crate) const SETTINGS_LOCAL_HELP: Label = Label(
    "(ou l'adresse de la machine sur votre réseau).",
    "(or the address of this machine on your network).",
);
pub(crate) const SETTINGS_WINDOW_TITLE: Label = Label("Fenêtre d'installation", "Setup window");
pub(crate) const SETTINGS_WINDOW_HELP: Label = Label(
    "Elle permet de créer le premier compte depuis une route publique.",
    "It lets you create the first account using a public address.",
);
pub(crate) const SETTINGS_OPEN_WINDOW: Label = Label("Ouvrir 15 minutes", "Open for 15 minutes");
pub(crate) const SETTINGS_STORAGE_TITLE: Label = Label("Stockage et mémoire", "Storage and memory");
pub(crate) const SETTINGS_STORAGE: Label = Label("Stockage", "Storage");
pub(crate) const SETTINGS_PROVIDERS: Label = Label("Fournisseurs", "Providers");
pub(crate) const SETTINGS_JANITOR: Label = Label("Ménage", "Cleanup");
pub(crate) const SETTINGS_USERS: Label = Label("Utilisateurs", "Users");
pub(crate) const SETTINGS_SERVICE_HELP: Label = Label(
    "Démarrage automatique : géré par le service du système. Pour l'activer ou le désactiver :",
    "The system service manages automatic startup. To enable or disable it:",
);
pub(crate) const SETTINGS_TITLE: Label = Label("Paramètres", "Settings");
pub(crate) const SETTINGS_WINDOW_OPEN: Label = Label(
    "Une fenêtre d'installation est ouverte (15 minutes).",
    "A setup window is open for 15 minutes.",
);
pub(crate) const SETTINGS_WINDOW_CLOSED: Label = Label(
    "Aucune fenêtre d'installation ouverte.",
    "No setup window is open.",
);
pub(crate) const SETUP_INTRO: Label = Label(
    "Choisissez où vit votre mémoire. Vous pourrez en ajouter d'autres plus tard.",
    "Choose where to store your memory. You can add other locations later.",
);
pub(crate) const SETUP_RECOMMENDED: Label = Label("Recommandé", "Recommended");
pub(crate) const SETUP_SQLITE_STORAGE: Label = Label(
    "Une base de données dans le dossier de l'application.",
    "A database in the application folder.",
);
pub(crate) const SETUP_SQLITE_FEATURES: Label = Label(
    "Tout fonctionne : tableaux de bord, bases, historique.",
    "All features are available, including dashboards, databases and history.",
);
pub(crate) const SETUP_SQLITE_RESTART: Label = Label(
    "Disponible dès le redémarrage, sans manipulation.",
    "Available automatically after a restart.",
);
pub(crate) const SETUP_SQLITE_SPEED: Label = Label("Rapide.", "Fast.");
pub(crate) const SETUP_SQLITE_DISK: Label = Label(
    "Fichier en clair sur la machine. Protégez le disque : FileVault, BitLocker ou LUKS2.",
    "The file is unencrypted. Protect the disk with FileVault, BitLocker or LUKS2.",
);
pub(crate) const SETUP_CIPHER_STORAGE: Label = Label(
    "La même base, chiffrée par une phrase de passe.",
    "The same database, encrypted with a passphrase.",
);
pub(crate) const SETUP_CIPHER_DISK: Label =
    Label("Chiffrée sur la machine.", "Encrypted on this machine.");
pub(crate) const SETUP_CIPHER_FEATURES: Label =
    Label("Tout fonctionne.", "All features are available.");
pub(crate) const SETUP_CIPHER_RESTART: Label = Label("Verrouillée après chaque redémarrage : les assistants n'ont plus de mémoire tant que vous ne l'avez pas déverrouillée.", "Locked after each restart. Assistants cannot access memory until you unlock it.");
pub(crate) const SETUP_CIPHER_RECOVERY: Label = Label(
    "Phrase de passe perdue = données perdues sans la clé de récupération.",
    "If you lose the passphrase, you need the recovery key to recover your data.",
);
pub(crate) const SETUP_PASSPHRASE: Label = Label(
    "Phrase de passe (10 caractères minimum)",
    "Passphrase (at least 10 characters)",
);
pub(crate) const SETUP_CONFIRM: Label = Label("Confirmer", "Confirm");
pub(crate) const SETUP_ACKNOWLEDGE: Label = Label(
    "Je comprends que la mémoire sera verrouillée après chaque redémarrage.",
    "I understand that memory will be locked after each restart.",
);
pub(crate) const SETUP_FOLDER: Label = Label("Dossier sur ce serveur", "Folder on this server");
pub(crate) const SETUP_FOLDER_STORAGE: Label = Label("Des fichiers Markdown, lisibles dans Obsidian ou un dossier synchronisé (Drive, OneDrive, iCloud, Syncthing).", "Markdown files you can read in Obsidian or keep in a synced folder (Drive, OneDrive, iCloud, Syncthing).");
pub(crate) const SETUP_FOLDER_READ: Label = Label(
    "Lisible et modifiable partout.",
    "Read and edit from anywhere.",
);
pub(crate) const SETUP_FOLDER_CLOUD: Label = Label(
    "Synchronisable avec votre cloud.",
    "Can sync with your cloud service.",
);
pub(crate) const SETUP_FOLDER_PRIVACY: Label = Label(
    "En clair ; le service cloud voit vos notes.",
    "Unencrypted. Your cloud service can read your notes.",
);
pub(crate) const SETUP_FOLDER_FEATURES: Label = Label(
    "Sans tableaux de bord ni bases.",
    "Dashboards and databases are unavailable.",
);
pub(crate) const SETUP_FOLDER_HISTORY: Label = Label(
    "Historique seulement avec git.",
    "Version history requires Git.",
);
pub(crate) const SETUP_NEXT_RELEASE: Label =
    Label("Dans la prochaine version", "In the next release");
pub(crate) const SETUP_DOCS: Label = Label(
    "Un Doc et des Sheets tenus à jour dans votre Drive.",
    "A Doc and Sheets kept up to date in your Drive.",
);
pub(crate) const SETUP_SOON: Label = Label("Bientôt", "Coming soon");
pub(crate) const SETUP_CONTINUE_BUTTON: Label = Label("Continuer", "Continue");
pub(crate) const SETUP_TITLE: Label = Label("Mise en place", "Setup");

pub(crate) const INSTALLATION: Label = Label("Installation", "Setup");
pub(crate) const SIGN_IN: Label = Label("Connexion", "Sign in");
pub(crate) const PUBLIC_INSTALL_REACHABLE: Label = Label(
    "Cette instance est joignable depuis l'extérieur.",
    "This instance is reachable from outside your network.",
);
pub(crate) const PUBLIC_INSTALL_WARNING: Label = Label(
    "Terminez l'installation depuis votre réseau local.",
    "Finish setup from your local network.",
);
pub(crate) const PUBLIC_INSTALL_HELP: Label = Label("Le premier compte ne peut être créé que depuis la machine elle-même, votre réseau local ou votre tailnet.", "You can create the first account only from this machine, your local network or your tailnet.");
pub(crate) const ONBOARDING_SUBTITLE: Label = Label(
    "Mémoire personnelle, sur cet ordinateur.",
    "Personal memory on this computer.",
);
pub(crate) const ONBOARDING_BEFORE: Label = Label("Avant de commencer", "Before you start");
pub(crate) const ONBOARDING_SERVICE: Label = Label("Scribe installe un <strong>serveur</strong> : cet ordinateur doit rester allumé pour que votre mémoire et votre assistant soient disponibles.", "Scribe installs a <strong>server</strong>. Keep this computer on so your memory and assistant stay available.");
pub(crate) const ONBOARDING_LOCAL: Label = Label(
    "La base reste sur cette machine. Si vous branchez un assistant en ligne, ce qu'il lit part chez son fournisseur.",
    "The database stays on this machine. If you connect an online assistant, whatever it reads is sent to its provider.",
);
pub(crate) const ONBOARDING_DISK: Label = Label("<strong>Stockage :</strong> à l’étape suivante, vous choisissez une base en clair (SQLite) ou chiffrée (SQLCipher). La base chiffrée demande de déverrouiller la mémoire après chaque redémarrage.", "<strong>Storage:</strong> in the next step, you choose an unencrypted (SQLite) or encrypted (SQLCipher) database. An encrypted database requires you to unlock your memory after each restart.");
pub(crate) const ONBOARDING_MEMORY: Label = Label("Votre mémoire", "Your memory");
pub(crate) const ONBOARDING_ACCOUNT: Label =
    Label("Nom du compte (sans espaces)", "Account name (no spaces)");
pub(crate) const ONBOARDING_EMAIL: Label =
    Label("Adresse e-mail (facultatif)", "Email address (optional)");
pub(crate) const ONBOARDING_ACCEPT: Label = Label(
    "Je comprends que c'est un serveur et que cet ordinateur doit rester allumé.",
    "I understand this is a server and this computer must stay on.",
);
pub(crate) const ONBOARDING_SUBMIT: Label = Label("Créer ma mémoire", "Create my memory");
pub(crate) const CONNECT_TUTORIAL: Label = Label(
    "Brancher Scribe à votre IA : le tutoriel complet",
    "Connect Scribe to your AI: the full tutorial",
);
pub(crate) const LOCULUS_ACCOUNT: Label = Label("Compte Loculus", "Loculus account");
pub(crate) const LOCULUS_SIGN_IN: Label =
    Label("Se connecter avec Loculus", "Sign in with Loculus");

pub(crate) const ACCOUNT_CREATED: Label = Label("compte créé le", "account created on");
pub(crate) const ACCOUNT_DEVICES: Label = Label("Mes appareils", "My devices");
pub(crate) const DEVICES_INTRO: Label = Label(
    "Les sessions ouvertes sur votre mémoire. Fermez celles que vous ne reconnaissez pas : c'est immédiat.",
    "The sessions open on your memory. Close the ones you do not recognise: it takes effect at once.",
);
pub(crate) const DEVICES_UNKNOWN: Label = Label("Appareil inconnu", "Unknown device");
pub(crate) const DEVICES_CONNECTED: Label =
    Label("connecté le {date}", "signed in on {date}");
pub(crate) const DEVICES_LAST_USE: Label =
    Label("dernière activité {date}", "last active {date}");
pub(crate) const DEVICES_NEVER: Label = Label("jamais utilisé", "never used");
pub(crate) const DEVICES_THIS: Label = Label("cet appareil", "this device");
pub(crate) const DEVICES_CLOSE: Label = Label("Fermer la session", "Close the session");
pub(crate) const DEVICES_CLOSE_THIS: Label = Label("Fermer et me déconnecter", "Close and sign me out");
pub(crate) const DEVICES_CLOSED: Label = Label("Session fermée.", "Session closed.");
pub(crate) const DEVICES_NONE: Label = Label("Aucune session ouverte.", "No open session.");
pub(crate) const DEVICES_LINK: Label = Label("Voir mes appareils", "See my devices");
pub(crate) const ACCOUNT_EMAIL_SAVED: Label =
    Label("Adresse e-mail enregistrée.", "Email address saved.");
pub(crate) const ACCOUNT_PASSWORD_SAVED: Label = Label(
    "Mot de passe changé. Les autres sessions ont été déconnectées.",
    "Password changed. Your other sessions have been signed out.",
);
pub(crate) const ACCOUNT_REMOVE: Label = Label("Retirer", "Remove");
pub(crate) const ACCOUNT_NO_PASSKEY: Label = Label(
    "Aucune clé d'accès pour ce compte.",
    "No passkeys for this account.",
);
pub(crate) const ACCOUNT_MANAGE: Label =
    Label("Gérer mon compte Loculus", "Manage my Loculus account");
pub(crate) const ACCOUNT_LINKED: Label = Label(
    "Connecté avec votre compte Loculus",
    "Signed in with your Loculus account",
);
pub(crate) const ACCOUNT_LINKED_HELP: Label = Label("Vous vous connectez à Scribe avec votre compte Loculus. Votre mot de passe et vos moyens de connexion se gèrent chez Loculus, pas ici.", "You sign in to Scribe with your Loculus account. Manage your password and sign-in methods in Loculus.");
pub(crate) const ACCOUNT_MEMORY_ID: Label = Label("Identifiant de votre mémoire :", "Memory ID:");
pub(crate) const ACCOUNT_IDENTITY: Label =
    Label("Identité et mot de passe", "Identity and password");
pub(crate) const ACCOUNT_ACCOUNT_ID: Label = Label("Identifiant :", "Account ID:");
pub(crate) const ACCOUNT_EMAIL: Label = Label("Adresse e-mail", "Email address");
pub(crate) const ACCOUNT_CURRENT_PASSWORD: Label = Label("Mot de passe actuel", "Current password");
pub(crate) const ACCOUNT_SAVE_EMAIL: Label = Label("Enregistrer l'adresse", "Save email address");
pub(crate) const ACCOUNT_EMAIL_HELP: Label = Label("L'adresse reste une information de contact : Scribe ne l'utilise pas encore pour envoyer des codes.", "Scribe stores your email as contact information and does not send codes to it yet.");
pub(crate) const ACCOUNT_NEW_PASSWORD: Label = Label(
    "Nouveau mot de passe (10 caractères minimum)",
    "New password (at least 10 characters)",
);
pub(crate) const ACCOUNT_CONFIRM_PASSWORD: Label = Label(
    "Confirmer le nouveau mot de passe",
    "Confirm the new password",
);
pub(crate) const ACCOUNT_CHANGE_PASSWORD: Label =
    Label("Changer le mot de passe", "Change password");
pub(crate) const ACCOUNT_PASSKEY_TITLE: Label = Label("Clé d'accès (passkey)", "Passkey");
pub(crate) const ACCOUNT_PASSKEY_HELP: Label = Label("Une clé d'accès remplace le mot de passe sur ce site : empreinte, visage ou code de l'appareil. Elle ne sert qu'à vous connecter ici.", "A passkey replaces your password on this site with your fingerprint, face or device code. You can only use it to sign in here.");
pub(crate) const ACCOUNT_ADD_PASSKEY: Label = Label("Ajouter une clé d'accès", "Add a passkey");
pub(crate) const ACCOUNT_RECOVERY: Label = Label("Codes de récupération", "Recovery codes");
pub(crate) const ACCOUNT_RECOVERY_HELP: Label = Label("Dix codes à usage unique pour vous reconnecter si vous oubliez votre mot de passe. Gardez-les en lieu sûr : chaque code ne fonctionne qu'une fois.", "Ten one-time codes let you sign in again if you forget your password. Keep them somewhere safe. Each code works only once.");
pub(crate) const ACCOUNT_MAKE_CODES: Label =
    Label("Générer de nouveaux codes", "Generate new codes");
pub(crate) const ACCOUNT_INTRO: Label = Label("Votre connexion et la sécurité de votre compte. Les assistants et applications se gèrent dans <a href=\"/connexions\">Connexions</a>.", "Manage how you sign in and secure your account. Manage assistants and apps in <a href=\"/connexions\">Connections</a>.");
pub(crate) const ACCOUNT_ASSISTANTS: Label =
    Label("Assistants et applications", "Assistants and apps");
pub(crate) const ACCOUNT_ASSISTANTS_HELP: Label = Label("Les clés de vos assistants et les applications autorisées se gèrent maintenant dans <a href=\"/connexions\">Connexions</a>.", "Manage assistant keys and authorised apps in <a href=\"/connexions\">Connections</a>.");
pub(crate) const ACCOUNT_TUTORIAL: Label = Label("Pour relier Claude, ChatGPT ou un autre assistant à votre mémoire, suivez le tutoriel <a href=\"/brancher\">Brancher Scribe à votre IA</a>.", "To connect Claude, ChatGPT or another assistant to your memory, follow the <a href=\"/brancher\">Connect Scribe to your AI</a> tutorial.");
pub(crate) const ACCOUNT_PREPARING: Label = Label("Préparation…", "Getting ready…");
pub(crate) const ACCOUNT_CANCELLED: Label = Label("Création annulée : ", "Creation cancelled: ");
pub(crate) const ACCOUNT_FAILED: Label = Label("Échec.", "Failed.");
pub(crate) const ACCOUNT_PASSKEY_FAILED: Label = Label(
    "La clé n'a pas pu être ajoutée.",
    "Could not add the passkey.",
);

pub(crate) const KEY_LOGIN_HEADING: Label =
    Label("Se connecter avec une clé API", "Sign in with an API key");
pub(crate) const KEY_LOGIN_HELP: Label = Label("Réservé à une clé d'administration, pour une première connexion sur un compte existant. Une clé mémoire n'ouvre pas le site : elle sert seulement aux assistants.", "Use an administration key to sign in to an existing account for the first time. Memory keys only work with assistants.");
pub(crate) const AUTH_SUBMIT: Label = Label("Se connecter", "Sign in");
pub(crate) const AUTH_BACK: Label = Label("Revenir à la connexion", "Back to sign-in");
pub(crate) const API_KEY: Label = Label("Clé API", "API key");
pub(crate) const LOGIN_RECOVERY_CODE: Label = Label("Code de récupération", "Recovery code");
pub(crate) const LOGIN_RECOVERY_HELP: Label = Label("Chaque code remplace votre mot de passe une seule fois. Après connexion, choisissez un nouveau mot de passe.", "Each code replaces your password once. After signing in, choose a new password.");
pub(crate) const LOGIN_ACCOUNT_ID: Label = Label("Identifiant", "Account ID");
pub(crate) const KEY_LOGIN_UNKNOWN: Label =
    Label("Clé inconnue ou révoquée.", "Unknown or revoked key.");
pub(crate) const KEY_LOGIN_RESTRICTED: Label = Label(
    "Cette clé ne donne pas accès au site : elle sert seulement aux assistants.",
    "This key only works with assistants.",
);
pub(crate) const AUTH_RATE_LIMITED: Label = Label(
    "Trop de tentatives. Réessayez dans une minute.",
    "Too many attempts. Try again in a minute.",
);
pub(crate) const AUTH_INVALID_PASSWORD: Label = Label(
    "Identifiant ou mot de passe incorrect.",
    "Incorrect account ID or password.",
);
pub(crate) const AUTH_INVALID_TOTP: Label = Label(
    "Code d'authentification requis ou invalide.",
    "Authentication code missing or invalid.",
);
pub(crate) const AUTH_INVALID_RECOVERY: Label = Label(
    "Identifiant ou code de récupération incorrect.",
    "Incorrect account ID or recovery code.",
);
pub(crate) const PAGE_NOT_FOUND: Label = Label("Page introuvable", "Page not found");
pub(crate) const PAGE_NOT_FOUND_HELP: Label = Label(
    "Cette adresse n'existe pas.",
    "This address does not exist.",
);
pub(crate) const BACK_HOME: Label = Label("Revenir à l'accueil", "Back to the home page");
pub(crate) const SETUP_CIPHER_ACK_REQUIRED: Label = Label(
    "Il faut confirmer que la mémoire sera verrouillée après chaque redémarrage.",
    "Confirm that the memory will be locked after every restart.",
);
pub(crate) const SETUP_CIPHER_PASSPHRASE_INVALID: Label = Label(
    "Phrase de passe trop courte ou différente de la confirmation.",
    "The passphrase is too short or does not match the confirmation.",
);
pub(crate) const SETUP_STORAGE_UNAVAILABLE: Label = Label(
    "Ce stockage arrive dans la prochaine version.",
    "This storage option is coming in the next release.",
);
pub(crate) const STORAGE_RECOVERY_KEY: Label = Label("Clé de récupération", "Recovery key");
pub(crate) const SHOW_SECRET: Label = Label("Afficher", "Show");
pub(crate) const ERROR_HEADING: Label = Label("Impossible de continuer", "Unable to continue");
pub(crate) const ERROR_BACK: Label = Label("Retour", "Back");
pub(crate) const ERROR_TITLE: Label = Label("Erreur", "Error");
pub(crate) const SESSION_EXPIRED: Label = Label("Session expirée", "Session expired");
pub(crate) const SESSION_EXPIRED_HELP: Label = Label(
    "Rechargez la page et réessayez.",
    "Reload the page and try again.",
);
pub(crate) const SESSION_EXPIRED_SIGN_IN: Label = Label(
    "Votre session est ancienne. <a href=\"/\">Reconnectez-vous</a>, puis réessayez.",
    "Your session has expired. <a href=\"/\">Sign in again</a>, then try again.",
);
pub(crate) const SERVICE_UNAVAILABLE_TITLE: Label = Label(
    "Service momentanément indisponible",
    "Service temporarily unavailable",
);
pub(crate) const SERVICE_UNAVAILABLE_HELP: Label = Label("Scribe n'a pas pu accéder à son stockage. Rien n'a été perdu ; réessayez dans un instant. Si cela dure, prévenez l'administrateur : l'incident est journalisé.", "Scribe could not access its storage. Your data is safe. Try again in a moment. If the problem persists, tell your administrator. The incident has been logged.");
pub(crate) const RECOVERY_POSITION: Label = Label(
    "Caractère n°{order} (groupe {group})",
    "Character {order} (group {group})",
);
pub(crate) const RECOVERY_DOWNLOAD_TEXT: Label = Label(
    "Scribe — clé de récupération\nCompte : {account}\n\n{recovery}\n\n{warning}",
    "Scribe recovery key\nAccount: {account}\n\n{recovery}\n\n{warning}",
);
pub(crate) const RECOVERY_HEADING: Label = Label("Votre clé de récupération", "Your recovery key");
pub(crate) const RECOVERY_WARNING: Label = Label("Sans cette clé, si la machine ou sa puce change, vos données sont perdues. Personne, pas même nous, ne peut les récupérer.", "If the machine or its chip changes and you lose this key, nobody can recover your data, including us.");
pub(crate) const RECOVERY_DOWNLOADED: Label = Label(
    "Le fichier a été téléchargé automatiquement.",
    "The file was downloaded automatically.",
);
pub(crate) const RECOVERY_DOWNLOAD_AGAIN: Label = Label("Télécharger à nouveau", "Download again");
pub(crate) const RECOVERY_COPY_CHECK: Label = Label("Recopiez les quatre caractères surlignés : c'est la seule vérification qui prouve que vous avez bien noté la clé.", "Copy the four highlighted characters to verify that you have saved the key.");
pub(crate) const RECOVERY_SAVED: Label = Label(
    "Je l'ai rangée en lieu sûr (gestionnaire de mots de passe ou papier).",
    "I have saved the key in a safe place (password manager or paper).",
);
pub(crate) const RECOVERY_NOT_PENDING: Label = Label(
    "Aucune clé de récupération n'attend d'être vérifiée.",
    "There is no recovery key waiting to be verified.",
);
pub(crate) const RECOVERY_MISMATCH: Label = Label(
    "Ces quatre caractères ne correspondent pas à la clé. Vérifiez votre copie et réessayez.",
    "The four characters do not match the key. Check your copy and try again.",
);
pub(crate) const STORAGE_RECOVERY_HELP: Label = Label("La clé de récupération ouvre la mémoire chiffrée si la phrase de passe est perdue et si la puce TPM change. La régénérer rend l'ancienne clé définitivement inutilisable.", "The recovery key unlocks encrypted memory if you lose the passphrase and the TPM chip changes. Generating a new key permanently disables the old one.");
pub(crate) const STORAGE_RECOVERY_ROTATE: Label = Label("Régénérer la clé", "Generate a new key");
pub(crate) const STORAGE_RECOVERY_ROTATE_HELP: Label = Label("Entrez la phrase de passe actuelle (ou l'ancienne clé de récupération). Une nouvelle clé sera affichée une seule fois et téléchargée.", "Enter the current passphrase or the old recovery key. Scribe will show the new key once and download it.");
pub(crate) const STORAGE_RECOVERY_SECRET: Label =
    Label("Phrase de passe ou ancienne clé", "Passphrase or old key");
pub(crate) const STORAGE_RECOVERY_ACK: Label = Label(
    "Je comprends que l'ancienne clé ne fonctionnera plus.",
    "I understand that the old key will stop working.",
);
pub(crate) const STORAGE_RECOVERY_BACK: Label = Label("Retour au stockage", "Back to storage");
pub(crate) const RECOVERY_NOT_ENCRYPTED: Label = Label(
    "Cette mémoire n'est pas chiffrée.",
    "This memory is not encrypted.",
);
pub(crate) const RECOVERY_SECRET_INVALID: Label = Label(
    "Phrase de passe ou clé de récupération incorrecte.",
    "Incorrect passphrase or recovery key.",
);
pub(crate) const RECOVERY_NEW_KEY: Label =
    Label("Nouvelle clé de récupération", "New recovery key");
pub(crate) const PROVIDER_CONNECTED: Label = Label("connecté", "connected");
pub(crate) const PROVIDER_UNVERIFIED: Label = Label("non vérifié", "unverified");
pub(crate) const PROVIDER_ERROR: Label = Label("en erreur", "error");
pub(crate) const PROVIDER_UNKNOWN: Label = Label("inconnu", "unknown");
pub(crate) const PROVIDER_FAILED_CHECK: Label = Label(
    "Le test du fournisseur a échoué.",
    "The provider test failed.",
);
pub(crate) const PROVIDER_TEST: Label = Label("Tester", "Test");
pub(crate) const PROVIDER_DELETE: Label = Label("Supprimer", "Delete");
pub(crate) const PROVIDER_SAVING: Label = Label("Enregistrement…", "Saving…");
pub(crate) const PROVIDER_WAITING: Label = Label(
    "La liste des modèles se charge dès que l'adresse et la clé sont saisies.",
    "Enter the service address and API key to load available models.",
);
pub(crate) const PROVIDER_LOADING: Label =
    Label("Lecture des modèles en cours…", "Loading models…");
pub(crate) const PROVIDER_MODELS_PREFIX: Label =
    Label("Connexion vérifiée : ", "Connection verified: ");
pub(crate) const PROVIDER_MODELS_SUFFIX: Label = Label(
    " modèle(s). Choisissez dans la liste ou saisissez un nom.",
    " model(s). Choose one from the list or enter a name.",
);
pub(crate) const PROVIDER_ENTER_MODEL: Label = Label(
    " Vous pouvez saisir le nom du modèle à la main.",
    " You can enter the model name manually.",
);
pub(crate) const PROVIDER_SESSION_EXPIRED: Label = Label(
    "Session expirée : rechargez la page et reconnectez-vous.",
    "Session expired. Reload the page and sign in again.",
);
pub(crate) const PROVIDER_NO_RESPONSE: Label =
    Label("Le serveur n'a pas répondu.", "The server did not respond.");
pub(crate) const PROVIDER_TESTING: Label = Label("Test en cours…", "Testing…");
pub(crate) const PROVIDER_MODEL_COUNT: Label = Label(" modèle(s)", " model(s)");
pub(crate) const PROVIDER_HEADING: Label = Label("Fournisseurs d'IA", "AI providers");
pub(crate) const PROVIDER_ERROR_TITLE: Label = Label("Fournisseur d’IA", "AI provider");
pub(crate) const PROVIDER_HELP: Label = Label("Utilisés par le ménage automatique et, plus tard, par d'autres fonctions. La clé est chiffrée sur l'instance et n'est jamais réaffichée.", "Automatic cleanup uses these providers. Other features will use them later. The server encrypts the key and never shows it again.");
pub(crate) const PROVIDER_CONFIGURED: Label = Label("Configurés", "Configured providers");
pub(crate) const PROVIDER_TABLE: Label = Label("Tableau", "Provider table");
pub(crate) const PROVIDER_ADDRESS_LABEL: Label = Label("Adresse du service", "Service address");
pub(crate) const PROVIDER_ADDRESS_EXAMPLE: Label =
    Label("https://exemple.tld/v1", "https://example.tld/v1");
pub(crate) const PROVIDER_LAST_ERROR: Label = Label("Dernière erreur", "Last error");
pub(crate) const PROVIDER_ACTIONS: Label = Label("Actions", "Actions");
pub(crate) const PROVIDER_ADD: Label = Label("Ajouter un fournisseur", "Add a provider");
pub(crate) const PROVIDER_NAME_EXAMPLE: Label = Label("Mon fournisseur", "My provider");
pub(crate) const PROVIDER_KIND: Label = Label("Type de service", "Service type");
pub(crate) const PROVIDER_KIND_AUTO: Label = Label("Détection automatique", "Automatic detection");
pub(crate) const PROVIDER_KIND_OPENAI: Label = Label("Compatible OpenAI", "OpenAI-compatible");
pub(crate) const PROVIDER_CHOOSE_MODEL: Label = Label(
    "Choisir dans la liste ou saisir un nom",
    "Choose from the list or enter a name",
);
pub(crate) const PROVIDER_ADDRESS: Label = Label("Adresse", "Address");
pub(crate) const PROVIDER_NAME: Label = Label("Nom", "Name");
pub(crate) const PROVIDER_MODEL: Label = Label("Modèle", "Model");
pub(crate) const PROVIDER_STATE: Label = Label("État", "Status");
pub(crate) const PROVIDER_SAVE: Label = Label("Enregistrer", "Save");
pub(crate) const PROVIDER_CANCEL: Label = Label("Annuler", "Cancel");
pub(crate) const PROVIDER_NOT_SAVED: Label = Label(
    "Le fournisseur n'a pas été enregistré",
    "The provider could not be saved",
);
pub(crate) const PROVIDER_NOT_SAVED_HELP: Label = Label(
    "Rien n'a été conservé. Vous pouvez corriger et recommencer.",
    "Nothing was saved. Check the details and try again.",
);
pub(crate) const PROVIDER_RETURN: Label = Label("Retour aux fournisseurs", "Back to providers");
pub(crate) const PROVIDER_KEY_INVALID: Label = Label(
    "La clé est vide ou contient un caractère interdit.",
    "The key is empty or contains an invalid character.",
);
pub(crate) const PROVIDER_CHECK_INTERRUPTED: Label = Label(
    "La vérification a été interrompue. Réessayez.",
    "The check was interrupted. Try again.",
);
pub(crate) const PROVIDER_FIELDS_REQUIRED: Label = Label(
    "Donnez un nom, une clé et un modèle.",
    "Enter a name, API key and model.",
);
pub(crate) const PROVIDER_ENCRYPTION_ERROR: Label = Label("La clé n'a pas pu être chiffrée sur le serveur. L'incident est journalisé ; prévenez l'administrateur.", "The server could not encrypt the key. The incident has been logged. Tell your administrator.");
pub(crate) const PROVIDER_STORAGE_ERROR: Label = Label("Le magasin est momentanément occupé ou indisponible. L'incident est journalisé ; réessayez dans un instant.", "Storage is temporarily busy or unavailable. The incident has been logged. Try again in a moment.");
pub(crate) const PROVIDER_NOT_FOUND: Label =
    Label("Fournisseur introuvable.", "Provider not found.");
pub(crate) const PROVIDER_KEY_REJECTED: Label = Label(
    "Le serveur refuse cette clé (HTTP {code}). Vérifiez la clé et l'adresse.",
    "The server rejected this key (HTTP {code}). Check the key and service address.",
);
pub(crate) const PROVIDER_MODELS_FAILED: Label = Label(
    "La liste des modèles n'a pas pu être lue.",
    "Could not load the model list.",
);
pub(crate) const PROVIDER_INVALID_ADDRESS: Label = Label(
    "L'adresse du service n'est pas valide.",
    "Enter a valid service address starting with https:// (or http:// for a local service).",
);
pub(crate) const PASSWORD_CHOOSE: Label =
    Label("Choisissez votre mot de passe", "Choose your password");
pub(crate) const PASSWORD_HELP: Label = Label("Il ouvre le site. La clé d'accès ne sert plus qu'aux assistants.", "Use it to sign in to the site. The API key only works with assistants once your password is set.");
pub(crate) const PASSWORD_CURRENT_IF_SET: Label = Label(
    "Mot de passe actuel (si un mot de passe existe déjà)",
    "Current password (if you already have one)",
);
pub(crate) const PASSWORD_TITLE: Label = Label("Mot de passe", "Password");
pub(crate) const PASSWORD_TOO_SHORT: Label = Label(
    "Le mot de passe doit faire au moins 10 caractères.",
    "The password must be at least 10 characters long.",
);
pub(crate) const PASSWORD_MISMATCH: Label = Label(
    "Les deux mots de passe ne correspondent pas.",
    "The passwords do not match.",
);
pub(crate) const PASSWORD_CURRENT_INCORRECT: Label = Label(
    "Mot de passe actuel incorrect.",
    "Incorrect current password.",
);
pub(crate) const UNLOCK_TITLE: Label = Label("Mémoire verrouillée", "Memory locked");
pub(crate) const UNLOCK_HELP: Label = Label("Cette mémoire est chiffrée. Entrez la phrase de passe ou la clé de récupération pour la déverrouiller.", "Enter the passphrase or recovery key to unlock this encrypted memory.");
pub(crate) const UNLOCK_SECRET: Label = Label(
    "Phrase de passe ou clé de récupération",
    "Passphrase or recovery key",
);
pub(crate) const UNLOCK_BUTTON: Label = Label("Déverrouiller", "Unlock");
pub(crate) const UNLOCK_ACCOUNT: Label = Label("Compte :", "Account:");
pub(crate) const UNLOCK_FAILED: Label = Label(
    "Impossible d'ouvrir la mémoire avec cette clé.",
    "Could not open this memory with that key.",
);
pub(crate) const ACCOUNT_RECOVERY_CODES_HELP: Label = Label(
    "Dix codes à usage unique. Chacun remplace votre mot de passe une seule fois.",
    "Ten one-time codes. Each one can replace your password once.",
);
pub(crate) const ACCOUNT_RECOVERY_BACK: Label = Label("Retour au compte", "Back to account");
pub(crate) const ACCOUNT_RECOVERY_FILE: Label = Label(
    "Scribe — codes de récupération\nCompte : {account}\n\n{codes}",
    "Scribe recovery codes\nAccount: {account}\n\n{codes}",
);
pub(crate) const ADMIN_REQUIRED: Label = Label(
    "Cette page est réservée aux administrateurs",
    "This page is for administrators",
);
pub(crate) const ADMIN_REQUIRED_HELP: Label = Label("Votre compte n'a pas accès à cette partie du site. Si vous en avez besoin, demandez à la personne qui administre cette instance de vous donner les droits d'administration.", "Your account does not have access to this part of the site. If you need access, ask your administrator to grant it.");
pub(crate) const BACK_MEMORY: Label = Label("Retour à ma mémoire", "Back to my memory");

pub(crate) const NAV_OVERVIEW: Label = Label("Vue d'ensemble", "Overview");
pub(crate) const NAV_ADMIN_RULES: Label = Label("Règles d'administration", "Administration rules");
pub(crate) const NAV_CREDENTIALS: Label = Label("Identifiants", "Credentials");
pub(crate) const NAV_PASSKEY: Label = Label("Clé d'accès", "Passkey");
pub(crate) const ACCOUNT_INVALID_EMAIL: Label = Label(
    "Cette adresse e-mail n'est pas valide.",
    "Enter a valid email address.",
);
pub(crate) const ACCOUNT_PASSWORD_REQUIRED: Label = Label(
    "Définissez d'abord un mot de passe pour ce compte.",
    "Set a password for this account first.",
);
pub(crate) const ACCOUNT_PASSWORD_TOO_SHORT: Label = Label(
    "Le nouveau mot de passe doit faire au moins 10 caractères.",
    "The new password must be at least 10 characters long.",
);
pub(crate) const ONBOARDING_KEY_HEADING: Label = Label("Votre clé d'accès", "Your access key");
pub(crate) const ONBOARDING_KEY_DOWNLOAD: Label = Label("Le fichier a été téléchargé automatiquement. Cette clé ne sera plus jamais affichée : gardez ce fichier dans votre gestionnaire de mots de passe.", "Scribe downloaded the file and will only display this key once. Keep the file in your password manager.");
pub(crate) const ONBOARDING_INVALID_ACCOUNT: Label = Label(
    "Nom de compte invalide : lettres minuscules, chiffres, point, tiret, 2 à 41 caractères.",
    "Enter an account name of 2 to 41 characters using lowercase letters, digits, dots or hyphens.",
);
pub(crate) const ONBOARDING_ACK_REQUIRED: Label = Label(
    "Il faut confirmer que cet ordinateur doit rester allumé.",
    "Confirm that this computer must stay on.",
);
pub(crate) const ONBOARDING_HAS_OWNER: Label = Label(
    "Cette instance a déjà un propriétaire.",
    "This instance already has an owner.",
);
pub(crate) const ONBOARDING_ACCOUNT_TAKEN: Label = Label(
    "Ce nom de compte est déjà pris.",
    "This account name is already in use.",
);
pub(crate) const ONBOARDING_PROTECTED: Label = Label("Installation protégée", "Protected setup");
pub(crate) const ONBOARDING_READY: Label = Label("C'est prêt.", "Setup complete.");
pub(crate) const ONBOARDING_OPEN_MEMORY: Label = Label("Ouvrir ma mémoire", "Open my memory");
pub(crate) const ONBOARDING_OWNER: Label = Label(
    "Votre compte <strong>{account}</strong> est le propriétaire de ce Scribe.",
    "Your account <strong>{account}</strong> owns this Scribe.",
);
pub(crate) const ONBOARDING_WELCOME: Label = Label("Bienvenue", "Welcome");
pub(crate) const LOCULUS_SIGN_IN_TITLE: Label = Label("Connexion Loculus", "Loculus sign-in");
pub(crate) const LOCULUS_SIGN_IN_FAILED: Label = Label("Connexion impossible", "Could not sign in");
pub(crate) const LOCULUS_DISABLED: Label = Label(
    "La connexion par Loculus n'est pas activée.",
    "Loculus sign-in is disabled.",
);
pub(crate) const LOCULUS_BUSY: Label = Label(
    "Trop de connexions en cours. Réessayez dans un instant.",
    "Too many sign-ins in progress. Try again in a moment.",
);
pub(crate) const LOCULUS_CANCELLED: Label = Label(
    "La connexion a été refusée ou annulée.",
    "Sign-in was declined or cancelled.",
);
pub(crate) const LOCULUS_INCOMPLETE: Label = Label(
    "Réponse incomplète.",
    "The sign-in response was incomplete.",
);
pub(crate) const LOCULUS_SESSION_MISSING: Label = Label(
    "Session de connexion introuvable. Recommencez.",
    "Sign-in session not found. Start again.",
);
pub(crate) const LOCULUS_SESSION_EXPIRED: Label = Label(
    "Session de connexion expirée. Recommencez.",
    "Sign-in session expired. Start again.",
);
pub(crate) const LOCULUS_CREATE_FAILED: Label =
    Label("Création impossible.", "Could not create your memory.");
pub(crate) const LOCULUS_CONTINUE_LINK: Label = Label(
    "Si rien ne se passe, <a href=\"{url}\">continuez ici</a>.",
    "If nothing happens, <a href=\"{url}\">continue here</a>.",
);
pub(crate) const LOCULUS_SUCCESS: Label = Label("Connexion réussie", "Sign-in successful");
pub(crate) const LOCULUS_SIGNED_IN: Label = Label(
    "Vous êtes connecté avec Loculus, votre connexion unique. Poursuite en cours…",
    "You have signed in with Loculus. Continuing…",
);
pub(crate) const LOCULUS_MEMORY_READY: Label =
    Label("Votre mémoire est prête", "Your memory is ready");
pub(crate) const LOCULUS_MEMORY_CREATED: Label = Label(
    "Votre mémoire Loculus Scribe est créée. Poursuite en cours…",
    "Your Loculus Scribe memory is ready. Continuing…",
);
pub(crate) const LOCULUS_CREATE: Label =
    Label("Créer ma mémoire Loculus Scribe", "Create my Loculus Scribe memory");
pub(crate) const LOCULUS_NO_MEMORY: Label = Label(
    "Vous êtes connecté avec Loculus, mais vous n'avez pas encore de mémoire Loculus Scribe.",
    "You have signed in with Loculus. You do not have a Loculus Scribe memory yet.",
);
pub(crate) const LOCULUS_MEMORY_DESCRIPTION: Label = Label("Loculus Scribe est votre mémoire personnelle : vos applications et votre IA peuvent y lire ou y ajouter des informations, avec votre accord.", "Loculus Scribe is your personal memory. With your permission, your apps and AI can read or add information there.");
pub(crate) const LOCULUS_NOT_NOW: Label = Label("Pas maintenant", "Not now");
pub(crate) const LOCULUS_NOT_CREATED: Label = Label("Rien n'a été créé", "No memory created");
pub(crate) const LOCULUS_RETURN_LATER: Label = Label(
    "Vous pouvez revenir quand vous le souhaitez : votre compte Loculus reste intact.",
    "You can come back at any time using your Loculus account.",
);

// --- Aide ---
pub(crate) const HELP_TITLE: Label = Label("Aide", "Help");
pub(crate) const HELP_STORAGE_LABEL: Label = Label("stockage", "storage");
pub(crate) const HELP_STATE_LABEL: Label = Label("état", "state");
pub(crate) const HELP_AVAILABLE: Label = Label("disponible", "available");
pub(crate) const HELP_LOCKED: Label = Label("verrouillée", "locked");
pub(crate) const HELP_UNKNOWN: Label = Label("inconnu", "unknown");
pub(crate) const HELP_BRANCH_HEADING: Label =
    Label("Brancher un assistant", "Connecting an assistant");
pub(crate) const HELP_BRANCH_TEXT: Label = Label(
    "Les étapes pour relier Claude, ChatGPT ou un autre assistant à votre mémoire sont dans le tutoriel",
    "The steps to connect Claude, ChatGPT or another assistant to your memory are in the tutorial",
);
pub(crate) const HELP_BRANCH_LINK: Label =
    Label("Brancher Scribe à votre IA", "Connect Scribe to your AI");
pub(crate) const HELP_FOOTER: Label = Label(
    "Tout reste sur cette instance. Aucun secret n'apparaît sur cette page.",
    "Everything stays on this instance. No secret appears on this page.",
);
pub(crate) const HELP_ADMIN_ONLY: Label = Label(
    "Les guides d'administration (sauvegarde, mise à jour, migration) sont réservés aux administrateurs.",
    "Administration guides (backup, update, migration) are reserved for administrators.",
);

// --- Tables, Tableaux de bord, Connexions, Transcription : les pages qui
// --- restaient figées dans une langue quelle que soit celle de l'utilisateur.

// Tables (/app/bases)
pub(crate) const TABLES_EMPTY: Label = Label(
    "Aucune base pour l'instant. Une base range des données en lignes et en colonnes ; elle se crée depuis votre assistant (voir Connexions pour le brancher).",
    "No tables yet. A table keeps data in rows and columns; it is created from your assistant (see Connections to connect one).",
);
pub(crate) const TABLES_ROW_ONE: Label = Label("{count} ligne", "{count} row");
pub(crate) const TABLES_ROW_MANY: Label = Label("{count} lignes", "{count} rows");
pub(crate) const TABLES_UPDATED: Label = Label("modifiée le {date}", "updated {date}");

// Tableaux de bord (/app/dashboards)
pub(crate) const TASKS: Label = Label("Tâches", "Tasks");
pub(crate) const TASKS_TO_DO: Label = Label("À faire", "To do");
pub(crate) const TASKS_DOING: Label = Label("En cours", "Doing");
pub(crate) const TASKS_TO_CHECK: Label = Label("À contrôler", "To check");
pub(crate) const TASKS_DONE: Label = Label("Fait", "Done");
pub(crate) const TASKS_NONE: Label = Label("Aucune tâche", "No task");
pub(crate) const TASKS_BLOCKED: Label = Label("Bloquée", "Blocked");
pub(crate) const TASKS_WAITING: Label = Label("Attend une autre tâche", "Waiting on another task");
pub(crate) const TASKS_PRIORITY: Label = Label("Prioritaire", "Priority");
pub(crate) const TASKS_MOVE: Label = Label("Déplacer", "Move");
pub(crate) const TASKS_MOVE_TO: Label = Label("Déplacer vers", "Move to");
pub(crate) const TASKS_MOVED: Label = Label("Tâche déplacée", "Task moved");
pub(crate) const TASKS_COL_TITLE: Label = Label("Titre", "Title");
pub(crate) const TASKS_COL_STATE: Label = Label("État", "State");
pub(crate) const TASKS_COL_FOLDER: Label = Label("Dossier", "Folder");
pub(crate) const TASKS_COL_WHO: Label = Label("Attribuée à", "Assigned to");
pub(crate) const TASKS_COL_DUE: Label = Label("Échéance", "Due");
pub(crate) const TASKS_COL_PRIORITY: Label = Label("Priorité", "Priority");
pub(crate) const TASKS_COL_UPDATED: Label = Label("Mise à jour", "Updated");
pub(crate) const TASKS_ONE: Label = Label("Tâche", "Task");
pub(crate) const TASKS_ADD: Label = Label("Ajouter", "Add");
pub(crate) const TASKS_ALL: Label = Label("Tout", "All");
pub(crate) const TASKS_NO_FOLDER: Label = Label("Sans dossier", "No folder");
pub(crate) const TASKS_ADDED: Label = Label("Tâche ajoutée", "Task added");
pub(crate) const TASKS_BAD_TITLE: Label = Label("Titre vide ou trop long.", "Title is empty or too long.");
pub(crate) const TASKS_COLUMN: Label = Label("Colonne", "Column");
pub(crate) const TASKS_BOARD_LINK: Label = Label("Voir le tableau", "Open the board");
pub(crate) const TASKS_RESULT: Label = Label("Résultat", "Result");
pub(crate) const TASKS_RESULT_SAVED: Label = Label("Résultat enregistré", "Result saved");
pub(crate) const TASKS_SAVE: Label = Label("Enregistrer", "Save");
pub(crate) const TASKS_EDIT: Label = Label("Modifier le résultat", "Edit the result");
pub(crate) const TASKS_VERSION: Label = Label("Version livrée", "Delivered version");
pub(crate) const TASKS_PROOF: Label = Label("Preuve", "Proof");
pub(crate) const TASKS_COMMENTS: Label = Label("Commentaires", "Comments");
pub(crate) const TASKS_EVERY_DAY: Label = Label("Chaque jour", "Every day");
pub(crate) const TASKS_EVERY_WEEK: Label = Label("Chaque semaine", "Every week");
pub(crate) const TASKS_EVERY_MONTH: Label = Label("Chaque mois", "Every month");
pub(crate) const TASKS_MORE: Label = Label(
    "Toutes les tâches ne sont pas montrées ici.",
    "Not all tasks are shown here.",
);
pub(crate) const TASKS_ONE_COMMENT: Label = Label("Commentaire", "Comment");
pub(crate) const TASKS_YOUR_COMMENT: Label = Label("Votre commentaire", "Your comment");
pub(crate) const TASKS_SEND_COMMENT: Label = Label("Commenter", "Comment");
pub(crate) const TASKS_COMMENTED: Label = Label("Commentaire ajouté", "Comment added");
pub(crate) const TASKS_BAD_TEXT: Label = Label("Texte vide ou trop long.", "Text is empty or too long.");
pub(crate) const DASH_APPLICATION: Label = Label("application", "app");
pub(crate) const DASH_UPDATED: Label = Label("mis à jour le {date}", "updated {date}");
pub(crate) const DASH_UNREADABLE: Label = Label("Tableau de bord illisible", "Unreadable dashboard");
pub(crate) const DASH_EMPTY: Label = Label(
    "Aucun tableau de bord pour l'instant. Ils se créent depuis votre assistant (voir Connexions pour le brancher).",
    "No dashboards yet. They are created from your assistant (see Connections to connect one).",
);

// Connexions (/connexions)
pub(crate) const CONN_INTRO: Label = Label(
    "Connectez un assistant pour qu'il lise et écrive dans votre mémoire, en votre nom.",
    "Connect an assistant so it reads and writes in your memory, on your behalf.",
);
pub(crate) const CONN_GUIDES: Label = Label("Guides pas à pas", "Step-by-step guides");
pub(crate) const CONN_REVOKED_FLASH: Label = Label(
    "Accès retiré. L'application ne peut plus lire ni écrire votre mémoire.",
    "Access removed. The application can no longer read or write your memory.",
);

// La liste des assistants et leurs guides
pub(crate) const AST_CONNECTED: Label = Label("Connecté", "Connected");
pub(crate) const AST_CONNECTED_MANY: Label = Label("{count} connectées", "{count} connected");
pub(crate) const AST_CONNECTIONS: Label = Label("{count} connexions", "{count} connections");
pub(crate) const AST_MANAGE: Label = Label("Gérer", "Manage");
pub(crate) const AST_CONFIGURE: Label = Label("Configurer", "Set up");
pub(crate) const AST_CONNECT: Label = Label("Connecter", "Connect");
pub(crate) const AST_ABOUT: Label = Label(
    "L'assistant lit et écrit dans votre mémoire, en votre nom et selon les droits que vous lui donnez.",
    "The assistant reads and writes in your memory, on your behalf and with the rights you give it.",
);
pub(crate) const AST_ON_COMPUTER: Label = Label(
    "À faire sur votre ordinateur : ouvrez-y cette page.",
    "Do this on your computer: open this page there.",
);
pub(crate) const AST_ADD_OTHER: Label =
    Label("Connecter une autre application", "Connect another application");
pub(crate) const AST_ADD_ANOTHER: Label =
    Label("Ajouter une autre connexion", "Add another connection");
pub(crate) const AST_CONNECT_APP: Label =
    Label("Connecter une application", "Connect an application");
pub(crate) const AST_CONNECT_NAME: Label = Label("Connecter {name}", "Connect {name}");
pub(crate) const AST_OTHER_APP: Label = Label("Autre application", "Other application");
pub(crate) const AST_DETAIL_CLAUDE: Label = Label("Web, ordinateur et mobile", "Web, desktop and mobile");
pub(crate) const AST_DETAIL_CHATGPT: Label = Label("À ajouter depuis le web", "Added from the web");
pub(crate) const AST_DETAIL_MISTRAL: Label =
    Label("Vibe, sur le web ou en ligne de commande", "Vibe, on the web or from the command line");
pub(crate) const AST_DETAIL_GEMINI: Label =
    Label("Sur le web ou en ligne de commande", "On the web or from the command line");
pub(crate) const AST_DETAIL_COMPUTER: Label = Label("Sur ordinateur", "On your computer");
pub(crate) const AST_DETAIL_OTHER: Label = Label("Autres applications", "Other applications");
pub(crate) const AST_DAY_TODAY: Label = Label("aujourd'hui", "today");
pub(crate) const AST_DAY_YESTERDAY: Label = Label("hier", "yesterday");
pub(crate) const AST_DAY_DAYS: Label = Label("il y a {days} jours", "{days} days ago");
pub(crate) const AST_DAY_ON: Label = Label("le {date}", "on {date}");
pub(crate) const AST_USED: Label = Label("Utilisé {when}", "Used {when}");
pub(crate) const AST_NOT_USED: Label = Label("Pas encore utilisé", "Not used yet");
pub(crate) const AST_RIGHTS: Label = Label("Droits : {scopes}", "Rights: {scopes}");
pub(crate) const AST_CONNECTED_ON: Label = Label("Connecté {created} · {used}", "Connected {created} · {used}");
pub(crate) const AST_REMOVE_ACCESS: Label = Label("Retirer l'accès", "Remove access");
pub(crate) const AST_REMOVE_ACCESS_OF: Label =
    Label("Retirer l'accès de {name}", "Remove {name}'s access");
pub(crate) const AST_CLOSE: Label = Label("Fermer", "Close");
pub(crate) const AST_NEW_TAB: Label = Label("(nouvel onglet)", "(new tab)");

// Les guides de branchement, fenêtre par fenêtre
pub(crate) const GUIDE_AUTHORIZE: Label = Label(
    "Quand Scribe s'ouvre, cochez les droits à donner, puis <strong>Autoriser</strong>.",
    "When Scribe opens, tick the rights to grant, then <strong>Allow</strong>.",
);
pub(crate) const GUIDE_UNREACHABLE: Label = Label(
    "{name} se connecte depuis internet et ne peut pas joindre <code>{address}</code>. Ouvrez Scribe par une adresse publique en https sur le port 443.",
    "{name} connects from the internet and cannot reach <code>{address}</code>. Open Scribe at a public https address on port 443.",
);
pub(crate) const GUIDE_SEE_GUIDE: Label = Label("Voir le guide", "See the guide");
pub(crate) const GUIDE_COPY_ADDRESS: Label = Label("Copiez l'adresse.", "Copy the address.");
pub(crate) const GUIDE_COPY_COMMAND: Label =
    Label("Copiez cette commande et lancez-la dans un terminal.", "Copy this command and run it in a terminal.");
pub(crate) const GUIDE_ADD_CLAUDE: Label = Label("Ajouter à Claude", "Add to Claude");
pub(crate) const GUIDE_ADD_VSCODE: Label = Label("Ajouter à VS Code", "Add to VS Code");
pub(crate) const GUIDE_OPEN_CHATGPT: Label = Label("Ouvrir ChatGPT", "Open ChatGPT");
pub(crate) const GUIDE_CLAUDE_STEP_1: Label = Label(
    "Cliquez sur <strong>Ajouter à Claude</strong>. Claude s'ouvre avec l'adresse déjà remplie : cliquez sur <strong>Continuer</strong>.",
    "Click <strong>Add to Claude</strong>. Claude opens with the address already filled in: click <strong>Continue</strong>.",
);
pub(crate) const GUIDE_CLAUDE_STEP_2: Label = Label(
    "Gardez la connexion par <strong>OAuth</strong>. Si Claude demande le type d'inscription, prenez l'inscription automatique (<strong>DCR</strong>). Cliquez sur <strong>Ajouter</strong>, puis connectez-vous si Claude le propose.",
    "Keep the <strong>OAuth</strong> connection. If Claude asks for the registration type, take automatic registration (<strong>DCR</strong>). Click <strong>Add</strong>, then sign in if Claude offers it.",
);
pub(crate) const GUIDE_CLAUDE_NOTE: Label = Label(
    "Offre gratuite : un seul connecteur personnalisé. En équipe, un propriétaire l'ajoute d'abord pour tous ; chacun se connecte ensuite avec son compte.",
    "Free plan: one custom connector. In a team, an owner adds it first for everyone; each person then connects with their own account.",
);
pub(crate) const GUIDE_CHATGPT_STEP_2: Label = Label(
    "Ouvrez ChatGPT, cliquez sur <strong>+</strong>, puis <strong>Add custom MCP server</strong>.",
    "Open ChatGPT, click <strong>+</strong>, then <strong>Add custom MCP server</strong>.",
);
pub(crate) const GUIDE_CHATGPT_STEP_3: Label = Label(
    "Donnez le nom Scribe, collez l'adresse dans <strong>Server URL</strong> et choisissez <strong>OAuth</strong>.",
    "Give it the name Scribe, paste the address in <strong>Server URL</strong> and choose <strong>OAuth</strong>.",
);
pub(crate) const GUIDE_CHATGPT_STEP_4: Label = Label(
    "Acceptez l'avertissement, cliquez sur <strong>Create as a plugin</strong>, puis installez-le.",
    "Accept the warning, click <strong>Create as a plugin</strong>, then install it.",
);
pub(crate) const GUIDE_MISTRAL_WEB_HEADING: Label =
    Label("Sur le web (Vibe, mode Work)", "On the web (Vibe, Work mode)");
pub(crate) const GUIDE_MISTRAL_NOTE: Label = Label(
    "L'ajout est réservé à l'administrateur : en offre gratuite ou Pro, c'est le titulaire du compte. Mistral détecte tout seul la connexion OAuth.",
    "Adding is reserved for the administrator: on the free or Pro plan, that is the account holder. Mistral detects the OAuth connection by itself.",
);
pub(crate) const GUIDE_MISTRAL_CLI_HEADING: Label =
    Label("En ligne de commande (Vibe)", "From the command line (Vibe)");
pub(crate) const GUIDE_MISTRAL_STEP_2: Label = Label(
    "Ouvrez la page <strong>Connectors</strong> de Mistral, cliquez sur <strong>+ Add Connector</strong>, puis sur l'onglet <strong>Custom MCP Connector</strong>.",
    "Open the <strong>Connectors</strong> page of Mistral, click <strong>+ Add Connector</strong>, then the <strong>Custom MCP Connector</strong> tab.",
);
pub(crate) const GUIDE_MISTRAL_STEP_3: Label = Label(
    "Nommez-le <code>scribe</code> (sans espace), collez l'adresse dans <strong>Server URL</strong> et cliquez sur <strong>Connect</strong>.",
    "Name it <code>scribe</code> (no spaces), paste the address in <strong>Server URL</strong> and click <strong>Connect</strong>.",
);
pub(crate) const GUIDE_MISTRAL_UNREACHABLE: Label = Label(
    "Le mode Work se connecte depuis internet et ne peut pas joindre <code>{address}</code>. Ouvrez Scribe par une adresse publique en https sur le port 443, ou passez par la ligne de commande ci-dessous.",
    "Work mode connects from the internet and cannot reach <code>{address}</code>. Open Scribe at a public https address on port 443, or use the command line below.",
);
pub(crate) const GUIDE_MISTRAL_CLI_STEP: Label = Label(
    "Copiez cette commande et lancez-la dans un terminal : le navigateur s'ouvre.",
    "Copy this command and run it in a terminal: the browser opens.",
);
pub(crate) const GUIDE_MISTRAL_DOC: Label =
    Label("Documentation de Mistral", "Mistral documentation");
pub(crate) const GUIDE_VIBE_DOC: Label =
    Label("Documentation de Vibe CLI", "Vibe CLI documentation");
pub(crate) const GUIDE_GEMINI_WEB_HEADING: Label =
    Label("Sur le web (gemini.google.com)", "On the web (gemini.google.com)");
pub(crate) const GUIDE_GEMINI_NOTE_1: Label = Label(
    "Les applications personnalisées sont réservées aux personnes majeures situées aux États-Unis, avec un compte Google personnel, en anglais.",
    "Custom apps are reserved for adults in the United States, with a personal Google account, in English.",
);
pub(crate) const GUIDE_GEMINI_NOTE_2: Label = Label(
    "L'adresse de retour de Google n'est pas documentée : le rattachement à <strong>gemini.google.com</strong> est une hypothèse non vérifiée, à contrôler lors du premier branchement réel. Si la connexion atterrit dans « Autre application », cette limite est attendue.",
    "Google's return address is not documented: the link to <strong>gemini.google.com</strong> is an unverified assumption, to be checked at the first real connection. If the connection lands under \"Other application\", that limit is expected.",
);
pub(crate) const GUIDE_GEMINI_CLI_HEADING: Label =
    Label("En ligne de commande (Gemini CLI)", "From the command line (Gemini CLI)");
pub(crate) const GUIDE_GEMINI_STEP_2: Label = Label(
    "Sur <strong>gemini.google.com</strong>, ouvrez <strong>Settings</strong>, puis <strong>Connected Apps</strong>.",
    "On <strong>gemini.google.com</strong>, open <strong>Settings</strong>, then <strong>Connected Apps</strong>.",
);
pub(crate) const GUIDE_GEMINI_STEP_3: Label = Label(
    "Sous <strong>Custom apps</strong>, choisissez <strong>Add a custom app</strong>, collez l'adresse, puis suivez les écrans.",
    "Under <strong>Custom apps</strong>, choose <strong>Add a custom app</strong>, paste the address, then follow the screens.",
);
pub(crate) const GUIDE_GEMINI_UNREACHABLE: Label = Label(
    "Gemini se connecte depuis internet et ne peut pas joindre <code>{address}</code>. Ouvrez Scribe par une adresse publique en https sur le port 443, ou passez par la ligne de commande ci-dessous.",
    "Gemini connects from the internet and cannot reach <code>{address}</code>. Open Scribe at a public https address on port 443, or use the command line below.",
);
pub(crate) const GUIDE_GEMINI_CLI_STEP_2: Label = Label(
    "Puis, dans Gemini CLI, authentifiez le serveur :",
    "Then, in Gemini CLI, authenticate the server:",
);
pub(crate) const GUIDE_GOOGLE_DOC: Label =
    Label("Documentation de Google", "Google documentation");
pub(crate) const GUIDE_GEMINI_CLI_DOC: Label =
    Label("Documentation de Gemini CLI", "Gemini CLI documentation");
pub(crate) const GUIDE_VSCODE_STEP_1: Label = Label(
    "Cliquez sur <strong>Ajouter à VS Code</strong>. L'éditeur doit être installé sur cet appareil.",
    "Click <strong>Add to VS Code</strong>. The editor must be installed on this device.",
);
pub(crate) const GUIDE_VSCODE_STEP_2: Label = Label(
    "Dans VS Code, confirmez l'installation du serveur Scribe, puis démarrez-le.",
    "In VS Code, confirm the Scribe server installation, then start it.",
);
pub(crate) const GUIDE_OTHER_NO_PAGE: Label = Label(
    "L'application ne sait pas ouvrir cette page d'autorisation ? Donnez-lui une clé avec la même adresse.",
    "The application cannot open this authorization page? Give it a key with the same address.",
);
pub(crate) const GUIDE_OTHER_STEP_1: Label = Label(
    "Ajoutez un serveur MCP (ou « connecteur personnalisé ») avec cette adresse.",
    "Add an MCP server (or a \"custom connector\") with this address.",
);
pub(crate) const GUIDE_NEW_KEY: Label = Label("Nouvelle clé", "New key");

// La section des clés (/connexions#cles-api et /account)
pub(crate) const KEYS_HEADING: Label =
    Label("Clés pour vos assistants", "Keys for your assistants");
pub(crate) const KEYS_INTRO: Label = Label(
    "Pour un script ou une application qui ne sait pas ouvrir la page d'autorisation. Une clé donne accès à votre mémoire et ne s'affiche qu'une fois.",
    "For a script or an application that cannot open the authorization page. A key grants access to your memory and is shown only once.",
);
pub(crate) const KEYS_NONE: Label = Label("Aucune clé active.", "No active key.");
pub(crate) const KEYS_HISTORY_ONE: Label =
    Label("Historique : {count} clé révoquée ou expirée", "History: {count} revoked or expired key");
pub(crate) const KEYS_HISTORY_MANY: Label =
    Label("Historique : {count} clés révoquées ou expirées", "History: {count} revoked or expired keys");
pub(crate) const KEYS_HISTORY_ARIA: Label =
    Label("Clés révoquées ou expirées", "Revoked or expired keys");
pub(crate) const KEYS_NAME: Label = Label("Nom", "Name");
pub(crate) const KEYS_ACCESS: Label = Label("Accès", "Access");
pub(crate) const KEYS_DATES: Label = Label("Dates", "Dates");
pub(crate) const KEYS_STATE: Label = Label("État", "State");
pub(crate) const KEYS_ACTIONS: Label = Label("Actions", "Actions");
pub(crate) const KEYS_REVOKED: Label = Label("révoquée", "revoked");
pub(crate) const KEYS_EXPIRED: Label = Label("expirée", "expired");
pub(crate) const KEYS_CREATED: Label = Label("Créée", "Created");
pub(crate) const KEYS_USED: Label = Label("Utilisée", "Used");
pub(crate) const KEYS_END: Label = Label("Fin", "End");
pub(crate) const KEYS_RENEW: Label = Label("Renouveler la clé", "Renew the key");
pub(crate) const KEYS_KEY: Label = Label("clé", "key");
pub(crate) const KEYS_MANAGE: Label = Label("Gérer", "Manage");
pub(crate) const KEYS_MANAGE_KEY: Label = Label("Gérer la clé {name}", "Manage the key {name}");
pub(crate) const KEYS_NEVER_USED: Label = Label("jamais utilisée", "never used");
pub(crate) const KEYS_USED_WHEN: Label = Label("utilisée {when}", "used {when}");
pub(crate) const KEYS_NO_END: Label = Label("sans date de fin", "no end date");
pub(crate) const KEYS_ENDS: Label = Label("fin {date}", "ends {date}");
pub(crate) const KEYS_END_DATE: Label = Label("Date de fin", "End date");
pub(crate) const KEYS_SET_END: Label = Label("Fixer la fin", "Set the end");
pub(crate) const KEYS_REVOKE: Label = Label("Révoquer", "Revoke");
pub(crate) const KEYS_DATE_PLACEHOLDER: Label = Label("jj/mm/aaaa", "dd/mm/yyyy");
pub(crate) const KEYS_FORM_NAME: Label = Label(
    "Nom de la clé <span class=\"muted\">(par exemple « Assistant du bureau », « Téléphone »)</span>",
    "Key name <span class=\"muted\">(for example \"Office assistant\", \"Phone\")</span>",
);
pub(crate) const KEYS_FORM_SEE: Label =
    Label("Ce que la clé peut voir", "What the key can see");
pub(crate) const KEYS_FORM_ALL: Label = Label("Toute ma mémoire", "All my memory");
pub(crate) const KEYS_FORM_SOME: Label =
    Label("Seulement certains espaces", "Only some spaces");
pub(crate) const KEYS_FORM_SUBS: Label =
    Label("Inclure aussi les sous-espaces", "Include sub-spaces too");
pub(crate) const KEYS_FORM_DO: Label = Label("Ce que la clé peut faire", "What the key can do");
pub(crate) const KEYS_FORM_RW: Label = Label("Lire et écrire", "Read and write");
pub(crate) const KEYS_FORM_RO: Label = Label("Lecture seule", "Read only");
pub(crate) const KEYS_FORM_ADMIN: Label = Label(
    "Clé d'administration (pour les outils d'exploitation du serveur, sans accès aux notes)",
    "Administration key (for server operations tools, without access to notes)",
);
pub(crate) const KEYS_FORM_VALIDITY: Label =
    Label("Durée de validité", "Validity period");
pub(crate) const KEYS_FORM_CREATE: Label = Label("Créer la clé", "Create the key");
pub(crate) const KEYS_ADMINISTRATION: Label = Label("Administration", "Administration");
pub(crate) const KEYS_HEALTH_DEPOSIT: Label =
    Label("Dépôt de relevés de bien-être", "Health readings deposit");
pub(crate) const KEYS_AND_WORKOUTS: Label = Label(" et de séances", " and workouts");
pub(crate) const KEYS_WHOLE_MEMORY: Label = Label("Toute la mémoire", "Whole memory");
pub(crate) const KEYS_READ_ONLY: Label = Label("Lecture seule · {count}", "Read-only · {count}");
pub(crate) const KEYS_SPACE_ONE: Label = Label("{count} espace", "{count} space");
pub(crate) const KEYS_SPACE_MANY: Label = Label("{count} espaces", "{count} spaces");
pub(crate) const KEYS_SCOPE_READ: Label = Label("lire", "read");
pub(crate) const KEYS_SCOPE_WRITE: Label = Label("écrire", "write");
pub(crate) const KEYS_SCOPE_DEPOSIT: Label = Label("déposer", "deposit");
pub(crate) const KEYS_SCOPE_HEALTH: Label =
    Label("déposer des relevés de bien-être", "deposit health readings");
pub(crate) const KEYS_SCOPE_HEALTH_SPACE: Label =
    Label("déposer des relevés de bien-être (espace {space})", "deposit health readings (space {space})");

// Transcription (/voice)
pub(crate) const TRANSCRIPTION: Label = Label("Transcription", "Transcription");
pub(crate) const VOICE_INTRO: Label = Label(
    "Chaque dépôt d'audio devient une note markdown horodatée. L'audio est supprimé après transcription, sauf si vous demandez de le garder.",
    "Every audio deposit becomes a timestamped markdown note. The audio is deleted after transcription, unless you ask to keep it.",
);
pub(crate) const VOICE_SAVED: Label =
    Label("Réglages de transcription enregistrés.", "Transcription settings saved.");
pub(crate) const VOICE_ENGINE: Label = Label("Moteur", "Engine");
pub(crate) const VOICE_ENGINE_LOCAL: Label =
    Label("Local (whisper sur ce serveur)", "Local (whisper on this server)");
pub(crate) const VOICE_ENGINE_REMOTE: Label =
    Label("Distant (compatible OpenAI)", "Remote (OpenAI-compatible)");
pub(crate) const VOICE_REMOTE_BASE: Label =
    Label("Adresse du moteur distant", "Remote engine address");
pub(crate) const VOICE_MODEL: Label = Label("Modèle distant", "Remote model");
pub(crate) const VOICE_LANG: Label = Label("Langue (code, ou auto)", "Language (code, or auto)");
pub(crate) const VOICE_VOCABULARY: Label = Label(
    "Vocabulaire personnel (mots séparés par des virgules)",
    "Personal vocabulary (words separated by commas)",
);
pub(crate) const VOICE_KEEP: Label =
    Label("Garder l'audio après transcription", "Keep the audio after transcription");
pub(crate) const VOICE_SAVE: Label = Label("Enregistrer", "Save");
pub(crate) const VOICE_KEYS_HEADING: Label = Label("Clés de dictée", "Dictation keys");
pub(crate) const VOICE_KEYS_INTRO: Label = Label(
    "Une clé de dictée permet à une application d'envoyer votre voix à ce serveur. Vous choisissez ce qu'elle peut faire. La clé n'est affichée qu'une seule fois, au moment de sa création.",
    "A dictation key lets an app send your voice to this server. You choose what it can do. The key is shown only once, when it is created.",
);
pub(crate) const VOICE_KEY_RIGHT: Label = Label("Ce que la clé peut faire", "What the key can do");
pub(crate) const VOICE_KEY_DICTATION: Label = Label("Dictée seule", "Dictation only");
pub(crate) const VOICE_KEY_DICTATION_HINT: Label = Label(
    "Elle rend le texte de ce que vous dites. Rien n'est écrit dans Scribe.",
    "It returns the text of what you say. Nothing is written in Scribe.",
);
pub(crate) const VOICE_KEY_DEPOSIT: Label =
    Label("Dictée et dépôt de notes", "Dictation and note deposit");
pub(crate) const VOICE_KEY_DEPOSIT_HINT: Label = Label(
    "Elle peut aussi déposer un enregistrement, qui devient une note.",
    "It can also deposit a recording, which becomes a note.",
);
pub(crate) const VOICE_KEY_ALLOW: Label =
    Label("Permettre le dépôt de notes", "Allow note deposit");
pub(crate) const VOICE_KEY_LIMIT: Label = Label("Limiter à la dictée", "Limit to dictation");
pub(crate) const VOICE_KEY_NAME: Label = Label("Nom", "Name");
pub(crate) const VOICE_KEY_DURATION: Label = Label("Durée", "Duration");
pub(crate) const VOICE_KEY_UNLIMITED: Label = Label("Illimitée", "Unlimited");
pub(crate) const VOICE_KEY_DAYS_30: Label = Label("30 jours", "30 days");
pub(crate) const VOICE_KEY_DAYS_90: Label = Label("90 jours", "90 days");
pub(crate) const VOICE_KEY_YEAR: Label = Label("1 an", "1 year");
pub(crate) const VOICE_KEY_CREATE: Label = Label("Créer la clé", "Create the key");
pub(crate) const VOICE_KEY_REVOKED: Label = Label("révoquée", "revoked");
pub(crate) const VOICE_KEY_ACTIVE: Label = Label("active", "active");
pub(crate) const VOICE_KEY_EXPIRED: Label = Label("expirée", "expired");
pub(crate) const VOICE_KEY_NEVER: Label = Label("jamais", "never");
pub(crate) const VOICE_KEY_USED_ON: Label = Label(", utilisée le {date}", ", used on {date}");
pub(crate) const VOICE_KEY_LINE: Label = Label(
    "Créée le {created} · expire : {expires}{used} · état : {state}",
    "Created {created} · expires: {expires}{used} · state: {state}",
);
pub(crate) const VOICE_KEY_NONE: Label =
    Label("Aucune clé de dictée pour l'instant.", "No dictation key yet.");
pub(crate) const VOICE_KEY_CREATED_HEADING: Label = Label("Clé créée", "Key created");
pub(crate) const VOICE_KEY_CREATED_HERE: Label =
    Label("La voici, affichée une seule fois :", "Here it is, shown only once:");
pub(crate) const VOICE_KEY_CREATED_COPY: Label = Label(
    "Copiez-la maintenant dans votre application. Elle transcrit, elle ne fait rien d'autre.",
    "Copy it into your app now. It transcribes, it does nothing else.",
);
pub(crate) const VOICE_KEY_CREATED_COPY_DEPOSIT: Label = Label(
    "Copiez-la maintenant dans votre application. Elle transcrit et peut déposer des notes.",
    "Copy it into your app now. It transcribes and can deposit notes.",
);

// Écrans d'autorisation (connexion, consentement, retour au client) : la langue
// suit le navigateur, et les textes disent le nom du service.
pub(crate) const OAUTH_TITLE_AUTHORIZE: Label = Label("Autorisation", "Authorization");
pub(crate) const OAUTH_TITLE_LOGIN: Label = Label("Connexion", "Sign in");
pub(crate) const OAUTH_TITLE_BACK: Label =
    Label("Retour à l'application", "Back to the application");
pub(crate) const OAUTH_CONSENT_HEADING: Label = Label("Autoriser l'accès", "Allow access");
pub(crate) const OAUTH_CONSENT_ASKS: Label = Label(
    "<strong>{client}</strong> demande l'accès à votre mémoire{who}.",
    "<strong>{client}</strong> asks for access to your memory{who}.",
);
pub(crate) const OAUTH_DEST_LABEL: Label =
    Label("L'accès sera envoyé à", "Access will be sent to");
pub(crate) const OAUTH_DEST_DEVICE: Label =
    Label("Une application sur cet appareil", "An app on this device");
pub(crate) const OAUTH_DEST_UNVERIFIED: Label = Label(
    "Le nom « {client} » est déclaré par l'application. Scribe ne l'a pas vérifié.",
    "The name “{client}” is given by the application. Scribe has not verified it.",
);
pub(crate) const OAUTH_DEST_CHECK: Label = Label(
    "N'autorisez que si vous venez de lancer cette connexion et reconnaissez la destination.",
    "Allow only if you just started this connection and recognize the destination.",
);
pub(crate) const OAUTH_DEST_LOOKALIKE: Label = Label(
    "Attention : cette adresse utilise des lettres trompeuses et peut imiter un site connu.",
    "Careful: this address uses misleading letters and may imitate a known site.",
);
pub(crate) const OAUTH_RIGHTS_WHOLE: Label = Label(
    "Sur toute votre mémoire, tous vos espaces compris.",
    "Across your whole memory, including all your spaces.",
);
/// Dite seulement quand la connexion Loculus est configurée sur ce serveur.
pub(crate) const OAUTH_LOCULUS_PITCH: Label = Label(
    "<strong>Loculus</strong> est votre connexion unique : un seul compte pour tous vos services.",
    "<strong>Loculus</strong> is your single sign-on: one account for all your services.",
);
pub(crate) const OAUTH_SCRIBE_PITCH: Label = Label(
    "<strong>Loculus Scribe</strong> est votre mémoire personnelle : vos applications et votre IA peuvent y lire ou y ajouter des informations, seulement avec votre accord.",
    "<strong>Loculus Scribe</strong> is your personal memory: your apps and your AI can read it or add to it, only with your consent.",
);
pub(crate) const OAUTH_RIGHTS_HEADING: Label = Label(
    "Ce que {client} pourra faire",
    "What {client} will be able to do",
);
/// Même titre quand le nom commence par une voyelle : le français élide « Ce que ».
pub(crate) const OAUTH_RIGHTS_HEADING_VOWEL: Label = Label(
    "Ce qu'{client} pourra faire",
    "What {client} will be able to do",
);
pub(crate) const OAUTH_SCOPE_READ: Label = Label(
    "Lire vos notes et vos tableaux",
    "Read your notes and tables",
);
pub(crate) const OAUTH_SCOPE_WRITE: Label = Label(
    "Écrire, modifier et ranger vos notes et vos tableaux",
    "Write, edit and organize your notes and tables",
);
pub(crate) const OAUTH_SCOPE_DEPOSIT: Label = Label(
    "Ajouter de nouvelles notes, sans pouvoir lire les vôtres",
    "Add new notes, without being able to read yours",
);
pub(crate) const OAUTH_HEALTH_HEADING: Label =
    Label("Envoi des données de bien-être", "Health data upload");
pub(crate) const OAUTH_HEALTH_TEXT: Label = Label(
    "L'application pourra ajouter des relevés (sommeil, activité, séances, poids, symptômes) dans l'espace choisi et savoir jusqu'à quelle date ils sont arrivés. Elle ne lit aucune valeur.",
    "The app will add records (sleep, activity, workouts, weight, symptoms) to the chosen space and know the date of the most recent one. It cannot read any values.",
);
pub(crate) const OAUTH_HEALTH_SPACE: Label = Label("Espace", "Space");
pub(crate) const OAUTH_ALLOW: Label = Label("Autoriser", "Allow");
pub(crate) const OAUTH_DENY: Label = Label("Refuser", "Deny");
pub(crate) const OAUTH_REVOKE_HINT: Label = Label(
    "Vous pouvez retirer cet accès à tout moment depuis la page Connexions.",
    "You can revoke this access at any time from the Connections page.",
);
pub(crate) const OAUTH_LOGIN_HEADING: Label =
    Label("Connexion à Loculus Scribe", "Sign in to Loculus Scribe");
pub(crate) const OAUTH_LOGIN_ASKS: Label = Label(
    "<strong>{client}</strong> demande l'accès à votre mémoire.",
    "<strong>{client}</strong> asks for access to your memory.",
);
pub(crate) const OAUTH_LOGIN_ACCOUNT: Label = Label("Identifiant", "Username");
pub(crate) const OAUTH_LOGIN_PASSWORD: Label = Label("Mot de passe", "Password");
pub(crate) const OAUTH_LOGIN_2FA: Label = Label(
    "Code à deux facteurs (si activé)",
    "Two-factor code (if enabled)",
);
pub(crate) const OAUTH_LOGIN_SUBMIT: Label = Label("Se connecter", "Sign in");
pub(crate) const OAUTH_ERROR_HEADING: Label =
    Label("Autorisation impossible", "Authorization failed");
pub(crate) const OAUTH_BACK_ACCOUNT: Label = Label("Retour au compte", "Back to account");
pub(crate) const OAUTH_BACK_DONE: Label =
    Label("C’est fait, retour dans {name}", "Done, going back to {name}");
pub(crate) const OAUTH_BACK_ALLOWED: Label = Label(
    "Vous avez autorisé <strong>{name}</strong>. Retour dans l’application…",
    "You allowed <strong>{name}</strong>. Going back to the app…",
);
pub(crate) const OAUTH_BACK_REFUSED_TITLE: Label = Label("Accès refusé", "Access refused");
pub(crate) const OAUTH_BACK_REFUSED: Label = Label(
    "Vous avez refusé l’accès à <strong>{name}</strong>. Retour dans {name}…",
    "You refused access to <strong>{name}</strong>. Going back to {name}…",
);
pub(crate) const OAUTH_BACK_MANUAL_IF: Label =
    Label("Si rien ne se passe,", "If nothing happens,");
pub(crate) const OAUTH_BACK_MANUAL: Label = Label(
    "retournez dans {name}",
    "go back to {name}",
);
pub(crate) const OAUTH_ERR_SESSION: Label = Label(
    "Session expirée. Recommencez l'ajout du serveur.",
    "Your session has expired. Start adding the server again.",
);
pub(crate) const OAUTH_ERR_SESSION_AGAIN: Label =
    Label("Session expirée. Reconnectez-vous.", "Your session has expired. Sign in again.");
pub(crate) const OAUTH_ERR_ATTEMPTS: Label = Label(
    "Trop de tentatives. Réessayez dans une minute.",
    "Too many attempts. Try again in a minute.",
);
pub(crate) const OAUTH_ERR_CREDENTIALS: Label =
    Label("Identifiant ou mot de passe incorrect.", "Incorrect username or password.");
pub(crate) const OAUTH_ERR_SPACE: Label = Label("Choisissez un autre espace.", "Choose another space.");
pub(crate) const OAUTH_ERR_RIGHTS: Label =
    Label("Choisissez au moins un droit, ou Refuser.", "Choose at least one right, or Deny.");
pub(crate) const OAUTH_ERR_CLIENT_ID: Label =
    Label("Paramètre client_id manquant.", "Missing client_id parameter.");
pub(crate) const OAUTH_ERR_RESPONSE_TYPE: Label =
    Label("response_type=code attendu.", "response_type=code expected.");
pub(crate) const OAUTH_ERR_REDIRECT_URI: Label =
    Label("Paramètre redirect_uri manquant.", "Missing redirect_uri parameter.");
pub(crate) const OAUTH_ERR_CHALLENGE: Label = Label(
    "code_challenge manquant : PKCE (S256) est obligatoire.",
    "Missing code_challenge: PKCE (S256) is required.",
);
pub(crate) const OAUTH_ERR_METHOD: Label = Label(
    "Seule la méthode PKCE S256 est acceptée.",
    "Only the PKCE S256 method is accepted.",
);
pub(crate) const OAUTH_ERR_STORE: Label = Label("Base indisponible.", "Storage unavailable.");
pub(crate) const OAUTH_ERR_UNKNOWN_CLIENT: Label = Label(
    "Client inconnu : recommencez l'ajout du serveur.",
    "Unknown client: start adding the server again.",
);
pub(crate) const OAUTH_ERR_REDIRECT_MISMATCH: Label = Label(
    "Adresse de retour non déclarée pour ce client.",
    "Return address not declared for this client.",
);

// Pages de clés créées après un clic dans Connexions : mêmes textes localisés
// que la page qui les envoie.
pub(crate) const KEYS_CREATED_PAGE_TITLE: Label = Label("Clé créée", "Key created");
pub(crate) const KEYS_CREATED_PAGE_BACK: Label =
    Label("Retour à mes clés", "Back to my keys");
pub(crate) const KEYS_NEW_PAGE_TITLE: Label = Label("Nouvelle clé", "New key");
pub(crate) const KEYS_NEW_PAGE_HINT: Label = Label(
    "{name} — l'ancienne reste active jusqu'à sa révocation ou sa date de fin.",
    "{name} — the old one stays active until it is revoked or expires.",
);
pub(crate) const KEYS_BACK_TO_CONNECTIONS: Label =
    Label("Retour à Connexions", "Back to Connections");
pub(crate) const KEY_KIND_API: Label = Label("clé API", "API key");
pub(crate) const KEY_KIND_NEW: Label = Label("nouvelle clé", "new key");
pub(crate) const SESSION_PAGE_TITLE: Label = Label("Sécurité", "Security");
pub(crate) const SESSION_PAGE_HEADING: Label = Label("Session expirée", "Session expired");
pub(crate) const SESSION_PAGE_HELP: Label = Label(
    "Votre session est ancienne. <a href=\"/\">Reconnectez-vous</a>, puis réessayez.",
    "Your session is old. <a href=\"/\">Sign in again</a>, then retry.",
);
pub(crate) const USAGE_HEADING: Label = Label(
    "Comment allez-vous l’utiliser ?",
    "How will you use it?",
);
pub(crate) const USAGE_HERE: Label = Label(
    "Sur cet ordinateur seulement",
    "On this computer only",
);
pub(crate) const USAGE_HERE_TEXT: Label = Label(
    "Rien à régler sur le réseau : seul cet ordinateur peut se connecter. Branchez un assistant installé ici (Claude Code, Codex, VS Code) depuis <a href=\"/connexions\">Connexions</a>.",
    "No network setup: only this computer can connect. Connect an assistant installed here (Claude Code, Codex, VS Code) from <a href=\"/connexions\">Connections</a>.",
);
pub(crate) const USAGE_DEVICES: Label = Label(
    "Depuis mes autres appareils",
    "From my other devices",
);
pub(crate) const USAGE_DEVICES_TEXT: Label = Label(
    "Installez Tailscale (un réseau privé gratuit pour un usage personnel) sur cet ordinateur et sur l’autre appareil. Les assistants en ligne comme Claude ou ChatGPT sur le web ne passent pas par là. <a href=\"https://github.com/WilliamFriconneau/scribe/blob/main/docs/tailscale.md\">Les étapes</a>.",
    "Install Tailscale (a private network) on this computer and on the other device. Online assistants such as Claude or ChatGPT on the web cannot use it. <a href=\"https://github.com/WilliamFriconneau/scribe/blob/main/docs/tailscale.md\">Steps (in French)</a>.",
);
pub(crate) const USAGE_ONLINE: Label = Label(
    "Avec un assistant en ligne",
    "With an online assistant",
);
pub(crate) const USAGE_ONLINE_TEXT: Label = Label(
    "Il faut un nom de domaine, une box qui transmet les connexions à cet ordinateur et le HTTPS. Ce que l’assistant lit dans votre mémoire est envoyé à son fournisseur. <a href=\"https://github.com/WilliamFriconneau/scribe/blob/main/docs/domaine.md\">Les étapes</a>.",
    "You need a domain name, a router that forwards connections to this computer, and HTTPS. Whatever the assistant reads from your memory is sent to its provider. <a href=\"https://github.com/WilliamFriconneau/scribe/blob/main/docs/domaine.md\">Steps (in French)</a>.",
);
pub(crate) const USAGE_AWAKE: Label = Label(
    "Empêchez la mise en veille automatique de cet ordinateur, sinon la mémoire ne répond plus.",
    "Turn off automatic sleep on this computer, or your memory stops answering.",
);
