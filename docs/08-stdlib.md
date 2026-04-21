# Ryo Standard Library Reference

Built-in functions, value methods, service APIs, and stdlib modules.

Imports from `std/*` are resolved at parse time. Config-service APIs (`database.*`, `cache.*`, etc.) are available once the corresponding `config` block is declared — see [Config Services](15-config-services.md).

---

## Global Functions

### I/O

| Function | Signature                   | Description                                                        |
| -------- | --------------------------- | ------------------------------------------------------------------ |
| `print`  | `print(value...)` → `null`  | Prints values to stdout, space-separated, with a trailing newline. |
| `dprint` | `dprint(value...)` → `null` | Debug-prints values (shows internal representation).               |

### Type Conversion

| Function    | Signature                | Description                                             |
| ----------- | ------------------------ | ------------------------------------------------------- |
| `to_number` | `to_number(str)` → `num` | Parses a string into a number. Errors on invalid input. |
| `bytes`     | `bytes(value)` → `bytes` | Coerces `str` / `list` / `num` / `bytes` into a bytes value. |

### Timing

| Function | Signature            | Description                                             |
| -------- | -------------------- | ------------------------------------------------------- |
| `clock`  | `clock()` → `num`    | Returns the current UNIX epoch time in seconds (float). |
| `sleep`  | `sleep(ms)` → `null` | Sleeps for `ms` milliseconds.                           |

### Collections

| Function | Signature                                 | Description                             |
| -------- | ----------------------------------------- | --------------------------------------- |
| `range`  | `range(end)` / `range(start, end)` / `range(start, end, step)` | Generates a list of integers. |

### HTTP Responses

| Function   | Signature                          | Description                                         |
| ---------- | ---------------------------------- | --------------------------------------------------- |
| `text`     | `text(str, status?)` → `Response`  | Plain-text HTTP response.                           |
| `json`     | `json(value, status?)` → `Response`| JSON-serialized response. Streams `LazyStream` chunked. |
| `redirect` | `redirect(url, status?)` → `Response` | 302 by default; pass 301 for permanent.           |
| `file`     | `file(path)` → `Response`          | Serves a file with MIME detection.                  |
| `raw`      | `raw(str)` → `Html`                | Wraps a string as trusted HTML (bypasses escape).   |

### Config / Secrets

| Function | Signature                        | Description                                                |
| -------- | -------------------------------- | ---------------------------------------------------------- |
| `env`    | `env(key, default?)` → `str`     | Reads an environment variable with an optional fallback.   |
| `secret` | `secret(key)` → `str`            | Reads a secret (currently aliases `env`; future: vault).   |

### Runtime / Diagnostics

| Function        | Signature                  | Description                                             |
| --------------- | -------------------------- | ------------------------------------------------------- |
| `gc`            | `gc()` → `num`             | Run the cycle collector; returns # of freed containers. |
| `gc_count`      | `gc_count()` → `num`       | Number of tracked containers.                           |
| `cpu_times`     | `cpu_times()` → `map`      | Per-CPU busy/idle time.                                 |
| `cpu_usage`     | `cpu_usage()` → `num`      | Overall CPU % (0–100).                                  |
| `memory_usage`  | `memory_usage()` → `map`   | Resident / virtual memory stats.                        |

---

## Pipeline Builtins

Work on **lists**, **streams**, and **lazy streams**. Chain with `|>`.

| Function  | Signature                                 | Description                                                     |
| --------- | ----------------------------------------- | --------------------------------------------------------------- |
| `map`     | `map(source, fn)`                         | Transforms each element. Eager on lists, lazy on streams.        |
| `filter`  | `filter(source, fn)`                      | Keeps elements where `fn` is truthy. Always lazy.                |
| `reduce`  | `reduce(source, fn, init)`                | Folds to a single value.                                         |
| `collect` | `collect(source)`                         | Materializes a lazy stream into a list.                          |
| `take`    | `take(source, n)`                         | First `n` elements.                                              |
| `sum`     | `sum(source)` → `num`                     | Sums numeric elements.                                           |
| `count`   | `count(source)` → `num`                   | Number of elements.                                              |
| `each`    | `each(source, fn)` → `null`               | Side effects; returns null.                                      |
| `sort`    | `sort(source)` / `sort(source, fn)`       | Sorted list (natural or via comparator).                         |
| `exists`  | `exists(source, fn)` → `bool`             | True if any element matches.                                     |
| `last`    | `last(source)` → `value \| null`          | Last element of a finite source.                                 |

---

## Value Methods

### String Methods

