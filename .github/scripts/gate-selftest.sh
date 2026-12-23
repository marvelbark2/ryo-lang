#!/usr/bin/env bash
# gate-selftest.sh REPO_ROOT [SCENARIO...]: prove that the gate jobs that
# .github/selftest/planted.sh does not cover test what they say (task T-G-05).
#
# Two scripts prove the gate, and gate-selftest.yml runs both:
#   .github/selftest/planted.sh   the proofs of the task's "Done when" and of
#                                 the unsafe audit: the clean tree passes the
#                                 test, layering and unsafe-audit jobs; a
#                                 planted failing test, two illegal dependency
#                                 edges and planted `unsafe` turn them red; the
#                                 postgres job is red with no connection and
#                                 green with one.
#   this script                   the other jobs: fmt, clippy, the mode matrix,
#                                 the secret scan (legacy/ included, and an
#                                 allow-listed value hides nothing else), and a
#                                 postgres job whose test connects to another
#                                 database than its own.
#
# For each scenario the script copies the committed tree of REPO_ROOT
# (`git archive HEAD`) together with REPO_ROOT's current .github/ into a new
# temporary directory, plants one defect (or none), runs one job of gate.sh
# there and compares the outcome with the expected one. A red outcome must also
# show the message that names the planted defect, and the same job must pass
# on the unplanted copy in the same run (the clean-* scenario of that job runs
# first if it was not asked for), so a job that fails for an unrelated reason
# does not count as a proof. Nothing is changed in REPO_ROOT.
#
# Needs: git, cargo, gitleaks, psql and a PostgreSQL server reachable through
# the libpq variables (PGHOST, PGPORT, PGUSER, PGPASSWORD); the postgres
# scenario creates and drops only databases named ryo_ci_*. A scenario whose
# prerequisite is missing fails; none is skipped.
#
# Environment:
#   CARGO_TARGET_DIR  respected when set, so the third-party crates of a shared
#                     target directory are reused. The workspace crates of the
#                     copies are then built with a profile override (written to
#                     <work>/.cargo/config.toml, outside the copies and outside
#                     REPO_ROOT) that gives them unit hashes of their own, so a
#                     planted build never stands in for REPO_ROOT's own build or
#                     the other way round; their unit directories are removed
#                     at the end. Unset: one target directory under the
#                     temporary directory serves every scenario.
#   KEEP=1            keep the temporary directory (with every scenario's log)
#   SELFTEST_EXTRA    repository-relative paths (space-separated) to copy from
#                     REPO_ROOT's working tree over the committed tree, for a
#                     HEAD that lacks a file it needs; each one is printed, so
#                     the deviation from HEAD is visible
#   SELFTEST_MIN_FREE_GB
#                     refuse to start below this much free disk space where the
#                     target directory lives (default: 5)
#
# Scenarios (default: all):
#   clean-fmt clean-clippy clean-modes clean-secrets planted-fmt
#   planted-clippy planted-case planted-failing-case planted-no-case
#   planted-case-groups planted-secret planted-secret-git
#   planted-secret-legacy planted-secret-allowlisted-file pg-elsewhere

# The expected messages quote code in backticks, literally (no expansion meant).
# shellcheck disable=SC2016

set -euo pipefail
# shellcheck source=SCRIPTDIR/../selftest/withhold-database-tests.sh
. "$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd -P)/../selftest/withhold-database-tests.sh"

usage() {
  sed -n '2,/^#   planted-secret-legacy/p' "${BASH_SOURCE[0]}" | sed 's/^# \{0,1\}//'
  exit 2
}
die() {
  echo "gate-selftest: $*" >&2
  exit 2
}

[ $# -ge 1 ] || usage
case "$1" in -h | --help) usage ;; esac
REPO=$(cd "$1" && pwd -P)
shift
git -C "$REPO" rev-parse --verify HEAD >/dev/null 2>&1 ||
  die "$REPO is not a git checkout with a HEAD commit"

ALL="clean-fmt clean-clippy clean-modes clean-secrets planted-fmt
planted-clippy planted-case planted-failing-case planted-no-case
planted-case-groups planted-secret planted-secret-git
planted-secret-legacy planted-secret-allowlisted-file pg-elsewhere"
SCENARIOS=${*:-$ALL}
for s in $SCENARIOS; do
  known=no
  for a in $ALL; do [ "$a" = "$s" ] && known=yes; done
  [ "$known" = yes ] || die "unknown scenario '$s'"
