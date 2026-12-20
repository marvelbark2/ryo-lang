#!/usr/bin/env bash
# Regression benchmark gate (roadmap #58).
#
# Workflow:
#   1. Developer runs `cargo bench --bench regression -- --save-baseline main`
#      on a trusted commit. The resulting baseline lives under
#      `target/criterion/*/main`. Upload it as a CI artifact.
#   2. This script downloads the baseline, runs the benches, and
#      invokes `critcmp` to compare. Any bench that regresses by more
#      than $MAX_REGRESSION_PCT (default 10 %) fails the job.
#
# Locally:
#     cargo bench --bench regression -- --save-baseline main
#     # later, after changes:
#     ./scripts/check_bench_regression.sh
set -euo pipefail

MAX_REGRESSION_PCT=${MAX_REGRESSION_PCT:-10}
BASELINE=${BASELINE:-main}

if ! command -v critcmp >/dev/null 2>&1; then
    echo "==> installing critcmp"
    cargo install critcmp --locked
fi

echo "==> running regression bench"
cargo bench --bench regression -- --save-baseline pr >/dev/null

echo "==> comparing 'pr' against baseline '$BASELINE'"
if ! critcmp "$BASELINE" pr > /tmp/critcmp.txt 2>&1; then
    echo "critcmp failed:"
    cat /tmp/critcmp.txt
    exit 1
fi
cat /tmp/critcmp.txt

# Parse output: critcmp prints "-N.N%" / "+N.N%" in the "ratio" column.
# Any line where the "pr" time is more than MAX_REGRESSION_PCT slower
# than the baseline counts as a regression.
awk -v max="$MAX_REGRESSION_PCT" '
  /^group.*baseline|^-+/ { next }
  $0 ~ /^[[:space:]]*[a-zA-Z]/ && NF >= 5 {
    # critcmp table columns: group  pr_time pr_thrpt  baseline_time ...
    # We rely on the simpler `critcmp a b` summary which prints a
    # "diff" percentage. Anything above threshold → fail.
    line=$0
    if (match(line, /[+-][0-9.]+%/)) {
      pct = substr(line, RSTART, RLENGTH)
      gsub(/[+%]/, "", pct)
      if (pct+0 > max+0) {
        printf("REGRESSION: %s\n", line)
        bad=1
      }
    }
  }
  END { exit bad }
' /tmp/critcmp.txt

echo "OK: no bench regression exceeded ${MAX_REGRESSION_PCT}%"
