//! Layout of the three health bases. Names and columns are part of the public contract.

use arcula_core::BaseColumn;

pub(super) const DAILY: &str = "Sant\u{e9} quotidienne";
pub(super) const DAILY_VIEW: &str = "Sant\u{e9} quotidienne (priorit\u{e9})";
pub(super) const ACTIVITIES: &str = "Activit\u{e9}s";
pub(super) const SYMPTOMS: &str = "Sympt\u{f4}mes";
/// The two journals kept by hand: they exist before any deposit and are never created here.
pub(super) const SIGNS_V2: &str = "Journal des signes v2";
pub(super) const MOOD: &str = "Humeur (\u{e9}tat d'esprit)";

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum ColumnKind {
    Date,
    Integer,
    Number,
    Text,
}

impl ColumnKind {
    pub(super) fn as_str(self) -> &'static str {
        match self {
            Self::Date => "date",
            Self::Integer => "integer",
            Self::Number => "number",
            Self::Text => "text",
        }
    }
}

use ColumnKind::{Date, Integer, Number, Text};

pub(super) type ColumnTable = [(&'static str, ColumnKind, bool)];

// (name, kind, required)
pub(super) const DAILY_COLUMNS: &ColumnTable = &[
    ("date", Date, true),
    ("pas", Integer, false),
    ("distance_km", Number, false),
    ("kcal_actives", Number, false),
    ("kcal_repos", Number, false),
    ("minutes_exercice", Number, false),
    ("heures_debout", Number, false),
    ("fc_repos", Number, false),
    ("fc_moy", Number, false),
    ("fc_min", Number, false),
    ("fc_max", Number, false),
    ("fc_marche", Number, false),
    ("vfc_ms", Number, false),
    ("spo2_pct", Number, false),
    ("frequence_respiratoire", Number, false),
    ("temp_poignet_c", Number, false),
    ("sommeil_total_h", Number, false),
    ("sommeil_profond_h", Number, false),
    ("sommeil_paradoxal_h", Number, false),
    ("sommeil_leger_h", Number, false),
    ("sommeil_eveil_h", Number, false),
    ("coucher_h", Number, false),
    ("lever_h", Number, false),
    ("lumiere_jour_min", Number, false),
    ("vitesse_marche_kmh", Number, false),
    ("asymetrie_marche_pct", Number, false),
    ("poids_kg", Number, false),
    ("source", Text, true),
    ("origine", Text, false),
    ("extra", Text, false),
];

// The raw record id cannot be named `id`: the reference server reserves that column name.
pub(super) const ACTIVITY_COLUMNS: &ColumnTable = &[
    ("id_seance", Text, true),
    ("date", Date, true),
    ("debut", Text, false),
    ("fin", Text, false),
    ("type", Text, false),
    ("duree_min", Number, false),
    ("distance_km", Number, false),
    ("kcal", Number, false),
    ("fc_moy", Number, false),
    ("fc_max", Number, false),
    ("source", Text, true),
    ("origine", Text, false),
    ("extra", Text, false),
];

pub(super) const SYMPTOM_COLUMNS: &ColumnTable = &[
    ("id_entree", Text, true),
    ("date", Date, true),
    ("instant", Text, true),
    ("categorie", Text, true),
    ("intensite", Text, true),
    ("libelle", Text, false),
    ("note", Text, false),
    ("source", Text, true),
    ("origine", Text, false),
    ("extra", Text, false),
];

pub(super) fn columns(table: &ColumnTable) -> Vec<BaseColumn> {
    table
        .iter()
        .map(|(name, kind, required)| BaseColumn {
            name: (*name).into(),
            kind: kind.as_str().into(),
            required: *required,
        })
        .collect()
}

pub(super) fn daily_kind(column: &str) -> Option<ColumnKind> {
    DAILY_COLUMNS
        .iter()
        .find(|(name, _, _)| *name == column)
        .map(|(_, kind, _)| *kind)
}

/// Lower is stronger. Unknown sources rank last, then alphabetically.
pub(super) fn rank(source: &str) -> (u8, String) {
    let rank = match source {
        "apple-sante" => 0,
        "kalios" => 1,
        _ => 2,
    };
    (rank, source.to_owned())
}
