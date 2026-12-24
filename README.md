# Scribe

Mémoire personnelle, sur votre serveur. Loculus Scribe (la commande s’appelle `scribe`, l’ancienne `arcula` reste un alias) garde un journal de tout ce qui
est écrit, expose cette mémoire à un assistant par MCP (HTTP et STDIO), et la
montre dans une page web locale.

Un seul état de mémoire fait foi : le journal d'événements. Les stockages (base
SQLite, dossier Markdown, Drive) n'en sont que des projections : ils montrent la
même mémoire, chacun avec ses limites.

Scribe est un logiciel libre sous **AGPL-3.0-only**. Voir [LICENSE](LICENSE).

## Installer

Rien à compiler : télécharge le programme de ton système sur la
[page des versions](https://github.com/WilliamFriconneau/scribe/releases/latest),
puis suis son guide :

- [Linux](docs/install-linux.md) (démarre tout seul avec l'ordinateur) ;
- [macOS ou Windows](docs/install-desktop.md).

Scribe est un serveur : l'ordinateur qui l'héberge doit rester allumé, sans veille.
Choisis ensuite selon ton usage :

| Tu veux l'utiliser | Il te faut | Guide |
|---|---|---|
| sur ce seul ordinateur | rien de plus | [En local](docs/local.md) |
| depuis tes autres appareils | Tailscale sur chacun | [Tailscale](docs/tailscale.md) |
| avec un assistant en ligne (Claude, ChatGPT…) | un nom de domaine et une box réglable | [Nom de domaine](docs/domaine.md) |

Puis [brancher un assistant](docs/connect-assistant.md).

## Compiler (développement)

```sh
cargo build --release
./target/release/scribe init
./target/release/scribe account create alice
./target/release/scribe key create alice --label mon-assistant
./target/release/scribe serve            # http://127.0.0.1:8791
```

La base vit par défaut dans le dossier de données du système
(`~/.local/share/arcula` sous Linux, `~/Library/Application Support/Arcula`
sous macOS, `%PROGRAMDATA%\Arcula` sous Windows ; `/var/lib/arcula` avec le
service Linux). `ARCULA_DB` force un autre fichier ; `ARCULA_DATA_DIR` un autre
dossier.

## Ce que Scribe sait faire

- un journal d'événements append-only, avec chaîne de hachage vérifiable ;
- des comptes cloisonnés : une base mémoire par compte, une clé par assistant ;
- une page web : espaces, notes, todo, recherche, bases, tableaux de bord,
  historique, statistiques ;
- une mémoire chiffrée SQLCipher, avec clé de récupération et déverrouillage
  automatique par TPM 2.0 ;
- une copie Markdown dans un dossier, y compris synchronisé, où une modification
  faite à la main revient comme un événement ;
- un janitor qui propose doublons, notes vides, liens et tags, sans rien
  appliquer sans accord ;
- des passkeys (WebAuthn), un mot de passe Argon2id, un code TOTP et des codes
  de récupération ;
- MCP en HTTP et en STDIO, et une CLI.

## Documentation

- [Documentation complète](docs/index.md)
- [Architecture](docs/ARCHITECTURE.md)
- [Installer sous Linux](docs/install-linux.md)
- [Se connecter en local](docs/local.md)
- [Se connecter avec Tailscale](docs/tailscale.md)
- [Brancher un assistant](docs/connect-assistant.md)
- [Ligne de commande](docs/cli.md)
- [Stockages](docs/storage.md)
- [Clés et récupération](docs/keys-recovery.md)
- [Janitor](docs/janitor.md)
- [Sauvegarder](docs/backup.md)
- [Migrer vers une autre machine](docs/migrate.md)
- [Désinstaller](docs/uninstall.md)

## Contribuer

Les contributions sont bienvenues sous AGPL-3.0-only. Le journal, les
sauvegardes et les appareils réels ne servent jamais de banc d'essai : les tests
tournent sur des bases temporaires et des simulateurs.

## Licence

Scribe est distribué sous [GNU Affero General Public License v3.0
uniquement](LICENSE). Si vous faites tourner une version modifiée comme service
réseau, vous devez en publier le code source.
