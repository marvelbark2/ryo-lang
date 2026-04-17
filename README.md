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

---

## Features

- **Server-first** — `server { }` is a top-level primitive
- **All HTTP methods** — `get`, `post`, `put`, `delete`, `patch`
- **Auto-extracted params** — `{id}` path params and `?name` query params become local variables
- **WebSocket routes** — `ws "/chat/{room}" (ctx) { on open { } on text(msg) { } }` — real-time connections
- **SSE routes** — `get sse "/feed" heartbeat 15s events: MyEvent { }` — server-sent events with heartbeat
- **Events** — `event Name { ... on (e) { } }` + `emit` for decoupled background processing
- **Scheduling** — `schedule { every 5s => emit ... cron "…" => emit ... }` — time-driven triggers
- **Middleware v2** — `middleware Name { }` declarations, `group "/api" { use Auth }`, provider injection
- **SSR HTML** — `html { }` blocks with `if`, `for`, `${expr}` inside
- **Components** — functions that return `html { }` — no framework needed
- **Type validation** — `type User { name: string }` + `post "/users" body: User`
- **Error handling** — `catch => fallback` or `catch (e) { handle(e) }`
- **Null safety** — `??` null coalesce operator
- **Pattern matching** — `match value { "a" => ... _ => ... }`
- **Modules** — `import { auth } from "./middleware"`
- **Lambdas** — inline arrow functions (`x => x * 2`) for use in pipeline expressions like `map`, `filter`, and `each`
- **Lazy streams** — `stream { emit }` and `stream fn` sugar for generators
- **Pipeline builtins** — `map`, `filter`, `collect`, `reduce`, `sum`, `count` with `|>` chaining
- **Lazy pipelines** — `naturals() |> map(x => x * x) |> filter(x => x > 100) |> take(5)` — lazy all the way

---

## Quick Start

```bash
# Build from source
cargo build --release

# Run a .ryo file (JIT-enabled server mode)
./target/release/ryo run app.ryo

# Development mode (interpreter, no JIT)
./target/release/ryo dev app.ryo
```

---

## Documentation

| Document                                      | Description                       |
| --------------------------------------------- | --------------------------------- |
| [Source of Truth](docs/00-source-of-truth.md) | Which artifacts are authoritative |
| [Language Overview](docs/01-overview.md)      | Core concepts and philosophy      |
| [Syntax Reference](docs/02-syntax.md)         | Complete syntax guide             |
| [HTTP & Server](docs/03-server.md)            | Routes, params, responses         |
| [HTML & SSR](docs/04-html.md)                 | Server-side rendering             |
| [Error Handling](docs/05-errors.md)           | catch, ??, error objects          |
| [Types & Validation](docs/06-types.md)        | Type system and auto-validation   |
| [Roadmap](docs/07-roadmap.md)                 | What's done, what's next          |

---

## Source of Truth

Ryo evolves quickly, so prose docs can lag behind behavior.

When artifacts disagree, trust this order:

1. `tests/` (Rust integration/unit tests)
2. `ryo_test_files/` (end-to-end language scenarios)
3. `docs/` (human-written reference and roadmap)

Contributors should update docs in the same change whenever behavior changes, but until strict enforcement is in place, tests and `.ryo` scenarios are the canonical runtime contract.

---

## Examples

```
examples/
├── basics/          # Variables, functions, control flow, streams
├── server/          # HTTP routes, params, responses
├── html/            # SSR, components, layouts
├── errors/          # Error handling patterns
└── modules/         # Multi-file projects
```

---

## Grammar

The formal EBNF grammar is at [`spec/grammar/ryo.ebnf`](spec/grammar/ryo.ebnf).

---

## Status

**Active development.** The lexer, parser, resolver, and tree-walk executor handle expressions, functions, control flow, streams, lazy pipelines, lambdas, pipeline builtins (`map`, `filter`, `collect`, `reduce`, `sum`, `count`), and HTTP serving. Grammar and design are being finalized before building out the full feature set.

---

## License

MIT
