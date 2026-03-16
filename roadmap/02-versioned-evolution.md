# Versioned Evolution Plan

**Ryo Language — Phase-by-Phase Roadmap from 0.1 to 1.0**

---

## Overview

```
v0.1  ──► v0.2  ──► v0.3  ──► v0.4  ──► v0.5  ──► v0.6  ──► v0.7  ──► v0.8  ──► v0.9  ──► v1.0
Prototype  Core    Language  Runtime  Runtime  Tooling  Ecosystem  Stability  Pre-release  Stable
           Core    Complete  Maturity  Perf      MVP     Growth
```

> **Current state:** v0.1 is complete. The interpreter, HTTP server, HTML SSR, streams, structs, events, and SQLite integration all work. Breaking changes are expected until v0.6.

---

## v0.1 — Prototype ✅ (Current)

**Goal:** Prove the language concept. Show that a useful web server can be written in a single `.ryo` file.

### Completed Features

| Area    | Feature                                                    | Status |
| ------- | ---------------------------------------------------------- | ------ |
| Core    | Lexer, Parser, AST, Resolver, Tree-walking interpreter     | ✅      |
| Core    | `let` / `mut`, arithmetic, comparison, logical operators   | ✅      |
| Core    | `if/else`, `while`, `loop`, `for..in`, `break/continue`    | ✅      |
| Core    | `fn`, recursion, lambdas `x => expr`, implicit return      | ✅      |
| Core    | `match` expression with guards                             | ✅      |
| Core    | `??` null coalesce, `?.` optional chaining                 | ✅      |
| Core    | `catch =>` inline error handling                           | ✅      |
| Core    | String interpolation `$"..."`                              | ✅      |
| Core    | Objects `{ k: v }`, Arrays `[...]`, dot access             | ✅      |
| Core    | `struct` declarations, `impl` methods                      | ✅      |
| Core    | `event` declarations, `emit`, event handlers + guards      | ✅      |
| Core    | `stream { emit }`, `stream fn`, lazy pipelines             | ✅      |
| Core    | `parallel(source, limit?, keep_order?)` concurrent streams | ✅      |
| Core    | `\|>` pipe operator, `map/filter/reduce/collect/take/each` | ✅      |
| Server  | `server { }` block, `get/post/put/delete/patch` routes     | ✅      |
| Server  | Path params `{id}`, query params `?name`                   | ✅      |
| Server  | `req.body` parsing (JSON, form-urlencoded)                 | ✅      |
| Server  | `json()`, `text()` responses                               | ✅      |
| Server  | `static` file serving                                      | ✅      |
| Server  | Middleware `use`                                           | ✅      |
| Server  | `state { }` block for shared server state                  | ✅      |
| HTML    | `html { }` blocks, `${expr}` interpolation, auto-escaping  | ✅      |
| HTML    | `if/else`, `for..in` inside HTML blocks                    | ✅      |
| HTML    | HTML components (functions returning `html { }`)           | ✅      |
| HTML    | Deferred `<@Component />` streaming                        | ✅      |
| Types   | `type` declarations with required/optional/array fields    | ✅      |
| Types   | Route `body: TypeName` validation, auto-400 responses      | ✅      |
| DB      | SQLite via `std/db/sqlite` (`open`, `exec`, `query`)       | ✅      |
| Modules | `import { fn } from "./module"`                            | ✅      |
| Stdlib  | `print`, `range`, `clock`, `sleep`, `to_number`            | ✅      |
| Stdlib  | String methods, array methods, math module                 | ✅      |

---

## v0.2 — Core Language Completion

**Goal:** Close all language gaps. Every construct stated in the spec must work. No partial features.

**Theme:** *Completeness over novelty.*

### Language Features