done

# ── work directory, target directory, cleanup ──────────────────────────────

# Set before the trap, so cleanup always finds them defined.
WORK=""
SHARED_TARGET=0
MEMBERS=""

is_member() {
  local m
  for m in $MEMBERS; do [ "$m" = "$1" ] && return 0; done
  return 1
}

# Removes the unit directories (<target>/<profile>/build/<crate>/<hash>) that
# cargo reported for the copies (see record_units), keeping only workspace
# crates and never a directory that existed before this run.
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
      kept=$((kept + 1))
      continue
    fi
    rm -rf "$u"
    removed=$((removed + 1))
  done < <(sort -u "$WORK/units.txt")
  echo "gate-selftest: removed $removed unit director(ies) of the copies' workspace crates from $CARGO_TARGET_DIR"
  if [ "$kept" -gt 0 ]; then
    echo "gate-selftest: $kept unit director(ies) the copies used existed before this run and were left alone"
  fi
}

# shellcheck disable=SC2329 # reached from the EXIT trap
cleanup() {
  set +e
  [ -n "$WORK" ] || return 0
  remove_units
  if [ "${KEEP:-0}" = "1" ]; then
    echo "gate-selftest: kept $WORK"
  else
    rm -rf "$WORK"
  fi
}
trap cleanup EXIT

WORK=$(cd "$(mktemp -d)" && pwd -P)
# Its .cargo/config.toml applies to every cargo run below it, so it may lie
# neither above REPO_ROOT nor inside it.
case "$WORK/" in "$REPO"/*) die "the temporary directory $WORK lies inside the repository" ;; esac
case "$REPO/" in "$WORK"/*) die "the temporary directory $WORK lies above the repository" ;; esac

if [ -n "${CARGO_TARGET_DIR:-}" ]; then
  mkdir -p "$CARGO_TARGET_DIR"
  CARGO_TARGET_DIR=$(cd "$CARGO_TARGET_DIR" && pwd -P)
  SHARED_TARGET=1
else
  CARGO_TARGET_DIR="$WORK/target"
fi
export CARGO_TARGET_DIR
mkdir -p "$CARGO_TARGET_DIR"
free_kb=$(df -Pk "$CARGO_TARGET_DIR" | awk 'NR == 2 { print $4 }')
min_gb=${SELFTEST_MIN_FREE_GB:-5}
if [ "$free_kb" -lt $((min_gb * 1024 * 1024)) ]; then
  die "only $((free_kb / 1024 / 1024)) GiB free where $CARGO_TARGET_DIR lives; at least $min_gb GiB needed"
fi

# ── the base copy ───────────────────────────────────────────────────────────

# The committed tree, plus the working tree's .github/ (the subject of the
# test). No target/ is copied: git archive holds none.
mkdir -p "$WORK/base"
git -C "$REPO" archive HEAD | tar -x -C "$WORK/base"
rm -rf "$WORK/base/.github"
cp -R "$REPO/.github" "$WORK/base/.github"
for extra in ${SELFTEST_EXTRA:-}; do
  case "$extra" in
    /* | .. | ../* | */.. | */../*) die "SELFTEST_EXTRA takes paths relative to REPO_ROOT, without '..': '$extra'" ;;
  esac
  [ -e "$REPO/$extra" ] || die "SELFTEST_EXTRA path '$extra' does not exist in $REPO"
  echo "gate-selftest: DEVIATION base copy = HEAD + .github/ + $extra (from the working tree)"
  mkdir -p "$WORK/base/$(dirname "$extra")"
  rm -rf "${WORK:?}/base/$extra"
  cp -R "$REPO/$extra" "$WORK/base/$extra"
done

# ── build isolation ─────────────────────────────────────────────────────────

# Every workspace crate of the copies gets a profile override with no effect
# on behaviour (codegen-units, incremental). It changes the crate's unit hash,
# so in a shared target directory the copies' artefacts and REPO_ROOT's never
# stand in for each other (cargo hashes path packages by their path relative
# to the workspace, so identical checkouts would otherwise share units).
# codegen-units differs from planted.sh's override (251), so the two
# self-tests do not share units either. Third-party crates are untouched and
# reused.
manifests=$(cd "$WORK/base" && cargo metadata --no-deps --format-version 1 --offline 2>/dev/null |
  grep -o '"manifest_path":"[^"]*"' | sed 's/^"manifest_path":"//; s/"$//') ||
  die "cargo metadata failed in the base copy"
MEMBERS=$(printf '%s\n' "$manifests" | while IFS= read -r m; do
  awk '/^\[/ { pkg = ($0 ~ /^\[package\][[:space:]]*$/) }
       pkg && /^name[[:space:]]*=/ { sub(/^name[[:space:]]*=[[:space:]]*"/, ""); sub(/".*/, ""); print; exit }' "$m"
