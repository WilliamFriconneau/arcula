# Feuille de route

## Jalons (jours-agent)

| Jalon | Contenu | Jours |
|---|---|---|
| J0 | Socle : journal, état, comptes/clés, `/mcp` HTTP et STDIO, SQLite | 10 |
| J1 | Stockages SQLite et SQLCipher, verrouillage au redémarrage, bascule réimportée | 12 |
| J2 | Site : lecture, recherche, édition, todos, bases, tableaux de bord, historique | 12 |
| J3 | Dossier Markdown dans les deux sens, reconstruction depuis le dossier | 10 |
| J4 | Google Drive (Docs et Sheets, Doc « à retenir ») | 10 |
| J5 | Import/export par stockage, import de l'export Arcula actuel | 8 |
| J6 | Onboarding et page produit | 6 |
| J7 | Janitor et fonctions mémoire (Mem0/Hindsight) | 12 |
| J8 | Paquets Linux (Arch, Debian) et mises à jour | 6 |
| J9 | Relais loculus gratuit, TLS de bout en bout par SNI | 12 |
| J10 | Paquets macOS et Windows | 10 |

## Deux stockages de base, nommés tels quels

- **SQLite** : base en clair, disponible immédiatement après un redémarrage.
  Défaut à l'installation. Les sauvegardes restent chiffrées, avec une clé à part.
- **SQLCipher** : base chiffrée par une phrase de passe que la machine ne garde
  pas. Après chaque redémarrage, la mémoire est **verrouillée** : `/mcp` répond
  « mémoire verrouillée, déverrouillez sur <adresse> » et refuse les écritures
  (aucune mise en file en clair). Le site affiche l'état en permanence.

## Matrice de compatibilité des stockages

✓ natif, — absent ou dégradé (l'état canonique garde tout, le stockage montre moins).

| Type | SQLite | Markdown / Obsidian | Google Drive |
|---|---|---|---|
| Note datée | ✓ | ✓ (fichier + frontmatter) | ✓ (Doc) |
| Todo épinglée | ✓ | ✓ (propriété `pinned`) | — |
| Instructions | ✓ | ✓ | ✓ (texte) |
| État confirmé | ✓ | ✓ (statut) | ✓ (ligne de statut) |
| Remplacement + historique | ✓ | — (versions précédentes seulement avec git) | — |
| Retrait motivé | ✓ | ✓ (statut, fichier gardé) | ✓ (texte) |
| Copies liées | ✓ | — (fichiers distincts) | — |
| Bases (tables) | ✓ | — (Bases `.base` non écrites) | — |
| Tableaux de bord | ✓ | — | — |
| Liens et graphe | ✓ | ✓ (wikilinks, vue graphe) | — |
| Entités | ✓ | — (notes simples) | — |
| Pièces jointes | ✓ | ✓ (fichiers du dossier) | ✓ (fichiers Drive) |
| Santé | ✓ | ✓ (notes JSON) | — |

Chaque stockage limité affiche un avertissement dans l'onboarding et les
réglages : « Ce stockage ne garde pas les tableaux de bord : vous les verrez
seulement sur le site. »

## Contrats à conserver

`health_ingest` (vitals_day, sleep_night, body, workout) et les notes de
symptôme (`symptome`, `signe/<slug>`, JSON daté) restent acceptés tels quels.

## Reconstruction depuis un dossier Markdown

Le frontmatter de chaque fichier porte : id stable, statut, version et date,
tags et liens, espace, source. Un fichier ajouté à la main sans id devient une
note ; un fichier supprimé devient un retrait, jamais un effacement.
