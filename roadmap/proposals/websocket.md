You’re right — you asked for **all WebSocket server cases**, not just the happy path.

Tiny English fix for your prompt: **“I asked you to cover all cases for the WebSocket server.”**

So let’s do it properly.

# Goal

You want a `ws` route syntax that covers real server needs, not just:

```ryo
ws "/live" {
  on "message" { ... }
}
```

A real WebSocket route needs to handle:

* handshake accept / reject
* auth
* origin checks
* headers / cookies / query / path params
* subprotocol negotiation
* open
* message
* text / json / binary
* ping / pong
* close
* error
* broadcast / rooms
* per-connection state
* backpressure / slow clients
* limits
* cleanup
* middleware
* fallback HTTP behavior
* graceful shutdown

So here’s the **full syntax surface** I’d recommend.

---

# 1) Base route shape

Best root form:

```ryo
server {
  ws "/live" (req, socket) {
    on open {}
    on message(msg) {}
    on close(info) {}
    on error(err) {}
  }
}
```

But for long-term DX, I think the most scalable version is this:

```ryo
server {
  ws "/live" (ctx) {
    on open { ... }
    on message(msg) { ... }
    on close(info) { ... }
    on error(err) { ... }
    on ping(data) { ... }
    on pong(data) { ... }
  }
}
```

Where `ctx` gives access to:

```ryo
ctx.req
ctx.socket
ctx.state
ctx.rooms
ctx.server
```

That avoids passing too many params everywhere.

---

# 2) Full route lifecycle

A WebSocket route really has **three phases**:

## A. Before upgrade

Normal HTTP-like phase.

Use it for:

* auth
* header checks
* cookies
* query params
* rejecting connection
* selecting subprotocol
* setting metadata

## B. Connected phase

Actual socket lifecycle.

Use it for:

* open
* message
* ping/pong
* close
* error

## C. Cleanup phase

Release resources.

Use it for:

* removing from rooms
* presence cleanup
* timers
* subscriptions
* db handles

So syntax should support all three.

---

# 3) Recommended full syntax

## Full explicit version

```ryo
server {
  ws "/chat/:room_id?token" (ctx) {
    upgrade {
      if ctx.req.query.token == null {
        reject(401, "Missing token")
      }

      if ctx.req.header("origin") != "https://app.ryo.dev" {
        reject(403, "Invalid origin")
      }

      protocol "chat.v1"
      set ctx.state.user_id = auth_user(ctx.req.query.token)
      set ctx.state.room_id = room_id
    }

    on open {
      ctx.socket.join(ctx.state.room_id)
      ctx.socket.send_json({
        type: "welcome",
        room: ctx.state.room_id,
        user_id: ctx.state.user_id
      })
    }

    on message(msg) {
      match msg.kind {
        "text" => {
          ctx.socket.send("echo: ${msg.text}")
        }

        "json" => {
          match msg.json.type {
            "ping" => ctx.socket.send_json({ type: "pong" })

            "broadcast" => {
              ctx.socket.to(ctx.state.room_id).send_json({
                type: "message",
                from: ctx.state.user_id,
                body: msg.json.body
              })
            }

            _ => {
              ctx.socket.send_json({ error: "unknown_message_type" })
            }
          }
        }

        "binary" => {
          ctx.socket.send_json({ error: "binary_not_supported" })
        }
      }
    }

    on ping(data) {
      ctx.socket.pong(data)
    }

    on pong(data) {
      log("pong from ${ctx.socket.id}")
    }

    on close(info) {
      log("closed ${ctx.socket.id} code=${info.code} reason=${info.reason}")
    }

    on error(err) {
      log("ws error ${err.message}")
    }

    cleanup {
      ctx.socket.leave(ctx.state.room_id)
      presence.offline(ctx.state.user_id)
    }
  }
}
```

This covers almost everything a real app needs.

---

# 4) Cases the syntax must support

Now let’s go case by case.

---

## Case 1: Accept all connections

```ryo
ws "/live" {
  on message(msg) {
    socket.send(msg.text)
  }
}
```

This is the smallest valid route.

Good for demos, echo servers, tests.

---

## Case 2: Reject during handshake

This is mandatory.

