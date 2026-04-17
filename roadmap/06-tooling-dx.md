# Tooling and Developer Experience

**Ryo — CLI, Package Manager, Formatter, Linter, REPL, Debugger, Editor Integrations**

---

## 1. The Tooling Philosophy

> **One binary. Zero friction.**

The entire Ryo toolchain ships in a single `ryo` binary. No separate tools to install, no version conflicts between fmt and check, no ecosystem fragmentation between package managers. This is the Go model applied to a web language.

```bash
ryo run app.ryo          # Run
ryo build                # Compile to binary
ryo test                 # Run tests
ryo fmt                  # Format code
ryo check                # Static analysis
ryo add package-name     # Add dependency
ryo dev                  # Dev mode (hot reload)
ryo repl                 # Interactive shell
ryo lsp                  # Language server (for editors)
```

Everything through `ryo`. No `npm`, no `cargo`, no separate `ryo-fmt` binary.

---

## 2. The `ryo` CLI

### 2.1 Command Reference

#### `ryo run <file>` — Execute a Ryo file

```bash
ryo run app.ryo
ryo run app.ryo --port 8080
ryo run app.ryo --env production
ryo run app.ryo --debug      # Tree-walking interpreter with extra diagnostics
```

- Resolves imports relative to the file
- Loads `.env` file from current directory automatically
- Sets `RYO_ENV` environment variable
- Prints startup info: port, routes registered, startup time

#### `ryo dev <file>` — Development mode

```bash
ryo dev app.ryo
```

- Watches all `.ryo` files in the project for changes
- On change: re-parses, re-resolves, hot-swaps route handlers
- Preserves `state { }` across reloads where possible
- Prints changed files and reload time
- Shows compilation errors inline, doesn't crash the server

Hot reload strategy:
1. Debounce file system events (50ms window)
2. Re-parse and re-compile changed files
3. Validate new code (type check, resolve)
4. If valid: hot-swap handlers atomically
5. If invalid: print error, keep old handlers running

#### `ryo build` — Compile to standalone binary

```bash
ryo build                           # Build for current platform
ryo build --target linux-x64        # Cross-compile
ryo build --target linux-arm64      # ARM target
ryo build --target macos-arm64
ryo build --output ./dist/myapp
ryo build --release                 # Full optimizations
ryo build --debug                   # Debug symbols included
```

Output: single static binary (~15MB base, grows with embedded assets)

#### `ryo new <name>` — Project scaffolding

```bash
ryo new my-app
ryo new my-app --template api         # REST API template
ryo new my-app --template web         # SSR web app template
ryo new my-app --template minimal     # Single file
```

Generated structure for `--template web`:
```
my-app/
├── ryo.toml          # Project config
├── app.ryo           # Entry point
├── pages/
│   ├── home.ryo
│   └── about.ryo
├── components/
│   └── layout.ryo
├── public/
│   └── styles.css
└── .env.example
```

#### `ryo test` — Test runner

```bash
ryo test                      # Run all *.test.ryo files
ryo test src/users.test.ryo   # Run specific file
ryo test --watch              # Watch mode
ryo test --coverage           # Coverage report
ryo test --filter "user auth" # Run tests matching pattern
ryo test --parallel           # Run test files in parallel (default: true)
```

#### `ryo fmt` — Code formatter

```bash
ryo fmt                   # Format all .ryo files in project
ryo fmt app.ryo           # Format specific file
ryo fmt --check           # Exit 1 if formatting needed (for CI)
ryo fmt --diff            # Show diff without modifying
```

#### `ryo check` — Static analysis

```bash
ryo check                 # Check all .ryo files
ryo check app.ryo         # Check specific file
ryo check --strict        # Enable all warnings as errors
ryo check --json          # Machine-readable JSON output
```

#### `ryo add <package>` — Install a dependency

```bash
ryo add ryo-auth
ryo add ryo-auth@1.2.0
ryo add ryo-auth --dev             # dev dependency only
ryo add ./local/my-lib             # local package
ryo add github:user/repo           # git dependency
```

#### `ryo install` — Install all dependencies

```bash
ryo install               # Install from ryo.toml
ryo install --frozen      # Only use ryo.lock, fail if out of date (for CI)
```

#### `ryo repl` — Interactive REPL

