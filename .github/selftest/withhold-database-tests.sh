# shellcheck shell=bash
# withhold-database-tests.sh: sourced by .github/selftest/planted.sh and
# .github/scripts/gate-selftest.sh; defines one function.
#
# withhold_database_tests DIR
#   Takes every database test of the scratch copy at DIR out of the postgres
#   job's reach without changing what compiles. The job runs the ignored tests
#   whose path contains `needs_database::` (decision D-33, .github/CI.md); this
#   renames that module under DIR/crates, in the source text and in file and
#   directory names alike, to `withheld_database`. The same tests still compile,
#   but the job's filter selects none of them, so a proof that needs "no test
#   connects" (or "only the planted test connects") holds whatever database
#   tests the committed tree has. Sets WITHHELD_FILES to the number of source
#   files it changed. Fails if any `needs_database` is left.
#
#   Plant a test of your own only after calling it, or its name is withheld too.
withhold_database_tests() {
  local dir=$1 f p
  WITHHELD_FILES=0
  while IFS= read -r -d '' f; do
    sed -i.withheld 's/needs_database/withheld_database/g' "$f"
    rm -f "$f.withheld"
    WITHHELD_FILES=$((WITHHELD_FILES + 1))
  done < <(grep -rl --null --include='*.rs' needs_database "$dir/crates" || true)
  # -depth: a directory's entries are renamed before the directory itself.
  while IFS= read -r -d '' p; do
    mv "$p" "$(dirname "$p")/withheld_database$(basename "$p" | sed 's/^needs_database//')"
  done < <(find "$dir/crates" -depth -name 'needs_database*' -print0)
  if grep -rq needs_database "$dir/crates" || [ -n "$(find "$dir/crates" -name 'needs_database*' -print -quit)" ]; then
    echo "withhold_database_tests: \`needs_database\` is still present under $dir/crates" >&2
    return 1
  fi
}
