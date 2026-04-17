# Ryo Syntax Solutions and Concrete Proposals

> **Historical design document.** This document contains syntax proposals some of which are adopted, some rejected, some still pending.
> Actual implemented syntax is defined by `ryo_test_files/` and `tests/` — see [docs/00-source-of-truth.md](00-source-of-truth.md).

## Purpose

This document is a companion to [docs/11-language-syntax-design-review.md](/Users/younesmasaoudi/projects/labs/learn-rust/ryo-lang/docs/11-language-syntax-design-review.md).

Document 11 explains the problems.

Document 12 proposes concrete syntax directions with short arguments and many examples.

The guiding rule here is simple:

- keep Ryo compact
- keep Ryo web-first
- make scope, effect, and lifetime visible
- prefer one canonical way to do common things

---

## Design Goal

The target feel should be:

```ryo
server app {
  state {
    db = open_db()
  }

  get "/tasks/{id}" (req) {
    let task_id = to_number(id) catch => 0
    let filter = req.query.status ?? "all"
    let task = find_task(app.db, task_id)

    if task == null {
      return json({ error: "not found" }, 404)
    }

    return render_task(task, filter)
  }
}
```

Why this direction is stronger:

- `app.db` makes state visible
- `id` remains route-derived and simple
- `req.query` clearly marks dynamic request data
- the code stays short
- the reader can infer lifetime and source of each value

---

## 1. Server State Should Be Explicit at Use Sites

## Problem

Current syntax hides the source and lifetime of state values.

```ryo
server {
  state {
    db = get_db()
    cache = create_cache()
  }

  get "/" {
    return render_dashboard(db)
  }

  get "/stats" {
    return json(cache.stats())
  }
}
```

The problem is not that this is unreadable.

The problem is that `db` and `cache` look like ordinary route locals even though they are server-scoped bindings.

## Proposed Syntax A: `state.name`

```ryo
server {
  state {
    db = get_db()
    cache = create_cache()
  }

  get "/" {
    return render_dashboard(state.db)
  }

  get "/stats" {
    return json(state.cache.stats())
  }
}
```

Why this is better:

- one extra qualifier solves most of the confusion
- state remains convenient
- route locals and server state stop looking identical

## Proposed Syntax B: named server context

```ryo
server app {
  state {
    db = get_db()
    cache = create_cache()
  }

  get "/" {
    return render_dashboard(app.db)
  }

  get "/stats" {
    return json(app.cache.stats())
  }
}
```

Why this may be even better:

- makes the namespace user-visible
- scales better if Ryo later adds multiple server contexts or server configuration objects
- reads naturally in larger files

## Recommendation

Prefer:

```ryo
server app {
  state {
    db = get_db()
  }
}
```

And later access:

```ryo
app.db
```

This is the cleanest long-term form.

---

## 2. Route Data Should Have One Canonical Access Model

## Problem

Today the language surface suggests too many patterns.

```ryo
get "/users/{id}" {
  return json(find_user(id))
}

get "/search?q" {
  return json(search_posts(q))
}

get "/tasks" (req) {
  let status = req.query.status ?? "all"
  return json(load_tasks(status))
}
```

This raises avoidable questions:

- should query params become locals?
- should they always live under `req.query`?
- should route strings declare parameter shape or only URL structure?

## Proposal

Use this split consistently:

- path params become locals
- query params always come from `req.query`
- request headers and body always come from `req`

## Preferred Form

```ryo
get "/users/{id}" (req) {
  let user_id = to_number(id) catch => 0
  let expand = req.query.expand ?? "none"

  return json(load_user(user_id, expand))
}
```

## Avoid This Mixed Model

```ryo
get "/users/{id}?expand" {
  return json(load_user(id, expand))
}
```

Why the preferred form is better:

- path structure is static and visible in the route
- query data is dynamic and visibly request-derived
- the reader does not need to remember multiple parameter promotion rules

## More Examples

```ryo
get "/posts/{post_id}/comments/{comment_id}" (req) {
  let preview = req.query.preview == "true"
  return json(load_comment(post_id, comment_id, preview))
}
```

```ryo
post "/tasks/{id}/complete" (req) {
  let notify = req.query.notify ?? "true"
  return complete_task(id, notify)
}
```

