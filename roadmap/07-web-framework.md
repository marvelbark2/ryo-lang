# Web Framework Layer

**Ryo — Routing, Middleware, SSR, Auth, Jobs, Caching, and the Full Web Stack**

---

## 1. Philosophy: The Framework Is The Language

In Ryo, the "web framework" is not a library you install — it is baked directly into the language semantics. `server { }` is a language construct, `html { }` is a value type, and `type` declarations drive request validation.

This means:
- No `import express from "express"` startup ceremony
- The framework never has a version mismatch with the runtime
- Routing semantics are part of the language specification
- Framework-level errors produce language-level diagnostics

The web layer evolves as part of the language, not as a separate project.

---

## 2. Routing (Current + Roadmap)

### 2.1 Current State (v0.1)

```ryo
server {
  get "/users" { ... }
  post "/users" body: CreateUser { ... }
  get "/users/{id}" { ... }
  put "/users/{id}" body: UpdateUser { ... }
  delete "/users/{id}" { ... }
}
```

- All HTTP methods: `get`, `post`, `put`, `patch`, `delete`, `head`, `options`
- Path params via `{name}` — auto-available as local variables
- Query params via `?name&other` in pattern — auto-available as local variables
- Body validation via `body: TypeName`

### 2.2 Route Groups (v0.3)

Group related routes under a shared prefix:

```ryo
server {
  group "/api/v1" {
    get "/users" { ... }
    post "/users" body: CreateUser { ... }
    get "/users/{id}" { ... }
  }

  group "/admin" {
    use admin_auth     // middleware only for this group
    get "/dashboard" { ... }
    get "/users" { ... }
  }
}
```

Groups are purely syntactic — they compile to prefixed routes. No runtime overhead.

### 2.3 Route Nesting (v0.4)

Sub-routers from separate files:

```ryo
import users from "./routes/users"
import posts from "./routes/posts"

server {
  mount "/users" from users
  mount "/posts" from posts
}
```

`routes/users.ryo`:
```ryo
export routes {
  get "/" { ... }         // becomes GET /users/
  get "/{id}" { ... }    // becomes GET /users/{id}
}
```

### 2.4 Route Priorities (v0.3)

Route matching order:
1. Exact match: `/users/me` before `/users/{id}`
2. Parameterized: `/users/{id}` before `/users/{id}/posts`
3. Wildcard: `/files/*path` as catch-all (lowest priority)
4. No ambiguity allowed — duplicate routes are compile-time errors

```ryo
server {
  get "/users/me" { ... }      // matches first — exact
  get "/users/{id}" { ... }    // matches second — parameterized
  get "/files/*path" { ... }   // matches last — wildcard
}
```

### 2.5 Response Types (v0.2+)

Complete response API:

```ryo
return json(data)               // JSON response, status 200
return json(data, 201)          // JSON with custom status
return text("pong")             // plain text
return html { <h1>Hello</h1> }  // HTML response
return redirect("/login")       // 302 redirect
return redirect("/dashboard", 301)  // permanent redirect
return file("./report.pdf")     // file download
return no_content()             // 204 No Content
return not_found()              // 404 response
return error("Forbidden", 403)  // error response
```

### 2.6 Wildcard and Catch-All Routes (v0.3)

```ryo
server {
  // Catch-all for SPA-style routing
  get "/*path" {
    return file("./public/index.html")
  }

  // Named wildcard param
  get "/docs/*section" {
    let content = load_doc(section)
    return html { ... }
  }
}
```

---

## 3. Middleware

### 3.1 Current State (v0.1)

Global middleware via `use`:

```ryo
server {
  use logger
  use authenticate

  get "/dashboard" { ... }
}
```

### 3.2 Middleware Model (v0.3+)

Middleware are functions that take a `req` and a `next` function:

```ryo
fn logger(req, next) {
  let start = clock()
  let res = next(req)
  let elapsed = clock() - start
  log.info("Request", { method: req.method, path: req.path, status: res.status, ms: elapsed })
  return res
}
```

Middleware can:
- Inspect and modify `req`
- Call `next(req)` to continue the chain
- Return early without calling `next` (short-circuit)
- Modify the response returned by `next`

