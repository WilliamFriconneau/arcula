#!/bin/sh
# SPDX-License-Identifier: AGPL-3.0-only
# Contrôle à passer avant tout déploiement : site statique, tests Rust, puis bout en bout en navigateur.
set -eu
cd "$(dirname "$0")/.."
# Sur une machine partagee, les builds sont bridés : 2 jobs, memoire plafonnee (la RAM ne se
# "nice" pas), faible poids CPU, E/S en classe idle. Sans effet en CI ni sans systemd-run.
if [ -z "${ARCULA_CHECK_SCOPED:-}" ] && [ -z "${CI:-}" ] && command -v systemd-run >/dev/null 2>&1 \
  && systemd-run --user --scope -q -p MemoryMax=4G true >/dev/null 2>&1; then
  export ARCULA_CHECK_SCOPED=1 CARGO_BUILD_JOBS="${CARGO_BUILD_JOBS:-2}"
  exec systemd-run --user --scope -q -p MemoryMax=4G -p CPUWeight=20 nice -n 19 ionice -c 3 "$0" "$@"
fi
export CARGO_BUILD_JOBS="${CARGO_BUILD_JOBS:-2}"
# Site public statique : liens, titres, aucune ressource externe (bibliothèque standard seulement).
python3 site/check.py
cargo test --locked
cargo build --locked
(cd scripts/e2e && npm ci --no-audit --no-fund && npx playwright install ${CI:+--with-deps} chromium ${CI:+webkit})
node scripts/e2e/dashboards.mjs "${CARGO_TARGET_DIR:-target}/debug/scribe"
node scripts/e2e/apps.mjs "${CARGO_TARGET_DIR:-target}/debug/scribe"
node scripts/e2e/graphiques.mjs "${CARGO_TARGET_DIR:-target}/debug/scribe"
node scripts/e2e/brancher.mjs "${CARGO_TARGET_DIR:-target}/debug/scribe"
node scripts/e2e/assistants.mjs "${CARGO_TARGET_DIR:-target}/debug/scribe"
node scripts/e2e/oauth.mjs "${CARGO_TARGET_DIR:-target}/debug/scribe"
node scripts/e2e/ellipsis.mjs "${CARGO_TARGET_DIR:-target}/debug/scribe"
node scripts/e2e/lecture.mjs "${CARGO_TARGET_DIR:-target}/debug/scribe"
node scripts/e2e/espaces.mjs "${CARGO_TARGET_DIR:-target}/debug/scribe"
node scripts/e2e/recherche.mjs "${CARGO_TARGET_DIR:-target}/debug/scribe"
node scripts/e2e/goals.mjs examples/apps/entrainement.app.html
# WebKit (le moteur de Safari) est exigé en CI ; ailleurs, Chromium seul sauf demande contraire.
REUNIONS_ENGINES="${REUNIONS_ENGINES:-${CI:+webkit,}chromium}" node scripts/e2e/reunions.mjs
