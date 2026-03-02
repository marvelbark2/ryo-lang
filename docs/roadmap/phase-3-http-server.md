# Phase 3 — Full HTTP Server

> **Status:** Partially complete (7+ features done, key gaps remain)  
> **Priority:** P0 (build next after Phase 2)  
> **Depends on:** Phase 2 (Core Language) — needs string interpolation, for..in

This phase turns Ryo into a real web server — all HTTP methods, request body parsing, path/query auto-extraction, status codes, and response helpers.

**Current status:**
- ✅ All 7 HTTP methods — `get`, `post`, `put`, `patch`, `delete`, `head`, `options` (parsed, routed, dispatched)
- ✅ Path params `{id}` auto-extraction — uses `{id}` curly-brace syntax (NOT `:id`), parser auto-injects `let id = null`
- ✅ Query params `?name` auto-extraction — parser strips query part, available via `req.query`
- ✅ `req.method`, `req.path` — injected into request map when handler has `(req)` parameter
- ✅ Route matching — exact match first, then pattern match with path params
- ✅ Auto-response normalization — `Response` → HTTP, `Str` → text, `Map`/`List` → auto-JSON, `Null` → 204
- ❌ `req.body` parsing — request body is never read from HTTP request
- ❌ `req.headers` access — not injected into request map
- ❌ Status codes on `text()` / `json()` — second argument silently ignored
- ❌ `redirect()`, `file()`, `headers {}`, `static`, middleware — not started

---

## 3.1 — `post / put / delete / patch / head / options` Route Handlers ✅

### Status: ✅ DONE

All 7 HTTP methods are fully parsed, routed, and dispatched. The parser recognizes `get`, `post`, `put`, `patch`, `delete`, `head`, `options` keywords. The Router matches on `HttpMethod`. Route handlers execute correctly for all methods.

**Note:** While all methods are routed, the request body is NOT yet read from the HTTP request (see 3.2). Only query params and path params are available.

### Original Problem

The parser already recognizes method keywords (`KwPost`, `KwPut`, etc.) and `HttpMethod` variants exist in the AST, but the route handler execution only processes GET requests. POST/PUT/DELETE/PATCH handlers need body access.

### Target Syntax

```ryo
server {
  post "/users" {
    let user = req.body
    return json(user, 201)
  }

  put "/users/:id" {
    return json({ updated: id })
  }

  delete "/users/:id" {
    return json({ deleted: id })
  }

  patch "/users/:id" {
    return json({ patched: id })
  }
}
```

### Implementation

**Parser** — already handles all method keywords. No change needed.

**Router** — already stores `HttpMethod` in the route key. The `find_exact` method already matches on method. No change needed.

**HTTP Server** — the `handle()` function must read the request body for non-GET methods:

```rust
// http_server.rs — read body before executing route
async fn handle(
    program: Arc<Program>,
    router: Arc<Router>,
    resolver: Arc<Resolver>,
    req: Request<Incoming>,
) -> Response<Full<Bytes>> {
    let method_h = req.method().clone();
    let path = req.uri().path().to_string();
    let query = req.uri().query().map(|q| q.to_string());

    // NEW: read body for non-GET methods
    let body = if method_h != Method::GET && method_h != Method::HEAD {
        let bytes = http_body_util::BodyExt::collect(req.into_body())
            .await
            .map(|b| b.to_bytes())
            .ok();
        bytes.map(|b| String::from_utf8_lossy(&b).to_string())
    } else {
        None
    };

    match execute_route(program, router, resolver, path, method_h, query, body) {
        Ok(v) => normalize_value_to_http(v),
        Err(e) => text_response(StatusCode::INTERNAL_SERVER_ERROR, &format!("Runtime error: {e}")),
    }
}
```

**Test subcommand** — extend the CLI `test` subcommand to accept a `--body` flag:

```rust
// main.rs — Test subcommand
Test {
    method: String,
    path: String,
    #[arg(long)]
    body: Option<String>,  // NEW
}
```

