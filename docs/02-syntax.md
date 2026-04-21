# Syntax Reference

Complete syntax guide for the Ryo language.

---

## Comments

```ryo
// Single-line comment

/* 
  Multi-line 
  comment 
*/
```

---

## Variables

```ryo
let x = 10                     // declaration
x = 20                         // reassignment
let mut counter = 0            // explicit mutable binding
let name = "Ada"               // string
let active = true              // boolean
let empty = null               // null
```

`let mut` marks a binding as mutable for the optimizer/JIT. Plain `let` still allows reassignment in practice.

---

## Operators

### Arithmetic
```ryo
a + b       // addition
a - b       // subtraction
a * b       // multiplication
a / b       // division
a % b       // modulo
-a          // negation
```

### Comparison
```ryo
a == b      // equal
a != b      // not equal
a > b       // greater than
a < b       // less than
a >= b      // greater or equal
a <= b      // less or equal
```

### Logical
```ryo
a && b      // and (short-circuits rhs when lhs is falsy)
a || b      // or  (short-circuits rhs when lhs is truthy)
!a          // not
```

### Compound Assignment
```ryo
x += 1                     // equivalent to x = x + 1
```

### Pipe
```ryo
a |> f                     // pipe — equivalent to f(a)
a |> f(x)                  // pipe with args — equivalent to f(a, x)
a |> f(x) |> g             // chaining — equivalent to g(f(a, x))
```

### Null & Error
```ryo
a ?? b                     // null coalesce — b if a is null
a catch => b               // catch — b if a throws
a catch(e) => e.message    // catch with error access
```

### Type check
```ryo
x is number                // true if x is a number
x is string                // same for string / bool / list / map / null
p is Point                 // true if p matches struct Point
if body is User { ... }    // guard usage
```

### Ternary
```ryo
let label = active ? "on" : "off"
```

---

## Strings

```ryo
let plain = "hello world"
let interpolated = $"Hello {name}, you are {age} years old"
let escaped = "she said \"hi\""
```

All strings prefixed with `$` support interpolation. You can embed any expression inside `{}`.

---

## Arrays

```ryo
let nums = [1, 2, 3]
let first = nums[0]           // index access
let len = nums.len()           // length

// Iteration
for n in nums {
  log(n)
}
```

---

## Objects

```ryo
let user = {
  name: "Ada",
  age: 30,
  admin: true
}

let name = user.name           // dot access
let field = user["name"]       // bracket access

// Nested
let data = {
  users: [
    { id: 1, name: "Ada" },
    { id: 2, name: "Linus" }
  ]
}

let first_name = data.users[0].name
```

---

## Functions

```ryo
// Named function
fn greet(name) {
  return $"Hello {name}"
}

// Implicit return (last expression)
fn add(a, b) {
  a + b
}

// No parameters
fn ping() {
  return "pong"
}

// Recursive
fn fib(n) {
  if n <= 1 { return n }
  fib(n - 1) + fib(n - 2)
}
```

---

## Lambdas (Arrow Functions)

Lambdas are **inline callbacks** using `=>` syntax. They are designed to be passed directly to pipeline builtins — not stored in variables.

### Syntax

Single parameter — no parentheses needed:

```ryo
x => x * 2
```

Multiple parameters — wrap in parentheses:

```ryo
(a, b) => a + b
(x, lo, hi) => if x < lo { lo } else if x > hi { hi } else { x }
```

### As Pipeline Arguments

The primary use for lambdas is as arguments to pipeline builtins:

```ryo
[1, 2, 3] |> map(x => x * 2)                       // [2, 4, 6]
[1, 2, 3, 4] |> filter(x => x > 2)                 // [3, 4]
[1, 2, 3] |> reduce((acc, x) => acc + x, 0)        // 6
naturals() |> filter(x => x % 2 == 0) |> take(5)   // [0, 2, 4, 6, 8]
```

### Closure Capture

Lambdas capture immutable bindings from their surrounding scope:

```ryo
let factor = 10
let scaled = [1, 2, 3] |> map(x => x * factor)     // [10, 20, 30]
```

> **Note:** Lambdas are callback-oriented. Use them as inline arguments to `map`, `filter`, `reduce`, `each`, and event pipeline handlers. Storing a lambda in a `let` binding and calling it later is not supported.

---

## Control Flow

### if / else if / else
```ryo
if x > 100 {
  "big"
} else if x > 50 {
  "medium"
} else {
  "small"
}
```

