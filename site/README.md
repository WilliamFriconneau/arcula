# Site public d'Arcula

Site statique : HTML et CSS, aucun script, aucune ressource externe, aucun build.

- `index.html` : accueil (`/`)
- `robustus/index.html` : page Robustus (`/robustus/`)
- `style.css` : style partagé (mobile d'abord, mode sombre automatique)
- `check.py` : vérification (liens internes, un seul `h1`, aucune ressource externe) :
  `python3 site/check.py`

Aperçu local : `python3 -m http.server --directory site 8123`.

## À brancher

- Les liens `href="#"` portent un attribut `data-a-brancher` (`essayer`, `code`,
  `installer`, `tester-robustus`) : leur cible reste à donner.
- Le prix de la FAQ est encore le texte `[prix à fixer]` (`data-a-fixer="prix"`).
- Les emplacements de capture (`.capture .frame`) sont vides : remplacer par une
  vraie image quand elle existe.
- Les chemins sont relatifs : le site se sert à la racine d'un domaine ou sous un
  préfixe, sans changement.
