#!/usr/bin/env bash
# gate.sh: the one entry point for what every CI job checks (task T-G-05).
#
# The workflows under .github/workflows call this script for the check itself
# and do nothing else beyond installing tools, so running it locally runs what
# CI runs:
#
#   .github/scripts/gate.sh <job> [args]
#
# Jobs of gate.yml (every change to the new workspace):
#   fmt              cargo fmt --check over the workspace
#   clippy           cargo clippy over all targets; warnings are errors
#   test             cargo test over the workspace, without a database
#   release-profile  checks that compile only with debug assertions off:
#                    clippy --release over ryo-base, and the bounds on time:
#                    10,000 diagnostics rendered in at most 50 ms (T-G-06),
#                    the conformance runner's own 5 ms per case (T-CF-01), and
#                    30 ms from the start of `ryo check` to its first
#                    diagnostic (T-TL-01), and 300 ms from a change in an
#                    editor to the diagnostics (T-LS-01)
#   layering         cargo xtask layering: the permitted edges of plan ch. 4.2
#   unsafe-audit     cargo xtask unsafe-audit: `unsafe` only where ch. 4.5 allows
#   deny             cargo deny check, for the new workspace and for legacy/
#   audit            cargo audit, for the new workspace and for legacy/
#   secrets          gitleaks over the whole repository tree, legacy/ included
#   miri [PART...]   cargo miri test for ryo-rt and ryo-vm, in the parts of
#                    MIRI_PARTS (default: all; needs a nightly with miri); says
#                    so plainly when no Miri test of a part ran, and fails when
#                    none ran while its crate contains `unsafe` code. When a
#                    test ends its test program, the tests after it run by
#                    themselves, so that one finding does not hide the next
#   modes [MODE...]  the mode matrix over vm, vm-shadow, jit, built
#   postgres         the test suite against a fresh PostgreSQL database; red
#                    unless a test opened a connection to that database
#   h2spec           ryo-http's HTTP/2 conformance test against the h2spec
#                    binary named by H2SPEC (gate.yml builds it from a pinned
#                    commit); red unless that test ran and passed
#   autobahn         ryo-http's WebSocket conformance test against the Autobahn
#                    suite, its wstest program named by AUTOBAHN (gate.yml takes
#                    it from the suite's image); red unless that test ran and
#                    passed
#   all              fmt clippy test release-profile layering unsafe-audit deny
#                    audit secrets modes, one after another (not miri, not
#                    postgres)
#
# Jobs of nightly.yml:
#   fuzz-list        the fuzz targets, as a JSON array of "DIR:TARGET"
#   fuzz DIR:TARGET  one fuzz target for $FUZZ_SECONDS seconds
#   long             every test including #[ignore]d ones, with raised
#                    property-test case counts
#
# Job of bench.yml:
#   bench            every benchmark target (kind "bench"); results go to
#                    $BENCH_OUT
#
# Environment:
#   CARGO_TARGET_DIR     respected when set (the shared local target dir);
#                        CI leaves it unset and caches each workspace's target/
#   RYO_NIGHTLY          toolchain for miri and fuzz (default: nightly)
#   PGHOST PGPORT PGUSER PGPASSWORD
#                        libpq settings of the server the postgres job uses
#   RYO_CI_ADMIN_DB      database the postgres job's own queries connect to
#                        (default: postgres); never the database tests use
#   FUZZ_SECONDS         per-target fuzzing time (default: 600)
#   LONG_PROPTEST_CASES  PROPTEST_CASES for the long job (default: 10000)
#   H2SPEC               the h2spec binary for the h2spec job (required there;
#                        when unset, the long job skips that one test)
#   AUTOBAHN             the Autobahn suite's wstest program for the autobahn
#                        job (required there; when unset, the long job skips
#                        that one test)
#   BENCH_OUT            directory for benchmark results (default: a new
#                        temporary directory, printed at the end)
#   GITHUB_STEP_SUMMARY  when set (in CI), each job appends its result there
#
# The repository root is the directory two levels above this script. No path
# of any particular machine appears here.

set -euo pipefail

ROOT=$(cd "$(dirname "${BASH_SOURCE[0]}")/../.." && pwd -P)
SELF="$ROOT/.github/scripts/gate.sh"
cd "$ROOT"

readonly MODES="vm vm-shadow jit built"
# The variable through which database tests receive their database (see the
# postgres job). Tests that need a database read it; the test job unsets it.
readonly DB_URL_VAR="RYO_TEST_DATABASE_URL"

# ── helpers ──────────────────────────────────────────────────────────────────

say() { printf '%s\n' "$*"; }

# Prints a line and, in CI, appends it to the job summary.
note() {
  say "$*"
  if [ -n "${GITHUB_STEP_SUMMARY:-}" ]; then
    printf '%s\n\n' "$*" >>"$GITHUB_STEP_SUMMARY"
  fi
}

# Prints the command, then runs it.
run() {
  say "+ $*"
  "$@"
}

die() {
  if [ "${GITHUB_ACTIONS:-}" = "true" ]; then
    printf '::error title=gate %s::%s\n' "${JOB:-?}" "$*"
  fi
  printf 'gate %s: %s\n' "${JOB:-?}" "$*" >&2
  if [ -n "${GITHUB_STEP_SUMMARY:-}" ]; then
    printf '**gate %s failed:** %s\n\n' "${JOB:-?}" "$*" >>"$GITHUB_STEP_SUMMARY"
  fi
  exit 1
}

