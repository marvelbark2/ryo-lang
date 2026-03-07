# Standard Library Design Roadmap

**Ryo — A Coherent Standard Library from Core to Ecosystem**

---

## 1. Design Philosophy

### 1.1 The Standard Library Problem

Every language faces the same dilemma: too little stdlib and developers reinvent everything; too much stdlib and the core language balloons with unmaintainable code.

Ryo's answer:

> **The standard library contains exactly what every non-trivial web application needs and nothing else. Everything else is a package.**

### 1.2 Built-in vs Standard Library vs Package

| Layer                | Definition                           | Examples                                                  |
| -------------------- | ------------------------------------ | --------------------------------------------------------- |
| **Built-in**         | Always available, no import needed   | `print`, `range`, `json`, `text`, `html`, `map`, `filter` |
| **Standard library** | Ships with Ryo, requires `import`    | `std/fs`, `std/json`, `std/log`, `std/db/sqlite`          |
| **Package**          | Third-party, installed via `ryo add` | `ryo-auth`, `ryo-email`, `ryo-stripe`                     |

The rule: if you need `import` to use it, it can be in stdlib or a package. If 80%+ of web apps need it, it's stdlib. Otherwise it's a package.

### 1.3 Stability Tiers

| Tier         | Meaning                  | Breaking changes in 1.x? |
| ------------ | ------------------------ | ------------------------ |
| `stable`     | Frozen at 1.0            | Never                    |
| `preview`    | Available but may change | Yes, with notice         |
| `deprecated` | Will be removed          | In 2.0                   |

---

## 2. Built-in Functions (Always Available)

These require no import and are available in every `.ryo` file.

### 2.1 I/O

| Function           | Signature | Status              |
| ------------------ | --------- | ------------------- |
| `print(value...)`  | `→ null`  | ✅ stable            |
| `dprint(value...)` | `→ null`  | ✅ stable            |
| `eprint(value...)` | `→ null`  | 0.2 (stderr output) |

### 2.2 Type Conversion

| Function         | Signature       | Status   |
| ---------------- | --------------- | -------- |
| `to_number(str)` | `→ num \| null` | ✅ stable |
| `to_string(val)` | `→ str`         | 0.2      |
| `to_bool(val)`   | `→ bool`        | 0.2      |
| `typeof(val)`    | `→ str`         | 0.3      |
| `is_null(val)`   | `→ bool`        | 0.2      |

### 2.3 Collections

| Function                  | Signature              | Status   |
| ------------------------- | ---------------------- | -------- |
| `range(end)`              | `→ [int]`              | ✅ stable |
| `range(start, end)`       | `→ [int]`              | ✅ stable |
| `range(start, end, step)` | `→ [int]`              | ✅ stable |
| `keys(obj)`               | `→ [str]`              | 0.2      |
| `values(obj)`             | `→ [value]`            | 0.2      |
| `entries(obj)`            | `→ [[str, value]]`     | 0.2      |
| `zip(a, b)`               | `→ [[a, b]]`           | 0.3      |
| `flatten(arr, depth?)`    | `→ [value]`            | 0.3      |
| `group_by(arr, fn)`       | `→ { [key]: [value] }` | 0.4      |

### 2.4 Pipeline / Stream (Already built-in)

| Function                   | Status   |
| -------------------------- | -------- |
| `map(source, fn)`          | ✅ stable |
| `filter(source, fn)`       | ✅ stable |
| `reduce(source, fn, init)` | ✅ stable |
| `collect(source)`          | ✅ stable |
| `take(source, n)`          | ✅ stable |
| `sum(source)`              | ✅ stable |
| `count(source)`            | ✅ stable |
| `each(source, fn)`         | ✅ stable |
| `first(source)`            | 0.2      |
| `last(source)`             | 0.2      |
| `any(source, fn)`          | 0.2      |
| `all(source, fn)`          | 0.2      |
| `none(source, fn)`         | 0.2      |
| `flat_map(source, fn)`     | 0.3      |
| `sort_by(source, fn)`      | 0.3      |
| `unique(source)`           | 0.3      |
| `chunk(source, size)`      | 0.3      |
| `window(source, size)`     | 0.4      |
| `zip_with(a, b, fn)`       | 0.4      |

### 2.5 Math

