# Whole-Language Syntax and DX Review for Ryo

> **Historical design review.** This document captures the original syntax review and discussion.
> Actual implemented behavior is defined by `ryo_test_files/` and `tests/` — see [docs/00-source-of-truth.md](00-source-of-truth.md).

## Abstract

Ryo has a strong identity: it is clearly trying to be a web-first language rather than a general-purpose language with a web framework bolted on. That is visible in the presence of first-class server blocks, HTML blocks, streams, events, route declarations, typed request validation, and domain-oriented syntax for common web tasks.

That overall direction is promising. The language already has the beginnings of a coherent product vision.

At the same time, the current syntax has a broader design issue that goes beyond any one subsystem such as database access: the language contains multiple powerful sublanguages and implicit conveniences, but the boundaries between scopes, phases, and lifetimes are not always clear. In particular, server state, route locals, request data, HTML locals, stream variables, event payloads, and top-level bindings can all appear similarly accessible while actually belonging to different semantic layers.

That creates a real developer experience risk. The syntax is often easy to read locally, but not always easy to reason about globally.

This review evaluates the whole language syntax from a programming language design perspective, with special attention to clarity, consistency, misuse risk, and long-term maintainability.

---

## Scope

This review is based on the public language docs, the grammar draft, and real example programs, including:

- [docs/01-overview.md](/Users/younesmasaoudi/projects/labs/learn-rust/ryo-lang/docs/01-overview.md)
- [docs/02-syntax.md](/Users/younesmasaoudi/projects/labs/learn-rust/ryo-lang/docs/02-syntax.md)
- [docs/03-server.md](/Users/younesmasaoudi/projects/labs/learn-rust/ryo-lang/docs/03-server.md)
- [docs/04-html.md](/Users/younesmasaoudi/projects/labs/learn-rust/ryo-lang/docs/04-html.md)
- [docs/05-errors.md](/Users/younesmasaoudi/projects/labs/learn-rust/ryo-lang/docs/05-errors.md)
- [docs/06-types.md](/Users/younesmasaoudi/projects/labs/learn-rust/ryo-lang/docs/06-types.md)
- [spec/grammar/ryo.ebnf](/Users/younesmasaoudi/projects/labs/learn-rust/ryo-lang/spec/grammar/ryo.ebnf)
- [ryo_test_files/tasks_app/app.ryo](/Users/younesmasaoudi/projects/labs/learn-rust/ryo-lang/ryo_test_files/tasks_app/app.ryo)
- [ryo_test_files/full_app.ryo](/Users/younesmasaoudi/projects/labs/learn-rust/ryo-lang/ryo_test_files/full_app.ryo)

The goal is not to judge implementation quality. The goal is to evaluate how the language feels to a programmer who is trying to build and maintain production web applications.

---

## Executive Judgment

Ryo already has many ingredients of a compelling language:

- it is concrete rather than abstract
- it uses syntax to foreground web work instead of infrastructure mechanics
- it avoids ceremony in many common cases
- it makes HTML, routing, and streams feel like native parts of the language

The main weakness is not that the language is too small. The main weakness is that it sometimes compresses too many semantic distinctions into similar-looking syntax.

The biggest example is `state {}` inside `server {}`. A state variable such as `db` can later appear inside routes as if it were a normal local, even though it is really a server-scoped binding with a distinct lifetime and initialization model. That is powerful, but also potentially confusing.

This same pattern appears in other places:

- route params can become locals, but request data can also be accessed through `req`
- HTML blocks look like expressions, but also contain their own rendering semantics
- `emit` is used both for stream production and event publication
- type vocabulary differs across docs and examples
- components are functions, but invoked with tag syntax and capitalization conventions

The result is a language that is expressive and attractive, but not yet fully disciplined in how it signals scope, effect, and lifetime.

---

## What Already Works Well

## 1. The language has a strong product shape

Ryo does not feel like a random set of features. It clearly targets one workflow: writing server-rendered web applications with integrated request handling, rendering, and business logic.

This matters more than individual syntax choices. Many young languages fail because they do not know what they are optimizing for. Ryo does.

## 2. The core syntax is compact and readable

The baseline language is relatively easy to scan:

