# Phase 7 — Developer Experience

> **Status:** Partially started (test suite complete, error messages partial)  
> **Priority:** P1-P3 (makes Ryo usable → loved)  
> **Depends on:** All previous phases (DX wraps around the entire language)

**Current status:**
- ✅ 502+ Rust integration tests across 13 test files (`cargo test`)
- ✅ Error types with span info (LexError, ParseError, ResolveError)
- Partial: Resolver errors include source location; runtime errors are basic strings
- ❌ Rich error display, hot reload, formatter, editor support, REPL, linter

This phase is about making Ryo a joy to use — great error messages, fast feedback loops, formatting tools, editor integration, and interactive exploration. These features don't add language capabilities, but they determine whether developers adopt Ryo.

---

## 7.1 — Error Messages with Line Numbers and Context

### What's Missing

Current errors are basic strings like `"undefined variable 'x'"`. No line numbers, no source context, no suggestions.

### Target Output

```
error[E001]: undefined variable 'username'
  --> app.ryo:15:12
   |
14 | get "/hello" {
15 |   return text(username)
   |                ^^^^^^^^ not found in this scope
   |
   = help: did you mean 'user_name'?
```

```
error[E002]: type mismatch in route body
  --> app.ryo:8:26
   |
 7 | post "/users" body: User {
 8 |   return json(body.age + "years")
   |                          ^^^^^^^ expected number, found string
   |
   = note: cannot add number and string
```

### Implementation

**Error struct** — create rich error types in `error.rs`:

```rust
// error.rs
#[derive(Debug)]
pub struct RyoError {
    pub code: ErrorCode,
    pub message: String,
    pub span: Span,
    pub source_line: Option<String>,
    pub help: Option<String>,
    pub notes: Vec<String>,
}

#[derive(Debug, Clone, Copy)]
pub enum ErrorCode {
    E001,  // undefined variable
    E002,  // type mismatch
    E003,  // parse error — unexpected token
    E004,  // missing field
    E005,  // wrong number of arguments
    E006,  // division by zero
    E007,  // import not found
    E008,  // route conflict
    // ...
}

impl RyoError {
    pub fn display(&self, source: &str, filename: &str) -> String {
        let mut out = String::new();
        
        // Header
        out.push_str(&format!("error[{:?}]: {}\n", self.code, self.message));
        out.push_str(&format!("  --> {}:{}:{}\n", filename, self.span.line, self.span.col));
        
        // Source context
        let lines: Vec<&str> = source.lines().collect();
        let line_idx = self.span.line - 1;
        
        // Show preceding line for context
        if line_idx > 0 {
            out.push_str(&format!("   |\n"));
            out.push_str(&format!("{:>3} | {}\n", line_idx, lines.get(line_idx - 1).unwrap_or(&"")));
        }
        
        // Show error line
        out.push_str(&format!("{:>3} | {}\n", self.span.line, lines.get(line_idx).unwrap_or(&"")));
        
        // Underline
        let padding = " ".repeat(self.span.col - 1);
        let underline = "^".repeat(self.span.len.max(1));
        out.push_str(&format!("   | {}{} {}\n", padding, underline, self.message));
        
        // Help
        if let Some(help) = &self.help {
            out.push_str(&format!("   |\n   = help: {}\n", help));
        }
        
        // Notes
        for note in &self.notes {
            out.push_str(&format!("   = note: {}\n", note));
        }
        
        out
    }
}
```

**Span tracking** — ensure every AST node and every runtime operation carries its `Span`. Currently spans are on most nodes but some operations lose location info.

**Diagnostic module** — enhance `diagnostic.rs`:

```rust
// diagnostic.rs
pub struct DiagnosticEngine {
    source: String,
    filename: String,
    errors: Vec<RyoError>,
    warnings: Vec<RyoError>,
}

impl DiagnosticEngine {
    pub fn report_error(&mut self, err: RyoError) {
        eprintln!("{}", err.display(&self.source, &self.filename));
        self.errors.push(err);
    }
    
    pub fn has_errors(&self) -> bool {
        !self.errors.is_empty()
    }
    
    pub fn summary(&self) -> String {
        format!("error: {} error(s) found", self.errors.len())
    }
}
```

