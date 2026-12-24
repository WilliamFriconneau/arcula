# Se connecter en local seulement

C'est le mode par défaut : le serveur n'accepte que les connexions venant de la
même machine (`127.0.0.1`).

- site : <http://127.0.0.1:8791>
- MCP : `http://127.0.0.1:8791/mcp`

Pour joindre la machine depuis un autre appareil du même réseau, voir
« Ecouter sur le réseau local » dans [install-linux.md](install-linux.md).

Pour un autre usage : [Tailscale](tailscale.md) (tes propres appareils) ou
[un nom de domaine](domaine.md) (assistants en ligne).

En local, le serveur ne publie rien. Un assistant installé sur cette machine mais
dont le modèle tourne chez un fournisseur lui envoie quand même ce qu'il lit :
voir [Brancher un assistant](connect-assistant.md#ce-qui-sort-de-ta-machine).
