# ORM

Ryo's ORM lets you declare a database table as a `struct` with a `model { }` block, then read and write rows through a typed API — `Model.find(id)`, a chainable query builder, and GraphQL-style **fetch blocks** that project columns and follow relations in one expression. Models can opt into a **relational cache** that keeps whole rows (nodes) and query results (collections) hot in memory and keeps them coherent across writes.

```ryo
database { url: "app.db" max_connections: 40 }

struct User {
  id: num,
  name: str

  model {
    table "users"
    id     => primary_key auto_increment
    orders => has_many(Order, "user_id")
    cache { ttl 1h }
  }
}

server {
  get "/users/{id}" {
    let u = User.find(to_number(id)) {
      name
      orders(status: "paid", sort: "-created_at", first: 20) {
        total
        items { qty, product { name, price } }
      }
    }
    return json(u)
  }
}
```

> **Related docs:** [15-config-services.md](./15-config-services.md) (the `database` / `config database` blocks and raw SQL), [14-telemetry.md](./14-telemetry.md) (metrics), and `spec/trees-ryo.md` (the relational-cache design spec, the source of the `§`/`E-RCACHE-*` references below).

---

## 1. Connecting to a database

The ORM issues SQL through one global connection. Declare it with a top-level `database` block:

```ryo
database {
  url: "app.db"          // SQLite file path, or :memory:
  max_connections: 40    // pool size (optional)
}
```

| Key               | Meaning                                                    |
| ----------------- | ---------------------------------------------------------- |
| `url`             | **Required.** SQLite file path, `:memory:`, or a DB URL.   |
| `max_connections` | Optional pool size. Other keys are parsed but ignored.     |

The value of `url` is an expression, so `env("DB_PATH", ":memory:")` works. SQLite is the primary driver; Postgres/MySQL are reachable through the raw-SQL `config database` path (§9).

> The ORM **does not create tables**. Create your schema first (migrations, a `.sql` file, or the `sqlite3` CLI). The ORM maps onto existing tables.

---

## 2. Defining a model

A model is a normal `struct` with a `model { }` block. Field types use the standard scalar names — `num`, `str`, `bool` (and their canonical forms `number`, `string`); see [06-types.md](./06-types.md).

```ryo
struct Order {
  id: num,
  total: num,
  status: str,
  user_id: num,
  created_at: str

  model {
    table "orders"
    id      => primary_key auto_increment
    user_id => foreign_key(User.id)
    user    => belongs_to(User, "user_id")
    items   => has_many(Item, "order_id")
    cache   { ttl 5m, write evict }
  }
}
```

### The `model { }` block

Each line is either a block directive (`table`, `cache`) or a `field => directive` line.

| Directive                         | On      | Meaning                                                            |
| --------------------------------- | ------- | ----------------------------------------------------------------- |
| `table "name"`                    | block   | SQL table name. **Required.**                                     |
| `id => primary_key`               | a field | Marks the primary key. Defaults to `id` if omitted.               |
| `id => primary_key auto_increment`| a field | PK is DB-generated; omitted from `INSERT`, backfilled on `save()`. |
| `col => foreign_key(Type.field)`  | a field | Declares an FK (used for schema documentation/fingerprinting).    |
| `field => belongs_to(Type, "fk")` | a field | This row holds `fk` pointing at `Type`'s PK (many-to-one).        |
| `field => has_one(Type, "fk")`    | a field | A single related row in `Type` whose `fk` points back here.       |
| `field => has_many(Type, "fk")`   | a field | Many related rows in `Type` whose `fk` points back here.          |
| `col => unique` / `col => index`  | a field | Schema hints (accepted; informational).                           |
| `cache { ... }`                   | block   | Opt into the relational cache (§6).                               |

Notes:

- **Relation fields** (`user`, `orders`, `items` above) are *virtual* — they are resolved on demand by fetch blocks / `with`, not stored columns. The `"fk"` string names the **foreign-key column** that joins the two tables.
- `belongs_to` reads the FK on **this** model; `has_one` / `has_many` read the FK on the **target** model.
- A model **without** a primary key cannot be cached (`E-RCACHE-002`).
- If a model declares a field literally named **`version`**, it is treated as an optimistic-concurrency column (§6.5).

---

## 3. Reading: class methods

These are called on the model type itself.

| Call                      | Returns                | Notes                                            |
| ------------------------- | ---------------------- | ------------------------------------------------ |
| `Model.find(pk)`          | instance or `null`     | Single row by primary key. Cached as a node.     |
| `Model.all()`             | list of instances      | All rows.                                         |
| `Model.exists(pk)`        | `bool`                 | Cheap existence check.                            |
| `Model.delete(pk)`        | —                      | Delete by primary key.                            |
| `Model.query()`           | QueryBuilder           | Start a chainable query (§5).                     |
| `Model.saveMany([...])`   | —                      | Bulk insert/update a list of instances.          |

