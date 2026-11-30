#!/usr/bin/env bash
# Daily pipeline on the workstation: sync protocols → parse → export site → build image → push to GHCR.
# The ZimaBoard pulls new images automatically (watchtower, see deploy/zima/).
# Pushes only when the site content changed.
set -euo pipefail
cd "$(dirname "$0")/.."
IMAGE=${BTVOCAB_IMAGE:-ghcr.io/itssebis/btvocab-site}
WPS=${BTVOCAB_WPS:-18-21}          # structured XML (fetch/parse)
TEXT_WPS=${BTVOCAB_TEXT_WPS:-1-17} # text archives (static, parsed once; incremental)
SITE_WPS=${BTVOCAB_SITE_WPS:-1-21}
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
# Fact-check page: AI verdicts + human reviews (admin page) of the night runner's pipeline.
# Fetches cited sources for new checks (cached); no LLM calls.
log "fact-check alpha"; "$BIN" claims alpha --night-config || log "claims alpha failed — site keeps the previous fact-check data"
log "export + assemble site"; BTVOCAB_WPS="$SITE_WPS" deploy/build-site.sh

# Content hash of the site, ignoring the generation timestamp in meta.json.
HASH=$( { (cd build/site && find . -type f ! -name meta.json -print0 | sort -z | xargs -0 sha256sum)
          python3 -c 'import json; m=json.load(open("build/site/data/meta.json")); m.pop("generated",None); print(json.dumps(m,sort_keys=True))'
        } | sha256sum | cut -c1-16)
LAST=$(cat data/.last_site_hash 2>/dev/null || true)
if [[ "$HASH" == "$LAST" && "${FORCE:-0}" != 1 ]]; then
  log "site unchanged ($HASH) — nothing to push"; exit 0
fi

# Without the buildx plugin, Docker 29 needs the (deprecated but working) legacy builder.
docker buildx version >/dev/null 2>&1 || export DOCKER_BUILDKIT=0
TAG=$(date -u +%Y%m%d-%H%M)
log "docker build $IMAGE:$TAG"
docker build -q -f deploy/Dockerfile -t "$IMAGE:latest" -t "$IMAGE:$TAG" .
log "docker push"
docker push -q "$IMAGE:$TAG"
docker push -q "$IMAGE:latest"
echo "$HASH" > data/.last_site_hash
log "done: $IMAGE:$TAG"