```ryo
let title = req.query.title ?? ""

if title == "" {
  return render_missing_title()
}

create_task(db, title, 1)
```

That compactness is valuable for web code, where the language should not bury application logic in scaffolding.

## 3. HTML as a first-class syntax form is a good fit

The `html { ... }` block is one of the most promising parts of the language. It avoids template fragmentation and keeps rendering logic close to ordinary code.

Compared with string templates, this is significantly more maintainable.

## 4. Streams and pipelines are conceptually strong

The `stream { ... }` and `|>` combination gives the language a good story for lazy computation and sequence processing. This is especially useful for a web language, because it keeps transformation logic concise.

## 5. Typed request validation is a strong design move

The `body: TypeName` syntax is one of the clearest places where Ryo already behaves like a thoughtful full-stack language rather than just a scripting language. It moves a common web concern into the language surface in a way that genuinely reduces boilerplate.

---

## Core Design Problems

## 1. The scope model is not visually explicit enough

This is the most important issue in the language today.

Ryo has several distinct scope and lifetime domains:

- top-level declarations
- server state
- per-route locals
- request data
- path params
- HTML loop locals
- stream locals
- event payload locals
- component parameters

Many of these can be referenced with the same bare identifier style.

That makes small examples feel elegant, but it makes larger programs harder to reason about because the syntax does not always tell the reader what kind of thing a name is.

For example, in [ryo_test_files/tasks_app/app.ryo](/Users/younesmasaoudi/projects/labs/learn-rust/ryo-lang/ryo_test_files/tasks_app/app.ryo):

```ryo
server {
  state {
    db = get_db()
  }

  get "/" {
    return render_dashboard(db)
  }
}
```

The name `db` looks like an ordinary local variable inside the route body. But it is not route-local. It is server state, initialized elsewhere, with a different lifetime and evaluation model.

That gap between appearance and meaning is a syntax design problem.

## 2. `state {}` is powerful but under-signaled and under-documented

This is the clearest example of the previous issue.

`state {}` appears in real programs, but it is not clearly surfaced in the high-level server docs, and it is not included in the grammar draft in [spec/grammar/ryo.ebnf](/Users/younesmasaoudi/projects/labs/learn-rust/ryo-lang/spec/grammar/ryo.ebnf).

That alone is a warning sign: if a major feature exists in real applications but is missing from the language narrative, users will form the wrong mental model.

From a syntax and DX perspective, `state {}` currently has three problems:

- it introduces bindings implicitly into route scope
- its lifetime is not obvious from syntax alone
- its initialization semantics are not visible to the programmer at call sites

The user concern here is valid: state variables reused across different sections of the program can become confusing because they look like ordinary values instead of a separate server-level namespace.

## 3. Route data has too many access styles

Ryo currently mixes several patterns:

- path params available as locals from route patterns such as `"/tasks/{id}"`
- query params described in docs using route declarations such as `"/search?q"`
- raw request access through `(req)` and `req.query.foo`

This produces multiple ways to express the same concept.

For example, a developer may ask:

- should I declare query params in the route string?
- should I always use `req.query`?
- are path params locals, request fields, or both?
- is route declaration syntax part of routing or part of parameter binding?

Multiple styles can be useful internally, but public language design usually benefits from choosing one primary path and one explicit escape hatch.

## 4. The language overloads the same visual forms for different effects

The most obvious example is `emit`.

In streams, `emit` means "yield a sequence item":

```ryo
stream {
  emit i
}
```

In events, `emit` means "publish a domain event":

```ryo
emit TaskCreated {
  title: title,
  priority: priority
}
```

These are conceptually different effects:

- one produces values within a lazy sequence
- one triggers side-effecting event dispatch

Reusing the same keyword makes the language feel smaller, but it also blurs an important conceptual boundary.

For a language that wants to be simple, distinct effects should ideally have distinct surface cues.

## 5. Type vocabulary is inconsistent across the language surface

This is a serious DX issue because it undermines trust in the syntax.

In the docs, types are often presented as:

- `string`
- `number`
- `bool`

But in real programs and examples, you also see:

- `str`
- `num`

