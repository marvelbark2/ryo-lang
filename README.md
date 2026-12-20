# Ryo

**A web-first programming language. Business logic only. Zero ceremony.**

Ryo is a server-side language designed for building HTTP servers and rendering HTML. Inspired by the simplicity of PHP, the clarity of Go, and the safety of Rust — but with a syntax that stays out of your way.

```ryo
server {
  get "/hello?name" {
    return html {
      <h1>Hello ${name ?? "world"}</h1>
    }
  }
}
```

That's a complete, running web server with SSR. One file. No dependencies.

---

## Why Ryo?

| Pain point                                     | How Ryo solves it                               |
| ---------------------------------------------- | ----------------------------------------------- |
| Express needs 40 lines before your first route | Your first route IS line 1                      |
| PHP mixes `<?php ?>` tags into HTML            | Clean `html { }` blocks with native logic       |
| React SSR needs Node, Webpack, hydration       | Server-side HTML. No build step.                |
| Request validation is 30% of your code         | `type` declarations auto-validate `req.body`    |
| Error handling is verbose try/catch            | Inline `catch =>` and `catch (e) { handle(e) }` |
| Config, secrets, drivers, DI all separate      | `config { }` blocks — one primitive             |

---

## Features

### Language core

- **Server-first** — `server { }` is a top-level primitive
- **All HTTP methods** — `get`, `post`, `put`, `patch`, `delete`, `head`, `options`
- **Auto-extracted params** — `{id}` path params and `?name` query params become local variables
- **Type validation** — `type User { name: string }` + `post "/users" body: User` (automatic 400 on mismatch)
- **Error handling** — `catch => fallback` or `catch (e) { handle(e) }`
- **Null safety** — `??` null coalesce operator
- **Pattern matching** — `match value { "a" => ... _ => ... }`
- **`is` type checks** — `if p is Point { ... }`
- **Modules** — `import { auth } from "./middleware"`
- **Lambdas** — single-expression arrows (`x => x * 2`) for pipeline use
- **Memoization** — `memo fn open_db(path) { ... }` caches by arguments

### Routing & middleware

- **WebSocket routes** — `ws "/chat/{room}" (ctx) { on open { } on text(msg) { } on Event(e) { } }`
- **SSE routes** — `get sse "/feed" heartbeat 15s events: MyEvent { }`
- **Route config via `with { }`** — `post "/x" with { timeout: 5s, max_body: 4kb, cors: {...}, auth: bearer, csrf: off, middleware: [Auth] }`
- **Classic per-route modifiers** — `timeout 5s`, `max_body 4kb` after the path
- **Middleware v2** — `middleware Name(req) { next() }`, `with [...]` / `without [...]` per route
- **Providers** — `provide CurrentUser { ... }` → `get "/profile" (user: CurrentUser) { }`
- **Groups** — `group "/api" { use Auth; ... }` with nested inheritance
- **Static files** — `static "/public"` directive

### SSR HTML

- **HTML blocks** — `html { <h1>${name}</h1> }` with expression interpolation
- **Inline control flow** — `if`, `@for`, nested blocks inside `html { }`
- **Components** — functions that return `html { }` — no framework needed
- **Dynamic attributes** — `<button class={cls} disabled={disabled}>`
- **Raw escape hatch** — `${raw("<em>trusted</em>")}` for known-safe HTML

### Data & services (config-driven)

- **`config database`** — `driver: "sqlite" | "postgres"`, connection URL, pool sizing
- **`config cache`** — `driver: "memory"`, TTL, max size
- **`config queue`** — `driver: "memory"`, publish/pop/count
- **`config storage`** — `driver: "local"`, file-based KV
- **`config mail`** — SMTP, memory, and log transports; named mailers; incoming webhooks
- **Named configs** — `config database reports { ... }` → `database.reports.query(...)`
- **ORM on structs** — `struct User { ... model { table "users"; id => primary_key auto_increment } }`
- **Stores** — `store Counter { let count = 0; query get() {} action inc() {} }`

### Concurrency

- **Events** — `event Name { field: Type; on (e) { } on (e) where cond { } }` + `emit`
- **Scheduling** — `schedule { every 5s => emit ... ; cron "0 8 * * 1" => emit ... }`
- **Parallel joins** — `parallel { a = task_a(); b = task_b(); _ = task_c() }`
- **Parallel streams** — `parallel(source, limit: 8, keep_order: true) { item => emit(...) }`
- **Lazy streams** — `stream { emit x }` and `stream fn` sugar for generators
- **Pipeline `|>`** — `naturals() |> map(x => x * x) |> filter(x => x > 100) |> take(5)`
- **Pipeline builtins** — `map`, `filter`, `collect`, `reduce`, `sum`, `count`, `take`, `each`, `sort`, `exists`, `last`

### Lifecycle & observability

- **Lifecycle hooks** — `on start { }`, `on listening(info) { }`, `on shutdown(ctx) { }`, `on drained(ctx) { }`, `on stop { }`, `on reload { }`, `on error { }`
- **Resources** — `resource name { start { ... } stop(h) { ... } }` with auto-cleanup
- **Telemetry** — OTLP traces/metrics/logs, Prometheus pull, auto-instrumented routes
- **Tracing spans** — `trace "name" { body }` for explicit spans

### Shell, testing, security

