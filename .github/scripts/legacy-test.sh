#!/usr/bin/env bash
# legacy-test.sh LEGACY_DIR: run the frozen 0.1 suite as it is run today
# (task T-G-05). Used by .github/workflows/legacy.yml; runs the same locally.
#
#   .github/scripts/legacy-test.sh legacy
#
# The suite is `cargo test --workspace --no-fail-fast` in legacy/, the command
# of the 0.1 baseline, plus --locked (which only asserts that legacy/Cargo.lock
# is current). Two facts of that suite are carried, not hidden:
#
# - It has known failures (the integrator's post-move baseline on macOS: 905
#   passed, 27 failed and 2 ignored in the binaries that finished, 22 targets
#   failed, cargo exit status 101), so this job is red until they are fixed in
#   0.1.x. Nothing here turns a failure into a pass.
# - The `stream_tests` binary has tests that loop forever on an infinite
#   stream. As in the integrator's baseline runs, a watchdog sends SIGTERM to
#   that binary once it has run for STREAM_TESTS_TIMEOUT seconds (default 180,
#   the integrator's value); cargo then records the binary as failed and goes
#   on with the others.
#
# CARGO_TARGET_DIR is respected when set; CI leaves it unset (legacy/target).

set -euo pipefail

legacy_dir=${1:?usage: legacy-test.sh LEGACY_DIR}
timeout_s=${STREAM_TESTS_TIMEOUT:-180}
cd "$legacy_dir"

state=$(mktemp -d)
log="$state/test.log"

# Matches the test binary itself (its path is the first word of the command
# line, e.g. .../deps/stream_tests-<hash> or .../out/stream_tests-<hash>), not
# rustc or cargo invocations that mention the name.
pattern='^[^ ]*/stream_tests-[0-9a-f]+( |$)'

# Keeps its state in a variable, not in files, and runs without `set -e`, so
# that nothing can stop it quietly while the suite runs.
watchdog() {
  set +e
  local seen="" pid now first entry
  while sleep 5; do
    now=$(date +%s)
    for pid in $(pgrep -f "$pattern"); do
      first=""
      for entry in $seen; do
        [ "${entry%%:*}" = "$pid" ] && first=${entry#*:}
      done
      if [ -z "$first" ]; then
        seen="$seen $pid:$now"
        first=$now
      fi
      if [ $((now - first)) -ge "$timeout_s" ] && kill -TERM "$pid" 2>/dev/null; then
        printf 'watchdog: sent SIGTERM to stream_tests (pid %s) after %ss\n' "$pid" "$((now - first))" |
          tee -a "$state/watchdog.log" >&2
      fi
    done
  done
}

watchdog &
wd=$!
trap 'kill "$wd" 2>/dev/null || true; rm -rf "$state"' EXIT

echo "+ cargo test --workspace --no-fail-fast --locked (in $legacy_dir)"
set +e
cargo test --workspace --no-fail-fast --locked 2>&1 | tee "$log"
status=${PIPESTATUS[0]}
set -e

read -r passed failed ignored < <(awk '/^test result:/ {
    for (i = 1; i <= NF; i++) {
      if ($(i+1) ~ /^passed;?$/) p += $i
      if ($(i+1) ~ /^failed;?$/) f += $i
      if ($(i+1) ~ /^ignored;?$/) g += $i
    }
  } END { printf "%d %d %d\n", p, f, g }' "$log")
summary="0.1 suite: $passed passed, $failed failed, $ignored ignored; cargo exit status $status"
echo "$summary"
failing=$(grep -E '^test .* \.\.\. FAILED$' "$log" | sed -E 's/^test (.*) \.\.\. FAILED$/\1/' | sort -u || true)
if [ -n "${GITHUB_STEP_SUMMARY:-}" ]; then
  fence='```'
  {
    printf '%s\n\n' "$summary"
    if [ -f "$state/watchdog.log" ]; then
      printf '%s\n%s\n%s\n\n' "$fence" "$(cat "$state/watchdog.log")" "$fence"
    fi
    if [ -n "$failing" ]; then
      printf 'Failing tests:\n\n%s\n%s\n%s\n' "$fence" "$failing" "$fence"
    fi
  } >>"$GITHUB_STEP_SUMMARY"
fi
exit "$status"
