# Language Overview

Ryo is a **web-first language**. Every design decision optimizes for one workflow: building HTTP servers that return JSON and render HTML.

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
  get "/hello?name" {
    return text(greet(name))
  }
}
```

The `server` block is the entry point. When you run a `.ryo` file, Ryo starts an HTTP server and registers all the routes declared inside.

---

## Values & Types

Ryo is dynamically typed with optional type annotations for validation.

| Type | Examples |
|---|---|
| `number` | `42`, `3.14`, `-1` |
| `string` | `"hello"`, `"age: ${n}"` |
| `bool` | `true`, `false` |
| `null` | `null` |
| `array` | `[1, 2, 3]` |
| `object` | `{ name: "Ada", age: 30 }` |
| `html` | `html { <h1>Hi</h1> }` |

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
```

---

## Error Handling

```ryo
// Simple fallback
let val = risky() catch => 0

// With error access
let val = risky() catch |e| => e.message

// Block handler
let val = risky() catch |e| {
  log(e.message)
  return json({ error: e.message }, 500)
}

// Null coalesce
let name = input ?? "default"
```

---

## Next Steps

- [Syntax Reference →](02-syntax.md)
- [HTTP & Server →](03-server.md)
- [HTML & SSR →](04-html.md)
