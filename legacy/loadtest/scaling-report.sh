#!/usr/bin/env bash
# Aggregate scale.sh result folders into a per-framework scaling table.
# Run from the directory holding the results_scale_*/ folders.
#
# Usage: ./scaling-report.sh [LABEL]
#   LABEL filters to one framework (e.g. ryo). Omit to report all.
#
# "efficiency" = per-core throughput vs the smallest-core run of the same label.
# 100% = perfect linear scaling; a drop is where a shared bottleneck appears.
set -euo pipefail

FILTER="${1:-}"

shopt -s nullglob
rows=()
for f in results_scale_*/summary.txt; do
  label=$(awk -F= '/^label=/{print $2}' "$f")
  [ -z "$FILTER" ] || [ "$label" = "$FILTER" ] || continue
  cores=$(awk -F= '/^cores=/{print $2}' "$f")
  ceil=$(awk -F= '/^ceiling=/{print $2}' "$f")
  pc=$(awk -F= '/^per_core=/{print $2}' "$f")
  busy=$(awk -F= '/^server_busy=/{print $2}' "$f")
  rows+=("$label|$cores|$ceil|$pc|${busy:-NA}")
done

[ ${#rows[@]} -gt 0 ] || { echo "no results_scale_*/summary.txt found here"; exit 1; }

printf '%s\n' "${rows[@]}" | sort -t'|' -k1,1 -k2,2n | awk -F'|' '
  BEGIN { printf "%-12s %-6s %-14s %-12s %-12s %-10s\n", "framework","cores","ceiling(r/s)","per-core","efficiency","srv-cpu%" }
  {
    label=$1; cores=$2; ceil=$3; pc=$4; busy=$5
    if (label != prev) { base[label]=pc; prev=label }     # baseline = smallest cores seen
    eff = (base[label]>0) ? pc/base[label]*100 : 0
    note = ""
    if (busy != "NA" && busy+0 < 80) note="  <-- server idle: rig-bound, not real"
    printf "%-12s %-6s %-14s %-12s %-11s %-10s%s\n", label, cores, ceil, pc, sprintf("%.0f%%", eff), busy, note
  }
'
echo
echo "Read it: per-core flat (efficiency ~100%) = linear scaling. A falling"
echo "efficiency column is where a shared bottleneck bites — but only trust rows"
echo "where srv-cpu% is high (~100). Low srv-cpu% means the client/network capped"
echo "you, so that ceiling is the rig, not the server: grow the client and retry."
