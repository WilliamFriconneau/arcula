# Brancher un assistant

## Par la page de connexion (recommandé)

1. Dans l'application, ajoutez un serveur MCP par son adresse : `https://<hôte>/mcp`.
2. L'application ouvre la page de connexion de Scribe : identifiant, mot de passe,
   puis le code à deux facteurs si vous l'avez activé.
3. Choisissez les droits accordés (lire, écrire, déposer), puis **Autoriser**.
4. L'assistant apparaît « Connecté » dans **Connexions**, où **Gérer** permet de
   retirer son accès.

Le serveur expose les métadonnées OAuth standard
(`/.well-known/oauth-protected-resource`, `/.well-known/oauth-authorization-server`)
et accepte l'inscription dynamique du client (`/register`). Le flux est
OAuth 2.1 avec PKCE (S256) et jeton de rafraîchissement ; les jetons sont liés au
compte et aux droits choisis.

## Avec une clé API (application sans page de connexion)

1. Créez une clé : `scribe key create <compte> --label <assistant>`.
2. Configurez l'assistant avec :
   - adresse : `https://<hôte>/mcp`
   - en-tête : `Authorization: Bearer <clé>`

Exemple de configuration MCP :

```json
{
  "mcpServers": {
    "arcula": {
      "type": "http",
      "url": "https://scribe.example.com/mcp",
      "headers": { "Authorization": "Bearer ark_..." }
    }
  }
}
```

## En STDIO (assistant sur la même machine)

STDIO convient quand tu lances Scribe sous ton propre utilisateur (macOS, Windows,
ou à la main). **Avec le service Linux**, la mémoire appartient à l'utilisateur
`arcula` : branche plutôt l'assistant en HTTP sur `http://127.0.0.1:8791/mcp`,
par exemple `claude mcp add --transport http scribe http://127.0.0.1:8791/mcp`.

```json
{
  "mcpServers": {
    "arcula": {
      "command": "/usr/local/bin/scribe",
      "args": ["mcp", "--account", "alice"]
    }
  }
}
```

Le mode STDIO lit et écrit le même journal que le serveur HTTP : il n'y a pas de
seconde base.

## Ce qui sort de ta machine

Scribe garde la mémoire sur ta machine. Mais un assistant qui tourne chez un
fournisseur (Claude, ChatGPT, Gemini, Mistral, et aussi les outils en ligne de
commande qui les appellent) lui envoie ce qu'il lit dans ta mémoire.

## Outils exposés

Les principaux : `start` (au début d'une conversation), `recall` et `list` (chercher, parcourir),
`read` (lire une note entière), `remember` (écrire), `supersede` (corriger), `retire` (retirer),
`spaces`, `tags`, `todo`, `base_rows` et `base_add` (tables), `file_list` et `file_get` (fichiers).
`tools/list` donne la liste complète, avec leurs paramètres.

`memory_write`, `memory_read`, `memory_search`, `memory_retract` et `spaces_list` sont d'anciens
noms : ils répondent toujours, mais ne sont plus proposés.

Pour économiser les tokens, les réponses sont courtes :

- les champs vides ne sont pas envoyés ;
- `recall` rend les 10 meilleures notes, `list` les 30 plus récentes (`limit` va jusqu'à 200, puis
  `cursor` donne la suite, et `total` le nombre de notes trouvées par `recall`) ;
- une note longue arrive en extrait, avec `truncated: true` : `read` la donne entière, `full: true`
  les donne toutes entières ;
- une écriture renvoie le début du texte, une ligne créée seulement son identifiant ;
- `base_list` écrit les colonnes `nom:type` (`*` : obligatoire) ; `full: true` les détaille.
