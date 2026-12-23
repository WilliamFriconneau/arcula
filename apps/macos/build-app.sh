#!/bin/sh
# SPDX-License-Identifier: AGPL-3.0-only
# Builds "Loculus Scribe.app": the Rust core first, then the Swift shell.
# Nothing is installed anywhere; the .app lands in build/ for a drag and drop.
set -eu
cd "$(dirname "$0")"
cd ../..
racine="$(pwd)"
cd "$racine/apps/macos"

echo "== Rust core =="
command -v cmake >/dev/null || { echo "cmake manquant (brew install cmake)" >&2; exit 1; }
cargo build --release --locked -p bridge-ffi --features metal

echo "== Xcode project =="
command -v xcodegen >/dev/null || { echo "xcodegen manquant (brew install xcodegen)" >&2; exit 1; }
xcodegen generate

echo "== App =="
set -o pipefail
xcodebuild -project "Loculus Scribe.xcodeproj" -scheme "Loculus Scribe" -configuration Release \
  -derivedDataPath build CODE_SIGNING_ALLOWED=NO build 2>&1 | tail -60

app="build/Build/Products/Release/Loculus Scribe.app"
[ -d "$app" ] || { echo "l'app n'a pas été produite" >&2; exit 1; }
# Xcode builds without signing, which leaves a bundle whose signature is
# incomplete. Sign it ad hoc (no certificate) and fail if that does not hold.
echo "== Signature =="
codesign --force --deep --sign - "$app"
codesign --verify --deep --strict --verbose=2 "$app"

echo "== Ok : $app =="