need() {
  command -v "$1" >/dev/null 2>&1 || die "required tool '$1' is not on PATH${2:+ ($2)}"
}

# Temporary paths and databases are removed on exit, whatever the outcome.
TMP_PATHS=()
PG_DROP_DB=""
cleanup() {
  local p
  if [ -n "$PG_DROP_DB" ]; then
    pg_admin -c "DROP DATABASE IF EXISTS \"$PG_DROP_DB\" WITH (FORCE)" >/dev/null 2>&1 ||
      printf 'gate: could not drop database %s\n' "$PG_DROP_DB" >&2
  fi
  for p in ${TMP_PATHS[@]+"${TMP_PATHS[@]}"}; do
    rm -rf "$p"
  done
}
trap cleanup EXIT

# Makes a temporary directory, removed on exit, and names it in $TMP_DIR. (It
# sets a variable rather than printing the name, because a command
# substitution would record the directory in a subshell and leak it.)
new_tmp_dir() {
  TMP_DIR=$(mktemp -d)
  TMP_PATHS+=("$TMP_DIR")
}

# Runs a command with its output shown and copied to a log file; returns the
# command's exit status.
run_logged() {
  local log=$1
  shift
  say "+ $*"
  set +e
  "$@" 2>&1 | tee "$log"
  local status=${PIPESTATUS[0]}
  set -e
  return "$status"
}

# Sums the `test result:` lines of a cargo test log: "<passed> <failed> <ignored>".
test_totals() {
  awk '/^test result:/ {
         for (i = 1; i <= NF; i++) {
           if ($(i+1) ~ /^passed;?$/) p += $i
           if ($(i+1) ~ /^failed;?$/) f += $i
           if ($(i+1) ~ /^ignored;?$/) g += $i
         }
       }
       END { printf "%d %d %d\n", p, f, g }' "$1"
}

# Runs `cargo test` with the given extra arguments and reports the totals,
# which it also leaves in TEST_PASSED, TEST_FAILED and TEST_IGNORED. The log
# stays in the file TEST_LOG.
cargo_test_reported() {
  local label=$1
  shift
  local log status passed failed ignored
  new_tmp_dir
  log="$TMP_DIR/test.log"
  if run_logged "$log" "$@"; then status=0; else status=$?; fi
  read -r passed failed ignored < <(test_totals "$log")
  TEST_PASSED=$passed TEST_FAILED=$failed TEST_IGNORED=$ignored TEST_LOG=$log
  note "$label: $passed passed, $failed failed, $ignored ignored (cargo exit status $status)"
  return "$status"
}

# ── jobs of gate.yml ─────────────────────────────────────────────────────────

job_fmt() {
  run cargo fmt --all --check
  note "fmt: every file of the workspace is formatted"
}

job_clippy() {
  run cargo clippy --workspace --all-targets --locked -- -D warnings
  # --all-targets leaves out test targets with `test = false`, such as
  # ryo-conform's suite command, which the modes job runs.
  run cargo clippy --locked -p ryo-conform --test suite -- -D warnings
  note "clippy: no warnings over all targets of the workspace and ryo-conform's suite command"
}

job_test() {
  # The test job runs without a database; the postgres job runs the same suite
  # with one. Unsetting the variable keeps the two jobs distinct locally too.
  unset "$DB_URL_VAR"
  cargo_test_reported "test" cargo test --workspace --locked --no-fail-fast
}

# xtask finds the tree it checks when it runs (from the CARGO_MANIFEST_DIR
# that `cargo run` sets), so identical checkouts that share one target
# directory, and so one compiled xtask, each check their own tree.
cargo_xtask() {
  run cargo xtask "$@"
}

job_layering() {
  # Not --locked: an edge added to a manifest must be reported by the layering
  # check itself, not hidden behind a stale-lock error (clippy and test lock).
  cargo_xtask layering
}

job_unsafe_audit() {
  cargo_xtask unsafe-audit
}

job_deny() {
  need cargo-deny "cargo install cargo-deny --locked"
  local rc=0 ws
  for ws in . legacy; do
    say "== cargo deny: workspace '$ws' (policy $ws/deny.toml)"
    if run cargo deny --manifest-path "$ws/Cargo.toml" --config "$ws/deny.toml" \
      --workspace --locked check; then
      note "deny ($ws): clean"
    else
      rc=1
      note "deny ($ws): FAILED, see the log above"
    fi
  done
  return "$rc"
}

job_audit() {
  need cargo-audit "cargo install cargo-audit --locked"
  local rc=0 lock
  for lock in Cargo.lock legacy/Cargo.lock; do
    say "== cargo audit: $lock"
    if run cargo audit --file "$lock"; then
      note "audit ($lock): no vulnerability"
    else
      rc=1
      note "audit ($lock): FAILED, see the log above"
    fi
  done
  return "$rc"
}

