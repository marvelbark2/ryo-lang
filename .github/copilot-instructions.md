# Ryo Language — Copilot Instructions

## What Is This Project?

Ryo is a **web-first programming language** built from scratch in **Rust**. It compiles and interprets `.ryo` files that define HTTP servers with routes, HTML rendering, and business logic. Think of it as a modern PHP — server-side only, zero ceremony, business logic first.

The project is in **early development** — the lexer, parser, resolver, and tree-walking interpreter handle expressions, functions, control flow, pattern matching, string interpolation, and HTTP serving with all 7 methods.

---

## Project Structure

```
ryo-lang/
├── Cargo.toml                # Rust project config
├── Makefile                  # Build, test, dev commands
├── src/                      # Rust source — the compiler/interpreter
│   ├── main.rs               # CLI entry point (clap: serve, print-ast, test)
│   ├── lib.rs                # Module exports (core, compiler, runtime, server) — all pub
│   ├── compiler/
│   │   ├── ast.rs            # AST node definitions
│   │   ├── lexer.rs          # Tokenizer: source → tokens (lex_all)
│   │   ├── parser.rs         # Pratt parser: tokens → AST
│   │   ├── resolver.rs       # Variable resolution (ExprId → VarRef::Local(slot))
│   │   ├── interpreter.rs    # AstPass trait (visitor pattern) + run_pass()
│   │   ├── token.rs          # Token/TokenKind with is_route_method()
│   │   ├── pretty.rs         # AST pretty printer (format_program)
│   │   └── mod.rs
│   ├── core/
│   │   ├── span.rs           # Source location tracking (Span, Span::join)
│   │   ├── error.rs          # Error types (LexError, ParseError, ResolveError)
│   │   ├── diagnostic.rs     # Error reporting with span info
│   │   └── mod.rs
│   ├── runtime/
│   │   ├── exec.rs           # Executor — core runtime engine (701 lines)
│   │   ├── value.rs          # Value enum: Null/Bool/Number/Str/List/Map/Response
│   │   ├── builtins.rs       # Built-in functions (clock, print, text, json, etc.)
│   │   ├── functions.rs      # FunctionRegistry (build_registry, get_index, get)
│   │   ├── env.rs            # Env with scope stack for globals/top-level
│   │   ├── control.rs        # RuntimeControl enum (Return/Break/Continue/Error)
│   │   └── mod.rs
│   ├── server/
│   │   ├── server.rs         # Hyper-based HTTP server + execute_route (pub, sync)
│   │   ├── routes.rs         # Router (compile, find_exact, match_path)
│   │   ├── query.rs          # parse_query + extract_path_params
│   │   └── mod.rs
│   └── tests/
├── tests/                    # Rust integration tests (cargo test)
│   ├── lexer_tests.rs        # ~48 tests
│   ├── parser_tests.rs       # ~60 tests
│   ├── resolver_tests.rs     # ~23 tests
│   ├── exec_tests.rs         # ~102 tests — full runtime execution
│   ├── integration_tests.rs  # ~50 tests — full pipeline + server + router
│   ├── pretty_tests.rs       # ~64 tests — AST pretty printer
│   ├── value_tests.rs        # ~39 tests
│   ├── builtin_tests.rs      # ~32 tests
│   ├── env_tests.rs          # ~15 tests
│   ├── token_tests.rs        # ~23 tests
│   ├── core_tests.rs         # ~16 tests
│   ├── query_tests.rs        # ~19 tests
│   └── control_tests.rs      # ~11 tests
├── ryo_test_file/            # .ryo test files (runnable with `ryo-lang <file> test`)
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
└── examples/                 # Showcase .ryo files (target syntax — may not run yet)
    ├── basics/               # Variables, functions, control flow, data
    ├── server/               # Minimal server, REST API, routes
    ├── html/                 # SSR pages, components, full app
    ├── errors/               # Error handling patterns
    └── modules/              # Multi-file project example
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

// NOTE: Implicit return (last expression) is NOT implemented yet.
// Functions return null unless an explicit `return` is used.
fn double(x) { return x * 2 }
```