| Method        | Signature                           | Description                                  |
| ------------- | ----------------------------------- | -------------------------------------------- |
| `len`         | `str.len()` → `num`                 | Character count.                             |
| `is_empty`    | `str.is_empty()` → `bool`           |                                              |
| `contains`    | `str.contains(sub)` → `bool`        |                                              |
| `starts_with` | `str.starts_with(prefix)` → `bool`  |                                              |
| `ends_with`   | `str.ends_with(suffix)` → `bool`    |                                              |
| `trim`        | `str.trim()` → `str`                |                                              |
| `to_upper`    | `str.to_upper()` → `str`            |                                              |
| `to_lower`    | `str.to_lower()` → `str`            |                                              |
| `split`       | `str.split(delim)` → `[str]`        |                                              |
| `replace`     | `str.replace(from, to)` → `str`     |                                              |
| `repeat`      | `str.repeat(n)` → `str`             |                                              |
| `slice`       | `str.slice(start, end?)` → `str`    | Character indices.                           |
| `index_of`    | `str.index_of(sub)` → `num \| null` |                                              |
| `to_int`      | `str.to_int()` → `num`              |                                              |
| `to_float`    | `str.to_float()` → `num`            |                                              |
| `chars`       | `str.chars()` → `[str]`             |                                              |

### List Methods

| Method     | Signature                              | Description                                               |
| ---------- | -------------------------------------- | --------------------------------------------------------- |
| `len`      | `list.len()` → `num`                   |                                                           |
| `is_empty` | `list.is_empty()` → `bool`             |                                                           |
| `first`    | `list.first()` → `value \| null`       |                                                           |
| `last`     | `list.last()` → `value \| null`        |                                                           |
| `contains` | `list.contains(value)` → `bool`        |                                                           |
| `reverse`  | `list.reverse()` → `[value]`           | Returns a new list.                                       |
| `slice`    | `list.slice(start, end?)` → `[value]`  |                                                           |
| `join`     | `list.join(sep)` → `str`               |                                                           |
| `index_of` | `list.index_of(value)` → `num \| null` |                                                           |
| `flat`     | `list.flat()` → `[value]`              | Flattens one level.                                       |
| `push`     | `list.push(value)` → `null`            | **Mutating.**                                             |
| `set`      | `list.set(index, value)` → `null`      | **Mutating.**                                             |

### Map Methods

| Method     | Signature                              | Description                                    |
| ---------- | -------------------------------------- | ---------------------------------------------- |
| `len`      | `map.len()` → `num`                    |                                                |
| `is_empty` | `map.is_empty()` → `bool`              |                                                |
| `keys`     | `map.keys()` → `[str]`                 |                                                |
| `values`   | `map.values()` → `[value]`             |                                                |
| `has`      | `map.has(key)` → `bool`                |                                                |
| `get_key`  | `map.get_key(key, default?)` → `value` |                                                |
| `entries`  | `map.entries()` → `[[key, value]]`     |                                                |
| `insert`   | `map.insert(key, value)` → `map`       | **Mutating.**                                  |

### Number Methods

| Method   | Signature              | Description                |
| -------- | ---------------------- | -------------------------- |
| `abs`    | `num.abs()` → `num`    |                            |
| `floor`  | `num.floor()` → `num`  |                            |
| `ceil`   | `num.ceil()` → `num`   |                            |
| `round`  | `num.round()` → `num`  |                            |
| `to_str` | `num.to_str()` → `str` |                            |

### Bytes Methods

| Method        | Signature                         | Description                                |
| ------------- | --------------------------------- | ------------------------------------------ |
| `len`         | `b.len()` → `num`                 |                                            |
| `to_hex`      | `b.to_hex()` → `str`              | Hex-encodes the buffer.                    |
| `to_str`      | `b.to_str()` → `str`              | Interprets as UTF-8 string.                |
| `slice`       | `b.slice(start, end?)` → `bytes`  | Byte indices.                              |
| `concat`      | `b.concat(other)` → `bytes`       | New concatenated buffer.                   |
| `starts_with` | `b.starts_with(prefix)` → `bool`  |                                            |

---

## `std/*` Modules

### `std/math`

```ryo
import { sqrt, pow, abs, floor, ceil, round,
         sin, cos, tan, to_radians, log,
         min, max, clamp, hypot, lerp, sign,
         random, is_nan, PI, E } from "std/math"
```

### `std/crypto`

```ryo
import { sha1, sha256, sha512,
         hmac_sha256, hmac_sha512,
         constant_eq } from "std/crypto"
```

Constant-time comparison protects against timing side-channels — use `constant_eq` over `==` for secrets.

### `std/hash`

```ryo
import { bcrypt_hash, bcrypt_verify,
         argon2_hash, argon2_verify } from "std/hash"
```

### `std/encoding`

```ryo
import { b64_encode, b64_decode,
         b64url_encode, b64url_decode,
         hex_encode, hex_decode,
         jwt_sign, jwt_verify, jwt_decode } from "std/encoding"
```

`jwt_sign({ sub: "u42" }, "secret", 3600)` signs a compact JWT valid for 3600 seconds (HS256).

### `std/bytes`

```ryo
import bytes from "std/bytes"
let buf = bytes([0x48, 0x69]) // "Hi"
```

### `std/file`

