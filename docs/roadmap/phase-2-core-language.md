# Phase 2 — Complete Core Language

> **Status:** Mostly complete (12 of 15 features done)  
> **Priority:** P0 (build next)  
> **Depends on:** Phase 1 (Foundation) ✅

This phase fills the gaps in control flow, error handling, and expressions to make Ryo a complete scripting language before adding HTTP/HTML features.

**Current status:**
- ✅ `else if` — fully working (parsed as nested `if` inside a Block)
- ✅ `for..in` — fully working (`for x in list {}` with break/continue)
- ✅ `match` — fully working (patterns: `_`, `null`, `true`, `false`, numbers, strings, bare identifiers as string patterns)
- ✅ String interpolation — fully working (`"Hello ${expr}"` with sub-parser)
- ✅ `stream fn` sugar — `stream fn name() { emit ... }` desugars to `fn name() { return stream { ... } }`
- ✅ Lambda/arrow functions — `x => expr` and `(x, y) => expr` with closure capture
- ✅ Pipeline builtins — `map`, `filter`, `collect`, `reduce`, `sum`, `count` 
- ✅ Lazy stream pipelines — `map`/`filter` on streams build lazy chains, materialized by terminal ops
- ❌ `catch |e|` with error access — not started
- ❌ Implicit return — not started (functions return `Null` without explicit `return`)
- ❌ Ternary `a ? b : c` — not started
- ❌ Error object shape — not started

---

## 2.1 — `else if` ✅

### What's Missing

Currently `if/else` works, but chaining conditions requires nested blocks:

```ryo
// ❌ Today — ugly nesting
if x > 100 {
  "big"
} else {
  if x > 50 {
    "medium"
  } else {
    "small"
  }
}
```

### Target Syntax

```ryo
// ✅ Goal — flat chain
if x > 100 {
  "big"
} else if x > 50 {
  "medium"
} else if x > 0 {
  "small"
} else {
  "zero or negative"
}
```

### Implementation

**AST change** — extend the `If` statement to hold a list of else-if branches:

```rust
// ast.rs
Stmt::If {
    condition: Box<Expr>,
    then_block: Vec<Stmt>,
    else_if_branches: Vec<(Expr, Vec<Stmt>)>,  // NEW — zero or more
    else_block: Option<Vec<Stmt>>,
}
```

**Parser change** — after parsing the `then` block, loop on `else if` before checking for a final `else`:

```
if_stmt = "if" expr block { "else" "if" expr block } [ "else" block ]
```

**Runtime change** — evaluate conditions in order, execute the first matching branch.

### Test File

```ryo
// tests/control_flow.ryo
get "/classify?n" {
  let x = to_number(n ?? "0")
  if x > 100 {
    return text("big")
  } else if x > 50 {
    return text("medium")
  } else if x > 0 {
    return text("small")
  } else {
    return text("zero or negative")
  }
}
```

---

## 2.2 — `for..in` Loop ✅

### What's Missing

Only C-style `for` exists. Iterating over arrays requires manual indexing:

```ryo
// ❌ Today
for i = 0; i < users.length; i = i + 1 {
  let user = users[i]
  log(user.name)
}
```

### Target Syntax

```ryo
// ✅ Goal
for user in users {
  log(user.name)
}

for tag in user.tags {
  log(tag)
}

for i in range(0, 10) {
  log(i)
}
```

### Implementation

**Token** — add `In` keyword to `token.rs`.

**AST change:**

```rust
// ast.rs
Stmt::ForIn {
    variable: String,       // loop variable name
    iterable: Box<Expr>,    // expression that produces an array
    body: Vec<Stmt>,
}
```

**Parser** — when parsing `for`, if the next token after the identifier is `in`, parse as `ForIn`. Otherwise, parse as C-style `For`.

**Runtime** — evaluate iterable, assert it's an array, iterate:

```rust
// runtime/exec.rs
Stmt::ForIn { variable, iterable, body } => {
    let collection = eval_expr(iterable)?;
    match collection {
        Value::Array(items) => {
            for item in items {
                env.define(&variable, item.clone());
                execute_block(body, env)?;
            }
        }
        _ => return Err("for..in requires an array")
    }
}
```

