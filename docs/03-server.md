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

## Custom Headers (Planned)

Custom response headers and request-header access are planned, but not implemented yet. The target syntax is:

```ryo
get "/data" {
  headers {
    Cache-Control: "max-age=3600"
    X-Custom: "hello"
  }
  return json({ data: 123 })
}

// Conditional headers
get "/api/users" (req) {
  headers {
    if req.headers.Origin {
      Access-Control-Allow-Origin: req.headers.Origin
    }
  }
  return json(db.find("users"))
}
```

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