```ryo
ws "/private" (ctx) {
  upgrade {
    if ctx.req.query.token == null {
      reject(401, "Unauthorized")
    }
  }

  on open {
    ctx.socket.send("connected")
  }
}
```

Without this, devs will do ugly connect-then-close auth, which feels wrong.

---

## Case 3: Origin check

Important for browser clients.

```ryo
ws "/live" (ctx) {
  upgrade {
    let origin = ctx.req.header("origin")

    if origin != "https://myapp.com" {
      reject(403, "Forbidden origin")
    }
  }
}
```

---

## Case 4: Path params

```ryo
ws "/rooms/:room_id" (ctx) {
  on open {
    ctx.socket.join(room_id)
  }
}
```

Should work exactly like HTTP route params.

---

## Case 5: Query params

```ryo
ws "/chat?token&lang" (ctx) {
  upgrade {
    if token == null {
      reject(401, "Missing token")
    }

    set ctx.state.lang = lang ?? "en"
  }
}
```

---

## Case 6: Access request headers/cookies/ip

```ryo
ws "/live" (ctx) {
  upgrade {
    let ua = ctx.req.header("user-agent")
    let ip = ctx.req.ip
    let sid = ctx.req.cookie("session")
  }
}
```

Very important for real auth/session flows.

---

## Case 7: Subprotocol negotiation

Real WebSocket servers need this.

```ryo
ws "/graphql" (ctx) {
  upgrade {
    if ctx.req.protocol("graphql-ws") {
      protocol "graphql-ws"
    } else {
      reject(426, "Required subprotocol")
    }
  }
}
```

Alternative syntax:

```ryo
ws "/graphql" {
  protocols ["graphql-ws", "graphql-transport-ws"]

  on open { ... }
}
```

But I prefer explicit negotiation in `upgrade`.

---

## Case 8: Open event

```ryo
ws "/live" (ctx) {
  on open {
    ctx.socket.send_json({ type: "connected" })
  }
}
```

Use for:

* welcome packet
* presence
* join room
* initial state

---

## Case 9: Text messages

```ryo
ws "/echo" (ctx) {
  on message(msg) {
    if msg.kind == "text" {
      ctx.socket.send(msg.text)
    }
  }
}
```

---

## Case 10: JSON messages

Ryo should make this easy.

```ryo
ws "/api" (ctx) {
  on message(msg) {
    if msg.kind != "json" {
      ctx.socket.send_json({ error: "expected_json" })
      return
    }

    match msg.json.type {
      "ping" => ctx.socket.send_json({ type: "pong" })
      _ => ctx.socket.send_json({ error: "unknown_type" })
    }
  }
}
```

Best DX is that `msg.json` is auto-parsed when possible.

Suggested message object:

```ryo
msg.kind      // "text" | "json" | "binary"
msg.text      // string?
msg.json      // object?
msg.binary    // bytes?
msg.raw       // original payload
```

---

## Case 11: Binary messages

Must exist even if user ignores them.

```ryo
ws "/upload" (ctx) {
  on message(msg) {
    if msg.kind == "binary" {
      save_chunk(msg.binary)
      ctx.socket.send_json({ ok: true })
    }
  }
}
```

---

## Case 12: Ping / pong

Even if runtime auto-handles them, syntax should allow hooks.

```ryo
ws "/live" (ctx) {
  on ping(data) {
    ctx.socket.pong(data)
  }

  on pong(data) {
    heartbeat.mark_alive(ctx.socket.id)
  }
}
```

If runtime auto-replies to ping, fine — but hook support is still useful.

---

## Case 13: Close event with info

Need close code + reason.

```ryo
ws "/live" (ctx) {
  on close(info) {
    log("code=${info.code}")
    log("reason=${info.reason}")
    log("clean=${info.clean}")
  }
}
```

Suggested shape:

```ryo
info.code
info.reason
info.clean
```

---

## Case 14: Error event

```ryo
ws "/live" (ctx) {
  on error(err) {
    log(err.message)
  }
}
```

Suggested shape:

```ryo
err.message
err.kind
err.code
```

---

## Case 15: Server-side close

```ryo
ws "/live" (ctx) {
  on message(msg) {
    if msg.text == "bye" {
      ctx.socket.close(1000, "Goodbye")
    }
  }
}
```

Need both:

```ryo
ctx.socket.close()
ctx.socket.close(code, reason)
```

