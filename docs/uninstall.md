# Désinstaller

```sh
sudo systemctl disable --now arcula
sudo rm /etc/systemd/system/arcula.service
sudo systemctl daemon-reload
sudo rm /usr/local/bin/scribe /usr/local/bin/arcula
```

Les données restent dans `/var/lib/arcula`. Pour les supprimer :

```sh
sudo rm -rf /var/lib/arcula
```

Fais une sauvegarde avant : cette commande efface la mémoire.