```ryo
let u = User.find(42)
if u { return json(u) }
return json({ error: "not found" }, 404)
```

`find` participates in the relational cache and **single-flight** loading: if many requests miss the same key at once, exactly one hits the database and the rest reuse its result (§7).

---

## 4. Writing: instance methods

Called on an instance you constructed or loaded.

| Call               | Effect                                                            |
| ------------------ | ----------------------------------------------------------------- |
| `inst.save()`      | INSERT if the PK is null, else UPDATE. Mutates `inst` in place.   |
| `inst.delete()`    | DELETE this row by its PK.                                        |
| `inst.reload()`    | Re-read the row from the database into `inst`.                    |

```ryo
let o = Order { id: null, total: 30, status: "new", user_id: 7, created_at: now() }
o.save()          // INSERT; on an auto_increment PK, o.id is backfilled
o.status = "paid"
o.save()          // UPDATE
```

`save()` returns `null` — it works by **mutating the instance**: after an auto-increment INSERT, the generated PK is written back into the instance; after a versioned UPDATE, the bumped `version` is written back. Decide INSERT vs UPDATE by whether the PK field is null.

For cached models, a committed write keeps the cache coherent — it refreshes or evicts the node (per `write`, §6.4) and bumps the model generation so dependent collections recompute (§6.6). Under `track off` this step is skipped (coherence is TTL-only, §6.7).

---

## 5. The query builder

`Model.query()` returns a builder you chain and then terminate.

```ryo
let rows = Order.query()
  .where_("user_id", "=", to_number(uid))
  .order_by("created_at", "desc")
  .limit(50)
  .all()
```

### Chain methods

| Method                         | Aliases                | Meaning                                  |
| ------------------------------ | ---------------------- | ---------------------------------------- |
| `.where_(field, op, value)`    | `.where`, `.filter`    | Add a condition (AND-combined).          |
| `.order_by(field, dir)`        | `.order`               | `dir` is `"asc"` / `"desc"`.             |
| `.limit(n)`                    |                        | Row cap.                                 |
| `.offset(n)`                   |                        | Skip rows.                               |
| `.with_(relation)`             | `.with`                | Eager-load a relation by name.           |
| `.ttl(duration_or_ms)`         |                        | Per-call collection TTL override.        |

### Terminators

| Method        | Aliases   | Returns                              |
| ------------- | --------- | ------------------------------------ |
| `.all()`      | `.fetch`  | List of instances (cached as a collection). |
| `.first()`    |           | First instance or `null`.            |
| `.count()`    |           | Row count (`num`).                   |
| `.exists()`   |           | `bool`.                              |
| `.cursor()`   |           | Cursor-style iteration.              |
| `.update(map)`| —         | Bulk UPDATE matching rows.           |
| `.delete()`   | —         | Bulk DELETE matching rows.           |

### Supported `where_` operators

`=`, `!=`, `<`, `<=`, `>`, `>=`, `LIKE`, and list operators **`in`** / **`not in`**. A list operator expands to one placeholder per element:

```ryo
Order.query().where_("status", "in", ["paid", "completed"]).all()
// → ... WHERE status IN (?, ?)   with ["paid","completed"] bound as params
```

All values are **bound parameters**, never string-concatenated — there is no SQL-injection surface through the builder (enforced by property tests in `tests/orm_query_properties.rs`).

Bulk `.update()` / `.delete()` invalidate the whole model's cache (they can touch rows whose individual identities the cache can't cheaply enumerate).

---

## 6. Fetch blocks (GraphQL-style projection)

A **fetch block** is a `{ selection }` appended to a read call. It projects exactly the columns you name and resolves relations inline — one expression instead of N+1 manual joins.

```ryo
let o = Order.find(to_number(id)) {
  total
  state: status                 // alias: rename `status` to `state`
  user { name }                 // belongs_to → one nested object
  items {                       // has_many → list of nested objects
    qty
    product { name, price }     // nested belongs_to
  }
}
return json(o)
```

The result is a plain projected value (map / list of maps), ready for `json()`. Only the named fields appear; relations recurse to their own selection sets.

### Fetch verbs

A fetch block may terminate any of these read forms:

```ryo
Model.find(pk) { ... }      // also: Model.get(pk) { ... }
Model.all(...) { ... }      // root collection with arguments
Model.query()...all() { ... }   // a query-builder chain
```

### Relation arguments

