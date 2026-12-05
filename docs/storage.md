# Stockages

Le journal d'événements est l'unique source de vérité. Un stockage n'est qu'une
projection de ce journal : il montre la même mémoire, avec ses limites. Ajouter
un stockage ne change pas la mémoire ; le retirer ne la supprime pas.

## SQLite (par défaut)

Une base dans le dossier de l'application, en clair sur le disque. Toutes les
fonctions sont disponibles : notes, bases, tableaux de bord, historique.
Protégez le disque (FileVault, BitLocker, LUKS2) si la machine n'est pas dans un
lieu sûr.

## SQLCipher (base chiffrée)

La même base, chiffrée par une phrase de passe d'au moins 10 caractères.

- La phrase de passe est demandée à la mise en place, puis après chaque
  redémarrage : la mémoire est verrouillée tant qu'elle n'est pas déverrouillée
  (`arcula unlock` en secours, ou la page `/unlock`).
- Une clé de récupération est affichée et téléchargée une seule fois. Elle
  ouvre la mémoire si la phrase de passe est perdue. Elle est vérifiée par
  quatre caractères retapés à la mise en place.
- Depuis **Stockage**, la clé de récupération peut être régénérée (l'ancienne
  cesse alors de fonctionner) et la base peut être reconvertie en SQLite en
  clair, avec un avertissement et une copie chiffrée conservée à côté.

## Déverrouillage automatique par TPM (Linux)

Avec une puce TPM 2.0, la phrase de passe peut être scellée par la puce pour que
le service ouvre la base au démarrage, sans intervention. La phrase de passe
reste valable si la puce disparaît ou si la carte mère change. Désactiver
l'option ne touche pas aux données.

## Dossier Markdown

Un dossier sur le serveur reçoit une copie `.md` de chaque note. Il peut être un
dossier synchronisé (OneDrive, Google Drive, Syncthing, iCloud) : Arcula écrit
les fichiers, la synchronisation les transporte.

- Chaque fichier porte un en-tête `id`, `space`, `title`, `tags`, `status`,
  `pinned`, `created`, `updated`, `source`.
- Une modification faite à la main dans le dossier est relue et ajoutée au
  journal comme un événement ordinaire : elle apparaît dans l'historique, et la
  dernière écriture gagne.
- Un fichier `.md` sans en-tête devient une note : son premier titre sert de
  titre, son dossier sert d'espace.
- Arcula ne supprime jamais un fichier ; supprimer une copie ne supprime pas la
  note, la copie revient à la synchronisation suivante.
- **Stockages multiples :** n'activez qu'un seul dossier synchronisé par
  mémoire. Deux dossiers qui se recopient entre eux produiraient des
  événements en boucle.

La synchronisation tourne toutes les minutes quand le dossier est actif, et le
bouton **Synchroniser maintenant** la déclenche à la demande.
