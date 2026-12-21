---
title: Dictée vocale
---

# Dictée vocale

Scribe transcrit votre voix sur votre serveur. Les clés de dictée se gèrent
dans l'écran **Transcription** (`/voice`), section **Clés de dictée**.

- **Créer** : un nom, une durée (illimitée, 30 jours, 90 jours ou 1 an). La clé
  commence par `lv_` et n'est affichée qu'une seule fois.
- **Utiliser** : `Authorization: Bearer lv_…` sur
  `POST /v1/audio/transcriptions` (format OpenAI). La clé transcrit, rien d'autre :
  elle ne lit ni n'écrit vos notes.
- **Révoquer** : bouton Révoquer, sur la même page. Une clé révoquée ou expirée
  est refusée aussitôt.
- Le serveur ne garde que l'empreinte (SHA-256) de la clé.

Le moteur de transcription se règle sur la même page. Pour reprendre des clés
d'un autre service de comptes : `arcula import-voice-keys --from <copie de la base>
--owner <compte> --dry-run`, puis sans `--dry-run`.
