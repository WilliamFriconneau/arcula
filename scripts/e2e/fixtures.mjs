// SPDX-License-Identifier: AGPL-3.0-only
// Données entièrement inventées, de la même forme que de vrais tableaux de bord.

const col = (name, kind = "text", required = false) => ({ name, kind, required });
const dates = ["2026-01-05", "2026-01-12", "2026-01-19"];
const long = (n, name) =>
  `${n}. ${name} · échauffement 50 % × 5 enchaîné sur la première série · repos 3 min entre les séries · consigne : garder un mouvement régulier du début à la fin de chaque série · si l'appareil est pris : variante guidée à la poulie ou variante libre assise avec deux haltères légers`;

export const bases = {
  carnet: {
    space: "health", name: "Carnet",
    columns: [col("date", "date", true), col("exercice", "text", true), col("serie", "integer"), col("charge_prevue", "number"), col("reps_prevues", "integer"), col("charge", "number"), col("reps", "integer"), col("rpe", "number"), col("echauffement", "bool"), col("remarque")],
    rows: dates.flatMap((date, i) => [1, 2].map((serie) => ({ date, exercice: "Mouvement A", serie, charge_prevue: 20 + i, reps_prevues: 8, charge: 20 + i, reps: 8, rpe: 7, echauffement: false }))),
  },
  signes: {
    space: "health", name: "Journal",
    columns: [col("date", "date", true), col("heure"), col("signe", "text", true), col("intensite", "number"), col("zone"), col("duree"), col("contexte"), col("declencheur"), col("sommeil_h", "number"), col("fatigue", "number"), col("stress", "number"), col("traitement"), col("remarque")],
    rows: dates.map((date) => ({ date, signe: "Signe inventé", intensite: 2, duree: "une heure", contexte: "Contexte inventé" })),
  },
  pieces: {
    space: "home", name: "Entretien",
    columns: [col("appareil", "text", true), col("categorie"), col("piece"), col("type_pile"), col("niveau", "number"), col("dernier_changement", "date")],
    rows: [{ appareil: "Capteur d'exemple", categorie: "Pile", piece: "Entrée", niveau: 60, dernier_changement: "2026-01-05" }],
  },
  budget: {
    space: "finances", name: "Mensuel",
    columns: [col("date", "date", true), col("compte"), col("net_eur", "number"), col("solde_fin_eur", "number")],
    rows: dates.map((date, i) => ({ date, compte: "Compte d'exemple", net_eur: 100 + i, solde_fin_eur: 1000 + 50 * i })),
  },
  projets: {
    space: "dev", name: "Projets",
    columns: [col("projet", "text", true), col("etat", "text", true), col("suite"), col("revue", "date", true)],
    rows: [{ projet: "Projet d'exemple", etat: "En cours", suite: "Prochaine étape inventée", revue: "2026-01-05" }],
  },
};

const entryOf = (title, base, columns) => ({ type: "entry", title, base, entry: { columns, defaults: columns.includes("date") ? { date: "today" } : {} } });
const table = (title, base, columns, extra = {}) => ({ type: "table", title, base, columns, ...extra });
const board = (file, space, title, cards) => ({ file: `${file}.dashboard.json`, space, manifest: { version: 2, title, cards } });

export const dashboards = [
  board("seance-du-jour", "health", "Séance du jour", [
    ...["Mouvement A", "Mouvement B", "Mouvement C", "Mouvement D", "Mouvement E"].map((name, i) =>
      table(long(i + 1, name), "carnet", ["serie", "charge_prevue", "reps_prevues", "charge", "reps", "rpe", "echauffement", "remarque"], { entry: { columns: ["charge", "reps", "rpe", "remarque"] } })),
    table("Programme d'exemple · repos 3 min sur les mouvements lourds, 2 à 3 min sur les autres, 90 s en isolation", "carnet", ["date", "exercice", "serie", "charge", "reps"]),
  ]),
  board("objectifs-recuperation", "health", "Objectifs et récupération", [
    { type: "kpi", title: "Dernière charge", base: "carnet", columns: ["charge"], units: { charge: "kg" } },
    { type: "bar", title: "Répétitions par séance", base: "carnet", x: "date", y: ["reps"] },
  ]),
  board("entrainement", "health", "Entraînement", [
    { type: "line", title: "Charge au fil des séances", base: "carnet", x: "date", y: ["charge", "charge_prevue"] },
    entryOf("Noter une série", "carnet", ["date", "exercice", "serie", "charge", "reps", "rpe", "echauffement", "remarque"]),
  ]),
  board("sante", "health", "Bien-être", [
    { type: "kpi", title: "Signes rapportés sur 7 jours", base: "signes", columns: ["signe"], aggregate: "count" },
    entryOf("Noter un signe ou un symptôme", "signes", bases.signes.columns.map((c) => c.name)),
    { type: "timeline", title: "Journal des signes", base: "signes", columns: ["date", "signe", "intensite", "duree", "contexte"] },
  ]),
  board("maison", "home", "Logement", [
    table("Entretien à prévoir", "pieces", ["appareil", "categorie", "piece", "type_pile", "niveau", "dernier_changement"]),
    entryOf("Ajouter un appareil", "pieces", ["appareil", "categorie", "piece", "niveau", "dernier_changement"]),
  ]),
  board("finances", "finances", "Finances", [
    { type: "kpi", title: "Solde de fin de mois", base: "budget", columns: ["solde_fin_eur"], units: { solde_fin_eur: "€" } },
    { type: "line", title: "Évolution du solde", base: "budget", x: "date", y: ["solde_fin_eur"] },
    table("Détail par mois", "budget", ["date", "compte", "net_eur", "solde_fin_eur"]),
  ]),
  board("projets", "dev", "Projets", [
    table("Suivi", "projets", ["projet", "etat", "suite", "revue"]),
    entryOf("Ajouter un projet", "projets", ["projet", "etat", "suite", "revue"]),
  ]),
];