```bash
ryo repl                  # General REPL
ryo repl --import app.ryo # REPL with app context loaded
```

#### `ryo lsp` — Language Server Protocol

```bash
ryo lsp                   # Start LSP server on stdio (for editors)
ryo lsp --port 7777       # Start LSP on TCP port
```

#### `ryo bench` — Benchmarking

```bash
ryo bench                 # Run bench blocks in source
ryo bench --http          # HTTP load test mode
ryo bench --compare v0.3  # Compare against previous version
```

#### `ryo openapi` — API documentation

```bash
ryo openapi               # Generate OpenAPI 3.1 spec from routes
ryo openapi --format yaml # YAML output
ryo openapi --output api.json
```

#### `ryo migrate <version>` — Migration helper

```bash
ryo migrate 0.2           # Apply automated migration for breaking changes
ryo migrate 0.3 --dry-run # Preview changes without modifying files
```

---

## 3. Package Manager

### 3.1 `ryo.toml` — Project Manifest

```toml
[project]
name = "my-app"
version = "1.0.0"
description = "A Ryo web application"
license = "MIT"

[language]
edition = "2025"
# experimental = ["generics"]  # opt-in to experimental features

[server]
port = 3000
entry = "app.ryo"

[dependencies]
ryo-auth = "^1.0.0"
ryo-email = "^0.3.0"
some-lib = { path = "./local/some-lib" }
another = { git = "https://github.com/user/repo", tag = "v1.2.0" }

[dev-dependencies]
ryo-test-helpers = "^0.5.0"

[build]
target = "linux-x64"
assets = ["public/**/*"]

[scripts]
start = "ryo run app.ryo"
dev = "ryo dev app.ryo"
test = "ryo test"
build = "ryo build --release"
deploy = "ryo deploy --fly"
```

### 3.2 `ryo.lock` — Lockfile

The lockfile ensures reproducible installs. It records exact resolved versions of every dependency and their checksums.

```toml
# This file is auto-generated. Do not edit manually.
# Commit this file to version control.

[[package]]
name = "ryo-auth"
version = "1.2.3"
source = "registry+https://packages.ryo-lang.org"
checksum = "sha256:abc123..."

[[package]]
name = "ryo-email"
version = "0.3.1"
source = "registry+https://packages.ryo-lang.org"
checksum = "sha256:def456..."
```

### 3.3 Dependency Resolution Algorithm

Ryo uses a **pubgrub-compatible** solver for dependency resolution:
1. Build constraint graph from all direct and transitive deps
2. Find a version assignment that satisfies all constraints
3. If impossible: print a clear conflict report showing which deps conflict
4. Write resolved versions to `ryo.lock`

No `node_modules`-style duplication. Each package exists in one version in the install.

### 3.4 Package Install Location

Packages install to:
- Dev machine: `~/.ryo/packages/<name>/<version>/`
- CI/Docker: respect `RYO_PACKAGE_DIR` env var
- Hermetic builds: `./ryo_packages/` (project-local, for containers)

---

## 4. Formatter

### 4.1 Design Goals

- **Zero configuration** — one true Ryo style, no debate
- **Idempotent** — formatting already-formatted code is a no-op
- **Fast** — entire project formatted < 500ms
- **Deterministic** — same input always produces same output across platforms

### 4.2 Formatting Rules

| Rule             | Spec                                              |
| ---------------- | ------------------------------------------------- |
| Indentation      | 2 spaces (not tabs)                               |
| Line length      | 100 characters soft limit; never split at < 80    |
| Trailing commas  | Always, in multi-line constructs                  |
| Blank lines      | One blank line between top-level declarations     |
| Brace style      | Same-line opening: `get "/users" {`               |
| String quotes    | Always double quotes                              |
| Operator spacing | Always spaces around binary operators             |
| Pipe alignment   | Aligned on column when chained                    |
| HTML blocks      | Indented HTML tags, one per line                  |
| Comments         | Preserved as-is; blank line before block comments |

### 4.3 Example: Before and After

Before (unformatted):
```ryo
fn   greet(name,greeting="Hello"){
return $"{greeting}, {name}!"
}
server{get "/users/{id}"{let user=db.find("users",id)
return json(user??{error:"not found"},user?200:404)}
}
```

