# Config Services

Ryo treats backing services — databases, caches, queues, file storage, and mail — as first-class declarations. A `config` block at the top of a file wires up a service, resolves env/secrets at startup, and exposes a typed API to the rest of the program.

```ryo
config database {
  driver: "sqlite"
  path: env("DB_PATH", ":memory:")
}

server {
  get "/users" {
    let rows = database.query("SELECT id, name FROM users", [])
    return json(rows)
  }
}
```

---

## Shape

```
config <kind> [<name>] {
  key: value
  ...
  // nested blocks allowed, e.g. smtp { ... }
}
```

- `<kind>` — `database`, `cache`, `queue`, `storage`, `mail` (more driver kinds planned).
- `<name>` — optional. If omitted, the service is reachable by kind alone: `database.query(...)`. If named, it lives under `kind.name`: `database.reports.query(...)`.
- Values may call `env("KEY", "default")` or `secret("KEY")` — resolved once at startup.
- `#[test]` on a config block scopes it to `ryo test` runs only.

Multiple configs of the same kind coexist. Unnamed + named are both allowed side by side.

---

## database

```ryo
config database {
  driver: "sqlite"
  path: ":memory:"
}

config database reports {
  driver: "sqlite"
  path: "./reports.db"
}
```

| Driver     | Options                                          |
| ---------- | ------------------------------------------------ |
| `sqlite`   | `path` (file path or `:memory:`)                 |
| `postgres` | `url` (e.g. `postgres://user:pass@host:5432/db`) |

### API

```ryo
database.execute(sql)                 // no args
database.execute(sql, [arg, ...])
database.query(sql)                   // no args, returns [row, ...]
database.query(sql, [arg, ...])
```

Each row is a map keyed by column name. Prepared-statement cache is thread-local.

> ⚠️ **Production caveat:** pool backpressure, reconnect, and per-query timeouts are not yet wired. See [`spec/caution_prod.md`](../spec/caution_prod.md).

---

## cache

```ryo
config cache {
  driver: "memory"
  max_size: 1000
}
```

### API

```ryo
cache.set(key, value)
cache.set(key, value, ttl_ms)         // optional TTL in milliseconds
cache.get(key)                        // value | null
cache.has(key)                        // bool
cache.del(key)
cache.keys()                          // [value]
```

Cache keys accept any Ryo value. Primitive keys (`null`, `bool`, `number`, `string`, `bytes`, `duration`) compare by value. Heap/object-like keys compare by identity, so they behave more like a weak-map style key than a serialized string key.

Only the `memory` driver is shipped today. Redis/Memcached drivers are planned.

---

## queue

```ryo
config queue {
  driver: "memory"
}
```

### API

```ryo
queue.publish(topic, payload)         // payload = any serializable value
queue.pop(topic)                      // payload | null (FIFO)
queue.count(topic)                    // num
```

Only in-memory FIFO is shipped today. Redis Streams / RabbitMQ drivers are planned.

---

## storage

```ryo
config storage {
  driver: "local"
  path: "./storage"
}

config storage assets {
  driver: "s3"                // or "minio"
  endpoint: env("S3_ENDPOINT", "http://127.0.0.1:9000")
  bucket: env("S3_BUCKET", "app-assets")
  region: env("S3_REGION", "us-east-1")
  access_key: env("S3_ACCESS_KEY", "minioadmin")
  secret_key: env("S3_SECRET_KEY", "minioadmin")
  session_token: env("S3_SESSION_TOKEN", "")
  prefix: "uploads"
  path_style: true
}
```

### API

```ryo
storage.write(relative_path, content)
storage.read(relative_path)
storage.exists(relative_path)
storage.list(relative_dir)            // [str]
storage.delete(relative_path)
```

`driver: "local"` resolves paths relative to the configured base path.

`driver: "s3"` and `driver: "minio"` expose the same API against an S3-compatible bucket. `endpoint` + `path_style: true` make it work with MinIO. `prefix` is optional and scopes all reads/writes/listing under a virtual subdirectory inside the bucket.

Notes:
- `bucket` is required for `s3` / `minio`.
- `region` defaults to `us-east-1`.
- `access_key` and `secret_key` must be provided together when set.
- `read` expects UTF-8 text content, matching the current local-storage behavior.
- `list` returns immediate child names under the requested prefix, matching local `read_dir` semantics.

---

## mail

See [Mail Service](17-mail-service.md) for the full surface (SMTP/memory/log transports, incoming webhooks, named mailers, `mail.send / sent / clear_sent / incoming.<name>.inject / .fetch`).

Minimal example:

```ryo
config mail {
  from: "noreply@example.com"
  transport: "memory"
}

server {
  post "/signup" body: User {
    mail.send({
      to: body.email,
      subject: "Welcome",
      text: "Thanks for signing up!"
    })
    return json({ ok: true })
  }
}
```

---

## Secrets & Environment

`env(key, default?)` reads environment variables. `secret(key)` is currently an alias — a real secrets manager backend (file-based and vault-backed) is planned.

```ryo
config database {
  driver: "postgres"
  url: env("DATABASE_URL")
}

config mail {
  smtp {
    host: env("SMTP_HOST")
    port: to_number(env("SMTP_PORT", "587"))
    username: secret("SMTP_USER")
    password: secret("SMTP_PASS")
    encryption: "starttls"
  }
}
```

Both are resolved at startup, before any server state evaluates. Missing required values fail fast with a clear error.

---

## Testing configs

Prefix a config with `#[test]` to scope it to `ryo test`:

```ryo
#[test]
config database {
  driver: "sqlite"
  path: ":memory:"
}
```

Or swap at runtime via env:

```ryo
config mail {
  from: "noreply@example.com"
  transport: env("MAIL_TRANSPORT", "memory")
}
```

---

## Related docs

- [Mail Service](17-mail-service.md)
- [Lifecycle & Resources](16-lifecycle-resources.md) — for resources that aren't backed by a `config` driver
- [Telemetry](14-telemetry.md)
- [`ryo_test_files/config_services_test.ryo`](../ryo_test_files/config_services_test.ryo)
