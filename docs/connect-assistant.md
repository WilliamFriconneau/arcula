# Brancher un assistant

## Par la page de connexion (recommandé)

1. Dans l'application, ajoutez un serveur MCP par son adresse : `https://<hôte>/mcp`.
2. L'application ouvre la page de connexion d'Arcula : identifiant, mot de passe,
   puis le code à deux facteurs si vous l'avez activé.
3. Choisissez les droits accordés (lire, écrire, déposer), puis **Autoriser**.
4. L'application apparaît dans **Compte → Applications connectées**, où vous
   pouvez retirer son accès.

Le serveur expose les métadonnées OAuth standard
(`/.well-known/oauth-protected-resource`, `/.well-known/oauth-authorization-server`)
et accepte l'inscription dynamique du client (`/register`). Le flux est
OAuth 2.1 avec PKCE (S256) et jeton de rafraîchissement ; les jetons sont liés au
compte et aux droits choisis.

## Avec une clé API (application sans page de connexion)

1. Créez une clé : `arcula key create <compte> --label <assistant>`.
2. Configurez l'assistant avec :
   - adresse : `https://<hôte>/mcp`
   - en-tête : `Authorization: Bearer <clé>`

Exemple de configuration MCP :

```json
{
  "mcpServers": {
    "arcula": {
      "type": "http",
      "url": "https://arcula.example.com/mcp",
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
