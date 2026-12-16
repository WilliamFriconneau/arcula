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
   Each renewal replaces both. Keep the old refresh token until the new pair is saved: when the reply is
   lost, sending the old one again within an hour gives another pair, as long as no token of the lost
   pair was used. Later, or after such a use, the old token ends the whole grant (RFC 9700 section
   4.14.2) and the person signs in again. Only `invalid_grant` is final; on a 5xx, send the same token
   again.
3. `whoami` / `spaces_list` return the space of the token (`spaces`) and the accepted `kinds`.

## Resuming without duplicates: `health_status`

`health_status {space}` returns, per series, dates and counts only (never a stored value):

| series | content |
|---|---|
| `vitals_day` | `first`, `last`, `days`, `gaps` (most recent first), `gaps_total`, `series`: last date holding a value for each measured column (sleep total, weight, steps...) |
| `workout` | `first`, `last`, `days`, `count`, `series` |
| `symptom` | `first`, `last`, `days`, `count`, `series` |

A series with nothing stored is `null`. To resume: send from `last` minus two days up to today, in
chunks of at most 500 records. A replay is idempotent (`health_ingest` reports `identical` and
`created: 0` for what is already stored), so the overlap creates no duplicate.
