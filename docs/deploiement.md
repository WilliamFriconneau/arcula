# Mettre en service une version

Cette procédure met en service un binaire Arcula sur le serveur, avec une
sauvegarde vérifiée et un retour arrière automatique. Elle a servi pour la
première fois le 20/12/2026 pour passer de 0.1.51 à 0.1.52.

## Ce que la mise en service doit garantir

- **Aucune donnée perdue** : la base est copiée et la copie est vérifiée avant
  le redémarrage, et le nombre d'événements est comparé avant et après.
- **Retour arrière réel** : le binaire précédent et la copie de la base sont
  gardés sous `/var/lib/arcula-release-backups/<version>-<horodatage>/`, et le
  script restaure les deux si le service ne répond pas.
- **Recette avant la bascule** : le nouveau binaire sert d'abord une base
  jetable, sur un port séparé, et passe la recette avant de toucher à la
  production.
- **Retour arrière par Git** : la version en service correspond à un commit de
  `main`, donc se défaire du code se fait par un `git revert`.

## Préalables

1. `main` contient la version voulue (`Cargo.toml`) et sa CI est verte.
2. Un worktree propre sur le commit de `main` :

   ```sh
   # dans le dossier de travail du serveur, hors du dépôt
   cd <dossier-de-travail>/arcula
   git fetch origin
   git worktree add ../wt-release-<version> -b release/<version> <sha-de-main>
   cd ../wt-release-<version>
   cargo build --release --locked
   cargo test --release --locked
   ./target/release/arcula --version   # doit afficher la version voulue
   ```

## Étapes du script de mise en service

Le script est gardé hors du dépôt, à côté du worktree, sous le nom
`arcula-release-<version>-deploy.sh`. Il fait, dans l'ordre, et s'arrête à la
première erreur :

1. **Contrôles de départ** : le binaire construit et le binaire en service ont
   les versions attendues, le service tourne, `/healthz` répond 200 en local
   (`http://127.0.0.1:8791`) et en public (`https://arcula.loculus.dev`).
2. **Sauvegarde restic** : `systemctl start sauvegarde-arcula.service`, puis
   vérification que `~/.local/state/sauvegardes/arcula.ok` a moins de vingt
   minutes. Une sauvegarde absente ou ancienne arrête la mise en service.
3. **Binaire précédent et copie SQLite** : `install` du binaire courant dans le
   dossier de sauvegarde, puis copie de chaque base par l'API de sauvegarde
   SQLite (`PRAGMA integrity_check` et nombre d'événements identiques). Les
   copies appartiennent à `arcula:arcula`.
4. **Recette du nouveau binaire sur une base jetable** : `serve --bind
   127.0.0.1:8899 --db /tmp/arcula-smoke-<version>/arcula.db`, puis la recette
   (`arcula-release-018-smoke.py`, paramétrée par la version) crée un compte,
   une clé, un espace et une base, écrit deux événements, rejoue les mêmes
   identifiants et compte un refus. La production n'est pas touchée.
5. **Mise en service** : `install` du nouveau binaire à côté du binaire courant,
   `mv` atomique, `systemctl restart arcula`, `/healthz` en local puis en
   public, version et service vérifiés. Un `trap` arme le retour arrière.
6. **Contrôle des données et des pages** : nombre d'événements identique avant
   et après, pages `/app`, `/app?lang=fr` et `/app?lang=en` en 200.
7. **Stabilité** : cinq contrôles de `/healthz` espacés de deux secondes.

## Retour arrière

Le script le fait seul si une étape de la mise en service échoue : il arrête le
service, remet le binaire précédent, restaure les bases depuis la copie
vérifiée, redémarre et vérifie `/healthz` en local et en public ainsi que la
version. Si ce retour arrière ne vérifie pas ses propres contrôles, le script
sort en code 2 et il faut intervenir à la main.

À la main, dans l'ordre :

```sh
sudo systemctl stop arcula
sudo install -m 755 /var/lib/arcula-release-backups/<version>-<horodatage>/arcula /usr/local/bin/arcula
sudo python3 - <<'PY'
# restaure chaque arcula.db depuis le dossier db/ de la sauvegarde
PY
sudo chown -R arcula:arcula /var/lib/arcula
sudo systemctl start arcula
curl -sS -o /dev/null -w '%{http_code}\n' http://127.0.0.1:8791/healthz
```

## Après la mise en service

- Taguer : `git tag v<version> <sha>` puis `git push origin v<version>`. Le workflow
  `Release` crée la release GitHub et y joint les programmes prêts à l'emploi
  (Linux, macOS, Windows) avec leurs sommes de contrôle ; vérifier qu'ils y sont,
  puis compléter les notes avec `gh release edit`.
  Une version en service doit toujours avoir son tag, sinon la prochaine
  personne ne sait plus quel code tourne.
- Noter la version, l'horodatage et le dossier de sauvegarde dans la todo du
  projet.
- Le service ne doit être mis en service qu'en dehors des heures d'usage
  intense quand c'est possible : un redémarrage coupe les requêtes en cours.
