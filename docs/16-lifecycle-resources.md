# Lifecycle & Resources

Servers live longer than a single request. Ryo exposes two primitives for long-lived work: **lifecycle hooks** inside `server { }` react to server-level transitions, and top-level **`resource` blocks** own a value that is constructed at startup and torn down on shutdown.

---

## Lifecycle Hooks

Inside a `server { }` block, `on <event> { }` handlers react to server transitions. They run on the main runtime thread and block the transition until they return.

```ryo
server {
  on start {
    print("server: starting")
  }

  on listening(info) {
    print($"listening on {info.addr} (workers={info.workers}, pid={info.pid})")
  }

  on shutdown(ctx) {
    print($"shutdown: reason={ctx.reason}")
  }

  on drained(ctx) {
    print($"drained: cleanly={ctx.cleanly}")
  }

  on stop {
    print("goodbye")
  }
}
```

### Events

| Event                  | Fires when                                                                  | Context fields                     |
| ---------------------- | --------------------------------------------------------------------------- | ---------------------------------- |
| `on start`             | Before the listener binds. Use for static init that can block startup.       | —                                  |
| `on listening(info)`   | After the TCP listener is bound.                                             | `addr`, `workers`, `pid`           |
| `on reload`            | On a SIGHUP (or platform equivalent) — hot-reload hook.                      | —                                  |
| `on shutdown(ctx)`     | When SIGTERM/SIGINT is received; before workers drain.                       | `reason` (`"signal"`, `"error"`, …)|
| `on drained(ctx)`      | After all in-flight requests have completed or timed out.                    | `cleanly` (bool)                   |
| `on stop`              | Last hook before the process exits.                                          | —                                  |
| `on error(e)`          | Any unhandled runtime error that escapes a route.                            | `message`, `code`, `stack`         |

All hooks except `on listening` are optional. Omit any you don't need.

### Ordering

```
on start  →  on listening  →  [requests]  →  on shutdown  →  on drained  →  on stop
```

`on reload` and `on error` fire independently and do not interrupt the main flow.

---

## Resources

A `resource` owns a value across the server's lifetime. Its `start { }` block runs once, and its return value is stored globally. `stop(v) { }` runs during shutdown — use it for cleanup.

```ryo
resource demo_resource {
  start {
    print("resource demo_resource: started")
    return { status: "open", name: "demo" }
  }

  stop(conn) {
    print($"resource demo_resource: stopping (name={conn.name})")
  }
}

server {
  get "/status" {
    return json({ resource_status: demo_resource.status })
  }
}
```

- The value returned by `start { }` is **read-only** from route handlers. Mutating it (`demo_resource.status = "new"`) raises a runtime error.
- Resources are evaluated in declaration order; `stop` blocks run in reverse order on shutdown.
- Multiple resources are independent — each is accessible by its declared name.

### When to use a resource vs. a config

| Use case                                 | Pick        |
| ---------------------------------------- | ----------- |
| DB / cache / queue / mail / storage       | `config`    |
| Custom process-wide value (auth key, ML model, file handle, WS state) | `resource` |
| One-shot startup work with cleanup        | `resource`  |

`config` integrates with drivers and service APIs; `resource` is a lower-level escape hatch for anything not covered by a driver.

### Lifecycle + resource example

```ryo
resource metrics_writer {
  start {
    let handle = open_metrics_file("/var/log/ryo.metrics")
    return handle
  }
  stop(h) {
    h.flush()
    h.close()
  }
}

server {
  on listening(info) {
    metrics_writer.write($"startup pid={info.pid}\n")
  }

  on drained(ctx) {
    metrics_writer.write($"shutdown cleanly={ctx.cleanly}\n")
  }
}
```

---

## Related docs

- [Config Services](15-config-services.md)
- [Telemetry](14-telemetry.md)
- [`ryo_test_files/lifecycle_test.ryo`](../ryo_test_files/lifecycle_test.ryo)
