# Database Interaction Design Review for Ryo

> **Historical design review.** This document captures the original design discussion and proposals.
> Actual implemented behavior is defined by `ryo_test_files/` and `tests/` — see [docs/00-source-of-truth.md](00-source-of-truth.md).

## Abstract

Ryo is positioned as a web-first programming language. That positioning is already visible in its first-class support for HTTP routing, HTML rendering, JSON responses, streams, events, and request validation. In that context, the design of database interaction is not a secondary library concern. It is part of the language's core developer experience.

The current database interface is pragmatic and effective for early-stage web development. It is based on a small SQLite wrapper that exposes familiar operations such as opening a connection, executing parameterized queries, preparing statements, iterating rows, and running transactions. This gives Ryo a useful and understandable persistence story without introducing ORM complexity.

At the same time, the current design is the least language-integrated major subsystem in Ryo. Routing, HTML, events, and validation all feel shaped by the language. Database access mostly does not. It remains centered on raw SQL strings, loosely structured map-like results, and manually repeated schema knowledge.

This document evaluates the database syntax from a language design and developer experience perspective. The conclusion is that Ryo has a strong v1 foundation, but it should evolve toward a more language-native persistence model while keeping raw SQL as a permanent escape hatch.

---

## Scope of Review

This review focuses on the user-facing database interaction model as it appears in:

- [std/db/sqlite.ryo](/Users/younesmasaoudi/projects/labs/learn-rust/ryo-lang/std/db/sqlite.ryo)
- [ryo_test_files/tasks_app/app.ryo](/Users/younesmasaoudi/projects/labs/learn-rust/ryo-lang/ryo_test_files/tasks_app/app.ryo)
- [ryo_test_files/tasks_app/db.ryo](/Users/younesmasaoudi/projects/labs/learn-rust/ryo-lang/ryo_test_files/tasks_app/db.ryo)
- [ryo_test_files/sqlite_test.ryo](/Users/younesmasaoudi/projects/labs/learn-rust/ryo-lang/ryo_test_files/sqlite_test.ryo)
- [docs/06-types.md](/Users/younesmasaoudi/projects/labs/learn-rust/ryo-lang/docs/06-types.md)
- [docs/05-errors.md](/Users/younesmasaoudi/projects/labs/learn-rust/ryo-lang/docs/05-errors.md)
- [docs/01-overview.md](/Users/younesmasaoudi/projects/labs/learn-rust/ryo-lang/docs/01-overview.md)

The emphasis is on:

- syntax clarity
- consistency with the language
- expressiveness for web applications
- misuse and ambiguity risk
- long-term maintainability
- comparison with successful database design approaches

This review does not focus on implementation internals except where they shape user-facing design.

---

## Current Database Model

Ryo currently exposes a thin SQLite interface through two user-visible abstractions:

- `Database`
- `Statement`

The practical model is:

```ryo
import { open } from "std/db/sqlite"

let db = open(":memory:")

db.exec("CREATE TABLE users (id INTEGER PRIMARY KEY, name TEXT)", [])
db.exec("INSERT INTO users (name) VALUES (?)", ["Ada"])

let rows = db.query("SELECT * FROM users WHERE name = ?", ["Ada"])

let stmt = db.prepare("SELECT * FROM users WHERE id = ?")
let row = stmt.get([1])
stmt.finalize()
```

The design is intentionally direct:

- SQL remains visible
- parameter binding is explicit
- result rows are returned as map-like objects
- prepared statements are available when needed
- cursors integrate with streams through `iterate()`
- transactions are handled through a closure-based wrapper

That is a coherent minimal API. The question is not whether it works. The question is whether it is the right long-term database story for a language that aims to be a full-stack environment for production web development.

---

## Design Strengths

## 1. The model is immediately understandable

The current syntax has very low onboarding cost for developers who already know SQL.

```ryo
db.query("SELECT * FROM tasks WHERE status = ?", [status])
db.exec("UPDATE tasks SET status = 'done' WHERE id = ?", [task_id])
```

There is no hidden query compilation model, no ORM lifecycle, no DSL grammar to learn, and no schema generator that developers must understand before they can be productive.

For an early-stage language, this is a major advantage.

## 2. Parameterized queries are the default path

