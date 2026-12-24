# Avec un nom de domaine (sans compte Loculus)

Pour les assistants en ligne, qui doivent joindre ton serveur depuis Internet,
en HTTPS. Les exemples utilisent `scribe.example.com` : remplace-le par le tien.

**À savoir avant** : ta page de connexion devient visible sur Internet, et ce
qu'un assistant en ligne lit dans ta mémoire est envoyé à son fournisseur.

## Avant de commencer

- **Crée ton compte en local** (<http://127.0.0.1:8791>) : la création du premier
  compte est refusée à travers l'adresse publique.
- **Choisis un mot de passe**, toujours en local : ouvre
  <http://127.0.0.1:8791/login/key>, colle ta clé d'accès, puis Scribe te demande
  le mot de passe. La page de connexion de l'assistant en ligne en a besoin.
- **Un nom de domaine** acheté chez un registrar.
- **Une adresse IP publique à toi.** Compare l'adresse « WAN » affichée par ta box
  avec celle que montre un site « quelle est mon adresse IP ». Si elles
  diffèrent, ou si la box affiche une adresse entre `100.64` et `100.127`, ton
  opérateur partage l'adresse : la redirection de ports ne marchera pas.
  Demande-lui une adresse IPv4 non partagée, ou prends [Tailscale](tailscale.md).
- **Une adresse qui ne change pas**, ou un service de DNS dynamique qui suit ses
  changements.
- **Un ordinateur sans mise en veille**, avec toujours la même adresse sur ton
  réseau (bail fixe ou « réservation DHCP » dans la box).

## Étapes

1. Chez ton registrar, crée un enregistrement DNS `A` (ou `AAAA` en IPv6)
   `scribe.example.com` vers ton adresse publique.
2. Dans ta box, redirige les ports TCP 80 et 443 vers cet ordinateur.
3. Installe un reverse proxy (un relais qui gère le HTTPS), par exemple Caddy :
   sous Debian ou Ubuntu, `sudo apt install caddy`. Remplace le contenu de
   `/etc/caddy/Caddyfile` par :

   ```
   scribe.example.com {
       reverse_proxy 127.0.0.1:8791
   }
   ```

   puis `sudo systemctl reload caddy`.

4. Donne cette adresse à Scribe. Sous Linux, avec le service du script
   d'installation :

   ```sh
   sudo systemctl edit arcula.service
   # ajouter :
   # [Service]
   # Environment=ARCULA_PUBLIC_URL=https://scribe.example.com
   # Environment=ARCULA_PUBLIC=true
   sudo systemctl restart arcula
   ```

   Sous macOS ou Windows, voir [plus bas](#macos-et-windows).

5. Vérifie depuis un autre réseau (un téléphone sans le Wi-Fi) :
   `https://scribe.example.com/healthz` doit répondre `"status":"ok"`.
6. L'adresse à coller dans l'assistant :

   ```
   https://scribe.example.com/mcp
   ```

## macOS et Windows

Les deux mêmes variables, gardées d'un démarrage à l'autre.

macOS, avec le démarrage automatique du [guide](install-desktop.md) :

```sh
P=~/Library/LaunchAgents/dev.arcula.server.plist
plutil -insert EnvironmentVariables.ARCULA_PUBLIC_URL -string https://scribe.example.com "$P"
plutil -insert EnvironmentVariables.ARCULA_PUBLIC -string true "$P"
launchctl bootout gui/$(id -u)/dev.arcula.server
launchctl bootstrap gui/$(id -u) "$P"
```

Windows (PowerShell), puis ferme et rouvre ta session :

```powershell
setx ARCULA_PUBLIC_URL https://scribe.example.com
setx ARCULA_PUBLIC true
```

`ARCULA_PUBLIC_URL` accepte plusieurs adresses séparées par des virgules : la
première sert par défaut, les autres sont reconnues d'après l'adresse demandée.