### while
```ryo
let i = 0
while i < 10 {
  log(i)
  i = i + 1
}
```

### loop (infinite)
```ryo
loop {
  let input = read()
  if input == "quit" { break }
  process(input)
}
```

`loop { }` runs forever until a `break` is hit. Equivalent to `while true { }`.

### for..in
```ryo
for user in users {
  log(user.name)
}

for i in range(0, 10) {
  log(i)
}
```

Use range iteration with `for..in`:

```ryo
for i in range(0, 10) {
  log(i)
}
```

### match
```ryo
match method {
  "GET"    => handle_get()
  "POST"   => handle_post()
  "DELETE" => handle_delete()
  _        => json({ error: "method not allowed" }, 405)
}
```

### break / continue
```ryo
while true {
  let input = read()
  if input == "quit" { break }
  if input == "" { continue }
  process(input)
}
```

---

## Error Handling

### Simple fallback
```ryo
let result = parse(input) catch => null
```

### With error access (one-liner)
```ryo
let result = parse(input) catch(e) => $"Parse failed: {e.message}"
```

### With error access (block)
```ryo
let result = parse(input) catch(e) {
  log($"Error: {e.message}")
  return json({ error: e.message, code: e.code }, 400)
}
```

### Null coalesce
```ryo
let name = req.query.name ?? "anonymous"
let port = config.port ?? 3000
```

---

## Streams & Generators

Streams are **lazy sequences** that produce values on demand using `emit`. Think of them like Python generators or Kotlin sequences.

### Defining a Stream

```ryo
fn counter(max) {
  return stream {
    let i = 0
    while i < max {
      emit i
      i += 1
    }
  }
}
```

A `stream { }` block captures its surrounding scope and produces values lazily. Values are only generated when the stream is consumed.

> **Important:** When returning a stream from a function, use explicit `return stream { ... }`.

### stream fn — Shorthand Syntax

`stream fn` is sugar for a function that returns a stream block. Instead of wrapping the body in `return stream { ... }`, the body IS the stream:

```ryo
// With stream fn sugar:
stream fn counter(max) {
  let i = 0
  while i < max {
    emit i
    i += 1
  }
}

// Equivalent to:
fn counter(max) {
  return stream {
    let i = 0
    while i < max {
      emit i
      i += 1
    }
  }
}
```

`stream fn` makes stream definitions cleaner — especially for infinite generators:

```ryo
stream fn naturals() {
  let i = 0
  loop {
    emit i
    i = i + 1
  }
}

stream fn fibonacci() {
  let a = 0
  let b = 1
  loop {
    emit a
    let temp = a + b
    a = b
    b = temp
  }
}
```

### emit

`emit` yields a single value from a stream (like `yield` in Python):

```ryo
stream fn fibonacci() {
  let a = 0
  let b = 1
  loop {
    emit a
    let temp = a + b
    a = b
    b = temp
  }
}
```

### emit from

`emit from` spreads all values from another iterable (array or stream) into the current stream:

```ryo
fn combined() {
  return stream {
    emit from [1, 2, 3]
    emit from [4, 5, 6]
  }
}
// Produces: [1, 2, 3, 4, 5, 6]
```

### Consuming Streams

#### for..in
```ryo
let nums = counter(5)
for n in nums {
  log(n)      // 0, 1, 2, 3, 4
}
```

#### take()
```ryo
// Get first N values from an infinite stream
let first_10 = fibonacci() |> take(10)
// [0, 1, 1, 2, 3, 5, 8, 13, 21, 34]
```

`take(n)` collects at most `n` values from a stream into an array. Works on both streams and arrays.

#### collect()
```ryo
// Materialize a lazy stream into an array
let result = counter(5) |> filter(x => x > 2) |> collect()
// [3, 4]
```

### Stream Examples

```ryo
// Infinite stream of even numbers
stream fn evens() {
  let n = 0
  loop {
    emit n
    n += 2
  }
}

// Stream with filtering
fn only_even(max) {
  return stream {
    for i in range(0, max) {
      if i % 2 == 0 {
        emit i
      }
    }
  }
}

// Retry delays (practical example)
stream fn retry_delays(max_retries) {
  let delay = 100
  let i = 0
  while i < max_retries {
    emit delay
    delay = delay * 2
    i += 1
  }
}
```

---

## Parallel Streams

