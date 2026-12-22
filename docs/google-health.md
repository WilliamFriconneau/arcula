# Google Health

Scribe can read the measures of a Fitbit or Google tracker from the Google Health API (v4), from server to server. The phone still sends the tracker to Google; Scribe then needs no phone, no bridge and no other account.

Off unless the two secret files below exist. It is made for one person: one connection per server, opened by the owner.

## Settings

| Variable | Value |
|---|---|
| `ARCULA_GOOGLE_HEALTH_CLIENT_ID_FILE`, `ARCULA_GOOGLE_HEALTH_CLIENT_SECRET_FILE` | files that hold the OAuth client of your own Google Cloud project |
| `ARCULA_GOOGLE_HEALTH_SPACE` | space of the health bases, `health` by default; it must exist |
| `ARCULA_PUBLIC_URL` | address of this server |

In the Google Cloud project: enable the Google Health API, add the three read-only scopes `googlehealth.activity_and_fitness.readonly`, `googlehealth.health_metrics_and_measurements.readonly` and `googlehealth.sleep.readonly`, then create a « Web application » client whose redirect address is `<ARCULA_PUBLIC_URL>/sources/google-health/callback`.

Add the standard `openid` and `email` scopes to the consent configuration. [Google’s authorization endpoint](https://developers.google.com/identity/openid-connect/reference#authorization-endpoint) requires `openid` and either `email` or `profile`. Scribe requests `email` for that contract and discards it. It checks the ID token received directly from Google over TLS and stores only a hash of the stable subject identifier. The first verified Google account remains bound to the source after disconnection. A different account, or an existing link with history but no verified identity, cannot be bound automatically.

An « External » project left in « Testing » gives an authorization that ends after 7 days ([Google](https://developers.google.com/identity/protocols/oauth2#expiration)).

## Use

Open **Sources** from **Connexions**. The page shows the server’s actual priority order and the latest known result per source. Incoming receipts are tracked from accepted batches. For Apple Health, the last write by the normalized importer can also attest a receipt within the 256 newest journal entries when the origin table can be identified in that window. An older or unavailable receipt is shown as unknown. Earlier Kalios receipts remain unknown until a batch is observed.

| Address | Effect |
|---|---|
| `POST /sources/google-health/start` | asks Google for the consent |
| `GET /sources/google-health/status` | `configured`, `connected`, `reconnect`, `last_try`, `last_success`, `last_error` |
| `POST /sources/google-health/disconnect` | removes the local authorization and reports whether Google confirmed revocation; the measures already read stay |

All three need the owner’s Loculus session. Both POST actions require a CSRF token. The refresh token is encrypted like the provider keys. A replacement token is saved before another import can write measures. If that write fails, the replacement stays in process memory for a retry. If the process stops first, a new consent may be needed. After an unconfirmed revocation, the local link stays disconnected and access can be removed in the Google account interface.

## What is read

Every hour, the last days again (30 days the first time, up to 90 after an interruption), stored as `vitals_day` under the source `google-health`. Only what a Google or Fitbit tracker measured is asked: no manual entry, nothing that another app copied to Google.

| Measure | Stored as |
|---|---|
| Steps of the day (Google daily rollup), distance | `steps`, `distance_walking_running` |
| Steps of each local hour | `activity_steps_by_hour` in `extra`: `{"08": 412, "09": 0}`; an hour without any reading is absent |
| Main sleep that ended that day, its phases, awake time, start and end | `sleep_*`; naps are left out |
| Mean, minimum and maximum heart rate, resting heart rate | `heart_rate*`, `resting_heart_rate_bpm` |
| SpO2, respiratory rate | `spo2_pct`, `respiratory_rate_per_min` |
| Night variability (RMSSD) | `heart_rate_variability_rmssd_avg` in `extra`, never the SDNN |

The source keeps its own rows. [The priority rule](health-ingest.md#several-sources) chooses between sources and never adds two.

Step totals use Google’s [calendar-day rollup](https://developers.google.com/health/data-types/steps#daily_overview), which accounts for travel and clock changes. The hourly map uses the original reconciled minute buckets, and the two occurrences of an hour on a clock-change day share one local-hour key. A malformed page or a conflict between repeated points blocks the complete-sync cursor while other types can still be imported.