**Fuzzy matching for "did you mean?":**

```rust
fn suggest_similar(name: &str, known: &[String]) -> Option<String> {
    known.iter()
        .filter(|k| levenshtein(name, k) <= 2)
        .min_by_key(|k| levenshtein(name, k))
        .cloned()
}

fn levenshtein(a: &str, b: &str) -> usize {
    // Standard edit distance algorithm
    let m = a.len();
    let n = b.len();
    let mut dp = vec![vec![0usize; n + 1]; m + 1];
    for i in 0..=m { dp[i][0] = i }
    for j in 0..=n { dp[0][j] = j }
    for i in 1..=m {
        for j in 1..=n {
            let cost = if a.as_bytes()[i-1] == b.as_bytes()[j-1] { 0 } else { 1 };
            dp[i][j] = (dp[i-1][j] + 1).min(dp[i][j-1] + 1).min(dp[i-1][j-1] + cost);
        }
    }
    dp[m][n]
}
```

### Phases of Error Improvement

1. **All errors include line:col** — minimum viable
2. **Source context (show the line)** — much more helpful
3. **Underlines pointing to the error** — precise
4. **"did you mean?" suggestions** — delightful
5. **Error codes for documentation** — professional

### Test

```sh
# Run a file with intentional errors and check stderr output
$ ryo-lang tests/bad_syntax.ryo serve
error[E001]: undefined variable 'usrname'
  --> tests/bad_syntax.ryo:3:15
   |
 2 | get "/hello" {
 3 |   return text(usrname)
   |               ^^^^^^^ not found in this scope
   |
   = help: did you mean 'username'?
```

---

## 7.2 — Hot Reload on File Save

### What's Missing

After changing a `.ryo` file, the developer must stop the server and restart manually.

### Target Behavior

```sh
$ ryo-lang app.ryo serve --port 3000
Listening on http://127.0.0.1:3000

# Developer edits app.ryo...
[reload] File changed: app.ryo
[reload] Recompiled in 2ms — 0 errors
[reload] Routes updated, server still running

# If there's an error:
[reload] File changed: app.ryo
[reload] Compile error:
  error[E003]: unexpected token 'EOF'
    --> app.ryo:12:1
[reload] Keeping previous version running
```

### Implementation

**File watcher** — use the `notify` crate to watch for changes:

```toml
[dependencies]
notify = "6"
```

```rust
// hot_reload.rs
use notify::{Watcher, RecursiveMode, watcher, DebouncedEvent};
use std::sync::mpsc;
use std::time::Duration;

pub fn watch_and_reload(
    file_path: &Path,
    program: Arc<RwLock<Program>>,
    router: Arc<RwLock<Router>>,
) {
    let (tx, rx) = mpsc::channel();
    let mut watcher = watcher(tx, Duration::from_millis(200)).unwrap();
    watcher.watch(file_path, RecursiveMode::NonRecursive).unwrap();
    
    std::thread::spawn(move || {
        loop {
            match rx.recv() {
                Ok(DebouncedEvent::Write(_)) | Ok(DebouncedEvent::Create(_)) => {
                    eprintln!("[reload] File changed: {}", file_path.display());
                    
                    // Re-read, re-lex, re-parse
                    match reload_program(file_path) {
                        Ok((new_program, new_router)) => {
                            *program.write().unwrap() = new_program;
                            *router.write().unwrap() = new_router;
                            eprintln!("[reload] Recompiled — routes updated");
                        }
                        Err(e) => {
                            eprintln!("[reload] Compile error:\n{}", e);
                            eprintln!("[reload] Keeping previous version running");
                        }
                    }
                }
                _ => {}
            }
        }
    });
}
```

**Server integration** — the HTTP server handler must read from `Arc<RwLock<Program>>` instead of `Arc<Program>` to support hot swapping:

```rust
// Each request reads the current program version
let program = program.read().unwrap().clone();
let router = router.read().unwrap().clone();
// ... handle request with current version
```

**CLI flag:** `ryo-lang app.ryo serve --watch` (or make it default in dev mode).

### Key Design Decision

