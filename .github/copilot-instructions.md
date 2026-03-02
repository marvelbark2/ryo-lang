# Ryo Language — Copilot Instructions

## What Is This Project?

Ryo is a **web-first programming language** built from scratch in **Rust**. It compiles and interprets `.ryo` files that define HTTP servers with routes, HTML rendering, and business logic. Think of it as a modern PHP — server-side only, zero ceremony, business logic first.

The project is in **early development (~10%)** — the lexer, parser, and tree-walking interpreter handle basic expressions, functions, control flow, and simple HTTP serving.

---

## Project Structure

```
ryo-lang/
├── Cargo.toml                # Rust project config
├── Makefile                  # Build, test, dev commands
├── src/                      # Rust source — the compiler/interpreter
│   ├── main.rs               # CLI entry point (clap: serve, print-ast, test)
│   ├── lexer.rs              # Tokenizer: source → tokens
│   ├── token.rs              # Token types
│   ├── parser.rs             # Parser: tokens → AST
│   ├── ast.rs                # AST node definitions
│   ├── interpreter.rs        # Tree-walking interpreter
│   ├── resolver.rs           # Variable resolution
│   ├── span.rs               # Source location tracking
│   ├── error.rs              # Error types
│   ├── diagnostic.rs         # Error reporting
│   ├── pretty.rs             # AST pretty printer
│   ├── http_server.rs        # Hyper-based HTTP server
│   ├── http_query.rs         # Query string parsing
│   ├── route_table.rs        # Route matching
│   └── runtime/
│       ├── builtins.rs       # Built-in functions (json, text, clock, etc.)
│       ├── control.rs        # Control flow (break, continue, return)
│       ├── env.rs            # Environment / scope
│       ├── exec.rs           # Statement execution
│       ├── functions.rs      # Function call handling
│       └── value.rs          # Runtime value types
├── spec/grammar/
│   └── ryo.ebnf              # Formal EBNF grammar — THE source of truth
├── docs/                     # Language documentation
│   ├── 01-overview.md        # Philosophy, program structure
│   ├── 02-syntax.md          # Complete syntax reference
│   ├── 03-server.md          # HTTP routes, params, responses
│   ├── 04-html.md            # Server-side HTML rendering
│   ├── 05-errors.md          # Error handling (catch, ??)
│   ├── 06-types.md           # Type system & auto-validation
│   └── 07-roadmap.md         # Implementation status & plan
├── examples/                 # Showcase .ryo files (target syntax)
│   ├── basics/               # Variables, functions, control flow, data
│   ├── server/               # Minimal server, REST API, routes
│   ├── html/                 # SSR pages, components, full app
│   ├── errors/               # Error handling patterns
│   └── modules/              # Multi-file project example
└── tests/                    # Test .ryo files (runnable today)
    ├── simple.ryo
    ├── fib.ryo
    ├── loops.ryo
    ├── control_flow.ryo
    ├── functions.ryo
    ├── variables.ryo
    ├── data.ryo
    ├── errors.ryo
    └── html.ryo
```

---

## The Ryo Language — Syntax Quick Reference

### Variables
```ryo
let name = "Ada"
name = "Linus"            // reassignment — no mut needed
let fallback = name ?? "default"  // null coalesce
```

### Functions
```ryo
fn greet(name) {
  return "Hello ${name}"
}

// Implicit return (last expression)
fn double(x) { x * 2 }
```

### Control Flow
```ryo
if x > 10 {
  "big"
} else if x > 5 {
  "medium"
} else {
  "small"
}

while i < 10 { i = i + 1 }

for user in users { log(user.name) }

for i = 0; i < 10; i = i + 1 { log(i) }

match status {
  "active" => "welcome"
  "banned" => "denied"
  _        => "unknown"
}
```

### Error Handling
```ryo
let val = risky() catch => 0                       // simple fallback
let val = risky() catch |e| => e.message           // one-liner with error
let val = risky() catch |e| {                      // block handler
  log(e.message)
  return json({ error: e.message }, 500)
}
```

### Server & Routes
```ryo
server {
  get "/ping" {
    return text("pong")
  }

  get "/hello?name" {                    // query params auto-extracted
    return text("Hello ${name ?? "world"}")
  }

  get "/users/:id" {                     // path params auto-extracted
    let user = db.find("users", id)
    return json(user)
  }

  post "/users" body: User {             // typed body auto-validated
    return json(db.insert("users", body), 201)
  }

  get "/advanced" (req) {                // raw request access
    return json({ ip: req.ip })
  }
}
```

### Response Functions
- `json(data)` / `json(data, status)` — JSON response
- `text(string)` / `text(string, status)` — plain text
- `html { <h1>Hi</h1> }` — server-rendered HTML
- `redirect(url)` / `redirect(url, status)`
- `file(path)` — serve file