Any relation (or a root `all`) accepts arguments in `relation(args) { ... }`:

| Argument                  | Effect                                                            |
| ------------------------- | ---------------------------------------------------------------- |
| `field: value`            | Equality filter (`status: "paid"`).                              |
| `field: [a, b]`           | `IN` filter (`status: ["paid", "completed"]`).                   |
| `sort: "field"`           | Ascending sort.                                                  |
| `sort: "-field"`          | Descending sort (leading `-`).                                   |
| `first: n` / `limit: n`   | Cap the number of rows.                                          |
| `offset: n`               | Skip rows.                                                       |
| `ttl: 30s`                | Per-call-site cache TTL for *this* collection (§6.8).            |

```ryo
User.find(to_number(id)) {
  name
  orders(status: ["completed", "paid"], sort: "-created_at", first: 20, ttl: 30s) {
    id
    total
    items { qty, product { name } }
  }
}
```

> A fetch call used as an `if`/`while`/`for`/`match` condition is **not** misread as a fetch block — `if Order.find(id) { ... }` is an ordinary null check, and the `{ }` is the branch body.

---

## 7. The relational cache

Add a `cache { }` block to a model to make its reads cache-backed:

```ryo
model {
  table "orders"
  id => primary_key auto_increment
  cache { ttl 5m, write evict, track auto }
}
```

| Option           | Values                                  | Default   | Meaning                                                      |
| ---------------- | --------------------------------------- | --------- | ------------------------------------------------------------ |
| `ttl <duration>` | e.g. `5m`, `1h`, `30s`                  | no expiry | How long nodes/collections stay fresh.                       |
| `write <mode>`   | `refresh` \| `evict`                    | `refresh` | What a committed write does to the node (§6.4 below).        |
| `track <mode>`   | `auto` \| `hook` \| `trigger` \| `off`  | `auto`    | How the cache learns about writes (§6.7 below).              |

### 7.1 Nodes and collections

- **Nodes** are whole rows, keyed by *model + schema fingerprint + primary key*. `find` populates and reads nodes.
- **Collections** are query results stored as **id-lists** (the matching PKs), keyed by a hash of the query arguments. The rows themselves are read from the node store, so a row cached once is shared by every collection that references it.

### 7.2 Generations

Each model has a generation counter. A collection records the generation it was built at; a write **bumps** the generation, so stale collections are detected and recomputed on next read. This invalidates query results in O(1) without enumerating which collections a row belonged to.

### 7.3 Single-flight

On a miss, the first caller for a key takes a per-key lock, loads from the DB, and populates the cache; concurrent callers for the **same** key wait and reuse the populated value. This collapses a cold-start / hot-key stampede into one load per key (`crates/ryo-db/src/orm/flight.rs`).

### 7.4 `write` strategy

After a committed write to a cached model:

- **`refresh`** (default) — re-read the row and replace the node (stays warm).
- **`evict`** — delete the node; the next read repopulates lazily.

Either way the model generation is bumped so dependent collections recompute.

### 7.5 Optimistic concurrency (`version` field)

If a model declares a field named **`version`**, `save()` on an existing row issues a guarded update:

```
UPDATE ... SET ..., version = version + 1 WHERE id = ? AND version = ?
```

If no row matches (another writer advanced the version first), `save()` raises **`E-RCACHE-030`**. This makes read-modify-write safe without locks: catch it, reload, retry.

```ryo
get "/orders/{id}/pay" {
  let o = Order.find(to_number(id))
  o.status = "paid"
  trace { o.save() } catch e {
    if e.code == "E-RCACHE-030" { return json({ error: "conflict, retry" }, 409) }
    throw e
  }
  return json(o)
}
```

### 7.6 Post-commit coherence is best-effort

The **DB commit is the commit.** If the follow-up cache update fails (cache backend down), the write still *succeeds* — the failure is logged/metered (`E-RCACHE-040`), not raised, because versioned nodes self-heal on the next populate.

### 7.7 Change tracking (`track`)

`track` controls how a model's cache learns about writes:

| Mode      | Behavior                                                                                  |
| --------- | ----------------------------------------------------------------------------------------- |
| `auto`    | Default. Best in-process tracking for the driver (today equivalent to `hook`).            |
| `hook`    | ORM writes **and** raw SQL writes from this process invalidate the model's cache.         |
| `trigger` | DB triggers / CDC feed for out-of-process writers — **not yet wired**; treated as `auto`. |
| `off`     | No write-driven invalidation. Reads still cache; coherence is **TTL-only**.               |