This is one of the strongest choices in the API. By centering the interface on `?` placeholders plus a value list, Ryo avoids the worst and most common error in lightweight database APIs: unsafe string interpolation as the normal path.

```ryo
db.query("SELECT * FROM users WHERE email = ?", [email])
```

That is safer than many beginner-oriented database interfaces in other ecosystems.

## 3. The standard library wrapper is architecturally clean

The database layer visible to users is written in Ryo itself in [std/db/sqlite.ryo](/Users/younesmasaoudi/projects/labs/learn-rust/ryo-lang/std/db/sqlite.ryo), while the runtime-specific behavior is isolated behind low-level builtins. This is a strong design decision because it keeps the language model honest: users are interacting with language-level abstractions rather than directly with VM intrinsics.

## 4. Statement iteration integrates well with Ryo streams

`stmt.iterate(params)` is particularly well aligned with the rest of the language because it produces a stream-compatible sequence.

```ryo
for row in stmt.iterate([]) {
  print(row.name)
}
```

Conceptually, this is one of the most Ryo-native parts of the current database design. It suggests a good direction for future abstractions: database results should compose with the language's existing pipeline and stream vocabulary.

## 5. Transaction handling is explicit and readable

The transaction wrapper follows a style web developers can understand quickly:

```ryo
db.transaction(fn() {
  db.exec("INSERT INTO tasks (title) VALUES (?)", [title])
  db.exec("INSERT INTO logs (message) VALUES (?)", ["created task"])
})
```

This is a good balance between convenience and explicitness.

---

## Critical Weaknesses

## 1. The database layer is the least language-native subsystem in Ryo

This is the central design issue.

Ryo already gives strong language-level expression to major web concerns:

- `server { ... }`
- `html { ... }`
- `event Name { ... }`
- `stream { ... }`
- `type Name { ... }`

Those constructs tell the user that the language has an opinion about how web applications should be written.

By contrast, the database story is mostly: pass SQL strings into methods and receive dynamic maps back.

That makes the persistence layer feel more like a utility library than a first-class part of the language. In a full-stack language, that mismatch is not just aesthetic. It affects how coherent the platform feels.

## 2. Raw SQL strings are carrying too much semantic weight

Every query currently encodes a large amount of information in a plain string:

- table identity
- column identity
- filtering logic
- ordering rules
- aggregation logic
- field naming for returned data
- result shape expectations

The language cannot see any of that.

For example, in [ryo_test_files/tasks_app/db.ryo](/Users/younesmasaoudi/projects/labs/learn-rust/ryo-lang/ryo_test_files/tasks_app/db.ryo), table names, column names, ordering logic, and ad hoc aliases are repeated across many unrelated SQL strings.

That creates a long-term maintenance problem:

- schema changes become string-editing exercises
- query refactors are fragile
- the compiler cannot help with field renames
- semantic drift accumulates silently

SQL itself is not the problem. The problem is making raw SQL strings the only meaningful abstraction layer.

## 3. Result shapes are too weakly modeled

Rows currently behave like maps, which is convenient but loose.

```ryo
let task = db.query("SELECT * FROM tasks WHERE id = ?", [task_id])
return task[0].title
```

This works, but the language does not know:

- whether `task[0]` exists
- whether `title` exists
- whether `title` is a string
- whether the query shape matches application expectations

This is especially noticeable because Ryo already has user-facing structure concepts like `type` and `struct`. The language can model request data, but database results remain only informally structured.

## 4. Common tasks are more verbose than they should be

Fetching one row is a recurring example.

Today, application code often has to do this:

```ryo
let rows = db.query("SELECT * FROM tasks WHERE id = ?", [task_id])
if rows.len() == 0 {
  return null
}
return rows[0]
```

That pattern should be absorbed into the API.

Similarly, scalar queries remain awkward:

```ryo
let count = db.query("SELECT count(*) as cnt FROM tasks", [])
return count[0].cnt
```

The fact that these patterns appear so quickly suggests that the current API is minimal in the right spirit, but not yet complete enough for production ergonomics.

## 5. The API does not guide developers strongly toward efficient query design

The `task_stats` helper in [ryo_test_files/tasks_app/db.ryo](/Users/younesmasaoudi/projects/labs/learn-rust/ryo-lang/ryo_test_files/tasks_app/db.ryo) loads rows and computes counts in Ryo rather than asking the database to aggregate:

```ryo
let tasks = all_tasks(db)
for task in tasks {
  if task.status == "done" { done = done + 1 }
  if task.status == "pending" { pending = pending + 1 }
  if task.status == "in_progress" { wip = wip + 1 }
}
```

That is not just an application choice. It reveals something about the abstraction. When database-native aggregation is not ergonomic enough, application-level aggregation becomes the path of least resistance.

For a language targeting real web systems, the easiest style should more often align with the efficient style.

## 6. Statement lifecycle management is exposed too directly

Prepared statements currently expose explicit finalization.

```ryo
let stmt = db.prepare("SELECT * FROM tasks WHERE id = ?")
let row = stmt.get([task_id])
stmt.finalize()
```

This is acceptable as a low-level escape hatch, but it should not be the ergonomic center of the user experience. Any API that exposes manual resource cleanup will eventually be misused.

## 7. Error handling is not yet fully aligned with the rest of the language

Ryo documents an error model with `e.message` and `e.code` in [docs/05-errors.md](/Users/younesmasaoudi/projects/labs/learn-rust/ryo-lang/docs/05-errors.md). The database layer should eventually fit cleanly into that model.

If database failures surface only as raw backend error text, the developer experience becomes inconsistent. A full-stack language should present a unified error vocabulary across HTTP, validation, and persistence.

---

## Developer Experience Assessment

The current developer experience can be summarized as follows.

### What feels good

- The API is easy to explain.
- The SQL remains visible and understandable.
- Prepared statements exist without dominating the model.
- The learning curve is low for experienced web developers.
- The transaction wrapper is straightforward.

### What starts to feel weak in larger applications

- repeated SQL strings create visual and conceptual duplication
- query result shapes are implicit
- the language provides little assistance with refactoring
- convenience helpers are missing for common query patterns
- persistence feels less intentionally designed than other Ryo subsystems

In short, the current design is good enough for small applications and internal tools, but it does not yet have the design depth expected from a language that wants to own the full web application stack.

---

## Comparison with Successful Designs

## SQL

SQL remains the best universal escape hatch for querying relational data. Ryo is right to preserve it. Any long-term database design for Ryo should continue to expose raw SQL directly.

What Ryo should not do is force all developers to stay at that level for every query.

## ActiveRecord

ActiveRecord is convenient and approachable, but it often achieves that convenience through hidden behavior and object-relational assumptions that become hard to reason about at scale.

Ryo should avoid copying the magical parts of ActiveRecord. That would conflict with the otherwise explicit feel of the language.

## Prisma

Prisma demonstrates the value of schema visibility, predictable CRUD ergonomics, and strong tooling support. The lesson for Ryo is not necessarily code generation. The deeper lesson is that developers benefit when the schema is visible to the platform, not just embedded in strings.

## Ecto

Ecto is probably the strongest design reference for Ryo. It keeps SQL accessible, favors explicit composition, and treats database interaction as a first-class part of the development model without collapsing into ORM magic.

Ryo's future database design should likely move in a direction closer to Ecto than to ActiveRecord.

## Diesel

Diesel offers strong compile-time guarantees, but its style is deeply shaped by Rust's type system and macro model. Ryo can learn from Diesel's concern for correctness, but it should avoid importing that level of syntactic and conceptual weight into a language aimed at broad web-developer usability.

---

## Recommendations

## 1. Keep raw SQL as a permanent escape hatch

This should be non-negotiable.

Ryo should never force all relational work through a higher-level abstraction. Raw SQL is still the most expressive tool for joins, aggregates, advanced filtering, and database-specific capabilities.

The right goal is not to replace SQL. The right goal is to avoid making raw SQL the only comfortable path.

## 2. Improve the current API with a few high-value additions

These changes would materially improve developer experience without changing the conceptual model.

### Add `query_one`

```ryo
let task = db.query_one("SELECT * FROM tasks WHERE id = ?", [task_id])
if task == null {
  return render_missing_task(task_id)
}
```

### Add `scalar`

```ryo
let total = db.scalar("SELECT count(*) FROM tasks")
```

### Allow omitted params for no-argument queries

Instead of:

```ryo
db.query("SELECT * FROM tasks", [])
db.exec("BEGIN", [])
```

Allow:

```ryo
db.query("SELECT * FROM tasks")
db.exec("BEGIN")
```

### Normalize DB failures into Ryo-shaped errors

This would make persistence feel like part of one coherent language runtime rather than an isolated backend binding.

## 3. Add a composable, pipeline-friendly query layer

This is the most promising medium-term direction because it matches one of Ryo's strongest existing design choices: composition through pipelines.

For example:

```ryo
let tasks = db.from("tasks")
  |> where("status", "=", "pending")
  |> order_by("priority", "desc")
  |> limit(20)
  |> all()
```

And:

```ryo
let task = db.from("tasks")
  |> where("id", "=", task_id)
  |> first()
```

Why this direction fits Ryo:

- it is explicit rather than magical
- it composes naturally with existing language idioms
- it preserves SQL for complex cases
- it makes simple queries easier to read and reuse
- it reduces repeated string fragments for common patterns

This would be more Ryo-native than copying an ActiveRecord-style method chain wholesale.

## 4. Introduce schema awareness later

Long term, a language-level persistence model probably needs a schema declaration concept.

For example:

```ryo
table Task {
  id: num
  title: str
  status: str
  priority: num
}
```

This could support:

- schema-aware queries
- safer inserts and updates
- better editor support
- stronger refactoring guarantees
- improved result mapping
- migration tooling

This should come after the lightweight query layer, not before it.

## 5. Consider tagged SQL templates

If Ryo wants to keep SQL central while improving safety and ergonomics, tagged SQL templates would be a strong option:

```ryo
let rows = db.query(sql`SELECT * FROM tasks WHERE status = ${status}`)
```

If the `sql` tag binds parameters safely rather than interpolating text directly, this preserves SQL readability while reducing misuse risk.

---

## Example Evolution Paths

## Path A: Conservative improvement

Keep the current API shape and add missing conveniences.

```ryo
let task = db.query_one("SELECT * FROM tasks WHERE id = ?", [task_id])
let total = db.scalar("SELECT count(*) FROM tasks")
```

This path is low risk and should happen regardless of the long-term direction.

## Path B: Query builder plus raw SQL

Add a structured query layer for common tasks while preserving raw SQL.

```ryo
let tasks = db.from("tasks")
  |> where("status", "=", "pending")
  |> order_by("priority", "desc")
  |> all()

let report = db.query("SELECT status, count(*) as c FROM tasks GROUP BY status")
```

This is likely the best medium-term balance between simplicity, power, and language coherence.

## Path C: Full language-integrated persistence

Add schema declarations and schema-aware operations.

```ryo
table Task {
  id: num
  title: str
  status: str
  priority: num
}

let task = Task.find(db, task_id)
let tasks = Task.where(db, { status: "pending" }).all()
```

This would create the strongest full-stack story, but it is also the largest design commitment and should be approached incrementally.

---

## Decision Matrix

| Direction                      | Simplicity    | Power | Language Coherence | Tooling Potential | Risk                        |
| ------------------------------ | ------------- | ----- | ------------------ | ----------------- | --------------------------- |
| Raw SQL only                   | High at first | High  | Low                | Low               | Long-term maintenance drift |
| Raw SQL + convenience helpers  | High          | High  | Medium             | Medium            | Low                         |
| Raw SQL + pipeline query layer | Medium-High   | High  | High               | High              | Medium                      |
| Full schema-integrated model   | Medium        | High  | Very High          | Very High         | Higher design complexity    |

The strongest practical target for Ryo is the third row: raw SQL plus a pipeline-friendly query layer, with schema integration added only once the ergonomics have proven themselves.

---

## Final Judgment

Ryo's current database interaction syntax is a strong starting point. It is pragmatic, readable, and appropriately restrained for a language that is still shaping its identity.

Its main weakness is not that it uses SQL. Its main weakness is that it relies too heavily on SQL strings as the only meaningful abstraction layer in a language that otherwise tries to make major web concepts feel native.

The right strategic move is not to replace SQL with a heavy ORM. The right move is to build a second layer above SQL that is:

- explicit
- composable
- pipeline-friendly
- aligned with Ryo's existing design vocabulary
- optional rather than mandatory

If Ryo follows that path, it can preserve the clarity and power of SQL while making persistence feel as intentionally designed as routing, HTML, events, and streams already do.