job_secrets() {
  need gitleaks "https://github.com/gitleaks/gitleaks"
  local scan_dir report count status
  # Scan what the repository holds, legacy/ included (0.1 still receives
  # security fixes, so a secret there leaks as much as one anywhere else): in
  # a git checkout, the tracked files plus untracked files that are not
  # ignored (so a local run sees what a commit would carry, and not ignored
  # local material); elsewhere, the directory. The allowlist of
  # .github/gitleaks.toml excludes build output (target/) and named values,
  # each with its reason.
  if git -C "$ROOT" rev-parse --is-inside-work-tree >/dev/null 2>&1; then
    new_tmp_dir
    scan_dir=$TMP_DIR
    git -C "$ROOT" ls-files -z --cached --others --exclude-standard |
      while IFS= read -r -d '' f; do
        if [ -f "$f" ] && [ ! -L "$f" ]; then printf '%s\0' "$f"; fi
      done |
      tar --null -T - -cf - | tar -xf - -C "$scan_dir"
  else
    scan_dir=$ROOT
  fi
  new_tmp_dir
  report="$TMP_DIR/gitleaks.json"
  say "+ gitleaks dir . --config .github/gitleaks.toml --redact (in the scanned tree)"
  set +e
  (cd "$scan_dir" && gitleaks dir . --config "$ROOT/.github/gitleaks.toml" --no-banner \
    --redact --exit-code 1 --report-format json --report-path "$report")
  status=$?
  set -e
  if [ ! -f "$report" ]; then
    die "gitleaks wrote no report (exit status $status)"
  fi
  count=$(grep -c '"RuleID"' "$report" || true)
  if [ "$status" -eq 0 ] && [ "$count" -eq 0 ]; then
    note "secrets: gitleaks found nothing in the repository tree (legacy/ included)"
    return 0
  fi
  note "secrets: gitleaks reported $count finding(s) (secrets redacted):"
  grep -E '"(File|RuleID|StartLine)"' "$report" | sed 's/^[[:space:]]*/    /' || true
  if [ -n "${GITHUB_STEP_SUMMARY:-}" ]; then
    grep -E '"(File|RuleID)"' "$report" | sed 's/^[[:space:]]*/    /' >>"$GITHUB_STEP_SUMMARY" || true
  fi
  die "gitleaks reported $count finding(s)"
}

# Lines of the Rust files of crates/$1 that contain the keyword `unsafe`, as
# "file:line", sorted, in UNSAFE_SITES; their number in UNSAFE_COUNT. Whole-line
# comments (`//`, `///`, `//!`) are skipped; anything else that holds the word
# counts, including a trailing comment, a string or a block comment, so the
# count can only err towards more sites, never fewer. Identifiers such as
# `unsafe_code` do not count.
unsafe_sites() {
  local dir=crates/$1
  UNSAFE_SITES=""
  if [ -d "$dir" ]; then
    UNSAFE_SITES=$(find "$dir" -type f -name '*.rs' -not -path '*/target/*' \
      -exec awk '/^[[:space:]]*\/\// { next }
                 /(^|[^A-Za-z0-9_])unsafe([^A-Za-z0-9_]|$)/ { print FILENAME ":" FNR }' {} + |
      sort -t: -k1,1 -k2,2n) ||
      die "could not look for \`unsafe\` in $dir"
  fi
  if [ -z "$UNSAFE_SITES" ]; then
    UNSAFE_COUNT=0
  else
    UNSAFE_COUNT=$(printf '%s\n' "$UNSAFE_SITES" | wc -l | tr -d ' ')
  fi
}

# The crates whose tests run under Miri, ryo-vm in parts that are each meant to
# take less than two of the three hours that a job has.
MIRI_PARTS=(ryo-rt ryo-vm ryo-vm-long ryo-vm-programs ryo-vm-marks)

# The tests of the last three parts. The part ryo-vm skips these names and no
# others, so that each test runs in one of the four, whatever it is called.
MIRI_LONG=(
  cases::every_case_gives_what_it_says
  drawn::functions_do_what_their_instructions_say
  links::a_native_fits_only_what_is_said_of_it
  updates::an_update_changes_all_or_nothing
)
MIRI_PROGRAMS=(
  cases::programs_do_what_they_say
  model::drawn_programs_do_what_the_model_does
)
# What runs one lowered program is together, for it is lowered once for all.
MIRI_MARKS=(
  savepoints::a_lambda_made_elsewhere_may_send
  savepoints::a_mark_is_released_where_nothing_fails
  savepoints::a_mark_is_rolled_back_to_before_the_arms
  savepoints::a_mark_that_a_return_leaves_is_released_first
  savepoints::a_mark_that_fails_is_no_failure_of_the_operand
  savepoints::a_mark_that_is_left_is_released
  savepoints::only_what_may_send_has_a_mark
  savepoints::what_no_arm_takes_leaves_the_mark
  signals::a_branch_that_is_cancelled_runs_what_it_has_registered
  signals::a_signal_goes_on_before_all_else
  signals::no_arm_takes_a_signal
)

# The test programs of the cargo test log $1 that ended in the middle, one in a
# line of three fields with a tab between them: what cargo says runs that
# program again, the test that ended it, and those that had passed or were
# ignored before. One that had failed is not among them: its message is
# printed at the end of a program, so it has to run once more.
cut_off_tests() {
  awk '{ gsub(/\033\[[0-9;]*m/, "") }
       /^ *(Running|Doc-tests) / { last = ""; done = ""; whole = 0 }
       /^test result:/ { whole = 1; next }
       /^test .* \.\.\. / {
         at = index($0, " ... ")
         last = substr($0, 6, at - 6)
         sub(/ - should panic$/, "", last)
         if (substr($0, at + 5) ~ /^(ok|ignored)/) done = done " " last
       }
       /^error: (doc)?test failed, to rerun pass `/ {
         if (!whole && last != "") {
           split($0, part, "`")
           printf "%s\t%s\t%s\n", part[2], last, substr(done, 2)
         }
       }' "$1"
}