- **Atomic swap** — reload is all-or-nothing. If the new code has errors, keep serving the old code.
- **No state preservation** — in-memory data (db) is lost on reload. This is acceptable for v1.
- **Only watch the main file + imports** — watch all files in the import graph.

---

## 7.3 — `ryo fmt` Formatter

### What's Missing

No automatic code formatting tool.

### Target Behavior

```sh
# Format a file
$ ryo-lang fmt app.ryo

# Format all .ryo files in directory
$ ryo-lang fmt .

# Check formatting without modifying (CI mode)
$ ryo-lang fmt --check app.ryo
```

### Before / After

```ryo
// Before (messy)
get"/users/:id"{
let user=db.find_one("users",{id:id})
if user==null{
return json({error:"not found"},404)}
return json(user)
}
```

```ryo
// After (formatted)
get "/users/:id" {
  let user = db.find_one("users", { id: id })
  if user == null {
    return json({ error: "not found" }, 404)
  }
  return json(user)
}
```

### Implementation

**Architecture** — parse the file to AST, then pretty-print the AST back to source code. The existing `pretty.rs` module is a starting point.

**Formatter rules:**

```rust
// formatter.rs
pub struct Formatter {
    indent: usize,
    indent_str: String,  // "  " (2 spaces)
    output: String,
}

impl Formatter {
    pub fn format_program(&mut self, program: &Program) -> String {
        // Imports first
        for import in &program.imports {
            self.format_import(import);
            self.newline();
        }
        if !program.imports.is_empty() { self.newline() }
        
        // Types
        for type_decl in &program.types {
            self.format_type(type_decl);
            self.newline();
        }
        
        // Functions
        for func in &program.functions {
            self.format_fn(func);
            self.newline();
        }
        
        // Server block
        self.format_server(&program.server);
        
        self.output.clone()
    }
    
    fn format_stmt(&mut self, stmt: &Stmt) {
        match stmt {
            Stmt::Let { name, init, .. } => {
                self.write("let ");
                self.write(name);
                self.write(" = ");
                self.format_expr(init);
            }
            Stmt::If { cond, then_, else_, .. } => {
                self.write("if ");
                self.format_expr(cond);
                self.write(" ");
                self.format_block(then_);
                if let Some(els) = else_ {
                    self.write(" else ");
                    self.format_block(els);
                }
            }
            // ... all statement types
        }
    }
}
```

**Formatting conventions (hardcoded):**
- 2-space indentation
- Space around operators (`=`, `==`, `+`, etc.)
- Space before `{`
- No trailing whitespace
- Single blank line between top-level declarations
- No blank lines inside blocks (except for readability between logical sections)

**CLI subcommand:**

```rust
// main.rs
#[derive(Subcommand)]
enum Commands {
    Serve { #[arg(long, default_value = "8080")] port: u16 },
    PrintAst,
    Test { method: String, path: String },
    Fmt {                          // NEW
        #[arg(long)]
        check: bool,               // don't write, just check
    },
}
```

---

## 7.4 — VS Code Syntax Highlighting

### What's Missing

`.ryo` files have no editor support. Developers see plain text.

### Target

- Keyword highlighting (`server`, `get`, `post`, `fn`, `let`, `if`, `else`, `for`, `in`, `match`, `catch`, `return`, `type`, `import`, `from`, `use`, `static`, `html`, `headers`)
- String highlighting (including `${}` interpolation markers)
- Number highlighting
- Comment highlighting (`//` and `/* */`)
- HTML tag highlighting inside `html { }` blocks
- Bracket matching

### Implementation

**TextMate grammar** — create a VS Code extension with a `.tmLanguage.json` file:

```
ryo-vscode/
├── package.json
├── syntaxes/
│   └── ryo.tmLanguage.json
├── language-configuration.json
└── README.md
```

```json
// package.json
{
  "name": "ryo-language",
  "displayName": "Ryo Language",
  "version": "0.1.0",
  "engines": { "vscode": "^1.80.0" },
  "categories": ["Programming Languages"],
  "contributes": {
    "languages": [{
      "id": "ryo",
      "aliases": ["Ryo"],
      "extensions": [".ryo"],
      "configuration": "./language-configuration.json"
    }],
    "grammars": [{
      "language": "ryo",
      "scopeName": "source.ryo",
      "path": "./syntaxes/ryo.tmLanguage.json"
    }]
  }
}
```

