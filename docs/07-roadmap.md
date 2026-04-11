# Roadmap

Implementation plan for the Ryo language. Ordered by priority.

> Note: This roadmap is planning-oriented and may lag implementation.
> If a status here conflicts with runtime behavior, trust `tests/` and `ryo_test_files/` first.

---

## Phase 1 — Foundation ✅

Core language that can run basic programs.

| Feature                      | Status | Notes                         |
| ---------------------------- | ------ | ----------------------------- |
| Lexer / tokenizer            | ✅ Done |                               |
| Parser → AST                 | ✅ Done |                               |
| Resolver (variable scoping)  | ✅ Done | ExprId → local slot           |
| Interpreter / Executor       | ✅ Done | Tree-walking, O(1) vars       |
| `let` bindings               | ✅ Done |                               |
| `mut` bindings               | ✅ Done | Separate keyword: `mut x = 5` |
| Reassignment                 | ✅ Done |                               |
| Arithmetic `+ - * / %`       | ✅ Done | Division-by-zero protected    |
| Comparison `== != > < >= <=` | ✅ Done |                               |
| Logical `&& \|\| !`          | ✅ Done |                               |
| Unary `-expr`, `!expr`       | ✅ Done |                               |
| `if / else`                  | ✅ Done |                               |
| `while` loop                 | ✅ Done | With `break`/`continue`       |
| `break / continue`           | ✅ Done |                               |
| `fn` declarations            | ✅ Done | Top-level only                |
| `return`                     | ✅ Done |                               |
| Recursion                    | ✅ Done |                               |
| `??` null coalesce           | ✅ Done |                               |
| `?.` optional chaining       | ✅ Done | Member access + method calls  |
| `catch =>` (simple)          | ✅ Done | Arrow + block form            |
| Objects `{ k: v }`           | ✅ Done | Identifier + string keys      |
| Arrays `[1, 2, 3]`           | ✅ Done | With index access             |
| Dot access `obj.field`       | ✅ Done | Nested access                 |
| `server { get }`             | ✅ Done |                               |
| `json()` response            | ✅ Done |                               |
| `text()` response            | ✅ Done |                               |
| `req.query`                  | ✅ Done |                               |

---

## Phase 2 — Complete Core Language (Mostly Done)

> **Detailed guide:** [phase-2-core-language.md](roadmap/phase-2-core-language.md)

Fill the gaps in control flow and error handling.

| Feature                                    | Status | Target |
| ------------------------------------------ | ------ | ------ |
| `else if`                                  | ✅ Done | P0     |
| `for..in` loop                             | ✅ Done | P0     |
| `match` expression                         | ✅ Done | P0     |
| `catch \|e\|` with error access            | ❌ Todo | P0     |
| String interpolation `"${expr}"`           | ✅ Done | P0     |
| `loop { }` infinite loop                   | ✅ Done | P0     |
| `+=` compound assignment                   | ✅ Done | P0     |
| `stream { emit }` lazy generators          | ✅ Done | P0     |
| `emit` / `emit from`                       | ✅ Done | P0     |
| `parallel()` concurrent stream blocks      | ✅ Done | P0     |
| `\|>` pipe operator                        | ✅ Done | P0     |
| `take()` builtin for streams/arrays        | ✅ Done | P0     |
| `list.push()` method                       | ✅ Done | P0     |
| `stream fn` sugar                          | ✅ Done | P0     |
| Lambda/arrow functions `x => expr`         | ✅ Done | P0     |
| `map()` / `filter()` pipeline builtins     | ✅ Done | P0     |
| `collect()` / `reduce()` builtins          | ✅ Done | P0     |
| `sum()` / `count()` builtins               | ✅ Done | P0     |
| `each()` pipeline builtin                  | ✅ Done | P0     |
| Lazy stream pipelines                      | ✅ Done | P0     |
| `struct` declarations                      | ✅ Done | P0     |
| `impl` methods on structs                  | ✅ Done | P0     |
| `event` declarations + handlers            | ✅ Done | P0     |
| `emit Event { }` dispatch                  | ✅ Done | P0     |
| Event guards (`where` clause)              | ✅ Done | P0     |
| Event pipeline handlers                    | ✅ Done | P0     |
| EventBus (concurrent async dispatch)       | ✅ Done | P0     |
| Implicit return (last expr)                | ✅ Done | P1     |
| Ternary `a ? b : c`                        | ❌ Todo | P1     |
| Error object shape (`e.message`, `e.code`) | ✅ Done | P1     |