# Miri ends the whole test program at the first undefined behaviour, and no
# test after that one runs. So that one finding does not hide the next, this
# runs the others, for each program that ended so in log $2, with toolchain $1
# and the same further arguments. It changes nothing about the job: that has
# failed already. The tests in the documentation have names that cargo cannot
# be given, so for them it only says what is missing.
miri_after_the_end() {
  local tc=$1 log=$2 line rest ended past name program skipped
  shift 2
  while IFS= read -r line; do
    past=""
    while [ -n "$line" ]; do
      read -ra program <<<"${line%%$'\t'*}"
      rest=${line#*$'\t'}
      ended=${rest%%$'\t'*}
      case " ${program[*]} " in
        *" --doc "*)
          note "miri (${program[*]}): FAILED in $ended, which ended the program; the tests after it did not run"
          break
          ;;
      esac
      note "miri (${program[*]}): FAILED in $ended, which ended the program; the tests after it follow"
      past="$past ${rest#*$'\t'} $ended"
      skipped=()
      for name in $past; do skipped+=(--skip "$name"); done
      if cargo_test_reported "miri (${program[*]}, the others)" rustup run "$tc" \
        cargo miri test "${program[@]}" --locked --no-fail-fast -- "$@" "${skipped[@]}" --exact </dev/null; then
        break
      fi
      line=$(cut_off_tests "$TEST_LOG")
    done
  done < <(cut_off_tests "$log")
}

# Runs the tests of crate $2 under Miri with toolchain $1, with the further
# arguments for the tests themselves: names of tests, whole, or `--skip` and
# such a name.
#
# A run in which no test ran under Miri checked nothing. It says so in plain
# words, and it fails when that happens while the crate contains `unsafe` code
# (plan ch. 6.4(3)); while the crate has no `unsafe` code there is nothing for
# Miri to check, and it passes, saying so.
miri_crate() {
  local tc=$1 crate=$2 why
  shift 2
  if ! cargo_test_reported "miri ($crate)" rustup run "$tc" cargo miri test -p "$crate" --locked --no-fail-fast -- "$@"; then
    miri_after_the_end "$tc" "$TEST_LOG" "$@"
    return 1
  fi
  [ $((TEST_PASSED + TEST_FAILED)) -eq 0 ] || return 0
  if [ "$TEST_IGNORED" -gt 0 ]; then
    why="every one of $crate's $TEST_IGNORED test(s) is ignored under Miri"
  else
    why="$crate has no test that cargo miri test runs"
  fi
  unsafe_sites "$crate"
  if [ "$UNSAFE_COUNT" -gt 0 ]; then
    say "lines of crates/$crate with \`unsafe\`:"
    printf '%s\n' "$UNSAFE_SITES" | sed 's/^/    /'
    note "miri ($crate): FAILED, no Miri test ran: $why, but $crate contains \`unsafe\` code ($UNSAFE_COUNT line(s), first ${UNSAFE_SITES%%$'\n'*}), so Miri checked none of it. Add tests that run under Miri (plan ch. 6.4(3))."
    return 1
  fi
  note "miri ($crate): NO MIRI TEST RAN, so Miri checked nothing: $why. $crate contains no \`unsafe\` code yet, so there is nothing for Miri to check; this job fails once $crate contains \`unsafe\` code while no Miri test of it runs."
}

# The nightly toolchain is reached through `rustup run`, which works whether
# or not the `cargo` on PATH is rustup's proxy (`cargo +nightly` needs it).
#
# Every part runs, also after one that failed, and each is counted by itself:
# the tests of one crate say nothing about the `unsafe` code of another.
job_miri() {
  local tc=${RYO_NIGHTLY:-nightly} failed="" part name
  local parts=("$@") skipped=()
  [ $# -gt 0 ] || parts=("${MIRI_PARTS[@]}")
  for part in "${parts[@]}"; do
    case " ${MIRI_PARTS[*]} " in
      *" $part "*) ;;
      *) die "miri has no part '$part'; there are: ${MIRI_PARTS[*]}" ;;
    esac
  done
  for name in "${MIRI_LONG[@]}" "${MIRI_PROGRAMS[@]}" "${MIRI_MARKS[@]}"; do
    skipped+=(--skip "$name")
  done
  need rustup "https://rustup.rs"
  if ! rustup run "$tc" cargo miri --version >/dev/null 2>&1; then
    die "Miri is not available for toolchain '$tc' (rustup toolchain install $tc --component miri,rust-src). The job did not run; this is a failure, never a pass."
  fi
  run rustup run "$tc" cargo miri --version
  run rustup run "$tc" cargo miri setup
  for part in "${parts[@]}"; do
    say "== cargo miri test: $part"
    case "$part" in
      ryo-vm) miri_crate "$tc" ryo-vm "${skipped[@]}" ;;
      ryo-vm-long) miri_crate "$tc" ryo-vm "${MIRI_LONG[@]}" ;;
      ryo-vm-programs) miri_crate "$tc" ryo-vm "${MIRI_PROGRAMS[@]}" ;;
      ryo-vm-marks) miri_crate "$tc" ryo-vm "${MIRI_MARKS[@]}" ;;
      *) miri_crate "$tc" "$part" ;;
    esac || failed="$failed $part"
  done
  [ -z "$failed" ] || die "Miri failed for:$failed (see the log above)"
}