### 3.3 Middleware Scoping

```ryo
server {
  use logger          // global — all routes

  group "/api" {
    use auth          // only /api/* routes
    use rate_limit(100, "1m")

    get "/users" { ... }
  }

  get "/health" { ... }  // no auth middleware
}
```

### 3.4 Built-in Middleware (v0.3–0.5)

Ryo ships with commonly needed middleware built-in:

```ryo
// CORS
use cors({ origin: "https://myapp.com", methods: ["GET", "POST"] })

// Rate limiting
use rate_limit(100, "1m")                    // 100 req per minute IP-based
use rate_limit(1000, "1h", key: req.user_id) // keyed rate limiting

// Request logging
use request_log({ format: "json" })

// Body size limit
use body_limit("10mb")

// Compression
use compress({ level: 6, min_size: "1kb" })

// Security headers
use security_headers

// Request timeout
use timeout("30s")
```

### 3.5 Custom Middleware Authoring

Documented pattern for third-party middleware packages:

```ryo
// ryo-auth middleware
fn jwt_auth(secret) {
  return fn(req, next) {
    let token = req.headers["Authorization"]?.slice(7)
    let payload = jwt.verify(token, secret) catch => null

    if !payload {
      return json({ error: "unauthorized" }, 401)
    }

    let authed_req = { ...req, user: payload }
    return next(authed_req)
  }
}
```

---

## 4. Request and Response APIs

### 4.1 Request Object (v0.2+, fully stabilized)

```ryo
req.method          // "GET", "POST", etc.
req.path            // "/users/123"
req.query           // { page: "1", limit: "20" }
req.params          // { id: "123" } from path params
req.headers         // { "content-type": "application/json", ... }
req.body            // parsed body (JSON or form)
req.files           // uploaded files (multipart)
req.cookies         // { session: "...", theme: "dark" }
req.ip              // "192.168.1.1"
req.user_agent      // "Mozilla/5.0..."
req.protocol        // "https"
req.host            // "example.com"
req.url             // full URL string
req.is_json         // bool — is Content-Type JSON?
req.is_form         // bool — is Content-Type form?
req.accepts(type)   // content negotiation
```

### 4.2 Response Helpers

```ryo
return json(data)
return json(data, status)
return text(str)
return text(str, status)
return html { ... }
return redirect(url)
return redirect(url, code)
return file(path)
return file(path, opts)
return no_content()
return not_found()
return not_found(message)
return error(message, code)
return stream(fn)        // streaming response
```

### 4.3 Setting Response Headers

```ryo
get "/download" {
  return file("report.pdf") with headers {
    "Content-Disposition": "attachment; filename=report.pdf"
    "Cache-Control": "no-store"
  }
}
```

Or via middleware before returning:

```ryo
fn add_cache_headers(req, next) {
  let res = next(req)
  return res with headers {
    "Cache-Control": "public, max-age=3600"
  }
}
```

---

## 5. Templating and Server-Side Rendering

### 5.1 Current State (v0.1)

```ryo
html {
  <div class="container">
    if users.len() == 0 {
      <p>No users found</p>
    } else {
      for user in users {
        <div class="user">
          <h2>${user.name}</h2>
          <p>${user.email}</p>
        </div>
      }
    }
  </div>
}
```

### 5.2 Components

Functions that return HTML are components:

```ryo
fn UserCard(user) {
  return html {
    <div class="card">
      <h2>${user.name}</h2>
      <p class="email">${user.email}</p>
    </div>
  }
}

fn render_page(users) {
  return html {
    <html>
      <body>
        for user in users {
          <@UserCard user=${user} />
        }
      </body>
    </html>
  }
}
```

### 5.3 Layouts and Slots (v0.3)

```ryo
fn Layout(title, children) {
  return html {
    <!DOCTYPE html>
    <html lang="en">
      <head>
        <title>${title}</title>
        <link rel="stylesheet" href="/styles.css">
      </head>
      <body>
        <nav>
          <a href="/">Home</a>
          <a href="/about">About</a>
        </nav>
        <main>
          ${raw(children)}
        </main>
      </body>
    </html>
  }
}

fn HomePage(data) {
  let content = html {
    <h1>Welcome</h1>
    <p>There are ${data.count} items.</p>
  }
  return Layout("Home", content)
}
```