| Function                            | Status                        |
| ----------------------------------- | ----------------------------- |
| `abs(n)`                            | 0.2                           |
| `floor(n)` / `ceil(n)` / `round(n)` | 0.2                           |
| `min(a, b)` / `max(a, b)`           | 0.2                           |
| `sqrt(n)` / `pow(base, exp)`        | 0.2                           |
| `log(n)` / `log2(n)` / `log10(n)`   | 0.3                           |
| `sin(n)` / `cos(n)` / `tan(n)`      | 0.3                           |
| `random()`                          | 0.2 — returns float in [0, 1) |
| `random_int(min, max)`              | 0.2                           |

### 2.6 HTTP Responses (Already built-in)

| Function               | Status                  |
| ---------------------- | ----------------------- |
| `json(value, status?)` | 0.2 — status code param |
| `text(str, status?)`   | 0.2 — status code param |
| `html(block, status?)` | ✅ stable                |
| `redirect(url, code?)` | 0.2                     |
| `file(path)`           | 0.3                     |
| `raw(str)`             | ✅ stable                |

---

## 3. Standard Library Modules

### 3.1 `std/json` (v0.3)

Full JSON support beyond the built-in `json()` response helper.

```ryo
import { parse, stringify, format } from "std/json"

let data = parse('{"name":"Ada"}')   // → { name: "Ada" }
let str = stringify(data)            // → '{"name":"Ada"}'
let pretty = format(data, 2)         // → pretty-printed with indent 2
```

| Function                         | Signature         | Notes                  |
| -------------------------------- | ----------------- | ---------------------- |
| `parse(str)`                     | `→ value`         | Throws on invalid JSON |
| `parse_safe(str)`                | `→ value \| null` | Returns null on error  |
| `stringify(value)`               | `→ str`           | Compact JSON string    |
| `format(value, indent?)`         | `→ str`           | Pretty-printed JSON    |
| `schema_validate(value, schema)` | `→ bool`          | JSON Schema validation |

**Stability:** `stable` at 1.0

---

### 3.2 `std/fs` (v0.3)

File system access. All functions are async in server context.

```ryo
import { read, write, exists, list, remove, mkdir } from "std/fs"

let content = await read("./data.txt")
await write("./output.txt", content)
let files = await list("./logs")
```

| Function                  | Signature    | Notes                             |
| ------------------------- | ------------ | --------------------------------- |
| `read(path)`              | `→ str`      | Read file as UTF-8 string         |
| `read_bytes(path)`        | `→ bytes`    | Read file as raw bytes            |
| `write(path, data)`       | `→ null`     | Write/overwrite file              |
| `append(path, data)`      | `→ null`     | Append to file                    |
| `exists(path)`            | `→ bool`     | File or directory exists          |
| `remove(path)`            | `→ null`     | Delete file                       |
| `remove_dir(path, opts?)` | `→ null`     | Delete directory (recursive opt)  |
| `list(dir)`               | `→ [str]`    | List directory entries            |
| `list_recursive(dir)`     | `→ [str]`    | Recursive directory walk          |
| `mkdir(path, opts?)`      | `→ null`     | Create directory                  |
| `stat(path)`              | `→ FileStat` | File metadata (size, mtime, etc.) |
| `copy(src, dst)`          | `→ null`     | Copy file                         |
| `move(src, dst)`          | `→ null`     | Move/rename file                  |
| `watch(path, fn)`         | `→ Watcher`  | Watch file/dir for changes        |

**Stability:** `preview` at 0.3, `stable` at 0.8

---

### 3.3 `std/path` (v0.3)

Path manipulation utilities. All functions are synchronous.

```ryo
import { join, basename, dirname, ext, resolve } from "std/path"

let full = join("./data", "users", "list.json")
let base = basename("/var/log/app.log")   // → "app.log"
let dir = dirname("/var/log/app.log")    // → "/var/log"
let e = ext("report.pdf")               // → ".pdf"
```

| Function             | Signature | Notes                           |
| -------------------- | --------- | ------------------------------- |
| `join(...parts)`     | `→ str`   | OS-aware path joining           |
| `basename(path)`     | `→ str`   | File name component             |
| `dirname(path)`      | `→ str`   | Directory component             |
| `ext(path)`          | `→ str`   | Extension including `.`         |
| `resolve(...parts)`  | `→ str`   | Absolute path resolution        |
| `normalize(path)`    | `→ str`   | Eliminate `.` and `..`          |
| `relative(from, to)` | `→ str`   | Relative path between two paths |
| `is_absolute(path)`  | `→ bool`  | Whether path is absolute        |
| `split(path)`        | `→ [str]` | Split into components           |

