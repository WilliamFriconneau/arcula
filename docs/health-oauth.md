# Health deposit: pairing and resuming an export

An app that only deposits wellbeing records pairs with the server through OAuth 2.1 (PKCE), asking
the single scope `health`. The consent screen makes the person choose ONE space; the token then
carries `health:<space>` and gives access to these tools only: `health_ingest`, `health_targets`,
`health_status`, `whoami`, `spaces_list`. No note, base or file is readable or writable with it.

## Return address

- A native app registers a private-use scheme written as a reversed domain name (RFC 8252 section 7.1),
  for example `com.example.app:/oauth`. A scheme without a dot, or a browser scheme, is refused.
- A loopback address (`http://127.0.0.1:<port>/callback`, `localhost`, `[::1]`) may use another port at
  each sign-in (RFC 8252 section 7.3); host and path must match the registered ones.

## Pairing

1. `POST /register` with `redirect_uris`, then `/authorize` with `scope=health`, PKCE S256.
2. The person picks the space. `/token` returns an access token (1 h) and a refresh token (30 days).
3. `whoami` / `spaces_list` return the space of the token (`spaces`) and the accepted `kinds`.

## Resuming without duplicates: `health_status`

`health_status {space}` returns, per series, dates and counts only (never a stored value):

| series | content |
|---|---|
| `vitals_day` | `first`, `last`, `days`, `gaps` (most recent first), `gaps_total` |
| `sleep_night` | same, over the days that hold a sleep total |
| `body` | `first`, `last`, `days` (days that hold a weight) |
| `workout` | `first`, `last`, `days`, `count` |
| `symptom` | `first`, `last`, `days`, `count` |

A series with nothing stored is `null`. To resume: send from `last` minus two days up to today, in
chunks of at most 500 records. A replay is idempotent (`health_ingest` reports `identical` and
`created: 0` for what is already stored), so the overlap creates no duplicate.