### Control Flow
```ryo
if x > 10 {
  return "big"
} else if x > 5 {
  return "medium"
} else {
  return "small"
}

while i < 10 { i = i + 1 }

for user in users { log(user.name) }

// NOTE: C-style for loops (for i = 0; i < 10; i = i + 1) are NOT implemented.
// Only for..in is supported.

match status {
  "active" => "welcome"
  "banned" => "denied"
  _        => "unknown"
}
```

### Error Handling
```ryo
let val = risky() catch => 0                       // simple fallback (arrow form)
let val = risky() catch { return 0 }               // block form

// NOTE: catch |e| with error binding is NOT yet implemented.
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

  get "/users/{id}" {                    // path params use {id} syntax (NOT :id)
    let user = db.find("users", id)
    return json(user)
  }

  post "/users" body: User {             // typed body auto-validated (NOT YET IMPL)
    return json(db.insert("users", body), 201)
  }

  get "/advanced" (req) {                // raw request access (req.query, req.method, req.path)
    return json({ method: req.method })
  }
}
```

### Response Functions
- `json(data)` — JSON response (always status 200, status code arg not yet supported)
- `text(string)` — plain text (always status 200, status code arg not yet supported)
- `html { <h1>Hi</h1> }` — server-rendered HTML (**NOT YET IMPLEMENTED**)
- `redirect(url)` — **NOT YET IMPLEMENTED**
- `file(path)` — **NOT YET IMPLEMENTED**

### HTML (SSR) — **NOT YET IMPLEMENTED**
```ryo
// Target syntax — does not work yet
get "/" {
  return html {
    <Layout title="Home">
      <h1>Hello ${name}</h1>
    </Layout>
  }
}
```

### Types (Auto-Validation) — **NOT YET IMPLEMENTED**
```ryo
type User {
  name: string
  email: string
  age: number?       // optional
  tags: [string]     // array
}
```

### Imports — **NOT YET IMPLEMENTED**
```ryo
import { auth } from "./middleware"
import { User } from "./types"
```

---

## Implementation Details (Rust)

- **Language:** Rust (edition 2024)
- **HTTP:** `hyper` 1.x + `tokio` async runtime
- **CLI:** `clap` 4.x with derive
- **Architecture:** Lexer → Parser → AST → Resolver → Tree-walking Executor
- **No codegen** — interpreted at runtime
- **CLI subcommands:**
  - `ryo-lang <file> serve --port 8080` — start HTTP server
  - `ryo-lang <file> print-ast` — dump AST
  - `ryo-lang <file> test <METHOD> <PATH>` — execute a single route without starting server

### Runtime Architecture
- **Executor** uses flat `locals_slab: Vec<Value>` with `CallFrame { base: usize }` for **O(1)** variable access via `VarRef::Local(slot)` resolved at compile time by the Resolver.
- **Function dispatch** uses pre-resolved `call_resolutions: Box<[usize]>` indexed by `ExprId` for O(1) lookup; fallback to builtins then dynamic env lookup.
- **Env** (scope stack) is only used for globals/top-level — not for function locals.

---

## What's Implemented vs. TODO

### ✅ Working Now
- **Lexer, Parser, Resolver, Executor** — full pipeline
- **`let`** declarations, **`mut`** declarations (separate keyword: `mut x = 5`), **reassignment**
- **Arithmetic:** `+ - * / %` with division-by-zero protection
- **Comparison:** `== != < <= > >=`
- **Logical:** `&& || !`
- **Unary:** `-expr`, `!expr`
- **`if` / `else if` / `else`** — full chain (else if is nested if in a block)
- **`while`** loops with `break`, `continue`
- **`for..in`** loops — `for x in list { }` with `break`, `continue`
- **`match`** expressions — patterns: `_` (wildcard), `null`, `true`, `false`, numbers, strings, bare identifiers (treated as string patterns). Wildcard is always tried last regardless of position.
- **`fn`** declarations — top-level named functions, recursion, multiple params, local variables
- **`??`** null coalesce
- **`?.`** optional chaining (member access + method calls)
- **`catch =>`** simple fallback (arrow form) and **`catch { }`** block form
- **String interpolation** `"Hello ${expr}"` — with full sub-parser for embedded expressions
- **String concatenation** via `+` operator
- **String methods:** `.len()`, `.to_int()`, `.to_float()`
- **Objects** `{ k: v }` — creation, dot access, nested access; keys can be identifiers or strings
- **Arrays** `[1, 2, 3]` — creation, index access `arr[i]`, nested `arr[0][1]`
- **`server { }` block** — all 7 HTTP methods: `get`, `post`, `put`, `patch`, `delete`, `head`, `options`
- **Route handlers** — two forms: `get "/path" (req) { }` or `get "/path" { }`
- **Path parameters** — `get "/users/{id}" { }` with auto-extraction at runtime
- **Query string parsing** — `req.query` with percent-decoding
- **`req.method`**, **`req.path`** — injected into request map
- **Builtins:** `clock()`, `print()`, `dprint()`, `text()`, `json()`, `to_number()`, `range()`
- **Auto-response normalization:** `Response` → HTTP response; `Str` → text; `Map`/`List` → auto-JSON; `Null` → 204