| Feature                                    | Priority | Notes                                                                  |
| ------------------------------------------ | -------- | ---------------------------------------------------------------------- |
| `catch \|e\|` block form with error access | P0       | `let x = expr catch \|e\| { log(e); null }`                            |
| Ternary shorthand `a ? b : c`              | P0       | Final syntax decision — consider adopting `if/else` expression instead |
| Compound assignment `-=`, `*=`, `/=`, `%=` | P0       | Already have `+=`                                                      |
| `type` aliases `type ID = number`          | P0       | Structural alias, not new type                                         |
| String escape sequences `\n`, `\t`, `\r`   | P0       | Already partial                                                        |
| Multi-line strings                         | P1       | `"""..."""` heredoc forms                                              |
| Destructuring `let { a, b } = obj`         | P1       | Object and array destructuring                                         |
| Spread operator `{ ...base, extra: 1 }`    | P1       | For objects and arrays                                                 |
| `const` top-level declarations             | P1       | Immutable module-level constants                                       |
| Recursive type references                  | P1       | `type Node { children: [Node] }`                                       |
| Optional chaining on method calls          | P1       | `obj?.method()` — partial already                                      |
| `in` operator for arrays and objects       | P2       | `"key" in obj`                                                         |

### Runtime / VM

| Improvement                 | Notes                                                                              |
| --------------------------- | ---------------------------------------------------------------------------------- |
| Deterministic resolver pass | All variable slots pre-computed; eliminate runtime name lookups in hot paths       |
| Error propagation chain     | Error values carry stack traces for better diagnostics                             |
| Panic recovery              | Internal interpreter panics recovered; always return a 500, never crash the server |

### Standard Library

| Addition                    | Notes                                   |
| --------------------------- | --------------------------------------- |
| `str.split(sep)`            | Returns array of strings                |
| `str.replace(from, to)`     | String replacement                      |
| `str.slice(start, end)`     | Substring extraction                    |
| `str.index_of(sub)`         | First occurrence index, -1 if not found |
| `arr.slice(start, end)`     | Array slicing                           |
| `arr.reverse()`             | In-place or copy reversal               |
| `arr.sort(fn?)`             | Optional comparator                     |
| `arr.find(fn)`              | First matching element or null          |
| `arr.flat()`                | Flatten one level                       |
| `keys(obj)` / `values(obj)` | Object iteration                        |

### Web Framework

| Feature                                    | Notes                               |
| ------------------------------------------ | ----------------------------------- |
| `json(data, status)` — status code support | `json(data, 201)`, `json(err, 400)` |
| `redirect(url, code?)`                     | 302 default, configurable           |
| `req.headers` access                       | Map of request headers              |
| `res.header(key, value)`                   | Set response header                 |
| Custom `headers { }` block in routes       | Static header declarations          |

### Breaking Changes
- String interpolation syntax finalized: `$"..."` with `{expr}` inside. The `"${expr}"` variant is deprecated.
- `catch =>` and `catch |e| =>` arrow form only. Block form `catch |e| { }` added.

### Migration Strategy
- `ryo migrate 0.2` command scans `.ryo` files and suggests automated fixes.
- Deprecation warnings at compile time for removed syntax.

---

## v0.3 — Language Maturity

**Goal:** The language feels complete. Developers writing non-trivial applications don't hit sharp edges.

**Theme:** *Fill in the real-world gaps developers will actually hit.*

### Language Features

| Feature                                                 | Priority | Notes                                                             |
| ------------------------------------------------------- | -------- | ----------------------------------------------------------------- |
| Union types `string \| number`                          | P0       | Simple union, not full algebraic types                            |
| Enum declarations `enum Status { Pending Active Done }` | P0       | String-backed enums with exhaustive match                         |
| Interface / protocol declarations                       | P1       | Structural — any struct with the right methods satisfies          |
| Generics (limited)                                      | P2       | `fn first<T>(list: [T]) -> T?` — bounded to collections initially |
| Pattern matching enums                                  | P0       | `match status { Status.Pending => ... }`                          |
| `import *` and re-export                                | P1       | `export { fn1, fn2 }` from module files                           |
| Named return via `return` from blocks                   | P1       | Block expressions with explicit return value                      |
| Guard clauses in `match`                                | P0       | Already in events, unify with match syntax                        |
| String formatting `fmt(template, args)`                 | P1       | Structured string formatting beyond interpolation                 |
| `assert(cond, msg)` builtin                             | P1       | For invariant expression                                          |
| Numeric literals with underscores                       | P1       | `1_000_000` for readability                                       |
| Bitwise operators `&`, `\|`, `^`, `<<`, `>>`            | P2       | For low-level work                                                |

### Runtime / VM