After `ryo fmt`:
```ryo
fn greet(name, greeting = "Hello") {
  return $"{greeting}, {name}!"
}

server {
  get "/users/{id}" {
    let user = db.find("users", id)
    return json(user ?? { error: "not found" }, user ? 200 : 404)
  }
}
```

---

## 5. Linter (`ryo check`)

### 5.1 Rule Categories

#### Type Safety (errors)
| Rule                     | Example                                                |
| ------------------------ | ------------------------------------------------------ |
| `undefined_variable`     | Using `x` before it's declared                         |
| `type_mismatch`          | Passing `string` where `number` is expected            |
| `unreachable_match_arm`  | Match arm can never be reached                         |
| `missing_required_field` | Missing field in `type`-validated body                 |
| `null_deref`             | Accessing field on potentially-null value without `?.` |

#### Correctness (errors)
| Rule                      | Example                                         |
| ------------------------- | ----------------------------------------------- |
| `infinite_loop`           | `while true` without `break`                    |
| `collect_infinite_stream` | `collect()` on infinite stream                  |
| `sql_injection_risk`      | String interpolation directly in SQL string     |
| `raw_html_user_input`     | `raw(user_input)` without sanitization          |
| `missing_return_path`     | Function with conditional return but no default |

#### Style (warnings)
| Rule              | Example                                     |
| ----------------- | ------------------------------------------- |
| `unused_variable` | `let x = 5` — `x` never used                |
| `unused_import`   | Imported function never called              |
| `dead_code`       | Unreachable code after `return`             |
| `shadow_variable` | `let x` inside scope where outer `x` exists |
| `long_function`   | Function with > 50 lines                    |
| `complex_match`   | Match with > 10 arms                        |

#### Performance (hints)
| Rule                        | Example                                            |
| --------------------------- | -------------------------------------------------- |
| `eager_collect_in_loop`     | `collect()` inside a loop body                     |
| `repeated_db_query_in_loop` | DB query inside `for..in`                          |
| `large_json_in_state`       | Very large object stored in `server { state { } }` |

### 5.2 Configuration (minimal)

```toml
[linter]
# Only these rules are configurable — everything else is non-negotiable
error_on_warnings = false       # Make warnings errors in CI
ignore = ["unused_variable"]    # Suppress specific rules
```

---

## 6. REPL

The Ryo REPL provides an interactive development environment.

### 6.1 Features

```
ryo> let x = 10
ryo> x * 2
▶ 20
ryo> fn double(n) { n * 2 }
ryo> [1,2,3] |> map(double)
▶ [2, 4, 6]
ryo> :load app.ryo
✓ Loaded app.ryo (3 functions, 2 types)
ryo> greet("Ada")
▶ "Hello, Ada!"
ryo> :type greet
fn(name: string, greeting: string?) → string
ryo> :help
```

### 6.2 REPL Commands

| Command           | Description                       |
| ----------------- | --------------------------------- |
| `:load <file>`    | Load a .ryo file into the REPL    |
| `:type <expr>`    | Show inferred type of expression  |
| `:doc <name>`     | Show documentation for a function |
| `:reset`          | Clear all definitions             |
| `:history`        | Show command history              |
| `:save <file>`    | Save session to file              |
| `:quit` or Ctrl+D | Exit                              |

---

## 7. Debugger

### 7.1 Design

The Ryo debugger uses the Debug Adapter Protocol (DAP) — the same protocol used by VS Code for all languages. This enables debugging through VS Code, Neovim, and other DAP-compatible editors.

```bash
ryo debug app.ryo       # Start with debugger attached
```

### 7.2 Capabilities

| Capability               | Available (v0.6+)                        |
| ------------------------ | ---------------------------------------- |
| Breakpoints              | Line-based, conditional, hit count       |
| Step over / into / out   | Per-expression stepping                  |
| Variable inspection      | All locals and captured variables        |
| Watch expressions        | Evaluate expressions at break            |
| Call stack               | Full call stack with file/line           |
| REPL at breakpoint       | Evaluate arbitrary code at current scope |
| HTTP request breakpoints | Break on incoming route match            |
| Log points               | Print without stopping (non-invasive)    |

### 7.3 Limitations

- Debugging runs on the tree-walking interpreter (not the bytecode VM)
- Production builds (`ryo build --release`) cannot be debugged
- Hot reload in `ryo dev` is disabled while debugger is attached