```json
// syntaxes/ryo.tmLanguage.json
{
  "scopeName": "source.ryo",
  "patterns": [
    { "include": "#comments" },
    { "include": "#strings" },
    { "include": "#keywords" },
    { "include": "#numbers" },
    { "include": "#functions" },
    { "include": "#types" },
    { "include": "#http-methods" }
  ],
  "repository": {
    "keywords": {
      "match": "\\b(fn|let|return|if|else|while|for|in|match|break|continue|catch|server|import|from|use|static|headers|html|type|true|false|null)\\b",
      "name": "keyword.control.ryo"
    },
    "http-methods": {
      "match": "\\b(get|post|put|delete|patch|head|options)\\b",
      "name": "keyword.other.http-method.ryo"
    },
    "strings": {
      "begin": "\"",
      "end": "\"",
      "name": "string.quoted.double.ryo",
      "patterns": [
        {
          "begin": "\\$\\{",
          "end": "\\}",
          "name": "meta.interpolation.ryo",
          "patterns": [{ "include": "$self" }]
        },
        {
          "match": "\\\\.",
          "name": "constant.character.escape.ryo"
        }
      ]
    },
    "numbers": {
      "match": "\\b\\d+(\\.\\d+)?\\b",
      "name": "constant.numeric.ryo"
    },
    "comments": {
      "patterns": [
        { "match": "//.*$", "name": "comment.line.double-slash.ryo" },
        { "begin": "/\\*", "end": "\\*/", "name": "comment.block.ryo" }
      ]
    },
    "functions": {
      "match": "\\b([a-z_][a-zA-Z0-9_]*)\\s*\\(",
      "captures": { "1": { "name": "entity.name.function.ryo" } }
    },
    "types": {
      "match": "\\b([A-Z][a-zA-Z0-9]*)\\b",
      "name": "entity.name.type.ryo"
    }
  }
}
```

```json
// language-configuration.json
{
  "comments": {
    "lineComment": "//",
    "blockComment": ["/*", "*/"]
  },
  "brackets": [
    ["{", "}"],
    ["[", "]"],
    ["(", ")"]
  ],
  "autoClosingPairs": [
    { "open": "{", "close": "}" },
    { "open": "[", "close": "]" },
    { "open": "(", "close": ")" },
    { "open": "\"", "close": "\"" },
    { "open": "<", "close": ">", "notIn": ["string"] }
  ],
  "surroundingPairs": [
    ["{", "}"],
    ["[", "]"],
    ["(", ")"],
    ["\"", "\""]
  ]
}
```

**Publish** — `vsce package` → `.vsix` file → publish to VS Code Marketplace or install locally.

---

## 7.5 — REPL (Read-Eval-Print Loop)

### What's Missing

No interactive way to test expressions or snippets.

### Target Behavior

```sh
$ ryo-lang repl
Ryo v0.1.0 — type expressions to evaluate, :help for commands

ryo> 2 + 2
4

ryo> let name = "Ada"
ryo> "Hello ${name}"
"Hello Ada"

ryo> fn double(x) { x * 2 }
ryo> double(21)
42

ryo> [1, 2, 3].length
3

ryo> :quit
```

### Implementation

```rust
// repl.rs
use std::io::{self, Write};

pub fn run_repl() {
    println!("Ryo v0.1.0 — type expressions to evaluate, :help for commands\n");
    
    let mut executor = Executor::new_standalone();
    let stdin = io::stdin();
    
    loop {
        print!("ryo> ");
        io::stdout().flush().unwrap();
        
        let mut line = String::new();
        if stdin.read_line(&mut line).is_err() || line.is_empty() {
            break;
        }
        
        let line = line.trim();
        
        // Commands
        match line {
            ":quit" | ":q" => break,
            ":help" | ":h" => {
                println!("  :quit    Exit the REPL");
                println!("  :help    Show this help");
                println!("  :clear   Clear the environment");
                continue;
            }
            ":clear" => {
                executor = Executor::new_standalone();
                println!("Environment cleared.");
                continue;
            }
            "" => continue,
            _ => {}
        }
        
        // Try parsing as statement, then as expression
        match eval_repl_input(line, &mut executor) {
            Ok(Value::Null) => {} // don't print null for statements
            Ok(val) => println!("{}", val.stringify()),
            Err(e) => eprintln!("error: {}", e),
        }
    }
}
```