### Test File

```ryo
// tests/methods.ryo
server {
  post "/echo" (req) {
    return json(req.body)
  }

  delete "/items/:id" {
    return json({ deleted: id })
  }
}
```

```sh
make test-route FILE=tests/methods.ryo METHOD=POST PATH=/echo
```

---

## 3.2 — `req.body` Parsing

### What's Missing

Route handlers that take `(req)` only get `req.method`, `req.path`, and `req.query`. The request body is not available.

### Target Syntax

```ryo
post "/users" (req) {
  let data = req.body           // parsed JSON → object/array
  return json({ name: data.name })
}

post "/raw" (req) {
  let raw = req.body_raw        // raw string
  return text(raw)
}
```

### Implementation

**Executor** — extend `define_param` to accept an optional body string and parse it to a `Value`:

```rust
// runtime/exec.rs
pub fn define_param(
    &mut self,
    name: &str,
    method: &str,
    path: &str,
    query: HashMap<String, String>,
    body: Option<String>,         // NEW
) {
    let mut req = HashMap::new();
    req.insert("method".into(), Value::Str(method.to_string()));
    req.insert("path".into(), Value::Str(path.to_string()));

    // req.query
    let mut qmap = HashMap::new();
    for (k, v) in query {
        qmap.insert(k, Value::Str(v));
    }
    req.insert("query".into(), Value::Map(qmap));

    // NEW: req.body — auto-parse JSON, fallback to string
    if let Some(raw) = &body {
        req.insert("body_raw".into(), Value::Str(raw.clone()));
        match parse_json_value(raw) {
            Ok(val) => req.insert("body".into(), val),
            Err(_) => req.insert("body".into(), Value::Str(raw.clone())),
        };
    } else {
        req.insert("body".into(), Value::Null);
        req.insert("body_raw".into(), Value::Str(String::new()));
    }

    self.env.define(name.to_string(), Value::Map(req));
}
```

**JSON parser** — add a simple `parse_json_value()` to `runtime/builtins.rs` (or a new `json_parse.rs`) that converts a JSON string to `Value`:

```rust
fn parse_json_value(s: &str) -> Result<Value, String> {
    let s = s.trim();
    if s == "null" { return Ok(Value::Null) }
    if s == "true" { return Ok(Value::Bool(true)) }
    if s == "false" { return Ok(Value::Bool(false)) }
    if s.starts_with('"') { return parse_json_string(s) }
    if s.starts_with('{') { return parse_json_object(s) }
    if s.starts_with('[') { return parse_json_array(s) }
    s.parse::<f64>().map(Value::Number).map_err(|e| e.to_string())
}
```

> **Alternative:** Use `serde_json` as a dependency (simpler, production-quality). Parse to `serde_json::Value`, then convert to `runtime::value::Value`.

### Test File

```ryo
server {
  post "/echo" (req) {
    return json(req.body)
  }

  post "/name" (req) {
    return text(req.body.name)
  }
}
```

---

## 3.3 — Path Params `{id}` Auto-Extraction ✅

### Status: ✅ DONE

Path parameters use `{id}` curly-brace syntax (NOT `:id`). The parser auto-injects `let id = null` at the start of route handler blocks for each path param. At runtime, `execute_route()` calls `extract_path_params()` to match segments and inject the actual values.

**Important:** Never manually add `let id = null` in route handler code — the parser does this automatically. Adding it manually causes "Duplicate variable" resolver errors.

### Original Problem

Route paths are matched exactly. `/users/{id}` doesn't extract `id` — it requires the literal path `/users/{id}`.

### Target Syntax

```ryo
get "/users/:id" {
  // `id` is auto-available as a local variable
  return json({ user_id: id })
}

get "/posts/:post_id/comments/:comment_id" {
  return json({ post: post_id, comment: comment_id })
}
```

### Implementation

