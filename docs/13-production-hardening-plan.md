# Production Hardening Plan

> **Historical planning document.** This document captures the original production readiness plan.
> For current status see [docs/00-source-of-truth.md](00-source-of-truth.md) and the `roadmap/` directory.

This document defines the execution plan to move Ryo from active development to a production-hardened 1.0 line.

The plan favors reliability over feature velocity.

---

## Goals

1. Ship a stable language core with predictable behavior.
2. Keep CI green with no untracked regressions.
3. Reach operational readiness for real backend workloads.
4. Establish release discipline and compatibility guarantees.

---

## Definition Of Done (Production-Hardened)

Ryo is considered production-hardened only when all items below are true:

- `cargo test` passes in CI across supported platforms.
- Ignored tests are either removed or converted into active, passing tests.
- Parser, executor, and JIT behavior is consistent for supported language features.
- Security checks and dependency vulnerability scans run continuously.
- Baseline observability exists: structured logs, metrics, and trace hooks.
- Backward compatibility policy for 1.x is published and enforced.
- Release checklist and incident-response workflow are documented.

---

## Workstream Plan

## Phase 0 - Baseline Stabilization (Week 1-2)

Objective: remove ambiguity about current quality status.

Tasks:

- [ ] Create a CI quality gate requiring green `cargo test` before merge.
- [ ] Convert known flaky or ignored tests into tracked issues with owners and due dates.
- [ ] Add a daily test health report (pass/fail trend, new failures, ignored count).
- [ ] Freeze non-critical feature additions until P0 test stability is complete.

Exit criteria:

- Main branch test suite is consistently green for 7 consecutive days.
- No unowned red test or ignored test item remains.

## Phase 1 - Language Semantics Freeze (Week 3-6)

Objective: lock down behavior that causes developer surprise.

Tasks:

- [ ] Finalize lambda/closure semantics and document them in syntax docs.
- [ ] Define canonical scoping and mutability behavior in edge cases.
- [ ] Add parity tests for parser -> executor -> JIT for each supported construct.
- [ ] Reject or defer ambiguous features that do not meet the simplicity bar.

Exit criteria:

- Semantics specification is complete and merged.
- Parity test suite passes for all supported constructs.

## Phase 2 - Security And Robustness (Week 5-8)

Objective: harden runtime behavior under malformed or hostile inputs.

Tasks:

- [ ] Add fuzzing targets for lexer, parser, and route/request handling.
- [ ] Add dependency CVE scanning in CI with severity thresholds.
- [ ] Review HTML escaping, static file serving, and body parsing paths.
- [ ] Add security regression tests for XSS, path traversal, and malformed payloads.

Exit criteria:

- Security checks run on every PR.
- High and critical vulnerability backlog is zero.

## Phase 3 - Operational Readiness (Week 7-10)

Objective: support real service operation and incident handling.

Tasks:

- [ ] Standardize request timeouts, connection limits, and shutdown behavior.
- [ ] Add health/readiness endpoints and documented defaults.
- [ ] Add structured logging fields for request lifecycle and errors.
- [ ] Export core metrics (throughput, latency, error rate, memory, GC activity).

Exit criteria:

- Soak test passes for 24h without crash or memory growth regression.
- p95/p99 latency and resource usage are within defined SLO targets.

## Phase 4 - Tooling And Release Discipline (Week 9-12)

Objective: reduce operational and upgrade risk for users.

Tasks:

- [ ] Publish a 1.x compatibility contract and deprecation policy.
- [ ] Add release checklist (tests, security scan, benchmark check, docs sync).
- [ ] Provide migration notes for behavior changes.
- [ ] Ensure docs are synced from executable source of truth (`tests/` and `ryo_test_files/`).

Exit criteria:

- Two consecutive release candidates pass full checklist with no rollback.
- Upgrade path for previous minor version is documented and validated.

---

## Ownership Model

- Language Core Owner: syntax, parser, resolver semantics.
- Runtime Owner: executor, GC, JIT parity and performance.
- Server Owner: HTTP/WebSocket behavior, middleware, static serving.
- Quality Owner: CI health, test policy, release checklist enforcement.
- Security Owner: vulnerability triage, threat modeling, secure defaults.

