# Roadmap

Implementation plan for the Ryo language. Ordered by priority.

> Note: This roadmap is planning-oriented and may lag implementation.
> If a status here conflicts with runtime behavior, trust `tests/` and `ryo_test_files/` first.

Current focus: **Production hardening.** Core language and HTTP runtime are feature-complete. See [`roadmap/before_prod.md`](../roadmap/before_prod.md) for the 110-item prod-readiness tracker and [`spec/caution_prod.md`](../spec/caution_prod.md) for a short operator-facing caution sheet.

---

## Phase 1 — Foundation ✅

Core language that can run basic programs.

| Feature                      | Status | Notes                         |
| ---------------------------- | ------ | ----------------------------- |
| Lexer / tokenizer            | ✅ Done |                               |
| Parser → AST                 | ✅ Done |                               |
| Resolver (variable scoping)  | ✅ Done | ExprId → local slot           |
| Interpreter / Executor       | ✅ Done | Tree-walk + Cranelift JIT     |
| `let` / `let mut` bindings   | ✅ Done |                               |
| Arithmetic / comparison / logic | ✅ Done | Division-by-zero protected |
| `if / else`, `while`, `loop` | ✅ Done |                               |
| `break / continue`           | ✅ Done |                               |
| `fn` declarations            | ✅ Done |                               |
| Recursion                    | ✅ Done |                               |
| `??` null coalesce           | ✅ Done |                               |
| `?.` optional chaining       | ✅ Done |                               |
| `catch =>` / `catch(e) { }`  | ✅ Done |                               |
| Objects `{ k: v }`, Arrays   | ✅ Done |                               |
| `server { }` + HTTP responses| ✅ Done |                               |

---

## Phase 2 — Complete Core Language ✅

| Feature                                    | Status | Notes                        |
| ------------------------------------------ | ------ | ---------------------------- |
| `else if`, `for..in`, `match`              | ✅ Done |                              |
| String interpolation `$"{expr}"`           | ✅ Done |                              |
| `+=`, compound assignment                  | ✅ Done |                              |
| `stream { emit }`, `stream fn`             | ✅ Done |                              |
| `emit` / `emit from`                       | ✅ Done |                              |
| `parallel()` streams + `parallel { }` joins| ✅ Done |                              |
| `\|>` pipe operator                        | ✅ Done |                              |
| `map / filter / collect / reduce`          | ✅ Done | Plus `sum`, `count`, `take`, `each`, `sort`, `exists`, `last` |
| Lambdas `x => expr`                        | ✅ Done | Single-expression only       |
| `struct` declarations + receiver methods   | ✅ Done | `fn (self: T) method()`      |
| `interface` declarations                   | ✅ Done | With optional default bodies |
| `event` / `emit` / guarded & pipeline handlers | ✅ Done |                          |
| EventBus (concurrent async dispatch)       | ✅ Done |                              |
| `is` type checks                           | ✅ Done |                              |
| Ternary `a ? b : c`                        | ✅ Done |                              |
| `catch` with error object (`e.message`, `e.code`) | ✅ Done |                      |
| `throw value`                              | ✅ Done |                              |
| `defer { }`                                | ✅ Done |                              |

---

## Phase 3 — Full HTTP Server ✅

| Feature                                       | Status | Notes                           |
| --------------------------------------------- | ------ | ------------------------------- |
| All verbs (`get/post/put/patch/delete/head/options`) | ✅ Done |                         |
| Path `{id}` + query `?name` auto-extraction   | ✅ Done |                                 |
| `body: Type` auto-validation (400 on fail)    | ✅ Done |                                 |
| Status codes `json(data, 404)`                | ✅ Done |                                 |
| `redirect(url)` / `file(path)`                | ✅ Done |                                 |
| `headers { }` / `cookies { }` blocks          | ✅ Done |                                 |
| `req.headers` / `req.cookies`                 | ✅ Done |                                 |
| `static "/dir"`                               | ✅ Done |                                 |
| Middleware v2 (named declarations)            | ✅ Done | `with [...]` / `without [...]` |
| `provide` providers                           | ✅ Done |                                 |
| `group "/prefix" { use ... }`                 | ✅ Done |                                 |
| `ws "/path"` WebSocket routes                 | ✅ Done | With event subscriptions        |
| `get sse` routes with heartbeat               | ✅ Done |                                 |
| Route `with { }` block                        | ✅ Done | timeout/max_body/cors/csrf/auth/middleware |
| Server defaults (timeouts, body cap, CORS, CSRF, rate-limit, security headers) | ✅ Done | See `src/server/server.rs` |
| Graceful shutdown + WS close frames           | ✅ Done |                                 |
| Structured JSON access log + `X-Request-Id`   | ✅ Done |                                 |

---

