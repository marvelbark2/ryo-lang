# Phase 6 — Modules & Ecosystem

> **Status:** Not started  
> **Priority:** P1-P2 (important for real projects)  
> **Depends on:** Phase 2 (core language ✅ mostly complete), Phase 5 (types ❌ — not started)

This phase enables multi-file projects, a standard library, and built-in capabilities that make Ryo self-sufficient for building real web apps without external dependencies.

---

## 6.1 — `import { x } from "./file"`

### What's Missing

Everything lives in a single `.ryo` file. No way to split code across files.

### Target Syntax

```ryo
// types.ryo
type User {
  name: string
  email: string
}

type Post {
  title: string
  body: string
}
```

```ryo
// middleware.ryo
fn auth(req) {
  if req.headers.Authorization == null {
    return json({ error: "unauthorized" }, 401)
  }
}

fn cors(req) {
  headers {
    Access-Control-Allow-Origin: "*"
  }
}
```

```ryo
// app.ryo
import { User, Post } from "./types"
import { auth, cors } from "./middleware"

server {
  use auth
  use cors

  post "/users" body: User {
    return json(body, 201)
  }

  post "/posts" body: Post {
    return json(body, 201)
  }
}
```

### Implementation

**Token** — add `KwImport`, `KwFrom` keywords.

**AST:**

```rust
// ast.rs
#[derive(Debug, Clone)]
pub struct ImportDecl {
    pub span: Span,
    pub names: Vec<String>,    // ["User", "Post"]
    pub path: String,          // "./types"
}

pub struct Program {
    pub imports: Vec<ImportDecl>,   // NEW
    pub functions: Vec<FnDecl>,
    pub types: Vec<TypeDecl>,
    pub server: ServerDecl,
}
```

**Parser** — parse `import { ident, ident } from "path"`:

```rust
fn parse_import(&mut self) -> ImportDecl {
    self.expect(KwImport);
    self.expect(LBrace);
    
    let mut names = Vec::new();
    names.push(self.expect_ident());
    while self.check(Comma) {
        self.advance();
        if self.check(RBrace) { break } // trailing comma
        names.push(self.expect_ident());
    }
    self.expect(RBrace);
    
    self.expect(KwFrom);
    let path = self.expect_string();
    
    ImportDecl { span, names, path }
}
```

**File resolution** — resolve imports relative to the importing file:

```rust
fn resolve_import_path(current_file: &Path, import_path: &str) -> PathBuf {
    let base = current_file.parent().unwrap_or(Path::new("."));
    let mut target = base.join(import_path);
    
    // Auto-add .ryo extension if not present
    if target.extension().is_none() {
        target.set_extension("ryo");
    }
    
    target
}
```

**Module loader** — lex, parse, and resolve each imported file. Extract only the requested names:

```rust
pub struct ModuleLoader {
    loaded: HashMap<PathBuf, Program>,  // cache
}

impl ModuleLoader {
    pub fn load(&mut self, path: &Path) -> Result<&Program, String> {
        if !self.loaded.contains_key(path) {
            let source = std::fs::read_to_string(path)
                .map_err(|e| format!("Cannot read {}: {}", path.display(), e))?;
            let tokens = Lexer::new(&source).tokenize();
            let program = Parser::new(tokens).parse();
            self.loaded.insert(path.to_owned(), program);
        }
        Ok(&self.loaded[path])
    }
    
    pub fn resolve_imports(&mut self, program: &Program, file: &Path) -> Result<ResolvedProgram, String> {
        let mut all_functions = program.functions.clone();
        let mut all_types = program.types.clone();
        
        for import in &program.imports {
            let target = resolve_import_path(file, &import.path);
            let module = self.load(&target)?;
            
            for name in &import.names {
                // Find function or type with this name
                if let Some(f) = module.functions.iter().find(|f| f.name == *name) {
                    all_functions.push(f.clone());
                } else if let Some(t) = module.types.iter().find(|t| t.name == *name) {
                    all_types.push(t.clone());
                } else {
                    return Err(format!("'{}' not found in {}", name, import.path));
                }
            }
        }
        
        Ok(ResolvedProgram { functions: all_functions, types: all_types, server: program.server.clone() })
    }
}
```

**Circular import detection** — track the import chain and error if a cycle is detected:

```rust
fn load_with_chain(&mut self, path: &Path, chain: &mut Vec<PathBuf>) -> Result<(), String> {
    if chain.contains(&path.to_path_buf()) {
        return Err(format!("Circular import detected: {} -> {}", 
            chain.last().unwrap().display(), path.display()));
    }
    chain.push(path.to_path_buf());
    // ... load and process imports recursively
    chain.pop();
    Ok(())
}
```

### Test File

```ryo
// tests/module_types.ryo (helper file)
type Greeting {
  message: string
}

fn make_greeting(name) {
  return { message: "Hello " + name }
}
```

