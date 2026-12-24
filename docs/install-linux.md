# Installer sous Linux

Sous macOS et Windows, voir [Installer sur macOS ou Windows](install-desktop.md).

## Ce que c'est

Scribe (la commande s’appelle `scribe`, l’ancienne `arcula` reste un alias) est un serveur : l'ordinateur qui l'héberge doit rester allumé pour que
la mémoire soit disponible. L'installation par défaut n'ouvre aucun port vers
l'extérieur ; le serveur écoute sur `127.0.0.1`.

Il faut un Linux 64 bits pour processeur Intel ou AMD (x86_64), avec systemd :
Debian 12 ou plus récent, Ubuntu 22.04 ou plus récent, Arch. Il n'y a pas encore
de programme pour les processeurs ARM (Raspberry Pi).

## Télécharger et installer

Des programmes prêts à l'emploi sont publiés pour Linux, macOS et Windows : ni
Git ni Rust à installer. Sur la page des versions (Releases) du dépôt, prends
l'archive `scribe-<version>-x86_64-linux.tar.gz` (le fichier `.sha256` de même
nom permet de vérifier le téléchargement), puis :

```sh
sha256sum -c scribe-<version>-x86_64-linux.tar.gz.sha256
tar -xzf scribe-<version>-x86_64-linux.tar.gz
cd scribe-<version>-x86_64-linux
sudo ARCULA_BIN=./scribe sh install-linux.sh
```

Pour compiler toi-même (développement) : `cargo build --release`, puis
`sudo ARCULA_BIN=./target/release/scribe sh scripts/install-linux.sh`.

Le script :

1. crée un utilisateur système `arcula` ;
2. installe les commandes `scribe` et `arcula` (alias) dans `/usr/local/bin` ;
3. crée la base dans `/var/lib/arcula` ;
4. installe et démarre un service systemd : démarrage au boot, redémarrage seul.

## Premier lancement

Ouvre <http://127.0.0.1:8791> sur cet ordinateur : la page crée le premier compte,
qui devient propriétaire, et affiche une clé d'accès une seule fois. Garde-la
dans ton gestionnaire de mots de passe.

La machine n'a pas d'écran ? Depuis ton ordinateur, ouvre un tunnel puis la même
adresse dans ton navigateur :

```sh
ssh -L 8791:127.0.0.1:8791 ton-utilisateur@adresse-de-la-machine
```

## Laisser la machine allumée

Une machine en veille ne répond plus. Sur un serveur sans écran, il n'y a en
général rien à faire. Sur un ordinateur de bureau ou un portable, désactive la
mise en veille automatique dans les réglages d'énergie, ou :

```sh
sudo systemctl mask sleep.target suspend.target hibernate.target hybrid-sleep.target
# pour revenir en arrière : la même ligne avec « unmask »
```

## Premier compte en ligne de commande (facultatif)

```sh
sudo -u arcula scribe account create alice --email alice@example.com
sudo -u arcula scribe key create alice --label mon-assistant
```

La clé n'est affichée qu'une fois. Garde-la. Les commandes qui touchent à la
mémoire (`account`, `key`, `onboarding`) se lancent avec `sudo -u arcula`.

## Ecouter sur le réseau local

Par défaut, seul l'ordinateur lui-même peut se connecter. Pour autoriser le
réseau local :

```sh
sudo systemctl edit arcula.service
# ajouter :
# [Service]
# ExecStart=
# ExecStart=/usr/local/bin/scribe serve --bind 0.0.0.0:8791
sudo systemctl daemon-reload && sudo systemctl restart arcula
```

Ne fais cela que sur un réseau de confiance : le site et `/mcp` n'ont alors que
la protection de la clé.

## Donner une adresse publique

Pour que les assistants en ligne joignent le serveur, il lui faut une adresse
HTTPS : voir [Avec un nom de domaine](domaine.md) ou
[Avec Tailscale](tailscale.md), qui ne demandent pas de compte Loculus.

## Vérifier

```sh
systemctl status arcula
curl http://127.0.0.1:8791/healthz
```

Si le service ne démarre pas : `sudo journalctl -u arcula -n 30`.

## Mettre à jour

Fais d'abord une [sauvegarde](backup.md). Télécharge la nouvelle archive,
décompresse-la et, depuis son dossier, rejoue la même commande :

```sh
sudo ARCULA_BIN=./scribe sh install-linux.sh
scribe --version
```

La mémoire et tes réglages (`systemctl edit`) sont conservés.

## Ensuite

[Sauvegarder](backup.md) · [Désinstaller](uninstall.md) ·
[Brancher un assistant](connect-assistant.md)

## Déverrouillage automatique par TPM

Avec une base SQLCipher et une puce TPM 2.0, le service peut se déverrouiller
seul au démarrage. Voir [tpm.md](tpm.md) : `scribe tpm status`, `enroll`,
`disable`, `reenroll`, et `scribe unlock` en secours. Scribe ne modifie ni le
démarrage, ni le chargeur, ni LUKS.