**CLI subcommand:**

```rust
#[derive(Subcommand)]
enum Commands {
    Serve { .. },
    PrintAst,
    Test { .. },
    Fmt { .. },
    Repl,      // NEW
}
```

**Standalone executor** — the REPL needs an executor that works without a server block:

```rust
impl Executor {
    pub fn new_standalone() -> Self {
        Self {
            env: Env::new(),
            funcs: Arc::new(FunctionRegistry::empty()),
            locals_slab: Vec::new(),
            frames: Vec::new(),
            resolutions: Box::new([]),
            call_resolutions: Box::new([]),
        }
    }
}
```

---

## 7.6 — Linter

### What's Missing

No static analysis beyond parsing errors.

### Target Warnings

```
warning: unused variable 'temp'
  --> app.ryo:5:7
  |
5 | let temp = compute()
  |     ^^^^ value assigned but never read
  |
  = help: prefix with _ to suppress: _temp

warning: route '/users' defined twice
  --> app.ryo:12:3
   |
 8 | get "/users" { ... }
   | --- first definition
12 | get "/users" { ... }
   | ^^^ duplicate route (second definition will shadow)

warning: unreachable code after return
  --> app.ryo:7:5
  |
6 |   return json(data)
7 |   log("done")
  |   ^^^^^^^^^^^ this code will never execute
```

### Implementation

**Lint passes** — run after parsing, before execution:

```rust
// linter.rs
pub struct Linter {
    warnings: Vec<RyoError>,
}

impl Linter {
    pub fn lint(&mut self, program: &Program) {
        self.check_unused_variables(program);
        self.check_duplicate_routes(program);
        self.check_unreachable_code(program);
        self.check_empty_blocks(program);
    }
    
    fn check_unused_variables(&mut self, program: &Program) {
        // Walk AST, collect all let bindings
        // Walk AST again, collect all variable reads
        // Report bindings that are never read (unless prefixed with _)
    }
    
    fn check_duplicate_routes(&mut self, program: &Program) {
        let mut seen = HashMap::new();
        for route in &program.server.routes {
            let key = (route.method, route.path.clone());
            if let Some(first_span) = seen.get(&key) {
                self.warnings.push(RyoError {
                    code: ErrorCode::W001,
                    message: format!("route '{} {}' defined twice", route.method, route.path),
                    span: route.span,
                    help: Some("remove the duplicate or use different paths".into()),
                    ..Default::default()
                });
            } else {
                seen.insert(key, route.span);
            }
        }
    }
    
    fn check_unreachable_code(&mut self, program: &Program) {
        // In each block, if a return/break/continue is found,
        // any statements after it are unreachable
    }
}
```

**CLI integration:** Linting runs automatically as part of `make dev` and `ryo-lang lint app.ryo`.

---

## Implementation Order

```
7.1  Error messages       — highest impact, immediate improvement
7.5  REPL                 — fast iteration during development
7.2  Hot reload           — essential for web development
7.6  Linter               — catches bugs early
7.4  VS Code extension    — editor experience
7.3  ryo fmt              — code consistency
```

---

## Checklist Per Feature

1. [ ] Define error codes and message formats in `error.rs`
2. [ ] Enhance `diagnostic.rs` with source context display
3. [ ] Add Levenshtein distance for "did you mean?" suggestions
4. [ ] Add `notify` dependency for hot reload
5. [ ] Implement file watcher in `hot_reload.rs`
6. [ ] Create formatter in `formatter.rs`
7. [ ] Create `ryo-vscode/` extension directory
8. [ ] Write TextMate grammar `.tmLanguage.json`
9. [ ] Implement REPL loop in `repl.rs`
10. [ ] Create linter passes in `linter.rs`
11. [ ] Add CLI subcommands: `fmt`, `repl`, `lint`
12. [ ] Run `make dev`
