# HTTP & Server

Everything about routes, requests, responses, and middleware.

---

## Server Block

The `server` block is the entry point of every Ryo web app:

```ryo
server {
  get "/ping" {
    return text("pong")
  }
}
```

Running this file starts an HTTP server (default port `:3000`).

### Server State

Use a `state` block for values shared across requests:

```ryo
server {
  state {
    db = get_db()
  }

  get "/stats" {
    return json({ total: state.db.count() })
  }
}
```

Use `state.<name>` as the canonical form inside route handlers.

---

## Routes

### All HTTP Methods

```ryo
server {
  get    "/users"     { }     // list
  post   "/users"     { }     // create
  get    "/users/{id}" { }     // read
  put    "/users/{id}" { }     // replace
  patch  "/users/{id}" { }     // update
  delete "/users/{id}" { }     // delete
}
```

### Path Parameters

Declared with `{name}` in the route — automatically available as local variables:

```ryo
get "/users/{id}" {
  // id is available here — extracted from the URL
  let user = db.find("users", id)
  return json(user)
}

get "/posts/{post_id}/comments/{comment_id}" {
  // post_id and comment_id are both available
  let comment = db.find("comments", comment_id)
  return json(comment)
}
```

### Query Parameters

Declared with `?name` in the route. Declared query params are injected as locals, and the full parsed query map is also available through `req.query` when the handler takes `(req)`:

```ryo
get "/search?q" {
  // q is available here — from ?q=...
  let results = db.search("posts", q)
  return json(results)
}

// Multiple query params
get "/users?page&limit&sort" {
  // page, limit, sort are all available
  // missing params default to null
  let p = page ?? "1"
  let l = limit ?? "20"
  return json(db.paginate("users", p, l, sort))
}

get "/users?page&limit" (req) {
  return json({
    page_local: page ?? "1",
    page_via_req: req.query.page ?? "1"
  })
}
```

### Raw Request Access

When you need full access to the request object, add `(req)`:

```ryo
post "/advanced?debug" (req) {
  let method = req.method
  let path = req.path
  let debug = req.query.debug ?? "false"
  return json({ method: method, path: path, debug: debug, body: req.body })
}
```

#### `req` object shape

| Field        | Type   | Description                                 |
| ------------ | ------ | ------------------------------------------- |
| `req.method` | string | `"GET"`, `"POST"`, etc.                     |
| `req.path`   | string | `/users/123`                                |
| `req.query`  | object | Parsed query map, e.g. `{ page: "1" }`      |
| `req.body`   | any    | Parsed request body based on `Content-Type` |

---

## Request Body Parsing

Route handlers automatically receive the parsed request body through the injected `body` value. If the handler takes `(req)`, the same value is also available at `req.body`.

```ryo
post "/tasks" {
  let title = body.title ?? ""
  return json({ title: title })
}

post "/tasks" (req) {
  return json({ direct: body.title, via_req: req.body.title })
}
```

Parsing depends on the request `Content-Type`:

| Content-Type                        | Result                                                                 |
| ----------------------------------- | ---------------------------------------------------------------------- |
| `application/json`                  | JSON is parsed into objects, arrays, strings, numbers, bools, and null |
| `application/x-www-form-urlencoded` | Form fields are decoded into an object map                             |
| any other UTF-8 body                | The raw text body is exposed as a string                               |
| empty body                          | `null`                                                                 |

For browser forms, this means `method="POST"` forms can use `body.field_name` directly.

## Responses

### json(data, status?)

Returns JSON with `Content-Type: application/json`:

```ryo
return json({ name: "Ada" })              // 200
return json({ name: "Ada" }, 201)          // 201 Created
return json({ error: "not found" }, 404)   // 404
```

### text(string, status?)

Returns plain text with `Content-Type: text/plain`:

```ryo
return text("pong")                        // 200
return text("not found", 404)              // 404
```

### html { ... }

Returns rendered HTML with `Content-Type: text/html`. See [HTML & SSR](04-html.md):

```ryo
return html {
  <h1>Hello world</h1>
}
```

### redirect(url, status?)

Redirects the client:

```ryo
return redirect("/login")                 // 302
return redirect("/new-url", 301)          // 301 permanent
```

### file(path)

Serves a file with the correct MIME type:

```ryo
return file("report.csv")
return file("images/logo.png")
```

---

## Typed Body Validation

Routes can attach a declared type to the incoming request body with `body: TypeName`. Validation happens before the handler runs. On success, `body` and `req.body` contain the validated value.

