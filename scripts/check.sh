#!/bin/sh
# SPDX-License-Identifier: AGPL-3.0-only
# Contrôle à passer avant tout déploiement : tests Rust puis bout en bout en navigateur.
set -eu
cd "$(dirname "$0")/.."
cargo test --locked
cargo build --locked
(cd scripts/e2e && npm ci --no-audit --no-fund && npx playwright install ${CI:+--with-deps} chromium)
node scripts/e2e/dashboards.mjs "${CARGO_TARGET_DIR:-target}/debug/arcula"
node scripts/e2e/apps.mjs "${CARGO_TARGET_DIR:-target}/debug/arcula"
node scripts/e2e/brancher.mjs "${CARGO_TARGET_DIR:-target}/debug/arcula"
node scripts/e2e/oauth.mjs "${CARGO_TARGET_DIR:-target}/debug/arcula"
node scripts/e2e/goals.mjs examples/apps/entrainement.app.html
