# Ligne de commande

`arcula --help` liste les commandes. L'option globale `--db` (ou `ARCULA_DB`)
choisit le fichier de base.

## Installation et comptes

```sh
arcula init                              # crée la base et son schéma
arcula account create alice [--email …]  # premier compte = propriétaire
arcula key create alice --label assistant
```

## MCP en STDIO

```sh
arcula mcp --account alice
```

## MCP en HTTP

Le serveur expose `/mcp` (POST, JSON-RPC) et `/mcp` en GET décrit les outils :

```sh
arcula serve --bind 127.0.0.1:8791
curl -sS http://127.0.0.1:8791/mcp -H "Authorization: Bearer $ARCULA_KEY" \
  -H 'content-type: application/json' \
  -d '{"jsonrpc":"2.0","id":1,"method":"tools/list"}'
```

## Lire et écrire

```sh
arcula spaces
arcula recall "mot"
arcula todo dev
arcula read <id> [--space dev]
arcula remember --space inbox "texte" [--title "Titre"]
arcula stats [--space dev] [--json]
```

## Entretien

```sh
arcula verify          # vérifie la chaîne de hachage du journal
arcula import <dossier-export> --account alice
arcula janitor_status  # avec une clé d'administration
arcula janitor_run
arcula janitor_review
```

## Service et secours

```sh
arcula service print --bind 127.0.0.1:8791   # unité systemd/launchd
arcula tpm status [--json]
arcula tpm enroll | disable | reenroll
arcula unlock --bind 127.0.0.1:8791          # ouvre une base chiffrée à la main
arcula login <url> [--key …]
arcula whoami
```