| Improvement                            | Notes                                                                    |
| -------------------------------------- | ------------------------------------------------------------------------ |
| Bytecode compilation target (internal) | Compiler emits Ryo bytecode; interpreter stays but is backed by bytecode |
| Stack-based VM prototype               | Replaces tree-walker for all non-HTML paths                              |
| Tail call optimization                 | Prevent stack overflow in recursive patterns                             |
| Constant folding                       | `2 * 3 + 4` computed at compile time                                     |

### Standard Library

| Module       | Contents                                                       |
| ------------ | -------------------------------------------------------------- |
| `std/json`   | `parse(str)`, `stringify(value)`, `format(value)`              |
| `std/fs`     | `read(path)`, `write(path, data)`, `exists(path)`, `list(dir)` |
| `std/path`   | `join(...)`, `basename(p)`, `dirname(p)`, `ext(p)`             |
| `std/env`    | `get(key)`, `require(key)`                                     |
| `std/crypto` | `hash(algo, input)`, `hmac(key, msg)`, `compare(a, b)`         |

### Web Framework

| Feature                                   | Notes                                            |
| ----------------------------------------- | ------------------------------------------------ |
| `file(path)` response                     | Serve file from disk with content-type detection |
| Cookie read/write                         | `req.cookies`, `res.cookie(name, value, opts)`   |
| Route groups `group "/api" { ... }`       | Prefix grouping for routes                       |
| Error handler route `error { \|e\| ... }` | Global server-level error handler                |
| `before` / `after` hooks per route        | Local middleware without global `use`            |
| Websocket connections (basic)             | `ws "/live" { on "message" { ... } }`            |

### Tooling

| Tool                       | Notes                                                     |
| -------------------------- | --------------------------------------------------------- |
| `ryo fmt` — formatter v1   | Deterministic code formatting, opinionated (like `gofmt`) |
| `ryo check` — type checker | Static analysis for type errors, undefined variables      |
| `ryo test` — test runner   | Run `*.test.ryo` files with `expect(...)` assertions      |

### Breaking Changes
- `type` field syntax locked: `field: Type`, `field: Type?`, `field: [Type]`. No alternatives.
- Module system locked: `import { x } from "./file"` only. No CommonJS-style requires.

---

## v0.4 — Runtime Maturity

**Goal:** The runtime is reliable enough for small production workloads. The HTTP server is feature-complete.

**Theme:** *Make it production-safe.*

### Runtime / VM

| Improvement                             | Notes                                                        |
| --------------------------------------- | ------------------------------------------------------------ |
| Full bytecode VM (replaces tree-walker) | Stack VM with register optimization for hot paths            |
| Async I/O via Tokio integration         | All I/O ops (HTTP, DB, file) yield properly without blocking |
| Request-scoped memory isolation         | Each request gets isolated heap; GC per request              |
| Connection pool for DB                  | Shared connection pool for SQLite and Postgres drivers       |
| HTTP keep-alive and pipelining          | Proper HTTP/1.1 connection reuse                             |
| Request timeout configuration           | `server { timeout: 30s }`                                    |
| Graceful shutdown                       | SIGTERM drains in-flight requests before exit                |

### Language Features

| Feature                                  | Notes                                                |
| ---------------------------------------- | ---------------------------------------------------- |
| `async fn` declarations                  | For long-running background operations               |
| `await expr`                             | Explicit async points (I/O only, network/DB)         |
| Top-level `import` values (not just fns) | Import constants and type definitions across modules |
| Struct inheritance via spread            | `struct Admin { ...User, role: string }`             |

### Standard Library

| Module            | Contents                                                      |
| ----------------- | ------------------------------------------------------------- |
| `std/db/postgres` | `open(url)`, `query()`, `exec()`, `transaction(() => { })`    |
| `std/net/http`    | `fetch(url, opts)` — outbound HTTP client                     |
| `std/net/tcp`     | Raw TCP socket support                                        |
| `std/log`         | Structured logging: `log.info()`, `log.warn()`, `log.error()` |
| `std/time`        | `now()`, `parse()`, `format()`, `duration()`                  |

### Web Framework