---

## Phase 3 — Full HTTP Server (Partially Done)

> **Detailed guide:** [phase-3-http-server.md](roadmap/phase-3-http-server.md)

Complete web server capabilities.

| Feature                               | Status | Target |
| ------------------------------------- | ------ | ------ |
| `post / put / delete / patch` methods | ✅ Done | P0     |
| `head / options` methods              | ✅ Done | P0     |
| Path params `{id}` auto-extraction    | ✅ Done | P0     |
| Query params `?name` auto-extraction  | ✅ Done | P0     |
| `req.method`, `req.path`              | ✅ Done | P0     |
| Route matching (exact + pattern)      | ✅ Done | P0     |
| Auto-response normalization           | ✅ Done | P0     |
| `req.body` parsing                    | ✅ Done | P0     |
| Status codes `json(data, 404)`        | ❌ Todo | P0     |
| `redirect(url)`                       | ❌ Todo | P1     |
| `file(path)` response                 | ❌ Todo | P1     |
| Custom `headers { }` block            | ❌ Todo | P1     |
| `static "/dir"` for static files      | ✅ Done | P1     |
| `req.headers` access                  | ❌ Todo | P1     |
| Middleware `use`                      | ✅ Done | P2     |

---

## Phase 4 — HTML & SSR

> **Detailed guide:** [phase-4-html-ssr.md](roadmap/phase-4-html-ssr.md)

Server-side HTML rendering.

| Feature                                    | Status | Target |
| ------------------------------------------ | ------ | ------ |
| `html { }` block (parser enters HTML mode) | ✅ Done | P0     |
| `${expr}` interpolation in HTML            | ✅ Done | P0     |
| Auto-escaping (XSS protection)             | ✅ Done | P0     |
| `if / else` inside html blocks             | ✅ Done | P0     |
| `for..in` inside html blocks               | ✅ Done | P0     |
| Dynamic attributes `href={expr}`           | ✅ Done | P1     |
| Components (fn → html)                     | ✅ Done | P1     |
| Children / slots                           | ✅ Done | P1     |
| `raw()` for trusted HTML                   | ✅ Done | P2     |

---

## Phase 5 — Type System & Validation

> **Detailed guide:** [phase-5-types-validation.md](roadmap/phase-5-types-validation.md)

Optional types for automatic request validation.

| Feature                        | Status | Target |
| ------------------------------ | ------ | ------ |
| `type` declarations            | ✅ Done | P1     |
| `body: Type` on routes         | ✅ Done | P1     |
| Auto 400 on validation failure | ✅ Done | P1     |
| Optional fields `field: type?` | ✅ Done | P1     |
| Array types `[string]`         | ✅ Done | P2     |
| Nested types                   | ✅ Done | P2     |

---

## Phase 6 — Modules & Ecosystem

> **Detailed guide:** [phase-6-modules.md](roadmap/phase-6-modules.md)

Multi-file projects and standard library.

| Feature                                | Status  | Target |
| -------------------------------------- | ------- | ------ |
| `import { x } from "./file"`           | ✅ Done  | P1     |
| Standard library (string, array, math) | Partial | P2     |
| `fetch()` for HTTP calls               | ❌ Todo  | P2     |
| `db.*` built-in database layer         | ❌ Todo  | P2     |
| `log()` built-in                       | ❌ Todo  | P1     |

---

## Phase 7 — Developer Experience

> **Detailed guide:** [phase-7-developer-experience.md](roadmap/phase-7-developer-experience.md)

Tooling and ergonomics.

| Feature                          | Status  | Target |
| -------------------------------- | ------- | ------ |
| Error messages with line numbers | Partial | P1     |
| 621+ Rust integration tests      | ✅ Done  | P1     |
| Hot reload on file save          | ❌ Todo  | P2     |
| `ryo fmt` formatter              | ❌ Todo  | P3     |
| VS Code syntax highlighting      | ❌ Todo  | P3     |
| REPL                             | ❌ Todo  | P3     |
| Linter                           | ❌ Todo  | P3     |

---

## Priority Key

| Priority | Meaning                          |
| -------- | -------------------------------- |
| **P0**   | Must have — build next           |
| **P1**   | Important — build soon after P0  |
| **P2**   | Valuable — makes Ryo competitive |
| **P3**   | Nice to have — makes Ryo loved   |
