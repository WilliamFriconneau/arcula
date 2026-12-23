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
reunions="$banc/Mes reunions"
mkdir "$reunions"
for qui in fr-clair fr-sombre en-clair en-sombre; do mkdir -p "$banc/$qui/Mes notes"; done
ffmpeg -loglevel error -f lavfi -i "sine=frequency=440:duration=120" -ar 48000 -ac 2 "$audio"

# What the other side says in the meetings of the trial, and a small speech
# model to read it: the real one weighs half a gigabyte.
voix="$banc/voix.wav"
qui="$(say -v '?' | awk '/fr_FR/ { print $1; exit }')"
[ -n "$qui" ] || { echo "aucune voix française sur ce Mac" >&2; exit 1; }
say -v "$qui" -o "$voix" --data-format=LEI16@22050 \
  "Bonjour à tous. Nous commençons par le budget de l'année prochaine, puis le calendrier."
modele="$racine/target/essai/ggml-tiny.bin"
empreinte=be07e048e1e599ad46341c8d2a135645097a538221678b7acdd1b1919c6e1b21
if ! echo "$empreinte  $modele" | shasum -a 256 -c - >/dev/null 2>&1; then
  mkdir -p "$(dirname "$modele")"
  curl -fsSL -o "$modele" \
    https://huggingface.co/ggerganov/whisper.cpp/resolve/5359861c739e955e79d9a303bcbc70fb988958b1/ggml-tiny.bin
  echo "$empreinte  $modele" | shasum -a 256 -c - >/dev/null
fi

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
  TEST_RUNNER_SCRIBE_AUDIO="$audio" TEST_RUNNER_SCRIBE_FOLDERS="$banc" \
  TEST_RUNNER_SCRIBE_FOLDER_REUNIONS="$reunions" TEST_RUNNER_SCRIBE_VOICE="$voix" TEST_RUNNER_SCRIBE_MODEL="$modele" \
  xcodebuild test -project "Loculus Scribe.xcodeproj" -scheme "Loculus Scribe" \
  -destination "platform=macOS" -derivedDataPath build -resultBundlePath build/essai.xcresult \
  CODE_SIGN_IDENTITY=- CODE_SIGN_STYLE=Manual ${SCRIBE_SEULEMENT:+"-only-testing:Essai/$SCRIBE_SEULEMENT"} >build/essai.log 2>&1 || fin=$?
xcrun xcresulttool export attachments --path build/essai.xcresult --output-path build/captures || true
if [ "$fin" -ne 0 ]; then
  grep -E "error:|Test Case|\*\* TEST" build/essai.log | tail -40 >&2
  exit "$fin"
fi

# One class alone was asked for: its own result is the answer.
[ -z "${SCRIBE_SEULEMENT:-}" ] || exit 0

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

# Without a server: one note and its audio, whole, in each folder.
for qui in fr-clair fr-sombre en-clair en-sombre; do
  dossier="$banc/$qui/Mes notes"
  note="$(find "$dossier" -name '*reunion.md')"
  [ -f "$note" ] && grep -q '^# reunion$' "$note" && cmp "$audio" "${note%.md}.wav" || {
    echo "la note du dossier manque ou son audio diffère ($qui)" >&2
    find "$dossier" >&2
    exit 1
  }
done
echo "== Ok : l'audio déposé est une note du dossier =="

# The meetings kept here: their words written, their sound gone.
ecrites=0
# Filed by year and month, like every note of a folder.
find "$reunions" -type f -name '*.md' >"$banc/ecrites"
while IFS= read -r note; do
  grep -q '^transcription: waiting' "$note" && { echo "sans texte : $note" >&2; exit 1; }
  grep -qi 'budget' "$note" || { echo "sans ses mots : $note" >&2; cat "$note" >&2; exit 1; }
  ecrites=$((ecrites + 1))
done <"$banc/ecrites"
[ "$ecrites" -eq 2 ] || { echo "2 notes de réunion attendues, $ecrites trouvées" >&2; exit 1; }
[ -z "$(find "$reunions" -type f ! -name '*.md' ! -name '.*')" ] || { echo "un audio est resté" >&2; find "$reunions" >&2; exit 1; }
echo "== Ok : les réunions sont écrites sur ce Mac, leur audio effacé =="