**Router** — replace exact-only matching with segment-based matching:

```rust
// route_table.rs

#[derive(Debug, Clone)]
struct RouteSegment {
    kind: SegmentKind,
    value: String,  // literal text or param name
}

#[derive(Debug, Clone)]
enum SegmentKind {
    Literal,    // "users"
    Param,      // ":id" → name = "id"
}

impl Router {
    pub fn compile(program: &Program) -> Self {
        let mut routes = Vec::new();
        for r in &program.server.routes {
            let segments = parse_route_segments(&r.path);
            routes.push(CompiledRoute {
                method: r.method,
                segments,
                decl: Arc::new(r.clone()),
            });
        }
        Self { routes }
    }

    pub fn find(&self, method: HttpMethod, path: &str) -> Option<(Arc<RouteDecl>, HashMap<String, String>)> {
        let parts: Vec<&str> = path.trim_matches('/').split('/').collect();
        for route in &self.routes {
            if route.method != method { continue }
            if route.segments.len() != parts.len() { continue }
            let mut params = HashMap::new();
            let mut matched = true;
            for (seg, part) in route.segments.iter().zip(parts.iter()) {
                match seg.kind {
                    SegmentKind::Literal => {
                        if seg.value != *part { matched = false; break }
                    }
                    SegmentKind::Param => {
                        params.insert(seg.value.clone(), part.to_string());
                    }
                }
            }
            if matched { return Some((route.decl.clone(), params)) }
        }
        None
    }
}

fn parse_route_segments(path: &str) -> Vec<RouteSegment> {
    path.trim_matches('/')
        .split('/')
        .map(|seg| {
            if seg.starts_with(':') {
                RouteSegment { kind: SegmentKind::Param, value: seg[1..].to_string() }
            } else {
                RouteSegment { kind: SegmentKind::Literal, value: seg.to_string() }
            }
        })
        .collect()
}
```

**Executor** — inject extracted params as local variables in the route handler scope:

```rust
// Before executing the handler body:
for (name, value) in params {
    env.define(name, Value::Str(value));
}
```

### Test File

```ryo
server {
  get "/users/:id" {
    return json({ user_id: id })
  }

  get "/posts/:pid/comments/:cid" {
    return json({ post: pid, comment: cid })
  }
}
```

```sh
# GET /users/42 → { "user_id": "42" }
# GET /posts/1/comments/5 → { "post": "1", "comment": "5" }
```

---

## 3.4 — Query Params `?name` Auto-Extraction ✅

### Status: ✅ DONE

Query params in route paths (e.g., `get "/hello?name"`) are parsed — the parser strips the query part from the path. Query params are accessible via `req.query` when the handler has a `(req)` parameter. The `parse_query()` function handles percent-decoding and `+` → space conversion.

### Original Problem

Query params are accessible via `req.query.name` but not as direct variables. The route path syntax `"/hello?name"` should auto-extract named query params.

### Target Syntax

```ryo
get "/hello?name" {
  return text("Hello ${name ?? "world"}")
}

get "/search?q&page&limit" {
  return json({ query: q, page: page, limit: limit })
}
```

### Implementation

**Route path parsing** — when compiling routes, split the path string at `?` to extract declared query param names:

```rust
// route_table.rs
struct CompiledRoute {
    method: HttpMethod,
    segments: Vec<RouteSegment>,
    query_params: Vec<String>,       // NEW: ["name"] from "?name"
    decl: Arc<RouteDecl>,
}

fn parse_route_path(path: &str) -> (Vec<RouteSegment>, Vec<String>) {
    let (path_part, query_part) = match path.split_once('?') {
        Some((p, q)) => (p, Some(q)),
        None => (path, None),
    };
    let segments = parse_route_segments(path_part);
    let query_params = query_part
        .map(|q| q.split('&').map(|s| s.to_string()).collect())
        .unwrap_or_default();
    (segments, query_params)
}
```