---

## 8. Editor Integrations

### 8.1 VS Code Extension

**Package:** `ryo-lang.ryo-language` (VS Code Marketplace)

| Feature                    | Status |
| -------------------------- | ------ |
| Syntax highlighting        | v0.6   |
| File icons                 | v0.6   |
| Snippets (common patterns) | v0.6   |
| LSP integration            | v0.6   |
| Format on save             | v0.6   |
| Error diagnostics inline   | v0.6   |
| Go to definition           | v0.6   |
| Hover documentation        | v0.7   |
| Auto-complete              | v0.7   |
| Rename symbol              | v0.7   |
| Find all references        | v0.7   |
| Debug adapter              | v0.8   |
| Test explorer              | v0.8   |
| Inlay hints (types)        | v0.9   |

### 8.2 Language Server Protocol (LSP)

`ryo lsp` implements LSP 3.17. Capability status:

| Feature               | Status    | Notes                                                                |
| --------------------- | --------- | -------------------------------------------------------------------- |
| Diagnostics           | ✅ Shipped | Lex/parse/resolve errors pushed on every save                        |
| Completions           | ✅ Shipped | Context-aware: locals, imports, stdlib, dot-chains, stores, snippets |
| Hover                 | ✅ Shipped | Keywords, builtins, variables with type hints                        |
| Go-to-definition      | ✅ Shipped | Functions, structs, variables, stores, middleware, providers         |
| Find references       | ✅ Shipped | Scope-aware, skips strings/comments                                  |
| Rename                | ✅ Shipped | Scope-aware with prepare-rename validation                           |
| Signature help        | ✅ Shipped | Nested call + multiline aware, builtins + user functions + stores    |
| Document symbols      | ✅ Shipped | Functions, structs, routes, stores (queries/actions), schedules      |
| Document highlight    | ✅ Shipped | Write/read distinction at definition vs usage sites                  |
| Semantic tokens       | ✅ Shipped | Keywords, functions, variables, strings, numbers, operators          |
| Formatting            | ✅ Shipped | Full file formatting with UTF-16 correctness                         |
| Folding ranges        | ✅ Shipped | Brace-based, string/comment aware                                    |
| Inlay hints           | ✅ Shipped | Parameter name hints at call sites, variable type hints              |
| Code actions          | 🔜 Planned | Server-side quick fixes                                              |
| Workspace symbols     | 🔜 Planned | Cross-file symbol search                                             |
| Cross-file references | 🔜 Planned | Requires workspace symbol index                                      |

### 8.3 Neovim

Configuration snippet for `nvim-lspconfig`:

```lua
require('lspconfig').ryo.setup {
  cmd = { 'ryo', 'lsp' },
  filetypes = { 'ryo' },
  root_dir = require('lspconfig.util').root_pattern('ryo.toml', '.git'),
}
```

### 8.4 JetBrains (IntelliJ/Rider/WebStorm)

Community-maintained plugin. Official support timeline: post-1.0.

---

## 9. Development Tools Timeline

| Version | Tool                                              | Status    |
| ------- | ------------------------------------------------- | --------- |
| 0.2     | `ryo run` improvements (better errors, port flag) | core team |
| 0.3     | `ryo fmt` v1 — formatter                          | core team |
| 0.3     | `ryo check` v1 — basic linter                     | core team |
| 0.3     | `ryo test` v1 — test runner                       | core team |
| 0.4     | `ryo dev` — hot reload                            | core team |
| 0.5     | `ryo new` — project scaffolding                   | core team |
| 0.6     | `ryo add` / `ryo install` — package manager       | core team |
| 0.6     | `ryo repl` — interactive shell                    | core team |
| 0.6     | VS Code extension (syntax + LSP)                  | core team |
| 0.7     | `ryo build` — AOT binary compilation              | core team |
| 0.7     | `ryo lsp` — full LSP server                       | core team |
| 0.7     | `ryo openapi` — API spec generation               | core team |
| 0.8     | `ryo debug` — DAP debugger                        | core team |
| 0.8     | VS Code debug adapter                             | core team |
| 0.9     | `ryo bench` — benchmarking tooling                | core team |
| 1.0     | All tools stable and documented                   | core team |
