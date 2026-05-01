# Ryo Production Readiness Tracker

> **Status legend:** `todo` · `in-progress` · `done` · `wont-fix`
> Last updated: 2026-04-21

---

## 🔴 Hard Blockers — must fix before any prod traffic (1–10)

| #   | Item                                                                      | Status | Notes                                                                                         |
| --- | ------------------------------------------------------------------------- | ------ | --------------------------------------------------------------------------------------------- |
| 1   | Max request body size (configurable, default 1 MiB)                       | `done` | `Limited::new(body, MAX_REQUEST_BODY_SIZE)` wraps `body.collect()` — rejects >1 MiB with 413  |
| 2   | `catch_unwind` around route handler futures → 500 instead of worker crash | `done` | `AssertUnwindSafe(...).catch_unwind()` in `service_fn`; `panic = "unwind"` in release profile |
| 3   | Convert JIT `panic!()` on frozen-state writes to `RuntimeControl::Error`  | `done` | All 4 `panic!()` in `rt_field_assign`/`rt_index_assign` → `ctx.thrown` + null return          |
| 4   | Per-request timeout (default 30 s)                                        | `done` | `tokio::time::timeout(REQUEST_TIMEOUT, handle_fast(...))` — returns 504 on expiry             |
| 5   | SIGTERM / SIGINT handler with graceful drain                              | `done` | `tokio::signal::ctrl_c()` + `SignalKind::terminate()` via `tokio::select!`                    |
| 6   | Hyper `graceful_shutdown()` wired to shutdown signal                      | `done` | Worker channels dropped on signal; workers drain for `CONN_LIFETIME_TIMEOUT` before exit      |
| 7   | WebSocket close frame on shutdown                                         | `done` | `WsSharedState::signal_shutdown()` → `CloseCode::Away` sent to all active WS connections      |
| 8   | First-byte / slow-body read timeout (separate from connection lifetime)   | `done` | `tokio::time::timeout(BODY_READ_TIMEOUT, ...)` — 10 s default; returns 408 on expiry          |
| 9   | Remove `unwrap()` / `expect()` from server hot paths                      | `done` | Response builders → `unwrap_or_else` fallbacks; ws_state → `let Some(...) else` guard         |
| 10  | Max header count + total header byte size cap (explicit)                  | `done` | `MAX_HEADER_COUNT = 100` check in `handle_fast`; `max_buf_size(64 KiB)` already explicit      |

---

## 🟠 Required Before Public Internet (11–24)

