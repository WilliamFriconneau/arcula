# Installer sur macOS ou Windows

Des programmes prêts à l'emploi sont publiés : ni Git ni Rust à installer.
Sur la [page des versions](https://github.com/WilliamFriconneau/scribe/releases/latest),
prends l'archive de ton système :

| Système | Archive |
|---|---|
| Mac à puce Apple | `scribe-<version>-aarch64-macos.tar.gz` |
| Windows 64 bits | `scribe-<version>-x86_64-windows.zip` |

Le fichier `.sha256` de même nom permet de vérifier le téléchargement. La commande
principale est `scribe` ; `arcula`, aussi dans l'archive, est le même programme
(ancien nom). Les Mac à processeur Intel et Windows sur ARM n'ont pas de
programme prêt à l'emploi pour le moment.

> Ces deux parcours n'ont pas été rejoués de bout en bout sur une machine neuve :
> seul le parcours Linux l'a été. Si une étape ne passe pas, signale-la.

## macOS

### 1. Installer

Dans le Terminal, depuis le dossier des téléchargements :

```sh
tar -xzf scribe-<version>-aarch64-macos.tar.gz
mkdir -p ~/Applications/Scribe
cp scribe-<version>-aarch64-macos/scribe ~/Applications/Scribe/
cd ~/Applications/Scribe
xattr -d com.apple.quarantine ./scribe   # si macOS refuse d'ouvrir le programme
./scribe init
./scribe serve
```

Ouvre <http://127.0.0.1:8791> et crée le premier compte. Tant que la fenêtre du
Terminal reste ouverte, Scribe répond. `Ctrl-C` l'arrête.

### 2. Le faire démarrer avec le Mac

Arrête d'abord le programme (`Ctrl-C`), puis :

```sh
mkdir -p ~/Library/LaunchAgents
~/Applications/Scribe/scribe service print > ~/Library/LaunchAgents/dev.arcula.server.plist
launchctl bootstrap gui/$(id -u) ~/Library/LaunchAgents/dev.arcula.server.plist
curl http://127.0.0.1:8791/healthz
```

Scribe démarre alors à l'ouverture de ta session. Après un redémarrage, ouvre
donc une session pour que la mémoire réponde.

### 3. Empêcher la veille

Dans Réglages Système, section Batterie ou Énergie, empêche la mise en veille
automatique sur secteur. Un Mac endormi ne répond plus.

### Mettre à jour

```sh
launchctl bootout gui/$(id -u)/dev.arcula.server
cp <dossier de la nouvelle archive>/scribe ~/Applications/Scribe/
launchctl bootstrap gui/$(id -u) ~/Library/LaunchAgents/dev.arcula.server.plist
```

### Sauvegarder, désinstaller

La mémoire est dans `~/Library/Application Support/Arcula`. Pour la sauvegarder,
arrête le service (`bootout`), copie tout ce dossier, puis relance-le. Pour
restaurer, remets le dossier à sa place, service arrêté.

Désinstaller : `bootout`, puis supprime
`~/Library/LaunchAgents/dev.arcula.server.plist` et `~/Applications/Scribe`.
Le dossier de la mémoire ne part que si tu le supprimes toi-même.

## Windows (PowerShell)

### 1. Installer

Décompresse le zip, place `scribe.exe` dans un dossier fixe, par exemple
`%LOCALAPPDATA%\Scribe`, ouvre PowerShell dans ce dossier, puis :

```powershell
.\scribe.exe init
.\scribe.exe serve
```

Si Windows affiche un avertissement, choisis « Informations complémentaires »
puis « Exécuter quand même ». Ouvre <http://127.0.0.1:8791> et crée le premier
compte. Fermer la fenêtre arrête Scribe.

### 2. Le faire démarrer avec Windows

Arrête d'abord le programme (`Ctrl-C`). Dans PowerShell, depuis le même dossier,
affiche les commandes à coller :

```powershell
.\scribe.exe service print
```

Elles créent une tâche « Scribe » lancée à l'ouverture de ta session.

### 3. Empêcher la veille

Paramètres, Système, Alimentation : règle la mise en veille sur « Jamais » quand
le PC est branché.

### Mettre à jour, sauvegarder, désinstaller

La mémoire est dans `%PROGRAMDATA%\Arcula`. Avant toute manipulation, arrête
la tâche : `Stop-ScheduledTask -TaskName Scribe`.

- Mettre à jour : remplace `scribe.exe`, puis `Start-ScheduledTask -TaskName Scribe`.
- Sauvegarder : copie tout le dossier de la mémoire.
- Désinstaller : `Unregister-ScheduledTask -TaskName Scribe`, puis supprime le
  dossier du programme. La mémoire ne part que si tu supprimes son dossier.

## Ensuite

[En local](local.md) · [Tailscale](tailscale.md) · [Nom de domaine](domaine.md) ·
[Brancher un assistant](connect-assistant.md)
