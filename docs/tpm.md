# Déverrouillage automatique par TPM (Linux)

Avec le stockage chiffré SQLCipher, la base s'ouvre avec une phrase de passe.
Sur Linux, Arcula peut sceller cette phrase dans la puce TPM 2.0 pour que le
service se déverrouille seul au démarrage.

La phrase de passe reste la clé de secours : le TPM n'en est qu'une seconde
enveloppe. Un TPM effacé, une carte mère changée ou un disque déplacé se
déverrouille à la main, sans perte.

## Ce qu'il faut

- Linux avec systemd 250 ou plus récent (`systemd-creds`, `systemd-analyze`).
- Une puce TPM 2.0 active : `systemd-analyze has-tpm2`.
- La base au format SQLCipher.

Sans TPM, l'option est grisée dans **Mon compte > Stockage** avec la raison, et
les commandes refusent l'enrôlement.

Arcula ne touche ni au démarrage, ni au chargeur d'amorçage, ni à LUKS, ni aux
PCR. Il écrit seulement un fichier credential et un drop-in d'unité.

## Commandes

```sh
# État : TPM présent, enrôlement, dernière erreur de descellement.
arcula tpm status
arcula tpm status --json

# Sceller la phrase de passe (saisie sur le terminal, jamais en argument).
sudo arcula tpm enroll

# Révoquer : la base reste chiffrée par la phrase de passe.
sudo arcula tpm disable

# Après un changement de carte mère : révoquer puis sceller de nouveau.
sudo arcula tpm reenroll

# Secours : ouvrir la base avec la phrase de passe et servir.
sudo systemctl stop arcula
sudo arcula unlock
```

`arcula tpm enroll` vérifie d'abord que la phrase ouvre bien la base, puis
scelle la clé avec `systemd-creds encrypt --with-key=tpm2`. La phrase ne passe
que par des tubes : elle n'est jamais écrite en clair sur le disque, jamais
visible dans la liste des processus et jamais dans les journaux.

## Fichiers

- `$ARCULA_DATA_DIR/tpm/arcula-db-key.cred` : credential scellé (0600).
- `$ARCULA_DATA_DIR/tpm/state.json` : date d'enrôlement et dernière erreur.
- `$ARCULA_DATA_DIR/tpm/audit.log` : enrôlement, révocation, échecs de descellement.
- `/etc/systemd/system/arcula.service.d/10-tpm.conf` : drop-in avec
  `LoadCredentialEncrypted=arcula-db-key:…`.

`ARCULA_TPM_DIR` et `ARCULA_SYSTEMD_UNIT_DIR` déplacent ces chemins (tests et
installations non standard).

## Interface

Dans **Mon compte > Stockage**, l'interrupteur affiche :

- **Se déverrouille seule au démarrage** quand l'enrôlement est actif ;
- **Verrouillée après chaque redémarrage** quand il ne l'est pas.

La page permet d'activer (phrase de passe demandée dans le formulaire) et de
désactiver. L'action est réservée au propriétaire de l'instance.

## Ce que cela protège

- Vol du disque seul, copie des fichiers, sauvegarde non montée.
- Le même niveau que LUKS2 avec TPM.

## Ce que cela ne protège pas

- Une machine allumée et déverrouillée.
- Un accès root pendant que le service tourne.
- Un TPM compromis ou un firmware modifié.

## Hors Linux

macOS et Windows ne sont pas couverts par ce lot : l'option reste indisponible
et la base s'ouvre avec la phrase de passe. Les équivalents (Keychain,
DPAPI/TPM Windows) demandent une autre implémentation de la trait `Tpm`.
