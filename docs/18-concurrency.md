# Concurrency

Ryo gives you three tools for doing work outside a single request path:

| Primitive         | What it is                                                                 |
| ----------------- | -------------------------------------------------------------------------- |
| `parallel { }`    | Join-style structured concurrency — run several independent tasks at once. |
| `parallel(src) { }` | Concurrent map over a list — results stream out lazily.                   |
| `stream { } / stream fn` | Single-producer lazy generator.                                        |
| `schedule { }`    | Time-driven triggers that emit events at intervals or cron.                |
| `event` + `emit`  | Fire-and-forget background dispatch via the EventBus.                      |

All of these compose — a scheduled trigger can fire an event, an event handler can call `parallel()`, and the result can be `emit`-ed into a stream returned from a route.

---

## `parallel { }` — Structured Joins

Run multiple independent tasks in parallel and join their results:

```ryo
parallel {
  a = heavy_a()           // join: wait for a
  b = heavy_b()           // join: wait for b
  _ = heavy_c()           // void join: wait, discard
  heavy_log()             // detach: fire-and-forget
}

let total = a + b         // a and b are bound in the enclosing scope
```

Semantics:

- `name = expr` — waits for the result; binds `name` in the surrounding scope.
- `_ = expr` — waits for the result; discards it.
- bare expression — detached; does not block the join.
- If any joined task `throw`s, the whole `parallel` block surfaces the error.

---

## `parallel(source) { }` — Concurrent Map

`parallel` as an expression iterates a list concurrently and yields a `LazyStream`. Each worker may call `emit` zero or more times.

```ryo
let items = [1, 2, 3, 4, 5]

let results = parallel(items, limit: 3) { item =>
  emit { id: item, squared: item * item }
}
```

### Options

| Option       | Type | Default   | Meaning                                                       |
| ------------ | ---- | --------- | ------------------------------------------------------------- |
| `limit`      | int  | CPU cores | Max concurrent workers.                                       |
| `keep_order` | bool | `true`    | `true` → output matches input order; `false` → fastest-first. |

### Multiple emits per item

```ryo
let results = parallel(items, limit: 3) { item =>
  emit { id: item, status: "processing" }
  let data = fetch_data(item)
  emit { id: item, data: data }
}
```

### HTTP streaming

`json(lazy_stream)` inside a route sets `Transfer-Encoding: chunked` and flushes each `emit` as it happens:

```ryo
get "/jobs" {
  let jobs = database.query("SELECT id FROM jobs WHERE status = 'pending'")
  let results = parallel(jobs, limit: 8, keep_order: false) { job =>
    let out = run_job(job)
    emit { id: job.id, result: out }
  }
  return json(results)
}
```

### Per-item error handling

```ryo
let results = parallel(items, limit: 4) { item =>
  let data = fetch(item) catch (err) {
    emit { id: item, error: err.message }
    return     // stop this worker; stream continues
  }
  emit { id: item, data: data }
}
```

---

## Streams

A `stream { }` block is a lazy generator. Values are only produced when consumed (by `for`, `take`, `collect`, a pipeline, or `json(...)`).

```ryo
fn fibonacci() {
  return stream {
    let a = 0
    let b = 1
    loop {
      emit a
      let t = a + b
      a = b
      b = t
    }
  }
}

fibonacci() |> take(10)   // [0, 1, 1, 2, 3, 5, 8, 13, 21, 34]
```

### `stream fn` sugar

```ryo
stream fn naturals() {
  let i = 0
  loop {
    emit i
    i = i + 1
  }
}
```

### `emit from`

Spread another iterable into the current stream:

```ryo
stream fn combined() {
  emit from [1, 2, 3]
  emit from [4, 5, 6]
}
// → 1, 2, 3, 4, 5, 6
```

### Pipeline builtins (lazy)

`map`, `filter`, and `take` are lazy on streams; `collect`, `sum`, `count`, `reduce`, `each`, and `last` force evaluation.

```ryo
let big_fibs = fibonacci()
  |> filter(x => x > 100)
  |> take(5)
// [144, 233, 377, 610, 987]
```

---

## `schedule { }` — Time-Driven Triggers

