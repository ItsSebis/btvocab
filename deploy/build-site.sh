#!/usr/bin/env bash
# Assemble the static site: web/ (frontend) + data/ (btvocab export) → build/site
set -euo pipefail
cd "$(dirname "$0")/.."
BIN=${BTVOCAB_BIN:-./target/release/btvocab}
"$BIN" export --out build/site --wahlperiode "${BTVOCAB_WPS:-1-21}"
find build/site -mindepth 1 -maxdepth 1 ! -name data -exec rm -rf {} +
cp -r web/. build/site/
# Cache busting: every asset URL carries a hash of the frontend, so a new deploy never runs old
# (edge- or browser-cached) code against new data. All modules get the same ?v, so each module is
# still loaded once.
V=$(cd web && find . -type f -print0 | sort -z | xargs -0 sha256sum | sha256sum | cut -c1-10)
sed -i -E "s#(href=\"style\\.css|src=\"theme\\.js|src=\"app\\.js)\"#\\1?v=$V\"#g" build/site/index.html
sed -i -E "s#(from '\\./[a-z]+\\.js)'#\\1?v=$V'#g" build/site/*.js
echo "site assembled in build/site ($(du -sh build/site | cut -f1), assets ?v=$V)"
