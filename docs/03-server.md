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

Declared with `?name` in the route:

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
```

### Raw Request Access

When you need full access to the request object, add `(req)`:

```ryo
get "/advanced" (req) {
  let token = req.headers.Authorization
  let ip = req.ip
  let method = req.method
  let path = req.path
  return json({ token: token, ip: ip })
}
```

#### `req` object shape

| Field         | Type   | Description                       |
| ------------- | ------ | --------------------------------- |
| `req.method`  | string | `"GET"`, `"POST"`, etc.           |
| `req.path`    | string | `/users/123`                      |
| `req.query`   | object | `{ name: "Ada", page: "1" }`      |
| `req.params`  | object | `{ id: "123" }`                   |
| `req.headers` | object | `{ Authorization: "Bearer ..." }` |
| `req.body`    | any    | Parsed request body               |
| `req.ip`      | string | Client IP address                 |

---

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

## Body Validation

Combine `type` declarations with `body:` on routes for **automatic validation**:

```ryo
type CreateUser {
  name: string
  email: string
  age: number?
}

server {
  post "/users" body: CreateUser {
    // If body doesn't match CreateUser → auto 400 response
    // body is the validated, parsed object
    let saved = db.insert("users", body)
    return json(saved, 201)
  }
}
```

If the request body is missing a required field or has wrong types, Ryo automatically returns:

```json
{
  "error": "validation_failed",
  "details": [
    { "field": "email", "message": "required field missing" }
  ]
}
```

**The developer writes zero validation code.**

---

## Custom Headers

Use a `headers` block inside a route handler:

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

  handlers {
    // Send receipt
    (p) {
      print($"receipt: payment={p.id} {p.amount} {p.currency}")
    }

    // Fraud check — only for large amounts
    (p) where p.amount >= 1000 {
      print($"fraud check: big payment {p.amount} {p.currency}")
    }

    // Analytics pipeline
    (p)
      |> filter(x => x.amount > 0)
      |> map(x => { id: x.id, cents: x.amount * 100 })
      |> each(x => print($"revenue +{x.cents} cents"))
  }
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