```ryo
type CreateUser {
  name: string
  email: string
  age: number?
}

server {
  post "/users" body: CreateUser {
    let saved = db.insert("users", body)
    return json(saved, 201)
  }
}
```

Validation supports:

- required and optional fields
- nested declared types
- array fields like `[string]` and `[number]`
- coercion of string inputs to `int`, `number`, and `bool`, which is especially useful for form bodies

When validation fails, Ryo returns a JSON `400` response automatically:

```json
{
  "error": "validation_failed",
  "details": [
    { "field": "email", "message": "required field missing", "expected": "string" }
  ]
}
```

---

## Headers & Cookies

Response headers and cookies are set with dedicated blocks before `return`:

```ryo
get "/data" {
  headers {
    "Cache-Control": "max-age=3600"
    "X-Custom": "hello"
  }
  cookies {
    session: token (http_only: true, secure: true, max_age: 3600, path: "/")
  }
  return json({ data: 123 })
}
```

Request headers and cookies are available via `req.headers.<name>` and `req.cookies.<name>` (lowercased keys).

---

## Route Configuration with `with { }`

A single `with { }` block after the route path replaces a long chain of modifiers. It accepts any of the per-route options (plus `middleware` and `cors` which cannot be set with the modifier form):

```ryo
post "/api/process" with {
  timeout: 5s
  max_body: 4kb
  csrf: off
  auth: bearer
  cors: {
    origins: ["https://app.acme.com"]
    methods: ["POST", "OPTIONS"]
    headers: ["Content-Type", "X-CSRF-Token"]
  }
  headers: {
    x_frame_options: "SAMEORIGIN"
  }
  middleware: [Auth, RateLimit(100)]
} (req) {
  return json({ ok: true })
}
```

| Option       | Type           | Notes                                                       |
| ------------ | -------------- | ----------------------------------------------------------- |
| `timeout`    | duration       | Per-request timeout (overrides server-wide 30 s default).    |
| `max_body`   | byte size      | Max request body (overrides server-wide 1 MiB default).      |
| `csrf`       | `on` / `off`   | Bypass the global CSRF middleware for this route.            |
| `auth`       | `bearer` / ... | Shorthand auth mode.                                         |
| `cors`       | object         | `origins`, `methods`, `headers`, `credentials`, `max_age`.   |
| `headers`    | object         | Static response headers.                                     |
| `middleware` | list           | Additional middleware for this route only.                   |
| `rate_limit` | `(max, window)`| Override the default rate limiter for this route.            |

### Classic modifier form

The older modifier syntax still works and is fine for one or two flags:

```ryo
get "/health" timeout 5s max_body 4kb {
  return json({ status: "ok" })
}
```

Duration units: `ms`, `s`, `m`, `h`, `d`. Byte units: `b`, `kb`, `mb`, `gb`.

---

## Parallel Streaming

Use `parallel()` inside a route to process a list of items concurrently and stream results back to the client as a chunked JSON array. Workers run on separate threads; the response begins flowing before all workers are done.

```ryo
get "/process" {
    let items = db.query("SELECT * FROM jobs WHERE status = 'pending'")

    let results = parallel(items, limit: 8, keep_order: false) { item =>
        // Each worker may emit multiple times
        emit { id: item.id, status: "started" }
        let out = run_job(item)
        emit { id: item.id, result: out }
    }

    return json(results)  // Transfer-Encoding: chunked JSON array
}
```

### Options

| Option       | Default   | Description                                                    |
| ------------ | --------- | -------------------------------------------------------------- |
| `limit`      | CPU cores | Maximum concurrent workers                                     |
| `keep_order` | `true`    | `true` → items arrive in source order; `false` → fastest-first |

### Ordering

```ryo
// Ordered — results match input order regardless of worker timing
let out = parallel(items, limit: 4, keep_order: true) { item =>
    sleep(item.delay)
    emit item
}

// Unordered — fastest workers arrive first, lower latency-to-first-byte
let out = parallel(items, limit: 4, keep_order: false) { item =>
    sleep(item.delay)
    emit item
}
```

### Per-item error handling

```ryo
let out = parallel(items, limit: 4) { item =>
    let data = fetch(item.url) catch (err) {
        emit { id: item.id, error: err.message }
        return  // skip this item, stream continues
    }
    emit { id: item.id, data: data }
}
return json(out)
```

