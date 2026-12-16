# health_ingest

`health_ingest` stores raw health records. Import programs use it; `health_ingest_notes` does the same from the notes of a space.

## Records

`records` holds 1 to 500 of `{kind, id, data}`. `data` never holds `null`.

| kind | Base | One row per | data |
|---|---|---|---|
| `vitals_day`, `sleep_night`, `body` | the daily health base, and its priority base | source and date; date | measures of the day |
| `workout` | Activités | workout id | the workout |
| `symptom` | Symptômes | id | `at` (ISO 8601 with offset), `category` (`[a-z0-9_]{1,40}`), `intensity` (`absent`, `leger`, `modere`, `severe`), `label?`, `note?`; no other field |
| `status_period` | Statuts | period (id = a UUID) | `type` (`malade`), `debut` (ISO 8601 with offset, or a date = start of that day in Paris), `fin?`, `retire?` (true cancels), `modifie_le` |
| `sign_v2` | Journal des signes v2 (must exist) | id | the columns of the base; `signe` holds one concept, no comma, no strength word; `code_snomed` comes with `statut_code` (`verifie` or `a_confirmer`) |
| `mood` | Humeur (état d'esprit) (must exist) | date, heure, type and source | the columns of the base |

The other bases are created when missing. In the priority base, apple-sante comes before kalios.

For `status_period`, the source of the call is `app`, `agent` or `arcula`. The latest `modifie_le` of an id wins; an older write is ignored and the state kept comes back in `statuses`.

A replay changes nothing; a changed record supersedes its row. Unknown keys go to the `extra` column. A decimal in a whole-number field is rounded and counted in `rounded`; text, a negative or a non-finite number is an error.

## Answer

| Field | Meaning |
|---|---|
| `created`, `updated`, `unchanged`, `view` | rows written |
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
