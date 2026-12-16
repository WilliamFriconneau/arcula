# health_ingest

`health_ingest` stores raw health records. Import programs use it; `health_ingest_notes` does the same from the notes of a space.

## Records

`records` holds 1 to 500 of `{kind, id, data}`. `data` never holds `null`.

| kind | Base | One row per | data |
|---|---|---|---|
| `vitals_day`, `sleep_night`, `body` | the daily health base, and its priority base | source and date; date | measures of the day |
| `workout` | Activités, and its priority base | source and workout id; distinct workout | the workout |
| `symptom` | Symptômes | id | `at` (ISO 8601 with offset), `category` (`[a-z0-9_]{1,40}`), `intensity` (`absent`, `leger`, `modere`, `severe`), `label?`, `note?`; no other field |
| `status_period` | Statuts | period (id = a UUID) | `type` (`malade`), `debut` (ISO 8601 with offset, or a date = start of that day in Paris), `fin?`, `retire?` (true cancels), `modifie_le` |
| `sign_v2` | Journal des signes v2 (must exist) | id | the columns of the base; `signe` holds one concept, no comma, no strength word; `code_snomed` comes with `statut_code` (`verifie` or `a_confirmer`) |
| `mood` | Humeur (état d'esprit) (must exist) | date, heure, type and source | the columns of the base |

The other bases are created when missing.

For `status_period`, the source of the call is `app`, `agent` or `arcula`. The latest `modifie_le` of an id wins; an older write is ignored and the state kept comes back in `statuses`.

A replay changes nothing; a changed record supersedes its row. Unknown keys go to the `extra` column. A decimal in a whole-number field is rounded and counted in `rounded`; text, a negative or a non-finite number is an error.

## Several sources

Each source keeps its own rows. The priority bases choose among them and never add two sources.

Order: `apple-sante`, `google-health`, `open-wearables`, `kalios`, then the others alphabetically. The setting `ARCULA_HEALTH_PRIORITY` (comma separated) replaces it. Below, « complete » means at least 80 % of the largest value of the day; `ARCULA_HEALTH_COMPLETE` (0 to 1) changes that share. 80 % is a starting value, not a measured one.

| Group | Source kept |
|---|---|
| Sleep (total, phases, awake, bedtime, wake time) | the first source with phases and a complete night; else the longest night with phases; else the longest night |
| Activity (steps, distance, energy, minutes, stand hours) | the first source with complete steps; a source with clearly fewer was worn part of the day only |
| Mean, minimum and maximum heart rate | the first source that has one of them |
| Resting heart rate, walking heart rate, SpO2, respiration, temperature, weight, other measures | each one from the first source that has it |
| SDNN (`vfc_ms`), RMSSD (`heart_rate_variability_rmssd_avg` in `extra`) | each one from the first source that has it; one never replaces the other |

A zero counts as missing when another source has a value, except for a temperature. A day composed from several sources has `source` = `apple-sante+open-wearables` and `vue_sources` in `extra`, with the source of each group. A day is computed again when a record of that date arrives.

Workouts: a session is left out when one stronger source covers at least half of its duration. The kept session lists it in `doublons` (`extra`). Sessions of one source are never compared, nor is a session without a start, or without both an end and a duration.

## Answer

| Field | Meaning |
|---|---|
| `created`, `updated`, `unchanged`, `view` | rows written |
| `workouts_view` | rows of the priority base of the workouts, when the call holds some; `retired` counts the sessions that left it |
| `records_ok` | records accepted |
| `duplicates` | records whose kind and row key are already stored for the source, or earlier in the batch |
| `identical`, `overwritten` | duplicates that change nothing; that replace a value (the last record wins) |
| `overwrites` | up to 50 samples `{type, key, field, old, new, note or index}` |
| `rounded`, `repaired` | values rounded; notes accepted despite stray characters after the JSON |
| `errors_total`, `errors_by_kind`, `errors` | number of errors, `{reason: count}`, the first 50 |
| `unknown_keys`, `unknown_types` | `[{key, count}]`, `[{type, count}]`, most frequent first, 50 at most |
| `statuses` | state kept for each `status_period` |

## health_ingest_notes

Reads notes shaped `[import-sante] <kind> <id>: <json>` (the label is configurable; the former `[Kalios]` label is still read). `dry_run` is true by default and creates nothing. The answer is `{dry_run, notes, ingest}`: `notes` holds `notes_scanned`, `ignored`, `by_kind` and the fields above, the same for a dry run and a write; `ingest` is there only when written.

Stray characters after the JSON are accepted when they hold no letter, digit, brace, bracket or quote; invalid JSON stays an error. Rows are written by slices of 500, not in one transaction: an error in the middle leaves the earlier slices written, and the import can be run again.
