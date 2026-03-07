# Language Design Evolution

**Ryo — Syntax Stabilization, Feature Gating, Backward Compatibility, and Simplification**

---

## 1. Syntax Stabilization Strategy

### 1.1 The Three-Phase Syntax Lifecycle

Every Ryo syntax construct goes through three phases before becoming stable:

```
Experimental  ──►  Provisional  ──►  Stable
(0.x feature        (0.6–0.8)       (1.0+)
 flagged)
```

| Phase            | Definition                                                  | Breaking Changes Allowed? |
| ---------------- | ----------------------------------------------------------- | ------------------------- |
| **Experimental** | Behind `@experimental` gate; syntax may change completely   | Yes                       |
| **Provisional**  | Widely available; syntax changes require deprecation notice | Only with migration path  |
| **Stable**       | Frozen at 1.0; never changes                                | No                        |

### 1.2 Syntax Decisions That Must Be Made Before 0.6

These are high-risk ambiguities that must be resolved early, because resolving them late causes ecosystem-wide breakage:

| Decision                  | Options                                 | Recommendation                               |
| ------------------------- | --------------------------------------- | -------------------------------------------- |
| String interpolation      | `$"...{expr}"` vs `"...${expr}"`        | Pick `$"...{expr}"` — sigil on string        |
| Ternary                   | `a ? b : c` vs `if a then b else c`     | Pick `a ? b : c` — familiar to all web devs  |
| Optional typing           | `field: Type?` vs `field?: Type`        | Keep `field: Type?` — type-side optionality  |
| Arrow functions           | `x => x * 2` vs `fn(x) x * 2`           | Keep `x => expr` — already established       |
| Block vs expression       | `if/else` as expression everywhere      | Yes — unify completely                       |
| `match` fallthrough       | Allow or forbid                         | Forbid — each arm exits                      |
| `return` in last position | Required or optional                    | Optional (already done) — implicit last-expr |
| Module syntax             | `import { x } from "./m"` vs `use m::x` | Keep JS-style — familiar to audience         |

### 1.3 Syntax Freeze Schedule

| Milestone | Syntax Locked                                   |
| --------- | ----------------------------------------------- |
| v0.3      | Core expressions, operators, types, struct/impl |
| v0.5      | Module system, async/await syntax               |
| v0.6      | Server block, route syntax, middleware          |
| v0.7      | HTML blocks, component syntax                   |
| v0.8      | Everything. Full freeze.                        |

---

## 2. Feature Gating and Experimentation

### 2.1 The `@experimental` Gate

New features that are not yet ready for stability use the `@experimental` attribute:

```ryo
@experimental("generics")
fn first<T>(list: [T]) -> T? {
  return list[0]
}
```

When using experimental features, Ryo emits a compile-time warning:

```
warning: feature "generics" is experimental and may change or be removed.
  --> src/utils.ryo:3:1
```

### 2.2 Feature Flags in `ryo.toml`

Projects can opt in to experimental features explicitly:

```toml
[language]
experimental = ["generics", "actors"]
```

This suppresses the warning and signals project-wide intent. Experimental features never appear in 1.0 stable.

### 2.3 Internal Experimentation Process

1. **Design document** written (≥ 1 page) before any code
2. **Prototype** behind `#[cfg(experimental)]` in the interpreter
3. **Community feedback** period (minimum 2 weeks for breaking changes)
4. **Revision** based on feedback
5. **Provisional** status — available by default with warning
6. **Stable** — warning removed, locked

### 2.4 What Never Gets Gated

Core language constructs that are already stable are never put behind gates:
- `let`, `mut`, `fn`, `if`, `for`, `while`, `return`, `match`
- `struct`, `impl`, `event`, `emit`
- `server { }`, `html { }`
- `|>` pipe operator
- `??`, `?.`, `catch =>`

---

## 3. Backward Compatibility Policy

### 3.1 The Compatibility Promise (Post-1.0)