```ryo
import { read, write, read_bytes, write_bytes,
         remove, exists, mkdir, rmdir, ls, stat } from "std/file"
```

### `std/net/tcp`

```ryo
import { connect, listen } from "std/net/tcp"

let conn = connect("localhost", 9000)
conn.send("STATUS\n")
let reply = conn.incoming.first()
```

### `std/db/sqlite`

```ryo
import { open } from "std/db/sqlite"

let db = open(":memory:")
db.exec("CREATE TABLE users (id INTEGER PRIMARY KEY, name TEXT)", [])
db.exec("INSERT INTO users(name) VALUES(?)", ["Alice"])
let rows = db.query("SELECT * FROM users", [])
```

Prefer `config database { ... }` for production — it gives pooling and reconnection. Direct `open(...)` is fine for tests and scripts.

### `std/telemetry`

```ryo
import { start, end, set_attribute, add_event, set_status,
         counter, histogram, gauge,
         debug, info, warn, error, console } from "std/telemetry"
```

See [Telemetry](14-telemetry.md).

---

## Service APIs (from `config` blocks)

These become available once the corresponding `config` block is declared.

### database

```ryo
config database { driver: "sqlite", path: ":memory:" }

database.execute("CREATE TABLE t (id INT)", [])
database.query("SELECT * FROM t WHERE id = ?", [1])
database.transaction(() => { ... })      // future
```

Named: `database.reports.query(...)`. See [Config Services](15-config-services.md).

### cache

```ryo
config cache { driver: "memory", max_size: 1000 }

cache.set(key, value, ttl_ms?)
cache.get(key)                // value | null
cache.has(key)                // bool
cache.delete(key)
cache.keys()
```

### queue

```ryo
config queue { driver: "memory" }

queue.publish(topic, payload)
queue.pop(topic)              // payload | null
queue.count(topic)            // num
```

### storage

```ryo
config storage { driver: "local", path: "./storage" }

storage.read(path)
storage.write(path, content)
storage.exists(path)
storage.delete(path)
```

### mail

```ryo
config mail {
  from: "noreply@example.com"
  transport: "memory"
}

mail.send({ to, subject, text, html? })
mail.billing.send({ ... })    // named mailer
```

See [Mail Service](17-mail-service.md).

---

## Language Built-ins (Keywords / Constructs)

These are not functions but language constructs:

| Construct                                                 | Description                                                              |
| --------------------------------------------------------- | ------------------------------------------------------------------------ |
| `server { ... }`                                          | HTTP server with routes, state, lifecycle hooks.                         |
| `get / post / put / patch / delete / head / options`      | HTTP route declarations.                                                 |
| `ws "/path" (ctx) { on open; on text(msg); ... }`         | WebSocket route.                                                         |
| `get sse "/path" heartbeat Ns events: E { ... }`          | SSE route.                                                               |
| `static "/dir"`                                           | Static file serving.                                                     |
| `with { timeout, max_body, cors, csrf, auth, headers, middleware }` | Per-route config block.                                      |
| `middleware Name(req) { next() }`                         | Named middleware.                                                        |
| `provide Name { ... }`                                    | Provider / DI extractor.                                                 |
| `group "/prefix" { use ...; ... }`                        | Scoped route group with inherited middleware.                            |
| `event Name { ...; on (e) { } on (e) where ... }`         | Event declaration with inline handlers.                                  |
| `emit EventName { ... }`                                  | Fire an event (async in server, sync elsewhere).                         |
| `schedule { every Ns => emit ...; cron "…" => emit ... }` | Time-driven triggers.                                                    |
| `store Name { let; query ...; action ... }`               | In-memory stateful store.                                                |
| `resource name { start { } stop(v) { } }`                 | Startup/shutdown-scoped resource.                                        |
| `on start / listening / shutdown / drained / stop / reload / error` | Server lifecycle hooks.                                         |
| `config <kind> [<name>] { ... }`                          | Backing-service declaration.                                             |
| `client Name { base: "..."; get foo("/path") { } }`       | Typed HTTP client.                                                       |
| `interface Name { method() -> T }`                        | Interface with optional default methods.                                 |
| `type T { field: Type }`                                  | Typed record for validation.                                             |
| `struct T { field: Type }`                                | Named data type with fields, methods, optional ORM `model { }`.          |
| `test "name" { assert ... }`                              | Test case.                                                               |
| `fixture Name { ... }`                                    | Reusable test data block.                                                |
| `html { }` / `stream { }` / `parallel { }` / `parallel(...)` | Block expressions.                                                   |
| `match value { ... }`                                     | Pattern matching.                                                        |
| `memo fn name(...) { ... }`                               | Memoized function.                                                       |
| `trace "name" { ... }`                                    | Observability span.                                                      |
| `sh$"cmd {var}"` / `shell { ... }`                        | Shell command execution.                                                 |
| `defer { cleanup }`                                       | Runs on scope exit.                                                      |
| `throw value`                                             | Throws a value catchable by `catch`.                                     |
