# Sauvegarder et restaurer

La mémoire n'est pas dans un seul fichier : chaque compte a sa base, sous
`accounts/<compte>/`. **Sauvegarde tout le dossier de données**, pas seulement
`arcula.db`. Sous Linux avec le service : `/var/lib/arcula`. Pour macOS et
Windows, voir [le guide](install-desktop.md).

## Sauvegarder

```sh
sudo systemctl stop arcula
sudo tar czf arcula-sauvegarde-$(date +%F).tgz -C /var/lib arcula
sudo systemctl start arcula
sudo tar tzf arcula-sauvegarde-$(date +%F).tgz | grep accounts/
```

La dernière commande doit montrer la base de chaque compte.

L'archive contient toute la mémoire en clair : conserve-la chiffrée, ailleurs que
sur cette machine.

Après une sauvegarde réussie et vérifiée, note-la : l'outil `status` affiche alors
sa date (`last_backup_at`) au lieu de `null`.

```sh
sudo -u arcula scribe backup-done
```

## Restaurer

Cela remplace la mémoire actuelle par celle de la sauvegarde. L'ancienne est mise
de côté, pas effacée.

```sh
sudo systemctl stop arcula
sudo mv /var/lib/arcula /var/lib/arcula.avant-$(date +%F-%H%M)
sudo tar xzf arcula-sauvegarde-AAAA-MM-JJ.tgz -C /var/lib
sudo chown -R arcula:arcula /var/lib/arcula
sudo systemctl start arcula
```

La sauvegarde automatique vers un NAS (WebDAV) sera intégrée à l'application.