Each checklist item must have one owner and one due date.

---

## Metrics Dashboard (Track Weekly)

### Current Baseline (2026-04-06)

| Metric                    | Current Value                         | Target (1.0)               |
| ------------------------- | ------------------------------------- | -------------------------- |
| Source lines (src/)       | 31,809                                | —                          |
| Source files              | 54                                    | —                          |
| Test files                | 30                                    | —                          |
| Test lines                | 16,988                                | —                          |
| Total tests               | 374 passing                           | green CI, zero ignored     |
| Failing tests             | 1 (`html_escaping_in_attributes`)     | 0                          |
| Ignored tests             | 8 (7 closure/lambda in exec_tests)    | 0                          |
| Direct dependencies       | 30                                    | audited, pinned            |
| Transitive dependencies   | 532                                   | CVE-scanned weekly         |
| `unsafe` blocks in src/   | ~169                                  | each audited and justified |
| `.unwrap()` in prod paths | ~55 (22 in server.rs, 17 in exec.rs)  | 0 in request-serving code  |
| CI automation             | none                                  | full pipeline on every PR  |
| Benchmarks                | none (manual .ryo files only)         | automated regression gates |
| CVE scanning              | not installed (`cargo audit` missing) | blocking on high/critical  |

### Tracking Categories

**1. Test Health**

- Total tests / passing / failing / ignored — track week over week.
- Days since last red main branch.
- Time to fix broken main (from first failure to green).
- Ignored test count trend (must go to zero before 1.0).

**2. Code Quality**

- `.unwrap()` count in `src/server/` and `src/runtime/exec.rs` (high-risk paths).
- `unsafe` block count — new unsafe must include justification comment.
- Clippy warning count (currently manual; must reach zero in CI).
- Test-to-source ratio (currently 16,988 test lines / 31,809 src lines = 0.53).

**3. Security Surface**

- `cargo audit` vulnerability count by severity (high, critical, moderate).
- Dependency staleness: days since last `cargo update` run.
- Input validation coverage: request body size limits, query string limits, header count limits (all currently missing).
- Fuzzing target count and corpus coverage for lexer, parser, and HTTP paths.

**4. Runtime Performance**

- HTTP route latency: p50 / p95 / p99 under 100 concurrent connections.
- Requests per second for JSON response benchmark route.
- Memory usage (RSS) after 10k requests — detect leaks.
- JIT compilation time per function (cold start cost).
- No benchmarks exist today — first milestone is establishing baselines.

**5. Operational Readiness**

- Graceful shutdown: does server drain in-flight requests before exit.
- Soak test duration without crash or memory growth (target: 24h).
- Connection limit enforcement (`MAX_CONNS_PER_WORKER = 1024`): tested under load.
- Error rate under sustained traffic (5xx / total).

**6. Release Discipline**

- Release checklist pass rate (not yet established).
- Docs-to-code sync gap: count of features in tests with no docs coverage.
- Days between releases.
- Breaking change count per release.

---

## Risks And Mitigations

### R1. Single Maintainer (Severity: Critical)

**What happens:** One person holds all context for parser, executor, JIT, server, GC, and ORM. If unavailable for any reason, the project stalls entirely. No code review, no second opinion on architectural decisions, no release backup.

**Current evidence:** No CONTRIBUTORS file, no `.github/` directory, no CI reviewers. All roadmap documents written by single author.

**Mitigations:**
- [ ] Write architecture decision records (ADRs) for major subsystems so a newcomer can understand design intent.
- [ ] Document the "why" behind every `unsafe` block (169 blocks currently unjustified or minimally commented).
- [ ] Identify 1-2 contributors for focused areas (e.g., someone for the HTTP layer, someone for the JIT layer).
- [ ] Establish bus-factor documentation: build instructions, release process, known gotchas, module dependency map.

**Residual risk:** High until at least one additional contributor can independently ship a release.

### R2. Unsafe Code Density in JIT Layer (Severity: High)

**What happens:** The JIT layer uses `std::mem::transmute` on Cranelift code pointers (5 transmute sites in `src/runtime/jit/mod.rs` and `lowering.rs`), plus 60+ `unsafe extern "C"` functions in `runtime_calls.rs`. A bug in code generation or pointer lifetime produces undefined behavior — segfaults, memory corruption, or silent data corruption.