| Feature                  | Notes                                                            |
| ------------------------ | ---------------------------------------------------------------- |
| Session management       | `session.get(key)`, `session.set(key, val)`, `session.destroy()` |
| JWT support              | `jwt.sign(payload, secret)`, `jwt.verify(token, secret)`         |
| Rate limiting middleware | `use rate_limit(100, "1m")`                                      |
| CORS middleware          | `use cors({ origin: "..." })`                                    |
| Multipart / file uploads | `req.files` — uploaded file access                               |
| Response streaming       | `stream response` for large payloads                             |

### Performance Work

| Target             | Metric       | Goal                                 |
| ------------------ | ------------ | ------------------------------------ |
| Simple JSON route  | Requests/sec | > 10,000 req/s on a single core      |
| HTML SSR render    | Latency p99  | < 10ms for typical pages             |
| DB query roundtrip | Latency      | < 1ms for SQLite, < 5ms for Postgres |
| Memory per request | MB           | < 1MB per isolated request scope     |

### Breaking Changes
- `stream` syntax may change if async model conflicts — freeze post v0.4.
- All DB APIs move to `async`; existing `db.query()` calls require `await`.

---

## v0.5 — Performance and Resilience

**Goal:** Handle real-world load. Stress test everything. Fix what breaks under pressure.

**Theme:** *Prove it works at scale.*

### Runtime

| Improvement                     | Notes                                                  |
| ------------------------------- | ------------------------------------------------------ |
| Multi-threaded request handling | Worker thread pool (N workers for N cores)             |
| Per-worker memory arenas        | Eliminate cross-thread GC pressure                     |
| HTTP/2 support                  | Via hyper or h2 crate                                  |
| TLS termination                 | `server { tls: { cert: "cert.pem", key: "key.pem" } }` |
| JIT prototype (optional)        | Baseline JIT for hot loops using Cranelift             |
| Zero-copy response buffering    | Avoid intermediate allocations for static responses    |

### Language Features

| Feature                        | Notes                                                        |
| ------------------------------ | ------------------------------------------------------------ |
| `spawn` for background tasks   | `spawn { do_thing() }` — detached async tasks                |
| `channel` primitives           | `let ch = channel()` — typed message channels                |
| Process-level state management | Singleton state that survives request boundaries properly    |
| `memo fn` stabilization        | Cached function calls (already exists, needs GC integration) |

### Standard Library

| Module      | Contents                                   |
| ----------- | ------------------------------------------ |
| `std/cache` | In-memory LRU cache with TTL               |
| `std/queue` | In-process job queue with worker pool      |
| `std/uuid`  | UUID v4/v7 generation                      |
| `std/regex` | Compiled regex patterns with match/capture |

### Performance Milestones

| Benchmark                | v0.4 Target | v0.5 Target |
| ------------------------ | ----------- | ----------- |
| JSON echo route          | 10K req/s   | 50K req/s   |
| HTML SSR page            | 5K req/s    | 20K req/s   |
| DB read route (Postgres) | 2K req/s    | 8K req/s    |
| Memory baseline (idle)   | < 50MB      | < 20MB      |
| Cold start time          | < 500ms     | < 100ms     |

---

## v0.6 — Tooling MVP

**Goal:** A developer can build, test, format, and deploy a Ryo application using only `ryo` commands.

**Theme:** *The full developer experience in one binary.*

### CLI

| Command                | Description                      |
| ---------------------- | -------------------------------- |
| `ryo run file.ryo`     | Run a file                       |
| `ryo new project-name` | Scaffold a new project           |
| `ryo build`            | Compile to standalone binary     |
| `ryo test`             | Run test suite                   |
| `ryo fmt`              | Format source files              |
| `ryo check`            | Static analysis                  |
| `ryo add pkg-name`     | Add a package dependency         |
| `ryo install`          | Install project dependencies     |
| `ryo dev`              | Development mode with hot reload |
| `ryo repl`             | Interactive REPL                 |

### Package Manager

| Feature                     | Notes                                |
| --------------------------- | ------------------------------------ |
| `ryo.toml` project manifest | Name, version, dependencies, scripts |
| Lockfile `ryo.lock`         | Exact version pinning                |
| Semver resolution           | `^1.2.0`, `~1.2.0` support           |
| Registry protocol           | Simple HTTPS-based registry          |
| Local path dependencies     | `path = "./local-pkg"`               |
| Git dependencies            | `git = "https://github.com/..."`     |
| `ryo publish`               | Publish to registry                  |

