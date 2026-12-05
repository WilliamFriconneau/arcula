# Arcula

Arcula est un serveur de mémoire personnelle. Il garde un journal de tout ce qui
est écrit, expose cette mémoire à un assistant par MCP (HTTP et STDIO), et la
montre dans une page web locale.

Un seul état de mémoire fait foi. Les stockages (base SQLite, dossier Markdown,
Google Drive) n'en sont que des projections : ils montrent la même mémoire,
chacun avec ses limites.

## Démarrage rapide (local)

```sh
cargo build --release
./target/release/arcula init
./target/release/arcula account create alice
./target/release/arcula key create alice --label mon-assistant
./target/release/arcula serve            # http://127.0.0.1:8791
```

Brancher un assistant en HTTP :

```
URL : http://127.0.0.1:8791/mcp
En-tête : Authorization: Bearer <clé affichée une seule fois>
```

Brancher un assistant en STDIO (même machine) :

```
commande : arcula mcp --account alice
```

La base vit par défaut dans le dossier de données du système
(`~/.local/share/arcula` sous Linux, `~/Library/Application Support/Arcula`
sous macOS, `%PROGRAMDATA%\Arcula` sous Windows). `ARCULA_DB` force un autre
fichier ; `ARCULA_DATA_DIR` un autre dossier.

## Documentation

- [Architecture](docs/ARCHITECTURE.md)
- [Installer sous Linux](docs/install-linux.md)
- [Se connecter en local](docs/local.md)
- [Se connecter avec Tailscale](docs/tailscale.md)
- [Brancher un assistant](docs/connect-assistant.md)
- [Sauvegarder](docs/backup.md)
- [Désinstaller](docs/uninstall.md)
- [Feuille de route](docs/ROADMAP.md)
