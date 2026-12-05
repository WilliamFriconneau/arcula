# Brancher un assistant

## En HTTP (assistant distant ou sur une autre machine)

1. Crée une clé : `arcula key create <compte> --label <assistant>`.
2. Configure l'assistant avec :
   - adresse : `http://<hôte>:8791/mcp`
   - en-tête : `Authorization: Bearer <clé>`

Exemple de configuration MCP :

```json
{
  "mcpServers": {
    "arcula": {
      "type": "http",
      "url": "http://127.0.0.1:8791/mcp",
      "headers": { "Authorization": "Bearer ark_..." }
    }
  }
}
```

## En STDIO (assistant sur la même machine)

```json
{
  "mcpServers": {
    "arcula": {
      "command": "/usr/local/bin/arcula",
      "args": ["mcp", "--account", "alice"]
    }
  }
}
```

Le mode STDIO lit et écrit le même journal que le serveur HTTP : il n'y a pas de
seconde base.

## Outils exposés

`memory_write`, `memory_read`, `memory_search`, `spaces_list`, `memory_retract`.
