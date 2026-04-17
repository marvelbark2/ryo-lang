# Telemetry

Ryo has built-in observability. No external libraries, no SDKs, no boilerplate.

Three built-in namespaces — `trace`, `metric`, `log` — are available everywhere.
No imports needed. They work with or without a `telemetry {}` block.

```
┌──────────────────────────────────────────────────────────┐
│                    telemetry {} block                     │
│         (optional — enables auto-instrumentation)        │
├──────────────────────────────────────────────────────────┤
│  trace "Name" { }    │  metric.counter()  │  log.info()  │
│  trace.set_attribute │  metric.histogram  │  log.warn()  │
│  trace.add_event     │  metric.gauge()    │  log.error() │
│  trace.set_status    │  metrics_snapshot  │  log.debug() │
└──────────────────────────────────────────────────────────┘
```

---

## Table of Contents

1. [Auto-Instrumentation](#1-auto-instrumentation)
2. [Trace Blocks](#2-trace-blocks)
3. [Metrics](#3-metrics) ← detailed
4. [Logging](#4-logging)
5. [Metrics Snapshot](#5-metrics-snapshot)
6. [Behavior Without Telemetry](#6-behavior-without-telemetry)
7. [Exporters](#7-exporters)
8. [Full Example](#8-full-example)

---

## 1. Auto-Instrumentation

Add a `telemetry {}` block inside `server {}` to automatically instrument
every request with zero code changes to your routes:

```ryo
server {
  telemetry {
    service_name: "my-api"
    exporter: console()
  }

  get "/hello" {
    return text("world")
  }
}
```

This produces a trace tree for every request:

```
┌─ GET /hello ─── 0.12ms ── 200 ── trace_id=a1b2c3d4...
│  ├─ MW: CORS                              0.01ms
│  ├─ MW: Logger                             0.00ms
│  ├─ Handler                                0.08ms
│  ├─ ⚙ Framework Overhead                   0.03ms  router + serialization
└──────────────────────────────────────────────────────
```

### Config Options

```ryo
telemetry {
  service_name: "my-api"          // required — names your service
  enabled: true                   // default true; set false to disable
  sampling: 1.0                   // 0.0–1.0 sampling rate

  exporter: console()                              // stdout only
  exporter: console({ file: "/tmp/traces.log" })   // stdout + file
  exporter: otlp("http://localhost:4318")           // OTLP HTTP
  exporter: otlp_grpc("http://localhost:4317")      // OTLP gRPC
  exporter: prometheus({ port: 9090 })              // Prometheus /metrics

  // Resource attributes — attached to every span, metric, log
  resource: {
    "service.version": "1.0.0"
    "deployment.environment": "production"
    "host.name": "web-01"
  }

  // Per-signal exporters (send traces, metrics, logs to different backends)
  traces:  otlp("http://tempo:4318")
  metrics: prometheus({ port: 9090 })
  logs:    otlp("http://loki:4318")
}
```

### What Gets Auto-Instrumented

| Span                   | Description                                              |
| ---------------------- | -------------------------------------------------------- |
| Root span              | `METHOD /path` + status code + total duration + trace_id |
| `MW: Name`             | One per middleware; detects short-circuit                |
| `Provider: Name`       | One per provider; shows ✓ or ✗ on reject                 |
| `Handler`              | Route handler execution time                             |
| `⚙ Framework Overhead` | Router matching + response serialization                 |

### Auto-Recorded Metrics

Two metrics are automatically recorded per request:

- `ryo.http.server.request_count{method=get,route=/hello,status=200}` — counter
- `ryo.http.server.request_duration_ms{method=get,route=/hello,status=200}` — histogram

---

## 2. Trace Blocks

Create a lexically-scoped span. The span is automatically started at the
opening brace and ended at the closing brace. The block returns the last
expression's value — use it like any other expression.

### Syntax

```ryo
trace "Span Name" {
  // code here is timed as a span
  // last expression is the return value
}
```

### Basic Usage

```ryo
get "/api/users/{id}" {
  let user = trace "DB Lookup" {
    db.find_user(id)
  }
  return json(user)
}
```

### Setting Attributes on the Active Span

Inside a trace block, `trace.set_attribute(key, value)` sets attributes on
the current span. No need to pass span handles around.

```ryo
trace "Process Payment" {
  trace.set_attribute("payment.amount", 99.99)
  trace.set_attribute("payment.currency", "USD")
  trace.set_attribute("payment.method", "card")

  process(payment)
}
```

### Adding Events

Events are timestamped annotations within a span:

```ryo
trace "User Lookup" {
  trace.set_attribute("user_id", user_id)

  let user = find_user(user_id)

  if user == null {
    trace.add_event("user_not_found", { searched_id: user_id })
  } else {
    trace.add_event("user_found", { name: user.name })
  }

  user
}
```

### Setting Status

Mark a span as ok or error:

```ryo
trace "Validate Input" {
  if input.qty <= 0 {
    trace.set_status("error", "Invalid quantity")
    null
  } else {
    trace.set_status("ok")
    input
  }
}
```

`trace.set_status(status)` accepts:
- `"ok"` — the operation succeeded
- `"error"` followed by an optional message — the operation failed

### Nested Trace Blocks

Trace blocks nest naturally. Inner blocks represent child operations:

```ryo
trace "Process Order" {
  let valid = trace "Validate" {
    check_inventory(order.item)
  }

  let charged = trace "Charge Payment" {
    trace.set_attribute("amount", order.total)
    charge_card(order.card)
  }

  trace "Ship" {
    schedule_shipment(order)
  }
}
```

### Assigning the Result

A trace block is an expression — its value is the last expression in the body:

```ryo
let result = trace "Expensive Query" {
  run_query("SELECT ...")
}
// result contains the query output
```

### `trace.*` Methods Summary

| Method                          | Arguments           | Description                                   |
| ------------------------------- | ------------------- | --------------------------------------------- |
| `trace.set_attribute(key, val)` | `string, any`       | Set a key-value attribute on the current span |
| `trace.add_event(name, data)`   | `string, map`       | Add a timestamped event with attributes       |
| `trace.set_status(status)`      | `"ok"` or `"error"` | Mark span outcome                             |
| `trace.set_status(status, msg)` | `"error", string`   | Mark span as error with a message             |

All `trace.*` methods operate on the **innermost active trace block**.
If called outside any trace block, they are silent no-ops.

---

## 3. Metrics

Ryo has three metric types: **counters**, **histograms**, and **gauges**.
All are created through the `metric` namespace — no imports needed.

### Mental Model

```
metric.counter("name")    → returns a CounterHandle   → .inc()
metric.histogram("name")  → returns a HistogramHandle → .record(value)
metric.gauge("name")      → returns a GaugeHandle     → .set(value)
```

The `metric.counter()` / `metric.histogram()` / `metric.gauge()` calls
don't create a metric or allocate storage — they return a **handle** that
you call `.inc()`, `.record()`, or `.set()` on. The actual metric is
stored in a global in-process store keyed by name.

### 3.1 Counter

A counter is a **monotonically increasing** value. Use it to count events:
requests, orders, errors, cache hits, etc.

**Create + increment in one line:**

```ryo
metric.counter("app.orders.created").inc()
```

This increments the counter named `"app.orders.created"` by 1.

**Increment by a specific amount:**

```ryo
metric.counter("app.items.sold").inc(5)
```

**Increment with labels:**

```ryo
metric.counter("app.orders.rejected").inc({ reason: "invalid_qty" })
```

This creates a counter with the key `app.orders.rejected{reason=invalid_qty}`.
The amount defaults to 1 when you pass a map (labels).

**Increment by amount + labels:**

```ryo
metric.counter("app.items.sold").inc(3, { category: "widgets" })
```

**Store the handle for reuse:**

```ryo
let orders = metric.counter("app.orders.created")
orders.inc()
orders.inc()
orders.inc()
// counter is now 3
```

**Return value:** `.inc()` returns the new counter value as a number.

```ryo
let total = metric.counter("app.requests").inc()
// total == 1 on first call, 2 on second, etc.
```

#### `.inc()` Argument Overloads

| Call                       | amount | labels          | Key stored          |
| -------------------------- | ------ | --------------- | ------------------- |
| `.inc()`                   | 1      | none            | `"app.x"`           |
| `.inc(5)`                  | 5      | none            | `"app.x"`           |
| `.inc({ env: "prod" })`    | 1      | `{env: "prod"}` | `"app.x{env=prod}"` |
| `.inc(5, { env: "prod" })` | 5      | `{env: "prod"}` | `"app.x{env=prod}"` |

### 3.2 Histogram

A histogram records a **distribution of values**. Use it for latencies,
response sizes, queue depths, monetary amounts — anything where you care
about min/max/avg/count, not just a running total.

**Record a value:**

```ryo
metric.histogram("app.request.duration_ms").record(42.5)
```

**Record with labels:**

```ryo
metric.histogram("app.orders.value").record(order.total, { item: body.item })
```

This creates a histogram with the key `app.orders.value{item=widget}`.

**What it stores:** Every `.record(value)` call appends the value to an
in-memory list. When you read it back via `metrics_snapshot()`, you get:

```json
{
  "app.orders.value{item=widget}": {
    "count": 3,
    "sum": 89.97,
    "min": 9.99,
    "max": 49.99,
    "avg": 29.99
  }
}
```

**Store the handle for reuse:**

```ryo
let latency = metric.histogram("app.db.query_ms")
latency.record(12.3)
latency.record(45.6)
latency.record(7.8)
```

#### `.record()` Arguments

| Call                         | Description                                    |
| ---------------------------- | ---------------------------------------------- |
| `.record(value)`             | Record a numeric value                         |
| `.record(value, { labels })` | Record with labels (creates a separate series) |

### 3.3 Gauge

A gauge is a value that can go **up or down**. Use it for current state:
active connections, queue size, memory usage, temperature, inventory levels.

**Set a value:**

```ryo
metric.gauge("app.connections.active").set(42)
```

**Set with labels:**

```ryo
metric.gauge("app.cache.size").set(1024, { region: "us-east" })
```

**Each `.set()` replaces the previous value** — unlike counters which
accumulate and histograms which append.

**Store the handle for reuse:**

```ryo
let active = metric.gauge("app.workers.active")
active.set(5)
// later...
active.set(3)
// gauge is now 3, not 8
```

#### `.set()` Arguments

| Call                      | Description                  |
| ------------------------- | ---------------------------- |
| `.set(value)`             | Set gauge to a numeric value |
| `.set(value, { labels })` | Set with labels              |

### 3.4 Labels

Labels create **separate time series** under the same metric name.
These are two distinct counters stored independently:

```ryo
metric.counter("http.errors").inc({ status: "404" })  // key: http.errors{status=404}
metric.counter("http.errors").inc({ status: "500" })  // key: http.errors{status=500}
```

Label maps are sorted alphabetically by key, so these produce the same key:

```ryo
metric.counter("x").inc({ b: "2", a: "1" })  // key: x{a=1,b=2}
metric.counter("x").inc({ a: "1", b: "2" })  // key: x{a=1,b=2}
```

### 3.5 Naming Conventions

Follow OpenTelemetry naming conventions:

```
<namespace>.<entity>.<metric_name>
```

Examples:
- `app.orders.created` — counter of orders created
- `app.orders.value` — histogram of order monetary values
- `app.http.request_duration_ms` — histogram of latencies
- `app.cache.hit_count` — counter of cache hits
- `app.connections.active` — gauge of current connections
- `app.inventory.stock_level` — gauge of items in stock

### 3.6 Counter vs Histogram vs Gauge — When to Use What

| Question                  | Use                                                              |
| ------------------------- | ---------------------------------------------------------------- |
| "How many X happened?"    | **Counter** — `metric.counter("app.x").inc()`                    |
| "How long did X take?"    | **Histogram** — `metric.histogram("app.x_ms").record(duration)`  |
| "How much does X cost?"   | **Histogram** — `metric.histogram("app.x_value").record(amount)` |
| "What is the current X?"  | **Gauge** — `metric.gauge("app.x_active").set(count)`            |
| "How big is X right now?" | **Gauge** — `metric.gauge("app.x_size").set(bytes)`              |

**Rule of thumb:**
- If it only goes up → **counter**
- If it goes up and down → **gauge**
- If you need min/max/avg/percentiles → **histogram**

### 3.7 Complete Metrics Example

```ryo
server {
  telemetry {
    service_name: "shop-api"
    exporter: console()
  }

  post "/api/orders" body: OrderBody {
    // Count every order attempt
    metric.counter("shop.orders.attempted").inc()

    if body.qty <= 0 {
      // Count rejections by reason
      metric.counter("shop.orders.rejected").inc({ reason: "bad_qty" })
      return json({ error: "Invalid quantity" }, 400)
    }

    let total = body.qty * body.price

    // Record order value distribution
    metric.histogram("shop.orders.value_usd").record(total, { item: body.item })

    // Record processing time
    let result = trace "Build Order" {
      create_order(body)
    }

    // Track current pending orders
    metric.gauge("shop.orders.pending").set(state.pending_count)

    // Count successful orders
    metric.counter("shop.orders.created").inc()

    return json({ data: result }, 201)
  }

  // Expose all metrics as JSON
  get "/metrics" {
    return json(metrics_snapshot())
  }
}
```

After a few requests, `GET /metrics` returns:

```json
{
  "counters": {
    "shop.orders.attempted": 5,
    "shop.orders.created": 3,
    "shop.orders.rejected{reason=bad_qty}": 2,
    "ryo.http.server.request_count{method=post,route=/api/orders,status=201}": 3,
    "ryo.http.server.request_count{method=post,route=/api/orders,status=400}": 2
  },
  "histograms": {
    "shop.orders.value_usd{item=widget}": {
      "count": 3, "sum": 89.97, "min": 9.99, "max": 49.99, "avg": 29.99
    },
    "ryo.http.server.request_duration_ms{method=post,route=/api/orders,status=201}": {
      "count": 3, "sum": 1.23, "min": 0.35, "max": 0.52, "avg": 0.41
    }
  },
  "gauges": {
    "shop.orders.pending": 3
  }
}
```

---

## 4. Logging

Structured logging with automatic trace correlation. No imports needed.

### Syntax

```ryo
log.info("message", { key: value })
log.warn("message", { key: value })
log.error("message", { key: value })
log.debug("message", { key: value })
```

The second argument (context map) is optional:

```ryo
log.info("Server started")
log.info("User created", { user_id: 42, role: "admin" })
```

### Output

Logs print to stdout with color-coded levels:

```
  [INFO] Server started
  [INFO] User created {user_id=42, role=admin}
```

When inside a server with `telemetry {}`, the trace_id is auto-injected:

```
  [INFO] User created {user_id=42, role=admin} [trace_id=a1b2c3d4e5f6...]
```

### Log Levels

| Method           | Color  | Use for                                                |
| ---------------- | ------ | ------------------------------------------------------ |
| `log.debug(msg)` | Cyan   | Development diagnostics, variable dumps                |
| `log.info(msg)`  | Green  | Normal operations: startup, requests, state changes    |
| `log.warn(msg)`  | Yellow | Recoverable problems: retries, fallbacks, deprecations |
| `log.error(msg)` | Red    | Failures: exceptions, timeouts, invalid state          |

### File Output

When `telemetry {}` has a console exporter with a file, logs are also
written as structured JSON:

```json
{"timestamp":"2026-04-15T10:30:00.123Z","level":"INFO","message":"User created","trace_id":"a1b2c3d4...","user_id":42,"role":"admin"}
```

---

## 5. Metrics Snapshot

```ryo
import { metrics_snapshot } from "std/telemetry"
```

Returns the entire in-process metrics store as a map with three keys:

```ryo
let snap = metrics_snapshot()
// snap.counters   → { "name": value, ... }
// snap.gauges     → { "name": value, ... }
// snap.histograms → { "name": { count, sum, min, max, avg }, ... }
```

This is the only telemetry API that requires an import. Use it to build
a `/metrics` endpoint:

```ryo
get "/metrics" {
  return json(metrics_snapshot())
}
```

---

## 6. Behavior Without Telemetry

All APIs work without a `telemetry {}` block. Nothing crashes. Nothing errors.

| API                           | Without `telemetry {}`                                                                  | With `telemetry {}`                                      |
| ----------------------------- | --------------------------------------------------------------------------------------- | -------------------------------------------------------- |
| `trace "Name" { body }`       | Body runs, result returned. Span created in memory but never exported.                  | Same + span appears in trace tree + exported to backend. |
| `trace.set_attribute(...)`    | Silent no-op outside trace blocks. Memory-only inside them.                             | Same + exported with the span.                           |
| `metric.counter().inc()`      | Value accumulated in global store. No console output. `metrics_snapshot()` still works. | Same + printed to console sink.                          |
| `metric.histogram().record()` | Same as counter — stored, not printed.                                                  | Same + printed.                                          |
| `metric.gauge().set()`        | Same.                                                                                   | Same + printed.                                          |
| `log.info(...)`               | **Always prints to stdout.** No trace_id. No file write.                                | Same + trace_id injected + written to file.              |
| `metrics_snapshot()`          | Returns all stored metrics.                                                             | Same.                                                    |

**Performance:** Without `telemetry {}`, auto-instrumentation adds one
boolean check per request (~0ns). Manual APIs have the same cost either way —
the only difference is whether console output happens.

---

## 7. Exporters

### Console

```ryo
exporter: console()                                // stdout only
exporter: console({ file: "/tmp/traces.log" })     // stdout + file
```

### OTLP (HTTP)

```ryo
exporter: otlp("http://localhost:4318")

// With options:
exporter: otlp({
  endpoint: "http://localhost:4318"
  headers: { "Authorization": "Bearer tok_123" }
  timeout_ms: 5000
  batch_size: 100
  flush_interval_ms: 1000
  compression: "gzip"
})
```

### OTLP (gRPC)

```ryo
exporter: otlp_grpc("http://localhost:4317")
```

### Prometheus

```ryo
exporter: prometheus({ port: 9090 })
```

Starts a `/metrics` HTTP endpoint on the specified port in Prometheus
exposition format.

### Per-Signal Exporters

Send traces, metrics, and logs to different backends:

```ryo
telemetry {
  service_name: "my-api"
  exporter: console()

  traces:  otlp("http://tempo:4318")
  metrics: prometheus({ port: 9090 })
  logs:    otlp("http://loki:4318")
}
```

---

## 8. Full Example

```ryo
import { metrics_snapshot } from "std/telemetry"

type OrderBody { item: string, qty: number }

server {
  state {
    orders = []
  }

  telemetry {
    service_name: "shop-api"
    exporter: console({ file: "/tmp/shop.log" })
    resource: {
      "service.version": "2.0.0"
      "deployment.environment": "staging"
    }
  }

  // Simple: just log
  get "/health" {
    log.info("Health check", { uptime_ms: clock() })
    return json({ status: "ok" })
  }

  // Counter + log
  get "/api/products" {
    metric.counter("shop.products.listed").inc()
    log.info("Products listed")
    return json({ data: get_products() })
  }

  // Trace block + attributes + events + status
  get "/api/products/{id}" {
    let product = trace "Product Lookup" {
      trace.set_attribute("product_id", id)

      let p = find_product(id)
      if p == null {
        trace.set_status("error", "Not found")
        trace.add_event("product_miss", { id: id })
        log.warn("Product not found", { id: id })
      } else {
        trace.set_status("ok")
        trace.add_event("product_hit", { name: p.name })
      }
      p
    }

    if product == null {
      return json({ error: "Not found" }, 404)
    }
    return json({ data: product })
  }

  // Nested traces + all metric types
  post "/api/orders" body: OrderBody {
    let result = trace "Process Order" {

      let ok = trace "Validate" {
        body.qty > 0
      }

      if ok == false {
        trace.set_status("error", "Validation failed")
        metric.counter("shop.orders.rejected").inc({ reason: "bad_qty" })
        log.error("Order rejected", { item: body.item, qty: body.qty })
        json({ error: "Invalid quantity" }, 400)
      } else {
        let order = trace "Build" {
          trace.set_attribute("item", body.item)
          trace.set_attribute("qty", body.qty)
          { id: state.orders.len() + 1, item: body.item, qty: body.qty }
        }

        metric.counter("shop.orders.created").inc()
        metric.histogram("shop.orders.qty").record(body.qty, { item: body.item })
        metric.gauge("shop.orders.total").set(state.orders.len() + 1)

        log.info("Order created", { id: order.id })
        json({ data: order }, 201)
      }
    }

    return result
  }

  // Expose metrics
  get "/metrics" {
    return json(metrics_snapshot())
  }
}
```