`parallel` iterates a list **concurrently** and returns a `LazyStream` of all values emitted by workers. It is an expression, so it can be assigned and passed to `json()`.

### Syntax

```ryo
parallel(source, limit: N, keep_order: bool) { item =>
    // body — may call emit zero or more times
}
```

| Option       | Type | Default   | Meaning                                                      |
| ------------ | ---- | --------- | ------------------------------------------------------------ |
| `limit`      | int  | CPU cores | Max concurrent workers                                       |
| `keep_order` | bool | `true`    | `true` → output matches input order; `false` → fastest-first |

### Basic example

```ryo
let items = [1, 2, 3, 4, 5]

let results = parallel(items, limit: 3) { item =>
    emit { id: item, squared: item * item }
}
```

### Multiple emits per item

Each worker may call `emit` several times — useful for progress events:

```ryo
let results = parallel(items, limit: 3) { item =>
    emit { id: item, status: "processing" }
    let data = fetch_data(item)
    emit { id: item, data: data }
}
```

### Ordering modes

```ryo
// keep_order: true (default) — output follows input order
let ordered = parallel(items, limit: 4, keep_order: true) { item =>
    sleep(item.delay)
    emit { id: item.id }
}

// keep_order: false — fastest workers emit first
let fastest_first = parallel(items, limit: 4, keep_order: false) { item =>
    sleep(item.delay)
    emit { id: item.id }
}
```

### HTTP streaming with `json()`

When a route returns `json(parallel(...))`, the server sends the JSON array incrementally using **Transfer-Encoding: chunked** — clients can start consuming items before all workers finish:

```ryo
get "/jobs" {
    let jobs = db.query("SELECT id, delay FROM jobs")

    let results = parallel(jobs, limit: 8, keep_order: false) { job =>
        let result = process(job)
        emit { id: job.id, result: result }
    }

    return json(results)   // → chunked JSON array, one chunk per emit
}
```

### Error handling inside workers

Use `catch` to recover from errors for individual items without aborting the whole stream:

```ryo
let results = parallel(items, limit: 4) { item =>
    let data = fetch(item) catch (err) {
        emit { id: item, error: err.message }
        return  // stop this worker, stream continues
    }
    emit { id: item, data: data }
}
```

---

## Pipeline Builtins

Pipeline builtins work with the `|>` pipe operator, lambdas, and both arrays and streams. On streams, `map` and `filter` build **lazy pipelines** — no values are computed until a terminal operation (`take`, `collect`, `sum`, `count`, `reduce`) forces evaluation.

### map

Transform each element. Eager on arrays, lazy on streams:

```ryo
// Eager — returns a new array immediately
[1, 2, 3] |> map(x => x * 2)                 // [2, 4, 6]

// Lazy — nothing computed until take/collect
naturals() |> map(x => x * x) |> take(5)     // [0, 1, 4, 9, 16]
```

### filter

Keep elements matching a predicate. Always lazy (creates a lazy pipeline):

```ryo
[1, 2, 3, 4, 5] |> filter(x => x > 3) |> collect()   // [4, 5]

// Chain with infinite streams
naturals() |> filter(x => x % 1000 == 0) |> take(4)   // [0, 1000, 2000, 3000]
```

### collect

Materialize a lazy pipeline into an array:

```ryo
let evens = counter(10) |> filter(x => x % 2 == 0) |> collect()
// [0, 2, 4, 6, 8]
```

### reduce

Fold all elements into a single value with an accumulator:

```ryo
[1, 2, 3, 4, 5] |> reduce((acc, x) => acc + x, 0)    // 15

// Product
[2, 3, 4] |> reduce((acc, x) => acc * x, 1)           // 24
```

### sum

Add all numeric elements:

```ryo
[10, 20, 30] |> sum()                                 // 60

// With map
[1, 2, 3] |> map(x => x * 10) |> sum()                // 60
```

### count

Count the number of elements:

```ryo
[1, 2, 3, 4, 5] |> filter(x => x > 2) |> count()     // 3
```

### each

Run a side-effect for every element. Returns `null` — used for actions like logging:

```ryo
[1, 2, 3] |> each(x => print(x))                      // prints 1, 2, 3

// Often at the end of a pipeline
counter(10)
  |> filter(x => x % 2 == 0)
  |> map(x => x * 10)
  |> each(x => print($"value: {x}"))
```

### Chaining Pipelines

Operations can be chained freely:

```ryo
// Infinite stream → map → filter → take
let result = naturals()
  |> map(x => x * 2)
  |> filter(x => x > 100)
  |> take(4)
// [102, 104, 106, 108]

// Fibonacci → filter → take
let big_fibs = fibonacci() |> filter(x => x > 100) |> take(5)
// [144, 233, 377, 610, 987]
```

---

## Pipe Operator

The `|>` operator passes the left-hand value as the first argument to the right-hand function. Inspired by Elixir and F#.

### Basic Usage

```ryo
// Without pipe
let result = take(fibonacci(), 10)

// With pipe — reads left to right
let result = fibonacci() |> take(10)
```

### Chaining

```ryo
let data = get_users()
  |> filter_active()
  |> sort_by_name()
  |> take(10)
```

### How It Works

| Expression         | Desugars To  |
| ------------------ | ------------ |
| `a \|> f`          | `f(a)`       |
| `a \|> f(x)`       | `f(a, x)`    |
| `a \|> f(x) \|> g` | `g(f(a, x))` |

### With Streams

The pipe operator pairs naturally with streams, lambdas, and pipeline builtins:

```ryo
stream fn counter() {
  let i = 0
  loop {
    emit i
    i += 1
  }
}

// Get first 5 values
let first_five = counter() |> take(5)
// [0, 1, 2, 3, 4]

// Full lazy pipeline
let result = counter()
  |> map(x => x * x)
  |> filter(x => x > 10)
  |> take(3)
// [16, 25, 36]
```

---

## Array Methods

### push

Appends a value to an array (mutates in place, returns the array):

```ryo
let items = [1, 2, 3]
items.push(4)    // items is now [1, 2, 3, 4]
```

### Pipeline Operations on Arrays

Arrays support all pipeline builtins directly:

```ryo
let nums = [1, 2, 3, 4, 5]
let doubled = nums |> map(x => x * 2)                    // [2, 4, 6, 8, 10]
let big = nums |> filter(x => x > 3)  |> collect()       // [4, 5]
let total = nums |> reduce((acc, x) => acc + x, 0)       // 15
let s = nums |> sum()                                     // 15
let c = nums |> filter(x => x > 3) |> count()            // 2
nums |> each(x => print(x))                               // prints each element
```

---

## Structs

Structs are named data types with fixed fields:

```ryo
struct User {
  name: str
  email: str
  age: num
}
```

### Creating Instances

```ryo
let u = User { name: "Ada", email: "ada@example.com", age: 30 }
print(u.name)          // "Ada"
print(u.age)           // 30
```

### Methods

Define methods on structs with receiver-style `fn (self: Type)`:

```ryo
fn (self: User) greet() {
  return $"Hello, {self.name}"
}

fn (self: User) is_adult() {
  return self.age >= 18
}

let u = User { name: "Ada", email: "ada@example.com", age: 30 }
print(u.greet())       // "Hello, Ada"
print(u.is_adult())    // true
```

---

## Events

Events are domain-level notifications with typed fields and attached handlers. When an event is emitted, all matching handlers run automatically.

### Declaring an Event

```ryo
event Payment {
  id: str
  user_id: str
  amount: num
  currency: str
  method: str?          // optional field

  on (p) {
    print($"Payment received: {p.id}")
  }

  on (p) where p.amount >= 1000 {
    print($"Large payment alert: {p.amount} {p.currency}")
  }

  on (p)
    |> filter(x => x.amount > 0)
    |> map(x => { id: x.id, cents: x.amount * 100 })
    |> each(x => print($"Revenue: +{x.cents} cents"))
}
```

### Emitting Events

Use `emit EventName { fields }` to fire an event:

```ryo
emit Payment {
  id: "pay_001",
  user_id: "u_42",
  amount: 2000,
  currency: "EUR",
  method: "card"
}
```

### Handler Types

| Handler Type | Syntax                                 | Description                                         |
| ------------ | -------------------------------------- | --------------------------------------------------- |
| Block        | `on (p) { ... }`                       | Run arbitrary code with event data                  |
| Guarded      | `on (p) where expr { ... }`            | Only runs when guard is truthy                      |
| Pipeline     | `on (p) \|> filter(...) \|> each(...)` | Event data wrapped in list, piped through operators |

### Events in Server Routes

Inside a `server` block, emitted events run **concurrently in the background** via an EventBus. The HTTP response returns immediately — handlers execute asynchronously:

```ryo
server {
  post "/payments" (req) {
    emit Payment {
      id: req.body.id,
      user_id: req.body.user_id,
      amount: to_number(req.body.amount),
      currency: req.body.currency ?? "EUR"
    }
    return json({ ok: true }, 201)
  }
}
```

Outside of a server block, events run **synchronously inline**.

---

## Route Handler Locals

Inside `server` routes, Ryo injects several values automatically:

```ryo
server {
  state {
    db = open_store()
  }

  get "/users/{id}?tab" (req) {
    let section = tab ?? "overview"
    return json({
      id: id,
      tab: section,
      db_name: state.db.name,
      query_tab: req.query.tab,
      raw_body: req.body
    })
  }

  post "/users" {
    return json({ name: body.name ?? "anonymous" })
  }
}
```

- Path params like `{id}` become local variables.
- Declared query params like `?tab` become local variables and default to `null` when absent.
- `state.<name>` exposes server state explicitly.
- `body` is the parsed request body for all route handlers.
- `req.body` and `req.query` are available when the handler declares `(req)`.

---

## Type Declarations

```ryo
type User {
  name: string
  email: string
  age: number?          // optional (can be null)
  admin: bool
  tags: [string]        // array of strings
}
```

Type declarations are available now and can be attached to route bodies with `body: TypeName` for automatic validation. See [HTTP & Server](03-server.md).

```ryo
server {
  post "/users" body: User {
    return json(body)
  }
}
```

---

## Imports

```ryo
import { greet, farewell } from "./utils"
import { User } from "./types"
import { auth, cors } from "./middleware"
```

---

## Memoized Functions

`memo fn` declares a function whose return value is cached after the first call. Subsequent calls with the same arguments return the cached result without re-executing the body. Useful for expensive or idempotent initialisation work.

```ryo
memo fn get_db() {
  let db = open(":memory:")
  db.exec("CREATE TABLE IF NOT EXISTS users (id INTEGER PRIMARY KEY, name TEXT)", [])
  return db
}

// First call: runs the body and caches the result
let db = get_db()

// Later calls: returns the same db instance immediately
let same_db = get_db()
```

Inside a `server` block, `memo fn` is the standard way to initialise shared state:

```ryo
server {
  state {
    db = get_db()   // memo fn — initialised once at startup
  }
}
```

---

## Stores

`store` declares a **self-contained stateful unit** with named queries (read-only) and actions (mutations). Stores are instantiated with `StoreName()` and used through their query and action methods.

```ryo
store Counter {
  let count = 0

  // Read-only — does not mutate state
  query get() {
    return count
  }

  query is_positive() {
    return count > 0
  }

  // Mutation — updates state in-place
  action increment() {
    count = count + 1
  }

  action add(n: number) {
    count = count + n
  }

  action reset() {
    count = 0
  }
}

server {
  state {
    counter = Counter()    // instantiate
  }

  get "/count" {
    return json({ count: counter.get() })
  }

  get "/increment" {
    counter.increment()
    return json({ count: counter.get() })
  }
}
```

### Multiple Stores

Each store instance is independent:

```ryo
store TodoList {
  let items = []
  let next_id = 1

  query all() {
    return items
  }

  query count() {
    return items.len()
  }

  action add(title: string) {
    let item = { id: next_id, title: title, done: false }
    items.push(item)
    next_id = next_id + 1
  }
}
```

---

## Tests & Fixtures

Ryo has a built-in test and fixture system. `test` blocks declare named test cases; `fixture` blocks provide reusable test data.

### Basic Test

```ryo
test "adds two numbers" {
  let result = 1 + 1
  assert result == 2
}

test "string operations" {
  let s = "hello"
  assert s.len() == 5
  assert s.contains("ell")
  assert s.to_upper() == "HELLO"
}
```

### Fixtures

A `fixture` is a named function that returns test data. Tests can inject fixtures by name:

```ryo
fixture TestUser {
  let data = { name: "Alice", age: 30 }
  data
}

// Fixture composition — extend another fixture
fixture AdminUser (base: TestUser) {
  let ext = { name: base.name, age: base.age, role: "admin" }
  ext
}
```

### Test with Fixture Injection

```ryo
test "user name is present" (user: TestUser) {
  assert user.name == "Alice"
  assert user.age == 30
}

test "admin has role" (admin: AdminUser) {
  assert admin.role == "admin"
}
```

---

## Route `with { }` Blocks