### ❌ Not Yet Implemented
- `catch |e|` with error binding
- Status codes on `text()` / `json()` responses (second argument is silently ignored)
- `html { }` blocks (SSR)
- `type` declarations and auto-validation
- `import` / modules
- Middleware (`use`)
- `headers { }` block
- `static` file serving
- `redirect()` / `file()` response functions
- `req.body` access (POST/PUT/PATCH body is never read from HTTP request)
- `req.headers` access
- Closures / capturing variables (functions are top-level only)
- C-style `for` loops (`for i = 0; i < 10; i = i + 1`)
- Array/Map methods (`.push()`, `.map()`, `.filter()`, `.keys()`, `.values()`)
- `body: Type` on routes (typed body parsing/validation)
- Implicit return (last expression as return value — functions return `Null` without explicit `return`)

---

## ⚠️ Known Quirks & Gotchas (Critical for Writing Correct Code)

These are runtime behaviors, parser behaviors, and design choices that frequently cause subtle bugs in tests and new features. **Read these before writing any code.**

### Parser Behaviors

1. **`mut` is a separate keyword** — write `mut x = 5`, NOT `let mut x = 5`. The docs say "no `mut` keyword" but it exists in the implementation.

2. **Path params use `{id}` NOT `:id`** — the route `/users/{id}` uses curly-brace syntax. The parser auto-injects `let id = null` at the start of the route handler block. **Never manually add `let id = null`** in test code for path param routes — it causes "Duplicate variable" resolve errors.

3. **Query param syntax `?name`** in route paths (e.g., `get "/hello?name"`) — the parser strips the query part. Query params are accessed via `req.query` when handler has a parameter `(req)`.

4. **String interpolation has a debug `println!`** — `parser.rs` line ~736 prints `"Parsing interpolated string: {:?}"` to stdout during parsing. This is leftover debug output.

5. **`else if` is parsed as nested `if` inside a Block** — `Stmt::If { else_: Some(Block { stmts: [Stmt::If { ... }] }) }`. It's NOT a flat chain; it's recursive nesting.

6. **Match patterns: bare identifiers are strings** — `match x { foo => "matched" }` matches the string `"foo"`, not a variable binding. This differs from Rust semantics.

7. **Match wildcard `_` is always tried last** — regardless of where it appears in the match arms. It's collected separately as a fallback.

8. **`parse_program()` expects fn declarations THEN server block** — top-level functions must come before the `server { }` block.

### Runtime Behaviors

9. **No implicit return** — `fn double(x) { x * 2 }` returns `Null`, not `x * 2`. Always use explicit `return`.

10. **Member access only works on Maps** — `x.field` on anything other than `Map` (or `Null` for `?.`) is a runtime error. No method dispatch on lists/numbers.

11. **Index access only works on Lists** — no `map["key"]` bracket indexing on maps. Use `map.key` dot syntax instead.

12. **`text()` and `json()` ignore status code arguments** — only `args[0]` is used. A second argument for status code is silently ignored.

13. **Division by zero** — returns `RuntimeControl::Error("Division by zero")`, not a panic.

14. **`while` + `continue` re-evaluates the last statement** — when `continue` fires, the executor jumps back and re-evaluates the last expression in the body (seems designed for C-style for loop updates, but is a surprising side effect for regular while loops).

