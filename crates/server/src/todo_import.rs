// SPDX-License-Identifier: AGPL-3.0-only
//! Reprise d'un fichier de to-do markdown en cartes : **les lignes ouvertes seulement**.
//! Décidé par le Chef le 25/12 : coffre neuf dédié, 21 lignes ouvertes d'Auricula en cartes,
//! les lignes déjà cochées restent dans le fichier (un tableau qui démarre avec 57 cartes
//! « Fait » montre l'archive, pas le travail). Un fichier n'est jamais modifié : il reste la
//! source, et l'import peut être effacé d'un bloc puisque le coffre est dédié.

use arcula_core::CardState;

/// Longueur qu'une carte accepte pour son intitulé, en octets (la même que le cœur).
const TITLE_MAX: usize = 300;

/// Une ligne ouverte du fichier, telle qu'elle est écrite.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct OpenLine {
    /// La section `## …` sous laquelle elle se trouve.
    pub section: String,
    /// Le texte de la ligne, sans la case ni les espaces de bord.
    pub text: String,
    /// Les puces indentées qui suivent : le détail de la ligne, gardé entier.
    pub details: Vec<String>,
    /// Le numéro de ligne dans le fichier, pour retrouver l'origine.
    pub number: usize,
}

impl OpenLine {
    /// L'état et la raison de blocage que la section donne à cette ligne.
    /// Une section inconnue donne « à faire » sans blocage : aucune ligne n'est perdue.
    pub fn state(&self) -> (CardState, Option<&'static str>) {
        let section = self.section.to_lowercase();
        if section.contains("attente mac") {
            (CardState::AFaire, Some("Mac"))
        } else if section.contains("attend william") {
            (CardState::AFaire, Some("Attend William"))
        } else if section.contains("en cours") {
            (CardState::EnCours, None)
        } else {
            (CardState::AFaire, None)
        }
    }

    /// L'intitulé de la carte : le texte de la ligne, coupé au dernier mot entier quand il
    /// dépasse la longueur qu'une carte accepte. Le texte entier reste dans le corps.
    pub fn title(&self) -> String {
        if self.text.len() <= TITLE_MAX {
            return self.text.clone();
        }
        // La place du « … » de coupe compte dans la limite.
        let mut cut = TITLE_MAX - '…'.len_utf8();
        while !self.text.is_char_boundary(cut) {
            cut -= 1;
        }
        let head = &self.text[..cut];
        let mut title = head[..head.rfind(' ').unwrap_or(cut)].trim_end().to_string();
        title.push('…');
        title
    }

    /// Le corps de la carte : le texte entier s'il a fallu couper l'intitulé, puis le détail
    /// de la ligne, puis son origine. Rien de la ligne n'est perdu.
    pub fn body(&self, source: &str) -> String {
        let mut body = String::new();
        if self.text.len() > TITLE_MAX {
            body.push_str(&self.text);
            body.push_str("\n\n");
        }
        for detail in &self.details {
            body.push_str(detail);
            body.push('\n');
        }
        if !body.is_empty() && !body.ends_with("\n\n") {
            body.push('\n');
        }
        body.push_str(&format!("Repris de {source}, ligne {}, section « {} ».", self.number, self.section));
        body
    }
}

/// Les lignes ouvertes (`- [ ]`) d'un fichier de to-do, dans l'ordre du fichier.
/// Les lignes cochées (`- [x]`) ne sont pas reprises : elles restent dans le fichier.
pub fn open_lines(markdown: &str) -> Vec<OpenLine> {
    let mut out: Vec<OpenLine> = Vec::new();
    let mut section = String::new();
    for (index, raw) in markdown.lines().enumerate() {
        let number = index + 1;
        let line = raw.trim_end();
        if line.starts_with("## ") {
            section = line.trim_start_matches("## ").trim().to_string();
            continue;
        }
        // Une puce indentée est le détail de la ligne ouverte qui la précède.
        if let Some(detail) = indented(line) {
            if let Some(last) = out.last_mut() {
                last.details.push(detail);
            }
            continue;
        }
        if let Some(text) = open_item(line) {
            out.push(OpenLine { section: section.clone(), text, details: Vec::new(), number });
        }
    }
    out
}

/// `- [ ] texte` ou `* [ ] texte`, en début de ligne seulement.
fn open_item(line: &str) -> Option<String> {
    for marker in ["- [ ] ", "- [ ]", "* [ ] "] {
        if let Some(rest) = line.strip_prefix(marker) {
            let text = rest.trim();
            if !text.is_empty() {
                return Some(text.to_string());
            }
        }
    }
    None
}