done | sort -u)
[ -n "$MEMBERS" ] || die "found no workspace crate in the base copy"
mkdir -p "$WORK/.cargo"
{
  echo "# Written by .github/scripts/gate-selftest.sh for the scratch copies below"
  echo "# this directory: a unit hash of their own for every workspace crate."
  for m in $MEMBERS; do
    printf '\n[profile.dev.package."%s"]\ncodegen-units = 253\nincremental = false\n' "$m"
  done
} >"$WORK/.cargo/config.toml"
: >"$WORK/units.txt"
for m in $MEMBERS; do
  for d in "$CARGO_TARGET_DIR"/*/build/"$m"/*; do
    if [ -d "$d" ]; then printf '%s\n' "$d"; fi
  done
done >"$WORK/units-before.txt"

# record_units DIR CARGO-ARGS...: appends to units.txt the unit directories
# that `cargo CARGO-ARGS` uses in the copy DIR: the artefacts it reports
# (--message-format=json) and, through cargo's debug log of
# compilation_files, the units it planned but never built (cargo creates their
# directories up front; a planted error leaves them empty). The arguments are
# those of the gate.sh job that ran there, so the units are the same.
record_units() {
  local dir=$1
  shift
  [ "$SHARED_TARGET" = 1 ] || return 0
  (cd "$dir" && CARGO_LOG=cargo::compiler::build_runner::compilation_files=debug \
    cargo "$@" 2>&1) |
    grep -oE '"/[^"]*/build/[^/"]+/[0-9a-f]+/out/' | tr -d '"' | sed 's|/out/$||' \
    >>"$WORK/units.txt" || true
}
record_clippy_units() {
  record_units "$1" clippy --workspace --all-targets --locked --message-format=json -- -D warnings
}
record_test_units() {
  record_units "$1" test --workspace --locked --no-run --message-format=json
}

# ── copies and checks ───────────────────────────────────────────────────────

# Copies are made before the scenario runs, outside command substitution, so
# that their names survive in this shell.
copy() {
  local d="$WORK/$1"
  rm -rf "$d"
  cp -R "$WORK/base" "$d"
  D=$d
}

# The unplanted copy is made once and shared by the clean-* scenarios, so
# cargo does not rebuild it for each of them.
clean() {
  if [ ! -d "$WORK/clean" ]; then
    cp -R "$WORK/base" "$WORK/clean"
  fi
  D=$WORK/clean
}

# A key in the shape of an AWS access key id, made at run time so that no key
# is ever written into this repository (the secret scan would flag it). Set in
# $FAKE_KEY. It assigns no locale variable (see urlencode in gate.sh).
fake_key() {
  local alphabet=ABCDEFGHIJKLMNOPQRSTUVWXYZ234567 n
  FAKE_KEY=AKIA
  for n in $(od -An -N16 -tu1 /dev/urandom); do
    FAKE_KEY+=${alphabet:$((n % 32)):1}
  done
}

# token_line TOKEN: the line planted-secret-allowlisted-file writes.
token_line() { printf '<!-- api_token = "%s" -->\n' "$1"; }