> **HTTP contract:** `json(LazyStream)` automatically sets `Transfer-Encoding: chunked`, writes `[` before the first item, `,` between items, and `]` after the last item. The TCP connection is flushed after each chunk.

---

## Events & EventBus

Events let you decouple business logic from request handling. When you `emit` an event inside a server route, the response returns immediately — handlers run **concurrently in the background** via a built-in EventBus.

### How It Works

1. The server starts a single **EventBus** at boot time.
2. When a route emits an event, the event data is serialized and sent to the bus.
3. The bus spawns a **concurrent task per event** — each handler runs on its own thread with a fresh executor.
4. The HTTP response is returned without waiting for handlers.

### Example: Payment Processing

```ryo
event Payment {
  id: str
  user_id: str
  amount: num
  currency: str

  on (p) {
    print($"receipt: payment={p.id} {p.amount} {p.currency}")
  }

  on (p) where p.amount >= 1000 {
    print($"fraud check: big payment {p.amount} {p.currency}")
  }

  on (p)
    |> filter(x => x.amount > 0)
    |> map(x => { id: x.id, cents: x.amount * 100 })
    |> each(x => print($"revenue +{x.cents} cents"))
}

server {
  post "/payments" (req) {
    emit Payment {
      id: req.body.id ?? "unknown",
      user_id: req.body.user_id ?? "unknown",
      amount: to_number(req.body.amount ?? "0") catch => 0,
      currency: req.body.currency ?? "EUR"
    }

    // Response returns immediately — handlers fire in background
    return json({ ok: true }, 201)
  }
}
```

### Sync vs Async

| Context              | Behavior                                                       |
| -------------------- | -------------------------------------------------------------- |
| Inside `server { }`  | Async — events queued and dispatched concurrently via EventBus |
| Outside `server { }` | Sync — handlers run inline, blocking until complete            |

---

## Middleware

Apply shared logic to all routes:

```ryo
server {
  // Global middleware
  use cors()
  use logger()

  // Global headers
  headers {
    X-Powered-By: "Ryo"
  }

  get "/public" {
    return text("anyone can see this")
  }

  get "/admin" {
    return text("protected")
  }
}
```

---

## Middleware v2 — Named Declarations

Middleware v2 replaces anonymous closure-based middleware with named, reusable declarations. Each named middleware always has `req` (the current request) and `next` (a callable that continues to the next handler) in scope. You can declare them explicitly as params for documentation clarity.

### Named Middleware

```ryo
// Logger — records method + path and measures response time
middleware Logger {
  print($"-> {req.method} {req.path}")
  let start = clock()
  next()
  let duration = clock() - start
  print($"<- {req.method} {req.path} ({duration}ms)")
}

// Auth guard — short-circuits with 401 when no token is present
middleware AuthGate(req) {
  if req.headers.authorization == null {
    return json({ error: "unauthorized" }, 401)
  }
  next()
}
```

### Parameterized Middleware

Middleware can declare parameters that are bound at the `use` call site. List `req` first when your middleware uses it:

```ryo
middleware RateLimit(req, max_requests) {
  print($"rate limit: {max_requests} req/window")
  next()
}
```

### Applying Middleware

```ryo
server {
  use Logger           // global — runs for every route
  use RateLimit(100)   // parameterized — 100 req/window

  get "/health" {
    return json({ status: "ok" })
  }
}
```

### Route-Level Overrides

Individual routes can add or remove middleware relative to the enclosing scope:

```ryo
// Add middleware to a single route
get "/metrics" with [AuthGate] {
  return json({ requests: 9000 })
}

// Remove a global middleware from a single route
get "/admin/config" without [RateLimit] {
  return json({ debug: false })
}
```

---

## Providers — Dependency Injection

`provide` declares a **context extractor** that runs on specific routes. Routes that declare `(ctx: ProviderName)` receive the value returned by the provider. Providers can call `reject(status, message)` to abort the request early.

```ryo
provide AuthContext(req) {
  let token = req.headers.authorization
  if token == null {
    reject(401, "missing auth token")
  }
  return { user_id: 1, role: "admin" }
}

server {
  // AuthContext.user_id and .role are available in ctx
  get "/profile" (ctx: AuthContext) {
    return json({ user_id: ctx.user_id, role: ctx.role })
  }
}
```

---

## Route Groups

`group` creates a scoped routing block where you can apply middleware and declare nested sub-groups. Middleware declared with `use` inside a group applies only to routes in that group and any nested groups.