---

## Case 16: Rooms / channels

This is a huge real-world need.

```ryo
ws "/chat/:room_id" (ctx) {
  on open {
    ctx.socket.join(room_id)
  }

  on message(msg) {
    ctx.socket.to(room_id).send_json({
      type: "message",
      body: msg.json.body
    })
  }

  on close(info) {
    ctx.socket.leave(room_id)
  }
}
```

Useful API surface:

```ryo
ctx.socket.join(room)
ctx.socket.leave(room)
ctx.socket.in(room).send(...)
ctx.socket.in(room).send_json(...)
ctx.socket.broadcast(...)
ctx.socket.broadcast_json(...)
```

I’d support rooms in syntax/API, but keep the implementation simple first.

---

## Case 17: Broadcast to all except sender

```ryo
ctx.socket.broadcast_json({
  type: "typing",
  user: ctx.state.user_id
})
```

Or room-scoped:

```ryo
ctx.socket.to(room_id).broadcast_json({
  type: "typing",
  user: ctx.state.user_id
})
```

---

## Case 18: Per-connection state

Very important.

```ryo
ws "/chat" (ctx) {
  upgrade {
    set ctx.state.user_id = 42
    set ctx.state.name = "Youness"
  }

  on message(msg) {
    ctx.socket.send("hello ${ctx.state.name}")
  }
}
```

You need some mutable per-socket state.

I strongly recommend:

```ryo
ctx.state.foo = ...
```

instead of weird globals.

---

## Case 19: Shared server state

Also needed.

```ryo
server {
  let online = map()

  ws "/presence" (ctx) {
    on open {
      online.set(ctx.socket.id, true)
    }

    on close(info) {
      online.delete(ctx.socket.id)
    }
  }
}
```

So route should be able to capture outer server/module state naturally.

---

## Case 20: Middleware before ws route

This should work exactly like HTTP middleware philosophy.

```ryo
fn require_auth(req) {
  if req.query.token == null {
    return error(401, "Unauthorized")
  }
}

server {
  use require_auth

  ws "/private" (ctx) {
    on open {
      ctx.socket.send("ok")
    }
  }
}
```

But because WebSocket has an upgrade step, middleware should either:

* allow continue
* reject before upgrade
* attach data to request/context

---

## Case 21: Route-local guards

Sometimes middleware is too much. Route-local guard is nice:

```ryo
ws "/private" (ctx) {
  upgrade {
    guard ctx.req.query.token != null else reject(401, "Unauthorized")
  }
}
```

Not required, but very nice DX.

---

## Case 22: Message schema validation

Very useful for business logic.

```ryo
type ChatMessage = {
  type: string,
  body: string
}

ws "/chat" (ctx) {
  on message(msg) {
    let data = msg.json as ChatMessage catch {
      ctx.socket.send_json({ error: "invalid_payload" })
      return
    }

    ctx.socket.broadcast_json(data)
  }
}
```

This fits nicely with your typed roadmap direction.

---

## Case 23: Max message size

Must be configurable.

```ryo
ws "/upload" {
  limits {
    message_size: "1mb"
    queue: 100
  }

  on message(msg) { ... }
}
```

Or in upgrade:

```ryo
upgrade {
  limit message_size = 1mb
}
```

Important cases:

* protect server
* reject oversized frames
* prevent abuse

---

## Case 24: Rate limiting

```ryo
ws "/chat" {
  limits {
    messages_per_second: 20
  }
}
```

Or:

```ryo
on message(msg) {
  if !ctx.socket.allow("msg", 20, 1s) {
    ctx.socket.send_json({ error: "rate_limited" })
    return
  }
}
```

---

## Case 25: Backpressure / slow client handling

This is one of the most important “real server” cases.

Need syntax for send strategy:

```ryo
ws "/stream" {
  policy {
    backpressure: "drop_oldest"
  }

  on open {
    ...
  }
}
```

Possible options:

* `block`
* `drop`
* `drop_oldest`
* `close`

Example:

```ryo
policy {
  backpressure: "close"
}
```

That means if client can’t keep up, server closes connection.

This matters a lot for live feeds.

---

## Case 26: Heartbeat / idle timeout

```ryo
ws "/live" {
  heartbeat {
    every: 30s
    timeout: 10s
  }
}
```

