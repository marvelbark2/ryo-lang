# Ryo — General Production Gaps Tracker

> Companion to [`before_prod.md`](./before_prod.md).
> `before_prod.md` tracks the **shipping gates** (1–110).
> This file decomposes the **executive readiness gaps** into actionable line items so each one can be triaged, owned, and closed.
>
> **Status legend:** `todo` · `in-progress` · `done` · `wont-fix` · `out-of-scope`
> Last updated: 2026-04-21

---

## How to read this file

Every item below is a concrete, verifiable engineering task derived from a single sentence in the executive assessment of `before_prod.md`. Items are grouped by gap area (G1–G9) and numbered within each area so links remain stable when new items are appended.

When an item maps directly onto an item in `before_prod.md`, its number is referenced in the **Refs** column (e.g. `BP#11`).

---

## G1. TLS — native HTTPS termination (G1.1 – G1.18)

> Spec §5.4 defines the YAML schema (`tls.enabled`, `default`, `hosts`, `cert_file`, `key_file`, `min_version`, `alpn`, `client_auth`).
> Today: native TLS terminates in the runtime with YAML-driven cert/key loading, exact + wildcard SNI selection, default fallback, `min_version`, ALPN (`h2`, `http/1.1`), and `421 Misdirected Request` on SNI/Host mismatch. Remaining gaps are automation, reload, mTLS, and deployment/docs.

| #     | Item                                                            | Status | Refs  | Notes                                                                                                |
| ----- | --------------------------------------------------------------- | ------ | ----- | ---------------------------------------------------------------------------------------------------- |
| G1.1  | Add `tokio-rustls` (or `rustls` + `hyper-rustls`) to Cargo.toml | `done` | BP#11 | Landed with `rustls` + `rustls-pemfile` using the Rustls/AWS-LC provider path                        |
| G1.2  | Wire TLS acceptor into the listener loop                        | `done` | BP#11 | Worker-side TLS handshake keeps the existing non-`Send` request execution model intact               |
| G1.3  | Per-host SNI cert resolver                                      | `done` | BP#11 | Exact + longest-wildcard match implemented from `tls.hosts[*]`                                       |
| G1.4  | `tls.default` cert fallback                                     | `done` | BP#11 | Used when SNI is missing or unmatched                                                                |
| G1.5  | `421 Misdirected Request` on SNI vs Host header mismatch        | `done` | BP#11 | Enforced before route dispatch when `reject_sni_host_mismatch = true`                                |
| G1.6  | Cert hot-reload on file change (no restart)                     | `todo` | BP#11 | `notify` crate watcher → atomic swap of the resolver                                                 |
| G1.7  | Cert hot-reload via `SIGHUP`                                    | `todo` | BP#11 | Operator-driven reload as backup to file watcher                                                     |
| G1.8  | `min_version` enforcement (TLS 1.2 / 1.3)                       | `done` | BP#11 | Runtime YAML validates `1.2` / `1.3`; rustls server config is built with the selected protocol floor |
| G1.9  | Cipher suite policy (modern / intermediate)                     | `todo` | BP#11 | Default to rustls' modern profile; allow `intermediate` opt-in                                       |
| G1.10 | OCSP stapling                                                   | `todo` |       | Optional; deferred unless requested                                                                  |
| G1.11 | Session resumption (tickets / IDs)                              | `todo` |       | Performance win for HTTPS-heavy workloads                                                            |
| G1.12 | ALPN advertisement (`h2`, `http/1.1`)                           | `done` | G4.1  | Native TLS now advertises `h2` + `http/1.1`; `h2` requests run through a worker-local Hyper executor |
| G1.13 | Optional mTLS (`tls.client_auth = "required" \| "optional"`)    | `todo` |       | Useful for `internal` security mode                                                                  |
| G1.14 | Self-signed dev certs auto-generated for `*.local.test`         | `todo` |       | DX win; mirrors Caddy's local-CA flow                                                                |
| G1.15 | ACME / Let's Encrypt issuance (built-in or documented)          | `todo` |       | Either embed a small ACME client (e.g. `instant-acme`) **or** document Caddy / lego sidecar pattern  |
| G1.16 | Cert expiry metric (`ryo_tls_cert_expiry_seconds{host=...}`)    | `todo` |       | Prometheus gauge for alerting                                                                        |
| G1.17 | TLS handshake error metric + structured log                     | `todo` |       | Bucketed by reason (bad SNI, expired, protocol mismatch)                                             |
| G1.18 | Documented "TLS terminator in front" deployment guide           | `todo` | BP#92 | Still needed for operators who want nginx, Caddy, or Cloudflare in front despite native TLS          |

