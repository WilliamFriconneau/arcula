# Extension de navigateur : réunions

Dit qu’une réunion **Google Meet, Microsoft Teams ou Zoom** (dans le navigateur) commence, continue ou finit,
avec son titre. Safari d’abord, puis Chrome ; Firefox plus tard.

**État : la détection seule.** Rien n’est encore envoyé à l’app du Mac : les messages restent en mémoire dans
l’extension, et sa console en note le début et la fin, sans le titre.

## Ce qui est lu, et rien d’autre

- la présence du bouton pour quitter l’appel ;
- le titre de la réunion (jamais un code de réunion, un lien ou une adresse ; le titre par défaut de Zoom,
  qui nomme l’hôte, est ignoré).

Jamais les participants, la discussion ni les sous-titres. Rien n’est cliqué ni modifié dans la page.
L’extension ne demande aucune autorisation (`permissions`) : elle n’agit que sur les sites listés dans
`manifest.json`. Ces sites restent entièrement lisibles par une extension qui y agit : la limite ci-dessus
tient au code, court et public, et à l’essai.

Message préparé pour l’app : `version, browser, service, event` (`start`, `still`, `end`), `title, call`
(numéro d’appel au hasard).

## Essai

```sh
cd scripts/e2e && npm ci && npx playwright install chromium webkit && node reunions.mjs
```

Les pages sont **fictives** : les indices n’ont pas été essayés sur les vraies pages de Meet, Teams et Zoom.
WebKit (le moteur de Safari) rejoue les scripts de page, pas l’extension installée dans Safari.