**Stability:** `stable` at 1.0

---

### 3.4 `std/env` (v0.3)

Environment variable access.

```ryo
import { get, require, all } from "std/env"

let port = get("PORT") ?? "3000"
let secret = require("JWT_SECRET")   // throws if missing
```

| Function          | Signature          | Notes                       |
| ----------------- | ------------------ | --------------------------- |
| `get(key)`        | `→ str \| null`    | Get env var or null         |
| `require(key)`    | `→ str`            | Get env var or throw        |
| `all()`           | `→ { [key]: str }` | All env vars as object      |
| `set(key, value)` | `→ null`           | Set env var (process-level) |

**Stability:** `stable` at 1.0

---

### 3.5 `std/log` (v0.4)

Structured logging.

```ryo
import log from "std/log"

log.info("Server started", { port: 3000 })
log.warn("Slow query", { query: sql, elapsed: 450 })
log.error("Request failed", { path: req.path, error: e.message })
```

| Function               | Signature | Notes                           |
| ---------------------- | --------- | ------------------------------- |
| `log.debug(msg, ctx?)` | `→ null`  | Debug level                     |
| `log.info(msg, ctx?)`  | `→ null`  | Info level                      |
| `log.warn(msg, ctx?)`  | `→ null`  | Warning level                   |
| `log.error(msg, ctx?)` | `→ null`  | Error level                     |
| `log.fatal(msg, ctx?)` | `→ null`  | Fatal — also terminates process |
| `log.set_level(level)` | `→ null`  | Set minimum log level           |
| `log.set_format(fmt)`  | `→ null`  | `"json"` or `"text"`            |
| `log.set_output(dest)` | `→ null`  | File path or `"stdout"`         |

Output format in JSON mode:
```json
{ "level": "info", "msg": "Server started", "ts": "2026-03-07T10:00:00Z", "port": 3000 }
```

**Stability:** `stable` at 1.0

---

### 3.6 `std/crypto` (v0.3)

Cryptographic primitives. Uses platform-native or `ring` crate implementations.

```ryo
import { hash, hmac, compare, random_bytes, base64 } from "std/crypto"

let h = hash("sha256", "hello world")
let mac = hmac("sha256", secret, message)
let ok = compare(received_mac, expected_mac)   // constant-time comparison
```

| Function                           | Signature     | Notes                                   |
| ---------------------------------- | ------------- | --------------------------------------- |
| `hash(algo, input)`                | `→ str (hex)` | Algorithms: sha256, sha512, md5, blake3 |
| `hmac(algo, key, msg)`             | `→ str (hex)` | HMAC computation                        |
| `compare(a, b)`                    | `→ bool`      | Constant-time string comparison         |
| `random_bytes(n)`                  | `→ bytes`     | Cryptographically secure random bytes   |
| `base64.encode(input)`             | `→ str`       | Standard base64                         |
| `base64.decode(str)`               | `→ bytes`     | Standard base64 decode                  |
| `base64url.encode(input)`          | `→ str`       | URL-safe base64                         |
| `derive_key(password, salt, opts)` | `→ bytes`     | PBKDF2 / Argon2                         |

**Stability:** `preview` at 0.3, `stable` at 0.7

---

### 3.7 `std/time` (v0.4)

Date and time utilities.

```ryo
import { now, parse, format, duration, add } from "std/time"

let ts = now()                         // current timestamp (Unix ms)
let dt = parse("2026-01-15", "YYYY-MM-DD")
let str = format(dt, "MMM DD, YYYY")   // → "Jan 15, 2026"
let later = add(dt, duration("7d"))
```