---

## G2. Graceful shutdown — full spec compliance (G2.1 – G2.10)

> Spec: drain in-flight requests up to `runtime.graceful_timeout`, then force-close. Today: signal handling and `graceful_shutdown()` are wired but the full timed drain + WebSocket close handshake are partial.

| #     | Item                                                               | Status        | Refs       | Notes                                                                                          |
| ----- | ------------------------------------------------------------------ | ------------- | ---------- | ---------------------------------------------------------------------------------------------- |
| G2.1  | Honor `runtime.graceful_timeout` from YAML config                  | `todo`        |            | Currently uses a hard-coded `CONN_LIFETIME_TIMEOUT`                                            |
| G2.2  | Two-phase drain: stop accepting → drain → force-close              | `in-progress` | BP#5, BP#6 | Phase 1 done via `set_shutting_down()`; phase 2 timed force-close needs explicit deadline      |
| G2.3  | `/readyz` returns 503 immediately on drain start                   | `done`        | BP#41      | Verify in test                                                                                 |
| G2.4  | New connections rejected with 503 during drain                     | `todo`        |            | Today the listener stops accepting; explicit 503 via dual-port admin socket would be better DX |
| G2.5  | WebSocket `CloseCode::Away` on drain                               | `done`        | BP#7       | Verify all subscribers receive close frame within timeout                                      |
| G2.6  | SSE streams sent a final `event: shutdown` and `[DONE]`            | `todo`        |            | Currently dropped abruptly on shutdown                                                         |
| G2.7  | Long-poll / streaming JSON producers cancelled cooperatively       | `todo`        |            | Use a `CancellationToken` plumbed into `stream_json` / `stream fn`                             |
| G2.8  | DB pool drain: wait for in-flight queries up to `query_timeout_ms` | `todo`        |            | Today the pool is dropped; in-flight queries are aborted                                       |
| G2.9  | Scheduled jobs allowed to finish current tick                      | `todo`        |            | `schedule {}` tasks should not be killed mid-run                                               |
| G2.10 | Force-close on deadline + structured `shutdown_summary` log line   | `todo`        |            | `{phase, drained, forced, duration_ms}` JSON                                                   |

---

## G3. Supervisor — system-grade lifecycle (G3.1 – G3.14)

> Today: user-scoped (`~/.ryo/state/apps/<name>/`), log rotation, restart backoff, `service generate`. Not yet: OS-exclusive locking, system service mode, clustering, health-driven restart.

| #     | Item                                                            | Status        | Notes                                                                                        |
| ----- | --------------------------------------------------------------- | ------------- | -------------------------------------------------------------------------------------------- |
| G3.1  | OS-exclusive lock on app state dir (e.g. `flock`)               | `todo`        | Replace pid-liveness heuristic with `fcntl(F_SETLK)` / `flock()`                             |
| G3.2  | System-wide mode (`/var/lib/ryo` instead of `~/.ryo`)           | `todo`        | Honor `XDG_*` and a `--system` flag                                                          |
| G3.3  | Drop privileges after bind (uid/gid)                            | `todo`        | Required to bind :443 then drop to non-root                                                  |
| G3.4  | Capability-based bind (Linux `CAP_NET_BIND_SERVICE`)            | `todo`        | Documented setcap recipe                                                                     |
| G3.5  | Health-check-driven restart (HTTP probe, not just process exit) | `todo`        | Periodic `/healthz` + custom probe URL; restart on N consecutive failures                    |
| G3.6  | Watchdog timer (kill if `/healthz` unreachable)                 | `todo`        |                                                                                              |
| G3.7  | `systemd` socket activation                                     | `todo`        | Enables zero-downtime cert rotation by reloading binary while keeping socket                 |
| G3.8  | `systemd` notify protocol (`NOTIFY_SOCKET`)                     | `todo`        | Send `READY=1`, `STOPPING=1`, `WATCHDOG=1`                                                   |
| G3.9  | `launchd` plist generator (macOS parity to `service generate`)  | `todo`        |                                                                                              |
| G3.10 | Windows service wrapper (or documented "not supported")         | `todo`        |                                                                                              |
| G3.11 | `ryo reload` — re-read config without dropping connections      | `todo`        | Map to SIGHUP                                                                                |
| G3.12 | Multi-instance / cluster mode                                   | `todo`        | Requires shared state design (e.g. external Postgres for `events` / scheduler leadership)    |
| G3.13 | Leader election for `schedule {}` in cluster mode               | `todo`        | Postgres advisory lock or external (etcd / Consul)                                           |
| G3.14 | Crash-loop circuit breaker (stop after N crashes / M minutes)   | `in-progress` | Backoff exists (500 ms → 30 s, reset after 60 s uptime); add absolute "give up" + alert hook |

