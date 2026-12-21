#!/usr/bin/env bash
# planted.sh: the planted-failure self-test of the gate (task T-G-05).
#
#   .github/selftest/planted.sh REPO_ROOT [--overlay PATH]...
#
# It proves, in a scratch copy and never in REPO_ROOT, that the jobs of
# .github/scripts/gate.sh turn red for the defects that plan T-G-05 names
# ("Done when"; layering of ch. 4.2; unsafe confinement of ch. 4.5):
#
#   1-test 1-layering 1-unsafe-audit
#           the unplanted copy passes the test, layering and unsafe-audit jobs
#   2       a planted failing #[test] turns the test job red, and that test is
#           the one test reported FAILED
#   3a      a planted edge ryo-rt -> ryo-syntax (not in the table of ch. 4.2)
#           turns the layering job red, naming both crates
#   3b      a planted edge ryo-http -> ryo-rt (ch. 4.2: ryo-http depends on no
#           crate that knows a Ryo type) turns the layering job red, naming
#           both crates
#   4a      a planted `unsafe` block in ryo-syntax (not one of the four crates
#           of ch. 4.5) turns the unsafe-audit job red, naming the planted file
#   4b      control: the same block in each of ryo-rt, ryo-vm, ryo-jit and
#           ryo-http, where ch. 4.5 permits it, leaves unsafe-audit green
#   5-red   on the unplanted copy with its database tests withheld (the
#           `needs_database` modules renamed, so the job's filter selects
#           none of them; withhold-database-tests.sh), the postgres job is
#           red although no test failed, because no test opened a connection
#   5-green the same withheld copy plus one planted database test (ignored,
#           under `needs_database::`, decision D-33) that opens one
#           connection to the ryo_ci_ database the job hands out turns the
#           postgres job green, and the job drops that database afterwards
#
# A red counts only when the same job was green on the unplanted copy and the
# log shows the planted defect, so a job that is red for another reason (for
# example a tree that does not compile) never passes as a proof. The script
# prints one PASS or FAIL line per proof and exits 1 if any proof failed.
#
# The copy is `git archive HEAD` of REPO_ROOT (the committed tree, not the
# working tree) with REPO_ROOT's current .github/ in place of the committed
# one. Every scenario extracts it afresh at the same path, with new
# modification times, and plants only new files or edits files that its job
# does not compile. --overlay PATH (repeatable) also copies PATH, relative to
# REPO_ROOT, from the working tree into every copy; each overlay is printed as
# a deviation from HEAD.
#
# Environment:
#   CARGO_TARGET_DIR  respected when set, so the third-party crates of a shared
#                     target directory are reused. The workspace crates of the
#                     copy are then built with a profile override (written to
#                     <work>/.cargo/config.toml, outside the copy and outside
#                     REPO_ROOT) so that their artefacts never share a unit
#                     hash with REPO_ROOT's own builds; this script removes
#                     those artefacts at the end. (The copy's `cargo xtask`
#                     also re-links <target>/debug/xtask; the repository's next
#                     `cargo xtask` links its own build there again, and xtask
#                     checks the tree it is run from either way.) Unset:
#                     <work>/target is used.
#   SELFTEST_WORK     work directory (default: a new mktemp directory). It must
#                     be empty or one this script used before, and may lie
#                     neither inside REPO_ROOT nor above it.
#   SELFTEST_KEEP=1   keep the work directory (last copy, logs) afterwards
#   SELFTEST_MIN_FREE_GB
#                     refuse to start below this much free disk space where the
#                     target directory lives (default: 5)
#   PGHOST PGPORT PGUSER PGPASSWORD
#                     the PostgreSQL server of proof 5 (libpq settings)
#   RYO_CI_ADMIN_DB   database for this script's own queries, as for the
#                     postgres job (default: postgres)
#
# Needs git, tar, cargo, and for proof 5 psql and a reachable PostgreSQL server;
# without a server proof 5 fails, it is never skipped.
# End of usage.

set -euo pipefail

