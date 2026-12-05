# Installer sous Linux

## Ce que c'est

Arcula est un serveur : l'ordinateur qui l'héberge doit rester allumé pour que
la mémoire soit disponible. L'installation par défaut n'ouvre aucun port vers
l'extérieur ; le serveur écoute sur `127.0.0.1`.

## Compiler et installer

```sh
cargo build --release
sudo ARCULA_BIN=./target/release/arcula sh scripts/install-linux.sh
```

Le script :

1. crée un utilisateur système `arcula` ;
2. installe le binaire dans `/usr/local/bin/arcula` ;
3. crée la base dans `/var/lib/arcula` ;
4. installe et démarre un service systemd : démarrage au boot, redémarrage seul.

## Premier lancement

Ouvre <http://127.0.0.1:8791> : l'onboarding crée le premier compte, qui devient
propriétaire de l'instance, et affiche une clé d'accès une seule fois.

## Premier compte en ligne de commande (facultatif)

```sh
sudo -u arcula arcula account create alice --email alice@example.com
sudo -u arcula arcula key create alice --label mon-assistant
```

La clé n'est affichée qu'une fois. Garde-la.

## Ecouter sur le réseau local

Par défaut, seul l'ordinateur lui-même peut se connecter. Pour autoriser le
réseau local :

```sh
sudo systemctl edit arcula.service
# ajouter :
# [Service]
# ExecStart=
# ExecStart=/usr/local/bin/arcula serve --bind 0.0.0.0:8791
sudo systemctl daemon-reload && sudo systemctl restart arcula
```

Ne fais cela que sur un réseau de confiance : le site et `/mcp` n'ont alors que
la protection de la clé.

## Vérifier

```sh
systemctl status arcula
curl http://127.0.0.1:8791/healthz
```

## Déverrouillage automatique par TPM

Avec une base SQLCipher et une puce TPM 2.0, le service peut se déverrouiller
seul au démarrage. Voir [tpm.md](tpm.md) : `arcula tpm status`, `enroll`,
`disable`, `reenroll`, et `arcula unlock` en secours. Arcula ne modifie ni le
démarrage, ni le chargeur, ni LUKS.