```ryo
// tests/modules.ryo (main file)
import { Greeting, make_greeting } from "./module_types"

server {
  get "/greet?name" {
    let g = make_greeting(name ?? "world")
    return json(g)
  }
}
```

---

## 6.2 — Standard Library (String, Array, Math)

### What's Missing

No built-in utility functions beyond `json()`, `text()`, `print()`, `clock()`.

### Target Syntax

```ryo
// String functions
let upper = to_upper("hello")         // "HELLO"
let lower = to_lower("HELLO")         // "hello"
let trimmed = trim("  hi  ")          // "hi"
let parts = split("a,b,c", ",")       // ["a", "b", "c"]
let joined = join(["a", "b"], "-")    // "a-b"
let has = contains("hello", "ell")    // true
let sub = substring("hello", 1, 3)   // "el"
let len = length("hello")            // 5
let replaced = replace("hi world", "world", "ryo")  // "hi ryo"
let starts = starts_with("hello", "he")   // true
let ends = ends_with("hello", "lo")       // true

// Array functions
let len = length([1, 2, 3])          // 3
let pushed = push([1, 2], 3)         // [1, 2, 3]
let first = [1, 2, 3][0]            // 1 (already works)
let rev = reverse([1, 2, 3])         // [3, 2, 1]
let flat = flatten([[1,2],[3,4]])     // [1, 2, 3, 4]
let has = contains([1, 2, 3], 2)     // true
let idx = index_of([1, 2, 3], 2)     // 1

// Math functions
let n = to_number("42")              // 42 (already exists)
let s = to_string(42)                // "42"
let a = abs(-5)                      // 5
let mx = max(3, 7)                   // 7
let mn = min(3, 7)                   // 3
let fl = floor(3.7)                  // 3
let cl = ceil(3.2)                   // 4
let rn = round(3.5)                  // 4
let rd = random()                    // 0.0..1.0
```

### Implementation

**Builtins** — extend `runtime/builtins.rs` with all new functions:

```rust
pub fn call_builtin(name: &str, args: &[Value]) -> Option<Result<Value, String>> {
    match name {
        // Existing...
        "text" | "json" | "clock" | "print" | "dprint" => { /* ... */ }
        
        // String functions
        "to_upper" => string_op(args, |s| s.to_uppercase()),
        "to_lower" => string_op(args, |s| s.to_lowercase()),
        "trim" => string_op(args, |s| s.trim().to_string()),
        "length" => {
            match args.get(0) {
                Some(Value::Str(s)) => Some(Ok(Value::Number(s.len() as f64))),
                Some(Value::List(l)) => Some(Ok(Value::Number(l.len() as f64))),
                _ => Some(Err("length() expects string or array".into())),
            }
        }
        "split" => {
            match (args.get(0), args.get(1)) {
                (Some(Value::Str(s)), Some(Value::Str(sep))) => {
                    let parts: Vec<Value> = s.split(sep.as_str())
                        .map(|p| Value::Str(p.to_string()))
                        .collect();
                    Some(Ok(Value::List(parts)))
                }
                _ => Some(Err("split() expects (string, separator)".into())),
            }
        }
        "join" => {
            match (args.get(0), args.get(1)) {
                (Some(Value::List(items)), Some(Value::Str(sep))) => {
                    let strs: Vec<String> = items.iter().map(|v| v.stringify()).collect();
                    Some(Ok(Value::Str(strs.join(sep))))
                }
                _ => Some(Err("join() expects (array, separator)".into())),
            }
        }
        "contains" => {
            match (args.get(0), args.get(1)) {
                (Some(Value::Str(s)), Some(Value::Str(sub))) => {
                    Some(Ok(Value::Bool(s.contains(sub.as_str()))))
                }
                (Some(Value::List(items)), Some(val)) => {
                    Some(Ok(Value::Bool(items.iter().any(|v| values_equal(v, val)))))
                }
                _ => Some(Err("contains() expects (string|array, value)".into())),
            }
        }
        
        // Math functions
        "abs" => num_op(args, |n| n.abs()),
        "floor" => num_op(args, |n| n.floor()),
        "ceil" => num_op(args, |n| n.ceil()),
        "round" => num_op(args, |n| n.round()),
        "max" => {
            match (args.get(0), args.get(1)) {
                (Some(Value::Number(a)), Some(Value::Number(b))) => Some(Ok(Value::Number(a.max(*b)))),
                _ => Some(Err("max() expects two numbers".into())),
            }
        }
        "min" => {
            match (args.get(0), args.get(1)) {
                (Some(Value::Number(a)), Some(Value::Number(b))) => Some(Ok(Value::Number(a.min(*b)))),
                _ => Some(Err("min() expects two numbers".into())),
            }
        }
        "random" => Some(Ok(Value::Number(rand_f64()))),
        
        // Conversion
        "to_string" => Some(Ok(Value::Str(args.get(0).map_or("null".into(), |v| v.stringify())))),
        "to_number" => { /* already exists */ }
        
        _ => None,
    }
}

fn string_op(args: &[Value], f: impl Fn(&str) -> String) -> Option<Result<Value, String>> {
    match args.get(0) {
        Some(Value::Str(s)) => Some(Ok(Value::Str(f(s)))),
        _ => Some(Err("expected string argument".into())),
    }
}

fn num_op(args: &[Value], f: impl Fn(f64) -> f64) -> Option<Result<Value, String>> {
    match args.get(0) {
        Some(Value::Number(n)) => Some(Ok(Value::Number(f(*n)))),
        _ => Some(Err("expected number argument".into())),
    }
}
```