**Executor** — before running the handler, inject declared query params as locals:

```rust
// For route "/search?q&page"
// If request query string is "?q=rust&page=2"
for param_name in &route.query_params {
    let val = query_map.get(param_name)
        .map(|v| Value::Str(v.clone()))
        .unwrap_or(Value::Null);
    env.define(param_name.clone(), val);
}
```

### Test File

```ryo
server {
  get "/greet?name" {
    return text("Hello ${name ?? "stranger"}")
  }

  get "/search?q&page" {
    return json({ query: q ?? "", page: to_number(page ?? "1") })
  }
}
```

```sh
# GET /greet?name=Ada → "Hello Ada"
# GET /greet → "Hello stranger"
# GET /search?q=rust&page=3 → { "query": "rust", "page": 3 }
```

---

## 3.5 — Status Codes on Responses

### What's Missing

`json()` and `text()` always return 200. The `Response` struct has a `status` field but builtins don't accept a second argument, and `normalize_value_to_http` ignores the stored status.

### Target Syntax

```ryo
return json(data)            // 200 (default)
return json(data, 201)       // 201 Created
return json({ error: "not found" }, 404)
return text("created", 201)
```

### Implementation

**Builtins** — accept an optional second `Number` argument:

```rust
// runtime/builtins.rs
"json" => {
    if let Some(v) = args.get(0) {
        let body = to_json(v)?;
        let status = match args.get(1) {
            Some(Value::Number(n)) => *n as u16,
            _ => 200,
        };
        return Some(Ok(Value::Response(Response { status, body, content_type: "application/json".into() })));
    }
    Some(Err("json() expects value".into()))
}
```

**HTTP Server** — use the stored status instead of hardcoded `StatusCode::OK`:

```rust
// http_server.rs
fn normalize_value_to_http(v: Value) -> Response<Full<Bytes>> {
    match v {
        Value::Response(r) => {
            let status = StatusCode::from_u16(r.status).unwrap_or(StatusCode::OK);
            if r.content_type.contains("json") {
                json_body(status, &r.body)
            } else {
                text_response(status, &r.body)
            }
        }
        // ... rest unchanged
    }
}
```

### Test File

```ryo
server {
  get "/ok" {
    return json({ msg: "ok" })
  }

  get "/created" {
    return json({ id: 1 }, 201)
  }

  get "/not-found" {
    return json({ error: "not found" }, 404)
  }
}
```

---

## 3.6 — `redirect(url)` Response

### What's Missing

No way to send HTTP redirects.

### Target Syntax

```ryo
get "/old" {
  return redirect("/new")          // 302 Found (default)
}

get "/moved" {
  return redirect("/new", 301)     // 301 Moved Permanently
}
```

### Implementation

**Value** — extend `Response` content types or add a `Redirect` variant:

```rust
// runtime/value.rs
impl Response {
    pub fn redirect(url: String, status: u16) -> Self {
        Self {
            status,
            body: url,
            content_type: "redirect".into(), // sentinel
        }
    }
}
```

**Builtins** — add `redirect`:

```rust
"redirect" => {
    if let Some(Value::Str(url)) = args.get(0) {
        let status = match args.get(1) {
            Some(Value::Number(n)) => *n as u16,
            _ => 302,
        };
        return Some(Ok(Value::Response(Response::redirect(url.clone(), status))));
    }
    Some(Err("redirect() expects url string".into()))
}
```

**HTTP Server** — detect redirect responses:

```rust
Value::Response(r) if r.content_type == "redirect" => {
    let status = StatusCode::from_u16(r.status).unwrap_or(StatusCode::FOUND);
    Response::builder()
        .status(status)
        .header("location", r.body)
        .body(Full::new(Bytes::new()))
        .unwrap()
}
```

**Update `is_builtin`:**

```rust
pub fn is_builtin(name: &str) -> bool {
    matches!(name, "text" | "json" | "redirect" | "clock" | "print" | "dprint")
}
```

