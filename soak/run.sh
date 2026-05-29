#!/bin/sh
set -eu

# Convenience wrapper for the soak test.
# Usage:
#   ./soak/run.sh              # 24h full run
#   ./soak/run.sh 3600         # 1h
#   ./soak/run.sh 600          # 10min smoke

DURATION="${1:-86400}"
DIR="$(cd "$(dirname "$0")" && pwd)"

echo "┌─────────────────────────────────────────────┐"
echo "│ Ryo Soak Test                               │"
echo "│ Duration: ${DURATION}s ($(echo "$DURATION / 3600" | bc)h $(echo "$DURATION % 3600 / 60" | bc)m)  │"
echo "│ Load: 4 threads, 50 connections (sustained) │"
echo "│       2 threads, 200 connections (burst/30m)│"
echo "└─────────────────────────────────────────────┘"
echo ""

# Clean previous data
rm -rf "$DIR/data"
mkdir -p "$DIR/data"

# Build and run
cd "$DIR"
DURATION="$DURATION" docker compose up --build -d

echo ""
echo "Soak test running in background."
echo ""
echo "  Monitor:  docker compose -f soak/docker-compose.yml logs -f"
echo "  Stats:    docker stats"
echo "  Stop:     docker compose -f soak/docker-compose.yml down"
echo "  Report:   docker compose -f soak/docker-compose.yml --profile report run --rm report"
echo ""
echo "  Metrics:  tail -f soak/data/metrics.csv"