### Test File

```ryo
get "/sum-array" {
  let nums = [10, 20, 30]
  let total = 0
  for n in nums {
    total = total + n
  }
  return json({ total: total })
}
// Expected: { "total": 60 }
```

---

## 2.3 — `match` Expression ✅

### What's Missing

Complex dispatch requires chained `if/else if` blocks:

```ryo
// ❌ Today
if status == "active" {
  return "welcome"
} else {
  if status == "banned" {
    return "denied"
  } else {
    return "unknown"
  }
}
```

### Target Syntax

```ryo
// ✅ Goal
match status {
  "active" => "welcome"
  "banned" => "denied"
  _        => "unknown"
}

// With blocks
match method {
  "GET" => {
    let data = db.find("users")
    return json(data)
  }
  "POST" => {
    let saved = db.insert("users", body)
    return json(saved, 201)
  }
  _ => return json({ error: "method not allowed" }, 405)
}
```

### Implementation

**AST change:**

```rust
// ast.rs
Expr::Match {
    subject: Box<Expr>,
    arms: Vec<MatchArm>,
}

struct MatchArm {
    pattern: MatchPattern,
    body: MatchBody,  // single Expr or Vec<Stmt> block
}

enum MatchPattern {
    Value(Expr),      // literal or ident
    Wildcard,         // _
}
```

**Parser** — parse `match expr { arm* }` where each arm is `pattern => expr` or `pattern => block`.

**Runtime** — evaluate subject, compare against each arm pattern using `==`, execute the first match. `_` always matches.

### Test File

```ryo
fn status_text(code) {
  match code {
    200 => "OK"
    201 => "Created"
    404 => "Not Found"
    500 => "Internal Server Error"
    _   => "Unknown"
  }
}

get "/status?code" {
  return text(status_text(to_number(code ?? "200")))
}
// GET /status?code=404 → "Not Found"
```

---

## 2.4 — `catch |e|` With Error Access

### What's Missing

`catch =>` provides a simple fallback but you can't inspect the error:

```ryo
// ❌ Today — no error info
let val = risky() catch => 0
```

### Target Syntax

```ryo
// ✅ One-liner with error
let val = risky() catch |e| => "Failed: ${e.message}"

// ✅ Block with error
let val = risky() catch |e| {
  log("Error: ${e.message}")
  if e.code == "NOT_FOUND" {
    return json({ error: "not found" }, 404)
  }
  return json({ error: e.message }, 500)
}
```

### Error Object Shape

```ryo
// e is an object with:
e.message   // string — human-readable description
e.code      // string — machine-readable code ("DIV_ZERO", "NOT_FOUND", etc.)
```

### Implementation

**AST change:**

```rust
// ast.rs — extend existing Catch
Expr::Catch {
    expr: Box<Expr>,
    error_binding: Option<String>,  // None = catch =>, Some("e") = catch |e|
    handler: CatchHandler,
}

enum CatchHandler {
    Expr(Box<Expr>),       // catch => value  OR  catch |e| => expr
    Block(Vec<Stmt>),      // catch |e| { ... }
}
```

**Parser** — after `catch`, check for `|ident|` before `=>` or `{`.

**Runtime** — when the expression errors, if there's an error binding, create an error object and bind it in the handler scope:

```rust
// runtime/exec.rs
let error_obj = Value::Object(HashMap::from([
    ("message".into(), Value::String(err.message())),
    ("code".into(), Value::String(err.code())),
]));
env.define(binding, error_obj);
```

### Test File

```ryo
get "/safe-divide?a&b" {
  let x = to_number(a ?? "10")
  let y = to_number(b ?? "0")

  let result = (x / y) catch |e| {
    return json({ error: e.message, code: e.code }, 400)
  }
  return json({ result: result })
}
// GET /safe-divide?a=10&b=0 → { "error": "division by zero", "code": "DIV_ZERO" }
```

---

## 2.5 — String Interpolation `"${expr}"` ✅

### What's Missing

Strings are plain literals. No way to embed expressions:

```ryo
// ❌ Today
let msg = "Hello " + name + ", you are " + age + " years old"
```