| Function           | Signature    | Notes                           |
| ------------------ | ------------ | ------------------------------- |
| `now()`            | `→ DateTime` | Current UTC timestamp           |
| `parse(str, fmt?)` | `→ DateTime` | Parse date/time string          |
| `format(dt, fmt)`  | `→ str`      | Format DateTime to string       |
| `duration(str)`    | `→ Duration` | Parse `"7d"`, `"2h30m"`, `"1y"` |
| `add(dt, dur)`     | `→ DateTime` | Add duration to DateTime        |
| `sub(dt, dur)`     | `→ DateTime` | Subtract duration               |
| `diff(dt1, dt2)`   | `→ Duration` | Difference between two dates    |
| `before(a, b)`     | `→ bool`     | Is `a` before `b`?              |
| `after(a, b)`      | `→ bool`     | Is `a` after `b`?               |
| `to_unix(dt)`      | `→ int`      | Unix timestamp in seconds       |
| `from_unix(ts)`    | `→ DateTime` | DateTime from Unix timestamp    |
| `to_iso(dt)`       | `→ str`      | ISO 8601 string                 |
| `timezone(dt, tz)` | `→ DateTime` | Convert timezone                |

**Stability:** `preview` at 0.4, `stable` at 0.8

---

### 3.8 `std/db/sqlite` (v0.1, upgraded across versions)

SQLite database access.

```ryo
import { open } from "std/db/sqlite"

let db = open("./app.db")
db.exec("CREATE TABLE IF NOT EXISTS users (...)", [])
let users = db.query("SELECT * FROM users WHERE active = ?", [true])
```

| Function                    | Signature                      | Notes                    |
| --------------------------- | ------------------------------ | ------------------------ |
| `open(path)`                | `→ Database`                   | Open/create SQLite file  |
| `db.exec(sql, params)`      | `→ { rows_affected, last_id }` | Execute non-query SQL    |
| `db.query(sql, params)`     | `→ [row]`                      | Query returning rows     |
| `db.query_one(sql, params)` | `→ row \| null`                | Query returning one row  |
| `db.transaction(fn)`        | `→ value`                      | Atomic transaction block |
| `db.close()`                | `→ null`                       | Close connection         |
| `db.prepare(sql)`           | `→ Statement`                  | Prepared statement       |

**Stability:** `preview` at 0.1, `stable` at 0.7

---

### 3.9 `std/db/postgres` (v0.4)

PostgreSQL database access via async driver.

```ryo
import { pool } from "std/db/postgres"

let db = pool("postgresql://user:pass@localhost/app", { max: 20 })
let users = await db.query("SELECT * FROM users WHERE id = $1", [id])
```

| Function                    | Signature        | Notes                  |
| --------------------------- | ---------------- | ---------------------- |
| `pool(url, opts?)`          | `→ Pool`         | Create connection pool |
| `connect(url)`              | `→ Connection`   | Single connection      |
| `db.query(sql, params)`     | `→ [row]`        | Query (returns rows)   |
| `db.query_one(sql, params)` | `→ row \| null`  | Single row query       |
| `db.exec(sql, params)`      | `→ ExecResult`   | Execute non-query      |
| `db.transaction(async fn)`  | `→ value`        | Async transaction      |
| `db.prepare(sql)`           | `→ PreparedStmt` | Prepared statement     |
| `db.listen(channel, fn)`    | `→ Listener`     | PG LISTEN/NOTIFY       |

**Stability:** `preview` at 0.4, `stable` at 0.8

---

### 3.10 `std/net/http` (v0.4)

Outbound HTTP client.

```ryo
import http from "std/net/http"

let res = await http.get("https://api.example.com/users")
let data = res.json()

let created = await http.post("https://api.example.com/users", {
  headers: { "Content-Type": "application/json" },
  body: json.stringify({ name: "Ada" })
})
```

| Function                  | Signature        | Notes                  |
| ------------------------- | ---------------- | ---------------------- |
| `http.get(url, opts?)`    | `→ Response`     | GET request            |
| `http.post(url, opts?)`   | `→ Response`     | POST request           |
| `http.put(url, opts?)`    | `→ Response`     | PUT request            |
| `http.patch(url, opts?)`  | `→ Response`     | PATCH request          |
| `http.delete(url, opts?)` | `→ Response`     | DELETE request         |
| `http.request(opts)`      | `→ Response`     | Generic request        |
| `res.json()`              | `→ value`        | Parse JSON body        |
| `res.text()`              | `→ str`          | Read body as text      |
| `res.bytes()`             | `→ bytes`        | Read raw bytes         |
| `res.status`              | `int`            | HTTP status code       |
| `res.headers`             | `{ [key]: str }` | Response headers       |
| `http.client(opts)`       | `→ Client`       | Configured HTTP client |

