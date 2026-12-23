# Ligne de commande

`scribe --help` liste les commandes ; l’ancienne commande `arcula` reste un alias du même programme. L'option globale `--db` (ou `ARCULA_DB`)
choisit le fichier de base.

## Installation et comptes

```sh
scribe init                              # crée la base et son schéma
scribe account create alice [--email …]  # premier compte = propriétaire
scribe key create alice --label assistant
```

## MCP en STDIO

```sh
scribe mcp --account alice
```

## MCP en HTTP

Le serveur expose `/mcp` (POST, JSON-RPC) et `/mcp` en GET décrit les outils :

```sh
scribe serve --bind 127.0.0.1:8791
curl -sS http://127.0.0.1:8791/mcp -H "Authorization: Bearer $ARCULA_KEY" \
  -H 'content-type: application/json' \
  -d '{"jsonrpc":"2.0","id":1,"method":"tools/list"}'
```

## Lire et écrire

```sh
scribe spaces
scribe recall "mot"
scribe todo dev
scribe read <id> [--space dev]
scribe remember --space inbox "texte" [--title "Titre"]
scribe stats [--space dev] [--json]
```

## Entretien

```sh
scribe verify          # vérifie la chaîne de hachage du journal
scribe import <dossier-export> --account alice
scribe janitor_status  # avec une clé d'administration
scribe janitor_run
scribe janitor_review
```

## Service et secours

```sh
scribe service print --bind 127.0.0.1:8791   # unité systemd/launchd
scribe tpm status [--json]
scribe tpm enroll | disable | reenroll
scribe unlock --bind 127.0.0.1:8791          # ouvre une base chiffrée à la main
scribe login <url> [--key …]
scribe whoami
```
