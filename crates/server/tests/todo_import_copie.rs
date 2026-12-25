// SPDX-License-Identifier: AGPL-3.0-only
//! L'import d'un fichier de to-do, lancé par la commande sur une **copie** d'une base
//! existante : le compte rendu (nombre de cartes et intitulés) sort sur la sortie, la copie
//! reçoit les cartes, la base d'origine n'est pas touchée d'un octet.
#[path = "common/scratch.rs"]
mod scratch;
use std::path::Path;
use std::process::{Command, Output};

use arcula_core::Store;

const FICHIER: &str = "\
# Auricula

## Prêt (sans Mac)
- [ ] Première ligne ouverte
  - son détail, gardé
- [ ] Deuxième ligne ouverte
- [x] Une ligne cochée : elle ne devient pas une carte

## Attente Mac
- [ ] Compiler sur la machine

## En cours
- [ ] En cours, reprise du 24/12
";

const INTITULES: [&str; 4] = [
    "Première ligne ouverte",
    "Deuxième ligne ouverte",
    "Compiler sur la machine",
    "En cours, reprise du 24/12",
];

/// Le vrai fichier d'Auricula a des lignes de plusieurs milliers de signes, plus longues
/// qu'un intitulé de carte ne l'accepte : l'import doit passer quand même.
const LONGUE: &str = "Ligne interminable, comme dans le vrai fichier : ";

/// La commande, appelée comme en vrai : la base de l'instance avec `--db`, le compte à part,
/// et `--account-db` pour viser la copie.
fn importer(instance: &Path, compte: &Path, fichier: &Path, dry_run: bool) -> Output {
    let mut command = Command::new(env!("CARGO_BIN_EXE_scribe"));
    command
        .arg("--db")
        .arg(instance)
        .arg("todo-import")
        .arg(fichier)
        .arg("--account")
        .arg("william")
        .arg("--vault")
        .arg("Auricula")
        .arg("--account-db")
        .arg(compte);
    if dry_run {
        command.arg("--dry-run");
    }
    command.output().unwrap()
}

/// Une base de départ qui ressemble à la vraie : un compte et deux cartes déjà là.
fn base_de_depart(dir: &Path) -> std::path::PathBuf {
    let base = dir.join("source-arcula.db");
    let instance = dir.join("instance-arcula.db");
    Store::open(&instance).unwrap().create_account("william", None).unwrap();
    let store = Store::open(&base).unwrap();
    for titre in ["Une carte deja la", "Une autre carte deja la"] {
        store
            .card_add_many(
                "william",
                &[(
                    arcula_core::NewCard {
                        space: "Notes",
                        title: titre,
                        body: "",
                        priority: 0,
                        due: None,
                        repeats: None,
                    },
                    Vec::new(),
                )],
                "test",
                1_700_000_000,
            )
            .unwrap();
    }
    drop(store);
    base
}

/// Une copie, comme on copie la base réelle avant de lancer quoi que ce soit dessus.
fn copier(base: &Path, vers: &Path) -> std::path::PathBuf {
    let copie = vers.join("arcula.db");
    std::fs::copy(base, &copie).unwrap();
    let wal = base.with_extension("db-wal");
    if wal.exists() {
        std::fs::copy(&wal, copie.with_extension("db-wal")).unwrap();
    }
    copie
}

/// Le fichier de l'essai : les lignes du fixture, plus une ligne très longue.
fn fichier_de_depart(dir: &Path) -> std::path::PathBuf {
    let fichier = dir.join("auricula.md");
    let longue = format!("{LONGUE}{}", "un motif de plus, ".repeat(40));
    std::fs::write(&fichier, format!("{FICHIER}\n## En cours\n- [ ] {longue}\n")).unwrap();
    fichier
}

#[test]
fn la_commande_importe_dans_une_copie_et_rend_le_compte_et_les_intitules() {
    let (dir, _guard) = scratch::scratch();
    let source = base_de_depart(&dir);
    let avant = std::fs::read(&source).unwrap();
    let dossier = dir.join("copie");
    std::fs::create_dir_all(&dossier).unwrap();
    let copie = copier(&source, &dossier);
    let fichier = fichier_de_depart(&dir);

    let sortie = importer(&dir.join("instance-arcula.db"), &copie, &fichier, false);
    assert!(sortie.status.success(), "{}", String::from_utf8_lossy(&sortie.stderr));
    let dit = String::from_utf8_lossy(&sortie.stdout).to_string();
    assert!(dit.contains("5 cartes dans le coffre « Auricula »"), "{dit}");
    for intitule in INTITULES {
        assert!(dit.contains(&format!("- {intitule}")), "{intitule} manque dans : {dit}");
    }
    assert!(dit.contains(&format!("- {LONGUE}")), "la ligne longue est coupée au mot : {dit}");
    assert!(!dit.contains("Une ligne cochée"), "les cochées restent dans le fichier");

    // La copie a reçu les cartes, à côté de celles qui étaient déjà là.
    let state = Store::open(&copie).unwrap();
    let auricula = state.cards("william", Some("Auricula"), 1_700_000_001).unwrap();
    let titres: Vec<&str> = auricula.iter().map(|card| card.title.as_str()).collect();
    assert_eq!(&titres[..4], &INTITULES[..], "une carte par ligne ouverte, dans l'ordre du fichier");
    assert!(titres[4].starts_with(LONGUE), "intitulé coupé : {}", titres[4]);
    assert!(titres[4].len() <= 300, "intitulé dans la limite d'une carte : {}", titres[4].len());
    let longue = auricula.iter().find(|card| card.title.starts_with(LONGUE)).unwrap();
    assert!(longue.body.starts_with(LONGUE), "le texte entier est dans le corps");
    assert!(longue.body.len() > 700, "rien de la ligne n'est perdu : {} octets", longue.body.len());
    assert_eq!(state.cards("william", Some("Notes"), 1_700_000_001).unwrap().len(), 2);
    drop(state);

    // La base d'origine n'a pas bougé d'un octet, et le fichier non plus.
    assert_eq!(std::fs::read(&source).unwrap(), avant, "la base source reste intacte");
    let fichier_texte = std::fs::read_to_string(&fichier).unwrap();
    assert!(fichier_texte.ends_with('\n') && fichier_texte.starts_with("# Auricula"));
}

#[test]
fn dry_run_rend_le_compte_sans_rien_ecrire() {
    let (dir, _guard) = scratch::scratch();
    let source = base_de_depart(&dir);
    let avant = std::fs::read(&source).unwrap();
    let fichier = fichier_de_depart(&dir);

    let sortie = importer(&dir.join("instance-arcula.db"), &source, &fichier, true);
    assert!(sortie.status.success(), "{}", String::from_utf8_lossy(&sortie.stderr));
    let dit = String::from_utf8_lossy(&sortie.stdout).to_string();
    assert!(dit.contains("5 lignes ouvertes"), "{dit}");
    assert_eq!(std::fs::read(&source).unwrap(), avant, "rien écrit : base identique");
    let state = Store::open(&source).unwrap();
    assert!(state.cards("william", Some("Auricula"), 1_700_000_001).unwrap().is_empty());
}