For example, [docs/06-types.md](/Users/younesmasaoudi/projects/labs/learn-rust/ryo-lang/docs/06-types.md) uses `string` and `number`, while [ryo_test_files/tasks_app/app.ryo](/Users/younesmasaoudi/projects/labs/learn-rust/ryo-lang/ryo_test_files/tasks_app/app.ryo) uses `str` and `num` in event declarations.

That is not a small documentation defect. It creates doubt about the language itself:

- are these aliases?
- are they different systems?
- which one is canonical?
- do `type`, `struct`, and `event` share the same vocabulary?

The answer needs to be visible from syntax, not guessed from examples.

## 6. Mutability is too implicit

Ryo currently uses `let` for declaration and plain assignment for later mutation.

```ryo
let i = 0
i = i + 1
```

This is lightweight, but it removes a useful signal. In larger code, readers benefit from knowing whether a binding is intended to vary.

Languages such as Rust, Swift, and Kotlin are correct to treat mutability signaling as important for readability, not just safety.

Ryo does not necessarily need Rust-level strictness, but the absence of any visible distinction between stable bindings and frequently mutated bindings increases cognitive load over time.

## 7. HTML syntax is elegant, but its semantic boundaries need stronger cues

`html { ... }` is a good idea. The problem is not the existence of an HTML sublanguage. The problem is that several distinct things coexist inside it under one visual surface:

- ordinary HTML tags
- component invocation by PascalCase
- interpolation
- conditional rendering
- loops
- child slot passing

This is expressive, but it depends heavily on convention.

For example, capitalization determines whether something is a component or an HTML tag. That is workable, but convention-based distinctions are weaker than syntax-based distinctions and can become fragile during refactors.

## 8. Documentation, grammar, and examples currently disagree too often

This is partly a documentation problem, but also a syntax design problem. A language is only as clear as its externally visible canonical story.

Today there are several mismatches:

- `state {}` appears in examples but not clearly in the main docs
- query param declaration styles differ between docs and real code
- type names differ between docs and programs
- path param examples vary between styles in different documents

When the docs and examples diverge, users do not experience that as documentation debt. They experience it as language ambiguity.

---

## Comparison with Strong Language Designs

## Elixir and Phoenix

Elixir is a useful comparison because it separates concerns clearly:

- immutable bindings are visually predictable
- pipelines are central and disciplined
- controller data flow is explicit
- stateful resources are usually passed explicitly rather than injected invisibly

Ryo should study that explicitness, especially around boundaries and effect signaling.

## Rust and Kotlin

These languages are relevant because they value signaling. `let` versus mutable bindings is not just a type-system feature. It helps readers understand intent.

Ryo does not need their full complexity, but it would benefit from borrowing more visible cues around mutability and state.

## JSX and templating systems

Ryo's HTML blocks are stronger than many templating systems because they keep HTML in the language. That is good. But JSX also shows the cost of convention-based distinctions and syntax islands with special rules.

Ryo should keep HTML first-class, while documenting its scope and evaluation rules more precisely.

## Python generators and Kotlin sequences

Ryo streams are in a good conceptual family here. The main difference is that those ecosystems usually separate sequence production from unrelated event publication. Ryo would benefit from the same distinction.

---

## Recommendations

## 1. Make scope categories visible in syntax or naming

The most important improvement is to make it easier to answer: what kind of thing is this name?

At minimum, the language should document a formal scope matrix that distinguishes:

- top-level declarations
- server state
- request values
- route params
- route locals
- HTML locals
- stream locals
- event payload bindings

Better still, some of these should become visually distinct.

## 2. Make server state explicit at use sites

This is the most direct response to the state confusion issue.

Instead of injecting `db` as a bare name into routes, prefer a syntax that keeps the server-level origin visible.

For example:

```ryo
server {
  state {
    db = get_db()
  }

  get "/" {
    return render_dashboard(state.db)
  }
}
```

Or even:

```ryo
server app {
  state {
    db = get_db()
  }

  get "/" {
    return render_dashboard(app.db)
  }
}
```

That one extra qualifier would make the code much easier to reason about.

## 3. Choose one primary route-data model

Ryo should define one preferred way to access request-derived data.