Or explicit runtime hooks:

```ryo
on open {
  ctx.socket.start_heartbeat(30s)
}
```

I prefer declarative config for this.

---

## Case 27: Compression

Optional but useful.

```ryo
ws "/stream" {
  upgrade {
    compression true
  }
}
```

Could be later-phase feature.

---

## Case 28: Fallback HTTP route on same path

Some systems want both:

```ryo
get "/live" {
  return text("This endpoint requires WebSocket")
}

ws "/live" {
  on open { ... }
}
```

That should be allowed.

---

## Case 29: Named events sugar

Some people will want this:

```ryo
on json(data) { ... }
on text(text) { ... }
on binary(bytes) { ... }
```

Example:

```ryo
ws "/chat" (ctx) {
  on json(data) {
    ctx.socket.send_json(data)
  }

  on text(text) {
    ctx.socket.send(text)
  }
}
```

This is excellent DX sugar.

You could support both:

```ryo
on message(msg) { ... }
on json(data) { ... }
on text(text) { ... }
```

If both exist, more specific one wins.

That’s clean.

---

## Case 30: Custom app-level dispatch

For business logic, people will often want internal event routing:

```ryo
ws "/app" (ctx) {
  on json(data) {
    match data.type {
      "join" => handle_join(ctx, data)
      "leave" => handle_leave(ctx, data)
      "typing" => handle_typing(ctx, data)
      _ => ctx.socket.send_json({ error: "unknown_type" })
    }
  }
}
```

This is probably enough — no need for magical `on "join"` syntax yet.

---

## Case 31: Connection metadata

Need built-ins:

```ryo
ctx.socket.id
ctx.socket.connected_at
ctx.socket.remote_ip
ctx.socket.protocol
ctx.socket.user_agent
```

Very handy.

---

## Case 32: Server-wide broadcast

```ryo
server {
  ws "/news" (ctx) {
    on open {
      ctx.server.broadcast_json({
        type: "stats",
        online: ctx.server.connections()
      })
    }
  }
}
```

Possible API:

```ryo
ctx.server.broadcast(...)
ctx.server.broadcast_json(...)
ctx.server.in(room).broadcast(...)
ctx.server.connections()
```

---

## Case 33: Graceful shutdown

This matters for production.

```ryo
server {
  shutdown {
    ws.close_all(1001, "Server shutting down")
  }
}
```

Or route-level:

```ryo
ws "/live" {
  on shutdown {
    socket.close(1001, "Server shutting down")
  }
}
```

Maybe overkill for v1, but should be considered.

---

## Case 34: Auto JSON send helpers

Need ergonomic send API:

```ryo
ctx.socket.send("hello")
ctx.socket.send_json({ ok: true })
ctx.socket.send_bytes(data)
```

Without that, DX gets annoying fast.

---

## Case 35: Reject unsupported message types

```ryo
ws "/chat" (ctx) {
  on message(msg) {
    if msg.kind == "binary" {
      ctx.socket.close(1003, "Binary not supported")
      return
    }
  }
}
```

Close code support matters here.

---

## Case 36: Temporary subscriptions

Example live feed:

```ryo
ws "/prices/:symbol" (ctx) {
  on open {
    prices.subscribe(symbol, ctx.socket.id)
  }

  cleanup {
    prices.unsubscribe(symbol, ctx.socket.id)
  }
}
```

This is why a dedicated `cleanup` block is valuable.

---

## Case 37: Timers inside connection

```ryo
ws "/live" (ctx) {
  on open {
    ctx.state.timer = every(5s) {
      ctx.socket.send_json({ type: "ping" })
    }
  }

  cleanup {
    cancel(ctx.state.timer)
  }
}
```

Even if timers are later, connection-scoped cleanup should anticipate them.

---

## Case 38: Async stream push to socket

This is probably important for Ryo because you already think in streams.

```ryo
ws "/feed" (ctx) {
  on open {
    for item in prices_stream() {
      ctx.socket.send_json(item)
    }
  }
}
```

But this opens the backpressure question immediately. So syntax should eventually pair with `policy`.

---

## Case 39: Split incoming/outgoing blocks

Another optional advanced syntax:

```ryo
ws "/chat" (ctx) {
  incoming {
    on json(data) { ... }
    on text(text) { ... }
  }

  outgoing {
    policy {
      backpressure: "drop_oldest"
    }
  }
}
```

Nice, but probably too much for v1.

---

## Case 40: Route config block

A route will eventually need config.

Best shape:

```ryo
ws "/chat" (ctx) {
  config {
    max_message_size: 64kb
    max_queue: 256
    heartbeat_interval: 30s
    idle_timeout: 90s
    compression: true
  }

  on open { ... }
}
```

This is much cleaner than scattering config everywhere.

---

# Best final syntax proposal

Here’s the version I think covers the most cases while staying readable.

## Recommended final model

```ryo
server {
  ws "/chat/:room_id?token" (ctx) {
    config {
      max_message_size: 64kb
      max_queue: 256
      heartbeat_interval: 30s
      idle_timeout: 90s
      backpressure: "close"
    }

    upgrade {
      if token == null {
        reject(401, "Missing token")
      }

      if ctx.req.header("origin") != "https://app.example.com" {
        reject(403, "Forbidden origin")
      }

      protocol "chat.v1"

      set ctx.state.user = auth(token)
      set ctx.state.room = room_id
    }

    on open {
      ctx.socket.join(ctx.state.room)

      ctx.socket.send_json({
        type: "welcome",
        room: ctx.state.room,
        user: ctx.state.user.id
      })
    }

    on text(text) {
      ctx.socket.send("echo: ${text}")
    }

    on json(data) {
      match data.type {
        "message" => {
          ctx.socket.to(ctx.state.room).broadcast_json({
            type: "message",
            room: ctx.state.room,
            from: ctx.state.user.id,
            body: data.body
          })
        }

        "typing" => {
          ctx.socket.to(ctx.state.room).broadcast_json({
            type: "typing",
            user: ctx.state.user.id
          })
        }

        _ => {
          ctx.socket.send_json({ error: "unknown_type" })
        }
      }
    }

    on binary(bytes) {
      ctx.socket.close(1003, "Binary not supported")
    }

    on ping(data) {
      ctx.socket.pong(data)
    }

    on pong(data) {
      heartbeat.touch(ctx.socket.id)
    }

    on close(info) {
      log("socket ${ctx.socket.id} closed")
    }

    on error(err) {
      log("ws error: ${err.message}")
    }

    cleanup {
      ctx.socket.leave(ctx.state.room)
      presence.offline(ctx.state.user.id)
    }
  }
}
```

---

# Minimal valid forms you should support

## Short form

```ryo
ws "/echo" {
  on text(text) {
    socket.send(text)
  }
}
```

## Message-generic form

```ryo
ws "/echo" {
  on message(msg) {
    socket.send(msg.text)
  }
}
```

## Full explicit form

```ryo
ws "/echo" (ctx) {
  upgrade { ... }
  on open { ... }
  on message(msg) { ... }
  on close(info) { ... }
  on error(err) { ... }
  cleanup { ... }
}
```

---

# What should be built-in event names?

I’d support these first:

```ryo
open
message
text
json
binary
ping
pong
close
error
```

That’s enough for nearly all real server cases.

---

# What I would not do

I would **not** start with:

```ryo
on "message" { ... }
on "open" { ... }
```

Why? Because string event names are weaker than keywords here.

This is better:

```ryo
on message(msg) { ... }
on open { ... }
on close(info) { ... }
```

It gives you:

* compile-time validation
* better parser simplicity
* cleaner autocomplete
* fewer invalid event names

So I’d move from:

```ryo
on "message"
```

to:

```ryo
on message
```

That’s honestly the stronger design.

---

# My final recommendation

If you want **all important WebSocket server cases** covered, I’d standardize around this structure:

```ryo
ws "/path" (ctx) {
  config { ... }
  upgrade { ... }

  on open { ... }
  on message(msg) { ... }
  on text(text) { ... }
  on json(data) { ... }
  on binary(bytes) { ... }
  on ping(data) { ... }
  on pong(data) { ... }
  on close(info) { ... }
  on error(err) { ... }

  cleanup { ... }
}
```

That gives you a route that can handle:

* accept / reject
* auth
* origin
* protocol negotiation
* text/json/binary
* ping/pong
* close/error
* rooms/broadcast
* connection state
* limits/backpressure
* cleanup