**Current evidence:** No runtime validation of JIT function pointers before invocation. No guard pages or signal handlers.

**Mitigations:**
- [ ] Wrap `JitFnPtr` in a validated newtype that checks pointer alignment and executable memory range before call.
- [ ] Add integration tests that exercise every JIT runtime call with edge-case inputs (NaN, max int, empty string, null).
- [ ] Run Cranelift's own test suite against Ryo's codegen output.
- [ ] Consider a "JIT-off" safe mode for debugging (interpreter-only fallback).

**Residual risk:** Medium after mitigations — transmute is inherently unsafe but can be bounded.

### R3. Panics on Live Request Paths (Severity: High)

**What happens:** 22 `.unwrap()` calls in `server.rs` and 17 in `exec.rs` mean a malformed request, race condition, or unexpected state can crash the entire worker. In a 4-worker setup, one bad request takes out 25% of capacity.

**Current evidence:**
- `exec.inject_state(server_state.as_ref().unwrap())` — panics if state init was skipped.
- `ok_slots.lock().unwrap()[i] = Some(val)` → `Arc::try_unwrap(ok_slots).unwrap().into_inner().unwrap()` — triple unwrap chain in parallel execution.
- Snapshot restoration: three `.as_ref().unwrap()` in sequence with no fallback.

**Mitigations:**
- [ ] Replace all `.unwrap()` in `server.rs` with `?` and proper error types (return 500 instead of panic).
- [ ] Replace parallel execution unwrap chains in `exec.rs` with `match` + error propagation.
- [ ] Add a panic hook that logs the crash context and restarts the worker instead of killing the process.
- [ ] Write targeted tests: send malformed JSON, oversized bodies, missing content-type to live routes.

**Residual risk:** Low after replacement — Rust's `?` operator makes this straightforward.

### R4. No CI/CD Pipeline (Severity: Critical)

**What happens:** No automated testing on push or PR. Regressions land silently. The 1 current failure (`html_escaping_in_attributes`) and 8 ignored tests prove that quality is already drifting without a gate. No clippy, no audit, no benchmark regression checks.

**Current evidence:** No `.github/workflows/` directory. `make test` exists but is manual-only.

**Mitigations:**
- [ ] Add GitHub Actions workflow: `cargo clippy`, `cargo test`, `cargo audit` on every PR.
- [ ] Block merge on any test failure (zero-tolerance policy for main branch).
- [ ] Add nightly job for `cargo test -- --ignored` to track deferred test convergence.
- [ ] Add weekly `cargo audit` with Slack/email alert on new high/critical CVEs.

**Residual risk:** Near-zero after setup — CI is a solved problem.

### R5. No Request Size Limits (Severity: High)

**What happens:** The HTTP server accepts unbounded request bodies and query strings. An attacker (or buggy client) can send a 10GB JSON payload and `serde_json` will attempt to parse it into memory, causing OOM and server crash. Same for deeply nested JSON (stack overflow).

**Current evidence:** No `Content-Length` validation in `server.rs`. Query string passed directly from hyper with no length check. No max header count.

**Mitigations:**
- [ ] Add configurable `max_body_size` (default 10MB), `max_query_length` (default 8KB), `max_header_count` (default 100).
- [ ] Return 413 Payload Too Large before reading body into memory.
- [ ] Add `serde_json` depth limit or use `serde_json::StreamDeserializer` for incremental parsing.
- [ ] Add load test that sends oversized payloads and verifies server rejects without crash.

**Residual risk:** Low after limits are enforced.

### R6. Feature Creep Delays Stability (Severity: Medium)

**What happens:** New features keep landing while existing behavior is undefined. The 7 ignored closure/lambda tests show that core language semantics are unfinished while the roadmap already plans WebSocket v2, ORM streams, and scheduling. Each new feature increases the surface area that must be stabilized.

**Current evidence:** 7 deferred closure tests (`exec_closure_captures_latest_value`, `exec_nested_closure_captures_multiple_scopes`, etc.). Roadmap spans 12+ planned features across 8 documents.