Following [Rust's edition model](https://doc.rust-lang.org/edition-guide/) and Go's [compatibility promise](https://go.dev/doc/go1compat), Ryo 1.0 makes this guarantee:

> **Any program that compiles under Ryo 1.0 will compile and run correctly under Ryo 1.x.**

This applies to:
- All `stable` language syntax
- All `stable` stdlib functions and methods
- The binary output format of `ryo build`
- The LSP protocol version

### 3.2 What Can Change After 1.0

| Change Type                         | Allowed in 1.x?                                 |
| ----------------------------------- | ----------------------------------------------- |
| New syntax (non-breaking additions) | ✅ Yes                                           |
| New stdlib functions                | ✅ Yes                                           |
| Bug fixes that change behavior      | ✅ Yes, if the old behavior was a documented bug |
| New warnings in `ryo check`         | ✅ Yes                                           |
| Deprecating `preview` stdlib        | ✅ Yes, with notice                              |
| Removing stable syntax              | ❌ Never in 1.x                                  |
| Changing stable semantic behavior   | ❌ Never in 1.x                                  |
| Breaking stdlib stable APIs         | ❌ Never in 1.x                                  |

### 3.3 The Deprecation Process

Before any stable feature can be removed (which can only happen in a new major version), it must go through:

1. **Deprecation announcement** — documented in changelog with alternative
2. **Deprecation warning** — `ryo check` emits `warning: deprecated` at use sites
3. **Migration tool** — `ryo migrate` automates the fix where possible
4. **Grace period** — minimum 2 minor versions before removal
5. **Removal** — only in major version upgrade (2.0, etc.)

### 3.4 Pre-1.0 Breaking Changes Policy

Before 1.0, breaking changes are allowed but must follow this process:

1. Breaking change is tagged as `[BREAKING]` in the changelog entry
2. A migration guide is written
3. `ryo migrate <version>` is updated to handle the change
4. The change is announced at least one release in advance when possible

---

## 4. Language Simplification Opportunities

### 4.1 Redundancies to Eliminate Before 1.0

The following areas have syntax choices that should be unified:

| Redundancy                        | Current State          | Resolution                                                                          |
| --------------------------------- | ---------------------- | ----------------------------------------------------------------------------------- |
| Two string forms                  | `"..."` and `$"...{}"` | `$"...{}"` for interpolation; `"..."` for plain strings. Both kept — no redundancy. |
| `catch =>` and `catch \|e\|`      | Two forms              | Both kept — they serve different use cases                                          |
| `return` and implicit return      | Both work              | Both kept — explicit is clearer in complex functions                                |
| `json(data)` and HTML responses   | Two response types     | Both kept — JSON and HTML are co-equal output types                                 |
| `state.db` vs bare `db` in routes | Inconsistent access    | Lock to `state.name` canonical form only                                            |

### 4.2 Features to Avoid Adding (Complexity Budget)

These features are commonly requested in new languages but almost always hurt simplicity. Ryo will not add them unless there is overwhelming and specific evidence they are needed:

| Feature                     | Why to Avoid                                                            |
| --------------------------- | ----------------------------------------------------------------------- |
| Class hierarchies / OOP     | `struct` + `impl` is sufficient; inheritance creates complexity         |
| Macros / metaprogramming    | Metaprogramming complicates tooling, error messages, and onboarding     |
| Operator overloading        | Surprises developers; makes code harder to read                         |
| Multiple inheritance        | Always a mistake                                                        |
| Global mutable state        | Allowed at server state level only, never at module level               |
| Implicit type coercion      | Already have string coercion in form/query; must not spread to language |
| Variadic generics           | Generics already complex enough                                         |
| Compile-time arbitrary code | Reserved for 2.x consideration only                                     |

### 4.3 The Complexity Budget

> **The language has a fixed complexity budget. Adding a feature consumes budget. Every feature added means a feature that cannot be added later.**

At 1.0, Ryo should have fewer than:
- 40 reserved keywords
- 20 built-in types
- 15 top-level statement kinds
- 10 expression operators

If a proposed feature would exceed this budget, the team must remove or simplify something else first.

### 4.4 Simplification Candidates (Things to Make Cleaner Before 1.0)

| Area           | Current Rough Edges                                     | Plan                                              |
| -------------- | ------------------------------------------------------- | ------------------------------------------------- |
| Type system    | `type`, `struct`, and `enum` are three different things | Unify: structs are types; enums are value types   |
| Event system   | `event`, `emit`, and `on` are separate concepts         | Consider making events first-class values instead |
| Stream syntax  | `stream fn`, `stream { emit }`, lazy pipelines overlap  | Unify under one primitive                         |
| Server state   | `state.db` vs direct variable in handler                | Strict: `state.*` always required                 |
| Error handling | Three forms of catch                                    | Consider making one of them sugar for another     |

### 4.5 The "Can I Read This Cold?" Test

Every syntax decision should pass this test:

> **Given a developer who has never seen Ryo before, can they read this code and understand what it does within 30 seconds?**

If the answer is no, the syntax is too complex and must be simplified.

Example of code that passes:
```ryo
server {
  get "/users/{id}" {
    let user = db.find("users", id)
    return json(user ?? { error: "not found" }, user ? 200 : 404)
  }
}
```

Example of code that would fail (hypothetical overcomplicated version):
```ryo
@route(method: .Get, path: "/users/{id}", middleware: [auth, log])
async handler<UserCtx>(ctx: RequestContext<UserCtx>) -> Response<User | Error> {
  let user = await ctx.db.findOne<User>(id: ctx.params.id)
  return user.map(Response.ok).orElse(Response.notFound)
}
```

---

## 5. Long-Term Language Evolution (Post-1.0)

### 5.1 Edition Model

Post-1.0, if breaking changes ever become necessary, Ryo will adopt an edition model similar to Rust:

```toml
[language]
edition = "2028"  # Default: "2025" (1.0 edition)
```

Editions allow:
- New reserved keywords that don't break old code
- Semantic changes isolated to opt-in
- Slow migration of the ecosystem

### 5.2 Language Evolution Committee

A small group (3–5 people) governs major language changes post-1.0:

- Changes require a written proposal
- Proposals have a public comment period
- Final decision requires consensus of the committee
- No single person has unilateral authority over the language

### 5.3 Research Features (2.x Horizon)

These are explicitly deferred to 2.x and are not on the 1.0 critical path:

| Feature                 | Rationale for Deferral                                          |
| ----------------------- | --------------------------------------------------------------- |
| WASM compilation        | Complex runtime target; language semantics must be stable first |
| FFI with Rust/C         | ABI stability requires 1.0 first                                |
| Type-level programming  | Risks ballooning complexity; needs research                     |
| Actor model concurrency | Conflicts with simple sequential programming model              |
| Dependent types         | Way too complex for this language's audience                    |
