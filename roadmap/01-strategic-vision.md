# Strategic Vision

**Ryo Language — Long-Term Vision, Philosophy, and Design Constraints**

---

## 1. The Vision

Ryo is a **web-first, server-side programming language** designed to make the full loop of an HTTP application — routing, data access, HTML rendering, JSON APIs — expressible with zero framework overhead and zero build tooling.

The long-term vision is to be the language where a developer can take an idea from concept to deployed production service in an afternoon, with the full power of a structured language backing them. Not a scripting language. Not a framework. A language.

> "The goal is not to replace Go or Rust. The goal is to make web development feel the way shell scripting felt in 1990 — direct, powerful, and unmediated."

### What 1.0 looks like

- A developer installs `ryo` via a single command.
- They write one `.ryo` file and deploy it as a production service.
- They have a package ecosystem, a formatter, a test runner, and editor completions.
- Performance is within 3× of hand-optimized Node.js for typical web workloads.
- The language specification is frozen. 1.0 programs run on 1.x interpreters indefinitely.

---

## 2. Core Philosophy and Design Constraints

### 2.1 Principles (Ordered by Priority)

| Priority | Principle                        | What It Means                                                               |
| -------- | -------------------------------- | --------------------------------------------------------------------------- |
| 1        | **Zero ceremony**                | No main functions, no imports for HTTP basics, no type annotations required |
| 2        | **Production before perfection** | Ship useful working features; don't block on theoretical completeness       |
| 3        | **Explicit behavior**            | Control flow, error handling, and data flow must be visually traceable      |
| 4        | **The pit of success**           | The idiomatic path must be the safe, efficient, and correct path            |
| 5        | **No required build step**       | `ryo run app.ryo` works for production for the common case                  |

### 2.2 Hard Design Constraints

These are non-negotiable design decisions locked in before 1.0:

- **Server block is first-class.** HTTP routing is a language construct, not a library call.
- **HTML is a value type.** `html { }` blocks return typed HTML values; interpolation is always escaped by default.
- **No implicit concurrency.** Ryo manages its own async event loop. Users write sequential code.
- **Errors are values or expressions, not exceptions.** `catch =>` and `catch (e)` are expression-level constructs.
- **Types are structural, not nominal.** Type compatibility is based on shape, enabling flexible composition.
- **Null is explicit.** `?` suffix in type declarations is the only way to allow null. Undecorated fields are always required.

### 2.3 Things Ryo Will Deliberately Not Be

- A general-purpose systems language (that is Rust's space)
- A scripting language for shell automation (that is Python/Bash's space)
- A reactive/SPA framework (that is JavaScript's space)
- An object-oriented language with class hierarchies

---

## 3. Target Developer Audience

### Primary Audience

**Full-stack developers building data-driven web applications** who come from:
- Node.js / Express / Fastify backgrounds
- PHP / Laravel backgrounds
- Python / Flask / Django backgrounds
- Ruby on Rails backgrounds

They want **structure without boilerplate**. They are productive with a framework but frustrated by its ceremony. They want fewer moving parts.

### Secondary Audience

- **Indie developers and solopreneurs** who need to ship fast and maintain solo
- **Startups** building internal tools, APIs, and dashboards
- **Backend engineers** who want a tighter feedback loop than compiled languages
- **Language enthusiasts** interested in pragmatic language design

### Anti-Audience (Explicitly Not Targeted)

- Developers who need sub-millisecond latency (use Rust)
- Developers building real-time games or graphics (use C++)
- Developers who want a dynamically-typed scripting experience (use Python)

---

## 4. Use Cases

### Tier 1 — Core Use Cases (Must Excel)

| Use Case                      | Example                                              |
| ----------------------------- | ---------------------------------------------------- |
| REST API servers              | CRUD APIs with JSON, route params, body validation   |
| Server-side rendered web apps | HTML pages with dynamic data, forms, partial updates |
| Lightweight backend services  | Webhooks, cron job processors, notification services |
| Internal tools and dashboards | Admin panels, reporting tools, internal APIs         |
| Prototyping                   | From idea to demo in under an hour                   |

### Tier 2 — Target Use Cases (Should Work Well)

| Use Case                       | Example                                    |
| ------------------------------ | ------------------------------------------ |
| Background job systems         | Event-driven async processing, task queues |
| File processing services       | Upload handlers, document converters       |
| Proxy and aggregation services | API gateways, data aggregators             |
| CLI tools (when bundled)       | Developer utilities, build helpers         |

### Tier 3 — Not Targeted

- Machine learning inference servers
- Real-time streaming media
- Embedded systems

---

## 5. Competitive Positioning

| Language/Framework | Ryo's Advantage                                                 |
| ------------------ | --------------------------------------------------------------- |
| Node.js + Express  | Fewer files, no package.json, types built-in, HTML native       |
| Python + Flask     | Structured routes, compiled-ish performance, no runtime install |
| PHP                | Clean syntax, no `<?php` mixing, proper type system             |
| Go + net/http      | Less boilerplate, HTML SSR built-in, faster to prototype        |
| Ruby on Rails      | No magic conventions — everything is explicit in one file       |
| Elixir/Phoenix     | Simpler mental model, no OTP to learn                           |

Ryo is not competing on raw performance. It competes on **time to working production software**.

---

## 6. Sustainability Model

The language needs a path to long-term maintainability:

- **Open source** under a permissive license (MIT or Apache 2.0) with a core team governance model
- **Small, focused specification** — the language spec should be readable in a day
- **Contribution ladder** — clear path from user → contributor → committer → core team
- **No VC dependency** — the language must be viable without external funding initially
- **Hosted platform (optional)** — a managed deployment platform could fund core development long-term
