# `health_status`

Tool offered to a key of scope `health`. It tells a sender what the server already holds, so that the
sender can choose which days to send again. It returns dates and counts, never a stored value.

Call: `tools/call` with `{"name":"health_status","arguments":{"space":"<space>"}}`. Without `space`,
every space the key can write to is listed.

```json
{
  "space": "health",
  "kinds": {
    "vitals_day": {
      "first": "2026-01-01", "last": "2026-01-09", "days": 4,
      "gaps": [["2026-01-06", "2026-01-08"]], "gaps_total": 1,
      "series": { "pas": "2026-01-09", "sommeil_total_h": "2026-01-08" }
    },
    "symptom": { "first": "2026-01-03", "last": "2026-01-03", "count": 1 },
    "workout": null
  }
}
```

A kind with nothing stored is `null`. `series` gives, for each measured column of the daily base, the
last date that holds a value. A `health` key deposits `vitals_day`, `symptom` and `status_period` only; a batch holding
any other kind is refused as a whole, so send the other kinds separately or not at all.

## Signing in without a key

An application can obtain access through OAuth 2.1 with PKCE instead of a key: register with a
private-use redirect address, then ask for `scope=health` alone. The person chooses the destination
space on the consent page and the token reply names it in `space`. Such a token may deposit every
health kind in that space and read dates, nothing else. `idp=loculus` on `/authorize` goes straight
to the Loculus sign-in when the instance offers it. `/revoke` ends the access, as does the account
page.

## Statuts datés (`status_period`)

Un statut est une période pendant laquelle le titulaire du compte se trouve dans un état donné (pour
l'instant `malade`). Le serveur le stocke et le restitue, rien de plus : il n'ajuste ni objectifs ni
conseils. Il y a une ligne par période et par compte, dans la base `Statuts` de l'espace de santé, créée
au premier dépôt (aucune migration SQL, aucune donnée existante touchée).

| Colonne | Type | Rôle |
|---|---|---|
| `id` | texte | identifiant stable donné par l'émetteur (UUID conseillé, 1 à 48 caractères, lettres, chiffres, `-`) |
| `type` | texte | énumération ouverte, `malade` pour l'instant |
| `debut` | texte | instant ISO 8601 ; une date seule vaut le début de journée à Paris |
| `fin` | texte, optionnel | absente tant que le statut dure ; un instant complet est exigé |
| `source` | texte | `app`, `agent` ou `arcula` |
| `modifie_le` | texte | instant UTC de la dernière modification chez l'émetteur |
| `retire` | booléen | annule la période sans la supprimer |
| `fhir_json` | texte | ressource FHIR R4 `Condition` reconstruite à chaque écriture |

Règle de conflit, par `id` : la valeur de `modifie_le` la plus récente l'emporte. Une écriture plus
ancienne est ignorée et la réponse renvoie l'état retenu (`applied: false`, `reason: "older"`) ; à
égalité, la ligne existante est gardée (`reason: "same_instant"`). Un `modifie_le` à plus de 24 h dans le
futur est refusé.

### Écrire avec une clé de santé

`health_ingest` avec `kind: "status_period"`, un enregistrement par statut ; le champ `source` de l’appel doit être `app`, `agent` ou `arcula`. La clé doit avoir le droit
d'écriture sur l'espace (`health` ou `health:deposit` seul ne suffit pas pour relire ; le dépôt suffit
pour écrire). La réponse contient un tableau `statuses`, un élément par enregistrement :

```json
{"id":"11111111-2222-3333-4444-555555555555","outcome":"created","applied":true,
 "state":{"id":"11111111-2222-3333-4444-555555555555","type":"malade",
          "debut":"2026-03-02T00:00:00Z","fin":null,"retire":false,
          "source":"app","modifie_le":"2026-03-02T07:30:00Z"}}
```

`outcome` vaut `created`, `updated`, `unchanged` ou `ignored`.

### Lire

`health_statuses` (clé de santé avec droit d'écriture sur l'espace, comme `health_symptoms`, ou clé
mémoire qui voit l'espace). Sans argument : les statuts actifs maintenant. Arguments : `space`, `at`
(instant ou date), `from` / `to` (liste d'une période, exclusifs avec `at`), `type`, `include_retired`,
`limit`. À ne pas confondre avec `health_status`, qui décrit les dates déjà reçues.

### Outils pour un agent

Clé mémoire avec droit d'écriture : `health_status_set` (création ou mise à jour, `source` forcée à
`agent`), `health_status_end` (pose `fin`, défaut maintenant) et `health_day` (la journée santé : statuts
actifs ce jour, ligne de santé quotidienne, signes, et une `Composition` FHIR générée à la lecture).

### FHIR

`Condition` R4 : `debut` vers `onsetDateTime`, `fin` vers `abatementDateTime` et `clinicalStatus`
`resolved`, `retire` vers `verificationStatus` `entered-in-error` (sans `clinicalStatus` ni abatement,
règles de la ressource). Code local `urn:arcula:codes|statut-malade`, avec SNOMED CT 367391008 en
second codage. Ce choix est une décision de conception : la page HL7 note que les signes et symptômes
sont d'ordinaire des `Observation`.
https://hl7.org/fhir/R4/condition.html

### Retour arrière

Retirer chaque ligne (`base_retire`) puis supprimer la base `Statuts` (`base_drop`) ; les autres bases ne
sont pas touchées. Le code se retire par un simple revert.
