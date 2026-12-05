# Janitor (entretien de la mémoire)

Le janitor ne modifie rien tout seul. Il produit des **propositions** :
doublons, notes vides, liens entre notes qui partagent un tag, tags manquants.
Vous acceptez ou refusez chaque proposition dans **Janitor → À valider**.
Accepter écrit un événement dans le journal (le tag ou le lien est appliqué) ;
refuser ne change rien, et la proposition ne revient pas à chaque affichage.

## Lancement

- **Lancer maintenant** : une passe immédiate.
- **Lancer automatiquement après une inactivité** : un interrupteur et un délai
  réglable (5 à 1440 minutes, 30 par défaut). Le serveur vérifie toutes les
  minutes, lance au plus une passe par période d'inactivité, et se réarme dès
  qu'une écriture arrive (`memory_write`, `memory_retract`, `base_add`,
  `base_update`).

## En ligne de commande

Avec une clé de portée administration :

```sh
arcula janitor_status    # dernier passage et travaux en attente
arcula janitor_run       # passe, sans appliquer
arcula janitor_review    # propositions en attente
```

Le janitor ne supprime jamais une note : une note retirée reste dans
l'historique.
