# Désinstaller

Sous Linux. Pour macOS et Windows, voir [le guide](install-desktop.md).
Fais d'abord une [sauvegarde](backup.md).

```sh
sudo systemctl disable --now arcula
sudo rm /etc/systemd/system/arcula.service
sudo rm -rf /etc/systemd/system/arcula.service.d
sudo systemctl daemon-reload
sudo rm /usr/local/bin/scribe /usr/local/bin/arcula
```

La mémoire reste dans `/var/lib/arcula` : réinstaller Scribe la retrouve. Pour
l'effacer pour de bon, avec l'utilisateur système :

```sh
sudo rm -rf /var/lib/arcula
sudo userdel arcula
```

Si tu as publié Scribe, retire aussi l'accès : `sudo tailscale serve reset`, ou
la redirection de ports, le proxy et l'enregistrement DNS.