---

## 3. Separate Stream Production from Event Publication

## Problem

Current syntax uses `emit` for two unrelated effects.

```ryo
stream {
  emit row
}

emit TaskCreated {
  title: title,
  priority: priority
}
```

This makes the language smaller, but conceptually blurrier.

## Proposal

Use distinct verbs.

### Streams: `yield`

```ryo
stream {
  yield row
}
```

### Events: `publish`

```ryo
publish TaskCreated {
  title: title,
  priority: priority
}
```

## Before and After

Before:

```ryo
fn priority_labels() {
  return stream {
    emit { level: 1, label: "Low" }
    emit { level: 2, label: "Medium" }
    emit { level: 3, label: "High" }
  }
}

emit TaskCreated {
  title: title,
  priority: priority
}
```

After:

```ryo
fn priority_labels() {
  return stream {
    yield { level: 1, label: "Low" }
    yield { level: 2, label: "Medium" }
    yield { level: 3, label: "High" }
  }
}

publish TaskCreated {
  title: title,
  priority: priority
}
```

Why this is better:

- `yield` already means sequence production to many developers
- `publish` already suggests external dispatch or event propagation
- effect category becomes obvious immediately

---

## 4. Canonicalize the Type Vocabulary

## Problem

Current public examples mix:

```ryo
type User {
  name: string
  age: number
}
```

and:

```ryo
event TaskCreated {
  title: str
  priority: num
}
```

## Proposal

Pick one canonical vocabulary and use it everywhere.

## Option A: long readable names

```ryo
type User {
  name: string
  age: number
  admin: bool
}

event TaskCreated {
  title: string
  priority: number
}

struct Point {
  x: number
  y: number
}
```

## Option B: short language-like names

```ryo
type User {
  name: str
  age: num
  admin: bool
}

event TaskCreated {
  title: str
  priority: num
}

struct Point {
  x: num
  y: num
}
```

## Recommendation

Prefer Option A for user-facing syntax:

```ryo
string
number
bool
```

Why:

- clearer to beginners
- matches the docs already used for request validation
- reads better in product documentation and tutorials

If short aliases exist internally, they should be aliases, not co-equal public spellings.

---

## 5. Make Mutability Visible

## Problem

Current code allows mutation without a signal at declaration.

```ryo
let i = 0
while i < 10 {
  i = i + 1
}
```

That is lightweight, but it forces the reader to scan ahead to discover whether a binding changes.

## Proposal A: explicit `mut`

```ryo
let mut i = 0

while i < 10 {
  i = i + 1
}
```

## Proposal B: keep syntax, add a hard style rule

```ryo
let counter = 0
counter = counter + 1
```

If Ryo does not want `mut`, then the docs should explicitly say:

- reassignment-heavy code should be kept short
- functions with several mutable locals should be refactored
- mutation should be visually grouped

## Recommendation

Prefer:

```ryo
let mut i = 0
```

Because it solves the problem directly.

## More Examples

```ryo
let mut done = 0
let mut pending = 0

for task in tasks {
  if task.status == "done" {
    done = done + 1
  } else {
    pending = pending + 1
  }
}
```

```ryo
let total = tasks.len()
let mut page = 1

while page <= total_pages(total) {
  render_page(page)
  page = page + 1
}
```

---

## 6. Strengthen HTML Scope Cues

## Problem

Inside `html {}` several semantic layers coexist:

```ryo
html {
  <Layout title="Dashboard">
    if user {
      <UserCard user={user} />
    }

    for task in tasks {
      <TaskRow task={task} />
    }
  </Layout>
}
```

This is expressive, but the rules are not visible enough:

- which names are HTML locals?
- which names are outer locals?
- which names are component params?

## Proposal A: keep syntax, document scope precisely

```ryo
fn render_dashboard(tasks, user) {
  return html {
    <Layout title="Dashboard">
      if user {
        <UserCard user={user} />
      }

      for task in tasks {
        <TaskRow task={task} />
      }
    </Layout>
  }
}
```

Document this explicitly:

- outer function locals remain visible inside `html {}`
- `for task in tasks` introduces an HTML-local binding
- component props are ordinary expression evaluation

