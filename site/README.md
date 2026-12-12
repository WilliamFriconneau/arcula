# Site public d'Arcula

Site statique : HTML et CSS, aucun script, aucune ressource externe, aucun build.

- `index.html` : accueil (`/`)
- `robustus/index.html` : page Robustus (`/robustus/`)
- `mentions-legales/index.html` : mentions légales, champs `[à compléter]`, aucune donnée personnelle
- `img/` : captures optimisées (WebP)
- `favicon.svg` : icône provisoire (lettre A dans la palette de l'app)
- `style.css` : style partagé (mobile d'abord, mode sombre automatique, captures en défilement aimanté sur mobile)
- `check.py` : vérification (liens et images internes, un seul `h1`, titre descriptif, balises `og:`, icône, alt courts et dimensions des images, `role="list"`, aucune ressource externe) :
  `python3 site/check.py`

Aperçu local : `python3 -m http.server --directory site 8123`.

## À brancher et à compléter

- Les liens `href="#"` portent un attribut `data-a-brancher` (`installer`, `code`) : leur cible reste à donner.
- Champs `data-a-fixer` : `prix` (FAQ) ; `editeur`, `directeur`, `contact`, `hebergeur`, `journaux` (mentions légales).
- Les captures (`img/*.webp`) sont de vraies captures de l'app (iPhone 13, 390×844, x2) sur
  données fictives uniquement. Aucune capture du calendrier en cartes ni de « prévu / faisable » :
  ces écrans n'existent pas encore, les sections sont marquées « en chantier ».
- Non fait : `og:image` et `og:url` (il faut l'adresse publique du site), `apple-touch-icon.png`
  (fichier binaire à committer, puis ajouter `<link rel="apple-touch-icon" href="apple-touch-icon.png">`
  dans le `<head>` des trois pages et dans `check.py` si l'on veut le contrôler).
- Les chemins sont relatifs : le site se sert à la racine d'un domaine ou sous un préfixe, sans changement.