**Stability:** `preview` at 0.4, `stable` at 0.8

---

### 3.11 `std/regex` (v0.5)

Regular expression support using compiled patterns.

```ryo
import { compile, match, find_all, replace } from "std/regex"

let re = compile(r"\d{4}-\d{2}-\d{2}")
let ok = match(re, "2026-03-07")
let all = find_all(re, text)
let cleaned = replace(re, text, "DATE")
```

| Function                            | Signature         | Notes                |
| ----------------------------------- | ----------------- | -------------------- |
| `compile(pattern, flags?)`          | `→ Regex`         | Compile pattern once |
| `test(re, str)`                     | `→ bool`          | Does pattern match?  |
| `find(re, str)`                     | `→ Match \| null` | First match          |
| `find_all(re, str)`                 | `→ [Match]`       | All matches          |
| `replace(re, str, replacement)`     | `→ str`           | Replace first match  |
| `replace_all(re, str, replacement)` | `→ str`           | Replace all matches  |
| `split(re, str)`                    | `→ [str]`         | Split on pattern     |
| `match.groups`                      | `[str]`           | Capture groups       |
| `match.start` / `match.end`         | `int`             | Match positions      |

**Stability:** `preview` at 0.5, `stable` at 0.8

---

### 3.12 `std/uuid` (v0.5)

UUID generation.

```ryo
import { v4, v7 } from "std/uuid"

let id = v4()   // → "550e8400-e29b-41d4-a716-446655440000"
let id7 = v7()  // → sortable, timestamp-prefixed UUID
```

**Stability:** `stable` at 0.6

---

### 3.13 `std/cache` (v0.5)

In-memory caching with TTL and LRU eviction.

```ryo
import { create } from "std/cache"

let cache = create({ max: 1000, ttl: "5m" })

let result = cache.get("user:123") ?? compute_expensive_thing()
cache.set("user:123", result, { ttl: "10m" })
```

| Function                     | Signature         | Notes                   |
| ---------------------------- | ----------------- | ----------------------- |
| `create(opts)`               | `→ Cache`         | Create cache instance   |
| `cache.get(key)`             | `→ value \| null` | Get by key              |
| `cache.set(key, val, opts?)` | `→ null`          | Store with optional TTL |
| `cache.has(key)`             | `→ bool`          | Key existence check     |
| `cache.delete(key)`          | `→ null`          | Remove entry            |
| `cache.clear()`              | `→ null`          | Clear all entries       |
| `cache.size()`               | `→ int`           | Number of entries       |
| `cache.wrap(key, fn, opts?)` | `→ value`         | Get or compute          |

**Stability:** `preview` at 0.5, `stable` at 0.8

---

## 4. What Stays as Packages (Not stdlib)

These are intentionally kept out of the standard library:

| Package               | Rationale                                 |
| --------------------- | ----------------------------------------- |
| Email sending         | Too provider-specific; SMTP varies wildly |
| OAuth / social login  | Too many providers and edge cases         |
| Background job queues | Persistent queues need external storage   |
| Markdown rendering    | Optional for most apps                    |
| Image processing      | Too large; binary dependencies            |
| Machine learning      | Completely outside scope                  |
| WebSocket (complex)   | Basic WS in stdlib; rich WS in packages   |
| Stripe / payment      | Provider-specific                         |
| gRPC / protobuf       | Too protocol-specific                     |
| GraphQL               | Too framework-specific                    |

---

## 5. Stdlib Development Timeline

| Version | New Modules                                                              |
| ------- | ------------------------------------------------------------------------ |
| 0.2     | Extended string/array methods, math builtins, status codes for responses |
| 0.3     | `std/json`, `std/fs`, `std/path`, `std/env`, `std/crypto`                |
| 0.4     | `std/db/postgres`, `std/net/http`, `std/log`, `std/time`                 |
| 0.5     | `std/regex`, `std/uuid`, `std/cache`, `std/queue`                        |
| 0.6     | Stability review; `stable` tags applied to core modules                  |
| 0.7     | `std/net/tcp` (raw TCP), `std/net/ws` (WebSocket), `std/compress`        |
| 0.8     | All `preview` modules either graduated to `stable` or removed            |
| 1.0     | Freeze — no new modules; only additive changes to stable                 |
