# health_ingest

`health_ingest` stores raw health records. Import programs use it; `health_ingest_notes` does the same from the notes of a space.

## Records

`records` holds 1 to 500 of `{kind, id, data}`. `data` never holds `null`.

| kind | Base | One row per | data |
|---|---|---|---|
| `vitals_day`, `sleep_night`, `body` | Santé quotidienne | source and date; date | measures of the day |
| `workout` | Activités | source and workout id; distinct workout | the workout |
| `symptom` | Symptômes | id | `at` (ISO 8601 with offset), `category` (`[a-z0-9_]{1,40}`), `intensity` (`absent`, `leger`, `modere`, `severe`), `label?`, `note?`; no other field |
| `status_period` | Statuts | period (id = a UUID) | `type` (`malade`), `debut` (ISO 8601 with offset, or a date = start of that day in Paris), `fin?`, `retire?` (true cancels), `modifie_le` |
| `sign_v2` | Symptômes (the "Journal des signes v2" is retired) | id | still accepted: the columns of the old base (`signe`, `severite` ...) are mapped to a category and a four-level intensity, the answer carries a `warnings` entry. Prefer `symptom` |
| `mood` | Humeur (état d'esprit) (must exist) | date, heure, type and source | the columns of the base |

The other bases are created when missing. One table per data type: nothing is written twice. A row written to "Journal des signes et symptômes", "Journal des signes v2" or "Carnet d'entraînement v1" with `base_add` goes to "Symptômes" or "Carnet d'entraînement v2" with a `warning`; it is never lost.

The `extra` column of a day keeps only the measures of a whitelist (sleep, activity, distance, heart and variability, oxygen, respiration, temperature, `vo2_max`, walking measures, audio exposure, body composition, mindful minutes). Identity (date of birth, sex, skin type, blood type) and free keys are never stored: the answer lists their names, with a count, in `dropped_keys`.

For `status_period`, the source of the call is `app`, `agent` or `arcula`. The latest `modifie_le` of an id wins; an older write is ignored and the state kept comes back in `statuses`.

A replay changes nothing; a changed record supersedes its row. Unknown keys go to the `extra` column. A decimal in a whole-number field is rounded and counted in `rounded`; text, a negative or a non-finite number is an error.

## Several sources

Each source keeps its own rows. The priority is computed when a day is read (`health_day`): it chooses among the sources and never adds two of them. No copy is stored.

Order: `apple-sante`, `open-wearables`, `kalios`, then the others alphabetically. The setting `ARCULA_HEALTH_PRIORITY` (comma separated) replaces it. Below, « complete » means at least 80 % of the largest value of the day; `ARCULA_HEALTH_COMPLETE` (0 to 1) changes that share. 80 % is a starting value, not a measured one.

| Group | Source kept |
|---|---|
| Sleep (total, phases, awake, bedtime, wake time) | the first source with phases and a complete night; else the longest night with phases; else the longest night |
| Activity (steps, distance, energy, minutes, stand hours) | the first source with complete steps; a source with clearly fewer was worn part of the day only |
| Mean, minimum and maximum heart rate | the first source that has one of them |
| Resting heart rate, walking heart rate, SpO2, respiration, temperature, weight, other measures | each one from the first source that has it |
| SDNN (`vfc_ms`), RMSSD (`heart_rate_variability_rmssd_avg` in `extra`) | each one from the first source that has it; one never replaces the other |

A zero counts as missing when another source has a value, except for a temperature. A day composed from several sources has `source` = `apple-sante+open-wearables` and `vue_sources` in `extra`, with the source of each group. 

Workouts: a session is left out when one stronger source covers at least half of its duration. The kept session lists it in `doublons` (`extra`). Sessions of one source are never compared, nor is a session without a start, or without both an end and a duration.

## Answer

| Field | Meaning |
|---|---|
| `created`, `updated`, `unchanged` | rows written. A row whose values are all the same (an empty cell equals a missing one) is `unchanged`, never a new version |
| `dropped_keys`, `warnings` | keys left out of `extra` with their count; redirections |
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

## Migration of an existing instance

`arcula health-migrate --account A --space S --backup-dir DIR [--dry-run] [--scrub-identity] [--retire-old] [--restore-old]` (with `--db`, or `--account-db` to work on a copy). It is idempotent. It exports every touched table to a dated file in `DIR` (read back before any write), merges the two signs journals into Symptômes (Apple category, four-level intensity, dedup by origin id), carries the training log v1 to v2, and prints counts before and after. `--scrub-identity` takes the identity keys out of the `extra` of the stored days (the previous version stays in the journal). `--retire-old` retires the rows of the replaced tables (nothing is deleted); a table with a row that could not be carried is kept. `--restore-old` brings the retired rows back. Run `--dry-run` first. Dashboards that read a "(priorité)" table must be pointed to "Santé quotidienne" or "Activités" before `--retire-old`.
