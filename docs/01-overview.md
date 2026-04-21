# Language Overview

Ryo is a **web-first language**. Every design decision optimizes for one workflow: building HTTP servers that return JSON and render HTML.

---

## Accuracy Notice

Ryo changes quickly. If this document differs from runtime behavior, use this precedence:

1. `tests/` (Rust test suite)
2. `ryo_test_files/` (end-to-end `.ryo` scenarios)
3. `docs/` (reference prose)

For day-to-day usage, treat docs as guidance and tests/examples as the executable spec.

---

## Philosophy

1. **Business logic, not language mechanics** — You think about users and data, not async/await, lifetimes, or build tools.
2. **Progressive disclosure** — Simple things are simple. Complex things are possible. You learn features only when you need them.
3. **Convention over configuration** — Ryo makes sensible defaults so you don't have to configure anything.
4. **Server-side by nature** — No client-side runtime. HTML is rendered on the server and sent to the browser.

---

## Program Structure

Every Ryo program follows this structure:

```ryo
// 1. Imports (optional)
import { auth } from "./middleware"

// 2. Types (optional)
type User {
  name: string
  email: string
}

// 3. Functions
fn greet(name) {
  return "Hello ${name}"
}

// 4. Server block
server {
  state {
    greeting = "Hello"
  }

  get "/hello?name" {
    let who = name ?? "world"
    return text(state.greeting + " " + greet(who))
  }
}
```

The `server` block is the entry point. When you run a `.ryo` file, Ryo starts an HTTP server and registers all the routes declared inside.

Route handlers can access path params and declared query params as locals. Request bodies are also exposed automatically through the injected `body` value, and through `req.body` when the handler takes `(req)`.

---

## Values & Types

Ryo is dynamically typed with optional type annotations for validation.

| Type     | Examples                        |
| -------- | ------------------------------- |
| `number` | `42`, `3.14`, `-1`              |
| `string` | `"hello"`, `"age: ${n}"`        |
| `bool`   | `true`, `false`                 |
| `null`   | `null`                          |
| `array`  | `[1, 2, 3]`                     |
| `object` | `{ name: "Ada", age: 30 }`      |
| `html`   | `html { <h1>Hi</h1> }`          |
| `stream` | `stream { emit 1; emit 2 }`     |
| `lambda` | `x => x * 2`, `(a, b) => a + b` |

---

## Variables

```ryo
let name = "Ada"          // declaration
name = "Linus"            // reassignment — no special keyword needed
```

No `mut`, no `var`, no `const`. Just `let` to declare, bare assignment to update.

---

## Functions

```ryo
fn add(a, b) {
  return a + b
}

// Implicit return — last expression is the return value
fn double(x) {
  x * 2
}
```

---

## Control Flow

```ryo
// if / else if / else
if age >= 18 {
  "adult"
} else if age >= 13 {
  "teen"
} else {
  "child"
}

// while
while x > 0 {
  x = x - 1
}

// for..in
for user in users {
  log(user.name)
}

// match
match status {
  "active"  => "Welcome back"
  "banned"  => "Access denied"
  _         => "Unknown status"
}

// loop (infinite — break to exit)
loop {
  let input = read()
  if input == "quit" { break }
}
```

---

## Streams & Pipes

```ryo
// Lazy generator with emit
fn fibonacci() {
  return stream {
    let a = 0
    let b = 1
    loop {
      emit a
      let temp = a + b
      a = b
      b = temp
    }
  }
}

// stream fn sugar — shorthand for fn + return stream { }
stream fn naturals() {
  let i = 0
  loop {
    emit i
    i = i + 1
  }
}

// Pipe operator |> — left-to-right composition
let first_10 = fibonacci() |> take(10)
```

---

## Lambdas (Arrow Functions)

Lambdas (`x => expr`) are inline callbacks for pipeline builtins such as `map`, `filter`, `reduce`, and `each`. They cannot be assigned to `let` bindings.

```ryo
// Inline in pipeline expressions
let squares = [1, 2, 3] |> map(x => x * x)         // [1, 4, 9]
let evens = [1, 2, 3, 4] |> filter(x => x % 2 == 0)  // [2, 4]
let total = [1, 2, 3, 4] |> reduce(0, (acc, x) => acc + x)  // 10
```

---

## Pipeline Builtins

```ryo
// map — transform each element
[1, 2, 3] |> map(x => x * 2)                    // [2, 4, 6]

// filter — keep elements matching a predicate
[1, 2, 3, 4, 5] |> filter(x => x > 3)           // [4, 5]

// reduce — fold into a single value
[1, 2, 3] |> reduce((acc, x) => acc + x, 0)     // 6

// sum — add all elements
[10, 20, 30] |> sum()                            // 60

// count — count elements
[1, 2, 3, 4, 5] |> filter(x => x > 2) |> count()  // 3

// collect — materialize a lazy stream into an array
naturals() |> filter(x => x % 2 == 0) |> take(5)   // [0, 2, 4, 6, 8]
```

---

## Error Handling

```ryo
// Simple fallback
let val = risky() catch => 0

// With error access
let val = risky() catch(e) => e.message

// Block handler
let val = risky() catch(e) {
  log(e.message)
  return json({ error: e.message }, 500)
}

// Null coalesce
let name = input ?? "default"
```

---

## Services & Configuration

Backing services — databases, caches, queues, mail, file storage — are declared as top-level `config` blocks and then accessed by name:

```ryo
config database {
  driver: "sqlite"
  path: env("DB_PATH", ":memory:")
}

config cache {
  driver: "memory"
  max_size: 1000
}

config mail {
  from: "noreply@example.com"
  transport: "memory"
}

server {
  get "/stats" {
    let rows = database.query("SELECT count(*) as n FROM users", [])
    return json({ total: rows[0].n })
  }

  post "/signup" body: User {
    database.execute("INSERT INTO users(email) VALUES(?)", [body.email])
    mail.send({ to: body.email, subject: "Welcome", text: "..." })
    return json({ ok: true })
  }
}
```

Named configs (`config database reports { ... }`) expose `database.reports.query(...)`. See [Config Services](15-config-services.md).

---

## Lifecycle & Resources

A `server` can declare lifecycle hooks and long-lived resources that boot on startup and drain on shutdown:

```ryo
resource db_pool {
  start {
    let pool = open_pool(env("DB_URL"))
    return pool
  }
  stop(pool) {
    pool.close()
  }
}

server {
  on start       { print("starting") }
  on listening(i){ print($"listening on {i.addr}") }
  on shutdown(c) { print($"shutting down: {c.reason}") }
  on drained(c)  { print($"drained: {c.cleanly}") }
  on stop        { print("goodbye") }
}
```

See [Lifecycle & Resources](16-lifecycle-resources.md).

---

## Next Steps

- [Syntax Reference →](02-syntax.md)
- [HTTP & Server →](03-server.md)
- [HTML & SSR →](04-html.md)
- [Config Services →](15-config-services.md)
- [Concurrency →](18-concurrency.md)
