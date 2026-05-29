#!/bin/sh
set -eu

# Post-soak analysis: reads /data/metrics.csv and prints a summary.
# Exits non-zero if thresholds are breached.

CSV="/data/metrics.csv"
MAX_RSS_GROWTH_PCT="${MAX_RSS_GROWTH_PCT:-25}"
MAX_FD_GROWTH="${MAX_FD_GROWTH:-50}"
SERVER_URL="${SERVER_URL:-http://server:8080}"

if [ ! -f "$CSV" ]; then
  echo "FAIL: no metrics file found at $CSV"
  exit 1
fi

LINES=$(wc -l < "$CSV")
if [ "$LINES" -lt 10 ]; then
  echo "FAIL: too few samples (${LINES} lines)"
  exit 1
fi

# Extract first and last RSS values (skip header)
FIRST_RSS=$(sed -n '2p' "$CSV" | cut -d',' -f2)
LAST_RSS=$(tail -1 "$CSV" | cut -d',' -f2)

# Extract first and last FD counts
FIRST_FD=$(sed -n '2p' "$CSV" | cut -d',' -f6)
LAST_FD=$(tail -1 "$CSV" | cut -d',' -f6)

# Peak RSS
PEAK_RSS=$(tail -n +2 "$CSV" | cut -d',' -f2 | sort -n | tail -1)

# Peak threads
PEAK_THREADS=$(tail -n +2 "$CSV" | cut -d',' -f5 | sort -n | tail -1)

# Duration
DURATION=$(tail -1 "$CSV" | cut -d',' -f1)

echo "╔══════════════════════════════════════════════════════════════╗"
echo "║                    SOAK TEST REPORT                         ║"
echo "╠══════════════════════════════════════════════════════════════╣"
echo "║ Duration:        $(printf '%6d' $DURATION)s ($(printf '%4d' $((DURATION / 3600)))h $(printf '%2d' $(((DURATION % 3600) / 60)))m)"
echo "║ Samples:         $(printf '%6d' $((LINES - 1)))"
echo "╠══════════════════════════════════════════════════════════════╣"
echo "║ RSS (start):     $(printf '%6d' $FIRST_RSS) KB"
echo "║ RSS (end):       $(printf '%6d' $LAST_RSS) KB"
echo "║ RSS (peak):      $(printf '%6d' $PEAK_RSS) KB"
echo "║ FDs (start):     $(printf '%6d' $FIRST_FD)"
echo "║ FDs (end):       $(printf '%6d' $LAST_FD)"
echo "║ Peak threads:    $(printf '%6d' $PEAK_THREADS)"
echo "╠══════════════════════════════════════════════════════════════╣"

# RSS growth check
if [ "$FIRST_RSS" -gt 0 ]; then
  RSS_GROWTH=$(( (LAST_RSS - FIRST_RSS) * 100 / FIRST_RSS ))
else
  RSS_GROWTH=0
fi

# FD growth check
FD_GROWTH=$((LAST_FD - FIRST_FD))

PASS=true

if [ "$RSS_GROWTH" -gt "$MAX_RSS_GROWTH_PCT" ]; then
  echo "║ ✗ FAIL RSS grew ${RSS_GROWTH}% (max ${MAX_RSS_GROWTH_PCT}%)"
  PASS=false
else
  echo "║ ✓ PASS RSS grew ${RSS_GROWTH}% (max ${MAX_RSS_GROWTH_PCT}%)"
fi

if [ "$FD_GROWTH" -gt "$MAX_FD_GROWTH" ]; then
  echo "║ ✗ FAIL FDs grew by ${FD_GROWTH} (max ${MAX_FD_GROWTH})"
  PASS=false
else
  echo "║ ✓ PASS FDs grew by ${FD_GROWTH} (max ${MAX_FD_GROWTH})"
fi

# Liveness check
echo "╠══════════════════════════════════════════════════════════════╣"
if wget -q -O /dev/null --timeout=5 "${SERVER_URL}/ping" 2>/dev/null; then
  echo "║ ✓ PASS server still responsive on /ping"
else
  echo "║ ✗ FAIL server not responding on /ping"
  PASS=false
fi

echo "╚══════════════════════════════════════════════════════════════╝"

if [ "$PASS" = "false" ]; then
  echo ""
  echo "SOAK TEST FAILED — see above for details."
  exit 1
fi

echo ""
echo "SOAK TEST PASSED"
