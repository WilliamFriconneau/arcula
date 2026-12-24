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

The `extra` column of a day keeps every measure except identity: date of birth, biological sex, skin type, blood type, wheelchair use and free notes (a blacklist, not a whitelist) are never stored. Keys are compared after lower-casing and removing accents and separators (`_`, `-`, space), so `blood_group`, `groupe_sanguin`, `dateOfBirth`, `sexe`, `skin_tone`, `gender_identity` and `workout_notes` are all dropped, while `blood_pressure_*`, `blood_glucose`, heart rate, sleep and steps are kept. Blood pressure, glucose, temperature, `walking_steadiness`, height, `apple_exercise_time` and the rest are kept. The answer lists the names of the dropped keys, with a count, in `dropped_keys`.

The `view` and `workouts_view` fields of the answer are deprecated: they are computed at read time from the stored rows, nothing is stored for them, and each answer carries a warning saying so. They will be removed in a later version, not before clients have moved. `health_day` lists the distinct sessions of the day (twin sessions of two sources count once) under `seances`.

For `status_period`, the source of the call is `app`, `agent` or `arcula`. The latest `modifie_le` of an id wins; an older write is ignored and the state kept comes back in `statuses`.

A replay changes nothing; a changed record supersedes its row. Unknown keys go to the `extra` column. A decimal in a whole-number field is rounded and counted in `rounded`; text, a negative or a non-finite number is an error.

## Several sources

Each source keeps its own rows. The priority is computed when a day is read (`health_day`): it chooses among the sources and never adds two of them. No copy is stored.

Order: `apple-sante`, `google-health`, `open-wearables`, `kalios`, then the others alphabetically. The setting `ARCULA_HEALTH_PRIORITY` (comma separated) replaces it. Below, « complete » means at least 80 % of the largest value of the day; `ARCULA_HEALTH_COMPLETE` (0 to 1) changes that share. 80 % is a starting value, not a measured one.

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

`scribe health-migrate --account A --space S --backup-dir DIR [--dry-run] [--scrub-identity] [--retire-old] [--restore-old]` (with `--db`, or `--account-db` to work on a copy). It is idempotent. It exports every touched table to a dated file in `DIR` (mode 0600, folder 0700, read back before any write; a folder inside a git work tree is refused, so a backup never ends up in a repository), merges the two signs journals into Symptômes (Apple category, four-level intensity, dedup by origin id), carries the training log v1 to v2, and prints counts before and after. `--restore-old` writes a backup first, then brings the retired rows back.

Severity: faible/légère map to léger, modérée to modéré, importante/élevée/forte/grave to sévère, absente to absent. Any other word leaves the intensity cell empty (there is no fifth level) and the original value is kept in `extra.severite_origine`; these rows are counted in `severite_conservee` of the report. Training fields with no matching column or the wrong type go, as `name: value`, to a free text column (`champ_de_repli` in the report); the call never fails for that alone.

`--retire-old` retires the rows of the replaced tables (nothing is deleted). It refuses a table when a row could not be carried, when a row already present (same origin id and source) holds different values (`differentes`, never overwritten), when a severity original is not carried, or when a dashboard reads it. It also refuses everything when the dashboards cannot all be checked (no folder of the stored files, or an unreadable dashboard). After carrying, it reads back the counts and the content of the carried rows and refuses to retire if they differ (`verification`).

Dashboards: when `blobs` is known (the `health-migrate` command passes it), the report key `tableaux_de_bord` lists the stored `*.dashboard.json` files whose cards read a replaced table, including the "(priorité)" ones. To repoint, edit each listed card so its `base` is the id of "Santé quotidienne" or "Activités", store the file again, and run `--dry-run` again: the list must be empty before `--retire-old`. Dashboards imported outside the stored files are not scanned.

Known limit: `--scrub-identity` only writes a new, clean version of each day. The older versions stay in the history, and the 0600 backup keeps the identity too; neither is rewritten.