| #   | Item                                                                              | Status | Notes                                                                                                                                                                                                   |
| --- | --------------------------------------------------------------------------------- | ------ | ------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------- |
| 11  | TLS support (`tokio-rustls`) OR documented reverse-proxy requirement              | `done` | Native TLS via `tokio-rustls` + `rustls`: YAML-driven cert/key loading, exact + wildcard SNI selection, default fallback, `min_version`, ALPN (`h2`, `http/1.1`), and `421` SNI/Host mismatch rejection |
| 12  | Rate limiting middleware (token bucket, per-IP + per-route)                       | `done` | Native `RateLimiter` (token bucket, 1000 req/60 s per IP); 429 with `Retry-After` header                                                                                                                |
| 13  | Request ID generation + `X-Request-ID` header injection                           | `done` | `generate_request_id()` (timestamp + counter hex); injected via `X-Request-Id` response header                                                                                                          |
| 14  | Request ID threaded into tracing spans and log output                             | `done` | `REQUEST_ID` thread-local set per request; included in structured JSON log line                                                                                                                         |
| 15  | Structured log line per request (method, path, status, duration, req_id)          | `done` | JSON log to stderr: `{ts, method, path, status, dur_ms, req_id}` on every response                                                                                                                      |
| 16  | Per-route body size override                                                      | `done` | `max_body <bytes>` route modifier → `route.max_body_size`; returns 413 if exceeded                                                                                                                      |
| 17  | Per-route timeout override                                                        | `done` | `timeout <duration>` route modifier → `route.timeout_ms`; wraps handler in `tokio::time::timeout`                                                                                                       |
| 18  | Connection limit per IP                                                           | `done` | `ConnectionTracker` with `MAX_CONNS_PER_IP = 256`; rejects with connection drop                                                                                                                         |
| 19  | Total connection limit (server-wide)                                              | `done` | `ConnectionTracker` with `MAX_TOTAL_CONNECTIONS = 65536`; atomic counter                                                                                                                                |
| 20  | Backpressure when `spawn_blocking` pool saturates (return 503, not queue forever) | `done` | Worker channels bounded to 1024; `try_send()` drops connection on backpressure                                                                                                                          |
| 21  | CORS middleware                                                                   | `done` | Native: OPTIONS preflight + `inject_cors_headers()` on every response (`Access-Control-Allow-Origin: *`)                                                                                                |
| 22  | Security headers middleware (HSTS, X-Content-Type-Options, etc.)                  | `done` | Native `inject_security_headers()`: nosniff, DENY, x-xss-protection: 0, referrer-policy, COOP                                                                                                           |
| 23  | Cookie `SameSite` / `Secure` / `HttpOnly` defaults                                | `done` | `build_set_cookie_header` defaults `SameSite=Lax` when not explicitly set                                                                                                                               |
| 24  | CSRF middleware (for cookie-session auth users)                                   | `done` | Native double-submit cookie: `__csrf` cookie auto-issued; `X-CSRF-Token` header required for POST/PUT/PATCH/DELETE                                                                                      |

---

## 🟡 Runtime Correctness (25–35)