## Phase 4 — HTML & SSR ✅

| Feature                                    | Status | Notes                        |
| ------------------------------------------ | ------ | ---------------------------- |
| `html { }` block + `${expr}` interpolation | ✅ Done |                              |
| Auto-escaping (XSS protection) + `raw()`   | ✅ Done |                              |
| `if / else` / `for..in` inside html        | ✅ Done |                              |
| `@for` streamed lazy loops                 | ✅ Done |                              |
| Components (fn → html), children           | ✅ Done |                              |
| Dynamic attributes `href={expr}`           | ✅ Done |                              |
| Deferred components `<@Name />`            | ✅ Done |                              |

---

## Phase 5 — Types & Validation ✅

| Feature                                    | Status | Notes                        |
| ------------------------------------------ | ------ | ---------------------------- |
| `type` declarations                        | ✅ Done |                              |
| `body: Type` on routes                     | ✅ Done |                              |
| Auto 400 on validation failure             | ✅ Done |                              |
| Optional, nested, array fields             | ✅ Done |                              |
| Form-to-scalar coercion                    | ✅ Done | `"42"` → number, `"true"` → bool |

---

## Phase 6 — Services & Runtime ✅

| Feature                                    | Status | Notes                        |
| ------------------------------------------ | ------ | ---------------------------- |
| `import { x } from "./file"`               | ✅ Done |                              |
| `config database / cache / queue / storage / mail` | ✅ Done | Named configs supported |
| SQLite + PostgreSQL builtins               | ✅ Done | PG less exercised            |
| ORM on structs (`model { table ... }`)     | ✅ Done |                              |
| `store` in-memory state                    | ✅ Done |                              |
| `resource { start/stop }` + lifecycle hooks| ✅ Done |                              |
| Mail: SMTP / memory / log transports       | ✅ Done | Incoming via webhook         |
| `schedule { every ... cron ... }`          | ✅ Done |                              |
| Telemetry (OTLP traces/metrics/logs, Prometheus) | ✅ Done |                        |
| `trace "name" { }` blocks                  | ✅ Done |                              |
| `sh$"cmd"` / `shell { }`                   | ✅ Done |                              |
| HTTP client (`client Name { ... }`)        | ✅ Done |                              |
| Stdlib: `math`, `crypto`, `hash`, `encoding`, `bytes`, `file`, `net/tcp`, `db/sqlite` | ✅ Done | Via `std/*` imports |
| Cranelift JIT for hot route bodies         | ✅ Done | Falls back to tree-walk      |
| `memo fn`                                  | ✅ Done |                              |

---

## Phase 7 — Developer Experience

| Feature                          | Status   | Notes                      |
| -------------------------------- | -------- | -------------------------- |
| LSP (diagnostics, completion, hover, goto-def, refs, symbols, signature help, formatting) | ✅ Done | `src/lsp/` |
| Error messages with line numbers | ✅ Done   |                            |
| `ryo test` runner                | ✅ Done   | Fixtures + parameterized   |
| Rust integration test suite      | ✅ Done   | Substantial coverage       |
| `ryo fmt` formatter              | ✅ Done   | Via LSP format             |
| Hot reload on file save          | ❌ Todo   |                            |
| VS Code extension (syntax + LSP) | Partial  |                            |
| REPL                             | ❌ Todo   |                            |
| Linter                           | ❌ Todo   |                            |

---

## Phase 8 — Production Hardening (In Progress)

Tracked in detail at [`roadmap/before_prod.md`](../roadmap/before_prod.md). Highlights:

| Area                                              | Status      |
| ------------------------------------------------- | ----------- |
| Body limits, per-request timeouts, graceful drain | ✅ Done     |
| CORS / CSRF / rate limit / connection caps        | ✅ Done     |
| DB pool backpressure + reconnect + query timeout  | ❌ Todo     |
| Default observability (`/healthz`, `/readyz`, RED metrics) | ❌ Todo |
| WebSocket slow-consumer backpressure              | ❌ Todo     |
| Path-traversal / JSON depth / multipart caps      | ❌ Todo     |
| Supply chain: `cargo deny`, SBOM, signed binaries | ❌ Todo     |
| Semver + deprecation policy + stable/experimental | ❌ Todo     |
| Fuzz / soak / chaos / WS-load tests               | ❌ Todo     |
| Deployment guides, runbook, error-code reference  | ❌ Todo     |

See [`spec/caution_prod.md`](../spec/caution_prod.md) for the operator-facing caution sheet.

---

## Priority Key

| Priority | Meaning                          |
| -------- | -------------------------------- |
| **P0**   | Must have — build next           |
| **P1**   | Important — build soon after P0  |
| **P2**   | Valuable — makes Ryo competitive |
| **P3**   | Nice to have — makes Ryo loved   |