### Test File

```ryo
server {
  get "/go" {
    return redirect("/destination")
  }

  get "/destination" {
    return text("you arrived")
  }
}
```

---

## 3.7 — `file(path)` Response

### What's Missing

No way to serve static files from route handlers.

### Target Syntax

```ryo
get "/download" {
  return file("./public/report.pdf")
}

get "/avatar/:id" {
  return file("./uploads/${id}.png")
}
```

### Implementation

**Builtins** — add `file` that reads from disk and guesses MIME type:

```rust
"file" => {
    if let Some(Value::Str(path)) = args.get(0) {
        match std::fs::read(path) {
            Ok(bytes) => {
                let mime = guess_mime(path);
                let body = if mime.starts_with("text/") {
                    String::from_utf8_lossy(&bytes).into_owned()
                } else {
                    // For binary files, base64 encode or use raw bytes
                    // For v1, support text files only
                    String::from_utf8_lossy(&bytes).into_owned()
                };
                Some(Ok(Value::Response(Response { status: 200, body, content_type: mime })))
            }
            Err(e) => Some(Err(format!("file() error: {}", e)))
        }
    } else {
        Some(Err("file() expects path string".into()))
    }
}

fn guess_mime(path: &str) -> String {
    match path.rsplit('.').next() {
        Some("html") | Some("htm") => "text/html".into(),
        Some("css") => "text/css".into(),
        Some("js") => "application/javascript".into(),
        Some("json") => "application/json".into(),
        Some("png") => "image/png".into(),
        Some("jpg") | Some("jpeg") => "image/jpeg".into(),
        Some("svg") => "image/svg+xml".into(),
        Some("pdf") => "application/pdf".into(),
        _ => "application/octet-stream".into(),
    }
}
```

### Test File

```ryo
server {
  get "/readme" {
    return file("./README.md")
  }
}
```

---

## 3.8 — Custom `headers { }` Block

### What's Missing

No way to set custom HTTP headers on responses.

### Target Syntax

```ryo
get "/api/data" {
  headers {
    Cache-Control: "max-age=3600"
    X-Request-Id: request_id
  }
  return json(data)
}

get "/cors" {
  headers {
    Access-Control-Allow-Origin: "*"
    Access-Control-Allow-Methods: "GET, POST"
  }
  return json({ ok: true })
}
```

### Implementation

**Token** — add `KwHeaders` keyword.

**AST** — add `Headers` statement:

```rust
// ast.rs
Stmt::Headers {
    span: Span,
    entries: Vec<HeaderEntry>,
}

struct HeaderEntry {
    name: String,     // "Cache-Control", "X-Request-Id"
    value: Expr,      // expression that evaluates to string
}
```

**Lexer** — recognize `headers` as keyword. Inside the headers block, parse header names (allowing hyphens as part of the name, not subtraction).

**Parser** — when `KwHeaders` is encountered, parse `{ name: expr, ... }`. The tricky part: header names contain hyphens (`Content-Type`, `X-Request-Id`). Approach: consume ident tokens and join with any following `- ident` sequences.

```rust
fn parse_header_name(&mut self) -> String {
    let mut name = self.expect_ident();
    while self.check(TokenKind::Minus) {
        self.advance(); // consume -
        let next = self.expect_ident();
        name = format!("{}-{}", name, next);
    }
    name
}
```

**Runtime** — when executing a `Headers` statement, store entries in a request-scoped `Vec<(String, String)>` that gets applied to the Response.

**Value** — extend `Response` to include headers:

```rust
pub struct Response {
    pub status: u16,
    pub body: String,
    pub content_type: String,
    pub headers: Vec<(String, String)>,  // NEW
}
```

### Test File

```ryo
server {
  get "/with-headers" {
    headers {
      X-Custom: "hello"
      Cache-Control: "no-cache"
    }
    return json({ ok: true })
  }
}
```

---

## 3.9 — `static` File Serving