SELF_DIR=$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd -P)
FIXTURES="$SELF_DIR/fixtures"
# shellcheck source=SCRIPTDIR/withhold-database-tests.sh
. "$SELF_DIR/withhold-database-tests.sh"

say() { printf '%s\n' "$*"; }
die() {
  printf 'planted.sh: %s\n' "$*" >&2
  exit 2
}
usage() {
  sed -n '2,/^# End of usage/p' "${BASH_SOURCE[0]}" | sed '$d' | sed 's/^# \{0,1\}//'
  exit 2
}

# ── arguments and preconditions ─────────────────────────────────────────────

REPO=""
OVERLAYS=()
while [ $# -gt 0 ]; do
  case "$1" in
    --overlay)
      [ $# -ge 2 ] || usage
      OVERLAYS+=("$2")
      shift 2
      ;;
    -h | --help | -*) usage ;;
    *)
      [ -z "$REPO" ] || usage
      REPO=$1
      shift
      ;;
  esac
done
[ -n "$REPO" ] || usage
for tool in git tar cargo awk df; do
  command -v "$tool" >/dev/null 2>&1 || die "required tool '$tool' is not on PATH"
done
REPO_ARG=$REPO
REPO=$(cd "$REPO_ARG" 2>/dev/null && pwd -P) || die "no such directory: $REPO_ARG"
git -C "$REPO" rev-parse --verify -q HEAD >/dev/null || die "$REPO is not a git checkout with a HEAD commit"
[ -f "$REPO/.github/scripts/gate.sh" ] || die "$REPO/.github/scripts/gate.sh does not exist"
for f in selftest_planted_failure.rs selftest_planted_pg_connect.rs unsafe_snippet.rs.txt; do
  [ -f "$FIXTURES/$f" ] || die "fixture $FIXTURES/$f is missing"
done
for p in ${OVERLAYS[@]+"${OVERLAYS[@]}"}; do
  case "$p" in
    "" | /* | .. | ../* | */.. | */../*) die "--overlay takes a path relative to REPO_ROOT, without '..': '$p'" ;;
  esac
  [ -e "$REPO/$p" ] || die "--overlay $p: no such path in $REPO"
done

# ── cleanup ─────────────────────────────────────────────────────────────────

# Set before the trap, so cleanup always finds them defined.
FAILED=0
MEMBERS=""
WORK=""
COPY=""
LOGS=""
OWN_WORK=0
SHARED_TARGET=0

# shellcheck disable=SC2329 # reached from the EXIT trap
is_member() {
  local m
  for m in $MEMBERS; do [ "$m" = "$1" ] && return 0; done
  return 1
}

# Lists the unit directories (<target>/<profile>/build/<crate>/<hash>) that the
# copy's builds use, so that exactly those can be removed from a shared target
# directory: the artefacts cargo reports (--message-format=json) and, through
# cargo's debug log of compilation_files, also the units it planned but never
# built (cargo creates their directories up front, and a tree that does not
# compile leaves them empty). Two builds are replayed: the test build, and the
# xtask binary that the layering and unsafe-audit jobs build through
# `cargo xtask` (an alias of `cargo run --package xtask --bin xtask`), which a
# test build need not contain. remove_units keeps only workspace crates.
record_units() {
  [ "$SHARED_TARGET" = 1 ] || return 0
  local args
  for args in "test --workspace --locked --no-run" "build --package xtask --bin xtask"; do
    # shellcheck disable=SC2086 # the cargo arguments are separate words
    (cd "$COPY" && CARGO_LOG=cargo::compiler::build_runner::compilation_files=debug \
      cargo $args --message-format=json 2>&1) |
      grep -oE '"/[^"]*/build/[^/"]+/[0-9a-f]+/out/' | tr -d '"' | sed 's|/out/$||' \
      >>"$WORK/units.txt" || true
  done
}