### 5.4 Deferred / Streaming Components (v0.1, stabilized in v0.3)

```ryo
fn SlowWidget() {
  let data = fetch_slowly()
  return html { <div>${data}</div> }
}

fn Page() {
  return html {
    <div>
      <h1>Dashboard</h1>
      <@SlowWidget />    // streamed as a separate HTTP chunk
    </div>
  }
}
```

The server sends the page immediately with a placeholder, then streams the deferred component as it resolves. The client receives a progressive stream.

### 5.5 Partial Updates / HTMX Integration (v0.4)

Ryo pairs naturally with HTMX for dynamic partial updates:

```ryo
get "/tasks?status" {
  let tasks = db.query("SELECT * FROM tasks WHERE status = ?", [status ?? "all"])
  return html {
    <div id="task-list">
      for task in tasks {
        <div class="task" hx-delete=$"/tasks/{task.id}">
          ${task.title}
        </div>
      }
    </div>
  }
}
```

No special Ryo feature needed — HTMX requests are regular HTTP requests.

### 5.6 SSE (Server-Sent Events) (v0.7)

```ryo
server {
  sse "/updates" {
    let cursor = 0
    loop {
      let events = db.query("SELECT * FROM events WHERE id > ?", [cursor])
      for e in events {
        emit { data: e, event: "update" }
        cursor = e.id
      }
      sleep(1000)
    }
  }
}
```

---

## 6. Database Access Patterns

### 6.1 Raw SQL (Current)

```ryo
let users = db.query("SELECT * FROM users WHERE active = ?", [true])
let user = db.query_one("SELECT * FROM users WHERE id = ?", [id])
db.exec("UPDATE users SET name = ? WHERE id = ?", [name, id])
```

### 6.2 Transactions (v0.3)

```ryo
let result = db.transaction(fn() {
  db.exec("INSERT INTO orders ...", [data])
  db.exec("UPDATE inventory ...", [item_id])
  return db.query_one("SELECT * FROM orders WHERE id = ?", [last_id])
})
```

### 6.3 Query Builder (v0.5, via package)

A query builder will be available as `ryo-query` package (not stdlib):

```ryo
import q from "ryo-query"

let users = await q.from("users")
  .where("active", true)
  .where("age", ">", 18)
  .order_by("name")
  .limit(20)
  .fetch(db)
```

### 6.4 Migrations (v0.6)

```ryo
// migrations/001_create_users.ryo
migration "create_users" {
  up {
    db.exec("""
      CREATE TABLE users (
        id INTEGER PRIMARY KEY AUTOINCREMENT,
        name TEXT NOT NULL,
        email TEXT UNIQUE NOT NULL,
        created_at DATETIME DEFAULT CURRENT_TIMESTAMP
      )
    """, [])
  }

  down {
    db.exec("DROP TABLE users", [])
  }
}
```

```bash
ryo migrate up     # Apply pending migrations
ryo migrate down   # Roll back last migration
ryo migrate status # Show migration state
```

---

## 7. Authentication and Sessions

### 7.1 Session Middleware (v0.4)

```ryo
import sessions from "std/sessions"

server {
  use sessions({ secret: env.require("SESSION_SECRET"), ttl: "7d" })

  post "/login" {
    let user = auth.verify(body.email, body.password)
    if !user { return json({ error: "invalid credentials" }, 401) }

    session.set("user_id", user.id)
    return redirect("/dashboard")
  }

  get "/dashboard" {
    let user_id = session.get("user_id")
    if !user_id { return redirect("/login") }
    // ...
  }
}
```

### 7.2 JWT (v0.4)

```ryo
import { sign, verify } from "std/jwt"

let token = sign({ user_id: user.id, role: user.role }, env.require("JWT_SECRET"), { expires: "24h" })

let payload = verify(token, secret) catch => null
if !payload { return json({ error: "unauthorized" }, 401) }
```

### 7.3 Auth Middleware Pattern (v0.4)