- **Shell commands** — `sh$"command {expr}"` with `cwd`, `env`, `timeout_ms`, `stdin`
- **Test blocks** — `test "name" { assert ... }`, `fixture Name { }`, `with [{case1},{case2}]` parameterized
- **Crypto/hash stdlib** — bcrypt, argon2, SHA, HMAC, JWT, base64, hex, constant-time compare
- **Defaults on** — body limits, timeouts, CORS, CSRF double-submit, rate limit, security headers, `X-Request-Id`, structured JSON logs

### Runtime

- **Cranelift JIT** — hot route handlers native-compiled; fallback tree-walk executor for streams/events/parallel/ORM
- **LSP** — diagnostics, completion, hover, go-to-def, references, symbols, signature help, formatting

---

## Quick Start

```bash
# Build from source
cargo build --release

# Run a .ryo file (JIT-enabled server mode)
./target/release/ryo run app.ryo

# Development mode (interpreter, no JIT)
./target/release/ryo dev app.ryo

# Run test blocks inside .ryo files
./target/release/ryo test app.ryo
```

---

## Documentation

| Document                                                        | Description                                        |
| --------------------------------------------------------------- | -------------------------------------------------- |
| [Source of Truth](docs/00-source-of-truth.md)                   | Which artifacts are authoritative                  |
| [Language Overview](docs/01-overview.md)                        | Core concepts and philosophy                       |
| [Syntax Reference](docs/02-syntax.md)                           | Complete syntax guide                              |
| [HTTP & Server](docs/03-server.md)                              | Routes, params, responses, `with { }`              |
| [HTML & SSR](docs/04-html.md)                                   | Server-side rendering, components                  |
| [Error Handling](docs/05-errors.md)                             | `catch`, `??`, error objects                       |
| [Types & Validation](docs/06-types.md)                          | Type system and auto-validation                    |
| [Roadmap](docs/07-roadmap.md)                                   | What's done, what's next                           |
| [Standard Library](docs/08-stdlib.md)                           | Built-in functions, methods, service APIs          |
| [Telemetry](docs/14-telemetry.md)                               | Traces, metrics, logs                              |
| [Config Services](docs/15-config-services.md)                   | `config database / cache / queue / storage / mail` |
| [Lifecycle & Resources](docs/16-lifecycle-resources.md)         | Lifecycle hooks, resource blocks                   |
| [Mail Service](docs/17-mail-service.md)                         | Outgoing send, incoming webhooks, transports       |
| [Concurrency](docs/18-concurrency.md)                           | `parallel`, streams, `schedule`, events            |
| [Production Caution](spec/caution_prod.md)                      | What's NOT ready for prod yet                      |

Historical design reviews live in `docs/09`–`docs/13`; active feature specs live under `spec/`.

---

## Source of Truth

Ryo evolves quickly, so prose docs can lag behind behavior.

When artifacts disagree, trust this order:

1. `tests/` (Rust integration/unit tests)
2. `ryo_test_files/` (end-to-end language scenarios)
3. `spec/` (active feature specs)
4. `docs/` (human-written reference and roadmap)

Contributors should update docs in the same change whenever behavior changes, but until strict enforcement is in place, tests and `.ryo` scenarios are the canonical runtime contract.

---

## Examples

```
ryo_test_files/
├── simple.ryo              # Hello world server
├── html.ryo                # SSR, components, conditionals, loops
├── auth_app.ryo            # End-to-end auth with middleware + providers
├── websocket.ryo           # WS rooms, event subscriptions
├── sse.ryo                 # Server-sent events
├── stores.ryo              # In-memory state stores
├── events.ryo              # Event declarations and emit
├── schedule.ryo            # Cron + interval triggers
├── parallel.ryo            # Parallel joins
├── parallel_stream.ryo     # Parallel lazy streams
├── with_block.ryo          # Per-route `with { }` config
├── config_services_test.ryo # database/cache/queue/storage APIs
├── config_mail_test.ryo    # Mail send + memory transport
├── lifecycle_test.ryo      # on start/listening/shutdown + resources
├── telemetry_test.ryo      # Spans, metrics, logs
├── northwind_api.ryo       # REST API over ORM
└── orm_sqlite_memo.ryo     # ORM + memoized connection
```

---

## Grammar

The formal EBNF grammar of Ryo 1.0 is the `ebnf` blocks of §2 and §3 of the language
specification, which is not tracked. [`spec/README.md`](spec/README.md) says how to
regenerate it locally from the specification. The former `spec/grammar/ryo.ebnf`
described Ryo 0.1 and has been removed.

---

## Status

**Feature-complete core language. Production hardening in progress.**

The lexer, parser, resolver, tree-walk executor, and Cranelift JIT handle: expressions, functions, control flow, streams, lazy pipelines, lambdas, pattern matching, `is` checks, HTML SSR, WebSocket, SSE, events, scheduling, parallel execution, the `with { }` route block, typed request bodies, middleware v2, providers, config services (database/cache/queue/storage/mail), lifecycle events, resources, telemetry, and the LSP.

Core HTTP hardening is in place (body limits, per-request timeouts, graceful shutdown, CORS, CSRF, rate limiting, connection caps, security headers). Production gaps — DB pool backpressure, full observability defaults, supply-chain signing, docs, stability guarantees — are tracked in [`roadmap/before_prod.md`](roadmap/before_prod.md) and summarized in [`spec/caution_prod.md`](spec/caution_prod.md).

---

## License

MIT
