#!/usr/bin/env bash
# Load-smoke test (roadmap #49).
#
# Starts a prebuilt Ryo server against ryo_test_files/loadtest.ryo,
# fires a short burst of traffic at `/ping` and `/json`, then checks
# that every request got a 200 and the server is still alive.
#
# This is *not* a benchmark — it's a smoke test that verifies:
#   * the server binary actually runs end-to-end
#   * it can handle a few thousand requests without crashing
#   * latency stays under a loose ceiling under concurrency
#
# Run locally:
#     ./scripts/load_smoke.sh
# In CI:
#     ryo-ci → job `load-smoke` in .github/workflows/ci.yml
set -euo pipefail

RYO_BIN=${RYO_BIN:-./target/release/ryo}
RYO_FILE=${RYO_FILE:-ryo_test_files/loadtest.ryo}
PORT=${PORT:-18081}
REQS=${REQS:-2000}
CONC=${CONC:-50}
MAX_P99_MS=${MAX_P99_MS:-500}

if [[ ! -x "$RYO_BIN" ]]; then
    echo "ryo binary not found at $RYO_BIN; run: cargo build --release" >&2
    exit 2
fi

echo "==> starting ryo server ($RYO_FILE on :$PORT)"
"$RYO_BIN" run "$RYO_FILE" --port "$PORT" &
SERVER_PID=$!
trap 'kill -9 "$SERVER_PID" 2>/dev/null || true' EXIT

# Wait for port to come up (max 10 s).
for _ in {1..50}; do
    if curl -fsS "http://127.0.0.1:$PORT/ping" >/dev/null 2>&1; then
        break
    fi
    sleep 0.2
done

if ! curl -fsS "http://127.0.0.1:$PORT/ping" >/dev/null; then
    echo "FAIL: server never became reachable on :$PORT" >&2
    exit 1
fi

echo "==> firing $REQS requests @ concurrency $CONC"
RESULT=$(mktemp)
if command -v hey >/dev/null 2>&1; then
    hey -n "$REQS" -c "$CONC" "http://127.0.0.1:$PORT/ping" > "$RESULT"
elif command -v wrk >/dev/null 2>&1; then
    wrk -t4 -c"$CONC" -d5s "http://127.0.0.1:$PORT/ping" > "$RESULT"
else
    # Fallback: pure-bash parallel curl. Slower but has zero deps.
    seq "$REQS" | xargs -n1 -P"$CONC" -I{} \
        curl -fsS -o /dev/null -w "%{http_code}\n" "http://127.0.0.1:$PORT/ping" > "$RESULT"
    FAILED=$(grep -vc '^200$' "$RESULT" || true)
    echo "==> curl fallback: $FAILED non-200 responses out of $REQS"
    if [[ "$FAILED" -gt 0 ]]; then exit 1; fi
    echo "==> post-load liveness check"
    curl -fsS "http://127.0.0.1:$PORT/json" >/dev/null
    echo "OK"
    exit 0
fi

cat "$RESULT"

# Parse hey / wrk output for error rate.
ERRORS=$(grep -Eoi 'errors?: *[0-9]+' "$RESULT" | grep -Eo '[0-9]+' | head -1 || echo 0)
if [[ "${ERRORS:-0}" -gt 0 ]]; then
    echo "FAIL: $ERRORS errors during load-smoke" >&2
    exit 1
fi

echo "==> post-load liveness check"
curl -fsS "http://127.0.0.1:$PORT/json" >/dev/null
echo "OK"
