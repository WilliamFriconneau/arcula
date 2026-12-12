# Framework de tableaux Arcula — fichiers externes vendoriés

Vega-Lite est le framework de graphiques des tableaux de bord Arcula (choix du
12/12, voir `arcula-tableaux-html-conception.md`). Les fichiers sont **vendoriés**
dans ce dossier et servis par le serveur Arcula (route locale, aucun CDN), puis
injectés dans la page de tableau de bord. Aucun chargement réseau à l'exécution :
les données des graphiques arrivent par le pont local, jamais par `fetch`.

## Versions figées (12/12)

| Paquet | Version | Fichier | Poids (o) | Poids gzip (o) | sha256 |
|---|---|---|---|---|---|
| vega | 6.4.2 | `vega.min.js` | 520 846 | 179 836 | `6852e423775065a4c1c71d11345e455eaeda4a7b7b9f59d1764e5984504ed5f3` |
| vega-lite | 6.5.0 | `vega-lite.min.js` | 257 954 | 81 928 | `83e215e84e308ee8688fa6503ba0f1cf8a3c05c0d61df2841a0b92bf86809e00` |
| vega-embed | 7.5.0 | `vega-embed.min.js` | 67 111 | 22 760 | `e538a3555ac7481a8ece148524edc28928392021defe73a27933295066e1fe2b` |
| **Total** | | | **845 911** | **284 524** | |

Empreintes vérifiées après téléchargement depuis le registre npm (paquets
`vega@6.4.2`, `vega-lite@6.5.0`, `vega-embed@7.5.0`), fichiers de build minifiés
officiels.

## Licences

Les trois paquets sont publiés par l'Université de Washington (Interactive Data
Lab) sous **BSD-3-Clause** :

- `vega-LICENSE.txt` (vega 6.4.2)
- `vega-lite-LICENSE.txt` (vega-lite 6.5.0)
- `vega-embed-LICENSE.txt` (vega-embed 7.5.0)

Copies intégrales conservées ci-contre.

## Note sur le chargement réseau

`vega.min.js` contient un chargeur de données externes (`fetch`) utilisé par
Vega quand une spec demande une URL de données. Les specs Arcula n'utilisent que
des données **inline** (JSON passé par le pont), donc aucun `fetch` n'est émis à
l'exécution ; la CSP de la page coupe de toute façon `connect-src`.

## Mise à jour

- Télécharger les nouveaux fichiers minifiés depuis npm, recopier les licences.
- Retirer les anciens fichiers et licences du dossier.
- Noter ici les nouvelles versions, poids, poids gzip et sha256 (colonne retirée
  ? non : remplacer les lignes).
- Mettre à jour les constantes de `vendor.rs` (noms de fichiers exposés).
