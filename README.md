# Scribe

Mémoire personnelle, sur votre serveur. Loculus Scribe (la commande s’appelle `scribe`, l’ancienne `arcula` reste un alias) garde un journal de tout ce qui
est écrit, expose cette mémoire à un assistant par MCP (HTTP et STDIO), et la
montre dans une page web locale.

Un seul état de mémoire fait foi : le journal d'événements. Les stockages (base
SQLite, dossier Markdown, Drive) n'en sont que des projections : ils montrent la
même mémoire, chacun avec ses limites.

Scribe est un logiciel libre sous **AGPL-3.0-only**. Voir [LICENSE](LICENSE).

## Démarrage rapide (local)

```sh
cargo build --release
./target/release/scribe init
./target/release/scribe account create alice
./target/release/scribe key create alice --label mon-assistant
./target/release/scribe serve            # http://127.0.0.1:8791
```

Brancher un assistant en HTTP :

```
URL : http://127.0.0.1:8791/mcp
En-tête : Authorization: Bearer <clé affichée une seule fois>
```

Brancher un assistant en STDIO (même machine) :

```
commande : scribe mcp --account alice
```

La base vit par défaut dans le dossier de données du système
(`~/.local/share/arcula` sous Linux, `~/Library/Application Support/Arcula`
sous macOS, `%PROGRAMDATA%\Arcula` sous Windows). `ARCULA_DB` force un autre
fichier ; `ARCULA_DATA_DIR` un autre dossier.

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
