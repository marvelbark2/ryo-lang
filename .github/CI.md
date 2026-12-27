# Continuous integration

Task T-G-05 of the Ryo 1.0 plan. Every job that checks something runs one
job of `.github/scripts/gate.sh`; the workflows only install tools. So the
command below runs on a workstation exactly what the job runs:

```sh
.github/scripts/gate.sh <job>
```

`gate.sh` respects `CARGO_TARGET_DIR` when it is set (the shared local target
directory). CI leaves it unset and caches each workspace's `target/`.

| Workflow | Runs | Jobs (`gate.sh` job) |
|---|---|---|
| `gate.yml` | every push to `main` and `ryo-1.0`, every pull request, the merge queue | fmt, clippy, test, release-profile, layering, unsafe-audit, deny, audit, secrets, miri, modes (matrix `vm`, `vm-shadow`, `jit`, `built`), postgres (PostgreSQL 15 and 17), h2spec, autobahn, and `Gate`, which is green only if all of them are |
| `legacy.yml` | changes under `legacy/` (and to the files it uses) | the 0.1 suite, through `.github/scripts/legacy-test.sh legacy` |
| `release.yml` | tags `v0.1.*`; manual runs, which never publish | 0.1.x binaries, SBOM, signatures and image, built from `legacy/`; the image is pushed only after every release job succeeded, on a tag push |
| `nightly.yml` | a daily `schedule` (see below); manually | fuzz-list and fuzz (a matrix over the targets found), long |
| `bench.yml` | a daily `schedule` (see below); manually | bench, on the self-hosted runner `ryo-bench`, only when the variable `RYO_BENCH_RUNNER` is `true` |
| `gate-selftest.yml` | changes to the gate, to the files its planted defects go into or rely on (the list is in the workflow), and a weekly `schedule` (see below); manually | `.github/selftest/planted.sh <repo-root>` and `.github/scripts/gate-selftest.sh <repo-root>` (see below) |

**Schedules run only from the default branch.** GitHub fires `schedule`
triggers only for the workflow files on the repository's default branch
(`main`). Until the 1.0 tree is on `main`, `nightly.yml`, `bench.yml` and the
weekly run of `gate-selftest.yml` run only when started by hand
(`workflow_dispatch`); their other triggers work on `ryo-1.0` as written.

## Settings the workflows read

| Setting | Kind | Effect |
|---|---|---|
| `RYO_BENCH_RUNNER` | repository variable (Settings > Secrets and variables > Actions > Variables) | When `true`, `bench.yml` runs the benchmarks on a self-hosted runner labelled `ryo-bench`. Otherwise its job is skipped and a job on a hosted runner reports that no benchmark ran. Set it once that runner is registered (owner decision OD-2). Because the benchmarks are a workflow of their own, with their own concurrency group, an offline runner never holds back `nightly.yml`. |

## Proving that the gate tests what it says

