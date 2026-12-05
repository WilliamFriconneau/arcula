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

Tailscale affiche alors une adresse HTTPS propre à ton tailnet, avec son certificat.

## Funnel, et pourquoi il est déconseillé par défaut

`tailscale funnel` rend le service visible depuis Internet. Ce n'est pas le
même mode : n'importe qui connaissant l'adresse peut atteindre la page de
connexion. Pour un serveur de mémoire, garde `serve` (réseau privé) et
n'active `funnel` que si tu sais pourquoi.