Instead of stacking modifiers after the path, a route can declare its configuration in a single `with { }` block:

```ryo
post "/api/process" with {
  timeout: 5s
  max_body: 4kb
  csrf: off
  auth: bearer
  cors: {
    origins: ["https://app.acme.com"]
  }
  headers: {
    x_frame_options: "SAMEORIGIN"
  }
  middleware: [Auth]
} (req) {
  return json({ ok: true })
}
```

The classic modifier form (`post "/x" timeout 5s max_body 4kb { ... }`) is still supported. See [HTTP & Server](03-server.md#route-configuration-with).

---

## Config Declarations

`config` is a top-level block that declares a backing service. Each `config <kind> [<name>] { ... }` is resolved at startup (after expanding `env(...)` and `secret(...)` calls) and stored in a registry keyed by `(kind, name)`:

```ryo
config database {
  driver: "sqlite"
  path: env("DB_PATH", ":memory:")
}

config database reports {
  driver: "sqlite"
  path: "./reports.db"
}

config cache {
  driver: "memory"
  max_size: 1000
}

config queue {
  driver: "memory"
}

config storage {
  driver: "local"
  path: "./storage"
}

config mail {
  from: "noreply@example.com"
  transport: "memory"
}
```

Unnamed configs are accessed by kind (`database.query(...)`); named configs by `kind.name` (`database.reports.query(...)`). See [Config Services](15-config-services.md).

---

## Resources

`resource` declares a value that is constructed once at server startup and cleaned up on shutdown. Routes can read its `start` return value directly.

```ryo
resource demo_resource {
  start {
    print("resource started")
    return { status: "open" }
  }
  stop(conn) {
    print($"stopping: {conn.name}")
  }
}
```

See [Lifecycle & Resources](16-lifecycle-resources.md).

---

## Lifecycle Hooks

Inside `server { }`, `on <event> { }` blocks react to server lifecycle transitions:

```ryo
server {
  on start        { print("starting") }
  on listening(i) { print($"listening on {i.addr}") }
  on shutdown(c)  { print($"shutdown: {c.reason}") }
  on drained(c)   { print($"drained: {c.cleanly}") }
  on stop         { print("goodbye") }
  on reload       { print("reload requested") }
  on error(e)     { print($"error: {e.message}") }
}
```

---

## Shell Commands

`sh$"..."` runs a shell command with interpolation. It returns a record with `{ ok, code, stdout, stderr }`:

```ryo
let r = sh$"ls {dir}"
if r.ok { print(r.stdout) }

// With options
let build = sh$"cargo build"(cwd: "./backend", timeout_ms: 60000)
```

The `shell { }` block is also supported for multi-line scripts. See `ryo_test_files/shell_test.ryo`.

---

## Tracing

`trace "name" { body }` creates an explicit observability span around a block. Spans nest and automatically attach to any enclosing request:

```ryo
get "/slow" {
  trace "db.fetch" {
    let rows = database.query("SELECT ...", [])
  }
  return json(rows)
}
```

See [Telemetry](14-telemetry.md).

---

## Scheduling

The `schedule` block declares time-driven triggers outside any server route. Each trigger emits a domain event at a fixed interval or cron expression:

```ryo
schedule {
  // Every 5 seconds
  every 5s => emit Heartbeat { tick: 1 }

  // Every 30 seconds
  every 30s => emit Cleanup { target: "temp", force: false }

  // Every day
  every 24h => emit Cleanup { target: "cache", force: true }

  // Cron — every Monday at 08:00
  cron "0 8 * * 1" => emit Report { id: "weekly", type: "weekly" }
}
```

Supported duration units: `s` (seconds), `m` (minutes), `h` (hours). Scheduled events fire in the background and share the same EventBus as server-emitted events.

---

## Keywords

```
fn  memo  let  mut  return  if  else  while  loop  for  in  match  is  break  continue
type  struct  event  where  interface
import  from
server  get  post  put  delete  patch  head  options  ws  sse
middleware  provide  group  use  with  without  next  reject
static  headers  html  upgrade  cleanup  on  protocol
store  query  action  schedule  every  cron
test  fixture  assert  assert_approx
stream  emit  parallel  defer  throw
config  resource  client  telemetry  trace  sh  shell
true  false  null  catch
```

Pipeline builtins (`map`, `filter`, `collect`, `reduce`, `sum`, `count`, `take`, `each`, `sort`, `exists`, `last`) are functions, not keywords.
