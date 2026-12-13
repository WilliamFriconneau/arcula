// SPDX-License-Identifier: AGPL-3.0-only
//! Libellés lisibles en français : colonnes, espaces et dates, jamais le nom brut.

/// Mots écrits sans accent (ou en anglais) dans un nom de colonne ou d'espace.
const WORDS: &[(&str, &str)] = &[
    ("activite", "activité"), ("categorie", "catégorie"),
    ("debut", "début"), ("declencheur", "déclencheur"), ("depense", "dépense"),
    ("depenses", "dépenses"), ("derniere", "dernière"), ("duree", "durée"),
    ("echeance", "échéance"), ("energie", "énergie"), ("etape", "étape"), ("etat", "état"),
    ("frequence", "fréquence"), ("health", "santé"), ("home", "maison"),
    ("intensite", "intensité"), ("medicament", "médicament"), ("numero", "numéro"),
    ("piece", "pièce"), ("priorite", "priorité"), ("projects", "projets"),
    ("proteines", "protéines"), ("qualite", "qualité"), ("recuperation", "récupération"),
    ("repetitions", "répétitions"), ("reps", "répétitions"), ("resultat", "résultat"),
    ("rpe", "RPE"), ("sante", "santé"), ("seance", "séance"), ("serie", "série"),
    ("series", "séries"), ("symptome", "symptôme"), ("symptomes", "symptômes"),
    ("aggrave", "aggravé"),
    ("aigue", "aiguë"),
    ("annee", "année"),
    ("apres", "après"),
    ("arret", "arrêt"),
    ("associes", "associés"),
    ("asymetrie", "asymétrie"),
    ("cle", "clé"),
    ("cote", "côté"),
    ("cout", "coût"),
    ("decouvert", "découvert"),
    ("denivele", "dénivelé"),
    ("detail", "détail"),
    ("ecart", "écart"),
    ("ecartes", "écartés"),
    ("echauffement", "échauffement"),
    ("entrainement", "entraînement"),
    ("eveil", "éveil"),
    ("evolution", "évolution"),
    ("hypothese", "hypothèse"),
    ("increment", "incrément"),
    ("intitule", "intitulé"),
    ("leger", "léger"),
    ("libelle", "libellé"),
    ("livre", "livré"),
    ("lumiere", "lumière"),
    ("materiel", "matériel"),
    ("nb", "nombre"),
    ("observe", "observé"),
    ("periode", "période"),
    ("precaution", "précaution"),
    ("prevu", "prévu"),
    ("prevue", "prévue"),
    ("prevues", "prévues"),
    ("reaction", "réaction"),
    ("reference", "référence"),
    ("regle", "règle"),
    ("severite", "sévérité"),
    ("signalee", "signalée"),
    ("signalees", "signalées"),
    ("unite", "unité"),
    ("visees", "visées"),
    ("tache", "tâche"), ("taches", "tâches"), ("telephone", "téléphone"),
];

/// Derniers mots d'un nom qui sont une unité : « sommeil_h » devient « Sommeil (h) ».
const UNITS: &[&str] = &["h", "min", "s", "ms", "g", "kg", "m", "km", "cm", "mm", "w", "eur", "kcal", "pct"];

/// Un nom technique rendu lisible.
pub fn label(name: &str) -> String {
    let mut parts: Vec<&str> = name.split(['_', ' ']).filter(|p| !p.is_empty()).collect();
    let unit = match parts.last() {
        Some(last) if parts.len() > 1 && UNITS.contains(last) => parts.pop(),
        _ => None,
    };
    let mut text = parts
        .iter()
        .map(|part| {
            let lower = part.to_lowercase();
            WORDS.iter().find(|(raw, _)| *raw == lower).map_or(*part, |(_, nice)| *nice)
        })
        .collect::<Vec<_>>()
        .join(" ");
    let mut chars = text.chars();
    if let Some(first) = chars.next() {
        text = first.to_uppercase().chain(chars).collect();
    }
    if let Some(unit) = unit {
        let unit = match unit {
            "eur" => "€",
            "pct" => "%",
            "w" => "W",
            other => other,
        };
        text.push_str(&format!(" ({unit})"));
    }
    text
}

const MONTHS: [&str; 12] = [
    "janv.", "févr.", "mars", "avr.", "mai", "juin", "juil.", "août", "sept.", "oct.", "nov.", "déc.",
];

fn parts(text: &str) -> Option<(&str, usize, u32)> {
    if text.len() != 10 || !text.is_ascii() || &text[4..5] != "-" || &text[7..8] != "-" {
        return None;
    }
    let month: usize = text[5..7].parse().ok()?;
    let day: u32 = text[8..10].parse().ok()?;
    (1..=12).contains(&month).then_some((&text[..4], month - 1, day))
}

/// « 2026-01-15 » devient « 15 janv. 2026 » ; tout autre texte reste tel quel.
pub fn date(text: &str) -> String {
    parts(text).map_or_else(|| text.to_string(), |(y, m, d)| format!("{d} {} {y}", MONTHS[m]))
}

/// La même sans l'année, pour l'axe d'un graphique.
pub fn short_date(text: &str) -> String {
    parts(text).map_or_else(|| text.to_string(), |(_, m, d)| format!("{d} {}", MONTHS[m]))
}

pub(crate) fn localized_date(text: &str, language: crate::i18n::Language, short: bool) -> String {
    use crate::i18n::Language;
    match (language, short) {
        (Language::French, true) => short_date(text),
        (Language::French, false) => date(text),
        (Language::English, _) => {
            const MONTHS: [&str; 12] = [
                "January",
                "February",
                "March",
                "April",
                "May",
                "June",
                "July",
                "August",
                "September",
                "October",
                "November",
                "December",
            ];
            parts(text).map_or_else(
                || text.to_string(),
                |(year, month, day)| {
                    let name = MONTHS[month];
                    if short {
                        format!("{day} {}", &name[..3])
                    } else {
                        format!("{day} {name} {year}")
                    }
                },
            )
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names_are_readable_french() {
        assert_eq!(label("duree"), "Durée");
        assert_eq!(label("sommeil_h"), "Sommeil (h)");
        assert_eq!(label("volume_kg"), "Volume (kg)");
        assert_eq!(label("seance"), "Séance");
        assert_eq!(label("été"), "Été");
        assert_eq!(label(""), "");
    }

    #[test]
    fn dates_are_written_in_french() {
        assert_eq!(date("2026-01-15"), "15 janv. 2026");
        assert_eq!(short_date("2026-12-01"), "1 déc.");
        assert_eq!(date("bientôt"), "bientôt");
    }
}