# A value that gitleaks' generic-api-key rule reports, made at run time like
# FAKE_KEY, set in $FAKE_TOKEN: 40 random characters, far above the rule's
# entropy threshold. The rule drops a value that contains one of its many
# stop words (`user`, `table`, ...), so the alphabet has no vowels, and each
# candidate is first shown to gitleaks alone, with its default rules and no
# allowlist, in the line the scenario plants; the first one it reports is
# taken. Returns 1 if none of 10 candidates is reported.
fake_token() {
  local alphabet=bcdfghjkmnpqrstvwxzBCDFGHJKLMNPQRSTVWXZ23456789 n try probe=$WORK/token-probe
  mkdir -p "$probe/tree"
  printf '[extend]\nuseDefault = true\n' >"$probe/config.toml"
  for try in 1 2 3 4 5 6 7 8 9 10; do
    FAKE_TOKEN=""
    for n in $(od -An -N40 -tu1 /dev/urandom); do
      FAKE_TOKEN+=${alphabet:$((n % ${#alphabet})):1}
    done
    token_line "$FAKE_TOKEN" >"$probe/tree/probe.html"
    rm -f "$probe/report.json"
    (cd "$probe/tree" && gitleaks dir . --config "$probe/config.toml" --no-banner --redact \
      --exit-code 0 --report-format json --report-path "$probe/report.json") >/dev/null 2>&1 || true
    if grep -q '"RuleID": "generic-api-key"' "$probe/report.json" 2>/dev/null; then
      return 0
    fi
    echo "gate-selftest: candidate token $try is not reported by gitleaks alone; trying another"
  done
  return 1
}

RESULTS=""
FAILED=0
VERDICTS=" " # "SCENARIO=ok" or "SCENARIO=bad", for each scenario that ran
RAN=" "

# record NAME JOB EXPECT VERDICT [LOG]
record() {
  if [ "$4" = ok ]; then
    VERDICTS="$VERDICTS$1=ok "
  else
    VERDICTS="$VERDICTS$1=bad "
    FAILED=1
    if [ -n "${5:-}" ] && [ -f "$5" ]; then
      echo "---- last lines of $(basename "$5")"
      tail -n 30 "$5"
      echo "----"
    fi
  fi
  RESULTS="$RESULTS$(printf '%-32s %-13s %-5s %s' "$1" "$2" "$3" "$4")
"
}

# check NAME DIR "JOB [ARGS]" EXPECT [PATTERN...]
#   EXPECT is pass or fail; every PATTERN must occur in the job's log.
check() {
  local name=$1 dir=$2 jobline=$3 expect=$4 log got verdict p
  shift 4
  log="$WORK/$name.log"
  echo "== $name: gate.sh $jobline (expect $expect)"
  # The expected reds must not reach a CI run's annotations or step summary.
  # shellcheck disable=SC2086 # the job and its arguments are separate words
  if (cd "$dir" && env -u GITHUB_ACTIONS -u GITHUB_STEP_SUMMARY -u GITHUB_OUTPUT \
    ./.github/scripts/gate.sh $jobline) >"$log" 2>&1; then got=pass; else got=fail; fi
  verdict=ok
  if [ "$got" != "$expect" ]; then
    verdict="WRONG (got $got)"
  else
    for p in "$@"; do
      if ! grep -Eq -- "$p" "$log"; then
        verdict="WRONG ($got, but the log lacks /$p/)"
        break
      fi
    done
  fi
  record "$name" "${jobline%% *}" "$expect" "$verdict" "$log"
}

# provable NAME JOB BASE: a planted red proves something only when the same
# job is green on the unplanted copy. Runs the scenario BASE first if it has
# not run yet; if BASE did not pass, records NAME as not provable and fails.
provable() {
  run_scenario "$3"
  case "$VERDICTS" in *" $3=ok "*) return 0 ;; esac
  record "$1" "$2" fail "WRONG (not provable: $3 did not pass)"
  return 1
}

plant_rust_test() { # DIR CRATE FILE BODY
  mkdir -p "$1/crates/$2/tests"
  printf '%s\n' "$4" >"$1/crates/$2/tests/$3.rs"
}

run_scenario() {
  local s=$1 d
  case "$RAN" in *" $s "*) return 0 ;; esac
  RAN="$RAN$s "
  case "$s" in
    clean-fmt) clean && check "$s" "$D" fmt pass '^fmt: every file of the workspace is formatted' ;;
    clean-clippy)
      clean && check "$s" "$D" clippy pass '^clippy: no warnings'
      record_clippy_units "$D"
      ;;
    clean-modes)
      # Whatever the number of cases at HEAD, some are executed in each mode.
      clean && check "$s" "$D" modes pass '^cases: [0-9]+ loaded, 0 with errors;' \
        '^mode vm: [1-9][0-9]* of [0-9]+ conformance case\(s\) executed, and none failed' \
        '^mode vm-shadow: [1-9][0-9]* of [0-9]+ conformance case\(s\) executed, and none failed' \
        '^mode jit: [1-9][0-9]* of [0-9]+ conformance case\(s\) executed, and none failed' \
        '^mode built: [1-9][0-9]* of [0-9]+ conformance case\(s\) executed, and none failed'
      ;;
    clean-secrets) clean && check "$s" "$D" secrets pass 'gitleaks found nothing' ;;
    planted-fmt)
      provable "$s" fmt clean-fmt || return 0
      copy "$s" && d=$D
      printf '\npub fn  gate_selftest_planted_fmt ( ) {}\n' >>"$d/crates/ryo-metrics/src/lib.rs"
      check "$s" "$d" fmt fail 'Diff in .*crates/ryo-metrics/src/lib.rs'
      ;;
    planted-clippy)
      provable "$s" clippy clean-clippy || return 0
      copy "$s" && d=$D
      printf '\n/// Planted by gate-selftest.\npub fn gate_selftest_planted_clippy() {\n    let unused = 1;\n}\n' \
        >>"$d/crates/ryo-metrics/src/lib.rs"
      check "$s" "$d" clippy fail 'unused variable: `unused`'
      record_clippy_units "$d"
      ;;
    planted-case)
      # A case that does not validate (here it names a rule that is not in
      # spec/rules.json) must fail the mode matrix. The error names the case
      # planted in this copy, so the suite read the copy's own conformance/.
      provable "$s" modes clean-modes || return 0
      copy "$s" && d=$D
      mkdir -p "$d/conformance/02-lexical/accept/gate-selftest/package"
      printf 'kind = "accept"\ntitle = "planted by gate-selftest"\nrules = ["R-0-0"]\n' \
        >"$d/conformance/02-lexical/accept/gate-selftest/case.toml"
      printf 'fn main() {}\n' >"$d/conformance/02-lexical/accept/gate-selftest/package/main.ryo"
      check "$s" "$d" "modes vm" fail \
        '02-lexical/accept/gate-selftest: rules: `R-0-0` is not a rule of spec/rules.json' \
        'the conformance suite did not validate'
      ;;
    planted-failing-case)
      # A case that validates and then fails must fail its mode: this one wants
      # an ordinary function to be refused. It is in a part of its own, which
      # conformance/not-yet.toml does not list.
      provable "$s" modes clean-modes || return 0
      copy "$s" && d=$D
      mkdir -p "$d/conformance/02-lexical/gate-selftest/reject/package"
      printf 'kind = "reject"\ntitle = "planted by gate-selftest"\nrules = ["R-2.1-1"]\n\n[expect]\nrejected_by = ["R-2.1-1"]\n' \
        >"$d/conformance/02-lexical/gate-selftest/reject/case.toml"
      printf 'fn main() {}\n' >"$d/conformance/02-lexical/gate-selftest/reject/package/main.ryo"
      check "$s" "$d" "modes jit" fail \
        '02-lexical/gate-selftest/reject.*: failed: ' \
        '^mode jit: [1-9][0-9]* cases executed: FAILS$' \
        'the conformance suite failed'
      ;;
    planted-no-case)
      # A suite in which nothing is executed must fail its mode, here one
      # without any case.
      provable "$s" modes clean-modes || return 0
      copy "$s" && d=$D
      rm -rf "$d/conformance"
      mkdir "$d/conformance"
      check "$s" "$d" "modes built" fail \
        '^mode built: 0 cases executed: FAILS: no case was executed in it$'
      ;;
    planted-case-groups)
      # The job counts the cases that the loader finds: one in a group that is
      # called package/, and one whose program holds a case.toml of its own,
      # which is a file like any other.
      provable "$s" modes clean-modes || return 0
      copy "$s" && d=$D
      rm -rf "$d/conformance"
      mkdir -p "$d/conformance/02-lexical/package/gate-selftest/package/package"
      printf 'kind = "accept"\ntitle = "planted by gate-selftest"\nrules = ["R-2.1-1"]\n' \
        >"$d/conformance/02-lexical/package/gate-selftest/case.toml"
      printf 'fn main() {}\n' >"$d/conformance/02-lexical/package/gate-selftest/package/main.ryo"
      printf 'not a case\n' >"$d/conformance/02-lexical/package/gate-selftest/package/case.toml"
      printf 'not a case\n' >"$d/conformance/02-lexical/package/gate-selftest/package/package/case.toml"
      check "$s" "$d" "modes vm" pass \
        '^mode vm: 1 of 1 conformance case\(s\) executed, and none failed'
      ;;
    planted-secret)
      provable "$s" secrets clean-secrets || return 0
      copy "$s" && d=$D
      fake_key
      mkdir -p "$d/docs"
      printf 'aws_access_key_id = %s\n' "$FAKE_KEY" >"$d/docs/gate-selftest-planted.txt"
      check "$s" "$d" secrets fail '"File": "docs/gate-selftest-planted.txt"'
      ;;
    planted-secret-git)
      # The same, on the path CI takes: in a git work tree gate.sh scans the
      # tracked and untracked, not ignored, files. The scratch copy becomes a
      # repository of its own (nothing is committed); the planted file is
      # untracked.
      provable "$s" secrets clean-secrets || return 0
      copy "$s" && d=$D
      git -C "$d" init -q
      fake_key
      mkdir -p "$d/docs"
      printf 'aws_access_key_id = %s\n' "$FAKE_KEY" >"$d/docs/gate-selftest-planted.txt"
      check "$s" "$d" secrets fail '"File": "docs/gate-selftest-planted.txt"'
      ;;
    planted-secret-legacy)
      # legacy/ is scanned like the rest of the tree: 0.1 still receives
      # security fixes, so a secret there leaks as much as one anywhere else.
      provable "$s" secrets clean-secrets || return 0
      copy "$s" && d=$D
      fake_key
      mkdir -p "$d/legacy"
      printf 'aws_access_key_id = %s\n' "$FAKE_KEY" >"$d/legacy/gate-selftest-planted.txt"
      check "$s" "$d" secrets fail '"File": "legacy/gate-selftest-planted.txt"'
      ;;
    planted-secret-allowlisted-file)
      # .github/gitleaks.toml admits one generic-api-key value in this file
      # (a public analytics token). Another value of that same rule in the
      # same file must still be found; it is not, if the entry is widened to
      # the whole file (no `condition = "AND"`, or no `targetRules`). The
      # clean baseline reports nothing, so a generic-api-key finding here is
      # the planted one.
      provable "$s" secrets clean-secrets || return 0
      if ! fake_token; then
        record "$s" secrets fail "WRONG (gitleaks reported none of 10 candidate generic-api-key values, even alone)"
        return 0
      fi
      copy "$s" && d=$D
      mkdir -p "$d/legacy/ryo_test_files/public"
      token_line "$FAKE_TOKEN" >>"$d/legacy/ryo_test_files/public/graphql_playground.html"
      check "$s" "$d" secrets fail '"File": "legacy/ryo_test_files/public/graphql_playground.html"' \
        '"RuleID": "generic-api-key"'
      ;;
    pg-elsewhere)
      # A test that connects to another database of the same server does not
      # satisfy the job. Both patterns are required: the planted test ran and
      # passed (so it did connect, and the red is not a failing test), and the
      # job is red for want of a connection to its own database, a message it
      # prints only after every test passed. planted.sh proves the other two
      # sides: red with no connection, green with one to the job's database.
      # The copy's own database tests are withheld first (they would connect
      # to the job's database), and the planted test follows the convention
      # for database tests (decision D-33), so the job selects it alone.
      copy "$s" && d=$D
      withhold_database_tests "$d" || {
        record "$s" postgres fail "WRONG (could not withhold the copy's database tests)"
        return 0
      }
      plant_rust_test "$d" ryo-pg gate_selftest_pg \
        'mod needs_database {
    #[test]
    #[ignore = "needs PostgreSQL: planted by the gate self-test"]
    fn gate_selftest_planted_pg_elsewhere() {
        let db = std::env::var("RYO_CI_ADMIN_DB").unwrap_or_else(|_| "postgres".to_string());
        let ok = std::process::Command::new("psql")
            .args(["-X", "-At", "-c", "SELECT 1", "-d", &db])
            .status()
            .expect("psql runs")
            .success();
        assert!(ok, "psql could not connect to the administration database");
    }
}'
      check "$s" "$d" postgres fail '^test needs_database::gate_selftest_planted_pg_elsewhere \.\.\. ok$' \
        'no test opened a connection to the CI database'
      record_test_units "$d"
      ;;
  esac
}

for s in $SCENARIOS; do
  run_scenario "$s"
done

echo
printf '%-32s %-13s %-5s %s\n' scenario job want verdict
printf '%s' "$RESULTS"
if [ "$FAILED" -ne 0 ]; then
  echo "gate-selftest: at least one scenario did not behave as expected" >&2
  exit 1
fi
echo "gate-selftest: every scenario behaved as expected"
