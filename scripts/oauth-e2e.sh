#!/bin/bash
# End-to-end OAuth flow against a scratch instance of the release binary.
set -euo pipefail
cd "$(dirname "$0")/.."
DIR=/tmp/arcula-oauth-scratch
BIN=./target/release/arcula
BASE=http://127.0.0.1:8793
export ARCULA_DB=$DIR/arcula.db
rm -rf $DIR
mkdir -p $DIR
$BIN init >/dev/null
$BIN account create alice >/dev/null
setsid nohup $BIN serve --bind 127.0.0.1:8793 > $DIR/server.log 2>&1 < /dev/null &
disown
sleep 2
echo "healthz: $(curl -s $BASE/healthz)"
echo "metadata: $(curl -s -o /dev/null -w '%{http_code}' $BASE/.well-known/oauth-authorization-server)"
echo "challenge: $(curl -s -D - -o /dev/null -X POST $BASE/mcp -H 'content-type: application/json' -d '{}' | grep -i '^www-authenticate:' | tr -d '\r')"

TOKEN=$($BIN init >/dev/null 2>&1; python3 -c "import uuid;print(uuid.uuid4().hex)")
sqlite3 "$ARCULA_DB" "INSERT INTO sessions (token, account, created_at, expires_at) VALUES ('$TOKEN','alice',strftime('%s','now'),strftime('%s','now')+3600);"
CSRF=csrf123
COOKIE="arcula_session=$TOKEN; arcula_csrf=$CSRF"

REG=$(curl -s -X POST $BASE/register -H 'content-type: application/json' -d '{"client_name":"E2E","redirect_uris":["http://127.0.0.1:9/cb"]}')
CID=$(echo "$REG" | python3 -c "import sys,json;print(json.load(sys.stdin)['client_id'])")
echo "client: $CID"

VERIFIER=dBjftJeZ4CVP-mB92K27uhbUJU1p1r_wW1gFWFOEjXk
CHAL=E9Melhoa2OwvFrEMTJguCHaoeK1t8URWbuGJSstw-cM
COMMON=(--data-urlencode "response_type=code" --data-urlencode "client_id=$CID"
  --data-urlencode "redirect_uri=http://127.0.0.1:9/cb"
  --data-urlencode "code_challenge=$CHAL" --data-urlencode "code_challenge_method=S256"
  --data-urlencode "state=xyz" --data-urlencode "scope=read write")

# 1. The consent page opens for a signed-in browser.
curl -s -o $DIR/consent.html -X POST $BASE/authorize/consent -H "cookie: $COOKIE" "${COMMON[@]}" \
  --data-urlencode "_csrf=$CSRF" --data-urlencode "decision=deny" \
  -D $DIR/deny-headers.txt >/dev/null || true
echo "deny: $(grep -i '^location:' $DIR/deny-headers.txt | tr -d '\r')"

LOC=$(curl -s -o /dev/null -D - -X POST $BASE/authorize/consent -H "cookie: $COOKIE" "${COMMON[@]}" \
  --data-urlencode "_csrf=$CSRF" --data-urlencode "decision=allow" \
  --data-urlencode "scope_read=yes" --data-urlencode "scope_write=yes" \
  | grep -i '^location:' | tr -d '\r' | sed 's/^[Ll]ocation: //')
echo "allow: $LOC"
CODE=$(echo "$LOC" | sed 's/.*code=\([^&]*\).*/\1/')

TOK=$(curl -s -X POST $BASE/token -d "grant_type=authorization_code&code=$CODE&redirect_uri=http%3A%2F%2F127.0.0.1%3A9%2Fcb&client_id=$CID&code_verifier=$VERIFIER")
ACCESS=$(echo "$TOK" | python3 -c "import sys,json;print(json.load(sys.stdin)['access_token'])")
REFRESH=$(echo "$TOK" | python3 -c "import sys,json;print(json.load(sys.stdin)['refresh_token'])")
echo "token: ${ACCESS:0:8}… scope=$(echo "$TOK" | python3 -c "import sys,json;print(json.load(sys.stdin)['scope'])")"

# 2. The token opens MCP and can write.
curl -s -X POST $BASE/mcp -H "authorization: Bearer $ACCESS" -H 'content-type: application/json' \
  -d '{"jsonrpc":"2.0","id":1,"method":"tools/call","params":{"name":"memory_write","arguments":{"space":"inbox","title":"E2E","body":"via oauth"}}}' | head -c 160
echo
# 3. The code cannot be replayed.
echo "replay: $(curl -s -o /dev/null -w '%{http_code}' -X POST $BASE/token -d "grant_type=authorization_code&code=$CODE&redirect_uri=http%3A%2F%2F127.0.0.1%3A9%2Fcb&client_id=$CID&code_verifier=$VERIFIER")"
# 4. Refresh rotates.
NEW=$(curl -s -X POST $BASE/token -d "grant_type=refresh_token&refresh_token=$REFRESH&client_id=$CID")
echo "refresh: $(echo "$NEW" | python3 -c "import sys,json;d=json.load(sys.stdin);print(d['token_type'], d['scope'])")"
echo "old refresh: $(curl -s -o /dev/null -w '%{http_code}' -X POST $BASE/token -d "grant_type=refresh_token&refresh_token=$REFRESH&client_id=$CID")"
# 5. A bearer key still works.
KEY=$($BIN key create alice --label e2e | tail -1)
curl -s -X POST $BASE/mcp -H "authorization: Bearer $KEY" -H 'content-type: application/json' \
  -d '{"jsonrpc":"2.0","id":1,"method":"initialize","params":{}}' | head -c 80
echo
pkill -f "arcula serve --bind 127.0.0.1:8793" || true
rm -rf "$DIR"
