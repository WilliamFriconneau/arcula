---
title: Dictée vocale
---

# Dictée vocale

Scribe transcrit votre voix sur votre serveur. Les clés de dictée se gèrent
dans l'écran **Transcription** (`/voice`), section **Clés de dictée**.

- **Créer** : un nom, une durée (illimitée, 30 jours, 90 jours ou 1 an) et un
  droit. La clé commence par `lv_` et n'est affichée qu'une seule fois.
- **Choisir le droit** :
  - *Dictée seule* (par défaut) : la clé rend le texte de ce que vous dites. Elle
    est refusée (403, `dictation_only`) au dépôt, au suivi et aux réglages.
  - *Dictée et dépôt de notes* : elle peut aussi déposer un enregistrement
    (`/voice/upload`), qui devient une note, suivre les dépôts du compte et
    changer les réglages de transcription.
  - Dans les deux cas, elle ne lit pas vos notes et ne gère pas les clés.
- **Changer le droit** : un bouton sur chaque clé, ou
  `POST /voice/keys/{id}/deposit` avec `{"deposit": true}` ou `false`.
- **Utiliser** : `Authorization: Bearer lv_…` sur
  `POST /v1/audio/transcriptions` (format OpenAI).
- **Révoquer** : bouton Révoquer, sur la même page. Une clé révoquée ou expirée
  est refusée aussitôt.
- Le serveur ne garde que l'empreinte (SHA-256) de la clé.
- Une clé créée avant ce choix garde ce qu'elle pouvait faire : la dictée et le
  dépôt. La page l'affiche, et vous pouvez la limiter.

Le moteur de transcription se règle sur la même page. Pour reprendre des clés
d'un autre service de comptes : `scribe import-voice-keys --from <copie de la base>
--owner <compte> --dry-run`, puis sans `--dry-run`.
