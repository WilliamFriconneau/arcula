# Se connecter avec Tailscale

Tailscale crée un réseau privé entre tes appareils. Aucun port n'est ouvert
sur Internet : seuls tes appareils voient la machine.

## Étapes

1. Installe Tailscale sur le serveur et sur ton téléphone ou ton ordinateur.
2. Connecte les deux appareils au même compte Tailscale.
3. Donne un nom à la machine, par exemple `memoire`.
4. Depuis un autre appareil, ouvre `http://memoire:8791`.

## Tailscale Serve

`tailscale serve` publie le serveur en HTTPS à l'intérieur du réseau Tailscale,
avec un certificat géré par Tailscale :

```sh
sudo tailscale serve --bg 8791
tailscale serve status
```

Tailscale affiche alors une adresse HTTPS propre à ton tailnet, avec son certificat,
qui se termine par `ts.net` (active d'abord les certificats
HTTPS dans la console d'administration Tailscale).

## Dire son adresse à Scribe

Sous Linux, avec le service du script d'installation :

```sh
sudo systemctl edit arcula.service
# ajouter :
# [Service]
# Environment=ARCULA_PUBLIC_URL=<adresse affichée>
# Environment=ARCULA_PUBLIC=true
sudo systemctl restart arcula
```

Sous macOS ou Windows, ou en lançant à la main, définis ces deux variables
d'environnement avant `arcula serve`.

## Adresse à coller dans le client MCP

```
<adresse affichée>/mcp
```

Seuls tes appareils Tailscale joignent cette adresse : Claude Code, Codex,
VS Code et les autres outils installés sur ces appareils fonctionnent. Les
assistants en ligne (Claude, ChatGPT, Gemini, Mistral), qui appellent depuis
leurs propres serveurs, ne peuvent pas l'atteindre : pour eux, il faut une
adresse publique, voir [Avec un nom de domaine](domaine.md).

## Funnel, et pourquoi il est déconseillé par défaut

`tailscale funnel` rend le service visible depuis Internet. Ce n'est pas le
même mode : n'importe qui connaissant l'adresse peut atteindre la page de
connexion. Pour un serveur de mémoire, garde `serve` (réseau privé) et
n'active `funnel` que si tu sais pourquoi.