---

## G4. HTTP protocol coverage (G4.1 – G4.10)

> Today: HTTP/1.1 only, plain TCP, no ALPN. Spec hints at HTTP/2 and HTTP/3 but no implementation.

| #     | Item                                                          | Status | Refs  | Notes                                                             |
| ----- | ------------------------------------------------------------- | ------ | ----- | ----------------------------------------------------------------- |
| G4.1  | HTTP/2 support over TLS (h2c not required)                    | `todo` | G1.12 | Hyper has `server::conn::http2`; gate behind ALPN                 |
| G4.2  | HTTP/2 SETTINGS tuning (max concurrent streams, frame size)   | `todo` |       | Configurable from `runtime.http2.*`                               |
| G4.3  | HTTP/2 server push (or explicit "no push" decision)           | `todo` |       | Push is largely deprecated; document `wont-fix`                   |
| G4.4  | HTTP/3 (QUIC) — research spike                                | `todo` |       | `quinn` + `h3` crates; defer to post-1.0 unless dogfooded         |
| G4.5  | `Expect: 100-continue` handling                               | `todo` |       | Required for big uploads from curl / Java clients                 |
| G4.6  | Trailers (HTTP/1.1 chunked + HTTP/2)                          | `todo` |       | Needed for gRPC-style streaming                                   |
| G4.7  | Connection: keep-alive tuning (max requests per conn)         | `todo` |       | Avoid long-lived conns hoarding workers                           |
| G4.8  | Honor `X-Forwarded-For` / `Forwarded` only from trusted CIDRs | `todo` |       | Currently logged as-is; spoofable                                 |
| G4.9  | Honor `X-Forwarded-Proto` for redirect / cookie `Secure` flag | `todo` |       | Same trust-CIDR gate                                              |
| G4.10 | Compression (gzip / brotli) — opt-in middleware               | `todo` |       | Negotiate via `Accept-Encoding`; per-route enable; size threshold |

---

## G5. Observability — production telemetry (G5.1 – G5.16)

> Today: per-request JSON access log, request IDs, basic `/metrics` Prometheus text, `/runtime` JSON, slow-query log. Missing: OTel, distributed tracing, committed schema, Grafana dashboards.

| #     | Item                                                                | Status | Refs  | Notes                                                                        |
| ----- | ------------------------------------------------------------------- | ------ | ----- | ---------------------------------------------------------------------------- |
| G5.1  | Per-route metric labels (currently global counters)                 | `todo` | BP#38 | `route="GET /users/:id"` label; bound cardinality (low-cardinality template) |
| G5.2  | OpenTelemetry (OTLP) exporter for traces                            | `todo` |       | `opentelemetry-otlp` crate; spans for request, handler, db query, ws frame   |
| G5.3  | OpenTelemetry exporter for metrics                                  | `todo` |       | Parallel to existing Prometheus path; pick one default                       |
| G5.4  | W3C `traceparent` / `tracestate` propagation                        | `todo` |       | Read inbound, attach to spans, propagate on outbound HTTP client             |
| G5.5  | Span context propagation through `parallel {}` / `schedule {}`      | `todo` |       | Use `tokio::task::Id` + tracing's `instrument`                               |
| G5.6  | Committed structured access-log schema (versioned)                  | `todo` |       | Document field names, types, examples; `schema_version` field                |
| G5.7  | Log levels controllable via env / config (`RYO_LOG`)                | `todo` |       | Today logs are always-on JSON; need `error/warn/info/debug/trace`            |
| G5.8  | Sampling policy for access logs (head sampler, error-always)        | `todo` |       | At high RPS, full log is expensive                                           |
| G5.9  | Sampling policy for traces                                          | `todo` |       | Default tail-based by error / latency                                        |
| G5.10 | Secrets scrubbing in logs (`Authorization`, `Cookie`, `Set-Cookie`) | `todo` | BP#65 | Already a known hard gap                                                     |
| G5.11 | Body redaction policy for logs (deny-list of fields)                | `todo` |       | `password`, `token`, `ssn`, `credit_card` etc.                               |
| G5.12 | Prebuilt Grafana dashboards (RED + USE)                             | `todo` |       | Ship JSON in `tools/dashboards/`                                             |
| G5.13 | Prebuilt alert rules (Prometheus)                                   | `todo` |       | Latency, error rate, restart count, cert expiry, panic count                 |
| G5.14 | Continuous profiling (pprof endpoint or pyroscope export)           | `todo` |       | `pprof-rs` for CPU/heap; behind admin port + auth                            |
| G5.15 | Per-handler heap allocation metric                                  | `todo` |       | Useful for catching leaks; optional                                          |
| G5.16 | Audit log channel (separate from access log) for security events    | `todo` |       | Auth failures, CSRF rejections, rate-limit hits                              |

