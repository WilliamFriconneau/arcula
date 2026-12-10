# Préparer l'import d'un relevé bancaire

`classer_releve.py` transforme un export bancaire (.xlsx ou CSV) en un CSV par catégorie, au format que l'import de la page Finances sait lire (`Date;Libellé;Montant`, montants signés).

- Les transferts internes (vers l'épargne, entre comptes) sont écartés : ce ne sont pas des dépenses.
- Les catégories viennent de `regles-categories.json` (règles génériques). Les règles propres à une personne (commerces locaux, noms, comptes) restent dans un fichier hors dépôt, passé avec `--regles-perso`, de la même forme (`interne` et `categories`).
- L'import de la page applique une seule catégorie par passage : un passage par fichier produit.

Test : `python3 -m unittest test_classer_releve.py` dans ce dossier.
