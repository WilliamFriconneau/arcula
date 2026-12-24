# Se connecter avec Tailscale

Tailscale crée un réseau privé entre tes appareils. Aucun port n'est ouvert
sur Internet : seuls tes appareils voient la machine.

## Étapes

1. Installe [Tailscale](https://tailscale.com/download) sur l'ordinateur qui
   héberge Scribe et sur ton téléphone ou ton autre ordinateur, avec le même
   compte.
2. Crée ton compte Scribe en local (<http://127.0.0.1:8791>).
3. Dans la console d'administration Tailscale, active MagicDNS et les
   certificats HTTPS.
4. Sur l'ordinateur de Scribe, publie-le dans ton réseau privé :

```sh
sudo tailscale serve --bg 8791
tailscale serve status
```

Tailscale affiche une adresse HTTPS qui se termine par `ts.net`. C'est elle qu'on
ouvre depuis les autres appareils. Le réglage est gardé après un redémarrage.
Scribe n'écoute que sur sa propre machine : `http://nom-de-la-machine:8791` ne
répond pas depuis un autre appareil, c'est normal.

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
d'environnement avant `scribe serve`.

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