/// `  - texte` : une puce indentée, gardée telle quelle comme détail.
fn indented(line: &str) -> Option<String> {
    let trimmed = line.trim_start();
    if !(line.starts_with("  ") || line.starts_with('\t')) {
        return None;
    }
    let text = trimmed.strip_prefix("- ").or_else(|| trimmed.strip_prefix("* "))?;
    let text = text.trim();
    (!text.is_empty()).then(|| text.to_string())
}

/// Ce que l'import a réellement écrit, pour la preuve rendue à la personne.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Written {
    pub vault: String,
    pub titles: Vec<String>,
}

/// Crée le coffre demandé s'il n'existe pas encore, puis une carte par ligne ouverte, dans
/// l'ordre du fichier : même intitulé, même corps, l'état et le blocage que donne la section.
/// Rien d'autre n'est touché, et le fichier n'est jamais modifié.
pub fn write(
    store: &mut arcula_core::Store,
    account: &str,
    vault: &str,
    source: &str,
    lines: &[OpenLine],
    now: i64,
) -> arcula_core::Result<Written> {
    let known = store
        .state()
        .map(|state| state.spaces.contains_key(&(account.to_string(), vault.to_string())))
        .unwrap_or(false);
    if !known {
        store.append(account, vault, arcula_core::EventKind::SpaceCreated, "import", serde_json::json!({ "label": vault }))?;
    }
    let writer = arcula_core::Writer::Person(account);
    // Tout est préparé avant d'écrire : une seule fournée, donc toutes les cartes ou aucune.
    let prepared: Vec<(String, String)> =
        lines.iter().map(|line| (line.title(), line.body(source))).collect();
    let cards: Vec<(arcula_core::NewCard<'_>, Vec<arcula_core::Dependency>)> = prepared
        .iter()
        .map(|(title, body)| {
            (
                arcula_core::NewCard {
                    space: vault,
                    title,
                    body,
                    priority: 0,
                    due: None,
                    repeats: None,
                },
                Vec::new(),
            )
        })
        .collect();
    let ids = store.card_add_many(account, &cards, "import", now)?;
    for (line, id) in lines.iter().zip(&ids) {
        let (state, blocked) = line.state();
        if state != arcula_core::CardState::AFaire {
            store.card_move(account, id, state, writer, now)?;
        }
        if let Some(reason) = blocked {
            store.card_block(account, id, Some(reason), writer, now)?;
        }
    }
    Ok(Written { vault: vault.to_string(), titles: prepared.into_iter().map(|(title, _)| title).collect() })
}

#[cfg(test)]
mod tests {
    use super::*;

    const FICHIER: &str = "\
# Auricula

## Prêt (sans Mac)
- [ ] Première ligne ouverte
  - son détail, gardé
  - un autre détail
- [x] Une ligne cochée : elle ne devient pas une carte

## Attente Mac
- [ ] Compiler sur la machine

## En cours
- [ ] En cours, reprise du 24/12

## Attend William, ne pas y toucher
- [ ] Attend un accord

## ÉTAT, 25/12 (Chef)
- [ ] Une ligne dans une section inconnue

> Une citation ne devient rien
";

    #[test]
    fn seules_les_lignes_ouvertes_sont_reprises_et_aucune_n_est_perdue() {
        let lines = open_lines(FICHIER);
        let titres: Vec<&str> = lines.iter().map(|line| line.text.as_str()).collect();
        assert_eq!(
            titres,
            [
                "Première ligne ouverte",
                "Compiler sur la machine",
                "En cours, reprise du 24/12",
                "Attend un accord",
                "Une ligne dans une section inconnue",
            ],
            "les cochées restent dans le fichier, les ouvertes sont toutes reprises"
        );
        assert_eq!(lines[0].details, ["son détail, gardé", "un autre détail"]);
        assert_eq!(lines[0].number, 4, "le numéro de la ligne d'origine");
        assert_eq!(lines[0].section, "Prêt (sans Mac)");
    }

    #[test]
    fn chaque_section_donne_son_etat_et_son_blocage() {
        let lines = open_lines(FICHIER);
        assert_eq!(lines[0].state(), (CardState::AFaire, None));
        assert_eq!(lines[1].state(), (CardState::AFaire, Some("Mac")));
        assert_eq!(lines[2].state(), (CardState::EnCours, None));
        assert_eq!(lines[3].state(), (CardState::AFaire, Some("Attend William")));
        assert_eq!(lines[4].state(), (CardState::AFaire, None), "section inconnue : à faire, rien de perdu");
    }

    #[test]
    fn le_corps_garde_le_detail_et_l_origine() {
        let lines = open_lines(FICHIER);
        let body = lines[0].body("Shared/todo/auricula.md");
        assert!(body.starts_with("son détail, gardé\nun autre détail\n\n"), "{body}");
        assert!(body.ends_with("Repris de Shared/todo/auricula.md, ligne 4, section « Prêt (sans Mac) »."), "{body}");
        // Une ligne sans détail garde quand même son origine.
        assert!(lines[1].body("f.md").starts_with("Repris de f.md, ligne 10"), "{}", lines[1].body("f.md"));
    }

    #[test]
    fn le_coffre_et_les_cartes_portent_les_intitules_exacts_du_fichier() {
        let dir = tempfile::tempdir().unwrap();
        let mut store = arcula_core::Store::open(dir.path().join("arcula.db")).unwrap();
        store.create_account("alice", None).unwrap();
        let lines = open_lines(FICHIER);
        let written = write(&mut store, "alice", "Auricula", "f.md", &lines, 1_700_000_000).unwrap();
        assert_eq!(written.vault, "Auricula");
        assert_eq!(written.titles, lines.iter().map(|l| l.text.clone()).collect::<Vec<_>>());
        // Le coffre existe, et il porte exactement une carte par ligne ouverte.
        let state = store.state().unwrap();
        assert!(state.spaces.contains_key(&("alice".to_string(), "Auricula".to_string())));
        let cards = store.cards("alice", Some("Auricula"), 1_700_000_000).unwrap();
        assert_eq!(cards.len(), lines.len(), "aucune ligne perdue, aucune carte inventée");
        let shown: Vec<(String, &'static str, Option<String>)> = cards
            .iter()
            .map(|c| (c.title.clone(), c.state.as_str(), c.blocked_reason.clone()))
            .collect();
        assert!(shown.contains(&("Compiler sur la machine".to_string(), "a_faire", Some("Mac".to_string()))));
        assert!(shown.contains(&("En cours, reprise du 24/12".to_string(), "en_cours", None)));
        assert!(shown.contains(&("Attend un accord".to_string(), "a_faire", Some("Attend William".to_string()))));
        // Le fichier n'est pas touché et le corps garde l'origine.
        let card = store.cards("alice", Some("Auricula"), 1_700_000_000).unwrap();
        assert!(card.iter().any(|c| c.title == "Première ligne ouverte" && c.body.contains("ligne 4")));
    }

    #[test]
    fn une_ligne_trop_longue_donne_un_intitule_coupe_et_le_texte_entier_dans_le_corps() {
        // Le fichier réel d'Auricula a des lignes de plusieurs milliers de signes : une carte
        // n'accepte que 300 octets d'intitulé, et rien de la ligne ne doit être perdu.
        let longue = format!("Décision du 24/12 : {}", "un motif de plus, ".repeat(60));
        let markdown = format!("## En cours\n- [ ] {longue}\n");
        let lines = open_lines(&markdown);
        let title = lines[0].title();
        assert!(title.len() <= TITLE_MAX, "intitulé trop long : {} octets", title.len());
        assert!(title.ends_with('…'), "{title}");
        assert!(title.starts_with("Décision du 24/12 : un motif de plus"), "{title}");
        let body = lines[0].body("f.md");
        assert!(body.starts_with(longue.trim_end()), "le texte entier reste dans le corps");
        assert!(body.contains("Repris de f.md, ligne 2"), "{body}");
    }

    #[test]
    fn une_ligne_courte_garde_son_intitule_entier_et_un_corps_sans_doublon() {
        let lines = open_lines("- [ ] Court\n");
        assert_eq!(lines[0].title(), "Court");
        assert!(!lines[0].body("f.md").starts_with("Court"), "pas de doublon quand rien n'est coupé");
    }

    #[test]
    fn le_texte_est_garde_tel_quel_sans_etre_reécrit() {
        let markdown = "- [ ] « guillemets », accents, `code` et 12 h 35 — tout reste\n";
        let lines = open_lines(markdown);
        assert_eq!(lines.len(), 1);
        assert_eq!(lines[0].text, "« guillemets », accents, `code` et 12 h 35 — tout reste");
    }
}
