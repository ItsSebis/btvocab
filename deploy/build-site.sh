#!/usr/bin/env bash
# Assemble the static site: web/ (frontend) + data/ (btvocab export) → build/site
set -euo pipefail
cd "$(dirname "$0")/.."
BIN=${BTVOCAB_BIN:-./target/release/btvocab}
"$BIN" export --out build/site --wahlperiode "${BTVOCAB_WPS:-18-21}"
find build/site -mindepth 1 -maxdepth 1 ! -name data -exec rm -rf {} +
cp -r web/. build/site/
echo "site assembled in build/site ($(du -sh build/site | cut -f1))"
