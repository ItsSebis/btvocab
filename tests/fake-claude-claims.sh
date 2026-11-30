#!/bin/bash
# Fake `claude -p` for unit tests: ignores args, reads stdin, prints a canned CLI JSON result.
# FAKE_OUTPUT = the structured_output JSON; FAKE_RAW = print this line verbatim instead.
cat > /dev/null
if [ -n "$FAKE_RAW" ]; then
  printf '%s\n' "$FAKE_RAW"
else
  printf '{"type":"result","subtype":"success","is_error":false,"result":"","structured_output":%s,"num_turns":1,"total_cost_usd":0.01,"usage":{"input_tokens":10,"output_tokens":5},"modelUsage":{"m":{}}}\n' "$FAKE_OUTPUT"
fi
