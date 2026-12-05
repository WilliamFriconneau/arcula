# Clés, mots de passe et récupération

Un compte Arcula peut s'ouvrir de plusieurs façons. Elles mènent toutes au même
compte et peuvent coexister.

## Mot de passe et codes de récupération

À la première connexion, le compte définit un mot de passe (Argon2id) et reçoit
des codes de récupération à usage unique. Les codes servent si le mot de passe
est perdu ; chacun ne fonctionne qu'une fois. Les régénérer dans **Connexions**
invalide les anciens.

## Code à deux facteurs (TOTP)

Facultatif. Activez-le dans **Connexions** : un QR code à scanner avec une
application d'authentification, puis un code à six chiffres pour confirmer.
Une connexion par mot de passe demande alors le code. Les codes de récupération
restent utilisables.

## Clés d'accès (passkey)

Une clé d'accès remplace le mot de passe : empreinte, visage ou code de
l'appareil (WebAuthn). Elle est liée au compte et à l'adresse du serveur ; elle
ne peut pas servir sur une autre instance ni pour un autre compte. Ajoutez-en
une depuis **Connexions**, retirez-la au même endroit. La page de connexion
propose « Se connecter avec une clé d'accès ».

Les clés d'accès demandent HTTPS (ou `localhost`). Sur une adresse IP sans
certificat, le navigateur refuse la cérémonie.

## Clés d'API (assistants MCP)

Une clé d'API autorise un assistant à lire et écrire la mémoire. Elle est
affichée une seule fois à sa création.

- portée **mémoire** : lecture, recherche, écriture, retrait ;
- portée **administration** : en plus, journaux, janitor, état du serveur ;
- date de fin facultative ; renouvellement et révocation depuis **Connexions**.

Une clé révoquée cesse immédiatement de fonctionner. Une clé ne peut pas lire
les données d'un autre compte.

## Clé de récupération de la base chiffrée

C'est une autre clé, propre au stockage SQLCipher, indépendante du mot de passe
du site. Elle est affichée et téléchargée lors du passage à SQLCipher, vérifiée
par quatre caractères, et peut être régénérée depuis **Stockage**. Sans elle et
sans la phrase de passe, les données chiffrées sont définitivement perdues.