**Mitigations:**
- [ ] Hard feature freeze during Phase 0 and Phase 1 (weeks 1-6).
- [ ] Define "supported" vs "experimental" feature tiers — experimental features can break between releases.
- [ ] Require every new feature PR to include tests that cover edge cases, not just happy path.
- [ ] Track feature-to-test coverage ratio: no feature ships without matching test count.

**Residual risk:** Medium — requires discipline enforcement, which is harder with a single maintainer.

### R7. JIT / Executor Behavior Divergence (Severity: Medium)

**What happens:** The tree-walking executor and the Cranelift JIT produce different results for the same program. Users get different behavior depending on which backend runs. This erodes trust and makes debugging nearly impossible.

**Current evidence:** No systematic parity test suite exists. JIT tests (`jit_tests.rs`) exist but do not compare output against executor for the same input programs.

**Mitigations:**
- [ ] Build a parity test harness: run every program through both executor and JIT, diff outputs.
- [ ] Start with arithmetic, string ops, and control flow — expand to closures, structs, and streams.
- [ ] Any divergence blocks the PR that introduced it.
- [ ] If parity cannot be achieved for a construct, mark it JIT-unsupported and document clearly.

**Residual risk:** Low once parity suite is in place and enforced in CI.

### R8. GcCell Thread-Safety Assumption (Severity: Medium)

**What happens:** `GcCell<T>` uses `UnsafeCell` with manual `unsafe impl Send` and `unsafe impl Sync`, relying on the invariant that values are only accessed from a single-threaded `tokio::task::LocalSet` per worker. If any code path sends a `GcCell` value across thread boundaries (e.g., a shared cache, a cross-worker channel), the result is data races and undefined behavior with no compile-time protection.

**Current evidence:** Comment in `value.rs` states the assumption. No compile-time enforcement.

**Mitigations:**
- [ ] Add a debug-mode assertion that checks thread ID on every `GcCell` access.
- [ ] Audit all `Arc<Value>` usage to confirm values never escape their worker LocalSet.
- [ ] Consider replacing `GcCell` with `RefCell` (which panics on concurrent borrow) for debug builds.
- [ ] Document the invariant formally and add a CI lint that greps for cross-thread `Value` sends.

**Residual risk:** Low if the single-threaded invariant holds. High if parallel features ever need shared mutable state across workers.

### R9. Docs Drift From Implementation (Severity: Low)

**What happens:** Documentation describes behavior that no longer matches the runtime. Developers build against stale docs and find unexpected behavior. Already partially mitigated by the source-of-truth policy (see `docs/00-source-of-truth.md`).

**Current evidence:** Docs previously claimed "566 tests passing" when actual count differed. Multiple syntax examples in docs not verified against current parser.

**Mitigations:**
- [ ] Add a CI step that runs all code examples from docs as actual tests.
- [ ] Tag each doc section with the test file that validates it.
- [ ] Require docs update in the same PR that changes behavior.
- [ ] Weekly review of docs-to-test coverage gaps.

**Residual risk:** Near-zero if docs are tied to executable tests.

### Risk Priority Matrix

| Risk                        | Severity | Likelihood | Impact                         | Phase |
| --------------------------- | -------- | ---------- | ------------------------------ | ----- |
| R4. No CI/CD                | Critical | Certain    | Regressions land silently      | P0    |
| R1. Single maintainer       | Critical | High       | Project stalls                 | P0-P4 |
| R3. Panics on request paths | High     | High       | Server crashes on bad input    | P0    |
| R5. No request size limits  | High     | High       | OOM / DoS                      | P2    |
| R2. Unsafe JIT code         | High     | Medium     | Segfault / memory corruption   | P1    |
| R6. Feature creep           | Medium   | High       | Stability delayed              | P0-P1 |
| R7. JIT/executor divergence | Medium   | Medium     | Inconsistent behavior          | P1    |
| R8. GcCell thread safety    | Medium   | Low        | Data races if invariant breaks | P2    |
| R9. Docs drift              | Low      | Medium     | Developer confusion            | P4    |

---

## Immediate Next Actions

1. Assign owners for all Phase 0 tasks.
2. Open tracking issues for every ignored or known-failing test path.
3. Start weekly production-hardening review with metrics snapshot.
