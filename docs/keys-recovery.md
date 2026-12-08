# Clés, mots de passe et récupération

Un compte Arcula peut s'ouvrir de plusieurs façons. Elles mènent toutes au même
compte et peuvent coexister.

## Mot de passe et codes de récupération

À la première connexion, le compte définit un mot de passe (Argon2id). Il peut,
s'il le souhaite, générer ensuite dix codes de récupération à usage unique dans
**Compte → Codes de récupération** : chacun remplace le mot de passe une seule
fois, depuis « Mot de passe oublié » sur la page de connexion. Les régénérer
invalide les anciens.

Ces codes ne chiffrent rien. Avec le stockage SQLite simple, la base reste un
fichier lisible par qui a accès au disque ; seule la phrase de passe de
SQLCipher, accompagnée de sa clé de récupération, chiffre la mémoire.

## Code à deux facteurs (TOTP)

Facultatif. Activez-le dans **Connexions** : un QR code à scanner avec une
application d'authentification, puis un code à six chiffres pour confirmer.
Une connexion par mot de passe demande alors le code. Les codes de récupération
restent utilisables.

## Clé d'accès (passkey)

Une clé d'accès remplace le mot de passe : empreinte, visage ou code de
l'appareil (WebAuthn). Elle est liée au compte et à l'adresse du serveur ; elle
ne peut pas servir sur une autre instance ni pour un autre compte. Ajoutez-en
une depuis **Compte**, retirez-la au même endroit. La page de connexion
propose « Se connecter avec une clé d'accès ».

Les clés d'accès demandent HTTPS (ou `localhost`). Sur une adresse IP sans
certificat, le navigateur refuse la cérémonie.

## Clés API (agents et MCP)

Une clé API autorise une application (assistant MCP, application de bureau, script) à lire et
écrire la mémoire. Elle est affichée une seule fois à sa création. Une
application qui sait passer par la page de connexion utilise plutôt OAuth
(voir `connect-assistant.md`), sans clé à copier.

- portée **mémoire** : lecture, recherche, écriture, retrait ;
- portée **administration** : en plus, journaux, janitor, état du serveur ;
- date de fin facultative ; renouvellement et révocation depuis
  **Compte → Clés API (agents et MCP)**.

Une clé révoquée cesse immédiatement de fonctionner. Une clé ne peut pas lire
les données d'un autre compte.

## Clé de récupération de la base chiffrée

C'est une autre clé, propre au stockage SQLCipher, indépendante du mot de passe
du site. Elle est affichée et téléchargée lors du passage à SQLCipher, vérifiée
par quatre caractères, et peut être régénérée depuis **Stockage**. Sans elle et
sans la phrase de passe, les données chiffrées sont définitivement perdues.
