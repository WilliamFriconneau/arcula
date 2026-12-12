# Site public d'Arcula

Site statique : HTML et CSS, aucun script, aucune ressource externe, aucun build.

- `index.html` : accueil (`/`)
- `robustus/index.html` : page Robustus (`/robustus/`)
- `img/` : captures optimisées (WebP)
- `style.css` : style partagé (mobile d'abord, mode sombre automatique)
- `check.py` : vérification (liens et images internes, un seul `h1`, alt et dimensions des images, aucune ressource externe) :
  `python3 site/check.py`

Aperçu local : `python3 -m http.server --directory site 8123`.

## À brancher

- Les liens `href="#"` portent un attribut `data-a-brancher` (`essayer`, `code`,
  `installer`, `tester-robustus`) : leur cible reste à donner.
- Le prix de la FAQ est encore le texte `[prix à fixer]` (`data-a-fixer="prix"`).
- Les captures (`img/*.webp`) sont de vraies captures de l'app (iPhone 13, 390×844,
  x2) sur données fictives uniquement. Aucune capture du calendrier en cartes ni de
  « prévu / faisable » : l'écran n'existe pas encore dans l'app, donc la section
  n'a pas d'image.
- Les chemins sont relatifs : le site se sert à la racine d'un domaine ou sous un
  préfixe, sans changement.
