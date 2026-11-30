#!/usr/bin/env bash
# Daily pipeline on the workstation: sync protocols → parse → publish (deploy/publish.sh: fact-check
# page data → export site → build image → push to GHCR).
# The ZimaBoard pulls new images automatically (watchtower, see deploy/zima/).
# Pushes only when the site content changed.
set -euo pipefail
cd "$(dirname "$0")/.."
WPS=${BTVOCAB_WPS:-18-21}          # structured XML (fetch/parse)
TEXT_WPS=${BTVOCAB_TEXT_WPS:-1-17} # text archives (static, parsed once; incremental)
log() { echo "[$(date -Is)] $*"; }

log "build binary"
cargo build --release --quiet
BIN=./target/release/btvocab
log "fetch";  "$BIN" fetch --wahlperiode "$WPS"
log "parse";  "$BIN" parse
log "enqueue fact-check jobs"; "$BIN" claims enqueue   # cheap, no LLM calls; the night runner picks them up
log "parse archives"; "$BIN" fetch --archive --wahlperiode "$TEXT_WPS"; "$BIN" parse --archive --wahlperiode "$TEXT_WPS"
# LLM labelling of new agenda items runs as its own long-lived service (slow free model);
# start it if a key is configured (no-op while it is already running; skipped if not installed).
if [[ -s data/openrouter_api_key.txt || -n "${OPENROUTER_API_KEY:-}" ]]; then
  systemctl --user start --no-block btvocab-llm.service 2>/dev/null || log "btvocab-llm.service not installed — skipping LLM labelling"
fi
# Fact-check page data, site, image push (only on change) — the same step runs after every night run.
BTVOCAB_BIN="$BIN" deploy/publish.sh