### HTML (SSR)
```ryo
get "/" {
  return html {
    <Layout title="Home">
      <h1>Hello ${name}</h1>
      if logged_in {
        <p>Welcome back</p>
      }
      for user in users {
        <UserCard user={user} />
      }
    </Layout>
  }
}

// Components are just functions
fn Layout(title, children) {
  return html {
    <!DOCTYPE html>
    <html><head><title>${title}</title></head>
    <body>${children}</body></html>
  }
}
```

### Types (Auto-Validation)
```ryo
type User {
  name: string
  email: string
  age: number?       // optional
  tags: [string]     // array
}
```

### Imports
```ryo
import { auth } from "./middleware"
import { User } from "./types"
```

---

## Implementation Details (Rust)

- **Language:** Rust (edition 2024)
- **HTTP:** `hyper` 1.x + `tokio` async runtime
- **CLI:** `clap` 4.x with derive
- **Architecture:** Lexer → Parser → AST → Tree-walking interpreter
- **No codegen** — interpreted at runtime
- **CLI subcommands:**
  - `ryo-lang <file> serve --port 8080` — start HTTP server
  - `ryo-lang <file> print-ast` — dump AST
  - `ryo-lang <file> test <METHOD> <PATH>` — execute a single route without starting server

---

## What's Implemented vs. TODO

### ✅ Working Now
- Lexer, parser, interpreter core
- `let`, reassignment, arithmetic, comparison, logical ops
- `if/else`, `while`, `for` (C-style), `break`, `continue`
- `fn` declarations, recursion, closures
- `??` null coalesce, `catch =>` simple fallback
- Objects `{ k: v }`, arrays `[1,2,3]`, dot access
- `server { get "/path" fn(req) { } }` — HTTP GET routes
- `json()`, `text()` responses
- `req.query` access

### ❌ Not Yet Implemented
- `else if`, `for..in`, `match`
- `catch |e|` with error access
- String interpolation `"${expr}"`
- `post/put/delete/patch` methods
- `req.body`, `req.params` (path params), `req.headers`
- Status codes on responses
- `html { }` blocks (SSR)
- `type` declarations and auto-validation
- `import` / modules
- Middleware (`use`)
- `headers { }` block
- `static` file serving

---

## Rules When Helping With This Project

### Language Design
1. **Read `spec/grammar/ryo.ebnf` first** — it is the source of truth for syntax decisions.
2. **Read `docs/` for context** — especially `07-roadmap.md` for what's done vs. TODO.
3. **Examples in `examples/` show target syntax** — these files may not run yet but represent the design goal.
4. **Tests in `tests/` are runnable** — only reference features that are already implemented.

### Code Style (Rust)
1. Keep functions small and focused.
2. Use `Result` / `Option` properly — avoid `.unwrap()` in production paths.
3. Error messages should include source location (line, column) when possible.
4. The interpreter is a tree-walker — no bytecode, no VM. Keep it simple.
5. Follow existing patterns in `src/runtime/` for adding new features.

### Code Style (Ryo)
1. **No semicolons** — newlines terminate statements.
2. **Curly braces** for all blocks — no significant whitespace.
3. **No `mut` keyword** — `let` declares, bare assignment updates.
4. **`server { }` is the entry point** — all routes live inside it.
5. **PascalCase = component** (in HTML), **snake_case = everything else**.

### Design Principles
1. **Business logic first** — if the developer has to think about the language instead of the feature, the design is wrong.
2. **Progressive disclosure** — simple things are simple, complex things are possible.
3. **Convention over configuration** — sensible defaults, opt-in complexity.
4. **One way to do things** — avoid multiple syntaxes for the same operation.

### Testing
- Run `make test-ryo` to test all `.ryo` files.
- Run `make test-route FILE=tests/x.ryo METHOD=GET PATH=/y` for individual routes.
- Run `make test-rust` for Rust unit tests.
- Run `make dev` for full cycle (format → lint → build → test).
- **Always write a `.ryo` test file before implementing a feature.**

### Adding a New Feature (Checklist)
1. Write a test `.ryo` file in `tests/` that uses the new syntax.
2. Add tokens to `token.rs` if new keywords are needed.
3. Update `lexer.rs` to recognize new tokens.
4. Add AST nodes to `ast.rs`.
5. Update `parser.rs` to parse the new syntax.
6. Update `runtime/exec.rs` or relevant runtime file to interpret it.
7. Update `spec/grammar/ryo.ebnf` to reflect the grammar change.
8. Add a test target to `Makefile`.
9. Run `make dev` to verify everything passes.