**Update `is_builtin`** — add all new function names.

### Test File

```ryo
server {
  get "/stdlib" {
    let upper = to_upper("hello")
    let parts = split("a,b,c", ",")
    let len = length(parts)
    let joined = join(parts, "-")
    
    return json({
      upper: upper,
      parts: parts,
      len: len,
      joined: joined,
      abs: abs(-5),
      max: max(3, 7)
    })
  }
}
// → { "upper": "HELLO", "parts": ["a","b","c"], "len": 3, "joined": "a-b-c", "abs": 5, "max": 7 }
```

---

## 6.3 — `fetch()` for HTTP Calls

### What's Missing

No way to call external HTTP APIs from a route handler.

### Target Syntax

```ryo
get "/weather?city" {
  let result = fetch("https://api.weather.com/v1?city=${city}") catch => null
  if result == null {
    return json({ error: "weather API failed" }, 502)
  }
  return json(result)
}

// POST with body
post "/webhook" {
  let response = fetch("https://hooks.slack.com/notify", {
    method: "POST",
    body: json_encode({ text: "New signup!" }),
    headers: {
      Content-Type: "application/json"
    }
  })
  return json({ sent: true })
}
```

### Implementation

**Async challenge** — the interpreter is synchronous, but `fetch()` needs async HTTP. Two approaches:

**Option A: Block on async (simpler, v1)**

```rust
"fetch" => {
    let url = match args.get(0) {
        Some(Value::Str(u)) => u.clone(),
        _ => return Some(Err("fetch() expects url string".into())),
    };
    
    // Block the current thread on an async HTTP call
    let result = tokio::runtime::Handle::current().block_on(async {
        let client = reqwest::Client::new();
        let resp = client.get(&url).send().await?;
        let body = resp.text().await?;
        Ok::<_, reqwest::Error>(body)
    });
    
    match result {
        Ok(body) => {
            // Try to parse as JSON, fallback to string
            match parse_json_value(&body) {
                Ok(val) => Some(Ok(val)),
                Err(_) => Some(Ok(Value::Str(body))),
            }
        }
        Err(e) => Some(Err(format!("fetch error: {}", e))),
    }
}
```

**Option B: Async interpreter (future)**

Make the interpreter async-aware. Significantly more complex — defer to a later version.

**Dependencies** — add `reqwest` to `Cargo.toml`:

```toml
[dependencies]
reqwest = { version = "0.12", features = ["json"] }
```

**Return value** — `fetch()` returns:
- JSON body parsed to `Value::Map` or `Value::List` if response is JSON
- `Value::Str` if response is not JSON
- Throws error on network failure (catchable with `catch`)

### Test File

```ryo
server {
  get "/fetch-test" {
    let data = fetch("https://httpbin.org/get") catch => null
    if data == null {
      return json({ error: "fetch failed" }, 502)
    }
    return json({ fetched: true })
  }
}
```

> **Note:** Integration tests for `fetch()` require network access. Use a mock server or skip in CI.

---

## 6.4 — `db.*` Built-in Database Layer

### What's Missing

No built-in way to persist data. Every real web app needs a database.

### Target Syntax

```ryo
// In-memory store (v1) — auto-persists to a JSON file
get "/users" {
  let users = db.find("users")
  return json(users)
}

get "/users/:id" {
  let user = db.find_one("users", { id: id })
  if user == null {
    return json({ error: "not found" }, 404)
  }
  return json(user)
}

post "/users" body: User {
  let saved = db.insert("users", body)    // auto-generates id
  return json(saved, 201)
}

put "/users/:id" body: User {
  let updated = db.update("users", { id: id }, body)
  return json(updated)
}

delete "/users/:id" {
  db.delete("users", { id: id })
  return json({ deleted: id })
}
```

### Implementation

**Phase 1: In-memory store with JSON persistence**