### Formatter

| Property        | Spec                                   |
| --------------- | -------------------------------------- |
| Opinionated     | No configuration file — one true style |
| Idempotent      | `ryo fmt` twice is identical to once   |
| Line length     | 100 characters soft limit              |
| Trailing commas | Always in multi-line constructs        |
| Brace style     | Same-line opening braces               |
| Integration     | `--check` mode for CI                  |

### Linter

| Rule Category | Examples                                            |
| ------------- | --------------------------------------------------- |
| Type safety   | Unreachable match arms, missing required fields     |
| Style         | Unused variables, dead code, shadowed bindings      |
| Security      | SQL injection patterns, missing escaping in `raw()` |
| Performance   | Unbounded `collect()` on infinite streams           |
| Correctness   | Mutations in pure functions, missing `return`       |

### Test Runner

| Feature                          | Notes                                   |
| -------------------------------- | --------------------------------------- |
| `test "name" { ... }` blocks     | Built-in test syntax                    |
| `expect(val).to_equal(expected)` | Fluent assertion API                    |
| `expect(fn).to_throw()`          | Error assertion                         |
| `mock(fn, impl)` / `spy(fn)`     | Test doubles                            |
| Coverage report                  | `ryo test --coverage`                   |
| Watch mode                       | `ryo test --watch`                      |
| Parallel test files              | Tests in separate files run in parallel |

### Editor Support

| Integration               | Notes                                                   |
| ------------------------- | ------------------------------------------------------- |
| VS Code extension         | Syntax highlighting, formatter, file icons              |
| LSP server (`ryo lsp`)    | Go-to-definition, hover types, completions, diagnostics |
| IntelliJ plugin           | Community-supported                                     |
| Neovim via nvim-lspconfig | Configuration snippet provided                          |

---

## v0.7 — Ecosystem Growth

**Goal:** Third-party packages exist. Ryo can be used for non-trivial production applications.

**Theme:** *You don't have to build everything yourself.*

### Package Ecosystem

| Package        | Description                              |
| -------------- | ---------------------------------------- |
| `ryo-auth`     | JWT + session auth helpers               |
| `ryo-email`    | SMTP and providers (Resend, PostMark)    |
| `ryo-s3`       | AWS S3 / compatible object storage       |
| `ryo-stripe`   | Stripe payments integration              |
| `ryo-queue`    | Persistent job queue (BullMQ-equivalent) |
| `ryo-openai`   | OpenAI API client                        |
| `ryo-validate` | Extended validation library              |
| `ryo-markdown` | Markdown rendering to HTML               |

### Language Features

| Feature                         | Notes                                    |
| ------------------------------- | ---------------------------------------- |
| Nominal types (newtype pattern) | `type UserId = newtype(number)`          |
| Type narrowing in conditionals  | `if typeof x == "string" { ... }`        |
| `derive` attribute for types    | `@derive(json, eq, hash)`                |
| Module namespaces               | `import * as db from "./db"`             |
| Default function arguments      | `fn greet(name, greeting = "Hello") { }` |

### Web Framework

| Feature                    | Notes                                                 |
| -------------------------- | ----------------------------------------------------- |
| Form helpers               | `form.parse(req)`, CSRF token generation/validation   |
| Server-sent events         | `sse "/stream" { emit data }` — native SSE route type |
| Background job scheduling  | `schedule "cron" { ... }` blocks                      |
| Health check endpoint      | Auto-generated `GET /health`                          |
| OpenAPI spec generation    | `ryo openapi` generates spec from routes              |
| Request logging middleware | Structured log per request automatically              |

### Deployment

| Target                    | Notes                                     |
| ------------------------- | ----------------------------------------- |
| Single binary compilation | `ryo build --target linux-x64`            |
| Docker image generation   | `ryo docker` generates optimal Dockerfile |
| Fly.io integration        | `ryo deploy --fly`                        |
| Railway integration       | `ryo deploy --railway`                    |
| Environment handling      | `.env` file support + secrets injection   |

---

## v0.8 — Stability and Production Readiness

**Goal:** Commit to stability. No more breaking changes. Real applications run in production.

**Theme:** *If it's broken, fix it now. After this, we live with decisions.*

### Language Stabilization

