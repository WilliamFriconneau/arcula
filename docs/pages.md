# Pages applicatives

Un fichier `<nom>.app.html` (1 Mo au plus) déposé dans un espace avec `file_put` devient une
page de l'accueil des tableaux de bord. `replace: true` publie une nouvelle version ; les
dernières versions sont conservées.

## Isolement

La page s'affiche dans un cadre isolé : origine opaque, aucun cookie, aucun réseau, aucune
ressource externe. Scripts et styles sont écrits dans le fichier.

## Données

`await arcula.call(operation, arguments)`, uniquement sur les bases de l'espace du fichier :

| Opération | Arguments |
| --- | --- |
| `bases` | aucun |
| `rows` | `base`, `filters`, `limit`, `cursor`, `oldest_first` |
| `add` | `base`, `values`, `origin` (facultatif, deux textes, évite les doublons) |
| `update` | `row`, `values` (toutes les valeurs) |
| `retire` | `row` |

Les écritures suivent les règles des assistants : vérification des types, historique,
remplacement et retrait réversibles, aucun effacement.

Exemples : [`examples/apps/entrainement.app.html`](../examples/apps/entrainement.app.html) (progrès,
séance, journal) et [`examples/apps/signes.app.html`](../examples/apps/signes.app.html) (frise, tendances,
saisie en feuille). [`examples/apps/cartes.app.html`](../examples/apps/cartes.app.html) est un gabarit sans
schéma imposé : tableaux et compteurs d'après les cartes d'un manifeste, avec ajout, modification et retrait.