```rust
// runtime/db.rs
use std::collections::HashMap;
use std::sync::{Arc, RwLock};

pub struct Database {
    collections: RwLock<HashMap<String, Vec<Value>>>,
    file_path: Option<PathBuf>,
}

impl Database {
    pub fn new(persist_path: Option<&str>) -> Self {
        let mut db = Self {
            collections: RwLock::new(HashMap::new()),
            file_path: persist_path.map(PathBuf::from),
        };
        if let Some(path) = &db.file_path {
            db.load_from_file(path);
        }
        db
    }
    
    pub fn find(&self, collection: &str) -> Value {
        let cols = self.collections.read().unwrap();
        match cols.get(collection) {
            Some(items) => Value::List(items.clone()),
            None => Value::List(vec![]),
        }
    }
    
    pub fn find_one(&self, collection: &str, filter: &Value) -> Value {
        let cols = self.collections.read().unwrap();
        match cols.get(collection) {
            Some(items) => {
                items.iter()
                    .find(|item| matches_filter(item, filter))
                    .cloned()
                    .unwrap_or(Value::Null)
            }
            None => Value::Null,
        }
    }
    
    pub fn insert(&self, collection: &str, mut doc: Value) -> Value {
        let mut cols = self.collections.write().unwrap();
        let items = cols.entry(collection.to_string()).or_default();
        
        // Auto-generate ID
        if let Value::Map(ref mut m) = doc {
            if !m.contains_key("id") {
                m.insert("id".into(), Value::Str(generate_id()));
            }
        }
        
        items.push(doc.clone());
        self.persist();
        doc
    }
    
    pub fn delete(&self, collection: &str, filter: &Value) -> bool {
        let mut cols = self.collections.write().unwrap();
        if let Some(items) = cols.get_mut(collection) {
            let before = items.len();
            items.retain(|item| !matches_filter(item, filter));
            self.persist();
            items.len() < before
        } else {
            false
        }
    }
}
```

**Builtin dispatching** — `db` is a special object. Calls like `db.find("users")` are dispatched:

```rust
// When evaluating: db.find("users")
// This is a method call on a special "db" object
ExprKind::Call(callee, args) => {
    if let ExprKind::Member(obj, method) = &callee.kind {
        if let ExprKind::Ident(name) = &obj.kind {
            if name == "db" {
                return self.call_db_method(method, args);
            }
        }
    }
    // ... normal function call
}
```

### Test File

```ryo
server {
  get "/items" {
    let items = db.find("items")
    return json(items)
  }

  post "/items" (req) {
    let item = db.insert("items", req.body)
    return json(item, 201)
  }
}
```

> **Note:** `db.*` is a v2 feature. For v1, focus on imports and stdlib. The database layer adds significant complexity (persistence, concurrency, filtering).

---

## 6.5 — `log()` Built-in

### What's Missing

`print()` writes to stdout but there's no structured logging.

### Target Syntax

```ryo
get "/users/:id" {
  log("Fetching user ${id}")           // INFO level (default)
  log("warn", "User not found: ${id}") // WARN level
  log("error", "Database failed")      // ERROR level
  
  return json({ id: id })
}
```

### Implementation

**Builtin:**

```rust
"log" => {
    match args.len() {
        1 => {
            // log(message) — INFO level
            let msg = args[0].stringify();
            eprintln!("[INFO] {}", msg);
            Some(Ok(Value::Null))
        }
        2 => {
            // log(level, message)
            let level = args[0].stringify().to_uppercase();
            let msg = args[1].stringify();
            eprintln!("[{}] {}", level, msg);
            Some(Ok(Value::Null))
        }
        _ => Some(Err("log() expects (message) or (level, message)".into()))
    }
}
```

**Future enhancement** — structured JSON logging, log levels, output to file.

### Test File

```ryo
server {
  get "/logged" {
    log("handling request")
    return text("ok")
  }
}
```

---

## Implementation Order

```
6.5  log()                — trivial, immediate value
6.2  stdlib (string/math) — extends builtins, no new concepts
6.1  import/from          — biggest change, enables multi-file
6.3  fetch()              — requires reqwest dependency + async handling
6.4  db.*                 — complex, defer to v2
```

---

## Checklist Per Feature

1. [ ] Write test `.ryo` files in `tests/`
2. [ ] Add `KwImport`, `KwFrom` tokens to `token.rs`
3. [ ] Update `lexer.rs`
4. [ ] Add `ImportDecl` to `ast.rs`
5. [ ] Add import parsing to `parser.rs`
6. [ ] Create module loader (`module_loader.rs`)
7. [ ] Extend `runtime/builtins.rs` with stdlib functions
8. [ ] Add `reqwest` dependency for `fetch()`
9. [ ] Create `runtime/db.rs` for database layer
10. [ ] Update `is_builtin()` with all new function names
11. [ ] Update `spec/grammar/ryo.ebnf`
12. [ ] Add Makefile test targets
13. [ ] Run `make dev`
