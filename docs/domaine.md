# Avec un nom de domaine (sans compte Loculus)

Pour les assistants en ligne, qui doivent joindre ton serveur depuis Internet,
en HTTPS. Les exemples utilisent `scribe.example.com` : remplace-le par le tien.

1. Crée chez ton registrar un enregistrement DNS (A, ou AAAA en IPv6)
   `scribe.example.com` qui pointe vers l'adresse publique de ton serveur.
   Redirige les ports 80 et 443 de ta box ou de ton pare-feu vers cet ordinateur.
2. Installe un reverse proxy qui obtient lui-même le certificat HTTPS, par
   exemple Caddy. Son `Caddyfile` :

   ```
   scribe.example.com {
       reverse_proxy 127.0.0.1:8791
   }
   ```

3. Donne cette adresse à Scribe. Sous Linux, avec le service du script
   d'installation :

   ```sh
   sudo systemctl edit arcula.service
   # ajouter :
   # [Service]
   # Environment=ARCULA_PUBLIC_URL=https://scribe.example.com
   # Environment=ARCULA_PUBLIC=true
   sudo systemctl restart arcula
   ```

   Sous macOS ou Windows, ou en lançant à la main, définis ces deux variables
   d'environnement avant `arcula serve`.

4. L'adresse à coller dans le client MCP (l'assistant) :

   ```
   https://scribe.example.com/mcp
   ```

`ARCULA_PUBLIC_URL` accepte plusieurs adresses séparées par des virgules : la
première sert par défaut, les autres sont reconnues d'après l'adresse
demandée.
