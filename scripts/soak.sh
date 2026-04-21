#!/usr/bin/env bash
# 24-hour soak test (roadmap #48).
#
# Runs a Ryo server under sustained traffic for $DURATION seconds
# while sampling RSS and open FD counts every $SAMPLE_INTERVAL
# seconds. Fails if RSS grows by more than $MAX_RSS_GROWTH_PCT or
# open-FD count grows by more than $MAX_FD_GROWTH between the first
# and last sample.
#
# Design:
#   - Load starts BEFORE the warmup window so the baseline sample is
#     taken under steady-state traffic, not at cold-start.
#   - Concurrency is bounded: MAX_WORKERS sequential-request loops run
#     in parallel, each completing one curl before starting the next.
#     This prevents unbounded curl-process accumulation.
#   - Non-2xx responses (including 429) are counted and reported.
#     Any 429 fails the run — it means the load exceeded the rate
#     limit and the measurement is not a valid soak.
#   - Cleanup kills the entire load process tree, not just the shell.
#
# Not wired into CI — soak is a release-gate manual run.
#
#     DURATION=600 ./scripts/soak.sh   # 10 min dry-run
set -euo pipefail

RYO_BIN=${RYO_BIN:-./target/release/ryo}
RYO_FILE=${RYO_FILE:-ryo_test_files/loadtest.ryo}
PORT=${PORT:-18082}
DURATION=${DURATION:-86400}            # 24 h default
SAMPLE_INTERVAL=${SAMPLE_INTERVAL:-60}
WARMUP=${WARMUP:-60}
MAX_RSS_GROWTH_PCT=${MAX_RSS_GROWTH_PCT:-25}
MAX_FD_GROWTH=${MAX_FD_GROWTH:-50}
# Parallel workers: each sends sequential requests (bounded concurrency).
# 8 workers keeps the server under moderate steady-state load locally.
MAX_WORKERS=${MAX_WORKERS:-8}
# Fail if any 429 is observed (means load exceeded rate limit → invalid run).
MAX_RATE_LIMITED=${MAX_RATE_LIMITED:-0}

if [[ ! -x "$RYO_BIN" ]]; then
    echo "ryo binary not found at $RYO_BIN; run: cargo build --release" >&2
    exit 2
fi

echo "==> starting ryo server ($RYO_FILE on :$PORT)"
"$RYO_BIN" run "$RYO_FILE" --port "$PORT" &
SERVER_PID=$!

COUNTER_DIR=$(mktemp -d)
LOAD_PID=""

cleanup() {
    kill -TERM "$SERVER_PID" 2>/dev/null || true
    # Kill the entire load process tree so curl grandchildren are reaped too.
    if [[ -n "$LOAD_PID" ]]; then
        pkill -TERM -P "$LOAD_PID" 2>/dev/null || true
        kill -TERM "$LOAD_PID" 2>/dev/null || true
    fi
    rm -rf "$COUNTER_DIR"
}
trap cleanup EXIT

# Wait for server to bind.
for _ in {1..50}; do
    if curl -fsS "http://127.0.0.1:$PORT/ping" >/dev/null 2>&1; then
        break
    fi
    sleep 0.2
done

# ── Bounded load workers ──────────────────────────────────────────────────────
# Each worker loops through its assigned URL sequentially, recording the HTTP
# status code to a per-worker file.  Concurrency is capped at MAX_WORKERS
# live connections at any moment (no fire-and-forget background spawning).
URLs=(
    "http://127.0.0.1:$PORT/ping"
    "http://127.0.0.1:$PORT/json"
    "http://127.0.0.1:$PORT/echo?name=soak&n=5"
)

