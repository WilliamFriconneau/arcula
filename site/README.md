# Site public de Scribe

Site statique : HTML et CSS, aucun script, aucune ressource externe, aucun build.

- `index.html` : accueil (`/`)
- `robustus/index.html` : page Robustus (`/robustus/`)
- `mentions-legales/index.html` : mentions légales, champs `[à compléter]`, aucune donnée personnelle
- `404.html` : page « introuvable » (liens et feuille de style en chemins depuis la racine : `/style.css`, `/robustus/`…, car l'hébergeur la sert à n'importe quelle profondeur ; elle suppose donc le site servi à la racine d'un domaine)
- `img/` : captures optimisées (WebP)
- `favicon.svg` et `apple-touch-icon.png` : icône provisoire (lettre A dans la palette de l'app)
- `style.css` : style partagé (mobile d'abord, mode sombre automatique, captures en colonne sur mobile (aucun défilement horizontal), côte à côte dès 52 rem ; sur mobile, l'accueil n'en montre qu'une en en-tête)
- `check.py` : vérification (liens et images internes, un seul `h1`, titre descriptif, balises `og:`, icône, alt courts, dimensions des images et fichiers `srcset` présents, `role="list"`, aucune ressource externe) :
  `python3 site/check.py`

Aperçu local : `python3 -m http.server --directory site 8123`.

## À brancher et à compléter

- « Installer Scribe » mène à la section « Démarrage rapide (local) » du README du dépôt public ; « Voir le code » mène à la racine du dépôt. Si l'une des deux cibles change, modifier les liens des trois pages.
- Champs `data-a-fixer` : `prix` (FAQ) ; `editeur`, `directeur`, `contact`, `hebergeur`, `journaux` (mentions légales).
- Les captures (`img/*.webp`) sont de vraies captures de l'app (iPhone 13, 390×844, x2) sur
  données fictives uniquement. Aucune capture du calendrier en cartes ni de « prévu / faisable » :
  ces écrans n'existent pas encore, les sections sont marquées « en chantier ».
- Non fait : `og:image` et `og:url` (il faut l'adresse publique du site).
- Les chemins des trois pages sont relatifs ; seule `404.html` suppose la racine d'un domaine (voir plus haut).
- Navigation : les liens entre pages visent `../robustus/` (dossier avec `index.html`), jamais `index.html` en toutes lettres. Aucune redirection n'est nécessaire.
- Images : une variante en 504 et 608 px de large pour `srcset`, le fichier de 780 px sert aussi au lien d'agrandissement. Fournies à part tant que les binaires ne sont pas poussés ; ensuite seulement les pages portent les `srcset`.
- Non fait, à la charge de l'auteur : champs des mentions légales, prix, disponibilité de Robustus, captures de l'app à refaire (données fictives, libellés), exemples de « modifier en parlant ».