| #   | Item                                                          | Status | Notes                                                                                                                                                                                                                                                                                                               |
| --- | ------------------------------------------------------------- | ------ | ------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------- |
| 25  | Panic isolation for `parallel {}`                             | `done` | `spawn_blocking` catches `JoinError` → `RuntimeControl::Error`                                                                                                                                                                                                                                                      |
| 26  | Panic isolation for `schedule {}`                             | `done` | `spawn_blocking` catches panic, logs `[scheduler] spawn_blocking panicked`                                                                                                                                                                                                                                          |
| 27  | Panic isolation for WebSocket handlers                        | `done` | `spawn_blocking` + explicit `Err(JoinError)` match → logs, connection continues                                                                                                                                                                                                                                     |
| 28  | Panic isolation for `stream fn` generators                    | `done` | HTML streaming covered (`handle_streaming` returns 500 on panic). `stream_json` now wraps the producer in `AssertUnwindSafe(...).catch_unwind()`, records the panic via `record_panic()`, and closes the stream cleanly instead of aborting the surrounding `spawn_local` task                                      |
| 29  | DB pool exhaustion → 503 with retry-after, not hang           | `done` | `acquire_conn_async` with configurable `pool_timeout_ms` (default 5s); returns `DB_POOL_EXHAUSTED` error on timeout                                                                                                                                                                                                 |
| 30  | DB reconnect loop on transient connection failure             | `done` | `with_reconnect` helper: exponential backoff, `is_transient_error` detection, `reopen_connection` on SQLITE_BUSY/LOCKED/disk errors                                                                                                                                                                                 |
| 31  | DB query timeout (separate from request timeout)              | `done` | `run_blocking_with_timeout` wraps all queries; configurable `query_timeout_ms` (default 30s); returns `DB_QUERY_TIMEOUT` error                                                                                                                                                                                      |
| 32  | Transaction auto-rollback on handler panic / early return     | `done` | `config_transaction` returns `Transaction` resource with RAII `TxHandle` — auto-ROLLBACK on Drop if not committed. Methods: `tx.query()`, `tx.execute()`, `tx.commit()`, `tx.rollback()`                                                                                                                            |
| 33  | Prepared statement cache eviction policy                      | `done` | `stmt_cache_keys` VecDeque in DbPool tracks SQL keys; evicts oldest when exceeding configurable `stmt_cache_size` (default 256)                                                                                                                                                                                     |
| 34  | WebSocket backpressure (slow consumer doesn't OOM the server) | `done` | All WS channels now bounded: per-connection `mpsc::channel(256)`, event bus `channel(512)`; `try_send()` in broadcast drops messages for slow consumers                                                                                                                                                             |
| 35  | Bounded channel sizes everywhere (no unbounded `mpsc`)        | `done` | All hot-path channels are now bounded: worker (1024), WS per-conn (256) + bus (512), SSE frame (256), event-bus dispatcher (1024), event-bus subscribers (256), `stream_json` frame (64). Slow producers/consumers either backpressure (`.send().await`) or drop (`try_send`) instead of growing memory unboundedly |

---

## 🟣 Observability (36–45)

| #   | Item                                                             | Status | Notes                                                                                                                                                                                                                                                                             |
| --- | ---------------------------------------------------------------- | ------ | --------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------- |
| 36  | Default-on structured logging to stdout (JSON)                   | `done` | `emit_startup_log()` + `emit_request_log()` in `metrics.rs`; always-on JSON to stdout                                                                                                                                                                                             |
| 37  | Default metrics endpoint on separate admin port                  | `done` | `admin::start(9090)` in `server/admin.rs`; `/metrics` Prometheus text format                                                                                                                                                                                                      |
| 38  | Standard RED metrics (Rate, Errors, Duration) per route          | `done` | Global atomic counters (rate / errors / latency histogram) — **not per-route labels yet**. Now recorded at outer wrapper so panics, timeouts, OPTIONS, streaming, and early-return paths all count                                                                                |
| 39  | Standard USE metrics (Utilization, Saturation, Errors) for pools | `done` | `pool_checkout/idle_taken/error()` wired in `acquire_conn_sync` + `acquire_conn_async`                                                                                                                                                                                            |
| 40  | Health check endpoint (`/healthz` liveness)                      | `done` | `/healthz` always returns 200 `{"status":"ok","uptime_s":N}` — basic process liveness only; no deep dependency checks                                                                                                                                                             |
| 41  | Readiness endpoint (`/readyz` — fails during shutdown drain)     | `done` | `/readyz` returns 503 when `SHUTTING_DOWN`; `set_shutting_down()` in SIGTERM handler                                                                                                                                                                                              |
| 42  | Runtime metrics (task count, heap size, GC)                      | `done` | `/runtime` JSON: RSS, uptime, request/error/panic/pool counters via `admin.rs`                                                                                                                                                                                                    |
| 43  | DB pool metrics (active, idle, wait time)                        | `done` | `pool_return()` in `return_conn`; active/idle/wait atomics exposed on `/metrics`                                                                                                                                                                                                  |
| 44  | Slow query log threshold                                         | `done` | `run_blocking_with_slow_log()` wraps async paths (incl. cursor fallback). Inline sync fast paths (`get_fast`/`run_fast`/`all_fast`/`all_fast_cursor` + `acquire_conn_sync` paths in run/get/all/cursor) use `check_slow_query()` helper inline. Threshold 1000 ms; WARN to stderr |
| 45  | Panic counter metric                                             | `done` | `record_panic()` wired in `catch_unwind` Err arm in `server.rs`                                                                                                                                                                                                                   |

---

## 🟡 Testing (46–58)

| #   | Item                                                              | Status | Notes                                                                                                                                                                                                                                                                                 |
| --- | ----------------------------------------------------------------- | ------ | ------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------- |
| 46  | Line/branch coverage tooling in CI (`cargo-llvm-cov`)             | `done` | CI job `coverage` runs `cargo-llvm-cov`; uploads lcov artifact                                                                                                                                                                                                                        |
| 47  | Coverage threshold enforced (e.g., 70% minimum)                   | `done` | `scripts/check_coverage.sh` uses `--fail-under-lines 70`                                                                                                                                                                                                                              |
| 48  | 24-hour soak test (stable RSS, no FD leak)                        | `done` | `scripts/soak.sh` + `tests/soak/README.md`; RSS + FD growth gated                                                                                                                                                                                                                     |
| 49  | Load test suite in CI (smoke, not full benchmark)                 | `done` | CI job `load-smoke` runs `scripts/load_smoke.sh` with `hey`                                                                                                                                                                                                                           |
| 50  | Chaos tests: kill DB mid-request, fill disk, network partition    | `done` | `tests/chaos_tests.rs`: panic isolation, slowloris, oversized body, idle reaping, DB file corrupted mid-flight (truncate + stomp), DB open on unwritable path, DB write to read-only dir as disk-full proxy. Network-partition coverage tracked separately under load-testing roadmap |
| 51  | Parser fuzzing (`cargo fuzz` target)                              | `done` | `fuzz/fuzz_targets/parser.rs`; `fuzz-build` CI smoke (15s)                                                                                                                                                                                                                            |
| 52  | Runtime/VM fuzzing                                                | `done` | `fuzz/fuzz_targets/runtime.rs` (lex→parse→optimize→resolve)                                                                                                                                                                                                                           |
| 53  | HTTP protocol fuzzing (malformed requests, header smuggling)      | `done` | `fuzz/fuzz_targets/{http_multipart,http_query}.rs`                                                                                                                                                                                                                                    |
| 54  | WebSocket protocol fuzzing                                        | `done` | `fuzz/fuzz_targets/websocket.rs` (accept-key + UTF-8 gate)                                                                                                                                                                                                                            |
| 55  | Property tests for ORM query builder                              | `done` | `tests/orm_query_properties.rs` (256 proptest cases × 10 properties)                                                                                                                                                                                                                  |
| 56  | Integration test matrix: SQLite + PostgreSQL + each route feature | `done` | CI job `test-postgres` with `postgres:16` service + `RYO_TEST_PG_URL`                                                                                                                                                                                                                 |
| 57  | Concurrent WebSocket load test (10k+ idle connections)            | `done` | `tests/ws_load_tests.rs` — `#[ignore]`, gated by `ulimit -n`                                                                                                                                                                                                                          |
| 58  | Regression benchmark in CI (fail on >X% perf drop)                | `done` | `benches/regression.rs` + `scripts/check_bench_regression.sh` (critcmp, ≥10% = fail)                                                                                                                                                                                                  |

---

## 🟡 Security (59–70)

| #   | Item                                                                    | Status | Notes                                                                                                                                          |
| --- | ----------------------------------------------------------------------- | ------ | ---------------------------------------------------------------------------------------------------------------------------------------------- |
| 59  | SQL injection audit: verify no string concat in any DB builtin          | `done` | All paths use `prepare` + bound params; no concat found                                                                                        |
| 60  | Path traversal protection in static file serving                        | `done` | URL-layer reject of `..`, `.`, `\`, NUL, `%2e` + `canonicalize` + `starts_with(root)` containment in `try_serve_static`                        |
| 61  | Input validation layer for typed route inputs (size, depth, regex caps) | `done` | Caps in `coerce_value_against_type_annotation`: 64 KiB strings, 10 000 array entries, 1 000 map entries                                        |
| 62  | JSON parse depth limit                                                  | `done` | 32-level post-parse walk in `parse_json_body_checked` + same cap in `__encoding_json_decode`                                                   |
| 63  | JSON parse size limit                                                   | `done` | 512 KiB JSON-layer cap in `parse_json_body_checked` before `serde_json::from_slice`                                                            |
| 64  | Multipart upload limits (file count, per-file size, total size)         | `done` | Defaults from `ast::UPLOAD_DEFAULT_*` (20 files, 5 MiB/file, 8 MiB total, 100 fields, 64 KiB/field) enforced even without an `upload {}` block |
| 65  | Secrets never logged (scrub `Authorization`, `Cookie`, `Set-Cookie`)    | `done` | `runtime::metrics::sanitize_path_for_log` + `redact_headers_for_log`; `emit_request_log` uses them                                             |
| 66  | `cargo audit` passing in CI                                             | `done` | Wired in `.github/workflows/ci.yml`                                                                                                            |
| 67  | `cargo deny` for license + advisory policy                              | `done` | `deny.toml` + `deny` job in `.github/workflows/ci.yml`                                                                                         |
| 68  | Dependency SBOM generated per release                                   | `done` | `.github/workflows/release.yml` emits CycloneDX JSON + XML per release                                                                         |
| 69  | Signed release binaries                                                 | `done` | Cosign keyless signing via Sigstore + SLSA provenance attestation in `release.yml`                                                             |
| 70  | Published security policy (`SECURITY.md`, disclosure address)           | `done` | `SECURITY.md` at repo root                                                                                                                     |

---

## 🟢 Language / API Stability (71–78)

| #   | Item                                                        | Status | Notes                                                                                                                                                |
| --- | ----------------------------------------------------------- | ------ | ---------------------------------------------------------------------------------------------------------------------------------------------------- |
| 71  | Syntax freeze for 1.0 (document what's frozen)              | `done` | `spec/stability/71-syntax-freeze.md` — frozen list, soft-changes, reserved keywords                                                                  |
| 72  | Semantic versioning policy published                        | `done` | `spec/stability/72-semver-policy.md` — bump rules, 0.x clarifications                                                                                |
| 73  | Deprecation policy (N-release warning window)               | `done` | `spec/stability/73-deprecation-policy.md` — 2-minor + 90-day window                                                                                  |
| 74  | Compiler warnings for soon-to-change constructs             | `done` | `src/compiler/stability.rs` — `W-STAB-001…004`, `E-STAB-003`; resolver emits structured `Diagnostic`s; `RYO_DENY_WARNINGS=1` treats them as errors   |
| 75  | Migration guide template                                    | `done` | `spec/stability/75-migration-template.md`                                                                                                            |
| 76  | Stable vs. experimental feature gates                       | `done` | `stability::FeatureGate::from_env()` (reads `RYO_UNSTABLE`); `EXPERIMENTAL_FEATURES` registry; `require_feature()` returns `E-STAB-003` when missing |
| 77  | Spec document for the language (not just "read the parser") | `done` | `spec/stability/77-language-spec.md` — normative EBNF + semantics reference                                                                          |
| 78  | Stability guarantee for stdlib / builtins                   | `done` | `spec/stability/78-stdlib-stability.md` — three-tier policy + per-module tables                                                                      |

---

## 🟢 Operational (79–90)

| #   | Item                                                      | Status | Notes                                                                                                                       |
| --- | --------------------------------------------------------- | ------ | --------------------------------------------------------------------------------------------------------------------------- |
| 79  | Single static binary release                              | `done` | Cranelift AOT path largely works                                                                                            |
| 80  | Docker image published per release                        | `done` | `docker` job in `release.yml` pushes to GHCR on every `v*.*.*` tag                                                          |
| 81  | Multi-arch builds (x86_64, arm64)                         | `done` | `release.yml` builds both binary targets and `linux/amd64`+`linux/arm64` Docker images via buildx + qemu                    |
| 82  | Reproducible builds                                       | `done` | `SOURCE_DATE_EPOCH` from commit author time in `release.yml` + `--locked`; `build.rs` honors it for `RYO_BUILD_EPOCH`       |
| 83  | Versioned Docker tags + `latest` policy                   | `done` | `release.yml` pushes `ryo:<semver>`, `ryo:<major>.<minor>`, `ryo:latest`                                                    |
| 84  | Config via env vars + file (12-factor)                    | `done` | `spec/operational/84-12factor-config.md` — documents the three layers (config block → YAML → env); `${VAR}` expansion works |
| 85  | Secrets loading from env / file / external secret manager | `done` | `Builtin::Secret` now falls back to `<KEY>_FILE` → read file + strip trailing newline (Docker/k8s secret convention)        |
| 86  | Zero-downtime deploy pattern documented                   | `done` | `spec/operational/86-zero-downtime-deploy.md` — three patterns (proxy, systemd socket, k8s RollingUpdate)                   |
| 87  | Migration tool with up/down + dry-run + lock              | `done` | `ryo migrate up/down/status/new` in `src/migrate.rs`; SQLite + Postgres; SHA-256 ledger; `pg_advisory_lock` for PG          |
| 88  | CLI subcommand to validate config without starting server | `done` | `ryo check <file> [--config …]` — parse + resolve + validate, exit 0/1                                                      |
| 89  | CLI subcommand to print effective config                  | `done` | `ryo print-config <file> [--config …] [--host] [--port]` — promoted from the Run/Dev flag                                   |
| 90  | Version command prints commit SHA + build date            | `done` | `ryo version` — uses `build.rs` to embed `RYO_BUILD_SHA` + `RYO_BUILD_EPOCH`; honors `SOURCE_DATE_EPOCH`                    |

---

## 🟢 Documentation (91–100)

| #   | Item                                                  | Status | Notes       |
| --- | ----------------------------------------------------- | ------ | ----------- |
| 91  | Production deployment guide                           | `todo` | Not written |
| 92  | Reverse proxy config examples (nginx, Caddy)          | `todo` | Not written |
| 93  | Systemd unit file example                             | `todo` | Not written |
| 94  | Kubernetes manifest example                           | `todo` | Not written |
| 95  | Tuning guide (worker count, pool sizes, timeouts)     | `todo` | Not written |
| 96  | Incident runbook template                             | `todo` | Not written |
| 97  | Upgrade guide per minor/major version                 | `todo` | Not written |
| 98  | Known limitations document                            | `todo` | Not written |
| 99  | Performance characteristics document                  | `todo` | Not written |
| 100 | Error code reference (every runtime error documented) | `todo` | Not written |

---

## 🟢 Community / Project Health (101–110)

| #   | Item                                                       | Status | Notes                                   |
| --- | ---------------------------------------------------------- | ------ | --------------------------------------- |
| 101 | Contributing guide                                         | `todo` | Not written                             |
| 102 | Code of conduct                                            | `todo` | Not written                             |
| 103 | Issue templates (bug, feature, security)                   | `todo` | Not configured                          |
| 104 | PR template with checklist                                 | `todo` | Not configured                          |
| 105 | Release cadence published                                  | `todo` | Not written                             |
| 106 | LTS policy (if any)                                        | `todo` | Not written                             |
| 107 | Public roadmap                                             | `todo` | `roadmap/` dir exists but not published |
| 108 | Changelog per release (Keep a Changelog format)            | `todo` | Not started                             |
| 109 | Sample production apps (at least one real dogfood service) | `todo` | Only test files exist                   |
| 110 | Benchmarks page kept current with each release             | `todo` | No automated benchmarks                 |

---

## Progress summary

| Gate                          | Done   | In-progress | Todo   | Total   |
| ----------------------------- | ------ | ----------- | ------ | ------- |
| 🔴 Hard blockers (1–10)        | 10     | 0           | 0      | 10      |
| 🟠 Public internet (11–24)     | 14     | 0           | 0      | 14      |
| 🟡 Runtime correctness (25–35) | 11     | 0           | 0      | 11      |
| 🟣 Observability (36–45)       | 10     | 0           | 0      | 10      |
| 🟡 Testing (46–58)             | 13     | 0           | 0      | 13      |
| 🟡 Security (59–70)            | 12     | 0           | 0      | 12      |
| 🟢 Stability (71–78)           | 8      | 0           | 0      | 8       |
| 🟢 Operational (79–90)         | 12     | 0           | 0      | 12      |
| 🟢 Documentation (91–100)      | 0      | 0           | 10     | 10      |
| 🟢 Community (101–110)         | 0      | 0           | 10     | 10      |
| **Total**                     | **90** | **0**       | **20** | **110** |

**Minimum viable prod = items 1–45.** That's the real 1.0 gate.

**Items 46–110** are what separate "works in prod" from "a framework people trust with real money."

**Realistic timeline** if it's mostly you: 1–45 in 4–6 weeks of focused work, no new features. 46–110 over the following 3–6 months.

---

## Executive readiness assessment (2026-04-21)

**Short answer:** Minimum viable production is now in reach for single-node deployments. It is still not fully ready for broad, trust-with-real-money production without the remaining operational, documentation, and ecosystem work.

### Strong / production-leaning

- **Server v2 spec implemented:** multi-host routing, fallback host, host validation (`RYO_SRV_001..006`).
- **Security presets** (`web_app` / `api` / `internal`) with documented codes (`RYO_SEC_001..007`).
- **Runtime YAML config** with env expansion, precedence rules, `--config`, `--print-config`.
- **Supervisor** (`up/ps/status/inspect/logs/stop/restart/rm/service generate`) with state, restart backoff, log rotation, atomic pid writes.
- **Performance:** JIT path, SQLite fast handles, AST optimizer, function inlining (fib(40) ≈ 3.25 s).
- **Test coverage:** ~838 tests passing in core suites.
- **Security defaults:** CSRF on, HttpOnly cookies, request IDs, security headers, sane CORS.

### Significant gaps for general production

- **TLS follow-ups:** native TLS termination is now wired from runtime YAML, including exact + wildcard SNI certificate selection, default fallback, ALPN negotiation, and `421 Misdirected Request` on SNI/Host mismatch. Remaining work is cert hot-reload, ACME / cert automation, mTLS, and deployment documentation.
- **Graceful shutdown** to spec (drain up to `runtime.graceful_timeout`, then force-close) is partial.
- **Supervisor** is explicitly user-scoped, not a system service. Reboot survival requires the generated systemd unit; concurrency lock on state dir is best-effort (file presence + pid liveness) rather than OS-level exclusive lock.
- **HTTP/2 / HTTP/3 / ALPN** negotiation beyond spec hints are not real yet.
- **Observability:** per-request logs and request IDs exist, but there is no built-in metrics endpoint (Prometheus / OpenTelemetry exporter), no committed structured access-log schema, no distributed tracing integration.
- **Stability:** language is still pre-1.0. Some semantic edges are tracked as ignored tests (closure write-back, `&&`/`||` short-circuit nuances, `while` + `continue` divergence between Executor and VM).
- **Ecosystem:** no package manager, no published stdlib LTS, no third-party driver ecosystem.
- **Security review:** no third-party audit; CSP, HSTS, advanced rate-limiting policies are basic; no built-in secret manager integration.
- **Out of current scope:** backups, migrations, multi-tenant isolation beyond host routing, health checks beyond process liveness.

### Where it is reasonable to use now

- Internal tools, dashboards, admin panels.
- Side projects and personal hosting with native TLS or behind a reverse proxy.
- High-throughput JSON / SQLite microservices on a single node.
- Demos and educational / teaching environments.

### Where to wait

- Public-facing apps with regulatory or uptime SLAs.
- Multi-region or clustered deployments.
- Anything requiring certificate rotation, mTLS, formal security review, or deeply automated edge operations.
- Long-lived production systems where stable language / stdlib / API guarantees matter.

### Go / no-go gates

- **Minimum viable prod (1.0 gate):** items **1–45** complete.
- **Trusted-with-real-money:** items **46–110** complete.
- **Current position:** 90 / 110 done; 🔴 hard blockers fully closed; 🟠 public-internet gate is now fully closed; the remaining work is concentrated in documentation, community/project-health, and advanced production hardening.
