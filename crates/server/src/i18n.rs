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
pub(crate) const NOTES_FEED: Label = Label("Fil des notes", "Notes feed");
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
pub(crate) const JOURNAL_TODAY: Label = Label("Aujourd'hui", "Today");
pub(crate) const JOURNAL_SAVE: Label = Label("Enregistrer", "Save");
pub(crate) const JOURNAL_HELP: Label = Label(
    "Un paragraphe ou une puce = une note. <code>#espace</code> ou <code>#alias</code> envoie le bloc dans cet espace ; un autre <code>#mot</code> est une étiquette et le bloc va dans l'inbox. Le repère <code>^…</code> en fin de bloc est ajouté par Arcula : gardez-le pour que la note suive vos modifications.",
    "A paragraph or a bullet = a note. <code>#space</code> or <code>#alias</code> routes the block to that space; any other <code>#word</code> is a label and the block goes to the inbox. The <code>^…</code> marker at the end of a block is added by Arcula: keep it so the note follows your changes.",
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
pub(crate) const ONBOARDING_SERVICE: Label = Label("Arcula installe un <strong>serveur</strong> : cet ordinateur doit rester allumé pour que votre mémoire et votre assistant soient disponibles.", "Arcula installs a <strong>server</strong>. Keep this computer on so your memory and assistant stay available.");
pub(crate) const ONBOARDING_LOCAL: Label = Label(
    "La base reste sur cette machine. Rien n'est envoyé ailleurs.",
    "The database stays on this machine. Nothing is sent elsewhere.",
);
pub(crate) const ONBOARDING_DISK: Label = Label("<strong>Stockage :</strong> SQLite, en clair sur le disque. Le stockage chiffré (SQLCipher) arrivera dans une prochaine version ; il demandera de déverrouiller la mémoire après chaque redémarrage.", "<strong>Storage:</strong> SQLite, unencrypted on disk. A future release will support encrypted storage (SQLCipher), which will require you to unlock your memory after each restart.");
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
    "Brancher Arcula à votre IA : le tutoriel complet",
    "Connect Arcula to your AI: the full tutorial",
);
pub(crate) const LOCULUS_ACCOUNT: Label = Label("Compte Loculus", "Loculus account");
pub(crate) const LOCULUS_SIGN_IN: Label =
    Label("Se connecter avec Loculus", "Sign in with Loculus");

pub(crate) const ACCOUNT_CREATED: Label = Label("compte créé le", "account created on");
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
pub(crate) const ACCOUNT_LINKED_HELP: Label = Label("Vous vous connectez à Arcula avec votre compte Loculus. Votre mot de passe et vos moyens de connexion se gèrent chez Loculus, pas ici.", "You sign in to Arcula with your Loculus account. Manage your password and sign-in methods in Loculus.");
pub(crate) const ACCOUNT_MEMORY_ID: Label = Label("Identifiant de votre mémoire :", "Memory ID:");
pub(crate) const ACCOUNT_IDENTITY: Label =
    Label("Identité et mot de passe", "Identity and password");
pub(crate) const ACCOUNT_ACCOUNT_ID: Label = Label("Identifiant :", "Account ID:");
pub(crate) const ACCOUNT_EMAIL: Label = Label("Adresse e-mail", "Email address");
pub(crate) const ACCOUNT_CURRENT_PASSWORD: Label = Label("Mot de passe actuel", "Current password");
pub(crate) const ACCOUNT_SAVE_EMAIL: Label = Label("Enregistrer l'adresse", "Save email address");
pub(crate) const ACCOUNT_EMAIL_HELP: Label = Label("L'adresse reste une information de contact : Arcula ne l'utilise pas encore pour envoyer des codes.", "Arcula stores your email as contact information and does not send codes to it yet.");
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
pub(crate) const ACCOUNT_TUTORIAL: Label = Label("Pour relier Claude, ChatGPT ou un autre assistant à votre mémoire, suivez le tutoriel <a href=\"/brancher\">Brancher Arcula à votre IA</a>.", "To connect Claude, ChatGPT or another assistant to your memory, follow the <a href=\"/brancher\">Connect Arcula to your AI</a> tutorial.");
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
pub(crate) const SERVICE_UNAVAILABLE_HELP: Label = Label("Arcula n'a pas pu accéder à son stockage. Rien n'a été perdu ; réessayez dans un instant. Si cela dure, prévenez l'administrateur : l'incident est journalisé.", "Arcula could not access its storage. Your data is safe. Try again in a moment. If the problem persists, tell your administrator. The incident has been logged.");
pub(crate) const RECOVERY_POSITION: Label = Label(
    "Caractère n°{order} (groupe {group})",
    "Character {order} (group {group})",
);
pub(crate) const RECOVERY_DOWNLOAD_TEXT: Label = Label(
    "Arcula — clé de récupération\nCompte : {account}\n\n{recovery}\n\n{warning}",
    "Arcula recovery key\nAccount: {account}\n\n{recovery}\n\n{warning}",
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
pub(crate) const STORAGE_RECOVERY_ROTATE_HELP: Label = Label("Entrez la phrase de passe actuelle (ou l'ancienne clé de récupération). Une nouvelle clé sera affichée une seule fois et téléchargée.", "Enter the current passphrase or the old recovery key. Arcula will show the new key once and download it.");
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
    "Arcula — codes de récupération\nCompte : {account}\n\n{codes}",
    "Arcula recovery codes\nAccount: {account}\n\n{codes}",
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
pub(crate) const ONBOARDING_KEY_DOWNLOAD: Label = Label("Le fichier a été téléchargé automatiquement. Elle ne sera plus jamais affichée : gardez ce fichier dans votre gestionnaire de mots de passe.", "Arcula downloaded the file and will only display this key once. Keep the file in your password manager.");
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
    "Votre compte <strong>{account}</strong> est le propriétaire de cette instance.",
    "Your account <strong>{account}</strong> owns this instance.",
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
pub(crate) const LOCULUS_MEM_BANNER: Label = Label(
    "Loculus Scribe remplace progressivement Arcula. Les liens, les comptes et les données restent inchangés.",
    "Loculus Scribe gradually replaces Arcula. Links, accounts and data remain unchanged.",
);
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
    Label("Brancher Arcula à votre IA", "Connect Arcula to your AI");
pub(crate) const HELP_FOOTER: Label = Label(
    "Tout reste sur cette instance. Aucun secret n'apparaît sur cette page.",
    "Everything stays on this instance. No secret appears on this page.",
);
pub(crate) const HELP_ADMIN_ONLY: Label = Label(
    "Les guides d'administration (sauvegarde, mise à jour, migration) sont réservés aux administrateurs.",
    "Administration guides (backup, update, migration) are reserved for administrators.",
);
