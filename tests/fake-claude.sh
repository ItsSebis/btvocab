#!/usr/bin/env bash
# Fake `claude` CLI for tests. Point BTVOCAB_CLAUDE_BIN at this file.
# FAKE_CLAUDE_MODE: ok (default) | limit | limit-text | bad-json | error | slow
# FAKE_CLAUDE_OUTPUT: structured_output as a JSON value (ok, slow); default {"claims":[]}
# FAKE_CLAUDE_COST:   total_cost_usd (ok, slow); default 0.0123
# FAKE_CLAUDE_SLEEP:  seconds to sleep in slow mode; default 5
# FAKE_CLAUDE_LOG:    if set, each invocation's args are appended to this file, one line each
set -eu

if [ -n "${FAKE_CLAUDE_LOG:-}" ]; then
  printf '%s\n' "$*" >>"$FAKE_CLAUDE_LOG"
fi

if [ "${1:-}" = "--version" ]; then
  echo "9.9.9 (Claude Code)"
  exit 0
fi

# Discard the user prompt that btvocab writes to stdin.
cat >/dev/null

ok_json() {
  OUT="${FAKE_CLAUDE_OUTPUT:-}"
  [ -n "$OUT" ] || OUT='{"claims":[]}'
  COST="${FAKE_CLAUDE_COST:-}"
  [ -n "$COST" ] || COST="0.0123"
  cat <<JSON
{"type":"result","subtype":"success","is_error":false,"result":"done","structured_output":$OUT,"num_turns":1,"total_cost_usd":$COST,"usage":{"input_tokens":100,"cache_creation_input_tokens":20,"cache_read_input_tokens":30,"output_tokens":50},"modelUsage":{"claude-haiku-5-5":{}}}
JSON
}

case "${FAKE_CLAUDE_MODE:-ok}" in
  ok)
    ok_json
    ;;
  slow)
    sleep "${FAKE_CLAUDE_SLEEP:-5}"
    ok_json
    ;;
  limit)
    cat <<'JSON'
{"type":"result","subtype":"success","is_error":true,"result":"You've hit your 5-hour limit · resets 11:10am (UTC)","num_turns":1,"total_cost_usd":0,"usage":{"input_tokens":0,"cache_creation_input_tokens":0,"cache_read_input_tokens":0,"output_tokens":0},"modelUsage":{}}
JSON
    ;;
  limit-text)
    echo "You've hit your 5-hour limit · resets 3am (Europe/Berlin)"
    exit 1
    ;;
  bad-json)
    echo "not json"
    exit 1
    ;;
  error)
    cat <<'JSON'
{"type":"result","subtype":"success","is_error":true,"result":"Some other API error","num_turns":1,"total_cost_usd":0,"usage":{"input_tokens":0,"cache_creation_input_tokens":0,"cache_read_input_tokens":0,"output_tokens":0},"modelUsage":{}}
JSON
    ;;
  *)
    echo "fake-claude: unknown FAKE_CLAUDE_MODE=${FAKE_CLAUDE_MODE}" >&2
    exit 2
    ;;
esac