```ryo
server {
  use Logger   // applied globally

  group "/api" {
    use AuthGate   // applied only inside /api/**

    get "/users" {
      return json([{ id: 1, name: "Alice" }])
    }

    get "/profile" (ctx: AuthContext) {
      return json({ user_id: ctx.user_id, role: ctx.role })
    }

    // Nested group — inherits AuthGate + adds its own scoping
    group "/admin" {
      get "/stats" {
        return json({ total_users: 42 })
      }

      // Route-level override: no RateLimit for this endpoint
      get "/config" without [RateLimit] {
        return json({ debug: false })
      }
    }
  }
}
```

---

## WebSocket Routes

Use `ws` to declare a WebSocket upgrade route. The route body contains a set of **event handlers** — `upgrade`, `on open`, `on text`, `on json`, `on close`, and `cleanup`. Inside handlers, `socket` provides methods to send and broadcast messages.

### Basic Echo Server

```ryo
ws "/ws" (ctx) {
  on open {
    socket.send("connected")
  }

  on text(msg) {
    socket.send($"echo: {msg}")
  }

  on close(info) {
    print($"client disconnected: {info.code}")
  }
}
```

### Room-Based Chat

```ryo
ws "/chat/{room}" (ctx) {
  upgrade {
    print($"new connection to room {room}")
  }

  on open {
    socket.join(room)
    socket.send_json({ type: "joined", room: room })
  }

  on json(data) {
    socket.broadcast(room, data.message)
  }

  on close(info) {
    socket.leave(room)
  }

  cleanup {
    print("connection cleaned up")
  }
}
```

### Receiving Domain Events over WebSocket

A `ws` handler can subscribe to domain events by declaring `on EventName(event) { }`:

```ryo
event PaymentEvent {
  amount: number
  currency: string
}

ws "/live" (ctx) {
  on open {
    socket.send("listening for payments")
  }

  on PaymentEvent(event) {
    let msg = $"Payment received: {event.amount} {event.currency}"
    socket.broadcast("live", msg)
  }
}
```

### `socket` Methods

| Method                        | Description                                      |
| ----------------------------- | ------------------------------------------------ |
| `socket.send(msg)`            | Send a text message to this connection.          |
| `socket.send_json(value)`     | Send a JSON-serialized value to this connection. |
| `socket.broadcast(room, msg)` | Send a text message to all sockets in `room`.    |
| `socket.join(room)`           | Add this socket to a named room.                 |
| `socket.leave(room)`          | Remove this socket from a named room.            |

### WebSocket Event Handlers

| Block                 | When it runs                                          |
| --------------------- | ----------------------------------------------------- |
| `upgrade { }`         | Before the WebSocket handshake — validate or reject.  |
| `on open { }`         | Connection successfully opened.                       |
| `on text(msg) { }`    | A plain-text frame was received.                      |
| `on json(data) { }`   | A JSON frame was received (auto-parsed).              |
| `on close(info) { }`  | Connection closed; `info.code` has the status code.   |
| `on EventName(e) { }` | A domain event was emitted while this socket is open. |
| `cleanup { }`         | Always runs after close, even on abrupt disconnects.  |

---

## SSE — Server-Sent Events

SSE routes stream data to clients using the `text/event-stream` protocol. Use the `sse` keyword after the HTTP method and set an optional `heartbeat` interval to keep long-lived connections alive through proxies.

### Basic SSE Route

```ryo
event OrderUpdateEvent {
  id: string
  status: string
  total: number
  customer: string
}

// POST /orders emits the event; GET /orders/live streams it to subscribers
get sse "/orders/live" heartbeat 15s events: OrderUpdateEvent {
  for order in events {
    emit {
      event: "order",
      id: order.id,
      data: order
    }
  }
}
```

### SSE `emit` Fields

| Field   | Type   | Description                                       |
| ------- | ------ | ------------------------------------------------- |
| `event` | string | Event name sent in the `event:` SSE field.        |
| `id`    | string | Event ID sent in the `id:` SSE field.             |
| `data`  | any    | Payload — serialized to JSON and sent in `data:`. |

### Heartbeat

The `heartbeat 15s` clause sends a keep-alive comment (`:\n\n`) every 15 seconds. Supported units: `s` (seconds), `m` (minutes).

---

## Static Files

Serve a directory of static assets (CSS, JS, images):

```ryo
server {
  static "/public"

  get "/" {
    return html {
      <link rel="stylesheet" href="/public/style.css" />
      <h1>Hello</h1>
    }
  }
}
```
