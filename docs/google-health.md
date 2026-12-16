# Google Health

Arcula can read the measures of a Fitbit or Google tracker from the Google Health API (v4), from server to server. The phone still sends the tracker to Google; Arcula then needs no phone, no bridge and no other account.

Off unless the two secret files below exist. It is made for one person: one connection per server, opened by the owner.

## Settings

| Variable | Value |
|---|---|
| `ARCULA_GOOGLE_HEALTH_CLIENT_ID_FILE`, `ARCULA_GOOGLE_HEALTH_CLIENT_SECRET_FILE` | files that hold the OAuth client of your own Google Cloud project |
| `ARCULA_GOOGLE_HEALTH_SPACE` | space of the health bases, `health` by default; it must exist |
| `ARCULA_PUBLIC_URL` | address of this server |

In the Google Cloud project: enable the Google Health API, add the three read-only scopes `googlehealth.activity_and_fitness.readonly`, `googlehealth.health_metrics_and_measurements.readonly` and `googlehealth.sleep.readonly`, then create a « Web application » client whose redirect address is `<ARCULA_PUBLIC_URL>/sources/google-health/callback`.

An « External » project left in « Testing » gives an authorization that ends after 7 days ([Google](https://developers.google.com/identity/protocols/oauth2#expiration)).

## Use

Open **Sources** from **Connexions**. The page shows the server’s actual priority order and the latest known result per source. For incoming Apple Health and Kalios deposits, receipt status is collected from new writes because older data does not record receipt status.

| Address | Effect |
|---|---|
| `POST /sources/google-health/start` | asks Google for the consent |
| `GET /sources/google-health/status` | `configured`, `connected`, `reconnect`, `last_try`, `last_success`, `last_error` |
| `POST /sources/google-health/disconnect` | forgets the authorization, here and at Google; the measures already read stay |

All three need the owner’s Loculus session. Both POST actions require a CSRF token. The refresh token is encrypted like the provider keys.

## What is read

Every hour, the last days again (30 days the first time, up to 90 after an interruption), stored as `vitals_day` under the source `google-health`. Only what a Google or Fitbit tracker measured is asked: no manual entry, nothing that another app copied to Google.

| Measure | Stored as |
|---|---|
| Steps of the day, distance | `steps`, `distance_walking_running` |
| Steps of each local hour | `activity_steps_by_hour` in `extra`: `{"08": 412, "09": 0}`; an hour without any reading is absent |
| Main sleep that ended that day, its phases, awake time, start and end | `sleep_*`; naps are left out |
| Mean, minimum and maximum heart rate, resting heart rate | `heart_rate*`, `resting_heart_rate_bpm` |
| SpO2, respiratory rate | `spo2_pct`, `respiratory_rate_per_min` |
| Night variability (RMSSD) | `heart_rate_variability_rmssd_avg` in `extra`, never the SDNN |

The source keeps its own rows. [The priority rule](health-ingest.md#several-sources) chooses between sources and never adds two.
