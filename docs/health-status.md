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
last date that holds a value. A `health` key deposits `vitals_day` and `symptom` only; a batch holding
any other kind is refused as a whole, so send the other kinds separately or not at all.
