# Architecture

## Une seule vérité : le journal

Chaque écriture devient un événement immuable dans un journal (table `events`).
Un événement porte : compte, espace, type, date, auteur, contenu, et le hachage
de l'événement précédent. Toute la mémoire se reconstruit en rejouant le journal.

L'état matérialisé (notes, versions, statuts) est calculé à partir du journal et
jamais modifié à la main. Les statuts sont : active, remplacée, retirée, état
confirmé. Un retrait ne supprime rien : il change le statut et ajoute une version.

## Les stockages sont des projections

Un stockage (SQLite, dossier Markdown, Google Drive) ne détient pas la vérité.
Il reçoit l'état et le reflète. Une modification faite dans un stockage (édition
dans Obsidian, ajout dans un Doc) devient d'abord un événement, puis se propage.
En cas de conflit, la dernière écriture gagne et l'ancienne version reste dans
l'historique : jamais deux vérités.

## Accès

Un seul cœur de service sert les trois entrées :

- `/mcp` en HTTP (Streamable HTTP, clé API `Authorization: Bearer`) ;
- `arcula mcp` en STDIO (même état, même base, pas de second serveur) ;
- le site local (onboarding, lecture, recherche) — jalons suivants.

## Code

- `crates/core` : journal, état, comptes et clés. Aucune dépendance au système.
- `crates/server` : transports HTTP et STDIO, chemins par OS, commandes.

Le cœur ne connaît ni Linux, ni systemd : l'intégration système vit dans
`src/service.rs` et dans les scripts d'installation.