### What's Missing

No way to serve a directory of static files (CSS, JS, images).

### Target Syntax

```ryo
server {
  static "/public"          // serves ./public/* at /public/*

  get "/" {
    return html { <link rel="stylesheet" href="/public/style.css" /> }
  }
}
```

### Implementation

**Token** — add `KwStatic` keyword.

**AST** — add to `ServerItem`:

```rust
// Already in grammar:
// static_decl = "static" , string_lit ;
```

**Router** — when matching requests, check static paths first. If the request path starts with the static prefix, serve the file from disk:

```rust
impl Router {
    pub fn check_static(&self, path: &str) -> Option<PathBuf> {
        for prefix in &self.static_dirs {
            if path.starts_with(prefix) {
                let file_path = format!(".{}", path); // ./public/style.css
                if Path::new(&file_path).exists() {
                    return Some(PathBuf::from(file_path));
                }
            }
        }
        None
    }
}
```

**HTTP Server** — check static routes before dynamic routes in `handle()`.

### Test File

```ryo
server {
  static "/assets"

  get "/" {
    return text("homepage")
  }
}
```

---

## 3.10 — Middleware `use`

### What's Missing

No way to run shared logic before route handlers (auth, logging, CORS).

### Target Syntax

```ryo
fn logger(req) {
  log("${req.method} ${req.path}")
}

fn auth(req) {
  if req.headers.Authorization == null {
    return json({ error: "unauthorized" }, 401)
  }
}

server {
  use logger          // runs for all routes
  use auth            // runs for all routes

  get "/protected" {
    return json({ data: "secret" })
  }
}
```

### Implementation

**Token** — add `KwUse` keyword.

**AST:**

```rust
// ast.rs — inside ServerDecl
pub struct ServerDecl {
    pub span: Span,
    pub middleware: Vec<String>,    // NEW: function names
    pub routes: Vec<RouteDecl>,
}
```

**Parser** — inside the server block, when `use` is encountered, collect the function name.

**Runtime** — before executing a route handler, run each middleware function in order. If any middleware returns a Response (early return), skip the route handler:

```rust
fn execute_route_with_middleware(&mut self, route: &RouteDecl, middleware: &[String]) -> Result<Value, String> {
    for mw_name in middleware {
        let result = self.call_function(mw_name, &[req_value.clone()])?;
        // If middleware returned a Response, short-circuit
        if matches!(result, Value::Response(_)) {
            return Ok(result);
        }
    }
    // No middleware blocked — run the route handler
    self.execute_fn(&route.handler)
}
```

### Test File

```ryo
fn add_request_id(req) {
  log("processing request")
}

server {
  use add_request_id

  get "/ping" {
    return text("pong")
  }
}
```

---

## Implementation Order

```
3.5  Status codes         — smallest change, unblocks everything else
3.1  POST/PUT/DELETE/PATCH — minimal, methods already parsed
3.2  req.body parsing     — needed by POST handlers
3.3  Path params :id      — big Router rewrite, high value
3.4  Query params ?name   — extends path parsing
3.6  redirect()           — simple builtin
3.7  file() response      — simple builtin
3.8  headers { } block    — new AST node + parser
3.9  static file serving  — needs file() infrastructure
3.10 Middleware use        — complex, depends on everything else
```

---

## Checklist Per Feature

1. [ ] Write test `.ryo` file in `tests/`
2. [ ] Add tokens (if needed) to `token.rs`
3. [ ] Update `lexer.rs`
4. [ ] Add AST nodes to `ast.rs`
5. [ ] Update `parser.rs`
6. [ ] Update `route_table.rs` (for routing features)
7. [ ] Update `http_server.rs` (for HTTP features)
8. [ ] Update `runtime/exec.rs` or `runtime/builtins.rs`
9. [ ] Update `spec/grammar/ryo.ebnf`
10. [ ] Add Makefile test target
11. [ ] Run `make dev`