# shellcheck disable=SC2329 # reached from the EXIT trap
remove_units() {
  [ "$SHARED_TARGET" = 1 ] && [ -f "$WORK/units.txt" ] || return 0
  local u build removed=0 kept=0
  while IFS= read -r u; do
    build=$(dirname "$(dirname "$u")")
    [ "$(basename "$build")" = build ] || continue
    case "$build" in "$CARGO_TARGET_DIR"/*) ;; *) continue ;; esac
    is_member "$(basename "$(dirname "$u")")" || continue
    if grep -qxF "$u" "$WORK/units-before.txt" 2>/dev/null; then
      kept=$((kept + 1)) # existed before this run: not ours to remove
      continue
    fi
    rm -rf "$u"
    removed=$((removed + 1))
  done < <(sort -u "$WORK/units.txt")
  if [ "$kept" -gt 0 ]; then
    say "cleanup: $kept unit director(ies) existed before this run and were left alone"
  fi
  say "cleanup: removed $removed unit director(ies) of the copy's workspace crates from $CARGO_TARGET_DIR"
}

# shellcheck disable=SC2329 # reached from the EXIT trap
cleanup() {
  local rc=$?
  set +e
  [ -n "$WORK" ] || return 0
  if [ "${SELFTEST_KEEP:-0}" != 1 ]; then rm -rf "$COPY"; fi
  remove_units
  rm -f "$WORK/head.tar" "$WORK/pg-mark.txt"
  if [ "${SELFTEST_KEEP:-0}" = 1 ]; then
    say "cleanup: kept $WORK (SELFTEST_KEEP=1)"
  elif [ "$FAILED" != 0 ] || [ "$rc" -ne 0 ] || [ "$OWN_WORK" = 0 ]; then
    rm -rf "$WORK/.cargo" "$WORK/target"
    say "cleanup: logs kept in $LOGS"
  else
    rm -rf "$WORK"
  fi
}
trap cleanup EXIT

# The work directory holds the copy, the logs and the build-isolation config.
# Its .cargo/config.toml applies to every cargo run below it, so it may lie
# neither above REPO_ROOT (it would change the repository's own builds) nor
# inside it (the working tree is never written).
WORK_MARK=.planted-selftest-work
if [ -n "${SELFTEST_WORK:-}" ]; then
  mkdir -p "$SELFTEST_WORK"
  WORK=$(cd "$SELFTEST_WORK" && pwd -P)
  if [ -n "$(ls -A "$WORK")" ] && [ ! -f "$WORK/$WORK_MARK" ]; then
    die "SELFTEST_WORK=$WORK is neither empty nor a work directory of this script"
  fi
  OWN_WORK=0
else
  WORK=$(cd "$(mktemp -d)" && pwd -P)
  OWN_WORK=1
fi
case "$WORK/" in "$REPO"/*) die "the work directory $WORK lies inside the repository" ;; esac
case "$REPO/" in "$WORK"/*) die "the work directory $WORK lies above the repository" ;; esac
touch "$WORK/$WORK_MARK"
COPY="$WORK/copy"
LOGS="$WORK/logs"
rm -rf "$COPY" "$LOGS" "$WORK/.cargo" "$WORK/units.txt" "$WORK/units-before.txt"
mkdir -p "$LOGS"

if [ -n "${CARGO_TARGET_DIR:-}" ]; then
  mkdir -p "$CARGO_TARGET_DIR"
  CARGO_TARGET_DIR=$(cd "$CARGO_TARGET_DIR" && pwd -P)
  SHARED_TARGET=1
else
  CARGO_TARGET_DIR="$WORK/target"
  SHARED_TARGET=0
fi
export CARGO_TARGET_DIR
mkdir -p "$CARGO_TARGET_DIR"
free_kb=$(df -Pk "$CARGO_TARGET_DIR" | awk 'NR == 2 { print $4 }')
min_gb=${SELFTEST_MIN_FREE_GB:-5}
if [ "$free_kb" -lt $((min_gb * 1024 * 1024)) ]; then
  die "only $((free_kb / 1024 / 1024)) GiB free where $CARGO_TARGET_DIR lives; at least $min_gb GiB needed"
fi

# ── the copy ────────────────────────────────────────────────────────────────

HEAD_SHA=$(git -C "$REPO" rev-parse HEAD)
git -C "$REPO" archive --format=tar HEAD >"$WORK/head.tar"

make_copy() {
  local p
  rm -rf "$COPY"
  mkdir -p "$COPY"
  # -m: modification times of now, newer than any artefact built before, so
  # cargo never takes an earlier build (of another tree) for this one.
  tar -x -m -f "$WORK/head.tar" -C "$COPY"
  rm -rf "$COPY/.github"
  cp -R "$REPO/.github" "$COPY/.github"
  for p in ${OVERLAYS[@]+"${OVERLAYS[@]}"}; do
    mkdir -p "$COPY/$(dirname "$p")"
    rm -rf "${COPY:?}/$p"
    cp -R "$REPO/$p" "$COPY/$p"
  done
}

# Writes the build-isolation config: every workspace crate of the copy gets a
# profile override with no effect on behaviour (codegen-units, incremental),
# which changes its unit hash, so the copy's artefacts and REPO_ROOT's never
# stand in for each other in a shared target directory. Third-party crates are
# untouched and reused. Also records which unit directories existed before.
isolate_builds() {
  local manifests m d
  manifests=$(cd "$COPY" && cargo metadata --no-deps --format-version 1 --offline 2>/dev/null |
    grep -o '"manifest_path":"[^"]*"' | sed 's/^"manifest_path":"//; s/"$//') ||
    die "cargo metadata failed in the copy"
  MEMBERS=$(printf '%s\n' "$manifests" | while IFS= read -r m; do
    awk '/^\[/ { pkg = ($0 ~ /^\[package\][[:space:]]*$/) }
         pkg && /^name[[:space:]]*=/ { sub(/^name[[:space:]]*=[[:space:]]*"/, ""); sub(/".*/, ""); print; exit }' "$m"
  done | sort -u)
  [ -n "$MEMBERS" ] || die "found no workspace crate in the copy"
  mkdir -p "$WORK/.cargo"
  {
    say "# Written by .github/selftest/planted.sh for the scratch copies below this"
    say "# directory: a unit hash of their own for every workspace crate."
    for m in $MEMBERS; do
      printf '\n[profile.dev.package."%s"]\ncodegen-units = 251\nincremental = false\n' "$m"
    done
  } >"$WORK/.cargo/config.toml"
  for m in $MEMBERS; do
    for d in "$CARGO_TARGET_DIR"/*/build/"$m"/*; do
      if [ -d "$d" ]; then printf '%s\n' "$d"; fi
    done
  done >"$WORK/units-before.txt"
}

# add_dep MANIFEST CRATE: a workspace dependency on CRATE under [dependencies].
add_dep() {
  awk -v dep="$2 = { workspace = true }" '
    { print }
    /^\[dependencies\][[:space:]]*$/ && !done { print dep; done = 1 }
    END { if (!done) { print ""; print "[dependencies]"; print dep } }' "$1" >"$1.planted"
  mv "$1.planted" "$1"
}

# ── running a job and reading its log ───────────────────────────────────────

# run_job LABEL JOB [VAR=VALUE...]: runs the copy's own gate.sh (which works on
# the tree it lives in); sets RC and LOG.
run_job() {
  local label=$1 job=$2 start
  shift 2
  LOG="$LOGS/$label.$job.log"
  start=$(date +%s)
  if (cd "$COPY" && env -u GITHUB_ACTIONS -u GITHUB_STEP_SUMMARY -u GITHUB_OUTPUT \
    -u RYO_TEST_DATABASE_URL -u RYO_SELFTEST_PG_MARK "$@" \
    "$COPY/.github/scripts/gate.sh" "$job") >"$LOG" 2>&1; then
    RC=0
  else
    RC=$?
  fi
  say "  [$label] gate.sh $job: exit $RC after $(($(date +%s) - start)) s; log $LOG"
}

count() { grep -cE -- "$1" "$2" || true; }
# The first compiler or cargo error, leaving out cargo's report of failed tests.
first_error() {
  grep -E '^error(\[E[0-9]+\])?: ' "$1" | grep -vE '^error: (test failed|[0-9]+ targets? failed)' | head -n 1 || true
}
# Sum of the "N passed" of every `test result:` line of a cargo test log.
passed_total() {
  awk '/^test result:/ { for (i = 2; i <= NF; i++) if ($i ~ /^passed;?$/) n += $(i - 1) } END { print n + 0 }' "$1"
}
failed_tests() { grep -E '^test .+ \.\.\. FAILED$' "$1" || true; }

RESULTS=()
RESULT_IDS=()
ORDER="1-test 1-layering 1-unsafe-audit 2 3a 3b 4a 4b 5-red 5-green"
# record PASS|FAIL ID TEXT [LOG]
record() {
  RESULTS+=("$(printf '%s %-16s %s' "$1" "[$2]" "$3")")
  RESULT_IDS+=("$2")
  if [ "$1" != PASS ]; then
    FAILED=$((FAILED + 1))
    if [ -n "${4:-}" ] && [ -f "$4" ]; then
      say "    $2 failed; last lines of $4:"
      tail -n 15 "$4" | sed 's/^/    | /'
    fi
  fi
}

# describe_red LOG [RC]: why a cargo-test job was red, as far as its output says.
describe_red() {
  local err
  err=$(first_error "$1")
  if [ "${2:-0}" -gt 128 ] && [ "${2:-0}" -lt 160 ]; then
    printf 'gate.sh died of signal %s' "$((${2} - 128))"
    if [ ! -s "$1" ]; then printf ' before writing any output'; else printf '; last line: %s' "$(tail -n 1 "$1")"; fi
  elif [ -n "$err" ]; then
    printf 'the tree does not compile (%s)' "$err"
  elif [ "$(count '^test result: FAILED' "$1")" -gt 0 ]; then
    printf 'tests failed: %s' "$(failed_tests "$1" | sed 's/^test //; s/ \.\.\. FAILED$//' | tr '\n' ' ')"
  else
    printf 'the last line of its log reads: %s' "$(tail -n 1 "$1")"
  fi
}

# ── PostgreSQL helpers ──────────────────────────────────────────────────────

pg() { psql -X -q -v ON_ERROR_STOP=1 -At -d "${RYO_CI_ADMIN_DB:-postgres}" "$@"; }
pg_ready() { command -v psql >/dev/null 2>&1 && pg -c 'SELECT 1' >/dev/null 2>&1; }
pg_ci_dbs() { pg -c "SELECT datname FROM pg_database WHERE datname LIKE 'ryo\\_ci\\_%' ORDER BY 1"; }

# check_leftovers LOG BEFORE [NAME]: after a postgres job, every ryo_ci_
# database that the job's log (or NAME) names and that did not exist before
# the job must be gone. Those still present are dropped and listed in
# LEFTOVER. A new ryo_ci_ database that the job did not name may belong to
# another run: it is reported and left alone.
check_leftovers() {
  local log=$1 before=$2 extra=${3:-} names n after
  LEFTOVER=""
  names=$({
    grep -oE 'ryo_ci_[A-Za-z0-9_]+' "$log" || true
    if [ -n "$extra" ]; then printf '%s\n' "$extra"; fi
  } | sort -u)
  for n in $names; do
    if printf '%s\n' "$before" | grep -qxF "$n"; then continue; fi
    if [ "$(pg -c "SELECT count(*) FROM pg_database WHERE datname = '$n'")" != 0 ]; then
      LEFTOVER="$LEFTOVER $n"
      pg -c "DROP DATABASE IF EXISTS \"$n\" WITH (FORCE)" >/dev/null 2>&1 ||
        say "    could not drop the leftover database $n"
    fi
  done
  after=$(pg_ci_dbs)
  for n in $after; do
    if printf '%s\n' "$before" | grep -qxF "$n"; then continue; fi
    if printf '%s\n' "$names" | grep -qxF "$n"; then continue; fi
    say "    note: database $n appeared during the job but its log does not name it; left alone"
  done
}

# ── header ──────────────────────────────────────────────────────────────────

say "planted.sh: planted-failure self-test of .github/scripts/gate.sh"
say "  repository   $REPO"
say "  copy         git archive HEAD ($HEAD_SHA) + the working tree's .github/"
if [ ${#OVERLAYS[@]} -gt 0 ]; then
  for p in "${OVERLAYS[@]}"; do say "  DEVIATION    $p copied from the working tree over HEAD (--overlay)"; done
else
  say "  deviations   none"
fi
say "  work dir     $WORK"
if [ "$SHARED_TARGET" = 1 ]; then
  say "  target dir   $CARGO_TARGET_DIR (shared: third-party crates reused; workspace crates isolated by $WORK/.cargo/config.toml)"
else
  say "  target dir   $CARGO_TARGET_DIR (private to this run)"
fi
if pg_ready; then
  PG_OK=1
  say "  PostgreSQL   $(pg -c 'SHOW server_version') (libpq: PGHOST=${PGHOST:-<default>} PGPORT=${PGPORT:-<default>})"
else
  PG_OK=0
  say "  PostgreSQL   not reachable through the libpq settings: proof 5 cannot be made"
fi
say ""

# ── scenario: the unplanted copy (proofs 1 and 5-red) ───────────────────────

say "scenario clean: the unplanted copy"
make_copy
isolate_builds

CLEAN_TEST=0
run_job clean test
if [ "$RC" -eq 0 ] && [ "$(count '^test result: ok\.' "$LOG")" -gt 0 ] && [ "$(count '^test result: FAILED' "$LOG")" -eq 0 ]; then
  CLEAN_TEST=1
  record PASS 1-test "the unplanted copy passes the test job ($(passed_total "$LOG") tests passed, none failed)"
elif [ "$RC" -eq 0 ]; then
  record FAIL 1-test "the test job is green but cargo reported no test result: no test ran" "$LOG"
else
  record FAIL 1-test "the test job is red (exit $RC) on the unplanted copy: $(describe_red "$LOG" "$RC")" "$LOG"
fi

CLEAN_LAYERING=0
run_job clean layering
if [ "$RC" -eq 0 ]; then
  CLEAN_LAYERING=1
  record PASS 1-layering "the unplanted copy passes the layering job"
else
  record FAIL 1-layering "the layering job is red (exit $RC) on the unplanted copy" "$LOG"
fi

CLEAN_UNSAFE=0
run_job clean unsafe-audit
if [ "$RC" -eq 0 ]; then
  CLEAN_UNSAFE=1
  record PASS 1-unsafe-audit "the unplanted copy passes the unsafe-audit job"
else
  record FAIL 1-unsafe-audit "the unsafe-audit job is red (exit $RC) on the unplanted copy" "$LOG"
fi

RED_OK=0
if [ "$PG_OK" = 1 ]; then
  # The other clean-copy jobs have run: withholding changes only what the
  # postgres job selects.
  withhold_database_tests "$COPY" || die "could not withhold the copy's database tests"
  say "    withheld the database tests of $WITHHELD_FILES source file(s) of the copy"
  before=$(pg_ci_dbs)
  run_job clean postgres
  check_leftovers "$LOG" "$before"
  ok=$(count '^test result: ok\.' "$LOG")
  bad=$(count '^test result: FAILED' "$LOG")
  err=$(first_error "$LOG")
  if [ -n "$LEFTOVER" ]; then
    record FAIL 5-red "the postgres job left its database behind:$LEFTOVER (dropped now)" "$LOG"
  elif [ "$RC" -eq 0 ]; then
    record FAIL 5-red "the postgres job is green although the copy's database tests were withheld and no test opens a connection" "$LOG"
  elif [ "$CLEAN_TEST" != 1 ] || [ -n "$err" ] || [ "$ok" -eq 0 ] || [ "$bad" -ne 0 ] ||
    ! grep -q 'no test opened a connection to the CI database' "$LOG"; then
    record FAIL 5-red "the postgres job is red (exit $RC), but not for want of a connection: $(describe_red "$LOG" "$RC")" "$LOG"
  else
    RED_OK=1
    record PASS 5-red "the postgres job is red (exit $RC) with the database tests withheld: no test failed ($(passed_total "$LOG") ran) and none opened a connection; gate: $(tail -n 1 "$LOG")"
  fi
else
  record FAIL 5-red "not run: PostgreSQL is not reachable through the libpq settings"
fi
record_units

# ── scenario: a planted failing test (proof 2) ──────────────────────────────

PLANT_TEST_CRATE=ryo-syntax
say "scenario planted-test: a failing #[test] as crates/$PLANT_TEST_CRATE/tests/selftest_planted_failure.rs"
make_copy
mkdir -p "$COPY/crates/$PLANT_TEST_CRATE/tests"
cp "$FIXTURES/selftest_planted_failure.rs" "$COPY/crates/$PLANT_TEST_CRATE/tests/selftest_planted_failure.rs"
run_job planted-test test
fails=$(failed_tests "$LOG")
nfails=$(printf '%s' "$fails" | grep -c . || true)
if [ "$CLEAN_TEST" != 1 ]; then
  record FAIL 2 "not provable: the test job is not green on the unplanted copy (see 1-test); here it exited $RC: $(describe_red "$LOG" "$RC")" "$LOG"
elif [ "$RC" -eq 0 ]; then
  record FAIL 2 "the test job stayed green with a failing test planted" "$LOG"
elif [ "$nfails" -eq 1 ] && printf '%s' "$fails" | grep -q 'selftest_planted_failure'; then
  record PASS 2 "the test job turned red (exit $RC); the one test reported FAILED is the planted one: ${fails#test }"
else
  record FAIL 2 "the test job is red (exit $RC), but not (only) for the planted test: $(describe_red "$LOG" "$RC")" "$LOG"
fi
record_units

# ── scenarios: planted illegal edges (proofs 3a, 3b) ────────────────────────

# edge_proof ID FROM TO
edge_proof() {
  local id=$1 from=$2 to=$3 line
  say "scenario edge-$from-$to: crates/$from/Cargo.toml gains a dependency on $to"
  make_copy
  add_dep "$COPY/crates/$from/Cargo.toml" "$to"
  grep -q "^$to = { workspace = true }" "$COPY/crates/$from/Cargo.toml" || die "could not plant the edge $from -> $to"
  run_job "edge-$from-$to" layering
  line=$(grep -F -- "$from" "$LOG" | grep -F -- "$to" | grep -vE '^\+ |^[[:space:]]*(Compiling|Locking|Adding|Updating|Finished|Running) ' | head -n 1 || true)
  if [ "$CLEAN_LAYERING" != 1 ]; then
    record FAIL "$id" "not provable: the layering job is not green on the unplanted copy (see 1-layering)" "$LOG"
  elif [ "$RC" -eq 0 ]; then
    record FAIL "$id" "the layering job stayed green with the edge $from -> $to planted" "$LOG"
  elif [ -n "$line" ]; then
    record PASS "$id" "the layering job turned red (exit $RC) and names the edge: $line"
  else
    record FAIL "$id" "the layering job is red (exit $RC), but no line of its log names both $from and $to" "$LOG"
  fi
}
edge_proof 3a ryo-rt ryo-syntax
edge_proof 3b ryo-http ryo-rt

# ── scenarios: planted unsafe (proofs 4a, 4b) ───────────────────────────────

say "scenario unsafe-ryo-syntax: an unsafe block at the end of crates/ryo-syntax/src/lib.rs"
make_copy
cat "$FIXTURES/unsafe_snippet.rs.txt" >>"$COPY/crates/ryo-syntax/src/lib.rs"
run_job unsafe-ryo-syntax unsafe-audit
line=$(grep -F 'crates/ryo-syntax/src/lib.rs' "$LOG" | head -n 1 || true)
if [ "$CLEAN_UNSAFE" != 1 ]; then
  record FAIL 4a "not provable: the unsafe-audit job is not green on the unplanted copy (see 1-unsafe-audit)" "$LOG"
elif [ "$RC" -eq 0 ]; then
  record FAIL 4a "the unsafe-audit job stayed green with unsafe planted in ryo-syntax" "$LOG"
elif [ -n "$line" ]; then
  record PASS 4a "the unsafe-audit job turned red (exit $RC) and names the planted file: $line"
else
  record FAIL 4a "the unsafe-audit job is red (exit $RC), but its log does not name crates/ryo-syntax/src/lib.rs" "$LOG"
fi

say "scenario unsafe-permitted: the same block in ryo-rt, ryo-vm, ryo-jit and ryo-http (control)"
make_copy
for c in ryo-rt ryo-vm ryo-jit ryo-http; do
  cat "$FIXTURES/unsafe_snippet.rs.txt" >>"$COPY/crates/$c/src/lib.rs"
done
run_job unsafe-permitted unsafe-audit
if [ "$RC" -eq 0 ]; then
  record PASS 4b "the unsafe-audit job stays green with unsafe in the four crates ch. 4.5 permits"
else
  record FAIL 4b "the unsafe-audit job is red (exit $RC) for unsafe in crates ch. 4.5 permits" "$LOG"
fi

# ── scenario: a planted database test (proof 5-green) ───────────────────────

say "scenario pg-connect: the unplanted copy, its database tests withheld, plus crates/ryo-deps/tests/selftest_planted_pg_connect.rs"
if [ "$PG_OK" = 1 ]; then
  make_copy
  # Withheld first, so that the planted test is the only one the job selects.
  withhold_database_tests "$COPY" || die "could not withhold the copy's database tests"
  mkdir -p "$COPY/crates/ryo-deps/tests"
  cp "$FIXTURES/selftest_planted_pg_connect.rs" "$COPY/crates/ryo-deps/tests/selftest_planted_pg_connect.rs"
  MARK="$WORK/pg-mark.txt"
  rm -f "$MARK"
  before=$(pg_ci_dbs)
  run_job pg-connect postgres "RYO_SELFTEST_PG_MARK=$MARK"
  db=""
  if [ -f "$MARK" ]; then db=$(tr -cd 'A-Za-z0-9_' <"$MARK"); fi
  check_leftovers "$LOG" "$before" "$db"
  ran=$(count '^test needs_database::selftest_planted_pg_connect \.\.\. ok$' "$LOG")
  if [ -n "$LEFTOVER" ]; then
    record FAIL 5-green "the postgres job left its database behind:$LEFTOVER (dropped now)" "$LOG"
  elif [ "$RC" -ne 0 ]; then
    record FAIL 5-green "the postgres job is red (exit $RC) with a planted test that connects: $(describe_red "$LOG" "$RC")" "$LOG"
  elif [ "$ran" -ne 1 ] || [ -z "$db" ]; then
    record FAIL 5-green "the postgres job is green, but the planted test did not report a connection (ran ok: $ran, database: ${db:-none})" "$LOG"
  elif [ "${db#ryo_ci_}" = "$db" ]; then
    record FAIL 5-green "the planted test connected to $db, not to a ryo_ci_ database" "$LOG"
  elif [ "$RED_OK" != 1 ]; then
    record FAIL 5-green "green, but not provable as a difference: the job was not red for want of a connection on the unplanted copy (see 5-red)" "$LOG"
  else
    record PASS 5-green "the postgres job turned green (exit 0): the planted test opened one connection to $db, which the job then dropped"
  fi
  record_units
else
  record FAIL 5-green "not run: PostgreSQL is not reachable through the libpq settings"
fi

# ── summary ─────────────────────────────────────────────────────────────────

say ""
say "results (HEAD $HEAD_SHA; overlays: ${OVERLAYS[*]:-none}):"
for id in $ORDER; do
  for i in "${!RESULT_IDS[@]}"; do
    if [ "${RESULT_IDS[$i]}" = "$id" ]; then say "${RESULTS[$i]}"; fi
  done
done
say ""
if [ "$FAILED" -eq 0 ]; then
  say "planted.sh: all ${#RESULTS[@]} proofs behaved as claimed"
  exit 0
fi
say "planted.sh: $FAILED of ${#RESULTS[@]} proofs did not behave as claimed"
exit 1
