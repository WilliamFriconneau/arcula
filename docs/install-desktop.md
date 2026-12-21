# Installer sur macOS ou Windows

Des programmes prêts à l'emploi sont publiés : ni Git ni Rust à installer.
Sur la page des versions (Releases) du dépôt, prends l'archive de ton système :

| Système | Archive |
|---|---|
| Mac à puce Apple | `scribe-<version>-aarch64-macos.tar.gz` |
| Windows 64 bits | `scribe-<version>-x86_64-windows.zip` |

Le fichier `.sha256` de même nom permet de vérifier le téléchargement. Les
Mac à processeur Intel et Windows sur ARM n'ont pas de programme prêt à
l'emploi pour le moment.

## macOS

```sh
tar -xzf scribe-<version>-aarch64-macos.tar.gz
cd scribe-<version>-aarch64-macos
xattr -d com.apple.quarantine ./arcula   # si macOS refuse d'ouvrir le programme
./arcula init
./arcula serve
```

## Windows (PowerShell)

Décompresse le zip, ouvre PowerShell dans le dossier obtenu, puis :

```powershell
.\arcula.exe init
.\arcula.exe serve
```

Si Windows affiche un avertissement, choisis « Informations complémentaires »
puis « Exécuter quand même ».

## Ensuite

Ouvre <http://127.0.0.1:8791> : l'onboarding crée le premier compte. Pour
démarrer le serveur avec l'ordinateur, `arcula service print` affiche la
définition de service adaptée au système. Pour une adresse utilisable par les
assistants, voir [Avec un nom de domaine](domaine.md) ou
[Avec Tailscale](tailscale.md).