# Checks that compile only with debug assertions off. The render budget test
# of T-G-06 (crates/ryo-base/tests/bb_render_budget.rs: 10,000 diagnostics in
# at most 50 ms for each renderer) is `#![cfg(not(debug_assertions))]`, so a
# debug build holds no test of it and debug clippy does not lint it.
job_release_profile() {
  local status
  run cargo clippy --release -p ryo-base --all-targets --locked -- -D warnings
  note "release-profile: clippy --release over all targets of ryo-base, no warnings"
  unset "$DB_URL_VAR"
  if cargo_test_reported "release-profile: ryo-base render budget (bb_render_budget)" \
    cargo test --release -p ryo-base --locked --test bb_render_budget -- --nocapture; then
    status=0
  else
    status=$?
  fi
  [ "$status" -eq 0 ] || return "$status"
  if [ "$TEST_PASSED" -eq 0 ]; then
    die "the render budget target ran no test (is debug-assertions on in the release profile?), so the 50 ms bound was not checked"
  fi
  # The conformance runner's own cost (plan T-CF-01 Bench), timed only in
  # release: the test is ignored when debug assertions are on.
  if cargo_test_reported "release-profile: conformance runner overhead (ryo-conform overhead)" \
    cargo test --release -p ryo-conform --locked --test overhead -- --nocapture; then
    status=0
  else
    status=$?
  fi
  [ "$status" -eq 0 ] || return "$status"
  if [ "$TEST_PASSED" -eq 0 ]; then
    die "the conformance overhead target ran no test (is debug-assertions on in the release profile?), so the 5 ms per case bound was not checked"
  fi
  # From the start of `ryo check` to its first diagnostic (plan T-TL-01
  # Bench), timed only in release for the same reason.
  if cargo_test_reported "release-profile: start of ryo check (ryo-cli start)" \
    cargo test --release -p ryo-cli --locked --test start -- --nocapture; then
    status=0
  else
    status=$?
  fi
  [ "$status" -eq 0 ] || return "$status"
  if [ "$TEST_PASSED" -eq 0 ]; then
    die "the start target ran no test (is debug-assertions on in the release profile?), so the 30 ms bound was not checked"
  fi
  # From a change in an editor to the diagnostics, in a package of 5,000 lines
  # (plan T-LS-01 Bench), timed only in release for the same reason. One test
  # after the other: each times a server that has the machine to itself.
  if cargo_test_reported "release-profile: diagnostics in the editor (ryo-lsp speed)" \
    cargo test --release -p ryo-lsp --locked --test speed -- --nocapture --test-threads 1; then
    status=0
  else
    status=$?
  fi
  [ "$status" -eq 0 ] || return "$status"
  if [ "$TEST_PASSED" -eq 0 ]; then
    die "the speed target of ryo-lsp ran no test (is debug-assertions on in the release profile?), so the 300 ms bound was not checked"
  fi
}

# Prints the number of cases below a directory. A case is a directory that
# holds a case.toml (plan T-CF-01). The loader skips directories whose names
# begin with `.`, and a case.toml inside the package/ of a case is a file of
# its program. A directory called package/ that stands beside no case.toml is a
# group like any other.
count_cases() {
  find "$1" -name '.*' -prune -o -type f -name case.toml -print | awk '
    { sub(/\/case\.toml$/, ""); at[NR] = $0; is_case[$0] = 1 }
    END {
      count = 0
      for (i = 1; i <= NR; i++) {
        parts = split(at[i], part, "/")
        above = part[1]
        counts = 1
        for (j = 2; j <= parts; j++) {
          if (part[j] == "package" && (above in is_case)) counts = 0
          above = above "/" part[j]
        }
        count += counts
      }
      print count
    }'
}

# The mode matrix (plan ch. 5). The suite command of ryo-conform (T-CF-01)
# loads every case under conformance/, validates it (its format, and every
# rule and issue it names against spec/rules.json), runs it through
# ryo-driver (T-TL-01) and prints a report. It runs once per job, with this
# checkout's own paths: the test binary may have been built from another
# checkout that shares the target directory, and its default paths are that
# checkout's.
#
# A mode is red when a case does not validate, when one fails in it, when
# conformance/not-yet.toml has a mistake, and when nothing was executed in it.
# The answer of a check counts in every mode (conformance/README.md,
# "Outcomes"). What waits for another task and what the driver cannot do yet is
# in the report, and turns nothing red.
job_modes() {
  local modes=${*:-$MODES} m known cases out status=0 loaded executed
  local -a asked=()
  for m in $modes; do
    known=no
    for k in $MODES; do [ "$m" = "$k" ] && known=yes; done
    [ "$known" = yes ] || die "unknown mode '$m' (modes: $MODES)"
    asked+=(--mode "$m")
  done
  cases=0
  if [ -d conformance ]; then cases=$(count_cases conformance); fi
  unset "$DB_URL_VAR"
  say "+ cargo test --locked -p ryo-conform --test suite -- --root $ROOT/conformance --rules $ROOT/spec/rules.json ${asked[*]}"
  out=$(cargo test --locked -p ryo-conform --test suite -- \
    --root "$ROOT/conformance" --rules "$ROOT/spec/rules.json" "${asked[@]}" 2>&1) || status=$?
  printf '%s\n' "$out"
  loaded=$(printf '%s\n' "$out" | sed -n 's/^cases: \([0-9][0-9]*\) loaded, 0 with errors;.*/\1/p')
  if [ "$status" -ne 0 ]; then
    [ -n "$loaded" ] ||
      die "the conformance suite did not validate (exit status $status); the errors are above"
    die "the conformance suite failed (exit status $status); the cases and the modes are above"
  fi
  [ -n "$loaded" ] || die "the suite command printed no 'cases: N loaded, 0 with errors' line"
  [ "$loaded" -eq "$cases" ] ||
    die "$cases case.toml file(s) under conformance/, but the suite loaded $loaded case(s)"
  for m in $modes; do
    executed=$(printf '%s\n' "$out" | sed -n "s/^mode $m: \([0-9][0-9]*\) cases executed: holds\$/\1/p")
    [ -n "$executed" ] || die "the suite command printed no 'mode $m: N cases executed: holds' line"
    [ "$executed" -gt 0 ] || die "mode $m: no conformance case was executed in it"
    note "mode $m: $executed of $loaded conformance case(s) executed, and none failed; the report above says what the others wait for."
  done
}

