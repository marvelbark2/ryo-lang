#!/usr/bin/env bash
# Two-box HTTP load harness — run on the CLIENT machine (Machine 1).
#
# Phase 1 finds the server's open-loop throughput ceiling (bombardier).
# Phase 2 measures latency at FIXED rates below that ceiling (wrk2), which is
# the only way to get a coordinated-omission-correct latency distribution.
# Driving wrk2 above the ceiling (e.g. -R 500000 at a ~95k/s server) just
# reports the generator's growing backlog as multi-second "latency" — useless.
#
# Usage:
#   ./bench.sh <SERVER_IP> [PORT] [LABEL] [ROUTE]
# Examples:
#   ./bench.sh 10.0.0.2 8080 ryo /json
#   ./bench.sh 10.0.0.2 8080 bun /json
#
# Requires: bombardier, wrk2 (binary may be named `wrk2` or `wrk`), awk, nproc.
set -euo pipefail

SERVER="${1:?usage: bench.sh <SERVER_IP> [PORT] [LABEL] [ROUTE]}"
PORT="${2:-8080}"
LABEL="${3:-run}"
ROUTE="${4:-/json}"
URL="http://${SERVER}:${PORT}${ROUTE}"

THREADS="$(nproc)"                 # one generator thread per client core
SWEEP_CONNS=(32 64 128 256 512)    # connection levels for the ceiling sweep
SWEEP_DUR="${SWEEP_DUR:-15s}"
LAT_CONNS="${LAT_CONNS:-128}"      # connections for the fixed-rate latency runs
LAT_DUR="${LAT_DUR:-30s}"
HDR=(-H 'Accept: application/json')

WRK2_BIN="$(command -v wrk2 || command -v wrk || true)"
[ -n "$WRK2_BIN" ] || { echo "error: wrk2 (or wrk) not found on PATH"; exit 1; }
command -v bombardier >/dev/null || { echo "error: bombardier not found on PATH"; exit 1; }

STAMP="$(date +%Y%m%d_%H%M%S)"
OUT="results_${LABEL}_${STAMP}"
mkdir -p "$OUT"

echo "== target $URL | client threads $THREADS | out $OUT/ =="
echo "   tip: while this runs, SSH to the server and watch CPU (htop/mpstat)."
echo "        At the ceiling the server should be ~100% on all cores; if it"
echo "        isn't and throughput plateaued, the client/network is the limit."

# ---- warmup (discarded) ----
echo "== warmup 5s =="
bombardier -c 64 -d 5s "${HDR[@]}" "$URL" >/dev/null 2>&1 || true

# ---- Phase 1: open-loop ceiling sweep ----
echo "== Phase 1: ceiling sweep (bombardier, open-loop) =="
PEAK=0; PEAK_C=0
printf "  %-8s %14s\n" "conns" "reqs/sec"
for C in "${SWEEP_CONNS[@]}"; do
  f="$OUT/sweep_c${C}.txt"
  bombardier -c "$C" -d "$SWEEP_DUR" -l "${HDR[@]}" "$URL" >"$f" 2>&1 || true
  RPS="$(awk '/^[[:space:]]*Reqs\/sec/{print $2; exit}' "$f")"; RPS="${RPS:-0}"
  printf "  %-8s %14s\n" "$C" "$RPS"
  if awk -v a="$RPS" -v b="$PEAK" 'BEGIN{exit !(a>b)}'; then PEAK="$RPS"; PEAK_C="$C"; fi
done
echo "  -- ceiling ~= ${PEAK} req/s (at -c ${PEAK_C})"

# ---- Phase 2: fixed-rate latency below the ceiling ----
RATE70="$(awk -v p="$PEAK" 'BEGIN{printf "%d", p*0.70}')"
RATE85="$(awk -v p="$PEAK" 'BEGIN{printf "%d", p*0.85}')"
echo "== Phase 2: latency @ fixed rate (wrk2) | -c ${LAT_CONNS} -t ${THREADS} -d ${LAT_DUR} =="
for R in "$RATE70" "$RATE85"; do
  if [ "${R:-0}" -le 0 ]; then echo "  (skipping rate 0 — no ceiling found)"; continue; fi
  f="$OUT/latency_R${R}.txt"
  echo "  -- target ${R} req/s (~$([ "$R" = "$RATE70" ] && echo 70 || echo 85)% of ceiling)"
  "$WRK2_BIN" -t "$THREADS" -c "$LAT_CONNS" -R "$R" -d "$LAT_DUR" \
      --latency "${HDR[@]}" "$URL" >"$f" 2>&1 || true
  DELIV="$(awk -F: '/Requests\/sec/{gsub(/ /,"",$2); print $2}' "$f")"
  P50="$(awk '/ 50\.000%/{print $2; exit}' "$f")"
  P99="$(awk '/ 99\.000%/{print $2; exit}' "$f")"
  P999="$(awk '/ 99\.900%/{print $2; exit}' "$f")"
  printf "     delivered=%-10s p50=%-9s p99=%-9s p99.9=%-9s\n" \
      "${DELIV:-?}" "${P50:-?}" "${P99:-?}" "${P999:-?}"
  # sanity: did wrk2 keep up? if delivered << target, the server can't sustain
  # this rate and the latency below is backlog, not service time.
  awk -v d="${DELIV:-0}" -v r="$R" 'BEGIN{
    if (d>0 && d < r*0.9) printf "     WARN: delivered %.0f << target %d — server saturated; treat latency as overload.\n", d, r
  }'
done

echo "== done. full outputs saved in $OUT/ =="