| Action                        | Notes                                                  |
| ----------------------------- | ------------------------------------------------------ |
| Language specification frozen | All syntax decisions locked                            |
| Deprecation pass              | Remove all deprecated features — last chance           |
| `@experimental` gates         | Any new features must use explicit experimental flag   |
| Exhaustive test suite         | 1000+ language behavior tests covering every construct |
| Fuzzing                       | Random input fuzzer for parser and interpreter         |

### Runtime

| Improvement               | Notes                                               |
| ------------------------- | --------------------------------------------------- |
| Production hardening      | Memory caps, request budget limits, watchdog timers |
| Observable metrics        | Prometheus-compatible `/metrics` endpoint           |
| Distributed tracing       | OpenTelemetry integration                           |
| Structured panic recovery | All panics logged with context, no server crash     |
| Platform testing          | Linux, macOS, and Windows (WSL) verified            |

### Standard Library Freeze

- All stdlib modules get a stability tag: `stable`, `preview`, or `deprecated`.
- `stable` modules will not have breaking changes at 1.0.
- `preview` modules may change in 0.9.

### Performance Milestones

| Benchmark       | v0.8 Target               |
| --------------- | ------------------------- |
| JSON echo route | > 80K req/s (single core) |
| HTML SSR page   | > 30K req/s               |
| Cold start      | < 50ms                    |
| Idle memory     | < 15MB                    |

### Breaking Changes Policy

After v0.8, breaking changes require:
1. A deprecation warning in the previous release.
2. A migration guide in the changelog.
3. A `ryo migrate` automated fix where possible.

---

## v0.9 — Release Candidate

**Goal:** Battle test the 1.0 candidate. Fix everything found in the wild.

**Theme:** *Public preview — break it before 1.0 does.*

### Release Criteria

- [ ] All P0 and P1 features from the roadmap are complete
- [ ] Zero known data-loss bugs
- [ ] Zero known security vulnerabilities
- [ ] Official benchmarks published and reproducible
- [ ] Documentation coverage: every stdlib function documented
- [ ] At least 3 non-trivial real-world applications running in production on Ryo
- [ ] VS Code extension installed 500+ times
- [ ] Community has built at least 5 published packages

### Changes in 0.9

| Area             | Work                                          |
| ---------------- | --------------------------------------------- |
| Language         | Bug fixes only. No new features.              |
| Standard library | `preview` modules either graduated or removed |
| Tooling          | All CLI commands tested end-to-end            |
| Documentation    | Full rewrite of reference docs for 1.0        |
| Migration guides | 0.1 → 1.0 migration guide published           |

### Performance Regression Policy

Any commit that regresses a benchmark by > 5% blocks release. CI runs benchmarks on every PR.

---

## v1.0 — Stable Language Release

**Goal:** The language is stable, documented, performant, and ecosystem-supported. 1.0 programs run forever.

**Theme:** *Done. Stable. Ship it.*

### 1.0 Guarantees

| Guarantee            | Details                                        |
| -------------------- | ---------------------------------------------- |
| Syntax stability     | No breaking syntax changes in 1.x              |
| Stdlib stability     | No breaking changes in `stable` stdlib modules |
| Binary compatibility | Programs compiled with 1.0 run on 1.x runtimes |
| Security patches     | Security fixes backported to 1.0 indefinitely  |
| LTS                  | 1.0 receives bug fixes for 3 years minimum     |

### 1.0 Deliverables

- [ ] Language specification document (formal)
- [ ] Complete reference documentation
- [ ] Official getting-started guide (≤ 15 minutes from install to running server)
- [ ] Official examples library (20+ complete example applications)
- [ ] Package registry with ≥ 50 packages
- [ ] VS Code extension with LSP, formatter, and debugger
- [ ] `ryo build` producing production-ready single binaries
- [ ] Deployment guides for major cloud platforms
- [ ] Blog post series: "Building X with Ryo"

### Post-1.0 Plans (2.x Horizon)

| Feature                             | Phase |
| ----------------------------------- | ----- |
| Full type inference                 | 1.x   |
| Interop with Rust libraries via FFI | 1.x   |
| WASM compilation target             | 2.0   |
| Compile-time metaprogramming        | 2.0   |
| Advanced concurrency (actors / CSP) | 2.0   |