Under `auto`/`hook`, even **raw** SQL (`database.execute("UPDATE orders ...")`) and transaction commits invalidate the matching model's cache: the runtime maps the written table back to its model and clears it. Under `track off`, the model's table is excluded from that index, so writes don't touch the cache — use it for slowly-changing reference data where a stale window up to the TTL is acceptable.

### 7.8 Field-level / per-call TTL

A fetch-block `ttl:` argument (or `.ttl()` on the builder) overrides the model TTL for that one collection — e.g. a generally-cached model whose "recent" list you want fresher.

### 7.9 Backing store

Cache entries live in the in-process memory cache, namespaced per model (`__ryo_rcache:<Model>`). A `config cache { driver: "memory", max_size: N }` block tunes it.

---

## 8. Metrics

The relational cache exports counters (Prometheus `/metrics` and the JSON metrics endpoint — see [14-telemetry.md](./14-telemetry.md)):

| Metric                            | Meaning                                          |
| --------------------------------- | ------------------------------------------------ |
| `ryo_rcache_hits_total`           | Reads served from cache.                         |
| `ryo_rcache_misses_total`         | Reads that fell through to the database.         |
| `ryo_rcache_recomputes_total`     | Collection id-lists rebuilt from the database.   |
| `ryo_rcache_invalidations_total`  | Models invalidated by a write.                   |

The JSON endpoint exposes the same as `rcache_hits_total`, `rcache_misses_total`, `rcache_recomputes_total`, `rcache_invalidations_total`.

---

## 9. Raw SQL and transactions

The ORM doesn't replace raw SQL — reach for it via a `config database` service ([15-config-services.md](./15-config-services.md)) when you need a query the builder can't express:

```ryo
config database {
  driver: "sqlite"
  path: "app.db"
}

server {
  get "/report" {
    let rows = database.query("SELECT status, count(*) c FROM orders GROUP BY status", [])
    return json(rows)
  }
}
```

Raw writes participate in change tracking: `database.execute("UPDATE orders SET ... WHERE ...")` invalidates the `Order` cache (unless `Order` is `track off`). Inside a transaction, executes record the dirty tables and the **commit** triggers invalidation (a rollback invalidates nothing).

---

## 10. Error codes

| Code           | Meaning                                                        |
| -------------- | -------------------------------------------------------------- |
| `E-RCACHE-002` | Cached model has no `primary_key`.                             |
| `E-RCACHE-011` | Value not encodable for the backing cache driver.             |
| `E-RCACHE-020` | Fetch-block argument type mismatch (compile time).            |
| `E-RCACHE-021` | Selection names an unknown field/relation (compile time).     |
| `E-RCACHE-030` | Write conflict — optimistic `version` check failed (§6.5).    |
| `E-RCACHE-040` | Post-commit cache update failed (logged, non-fatal — §6.6).   |
| `E-RCACHE-050` | Filter/sort on an uncached related struct under `track off`.  |

---

## 11. Testing ORM routes

ORM models are registered at **server startup**, not when the file is type-checked. So:

- ✅ Run the file with `ryo dev --port <N> <file>` and hit it with `curl`.
- ❌ `ryo call` and `ryo check` do **not** register ORM models — using a model there fails with `Undefined variable 'Model'`.

Tables are not auto-created. Seed first, e.g.:

```sh
sqlite3 app.db < schema.sql
ryo dev --port 8787 app.ryo &
curl localhost:8787/orders/1
```

For Rust-level tests, drive the builtins directly (see `crates/ryo-db/tests/consistency.rs`, which exercises optimistic concurrency and `track off`) or the pure SQL builder (`tests/orm_query_properties.rs`).

---

## 12. Not yet implemented

These are designed in the spec but **not** wired up yet — avoid relying on them:

- **Compound / cross-relation `where:`** and sorting on a related struct's column (needs a JOIN-capable SQL builder). Fetch-block `where:` and `after:` args parse but are currently ignored.
- **Cursor pagination** (`after:`) and **aggregates** inside fetch blocks (count/sum/avg as selection fields).
- **`track trigger`** (DB-trigger / CDC feed for out-of-process writers) — falls back to `auto`.
- **Non-`memory` cache backends** (`use` a redis/persistent store) and cache persistence across restarts.
- **Compile-time argument type-checking** (`E-RCACHE-020`) and unknown-field checks (`E-RCACHE-021`) are specced but not fully enforced at compile time yet.
- **Composite primary keys** in the cache key path, **per-relation cache overrides**, and reference GC.

When in doubt, the executable truth is in `crates/ryo-db/src/orm/` (registry, cache, flight, sql), `crates/ryo-db/src/orm_builtins.rs` (the method implementations), and `crates/ryo-runtime/src/exec/fetch.rs` (fetch-block evaluation). The design intent is `spec/trees-ryo.md`.