---

## G6. Language / runtime stability (G6.1 – G6.12)

> Today: pre-1.0. Some semantics are tracked as ignored tests. Public API surface is not yet under a deprecation policy.

| #     | Item                                                                   | Status | Refs                                                         | Notes                                             |
| ----- | ---------------------------------------------------------------------- | ------ | ------------------------------------------------------------ | ------------------------------------------------- |
| G6.1  | Closure capture write-back (Executor + VM parity)                      | `todo` |                                                              | Currently behind ignored tests                    |
| G6.2  | `&&` / `                                                               |        | ` short-circuit semantics aligned across Executor / VM / JIT | `todo`                                            |  | Tracked ignored tests |
| G6.3  | `while` + `continue` divergence between Executor and VM                | `todo` |                                                              | Tracked ignored test                              |
| G6.4  | `for` loop semantics (range, iterator, index) — single source of truth | `todo` |                                                              | Document and pin via golden tests                 |
| G6.5  | Lambda / function value semantics under JIT                            | `todo` |                                                              | Cranelift path needs feature parity with Executor |
| G6.6  | Error propagation (`?` / `try` / `match`) — final form decided         | `todo` |                                                              | Spec §5 references; freeze before 1.0             |
| G6.7  | Type system: nullability, unions, type guards — final form             | `todo` |                                                              | `docs/06-types.md` is in flux                     |
| G6.8  | Stable evaluation order for expressions with side effects              | `todo` |                                                              | Document; add tests                               |
| G6.9  | Numeric semantics: integer overflow, float NaN, division-by-zero       | `todo` |                                                              | Pick policy (panic / saturate / wrap) per kind    |
| G6.10 | String semantics: byte vs char indexing, normalization                 | `todo` |                                                              | Currently "looks like JS"; commit                 |
| G6.11 | Module / import resolution algorithm — written down                    | `todo` |                                                              | `examples/modules/` exercises but not specced     |
| G6.12 | Public API surface frozen list (every exported builtin enumerated)     | `todo` | BP#78                                                        | Source of truth for deprecation policy            |

---

## G7. Ecosystem — package manager, stdlib, drivers (G7.1 – G7.14)

> Today: bundled stdlib only, no package manager, no third-party drivers, no registry.

