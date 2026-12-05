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

## Parcours prioritaire (05/12)

1. Mise en place : cartes de stockage en bento. SQLite recommandé et sélectionné
   par défaut ; SQLCipher avec « Je comprends » sur le verrouillage ; Dossier
   (serveur ou synchronisé : Drive, OneDrive, iCloud, Dropbox, Syncthing) actif ;
   Google Docs (Gemini, NotebookLM) grisé « bientôt ». Avantages et
   inconvénients courts sur chaque carte, avertissement dès deux stockages.
2. Import : export Arcula (49 espaces, 21 920 notes, 2 alias) depuis le site,
   progression, décompte par espace comparé ; zip ou dossier en flux ; fichiers
   serveur déjà présents proposés sans téléversement.
3. Lecture : espaces, notes, todos épinglées, instructions, recherche, bases
   (colonnes et lignes CSV), historique, tableaux de bord du format de l'export.
4. Connexion au site : identifiant et mot de passe (Argon2id), codes de
   récupération, passkey WebAuthn et TOTP, sessions révocables, CSRF. La clé
   `ark_` ne sert plus qu'aux assistants. SSO Google/GitHub en option par instance.
5. Projection Markdown en écriture (sens aller), puis reprise des modifications
   manuelles (sens inverse). Lecture en flux des dossiers cloud, conflits
   signalés, fichiers à la demande.

## J1 : options SQLCipher

- Déverrouillage automatique au démarrage par TPM 2.0 sur Linux :
  `systemd-creds encrypt --with-key=tpm2`, unité avec
  `LoadCredentialEncrypted=`. Clé toujours enveloppée deux fois (TPM et phrase
  de passe ou code de récupération) : un TPM effacé ou une carte mère changée
  se déverrouille à la main, sans perte.
- PCR Secure Boot en option avancée seulement, avec l'avertissement qu'une mise
  à jour du noyau ou du firmware peut exiger un déverrouillage manuel.
- Ce que cela protège : vol du disque seul, copie des fichiers. Ce que cela ne
  protège pas : machine allumée, droits root. Même niveau que LUKS2 avec TPM.
- Sans TPM détecté, l'option est grisée avec la raison.
- L'installeur ne touche ni au boot, ni au chargeur, ni aux PCR.

## Après les lots du 05/12 : ouverture (L7)

- Licence AGPL-3.0 à la place de PolyForm, dans LICENSE, les en-têtes et le README.
- Audit du dépôt et de tout l'historique avant publication (noms, adresses,
  hôtes, IP, tailnet, chemins, jetons, mentions internes). Si quoi que ce soit
  apparaît : dépôt public neuf depuis l'arbre propre, auteur générique, dépôt
  privé intact.
- gitleaks en CI, plus un contrôle de données personnelles sur chaque PR.
- Documentation bilingue sur GitHub Pages, générée depuis docs/ : installer,
  mise en place, stockages, clés et récupération, migrer, utilisateurs
  multiples, accès local et Tailscale, assistants HTTP et STDIO, CLI et MCP
  (référence générée), fournisseurs et janitor, sauvegardes, sécurité, FAQ,
  aide « 3 ans après ».
- Liste des fonctions réellement livrées fournie au Chef avant toute bascule
  publique ; la vitrine loculus.dev passe par Lancement.

## Contrats à conserver

`health_ingest` (vitals_day, sleep_night, body, workout) et les notes de
symptôme (`symptome`, `signe/<slug>`, JSON daté) restent acceptés tels quels.

## Reconstruction depuis un dossier Markdown

Le frontmatter de chaque fichier porte : id stable, statut, version et date,
tags et liens, espace, source. Un fichier ajouté à la main sans id devient une
note ; un fichier supprimé devient un retrait, jamais un effacement.
