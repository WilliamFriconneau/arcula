# Sauvegarder

La mémoire vit dans un seul fichier SQLite, `arcula.db`, et ses fichiers
`-wal` / `-shm`. Une sauvegarde correcte inclut les trois.
Les cartes de tâches (tables `card*`) sont dans le même fichier.

## À froid (simple)

```sh
sudo systemctl stop arcula
sudo tar czf arcula-backup-$(date +%F).tgz /var/lib/arcula
sudo systemctl start arcula
```

## À chaud

Utilise la sauvegarde SQLite :

```sh
sqlite3 /var/lib/arcula/arcula.db ".backup '/chemin/arcula-backup.db'"
```

Une sauvegarde non chiffrée contient toute la mémoire en clair : conserve-la
chiffrée, avec une clé distincte de celle de la base.

Après une sauvegarde réussie et vérifiée, note-la : l'outil `status` affiche alors
sa date (`last_backup_at`) au lieu de `null`.

```sh
sudo -u arcula scribe --db /var/lib/arcula/arcula.db backup-done
```

La sauvegarde automatique vers un NAS (WebDAV) sera intégrée à l'application.