## Proposal B: optional explicit interpolation islands

For more complex sections:

```ryo
html {
  <ul>
    {
      for task in tasks {
        <TaskRow task={task} />
      }
    }
  </ul>
}
```

This is slightly noisier, but it helps visually separate template structure from control logic.

## Recommendation

Keep current HTML syntax, but formalize the scoping rules and use braces consistently for control-heavy sections.

---

## 7. Make Components More Explicit Without Losing Brevity

## Problem

Current component recognition depends on capitalization.

```ryo
html {
  <TaskRow task={task} />
  <div>${task.title}</div>
}
```

This works, but the distinction is convention-based.

## Proposal A: keep PascalCase, but make it canonical

```ryo
fn TaskRow(task, children) {
  return html {
    <tr>
      <td>${task.title}</td>
    </tr>
  }
}
```

Require:

- components must be PascalCase
- ordinary functions must be lower_snake_case

## Proposal B: explicit component marker

```ryo
html {
  <@TaskRow task={task} />
}
```

This is clearer, but probably too ugly for the language's desired feel.

## Recommendation

Keep PascalCase component syntax, but make the naming rule strict and universal.

---

## 8. Normalize Route Signatures

## Problem

Current route forms vary in ways that can feel accidental.

```ryo
get "/ping" {
  return text("pong")
}

get "/tasks" (req) {
  return json(req.query)
}

post "/users" body: CreateUser {
  return json(body)
}
```

## Proposal

Normalize route signature order and style.

## Preferred pattern

```ryo
get "/ping" {
  return text("pong")
}

get "/tasks" (req) {
  return json(req.query)
}

post "/users" (req) body: CreateUser {
  return json(body, 201)
}
```

Or, if that is too much:

```ryo
post "/users" body: CreateUser (req) {
  return json(body, 201)
}
```

The key point is not the exact order. The key point is that the language should standardize one route signature grammar and use it everywhere.

---

## 9. Add a Scope Matrix to the Language Docs

This is documentation, but it is also a syntax solution because it stabilizes mental models.

## Proposed Matrix

```text
Top level:
  imports, fn, type, struct, event, server

Server state:
  app.db, app.cache

Route locals:
  let x = ...

Path params:
  id, slug

Request data:
  req.query, req.headers, req.body

HTML locals:
  introduced by for/if inside html blocks

Stream locals:
  introduced inside stream blocks

Event payload:
  the handler parameter, e.g. e.title
```

## Better Example

```ryo
server app {
  state {
    db = get_db()
  }

  get "/tasks/{id}" (req) {
    let task_id = to_number(id) catch => 0
    let mode = req.query.mode ?? "full"
    let task = find_task(app.db, task_id)

    return html {
      if task {
        <TaskPage task={task} mode={mode} />
      } else {
        <NotFound />
      }
    }
  }
}
```

This single example already communicates more clearly than the current implicit model.

---

## 10. Suggested Canonical Syntax Set

If Ryo wants one coherent public identity, the following set is a strong candidate.

## State

```ryo
server app {
  state {
    db = open_db()
  }
}
```

Use:

```ryo
app.db
```

## Route data

```ryo
get "/posts/{id}" (req) {
  let preview = req.query.preview ?? "false"
}
```

## Streams and events

```ryo
stream {
  yield row
}

publish TaskCreated {
  title: title,
  priority: priority
}
```

## Types

```ryo
type TaskInput {
  title: string
  priority: number
}
```

## Mutation

```ryo
let mut i = 0
```

## HTML

```ryo
html {
  <TaskRow task={task} />
}
```

## Why this set works

- each major effect has its own cue
- state has a visible namespace
- request data has a visible namespace
- type syntax is uniform
- mutation is signaled
- templates remain compact

---

## Final Recommendation

If Ryo wants to become easier to trust at scale, it should not primarily add new features.

It should tighten the meaning of the syntax it already has.

The most persuasive path is:

1. Make state explicit at use sites.
2. Choose one canonical route-data model.
3. Split stream emission from event publication.
4. Canonicalize type names.
5. Reintroduce visible mutability.
6. Treat docs, grammar, and examples as one source of truth.

The language is already expressive enough.

What it needs now is sharper signaling.