| #     | Item                                                                      | Status | Notes                                                                           |
| ----- | ------------------------------------------------------------------------- | ------ | ------------------------------------------------------------------------------- |
| G7.1  | Package manifest format (`ryo.toml` / `ryo.json`) designed                | `todo` | Name, version, deps, target Ryo version, entrypoint                             |
| G7.2  | Package resolver (semver, lockfile)                                       | `todo` | Reproducible builds need `ryo.lock`                                             |
| G7.3  | CLI: `ryo add / remove / upgrade / install`                               | `todo` |                                                                                 |
| G7.4  | Local path / git deps                                                     | `todo` | Day-1 alternative to a registry                                                 |
| G7.5  | Public registry (or "use git only, document why")                         | `todo` | Decide: build registry vs lean on git like Go                                   |
| G7.6  | Stdlib LTS — pinned per Ryo version, semver                               | `todo` | Maps to BP#78                                                                   |
| G7.7  | Stdlib module list audited and documented                                 | `todo` | `docs/08-stdlib.md` exists; ensure parity with code                             |
| G7.8  | Postgres driver (first-party, production-grade)                           | `todo` | Already has SQLite; PG covered partially in tests via `RYO_TEST_PG_URL` (BP#56) |
| G7.9  | MySQL driver                                                              | `todo` |                                                                                 |
| G7.10 | Redis client (cache + pub/sub)                                            | `todo` |                                                                                 |
| G7.11 | S3-compatible object storage client                                       | `todo` | For uploads / backups                                                           |
| G7.12 | SMTP client (transactional email)                                         | `todo` | Spec hint exists in `spec/mail_config.md`                                       |
| G7.13 | Outbound HTTP client with retries / circuit breaker                       | `todo` | `http_client_test.ryo` exists; harden it                                        |
| G7.14 | Plugin / native extension ABI (or documented "single binary, no plugins") | `todo` | Ryo's "one static binary" story argues against; commit and document             |

---

## G8. Security — review, audit, hardened defaults (G8.1 – G8.16)

> Today: CSRF on, HttpOnly cookies, security headers, sane CORS, `cargo audit` in CI. Missing: third-party audit, secret manager integration, advanced policies, supply-chain attestation.

| #     | Item                                                                | Status | Refs  | Notes                                                                  |
| ----- | ------------------------------------------------------------------- | ------ | ----- | ---------------------------------------------------------------------- |
| G8.1  | Third-party security audit of server hot path                       | `todo` |       | Engage external review pre-1.0                                         |
| G8.2  | Threat model document published                                     | `todo` |       | STRIDE per subsystem (server, supervisor, db, ws)                      |
| G8.3  | Strict CSP defaults (nonce-based) for `web_app` mode                | `todo` | BP#22 | Today: basic security headers; CSP nonce + per-route override needed   |
| G8.4  | HSTS only when TLS confirmed (`Strict-Transport-Security`)          | `todo` | G1.x  | Auto-enable when `tls.enabled` and behind verified `X-Forwarded-Proto` |
| G8.5  | Subresource Integrity helper for emitted `<script>` / `<link>` tags | `todo` |       | HTML builder addition                                                  |
| G8.6  | Per-route + per-user rate limiting (today: per-IP only)             | `todo` | BP#12 | Token bucket keyed by authenticated subject                            |
| G8.7  | Auth-aware lockout (N failed logins → temporary lockout)            | `todo` |       |                                                                        |
| G8.8  | Secret manager backends: file / env / Vault / AWS SM / GCP SM       | `todo` | BP#85 | Pluggable `SecretProvider` trait                                       |
| G8.9  | Secret rotation hook (re-fetch on TTL)                              | `todo` |       | Required for short-lived DB creds                                      |
| G8.10 | Encryption-at-rest helpers for SQLite (SQLCipher) — opt-in          | `todo` |       | Document or implement                                                  |
| G8.11 | Argon2id password hashing as the recommended default                | `todo` |       | Audit current hashing builtins                                         |
| G8.12 | Constant-time comparison for tokens / signatures                    | `todo` |       | Audit; expose `crypto.eq_constant_time`                                |
| G8.13 | `cargo deny` + license + advisory policy                            | `todo` | BP#67 |                                                                        |
| G8.14 | SBOM (CycloneDX or SPDX) generated per release                      | `todo` | BP#68 |                                                                        |
| G8.15 | Signed release binaries + checksums                                 | `todo` | BP#69 | Sigstore / cosign or minisign                                          |
| G8.16 | `SECURITY.md` + private disclosure address + GPG key                | `todo` | BP#70 |                                                                        |

---

## G9. Out-of-scope today (operationally required) (G9.1 – G9.14)

> Items the spec marks out of current scope but that real production deployments still need to solve. We won't implement them all in core, but each one needs a documented path.

| #     | Item                                                                 | Status | Notes                                                                             |
| ----- | -------------------------------------------------------------------- | ------ | --------------------------------------------------------------------------------- |
| G9.1  | DB migration tool (up / down / dry-run / lock)                       | `todo` | BP#87 — either build (`ryo migrate`) or document a recommended external tool      |
| G9.2  | Backup story for SQLite (online backup API)                          | `todo` | Wrap `sqlite3_backup_*`; ship `ryo db backup` command                             |
| G9.3  | Backup story for Postgres                                            | `todo` | Document `pg_dump` recipe + restore drill                                         |
| G9.4  | Point-in-time recovery guidance                                      | `todo` | Per-engine doc                                                                    |
| G9.5  | Multi-tenant data isolation patterns documented                      | `todo` | Row-level security, schema-per-tenant, db-per-tenant tradeoffs                    |
| G9.6  | Tenant-scoped rate limiting                                          | `todo` | Builds on G8.6                                                                    |
| G9.7  | Tenant-scoped quotas (storage, requests, ws connections)             | `todo` |                                                                                   |
| G9.8  | Deep health checks (DB reachable, disk space, fd usage)              | `todo` | Today `/healthz` is process-only; add `/healthz?deep=1` or `/health/dependencies` |
| G9.9  | Disk-space watchdog (refuse writes below threshold)                  | `todo` |                                                                                   |
| G9.10 | File descriptor watchdog                                             | `todo` |                                                                                   |
| G9.11 | Memory watchdog (RSS soft cap → reject new requests with 503)        | `todo` |                                                                                   |
| G9.12 | Audit logging for admin actions (supervisor commands, config reload) | `todo` | Maps to G5.16                                                                     |
| G9.13 | Backup verification job (restore drill in CI)                        | `todo` |                                                                                   |
| G9.14 | Disaster recovery runbook                                            | `todo` | BP#96                                                                             |

---

## Cross-reference: gap → existing `before_prod.md` items

| Gap | Title                                | Closest BP item(s)                       |
| --- | ------------------------------------ | ---------------------------------------- |
| G1  | TLS                                  | BP#11, BP#92                             |
| G2  | Graceful shutdown                    | BP#5, BP#6, BP#7, BP#41                  |
| G3  | Supervisor — system-grade lifecycle  | BP#79, BP#84                             |
| G4  | HTTP protocol coverage               | (new gap — not currently in BP)          |
| G5  | Observability — production telemetry | BP#36–BP#45, BP#65                       |
| G6  | Language / runtime stability         | BP#71–BP#78                              |
| G7  | Ecosystem                            | (new gap — not currently in BP)          |
| G8  | Security — review, audit, defaults   | BP#22, BP#65, BP#67, BP#68, BP#69, BP#70 |
| G9  | Out-of-scope today                   | BP#87, BP#96                             |

---

## Progress summary

| Area                                            | Done  | In-progress | Todo    | Out of scope | Total   |
| ----------------------------------------------- | ----- | ----------- | ------- | ------------ | ------- |
| G1. TLS (G1.1 – G1.18)                          | 7     | 0           | 11      | 0            | 18      |
| G2. Graceful shutdown (G2.1 – G2.10)            | 1     | 1           | 8       | 0            | 10      |
| G3. Supervisor — system-grade (G3.1 – G3.14)    | 0     | 1           | 13      | 0            | 14      |
| G4. HTTP protocol coverage (G4.1 – G4.10)       | 0     | 0           | 10      | 0            | 10      |
| G5. Observability (G5.1 – G5.16)                | 0     | 0           | 16      | 0            | 16      |
| G6. Language / runtime stability (G6.1 – G6.12) | 0     | 0           | 12      | 0            | 12      |
| G7. Ecosystem (G7.1 – G7.14)                    | 0     | 0           | 14      | 0            | 14      |
| G8. Security (G8.1 – G8.16)                     | 0     | 0           | 16      | 0            | 16      |
| G9. Out-of-scope (G9.1 – G9.14)                 | 0     | 0           | 14      | 0            | 14      |
| **Total**                                       | **8** | **2**       | **114** | **0**        | **124** |

---

## Recommended attack order

1. **G1.6 → G1.7 + G1.18** — finish cert reload and the reverse-proxy deployment guide now that native TLS is in place.
2. **G2.1 → G2.10** — finish graceful shutdown to spec; cheap to land, removes a class of "we lost requests on deploy" bugs.
3. **G5.1 + G5.10 + G5.7** — per-route metrics, secrets scrubbing, log-level control. Smallest lift, biggest "feels production" gain.
4. **G3.1 + G3.7 + G3.8** — OS-exclusive lock + systemd socket activation + notify protocol. Makes Ryo a first-class Linux service.
5. **G8.1 + G8.16 + G8.13 + G8.14 + G8.15** — security audit, `SECURITY.md`, `cargo deny`, SBOM, signed releases. Compliance + trust.
6. **G6.1 → G6.12** — language stability freeze. Required before any "1.0" claim.
7. **G7.1 → G7.5** — package manager + lockfile. Required before there can be a third-party ecosystem.
8. **G4.1 + G4.8 + G4.9** — HTTP/2 over TLS, trusted-proxy header handling. Modern client expectation.
9. **G9.1 → G9.4 + G9.8** — migrations, backups, deep health. Operational table stakes.
10. The rest, opportunistically.