# psql against the administration database, never against the test database.
pg_admin() {
  psql -X -q -v ON_ERROR_STOP=1 -At -d "${RYO_CI_ADMIN_DB:-postgres}" "$@"
}

# Percent-encodes a string for use inside a URL and sets the result in
# $URLENCODED: every byte outside RFC 3986's unreserved set (A-Z a-z 0-9 - . _
# ~) becomes %XX. It works on the string's bytes (through od), so the result
# does not depend on the locale, and it assigns no locale variable: on macOS a
# `local LC_ALL=C` in a function that ran inside $(...) made bash call
# setlocale in a forked child, which can crash inside CoreFoundation (SIGSEGV,
# exit status 139). It sets a variable rather than printing for the same
# reason: no subshell runs the function.
urlencode() {
  local hex b ch
  URLENCODED=""
  hex=$(printf '%s' "$1" | od -An -v -tx1 | tr 'a-f' 'A-F')
  for b in $hex; do
    case "$b" in
      3[0-9] | 4[1-9A-F] | 5[0-9A] | 6[1-9A-F] | 7[0-9A] | 2D | 2E | 5F | 7E)
        printf -v ch '%b' "\\x$b"
        URLENCODED+=$ch
        ;;
      *) URLENCODED+="%$b" ;;
    esac
  done
}

