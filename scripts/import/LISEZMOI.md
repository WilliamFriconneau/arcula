# Préparer l'import d'un relevé bancaire

`classer_releve.py` transforme un export bancaire (.xlsx ou CSV) en un CSV par catégorie, au format que l'import de la page Finances sait lire (`Date;Libellé;Montant`, montants signés).

- Les transferts internes (vers l'épargne, entre comptes) sont écartés : ce ne sont pas des dépenses.
- Les catégories viennent de `regles-categories.json` (règles génériques). Les règles propres à une personne (commerces locaux, noms, comptes) restent dans un fichier hors dépôt, passé avec `--regles-perso`, de la même forme (`interne` et `categories`).
- L'import de la page applique une seule catégorie par passage : un passage par fichier produit.

Test : `python3 -m unittest test_classer_releve.py` dans ce dossier.

## Catalogue d’exercices de Robustus

`catalogue_exercices.py` prépare une banque à partir de trois fichiers JSON locaux.

- `--ancien` reçoit les colonnes typées de la banque et toutes ses lignes sous `{"columns": [...], "rows": [...]}`. Chaque ligne contient `values` et, si disponibles, `id` et `created_at`.
- `--wger` reçoit l’instantané intégral d’[exerciseinfo](https://wger.de/api/v2/exerciseinfo/?limit=1000). Le script privilégie une traduction française créditée, puis une traduction anglaise créditée. La source et la licence de la fiche et de son texte sont conservées.
- `--free-exercise-db` reçoit [exercises.json](https://raw.githubusercontent.com/yuhonas/free-exercise-db/main/dist/exercises.json). Le jeu complète wger avec les noms absents. Ses lignes portent le crédit du jeu de données et la licence [Unlicense](https://github.com/yuhonas/free-exercise-db/blob/main/LICENSE).
- `--sortie` crée le fichier de préparation. Les images et vidéos restent dans leurs sources.

Les rapprochements se font sur un nom unique après normalisation. La copie garde le nom, les réglages et l’état actif de chaque ligne d’origine. Le rapport compte les lignes sans rapprochement unique. Les vérifier dans la copie avant le chargement. Les liens source et licence restent dans les colonnes typées avec l’attribution.

Pour une instance de recette, `--charger URL_MCP --espace ESPACE --cle-fichier FICHIER` crée puis remplit la banque par lots. Si « Banque d’exercices » existe déjà avec les anciennes colonnes, utiliser `--nom "Banque d'exercices (avec crédits)"` pour garder la banque d’origine disponible. La page préfère la banque avec crédits quand les deux existent. Un second chargement du même instantané ne crée pas de doublons.

La recette `scripts/e2e/apps.mjs` charge un petit catalogue d’essai, puis vérifie la migration de 20 lignes, la recherche, les filtres et les crédits. Pour rejouer avec les jeux publics, définir `ROBUSTUS_CATALOGUE_SNAPSHOTS` vers un dossier avec `wger.json` et `free-exercise-db.json`. `SHOTS` conserve les captures 390 × 844.
