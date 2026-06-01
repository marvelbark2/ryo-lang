#!/usr/bin/env bash
# Multi-core scaling harness — run on the CLIENT (load generator).
#
# Measures the server's throughput ceiling and PER-CORE efficiency at one
# server core count, and (optionally) samples the server's CPU so you can tell
# whether the ceiling is the SERVER (CPU pegged = real, good) or the RIG (server
# idle = client/network is the wall, number is meaningless for scaling).
#
# Run it once per server instance size (2, 4, 8, 16, 36 cores) against the same
# framework, then feed the result folders to scaling-report.sh.
#
# Usage:
#   ./scale.sh <SERVER_IP> <SERVER_CORES> [PORT] [LABEL] [ROUTE]
# Env:
#   SERVER_SSH=user@host   also capture server CPU via mpstat (needs sysstat on
#                          the server) — this is how you prove server-bound.
#   SWEEP_CONNS="..."      override the connection sweep.
# Example:
#   SERVER_SSH=ubuntu@10.0.0.2 ./scale.sh 10.0.0.2 8 8080 ryo /json
set -euo pipefail

SERVER="${1:?usage: scale.sh <SERVER_IP> <SERVER_CORES> [PORT] [LABEL] [ROUTE]}"
CORES="${2:?need the server core count for per-core math}"
PORT="${3:-8080}"
LABEL="${4:-scale}"
ROUTE="${5:-/json}"
URL="http://${SERVER}:${PORT}${ROUTE}"

THREADS="$(nproc)"                              # one generator thread per client core
# Concurrency must rise with server cores to saturate them. Wide sweep; we take
# the peak, so over-shooting just costs a little time.
SWEEP_CONNS="${SWEEP_CONNS:-64 128 256 512 1024 2048}"
SWEEP_DUR="${SWEEP_DUR:-15s}"
LAT_DUR="${LAT_DUR:-30s}"
LAT_CONNS="${LAT_CONNS:-$(( CORES * 64 ))}"     # ~64 conns/core for the latency runs
HDR=(-H 'Accept: application/json')

WRK2_BIN="$(command -v wrk2 || command -v wrk || true)"
command -v bombardier >/dev/null || { echo "error: bombardier not on PATH"; exit 1; }
[ -n "$WRK2_BIN" ] || { echo "error: wrk2/wrk not on PATH"; exit 1; }

STAMP="$(date +%Y%m%d_%H%M%S)"
OUT="results_scale_${LABEL}_${CORES}core_${STAMP}"
mkdir -p "$OUT"
echo "== $URL | server ${CORES} cores | client ${THREADS} threads | out $OUT/ =="

# ── optional: server CPU capture (the bottleneck oracle) ──
CPU_PID=""
if [ -n "${SERVER_SSH:-}" ]; then
  echo "== sampling server CPU via $SERVER_SSH (mpstat 1) =="
  ssh -o StrictHostKeyChecking=no -o BatchMode=yes "$SERVER_SSH" \
      "mpstat 1 600" >"$OUT/server_cpu.txt" 2>/dev/null &
  CPU_PID=$!
fi

echo "== warmup 8s =="
bombardier -c 128 -d 8s "${HDR[@]}" "$URL" >/dev/null 2>&1 || true

echo "== Phase 1: ceiling sweep =="
PEAK=0; PEAK_C=0
printf "  %-8s %14s %14s\n" "conns" "reqs/sec" "per-core"
for C in $SWEEP_CONNS; do
  f="$OUT/sweep_c${C}.txt"
  bombardier -c "$C" -d "$SWEEP_DUR" -l "${HDR[@]}" "$URL" >"$f" 2>&1 || true
  RPS="$(awk '/^[[:space:]]*Reqs\/sec/{print $2; exit}' "$f")"; RPS="${RPS:-0}"
  PC="$(awk -v r="$RPS" -v c="$CORES" 'BEGIN{printf "%.0f", r/c}')"
  printf "  %-8s %14s %14s\n" "$C" "$RPS" "$PC"
  if awk -v a="$RPS" -v b="$PEAK" 'BEGIN{exit !(a>b)}'; then PEAK="$RPS"; PEAK_C="$C"; fi
done
PEAKPC="$(awk -v r="$PEAK" -v c="$CORES" 'BEGIN{printf "%.0f", r/c}')"
echo "  -- ceiling ~= ${PEAK} req/s (-c ${PEAK_C})  |  ${PEAKPC} req/s per core"

echo "== Phase 2: latency @ 70% / 85% of ceiling (-c ${LAT_CONNS} -t ${THREADS}) =="
for pct in 70 85; do
  R="$(awk -v p="$PEAK" -v q="$pct" 'BEGIN{printf "%d", p*q/100}')"
  [ "${R:-0}" -gt 0 ] || continue
  f="$OUT/latency_${pct}pct_R${R}.txt"
  "$WRK2_BIN" -t "$THREADS" -c "$LAT_CONNS" -R "$R" -d "$LAT_DUR" \
      --latency "${HDR[@]}" "$URL" >"$f" 2>&1 || true
  DELIV="$(awk -F: '/Requests\/sec/{gsub(/ /,"",$2);print $2}' "$f")"
  P50="$(awk '/ 50\.000%/{print $2; exit}' "$f")"
  P99="$(awk '/ 99\.000%/{print $2; exit}' "$f")"
  printf "  %s%%: delivered=%-10s p50=%-9s p99=%-9s\n" "$pct" "${DELIV:-?}" "${P50:-?}" "${P99:-?}"
done

# ── stop CPU sampling and report the verdict ──
BUSY="?"
if [ -n "$CPU_PID" ]; then
  kill "$CPU_PID" 2>/dev/null || true
  BUSY="$(awk '/Average:/ && ($2=="all" || $3=="all"){print 100-$NF; exit}' "$OUT/server_cpu.txt" 2>/dev/null)"
  echo "  -- server avg CPU busy = ${BUSY:-?}%   (near 100 = SERVER-bound = real scaling number;"
  echo "                                          low = client/network is the wall, ceiling is the rig)"
fi

# ── machine-readable summary for scaling-report.sh ──
{
  echo "label=$LABEL"
  echo "cores=$CORES"
  echo "ceiling=$PEAK"
  echo "per_core=$PEAKPC"
  echo "server_busy=${BUSY:-NA}"
} > "$OUT/summary.txt"

echo "== done: $OUT/  (summary.txt written) =="