# The PostgreSQL job.
#
# The defect of the 0.1 job was that it passed when no test touched the
# database. This job cannot be satisfied by accident:
#   1. It creates a fresh database with a random name (ryo_ci_<12 hex>) just
#      before the tests and drops it afterwards. Its own queries go to the
#      administration database only.
#   2. The tests receive that database's URL in $RYO_TEST_DATABASE_URL and in
#      no other way (no PGDATABASE, no default).
#   3. After the tests it reads the server's own count of client sessions
#      opened to that database (pg_stat_database.sessions, which counts client
#      backends only, not autovacuum) and fails unless it rose. Connecting to
#      another database, or printing the URL without using it, does not count.
# The tests are those of ryo-pg, so far: the contract's, and those of the
# connections and the codecs.
job_postgres() {
  need psql "the PostgreSQL client"
  local ver icu role host port db url before after opened pending status i
  ver=$(pg_admin -c "SHOW server_version_num") ||
    die "cannot connect to PostgreSQL (PGHOST=${PGHOST:-<libpq default>} PGPORT=${PGPORT:-<libpq default>})"
  [ "$ver" -ge 150000 ] || die "the server is PostgreSQL $ver; the reference engine of §17.9(2) is 15 or later"
  # The rows of pg_collation prove nothing: since version 16 every build lists
  # one of ICU. This asks the library itself, and is empty without it.
  icu=$(pg_admin -c "SELECT pg_collation_actual_version(min(oid)) FROM pg_collation WHERE collprovider = 'i'")
  [ -n "$icu" ] || die "the server was built without ICU; §17.9(2) requires a build with it"
  role=$(pg_admin -c "SELECT current_user")

  # Address the tests use: the same server as the administration connection.
  if [ -n "${PGHOST:-}" ]; then
    host=$PGHOST
  elif [ -z "$(pg_admin -c "SELECT inet_server_addr()")" ]; then
    host=$(pg_admin -c "SELECT split_part(current_setting('unix_socket_directories'), ',', 1)")
  else
    host=localhost
  fi
  port=${PGPORT:-$(pg_admin -c "SELECT current_setting('port')")}

  db="ryo_ci_$(od -An -N6 -tx1 /dev/urandom | tr -d ' \n')"
  pg_admin -c "CREATE DATABASE \"$db\""
  PG_DROP_DB=$db
  before=$(pg_admin -c "SELECT sessions FROM pg_stat_database WHERE datname = '$db'")

  local hostpart rest shown user
  case "$host" in
    /*) # a socket directory
      urlencode "$host"
      hostpart=$URLENCODED
      ;;
    *) hostpart=$host ;;
  esac
  rest="@$hostpart:$port/$db?application_name=ryo-ci-gate"
  urlencode "$role"
  user=$URLENCODED
  if [ -n "${PGPASSWORD:-}" ]; then
    urlencode "$PGPASSWORD"
    url="postgresql://$user:$URLENCODED$rest"
    shown="postgresql://$user:***$rest"
  else
    url="postgresql://$user$rest"
    shown=$url
  fi
  note "postgres: server_version_num $ver, ICU collation version $icu, CI database $db (sessions before: $before)"

  # Exported rather than written on the command line, so that the password
  # never appears in the log.
  export "$DB_URL_VAR=$url"
  say "$DB_URL_VAR=$shown"
  # The database tests are the #[ignore]d tests under a `needs_database::`
  # module (decision D-33, .github/CI.md); the test job, which has no
  # database, runs everything else.
  if cargo_test_reported "postgres tests (the #[ignore]d needs_database:: tests)" \
    cargo test --workspace --locked --no-fail-fast -- --ignored needs_database::; then
    status=0
  else
    status=$?
  fi

  # Session counts are flushed when a backend exits: wait for the tests'
  # backends to leave, then for the counter to settle.
  for ((i = 0; i < 60; i++)); do
    pending=$(pg_admin -c "SELECT count(*) FROM pg_stat_activity WHERE datname = '$db'")
    [ "$pending" -eq 0 ] && break
    sleep 0.5
  done
  after=$before
  for ((i = 0; i < 20; i++)); do
    after=$(pg_admin -c "SELECT sessions FROM pg_stat_database WHERE datname = '$db'")
    [ "$after" -gt "$before" ] && break
    sleep 0.5
  done
  opened=$((after - before))
  note "postgres: $opened client session(s) were opened to the CI database $db by the tests"

  if [ "$status" -ne 0 ]; then
    die "the test suite failed against PostgreSQL (cargo exit status $status)"
  fi
  if [ "$opened" -le 0 ]; then
    die "no test opened a connection to the CI database (read from \$$DB_URL_VAR), so this job proved nothing about PostgreSQL. A database test is #[ignore]d, lives under a needs_database:: module and reads \$$DB_URL_VAR (.github/CI.md)."
  fi
}

# ── jobs of nightly.yml ──────────────────────────────────────────────────────

# Prints "DIR:TARGET" for every fuzz target of the new workspace. A fuzz
# package is a Cargo.toml under fuzz/ whose manifest sets `cargo-fuzz = true`
# (the layout of cargo-fuzz). legacy/fuzz is the frozen 0.1 tree and is not
# listed.
fuzz_targets() {
  local manifest dir t
  [ -d fuzz ] || return 0
  find fuzz -name Cargo.toml -not -path '*/target/*' | sort | while IFS= read -r manifest; do
    grep -Eq '^[[:space:]]*cargo-fuzz[[:space:]]*=[[:space:]]*true' "$manifest" || continue
    dir=$(dirname "$manifest")
    need cargo-fuzz "cargo install cargo-fuzz --locked"
    cargo fuzz list --fuzz-dir "$dir" | while IFS= read -r t; do
      [ -n "$t" ] && printf '%s:%s\n' "$dir" "$t"
    done
  done
}

# ryo-http's HTTP/2 conformance test (T-HT-03; decision D-37(6)). The test is
# #[ignore]d and needs the h2spec binary named by H2SPEC; gate.yml builds that
# binary from a pinned commit, checked by the Go checksum database. A run in
# which the test did not run checked nothing, so that is a failure.
job_h2spec() {
  [ -n "${H2SPEC:-}" ] || die "H2SPEC must name the h2spec binary (the h2spec job of gate.yml builds it from a pinned commit). The job did not run; this is a failure, never a pass."
  [ -x "$H2SPEC" ] || die "H2SPEC=$H2SPEC is not an executable file"
  cargo_test_reported "h2spec (ryo-http)" \
    cargo test -p ryo-http --locked --test h2spec -- --ignored --nocapture
  [ "$TEST_PASSED" -gt 0 ] || die "h2spec: no test ran, so nothing was checked"
  note "h2spec: ryo-http's HTTP/2 drivers pass h2spec"
}

# ryo-http's WebSocket conformance test (T-HT-06). Like h2spec: #[ignore]d, and
# in need of a program from outside, the Autobahn suite's wstest, named by
# AUTOBAHN; gate.yml takes it from the suite's image. The name of the one test
# is given, so that the file's other tests do not count as the suite's run.
job_autobahn() {
  [ -n "${AUTOBAHN:-}" ] || die "AUTOBAHN must name the Autobahn suite's wstest program (the autobahn job of gate.yml takes it from the suite's image). The job did not run; this is a failure, never a pass."
  [ -x "$AUTOBAHN" ] || die "AUTOBAHN=$AUTOBAHN is not an executable file"
  cargo_test_reported "autobahn (ryo-http)" \
    cargo test -p ryo-http --locked --test ws_autobahn -- --ignored --exact autobahn_passes --nocapture
  [ "$TEST_PASSED" -gt 0 ] || die "autobahn: no test ran, so nothing was checked"
  note "autobahn: ryo-http's WebSocket connection passes the suite"
}

job_fuzz_list() {
  local list count json
  list=$(fuzz_targets)
  if [ -z "$list" ]; then count=0; else count=$(printf '%s\n' "$list" | wc -l | tr -d ' '); fi
  json=$(printf '%s\n' "$list" | awk 'NF { printf "%s\"%s\"", (n++ ? "," : ""), $0 } END { }')
  json="[$json]"
  if [ "$count" -eq 0 ]; then
    note "fuzz: 0 fuzz targets (no cargo-fuzz package under fuzz/); nothing to run"
  else
    note "fuzz: $count fuzz target(s): $json"
  fi
  if [ -n "${GITHUB_OUTPUT:-}" ]; then
    {
      printf 'targets=%s\n' "$json"
      printf 'count=%s\n' "$count"
    } >>"$GITHUB_OUTPUT"
  fi
  printf '%s\n' "$json"
}

job_fuzz() {
  local spec=${1:?usage: gate.sh fuzz DIR:TARGET} tc=${RYO_NIGHTLY:-nightly}
  local dir=${spec%%:*} target=${spec#*:} seconds=${FUZZ_SECONDS:-600}
  [ -d "$dir" ] || die "no fuzz directory '$dir'"
  need cargo-fuzz "cargo install cargo-fuzz --locked"
  need rustup "https://rustup.rs"
  run rustup run "$tc" cargo fuzz run --fuzz-dir "$dir" "$target" -- -max_total_time="$seconds"
  note "fuzz $spec: $seconds s without a crash"
}

job_long() {
  unset "$DB_URL_VAR"
  local skip=()
  if [ -z "${RYO_SPEC:-}" ]; then
    # The real_specification tests of xtask and of ryo-sig's surface lint
    # read the specification named by RYO_SPEC and fail loudly without it.
    # The specification is not in the repository (owner decision OD-1), so CI
    # cannot set it: skip them by name and say so. Locally, set RYO_SPEC to
    # run them.
    note "long: skipping the real_specification tests of xtask and ryo-sig: RYO_SPEC is unset (the specification is not in the repository, OD-1)"
    skip=(--skip real_specification)
  fi
  # Database tests are #[ignore]d and live under a `needs_database::` module
  # (decision D-33, .github/CI.md). They need the database that only the
  # postgres job hands out, and run there on every push; here they would fail
  # for want of RYO_TEST_DATABASE_URL.
  note "long: skipping the needs_database:: tests: the postgres job runs them against its own database"
  skip+=(--skip needs_database::)
  if [ -z "${H2SPEC:-}" ]; then
    # ryo-http's h2spec test needs the h2spec binary, which only the h2spec
    # job of gate.yml builds (decision D-37(6)); it fails loudly without it.
    note "long: skipping ryo-http's h2spec_passes: H2SPEC is unset (the h2spec job of gate.yml runs it on every push)"
    skip+=(--skip h2spec_passes)
  fi
  if [ -z "${AUTOBAHN:-}" ]; then
    # ryo-http's Autobahn test needs the suite's wstest program, which only the
    # autobahn job of gate.yml fetches; it fails loudly without it.
    note "long: skipping ryo-http's autobahn_passes: AUTOBAHN is unset (the autobahn job of gate.yml runs it on every push)"
    skip+=(--skip autobahn_passes)
  fi
  PROPTEST_CASES=${LONG_PROPTEST_CASES:-10000} \
    cargo_test_reported "long (PROPTEST_CASES=${LONG_PROPTEST_CASES:-10000}, including #[ignore]d tests)" \
    cargo test --workspace --locked --no-fail-fast -- --include-ignored "${skip[@]}"
}

job_bench() {
  local out=${BENCH_OUT:-} targets target_dir status
  if [ -z "$out" ]; then out="$(mktemp -d)/bench-results"; fi
  mkdir -p "$out"
  targets=$(cargo metadata --no-deps --format-version 1 --locked |
    { grep -o '"kind":\["bench"\]' || true; } | wc -l | tr -d ' ')
  {
    printf 'commit: %s\n' "${GITHUB_SHA:-$(git -C "$ROOT" rev-parse HEAD 2>/dev/null || echo unknown)}"
    printf 'runner: %s\n' "${RUNNER_NAME:-local}"
    printf 'system: %s\n' "$(uname -srm)"
    printf 'cpus: %s\n' "$(getconf _NPROCESSORS_ONLN 2>/dev/null || echo unknown)"
    rustc -vV
    printf 'benchmark targets: %s\n' "$targets"
  } >"$out/machine.txt"
  if [ "$targets" -eq 0 ]; then
    # `--bench '*'` with nothing to match is an error, and `--benches` would
    # also run every library's tests in the bench profile; say what is true.
    printf 'no benchmark target in the workspace; nothing was run\n' >"$out/bench.log"
    status=0
  elif run_logged "$out/bench.log" cargo bench --workspace --locked --bench '*'; then
    status=0
  else
    status=$?
  fi
  target_dir=${CARGO_TARGET_DIR:-$ROOT/target}
  if [ -d "$target_dir/criterion" ]; then
    rm -rf "$out/criterion"
    cp -R "$target_dir/criterion" "$out/criterion"
  fi
  note "bench: $targets benchmark target(s) in the workspace; results in $out (cargo exit status $status)"
  return "$status"
}

# ── dispatch ─────────────────────────────────────────────────────────────────

usage() {
  sed -n '2,/^# The repository root/p' "$SELF" | sed 's/^# \{0,1\}//'
  exit 2
}

run_job() {
  JOB=$1
  shift
  case "$JOB" in
    fmt) job_fmt "$@" ;;
    clippy) job_clippy "$@" ;;
    test) job_test "$@" ;;
    release-profile) job_release_profile "$@" ;;
    layering) job_layering "$@" ;;
    unsafe-audit) job_unsafe_audit "$@" ;;
    deny) job_deny "$@" ;;
    audit) job_audit "$@" ;;
    secrets) job_secrets "$@" ;;
    miri) job_miri "$@" ;;
    modes) job_modes "$@" ;;
    postgres) job_postgres "$@" ;;
    h2spec) job_h2spec "$@" ;;
    autobahn) job_autobahn "$@" ;;
    fuzz-list) job_fuzz_list "$@" ;;
    fuzz) job_fuzz "$@" ;;
    long) job_long "$@" ;;
    bench) job_bench "$@" ;;
    *) usage ;;
  esac
}

[ $# -ge 1 ] || usage
if [ "$1" = "all" ]; then
  failed=""
  for j in fmt clippy test release-profile layering unsafe-audit deny audit secrets modes; do
    say "==== gate.sh $j"
    if ("$SELF" "$j"); then say "==== $j: ok"; else failed="$failed $j"; say "==== $j: FAILED"; fi
  done
  if [ -n "$failed" ]; then
    printf 'gate all: failed:%s\n' "$failed" >&2
    exit 1
  fi
  say "gate all: every job passed (miri and postgres are run separately)"
  exit 0
fi
run_job "$@"