Two scripts plant one defect per scenario in a scratch copy of the committed
tree (`git archive HEAD` plus the working tree's `.github/`), run one
`gate.sh` job there, and require the job to be red for the planted reason and
green without it. Neither writes to the repository.

| Script | Proves |
|---|---|
| `.github/selftest/planted.sh <repo-root>` | the clean copy passes test, layering and unsafe-audit; a planted failing test, the illegal edges `ryo-rt -> ryo-syntax` and `ryo-http -> ryo-rt`, and `unsafe` in `ryo-syntax` turn them red (and `unsafe` in the four crates of plan ch. 4.5 does not); with the copy's database tests withheld (`withhold-database-tests.sh` renames their `needs_database` modules), the postgres job is red when no test connects and green when one planted database test connects to its database, which it then drops |
| `.github/scripts/gate-selftest.sh <repo-root>` | fmt, clippy, the mode matrix (a case that does not validate, one that fails, and a suite without any case turn it red; a case in a group called `package` is counted), the secret scan (a planted key is found outside `legacy/` and inside it, and the one allow-listed value hides no other secret in its file), and a postgres job whose only selected test connects to another database (red) |

With `CARGO_TARGET_DIR` set (a shared target directory), both scripts build
the copies' workspace crates with a profile override written above the copies
(`<work>/.cargo/config.toml`), so those units never share a hash with the
repository's own builds, and both remove those units when they finish.

`xtask` finds the workspace it checks when it runs (from the
`CARGO_MANIFEST_DIR` that `cargo run` sets, else through
`cargo locate-project --workspace`), never from a path compiled into it. So
checkouts that share a target directory, and therefore a compiled `xtask`,
each check their own tree, and `gate.sh` needs no per-checkout build of it.

## What is red today, and why

- **secrets** is green. `legacy/ryo_test_files/ops/certs/key.pem`, the 0.1
  ops sample's TLS key, used to be issued by a developer's local certificate
  authority; it was replaced by a self-signed pair made for the sample alone,
  which gets a narrow allowlist entry (that path and the `private-key` rule
  only). The old key stays in the history and is treated as exposed.
- **postgres** runs the database tests of `ryo-pg`: the SP-2 spike's live
  tests (T-PG-01), and those of the connections and the codecs (T-PG-02). It
  fails when no test connected to its database: that is the point of the job.
- **deny** and **audit** report RustSec advisories against both lock files.
  Licences, bans (path dependencies of the unpublished workspace crates are
  allowed) and sources are clean. The advisories are resolved by updating the
  lock files, which the integrator owns, as part of the M0 security gate.
- **legacy.yml** is red: the 0.1 suite has known failures, and the watchdog
  stops the `stream_tests` binary, which never ends, after 180 s.
- **miri** needs a nightly toolchain with the `miri` component; CI installs
  it. Without it the job fails, never passes. It runs the tests of `ryo-rt`
  and of `ryo-vm`, one crate after the other, and each has to be right by
  itself. When no test of a crate ran under Miri the job says so in plain
  words; it then passes only while that crate contains no `unsafe` code, and
  fails once it does. (The check for `unsafe` skips whole-line comments and
  counts every other occurrence of the word, so it can only err towards
  failing.)
- **nightly long** runs every `#[ignore]`d test except the database tests
  (every `needs_database::` test, which the postgres job runs on each push)
  and those skipped by name: `real_specification` in
  `xtask/tests/spec_rules.rs` (T-G-03), and the tests of `ryo-sig`'s surface
  lint whose names begin so (T-SL-01), need `RYO_SPEC`, the path of the
  specification, which is untracked (owner decision OD-1), so CI cannot set
  it. `gate.sh long` says so in its log whenever `RYO_SPEC` is unset; locally,
  set it to run them.
- Two guards are proved by local runs only, not by a self-test scenario CI
  repeats: Miri failing when a crate contains `unsafe` but no test of it ran
  under Miri, and the release-profile job failing when the budget test ran no
  test.
- **modes** passes although parts of the language are missing. It fails on a
  case that does not validate or that fails, and in a mode in which no case was
  executed. A case that cannot be right before another piece of the compiler
  exists stands in `conformance/not-yet.toml` beside the task that writes the
  piece; it is run, and its answer decides nothing. No program is run yet, so
  the four modes show the same: the answers of the check.

## What the release-profile job costs

`gate.sh release-profile` runs `cargo clippy --release -p ryo-base
--all-targets -- -D warnings` and `cargo test --release -p ryo-base --test
bb_render_budget` (T-G-06's bound: 10,000 diagnostics rendered in at most
50 ms by each renderer; the test compiles only with debug assertions off, so
neither debug clippy nor the test job sees it), then the tests `overhead` of
`ryo-conform` (T-CF-01), `start` of `ryo-cli` (T-TL-01: at most 30 ms from the
start of `ryo check` to its first diagnostic) and `speed` of `ryo-lsp` (T-LS-01:
at most 300 ms from a change in an editor to the diagnostics, in a package of
5,000 lines), which debug builds ignore.
It is a job of its own in `gate.yml`, running beside the debug builds, so it
adds no time to the gate as long as it finishes before clippy and test do.
Measured on an 8-core workstation for `ryo-base` alone: 46 s from an empty
target directory (85 crates compiled in the release profile), 9 s with a warm
one; the three medians were 13.5, 14.6 and 10.0 ms. The three other tests build
the front end in the release profile, which takes a few minutes more from an
empty directory. A hosted runner has fewer and slower cores, so expect longer
on a cache miss. The bounds are timing tests on a shared machine: if one ever
fails there while passing on a quiet one, that is noise to report to its
owner, not a reason to loosen the gate here.

## Benchmarks: what is not implemented yet

`bench.yml` runs every benchmark target and stores the results as an
artefact. Two things that the plan asks of benchmarks are not implemented:

- **Comparison against recorded baselines** (plan ch. 6.4(5): no benchmark of
  an earlier milestone may regress by more than 5% without a recorded
  decision). Nothing compares a run with an earlier one, so a regression is
  not caught. The task that adds such a check is T-PF-01 ("CI fails on a
  regression beyond a stated tolerance"), in phase 7. No task wires a
  comparison into CI for the milestones before it, although M2 to M4 are
  gated against the 0.1 baseline B0 that T-G-04 records.
- **Running on every change to a measured path** (plan ch. 6.3). Benchmarks
  run daily and by hand only. No task of the plan owns this trigger.

## Contract for database tests

The postgres job creates a fresh database `ryo_ci_<random>` and gives its URL
to the tests in `RYO_TEST_DATABASE_URL` only. After the tests it reads the
server's count of client sessions opened to that database
(`pg_stat_database.sessions`) and fails if the count did not rise.

A database test (decision D-33):

- is `#[ignore = "needs PostgreSQL: <why>"]`, so the test job, which has no
  database, never runs it;
- sits under a module named `needs_database` (for example
  `mod needs_database { mod live; }`), so that its path contains
  `needs_database::`. The postgres job runs exactly these tests with
  `cargo test --workspace -- --ignored needs_database::`, and nightly long
  skips them;
- reads `RYO_TEST_DATABASE_URL` and fails loudly, naming the variable, when it
  is unset, so a run that forgot the database is red, not quietly empty;
- may create tables and enum types in the database it is given, and must not
  rely on other tests' objects: names carry a per-process suffix, and the
  database is dropped after the job.

Locally, against the PostgreSQL of the development machine:

```bash
psql -h /tmp -d postgres -c 'CREATE DATABASE ryo_dev_tests'
RYO_TEST_DATABASE_URL='postgresql:///ryo_dev_tests?host=/tmp' cargo test --workspace -- --ignored needs_database::
psql -h /tmp -d postgres -c 'DROP DATABASE ryo_dev_tests WITH (FORCE)'
```

## The h2spec job

`ryo-http`'s HTTP/2 drivers must pass h2spec (task T-HT-03). The test
`crates/ryo-http/tests/h2spec.rs` is `#[ignore]`d and reads the binary's path
from `H2SPEC`; without it, it fails loudly rather than pass having checked
nothing. The h2spec job builds h2spec from a pinned commit of its source
(`go install`, checked against the Go checksum database), sets `H2SPEC` and
runs `gate.sh h2spec`, which fails if the test did not run. Nightly long
skips the test when `H2SPEC` is unset (decision D-37(6): the binary is built
only in CI). To run it locally, build h2spec yourself and:

```bash
H2SPEC=/path/to/h2spec .github/scripts/gate.sh h2spec
```

## The Autobahn job

`ryo-http`'s WebSocket connection must pass the Autobahn test suite (task
T-HT-06), all but its sections on compression, which the server does not offer.
The test `autobahn_passes` in `crates/ryo-http/tests/ws_autobahn.rs` is
`#[ignore]`d and reads the path of the suite's `wstest` program from
`AUTOBAHN`; without it, it fails loudly. The job runs the suite from its
published image, pinned by digest: `AUTOBAHN` names a script of two lines that
starts `wstest` in that image, on the host's network and with the directory of
the test's files. `gate.sh autobahn` fails if the test did not run, and the
test fails if fewer cases ran than the suite has. Nightly long skips the test
when `AUTOBAHN` is unset. To run it with a `wstest` of your own:

```bash
AUTOBAHN=/path/to/wstest .github/scripts/gate.sh autobahn
```

## The jobs of the 0.1 `ci.yml`, and where they went

| 0.1 job | Now |
|---|---|
| Check & Clippy | `gate.yml` fmt and clippy for the new workspace. The 0.1 tree is frozen, so its lints are not gated |
| Tests (SQLite) | `legacy.yml` (the 0.1 suite, unchanged) and `gate.yml` test (the new workspace) |
| Tests (PostgreSQL) | `gate.yml` postgres, which now fails when no test connected. The 0.1 job passed without a single database test running, and 1.0 has no SQLite (owner decision OD-3) |
| Coverage (cargo-llvm-cov, 70%) | dropped: 1.0 measures rule coverage of the conformance suite (plan ch. 6.1), which T-CF-01 starts |
| Security Audit | `gate.yml` audit, for both workspaces |
| cargo-deny | `gate.yml` deny, for both workspaces |
| Fuzz targets build-smoke | `nightly.yml` fuzz, for each target of the packages under `fuzz/`; the 0.1 targets are frozen with `legacy/` |
| Load-smoke | dropped: a 0.1 measurement; T-G-04 records the 0.1 baseline and T-PF-01 the 1.0 measurements |
| Regression bench | only partly carried: `bench.yml` runs the benchmarks on the fixed runner (OD-2) and stores the results, but does not yet compare them with a baseline as the 0.1 job compared a pull request with `main` (see "Benchmarks: what is not implemented yet") |
| Ignored Tests Report | `nightly.yml` long, which runs the `#[ignore]`d tests |