Top-level `schedule` declares recurring triggers. Each trigger emits an event.

```ryo
schedule {
  every 5s  => emit Heartbeat { tick: 1 }
  every 30s => emit Cleanup   { target: "temp",  force: false }
  every 24h => emit Cleanup   { target: "cache", force: true }

  cron "0 8 * * 1" => emit Report { id: "weekly" }
}
```

### Intervals

Supported units: `ms`, `s`, `m`, `h`, `d`. Combinations are not parsed — use a single unit.

### Cron

Standard 5-field cron: `minute hour day-of-month month day-of-week`. Supports `*`, ranges (`1-5`), and lists (`1,15,30`). Seconds-precision cron is not yet supported.

### Semantics

- Each trigger runs on its own tokio task.
- Triggers are fire-and-forget — missed ticks are not queued if the handler is slow.
- Scheduled events flow through the same EventBus as server-emitted events, so handlers declared on the event definition fire normally.

---

## Events & the EventBus

Events decouple "something happened" from "who cares." Inside a `server { }`, `emit` is async — the route returns immediately and handlers run in the background.

```ryo
event Payment {
  id: str
  amount: num
  currency: str

  on (p) {
    print($"receipt: {p.id}")
  }

  on (p) where p.amount >= 1000 {
    print("fraud check queued")
  }

  on (p)
    |> filter(x => x.amount > 0)
    |> map(x => { id: x.id, cents: x.amount * 100 })
    |> each(x => print($"+{x.cents} cents"))
}

server {
  post "/payments" body: Payment {
    emit Payment {
      id: body.id,
      amount: body.amount,
      currency: body.currency
    }
    return json({ ok: true }, 201)
  }
}
```

### Server vs non-server context

| Context              | Dispatch                                                      |
| -------------------- | ------------------------------------------------------------- |
| Inside `server { }`  | Async — event queued, handlers run concurrently, route returns immediately. |
| Outside `server { }` | Sync — handlers run inline before `emit` returns.             |

### WebSocket event subscriptions

A `ws` route can receive events by declaring an `on EventName(e) { }` handler — useful for pushing domain events to connected clients.

```ryo
ws "/live" (ctx) {
  on open { socket.send("ready") }
  on Payment(p) {
    socket.send_json({ id: p.id, amount: p.amount })
  }
}
```

### SSE event streams

```ryo
get sse "/orders/live" heartbeat 15s events: OrderUpdateEvent {
  for order in events {
    emit { event: "order", id: order.id, data: order }
  }
}
```

---

## When to pick which

| Need                                             | Use                       |
| ------------------------------------------------ | ------------------------- |
| Wait for N independent tasks and combine results | `parallel { a = ... }`    |
| Map a list to results, stream them back          | `parallel(src) { ... }`   |
| Infinite / lazy sequence                         | `stream { }` / `stream fn`|
| "Every N seconds do X"                           | `schedule { every ... }`  |
| "At 08:00 every Monday do X"                     | `schedule { cron ... }`   |
| Decouple "X happened" from N handlers            | `event` + `emit`          |
| Push server state to a client                    | `ws` or `sse` + events    |

---

## Gotchas

- WebSocket send-buffer backpressure is not yet wired — a slow consumer can accumulate messages without bound. See [`spec/caution_prod.md`](../spec/caution_prod.md).
- `parallel()` workers share the same request context — heavy CPU work inside a route body will block HTTP threads. Offload to a dedicated worker (scheduled trigger + queue) when work takes longer than a few hundred milliseconds.
- `schedule` cron uses 5 fields, not 6 — there is no seconds field.

---

## Related docs

- [HTTP & Server](03-server.md)
- [Telemetry](14-telemetry.md)
- [Lifecycle & Resources](16-lifecycle-resources.md)
- [`ryo_test_files/parallel.ryo`](../ryo_test_files/parallel.ryo)
- [`ryo_test_files/parallel_stream.ryo`](../ryo_test_files/parallel_stream.ryo)
- [`ryo_test_files/schedule.ryo`](../ryo_test_files/schedule.ryo)
- [`ryo_test_files/events.ryo`](../ryo_test_files/events.ryo)
