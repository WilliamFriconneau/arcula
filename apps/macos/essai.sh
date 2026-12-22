#!/bin/sh
# SPDX-License-Identifier: AGPL-3.0-only
# The app's trial from first launch to the note, against a server that runs
# here, then in a folder without one. It opens windows, signs in with Safari
# and types: for a CI machine or a VM, not for a desk in use. Screens land in
# build/captures.
set -eu
cd "$(dirname "$0")"
ici="$(pwd)"
racine="$(cd ../.. && pwd)"
banc="$(mktemp -d)"
audio="$banc/reunion.wav"
dossier="$banc/Mes notes"
mkdir "$dossier"
ffmpeg -loglevel error -f lavfi -i "sine=frequency=440:duration=120" -ar 48000 -ac 2 "$audio"

cd "$racine"
cargo build --locked -p bridge --example banc
target/debug/examples/banc "$banc/adresse" >"$banc/journal" 2>&1 &
serveur=$!
trap 'kill "$serveur" 2>/dev/null || true; rm -rf "$banc"' EXIT
i=0
while [ ! -s "$banc/adresse" ]; do
  i=$((i + 1))
  [ "$i" -le 60 ] || { cat "$banc/journal" >&2; exit 1; }
  sleep 1
done
. "$banc/adresse"

cd "$ici"
xcodegen generate
rm -rf build/essai.xcresult build/captures
fin=0
TEST_RUNNER_SCRIBE_BASE="$SCRIBE_BASE" TEST_RUNNER_SCRIBE_KEY="$SCRIBE_KEY" \
  TEST_RUNNER_SCRIBE_LOGIN="$SCRIBE_LOGIN" TEST_RUNNER_SCRIBE_PASSWORD="$SCRIBE_PASSWORD" \
  TEST_RUNNER_SCRIBE_AUDIO="$audio" TEST_RUNNER_SCRIBE_FOLDER="$dossier" \
  xcodebuild test -project "Loculus Scribe.xcodeproj" -scheme "Loculus Scribe" \
  -destination "platform=macOS" -derivedDataPath build -resultBundlePath build/essai.xcresult \
  CODE_SIGN_IDENTITY=- CODE_SIGN_STYLE=Manual >build/essai.log 2>&1 || fin=$?
xcrun xcresulttool export attachments --path build/essai.xcresult --output-path build/captures || true
if [ "$fin" -ne 0 ]; then
  grep -E "error:|Test Case|\*\* TEST" build/essai.log | tail -40 >&2
  exit "$fin"
fi

# The proof is on the server: the note is there, with the engine's words.
i=0
until curl -sf "$SCRIBE_BASE/mcp" -H "Authorization: Bearer $SCRIBE_KEY" -H "Content-Type: application/json" \
  -d '{"jsonrpc":"2.0","id":1,"method":"tools/call","params":{"name":"recall","arguments":{"query":"réunion de test"}}}' \
  | grep -q "Bonjour la réunion de test"; do
  i=$((i + 1))
  [ "$i" -le 30 ] || { echo "la note n'est pas arrivée" >&2; cat "$banc/journal" >&2; exit 1; }
  sleep 1
done
echo "== Ok : l'audio déposé est arrivé en note =="

# Without a server: one note and its audio, whole, in the folder.
note="$(find "$dossier" -name '*reunion.md')"
[ -f "$note" ] && grep -q '^# reunion$' "$note" && cmp "$audio" "${note%.md}.wav" || {
  echo "la note du dossier manque ou son audio diffère" >&2
  find "$dossier" >&2
  exit 1
}
echo "== Ok : l'audio déposé est une note du dossier =="

# The action is in what the system reads to list it in Shortcuts.
app="build/Build/Products/Debug/Loculus Scribe.app"
grep -q DeposerAudio "$app/Contents/Resources/Metadata.appintents/extract.actionsdata" || {
  echo "l'action manque dans les métadonnées de l'app" >&2
  exit 1
}
echo "== Ok : l'action est déclarée à Raccourcis =="
