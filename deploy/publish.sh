#!/usr/bin/env bash
# Publish the website from the current DB: fact-check page data → export + assemble site → build
# and push the image to GHCR, only when the site content changed. Runs after every night run
# (btvocab-publish.service, started by `night run`) and at the end of the daily update.sh.
# No fetching, no LLM calls. Serialised with a lock, so update and publish never overlap.
set -euo pipefail
cd "$(dirname "$0")/.."
IMAGE=${BTVOCAB_IMAGE:-ghcr.io/itssebis/btvocab-site}
SITE_WPS=${BTVOCAB_SITE_WPS:-1-21}
BIN=${BTVOCAB_BIN:-./target/release/btvocab}
log() { echo "[$(date -Is)] $*"; }

exec 9>data/.publish.lock
flock 9

# Fact-check page: extractions, checks (fetches cited sources of new checks, cached), human reviews, run costs.
log "fact-check page"; "$BIN" night page || log "night page failed — site keeps the previous fact-check data"
log "export + assemble site"; BTVOCAB_BIN="$BIN" BTVOCAB_WPS="$SITE_WPS" deploy/build-site.sh

# Content hash of the site and the image config, ignoring generation timestamps (meta.json, factcheck.json "generated").
HASH=$( { (cd build/site && find . -type f ! -name meta.json ! -name factcheck.json -print0 | sort -z | xargs -0 sha256sum)
          sha256sum deploy/nginx.conf deploy/Dockerfile
          python3 -c 'import json; m=json.load(open("build/site/data/meta.json")); m.pop("generated",None); print(json.dumps(m,sort_keys=True))'
          [[ -f build/site/data/factcheck.json ]] && python3 -c 'import json; m=json.load(open("build/site/data/factcheck.json")); m.pop("generated",None); print(json.dumps(m,sort_keys=True))'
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
