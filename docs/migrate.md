# Migration vers une autre machine

Toute la mémoire tient dans le dossier de données (`/var/lib/arcula` par
défaut) : la base, une base par compte sous `accounts/`, et les sauvegardes.
Un déménagement est une copie de ce dossier, puis un arrêt de l'ancienne
instance.

## 1. Sauvegarder et arrêter

```sh
sudo systemctl stop arcula
sudo tar czf arcula-complet-$(date +%F).tgz /var/lib/arcula
```

La sauvegarde contient la mémoire en clair si le stockage est SQLite : chiffrez
l'archive (age, GPG) avant de la déplacer.

## 2. Préparer la nouvelle machine

Installez Arcula comme pour une installation neuve, sans lancer le premier
compte :

```sh
cargo build --release
sudo ARCULA_BIN=./target/release/arcula sh scripts/install-linux.sh
sudo systemctl stop arcula
```

## 3. Copier les données

```sh
sudo rm -rf /var/lib/arcula/*
sudo tar xzf arcula-complet-XXXX.tgz -C /
sudo chown -R arcula:arcula /var/lib/arcula
sudo chmod 700 /var/lib/arcula
```

Si l'ancienne base était chiffrée par SQLCipher, la nouvelle machine demandera
la phrase de passe au premier démarrage. La clé de récupération reste valable.
Le déverrouillage TPM est lié à la puce : réactivez-le sur la nouvelle machine
(**Stockage → TPM**), il ne se copie pas.

## 4. Démarrer et vérifier

```sh
sudo systemctl start arcula
curl -sS http://127.0.0.1:8791/healthz
```

Ouvrez le site, vérifiez le nombre de notes et l'historique, puis branchez les
assistants sur la nouvelle adresse. Ne laissez jamais deux instances écrire sur
deux copies du même journal : gardez l'ancienne arrêtée.

## 5. Adresse et certificats

Les clés d'accès (passkey) sont liées à l'adresse du serveur. Si l'adresse
change, réenregistrez-les. Les clés d'API continuent de fonctionner ; révoquez
celles que vous ne voulez plus.