15. **`for..in` only works on `Value::List`** — iterating over anything else produces a runtime error ("Expected list to iterate over" or similar).

16. **POST/PUT/PATCH body is never read** — while these HTTP methods are routed correctly, the actual request body (`Incoming`) is never read or passed to handlers. Only query params and path params are available.

### Resolver Behaviors

17. **Resolver catches undefined variables at compile time** — accessing an undefined variable fails during `resolver.resolve()`, NOT at runtime. Tests for undefined variables must check the resolve phase.

18. **Reserved names** — the resolver prevents assignment to builtins like `"text"`, `"json"`, etc. It also prevents shadowing function names.

19. **Top-level variable reassignment** — `on_assign_target` returns `UndefinedVariable` for variables not in local scopes, effectively preventing top-level reassignment unless defined in current function scope.

### Testing Patterns

20. **Full test pipeline:** `lex_all(src) → Parser::new(tokens).parse_program() → Resolver::new().resolve(&mut program) → build_registry → Executor::new → execute_fn(&route.handler)`

21. **The `execute_route()` in `server.rs` is public and synchronous** — can be used in integration tests without starting the HTTP server.

22. **When testing path param routes:** Do NOT include `let id = null` in the test source — the parser auto-injects it. Including it manually causes "Duplicate variable 'id'" errors.

23. **When testing if/else assignment in functions:** Due to a known local-slot issue, prefer using `return` inside branches rather than variable assignment. Both branches' assignments may resolve to the same local slot.

---

## Rules When Helping With This Project

### Language Design
1. **Read `spec/grammar/ryo.ebnf` first** — it is the source of truth for syntax decisions.
2. **Read `docs/` for context** — especially `07-roadmap.md` for what's done vs. TODO.
3. **Examples in `examples/` show target syntax** — these files may not run yet but represent the design goal.
4. **Tests in `ryo_test_file/` are runnable** — only reference features that are already implemented.
5. **Rust tests in `tests/`** — 502+ integration tests covering all modules (`cargo test`).

### Code Style (Rust)
1. Keep functions small and focused.
2. Use `Result` / `Option` properly — avoid `.unwrap()` in production paths.
3. Error messages should include source location (line, column) when possible.
4. The interpreter is a tree-walker — no bytecode, no VM. Keep it simple.
5. Follow existing patterns in `src/runtime/` for adding new features.

### Code Style (Ryo)
1. **No semicolons** — newlines terminate statements.
2. **Curly braces** for all blocks — no significant whitespace.
3. **`let` declares**, bare assignment updates. (`mut` also works but is rarely used.)
4. **`server { }` is the entry point** — all routes live inside it.
5. **PascalCase = component** (in HTML), **snake_case = everything else**.

### Design Principles
1. **Business logic first** — if the developer has to think about the language instead of the feature, the design is wrong.
2. **Progressive disclosure** — simple things are simple, complex things are possible.
3. **Convention over configuration** — sensible defaults, opt-in complexity.
4. **One way to do things** — avoid multiple syntaxes for the same operation.

### Testing
- Run `cargo test` to run all 502+ Rust tests.
- Run `make test-ryo` to test all `.ryo` files.
- Run `make test-route FILE=ryo_test_file/x.ryo METHOD=GET PATH=/y` for individual routes.
- Run `make test-rust` for Rust unit tests.
- Run `make dev` for full cycle (format → lint → build → test).
- **Always write tests before implementing a feature.**

### Adding a New Feature (Checklist)
1. Write a test `.ryo` file in `ryo_test_file/` that uses the new syntax.
2. Write Rust tests in `tests/` covering the feature.
3. Add tokens to `src/compiler/token.rs` if new keywords are needed.
4. Update `src/compiler/lexer.rs` to recognize new tokens.
5. Add AST nodes to `src/compiler/ast.rs`.
6. Update `src/compiler/parser.rs` to parse the new syntax.
7. Update `src/compiler/resolver.rs` if variable resolution needs changes.
8. Update `src/runtime/exec.rs` or relevant runtime file to interpret it.
9. Update `spec/grammar/ryo.ebnf` to reflect the grammar change.
10. Run `cargo test && make dev` to verify everything passes.