### Target Syntax

```ryo
// ✅ Goal
let msg = "Hello ${name}, you are ${age} years old"
let calc = "2 + 2 = ${2 + 2}"
let nested = "User: ${user.name} (${user.role})"
```

### Implementation

**Lexer change** — when inside a `"..."` string, scan for `${`. When found:
1. Emit `StringPart("Hello ")` token
2. Switch to expression mode, parse until matching `}`
3. Continue scanning the rest of the string

**AST change:**

```rust
// ast.rs
Expr::StringInterp {
    parts: Vec<StringPart>,
}

enum StringPart {
    Literal(String),
    Expr(Expr),
}
```

**Runtime** — evaluate each part, convert to string, concatenate.

### Test File

```ryo
get "/greet?name&age" {
  let msg = "Hello ${name ?? "stranger"}, age ${age ?? "unknown"}"
  return text(msg)
}
// GET /greet?name=Ada&age=30 → "Hello Ada, age 30"
```

---

## 2.6 — Implicit Return (Last Expression)

### What's Missing

Every function needs an explicit `return`:

```ryo
// ❌ Today
fn double(x) {
  return x * 2
}
```

### Target Syntax

```ryo
// ✅ Goal — last expression is the return value
fn double(x) {
  x * 2
}

fn greet(name) {
  "Hello ${name}"
}

// Explicit return still works for early exit
fn abs(x) {
  if x < 0 { return -x }
  x
}
```

### Implementation

**Runtime change** — when executing a function body, if no `Return` control flow was triggered, use the value of the last expression statement as the return value.

```rust
// runtime/functions.rs
fn call_function(func, args, env) -> Value {
    let mut last_value = Value::Null;
    for stmt in &func.body {
        last_value = execute_stmt(stmt, env)?;
    }
    // If no explicit return was hit, use last_value
    last_value
}
```

### Test File

```ryo
fn add(a, b) { a + b }
fn is_even(n) { n % 2 == 0 }

get "/implicit" {
  return json({ sum: add(3, 4), even: is_even(10) })
}
// Expected: { "sum": 7, "even": true }
```

---

## 2.7 — Ternary Expression `a ? b : c`

### What's Missing

Inline conditional values require a full `if/else` block:

```ryo
// ❌ Today
let label = "unknown"
if x > 5 {
  label = "big"
} else {
  label = "small"
}
```

### Target Syntax

```ryo
// ✅ Goal
let label = x > 5 ? "big" : "small"
return json({ role: user.admin ? "Admin" : "User" })

// In HTML interpolation
html { <p>${user.admin ? "Admin" : "User"}</p> }
```

### Implementation

**AST change:**

```rust
// ast.rs
Expr::Ternary {
    condition: Box<Expr>,
    then_expr: Box<Expr>,
    else_expr: Box<Expr>,
}
```

**Parser** — after parsing an `or_expr`, if the next token is `?`, parse ternary. Precedence: below `||`, above `??`.

**Runtime** — evaluate condition, return `then_expr` if truthy, `else_expr` otherwise.

### Test File

```ryo
get "/ternary?x" {
  let n = to_number(x ?? "0")
  let label = n > 50 ? "big" : "small"
  return json({ label: label })
}
// GET /ternary?x=100 → { "label": "big" }
```

---

## Implementation Order

```
2.1  else if              — easiest, just extend existing if
2.5  string interpolation — needed by almost everything after
2.2  for..in              — needed for html loops
2.3  match                — clean dispatch
2.8  stream fn sugar      — parser sugar, no runtime change
2.9  lambdas              — arrow functions with closure capture
2.10 pipeline builtins    — map/filter/collect/reduce/sum/count
2.11 lazy pipelines       — LazyStreamDef for deferred evaluation
2.4  catch |e|            — extend existing catch
2.6  implicit return      — small runtime change
2.7  ternary              — simple expression
```

---

## 2.8 — `stream fn` Sugar ✅

### What It Does

`stream fn` is a parser-level shorthand. Instead of wrapping the body in `return stream { ... }`, the entire body IS the stream:

```ryo
// ✅ With sugar
stream fn naturals() {
  let i = 0
  loop { emit i; i = i + 1 }
}

// Equivalent to:
fn naturals() {
  return stream {
    let i = 0
    loop { emit i; i = i + 1 }
  }
}
```

### Implementation

**Parser only** — when `stream` is followed by `fn`, parse the function normally, then wrap the body stmts in a `Return(StreamExpr(body_stmts))`. No AST or runtime changes needed.

---

## 2.9 — Lambda / Arrow Functions ✅

### Syntax

```ryo
// Single parameter — no parens needed
let double = x => x * 2

// Multiple parameters — parens required
let add = (a, b) => a + b

// As arguments to pipeline builtins
[1, 2, 3] |> map(x => x * 2)
[1, 2, 3] |> reduce((acc, x) => acc + x, 0)
```

### Implementation

**AST** — new `ExprKind::Lambda(Vec<String>, Box<Expr>)` variant.

**Parser** — in `parse_prefix`, detect `IDENT => ...` for single-param and `(params) => ...` for multi-param using lookahead (`is_lambda_params()`).

**Resolver** — `on_lambda_start(span, params)` pushes a scope with sentinel `u16::MAX` slots for params. `on_lambda_end(span)` pops. Locals checked before builtins to allow variable shadowing.

**Runtime** — `Heap::Lambda(LambdaDef)` stores params, body expr, env snapshot, and locals snapshot. `call_lambda` restores captures and evaluates body.

---

## 2.10 — Pipeline Builtins ✅

### Built-in Functions

| Function  | Signature                  | Behavior                                                  |
| --------- | -------------------------- | --------------------------------------------------------- |
| `map`     | `map(source, fn)`          | Transform each element. Eager on arrays, lazy on streams. |
| `filter`  | `filter(source, fn)`       | Keep matching elements. Always lazy (builds pipeline).    |
| `collect` | `collect(source)`          | Materialize lazy pipeline into array.                     |
| `reduce`  | `reduce(source, fn, init)` | Fold into single value with accumulator.                  |
| `sum`     | `sum(source)`              | Add all numeric elements.                                 |
| `count`   | `count(source)`            | Count elements.                                           |

All work with `|>` pipe operator: `source |> map(x => x * 2) |> filter(x => x > 10) |> take(5)`.

### Implementation

Added to `is_builtin()` in `builtins.rs`. `is_reserved_builtin()` only includes core builtins (print, json, etc.) — pipeline names like `sum`/`count` can still be used as variable names (locals take priority over builtins in resolver).

---

## 2.11 — Lazy Stream Pipelines ✅

### What It Does

When `map` or `filter` is called on a stream, it does NOT immediately iterate. Instead, it builds a `LazyStreamDef` — a chain of `LazyOp::Map(lambda)` / `LazyOp::Filter(lambda)` operations. Evaluation is deferred until a **terminal operation** forces it:

- `take(n)` — collect first N values
- `collect()` — materialize all values
- `sum()` / `count()` / `reduce()` — aggregate

```ryo
// Nothing computed until take(4) forces evaluation:
naturals() |> map(x => x * 2) |> filter(x => x > 100) |> take(4)
// [102, 104, 106, 108]
```

### Implementation

**Value system** — `LazyOp` enum (`Map(LambdaDef)`, `Filter(LambdaDef)`), `LazyStreamDef` struct (source `Value` + ops `Vec<LazyOp>`), `Heap::LazyStream(LazyStreamDef)` variant.

**Executor** — `materialize_pipeline()` drives the source stream/array, applies ops per-item, and feeds a terminal. `apply_ops_to_items()` runs map/filter chains. `collect_stream_with_ops()` handles stream sources with lazy op chains.

---

## Checklist Per Feature

1. [ ] Write test `.ryo` file in `tests/`
2. [ ] Add tokens (if needed) to `token.rs`
3. [ ] Update `lexer.rs`
4. [ ] Add AST nodes to `ast.rs`
5. [ ] Update `parser.rs`
6. [ ] Update `runtime/exec.rs`
7. [ ] Update `spec/grammar/ryo.ebnf`
8. [ ] Add Makefile test target
9. [ ] Run `make dev`
