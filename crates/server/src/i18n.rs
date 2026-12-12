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
pub(crate) const JOURNAL_SAVE_SUMMARY: Label = Label(
    "Enregistré : {created} créée(s), {superseded} modifiée(s), {retired} retirée(s), {unchanged} inchangée(s).",
    "Saved: {created} created, {superseded} modified, {retired} retired, {unchanged} unchanged.",
);
pub(crate) const JOURNAL_SAVE_ERROR: Label = Label("Non enregistré ({code}) : {detail}", "Not saved ({code}): {detail}");
pub(crate) const JOURNAL_READ_ERROR: Label = Label(
    "Lecture impossible ({code}) : {detail}. Réessayez dans un instant ; rien n'a été modifié.",
    "Cannot read ({code}): {detail}. Try again in a moment; nothing was changed.",
);
pub(crate) const JOURNAL_TITLE: Label = Label("Journal du {date}", "Journal of {date}");
pub(crate) const JOURNAL_TODAY: Label = Label("Aujourd'hui", "Today");
pub(crate) const JOURNAL_SAVE: Label = Label("Enregistrer", "Save");
pub(crate) const JOURNAL_HELP: Label = Label(
    "Un paragraphe ou une puce = une note. <code>#espace</code> ou <code>#alias</code> envoie le bloc dans cet espace ; un autre <code>#mot</code> est une étiquette et le bloc va dans l'inbox. Le repère <code>^…</code> en fin de bloc est ajouté par Arcula : gardez-le pour que la note suive vos modifications.",
    "A paragraph or a bullet = a note. <code>#space</code> or <code>#alias</code> routes the block to that space; any other <code>#word</code> is a label and the block goes to the inbox. The <code>^…</code> marker at the end of a block is added by Arcula: keep it so the note follows your changes.",
);
pub(crate) const JOURNAL_ROUTING: Label = Label("Routage de la page enregistrée", "Routing of the saved page");
pub(crate) const JOURNAL_ALIAS: Label = Label("Alias", "Aliases");
pub(crate) const JOURNAL_ALIAS_LABEL: Label = Label("Alias (sans #)", "Alias (without #)");
pub(crate) const JOURNAL_SPACE_LABEL: Label = Label("Espace", "Space");
p(crate) const JOURNAL_DEFINE: Label = Label("Définir", "Set");
pub(crate) const JOURNAL_NO_ALIAS: Label = Label("Aucun alias.", "No aliases.");
pub(crate) const JOURNAL_NO_BLOCKS: Label = Label("Rien d'enregistré pour ce jour.", "Nothing saved for this day.");
pub(crate) const JOURNAL_REMOVE: Label = Label("Retirer", "Remove");
pub(crate) const JOURNAL_PAGE_ARIA: Label = Label("Page du {date}", "Page of {date}");
pub(crate) const JOURNAL_LABELS: Label = Label(" · étiquettes : #{labels}", " · labels: #{labels}");
pub(crate) const JOURNAL_INBOX_HINT: Label = Label(" (# inconnu : ira dans l'inbox)", " (unknown #: goes to the inbox)");
pub(crate) const JOURNAL_INBOX_JS: Label = Label("Ira dans l'inbox (étiquette) : #", "Will go to the inbox (label): #");
pub(crate) const JOURNAL_ALIAS_ERROR: Label = Label("Alias non enregistré ({code}) : {detail}", "Alias not saved ({code}): {detail}");