worker() {
    local idx=$1
    local url_count=${#URLs[@]}
    local url="${URLs[$((idx % url_count))]}"
    local status_file="$COUNTER_DIR/worker_${idx}.log"
    while true; do
        local code
        code=$(curl -s -o /dev/null -w "%{http_code}" "$url" 2>/dev/null) || code="000"
        echo "$code" >> "$status_file"
    done
}

# Start all workers inside a subshell so pkill -P $LOAD_PID reaps them all.
(
    for (( i=0; i<MAX_WORKERS; i++ )); do
        worker "$i" &
    done
    wait
) &
LOAD_PID=$!

# ── Warmup under load ─────────────────────────────────────────────────────────
# Load is already running.  Let the server (and allocator) reach steady state
# before recording the baseline RSS/FD sample.
echo "==> warmup ${WARMUP}s (load running; baseline taken at end of warmup)"
sleep "$WARMUP"

sample() {
    # RSS in kB — measured for the ryo process only via ps (not getrusage,
    # which returns peak on macOS).
    local rss
    rss=$(ps -o rss= -p "$SERVER_PID" 2>/dev/null | tr -d ' ')
    local fds
    if [[ -d "/proc/$SERVER_PID/fd" ]]; then
        fds=$(ls "/proc/$SERVER_PID/fd" 2>/dev/null | wc -l | tr -d ' ')
    elif command -v lsof >/dev/null 2>&1; then
        fds=$(lsof -p "$SERVER_PID" 2>/dev/null | wc -l | tr -d ' ')
    else
        fds=0
    fi
    echo "$(date -u +%s) rss_kb=${rss:-0} fds=${fds:-0}"
}

LOG=$(mktemp)
echo "==> sampling every ${SAMPLE_INTERVAL}s for ${DURATION}s to $LOG"

START=$(date +%s)
FIRST=$(sample); echo "$FIRST" >> "$LOG"; echo "$FIRST"
FIRST_RSS=$(echo "$FIRST" | grep -Eo 'rss_kb=[0-9]+' | cut -d= -f2)
FIRST_FDS=$(echo "$FIRST" | grep -Eo 'fds=[0-9]+' | cut -d= -f2)
LAST="$FIRST"

if (( FIRST_RSS == 0 )); then
    echo "FAIL: could not read initial RSS — server may have died during warmup" >&2
    exit 1
fi

while true; do
    now=$(date +%s)
    elapsed=$((now - START))
    if (( elapsed >= DURATION )); then break; fi
    sleep "$SAMPLE_INTERVAL"
    # Abort early if the server process has died.
    if ! kill -0 "$SERVER_PID" 2>/dev/null; then
        echo "FAIL: server process died during soak" >&2
        exit 1
    fi
    LAST=$(sample); echo "$LAST" >> "$LOG"; echo "$LAST"
done

LAST_RSS=$(echo "$LAST" | grep -Eo 'rss_kb=[0-9]+' | cut -d= -f2)
LAST_FDS=$(echo "$LAST" | grep -Eo 'fds=[0-9]+' | cut -d= -f2)

# ── Status-code summary ───────────────────────────────────────────────────────
total_reqs=0; bad_reqs=0; rate_limited=0
for f in "$COUNTER_DIR"/worker_*.log; do
    [[ -f "$f" ]] || continue
    count=$(wc -l < "$f" | tr -d ' ')
    total_reqs=$((total_reqs + count))
    bad=$(grep -vc '^2' "$f" 2>/dev/null || true)
    rl=$(grep -c '^429' "$f" 2>/dev/null || true)
    bad_reqs=$((bad_reqs + bad))
    rate_limited=$((rate_limited + rl))
done

echo
echo "==> samples:"
cat "$LOG"
echo
echo "Requests sent:  $total_reqs"
echo "Non-2xx:        $bad_reqs"
echo "429 (rate lim): $rate_limited"
echo

RSS_GROWTH_PCT=$(( (LAST_RSS - FIRST_RSS) * 100 / FIRST_RSS ))
FD_GROWTH=$(( LAST_FDS - FIRST_FDS ))

echo "first sample: rss=${FIRST_RSS} kB  fds=${FIRST_FDS}"
echo "last sample:  rss=${LAST_RSS} kB  fds=${LAST_FDS}"
echo "Δ rss:        ${RSS_GROWTH_PCT}%  (limit ${MAX_RSS_GROWTH_PCT}%)"
echo "Δ fds:        ${FD_GROWTH}       (limit ${MAX_FD_GROWTH})"

FAILED=0
if (( RSS_GROWTH_PCT > MAX_RSS_GROWTH_PCT )); then
    echo "FAIL: RSS grew ${RSS_GROWTH_PCT}%" >&2
    FAILED=1
fi
if (( FD_GROWTH > MAX_FD_GROWTH )); then
    echo "FAIL: FD count grew by $FD_GROWTH" >&2
    FAILED=1
fi
if (( rate_limited > MAX_RATE_LIMITED )); then
    echo "FAIL: ${rate_limited} 429 responses — load exceeded rate limit; run is invalid" >&2
    echo "      Lower MAX_WORKERS or raise MAX_RATE_LIMITED to suppress" >&2
    FAILED=1
fi
(( FAILED )) && exit 1
echo "PASS"