```ryo
fn require_auth(req, next) {
  let token = req.headers["Authorization"]?.slice(7)
  let payload = jwt.verify(token, JWT_SECRET) catch => null
  if !payload {
    return json({ error: "unauthorized" }, 401)
  }
  return next({ ...req, user: payload })
}

server {
  group "/api" {
    use require_auth
    get "/me" {
      return json(req.user)
    }
  }
}
```

---

## 8. Background Jobs

### 8.1 `spawn` (v0.5)

Fire-and-forget background work:

```ryo
post "/users" body: CreateUser {
  let user = db.insert("users", body)

  spawn {
    email.send(user.email, "welcome_email")
    analytics.track("user_created", { user_id: user.id })
  }

  return json(user, 201)
}
```

### 8.2 `schedule` Jobs (v0.7)

```ryo
server {
  schedule "0 9 * * *" {   // cron: daily at 9am
    let report = generate_daily_report(state.db)
    email.send(ADMIN_EMAIL, report)
  }

  schedule "*/5 * * * *" {  // every 5 minutes
    let stale = db.query("SELECT id FROM sessions WHERE expires_at < ?", [now()])
    each(stale, fn(s) { db.exec("DELETE FROM sessions WHERE id = ?", [s.id]) })
  }
}
```

### 8.3 Persistent Job Queue (v0.7, via package)

For guaranteed delivery and retries, use `ryo-queue`:

```ryo
import queue from "ryo-queue"

// Enqueue
await queue.enqueue("send_email", { to: user.email, template: "welcome" })

// Worker
server {
  worker "send_email" {
    let result = email.send(job.to, job.template) catch |e| {
      log.error("Email failed", { error: e.message })
      return job.retry(e.message)   // will retry after backoff
    }
    return job.done()
  }
}
```

---

## 9. Caching

### 9.1 In-Memory Cache (v0.5)

```ryo
import { create } from "std/cache"

server {
  state {
    db = get_db()
    cache = create({ max: 500, ttl: "10m" })
  }

  get "/products" {
    let products = state.cache.wrap("products:all", fn() {
      return state.db.query("SELECT * FROM products WHERE active = 1", [])
    })
    return json(products)
  }
}
```

### 9.2 HTTP Cache Headers (v0.3)

```ryo
get "/static-data" {
  return json(data) with headers {
    "Cache-Control": "public, max-age=3600, stale-while-revalidate=60"
    "ETag": hash("sha256", stringify(data))
  }
}
```

### 9.3 Redis Cache (v0.7, via package)

```ryo
import redis from "ryo-redis"

server {
  state {
    cache = redis.connect(env.get("REDIS_URL") ?? "redis://localhost:6379")
  }

  get "/users/{id}" {
    let cached = await state.cache.get($"user:{id}")
    if cached { return json(json.parse(cached)) }

    let user = await state.db.query_one("SELECT * FROM users WHERE id = ?", [id])
    await state.cache.set($"user:{id}", json.stringify(user), { ttl: "5m" })
    return json(user)
  }
}
```

---

## 10. Web Framework Evolution Timeline

| Version | Feature                                                                                                                                          |
| ------- | ------------------------------------------------------------------------------------------------------------------------------------------------ |
| 0.1     | Server block, all HTTP methods, path/query params, body parsing, middleware, static files, SSR HTML, deferred components, state, type validation |
| 0.2     | `json(data, status)`, `redirect()`, `req.headers`, response headers, `not_found()`, `no_content()`                                               |
| 0.3     | Route groups, route priorities, wildcard routes, layouts/slots, transactions, `before`/`after` hooks                                             |
| 0.4     | Route nesting (`mount`), session middleware, JWT, async DB, file uploads, response streaming                                                     |
| 0.5     | `spawn`, rate limiting built-in, `use compress`, connection pooling, CORS built-in                                                               |
| 0.6     | DB migrations (`ryo migrate`), `ryo openapi`                                                                                                     |
| 0.7     | SSE routes, `schedule` jobs, Redis (package), persistent queues (package)                                                                        |
| 0.8     | Full stability pass; all core web APIs frozen                                                                                                    |
| 1.0     | Stable web framework semantics locked                                                                                                            |