A strong model would be:

- path params become explicit locals only
- query params are always under `req.query`
- raw request access remains available through `(req)`

That creates a simple distinction:

- route structure gives you path locals
- request object gives you dynamic request data

Today the system feels more mixed than it should.

## 4. Split stream emission from event publication

This is a strong candidate for a syntax improvement.

For example:

```ryo
stream {
  yield i
}

publish TaskCreated {
  title: title,
  priority: priority
}
```

Even if `emit` remains internally, distinct user-facing words would improve conceptual clarity.

## 5. Canonicalize the type vocabulary

Pick one vocabulary and use it everywhere.

Either:

- `str`, `num`, `bool`

Or:

- `string`, `number`, `bool`

But do not expose both as first-class-looking spellings unless there is a very strong reason.

The same rule should apply consistently across:

- `type`
- `struct`
- `event`
- docs
- grammar
- examples

## 6. Add a mutability signal or at least a stronger style rule

If the language does not want separate `let` and `mut`, it should still adopt a strong documented rule about reassignment-heavy code.

A visible mutability distinction would be better, but even a firm style guideline would help reduce ambiguity.

## 7. Document syntax islands as first-class semantic zones

Ryo already has several language-within-language regions:

- `html {}`
- `stream {}`
- `headers {}`
- `event { on (...) { ... } }`

That is acceptable, but each one should have a clearly documented answer to these questions:

- what names are in scope here?
- what control flow forms are valid here?
- what side effects are special here?
- what does `return` mean here, if allowed?
- what is per-request, per-render, or global here?

Right now, those boundaries are learnable, but not visible enough.

## 8. Treat syntax consistency as a language feature, not just a docs task

The docs, grammar, and examples should be brought into alignment. This is not cosmetic cleanup. It is part of the language design itself.

If users see conflicting canonical forms, the language stops feeling crisp.

---

## Example Evolution Paths

## A. Current state model versus clearer state model

Current:

```ryo
server {
  state {
    db = get_db()
  }

  get "/" {
    return render_dashboard(db)
  }
}
```

Proposed:

```ryo
server {
  state {
    db = get_db()
  }

  get "/" {
    return render_dashboard(state.db)
  }
}
```

This keeps the convenience while restoring a visible semantic boundary.

## B. Current mixed route access versus a clearer split

Current:

```ryo
get "/tasks/{id}" {
  let task_id = to_number(id) catch => 0
}

get "/tasks" (req) {
  let filter = req.query.status ?? "all"
}
```

Preferred rule:

```ryo
get "/tasks/{id}" (req) {
  let task_id = to_number(id) catch => 0
  let filter = req.query.status ?? "all"
}
```

Path params remain route-derived locals. Query data stays under `req.query`.

## C. Current `emit` overloading versus effect-specific verbs

Current:

```ryo
stream {
  emit row
}

emit TaskCreated {
  title: title,
  priority: priority
}
```

Proposed:

```ryo
stream {
  yield row
}

publish TaskCreated {
  title: title,
  priority: priority
}
```

This makes the effect category obvious to the reader.

## D. Current type naming versus a single canonical vocabulary

Current surface inconsistency:

```ryo
event TaskCreated {
  title: str
  priority: num
}

type CreateTask {
  title: string
  priority: number
}
```

Preferred:

```ryo
event TaskCreated {
  title: string
  priority: number
}

type CreateTask {
  title: string
  priority: number
}
```

Or the short forms everywhere, but not both.

---

## Final Judgment

Ryo has good instincts. Its web-first orientation is visible, and several of its ideas are genuinely strong, especially HTML blocks, route-oriented programming, streams, and typed request validation.

The main design problem is not lack of power. It is insufficient signaling of semantic boundaries.

The language currently hides too much behind convenient surface uniformity:

- state looks like locals
- different data sources look similarly accessible
- different effects reuse the same words
- multiple syntax styles coexist without a clear hierarchy
- docs and examples do not yet establish a single canonical story

If Ryo fixes that, it can become much more than a nice experimental syntax. It can become a language that feels deliberately designed end to end.

The most important next step is not adding more features. It is making scope, effect, and lifetime more explicit in the syntax that already exists.