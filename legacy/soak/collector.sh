#!/bin/sh
set -eu

# Collects metrics from the ryo container every INTERVAL seconds.
# Writes CSV to /data/metrics.csv for post-run analysis.

CONTAINER="${RYO_CONTAINER:-ryo-soak-server-1}"
INTERVAL="${COLLECT_INTERVAL:-10}"
OUTPUT="/data/metrics.csv"

echo "timestamp,rss_kb,vsz_kb,cpu_pct,threads,fds,uptime_s" > "$OUTPUT"

START=$(date +%s)

while true; do
  NOW=$(date +%s)
  ELAPSED=$((NOW - START))

  # Read from /proc inside the container via docker stats + exec
  # Using cgroup v2 memory stats
  MEM_CURRENT=$(cat /sys/fs/cgroup/memory.current 2>/dev/null || echo 0)
  RSS_KB=$((MEM_CURRENT / 1024))

  # CPU from cgroup
  CPU_USAGE=$(cat /sys/fs/cgroup/cpu.stat 2>/dev/null | grep usage_usec | awk '{print $2}')
  CPU_PCT=${CPU_USAGE:-0}

  # Process stats from /proc/1 (PID 1 in container = ryo)
  if [ -f /proc/1/status ]; then
    THREADS=$(grep Threads /proc/1/status | awk '{print $2}')
    VSZ_KB=$(grep VmSize /proc/1/status | awk '{print $2}')
    FDS=$(ls /proc/1/fd 2>/dev/null | wc -l)
  else
    THREADS=0
    VSZ_KB=0
    FDS=0
  fi

  echo "${ELAPSED},${RSS_KB},${VSZ_KB:-0},${CPU_PCT},${THREADS},${FDS},${ELAPSED}" >> "$OUTPUT"

  sleep "$INTERVAL"
done
